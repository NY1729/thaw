//! The Node 22 builtin descriptor table applied to a freshly built realm. `builtin_table_embed.tsv` is
//! the rows thaw-js can use (`tools/parity/filter_builtin_table.js` filters `builtin_table.tsv`, which
//! `tools/parity/gen_builtin_table.js` generates under Node 22). A row is one own property of a builtin
//! object: its attributes, and for a function its real `length` and `name`. An alias row (one object at
//! two paths) makes both slots hold one object again. Rows whose owner or key thaw-js lacks are skipped.

use crate::{define_accessor, find_own, put_hidden, Interp, Kind, Obj, Prop, Slot, Value};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

/// The rows applied at startup.
pub(crate) const EMBED: &str = include_str!("builtin_table_embed.tsv");

/// The embedded table, parsed once per process (every realm applies it).
pub(crate) struct Table {
    pub rows: Vec<Row<'static>>,
    /// Runs of consecutive rows (`rows[start..end]`) with one owner path.
    pub runs: Vec<(usize, usize)>,
    heads: HashMap<&'static str, (Option<f64>, Option<&'static str>)>,
}

static TABLE: OnceLock<Table> = OnceLock::new();
#[cfg(test)]
pub(crate) static PARSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn embedded() -> &'static Table {
    TABLE.get_or_init(|| {
        #[cfg(test)]
        PARSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let rows = parse_rows(EMBED);
        let mut runs = Vec::new();
        let mut start = 0;
        for i in 1..=rows.len() {
            if i == rows.len() || rows[i].owner != rows[start].owner {
                runs.push((start, i));
                start = i;
            }
        }
        let heads = own_heads(&rows);
        Table { rows, runs, heads }
    })
}

/// One row of the table, parsed. Cells are in the order of the generator's header.
pub(crate) struct Row<'a> {
    pub owner: &'a str,
    pub key: &'a str,
    pub accessor: bool,
    pub writable: bool,
    pub enumerable: bool,
    pub configurable: bool,
    /// `typeof` of the value (`-` for an accessor).
    pub vtype: &'a str,
    /// A function's `length`.
    pub length: Option<f64>,
    /// A function's `name`; an accessor's is `get x|set x`, either half `-` when absent.
    pub name: &'a str,
    /// A function's own `prototype` (Node has one or not).
    pub has_prototype: Option<bool>,
    pub alias: Option<u32>,
    /// A `Symbol.toStringTag` string value.
    pub tag: Option<&'a str>,
}

pub(crate) fn parse_rows(text: &str) -> Vec<Row<'_>> {
    text.lines()
        .skip(1)
        .filter(|l| !l.is_empty())
        .map(|line| {
            let c: [&str; 10] = line
                .split('\t')
                .collect::<Vec<_>>()
                .try_into()
                .unwrap_or_else(|_| panic!("builtin table row has 10 cells: {line}"));
            let flags = c[3].as_bytes();
            Row {
                owner: c[0],
                key: c[1],
                accessor: c[2] == "accessor",
                writable: flags[0] == b'w',
                enumerable: flags[1] == b'e',
                configurable: flags[2] == b'c',
                vtype: c[4],
                length: dash(c[5]).map(|n| n.parse().expect("numeric length")),
                name: c[6],
                has_prototype: match c[7] {
                    "1" => Some(true),
                    "0" => Some(false),
                    _ => None,
                },
                alias: dash(c[8]).map(|n| n.parse().expect("numeric alias")),
                tag: dash(c[9]),
            }
        })
        .collect()
}

/// A table cell, or `None` for the `-` placeholder.
fn dash(cell: &str) -> Option<&str> {
    (cell != "-").then_some(cell)
}

/// Owner path -> the object it names (`None` when thaw-js lacks it). Memoised per application.
type Owners<'a> = HashMap<&'a str, Option<Obj>>;

/// Set a function's own `length` and `name` as the first two properties, as V8 orders them, both
/// non-writable, non-enumerable, configurable. Removes any previous ones.
pub(crate) fn set_fn_head(f: &Obj, name: &str, length: f64) {
    f.remove_prop("length");
    f.remove_prop("name");
    let mut props = f.raw_props.borrow_mut();
    let head = |key: &str, v: Value| Prop {
        key: key.into(),
        slot: Slot::Data(v),
        enumerable: false,
        writable: false,
        configurable: true,
    };
    props.insert(0, head("name", Value::str(name)));
    props.insert(0, head("length", Value::Number(length)));
    drop(props);
    *f.raw_props.index.borrow_mut() = None;
}

/// Owner path -> (its own `length`, its own `name`), from the `length`/`name` rows of the table.
fn own_heads<'a>(rows: &[Row<'a>]) -> HashMap<&'a str, (Option<f64>, Option<&'a str>)> {
    let mut heads: HashMap<&str, (Option<f64>, Option<&str>)> = HashMap::new();
    for r in rows {
        if r.key == "length" && r.vtype == "number" {
            heads.entry(r.owner).or_default().0 = r.length;
        }
        if r.key == "name" && r.vtype == "string" {
            heads.entry(r.owner).or_default().1 = Some(r.name);
        }
    }
    heads
}

fn is_function(o: &Obj) -> bool {
    matches!(&*o.kind.borrow(), Kind::Closure { .. } | Kind::Native(_))
}

impl Interp {
    /// Apply the embedded table to this realm. Called last in `build`, after every prelude.
    pub(crate) fn apply_builtin_table(&mut self) {
        let table = embedded();
        let heads = &table.heads;
        let mut owners = Owners::new();
        let mut keys: HashMap<&'static str, Option<Rc<str>>> = HashMap::new();
        let mut canon: HashMap<u32, Obj> = HashMap::new();
        for &(start, end) in &table.runs {
            // an owner thaw-js lacks (a host-only class in a vm realm) skips its whole run
            let Some(owner) = self.table_owner(table.rows[start].owner, &mut owners) else {
                continue;
            };
            for row in &table.rows[start..end] {
                let Some(key) = keys
                    .entry(row.key)
                    .or_insert_with(|| self.table_key(row.key))
                    .clone()
                else {
                    continue;
                };
                // a root builtin function (`setTimeout`, `Array`) has no function row of its own: its
                // `length`/`name` rows carry the values, so they are created here when absent
                if matches!(row.key, "length" | "name")
                    && matches!(
                        &*owner.kind.borrow(),
                        Kind::Closure { .. } | Kind::Native(_)
                    )
                    && find_own(&owner, "length").is_none()
                    && find_own(&owner, "name").is_none()
                {
                    if let Some(&(Some(length), Some(name))) = heads.get(row.owner) {
                        set_fn_head(&owner, name, length);
                    }
                }
                if !self.table_row_present(&owner, &key, row)
                    && !self.define_missing_wellknown(&owner, &key, row)
                {
                    continue;
                }
                owner.force_key(&key);
                let Some(pos) = owner.position(&key) else {
                    continue;
                };
                let slot = owner.raw_props.borrow()[pos].slot.clone();
                {
                    let mut props = owner.raw_props.borrow_mut();
                    let p = &mut props[pos];
                    if !row.accessor {
                        p.writable = row.writable;
                    }
                    p.enumerable = row.enumerable;
                    p.configurable = row.configurable;
                }
                match slot {
                    Slot::Accessor { get, set } => {
                        let (g, s) = row.name.split_once('|').unwrap_or((row.name, "-"));
                        for (f, name, len) in [(get, g, 0.0), (set, s, 1.0)] {
                            if let (Some(Value::Object(f)), true) = (f.as_deref(), name != "-") {
                                if is_function(f) {
                                    set_fn_head(&f, name, len);
                                }
                            }
                        }
                    }
                    Slot::Data(Value::Object(o)) => {
                        // A later path to an object already seen is the same object: take the first path's.
                        if let Some(first) = row.alias.and_then(|id| canon.get(&id)) {
                            owner.raw_props.borrow_mut()[pos].slot =
                                Slot::Data(Value::Object(first.clone()));
                            continue;
                        }
                        if let Some(id) = row.alias {
                            canon.insert(id, o.clone());
                        }
                        if is_function(&o) {
                            o.native_text.set(true);
                            let length = row.length.unwrap_or(0.0);
                            set_fn_head(&o, row.name, length);
                            if row.has_prototype == Some(false) {
                                o.remove_prop("prototype");
                                // Proxy is the one prototype-less constructor
                                if row.name != "Proxy" {
                                    o.no_ctor.set(true);
                                }
                            }
                        }
                    }
                    Slot::Data(_) => {
                        if let (Some(tag), "@@toStringTag") = (row.tag, row.key) {
                            owner.raw_props.borrow_mut()[pos].slot = Slot::Data(Value::str(tag));
                        }
                    }
                    Slot::LazyProto { .. } => {}
                }
            }
        }
    }

    /// The object at owner path `path` (`Array.prototype`, `%TypedArray%`, `process.env`), or `None`.
    pub(crate) fn table_owner<'a>(&self, path: &'a str, owners: &mut Owners<'a>) -> Option<Obj> {
        if let Some(hit) = owners.get(path) {
            return hit.clone();
        }
        let found = if !path.contains('.') {
            self.table_root(path)
        } else {
            let mut found = None;
            for (i, _) in path.match_indices('.') {
                let Some(parent) = self.table_owner(&path[..i], owners) else {
                    continue;
                };
                let Some(key) = self.table_key(&path[i + 1..]) else {
                    continue;
                };
                if let Some((Slot::Data(Value::Object(o)), _)) = find_own(&parent, &key) {
                    found = Some(o);
                    break;
                }
            }
            found
        };
        owners.insert(path, found.clone());
        found
    }

    /// A root of the table: a global binding, or the one intrinsic thaw-js has a name for.
    fn table_root(&self, name: &str) -> Option<Obj> {
        if name == "%TypedArray%" {
            let Some(Value::Object(u)) = self.lookup(&self.global, "Uint8Array") else {
                return None;
            };
            let proto = u.proto.borrow().clone()?;
            // thaw-js has no %TypedArray% constructor of its own: Uint8Array's prototype is then Function.prototype.
            // Treat the owner as absent, so its rows are not applied to Function.prototype.
            let function_proto = match self.lookup(&self.global, "Function") {
                Some(Value::Object(f)) => match find_own(&f, "prototype") {
                    Some((Slot::Data(Value::Object(p)), _)) => Some(p),
                    _ => None,
                },
                _ => None,
            };
            if function_proto.is_some_and(|f| Rc::ptr_eq(&f, &proto)) {
                return None;
            }
            return Some(proto);
        }
        // the intrinsics that have no global binding: the prototypes made by the preludes and generators.rs
        match name {
            "%ArrayIteratorPrototype%" => {
                return match self.lookup(&self.global, "__thaw_array_iterator_proto") {
                    Some(Value::Object(o)) => Some(o),
                    _ => None,
                };
            }
            "%GeneratorFunction%" | "%AsyncFunction%" | "%AsyncGeneratorFunction%" => {
                let kind = match name {
                    "%GeneratorFunction%" => self.rt.generator_function_proto.clone(),
                    "%AsyncFunction%" => self.rt.async_function_proto.clone(),
                    _ => self.rt.async_generator_function_proto.clone(),
                };
                // the constructor is the `constructor` of its %...Function.prototype% object
                return match find_own(&kind?, "constructor") {
                    Some((Slot::Data(Value::Object(c)), _)) => Some(c),
                    _ => None,
                };
            }
            "%AsyncIteratorPrototype%" => {
                return self
                    .rt
                    .async_generator_proto
                    .as_ref()?
                    .proto
                    .borrow()
                    .clone();
            }
            _ => {}
        }
        if name.starts_with('%') {
            return None;
        }
        match self.lookup(&self.global, name) {
            Some(Value::Object(o)) => Some(o),
            _ => None,
        }
    }

    /// The thaw-js property key of a table key: `@@x` is the well-known symbol `Symbol.x`.
    pub(crate) fn table_key(&self, key: &str) -> Option<Rc<str>> {
        let Some(name) = key.strip_prefix("@@") else {
            return Some(key.into());
        };
        let Some(Value::Object(symbol)) = self.lookup(&self.global, "Symbol") else {
            return None;
        };
        match find_own(&symbol, name) {
            Some((Slot::Data(Value::Object(s)), _)) => match &*s.kind.borrow() {
                Kind::Symbol { id, .. } => Some(format!("@@sym:{id}").into()),
                _ => None,
            },
            _ => None,
        }
    }

    /// The define-missing pass: a `@@toStringTag` or `@@species` row whose owner thaw-js has, but whose
    /// property it lacks, is defined here. The caller then sets the row's flags. Only the spec's species
    /// getter (`get [Symbol.species]`, returns `this`) is defined: `Buffer`'s getter returns another class,
    /// so its row stays listed. A function owner's missing `prototype` object is made as a plain
    /// function's is (a fresh object whose `constructor` is the owner), so the `X.prototype constructor`
    /// row then finds it. Returns true when it defined the property.
    fn define_missing_wellknown(&self, owner: &Obj, key: &str, row: &Row<'_>) -> bool {
        if find_own(owner, key).is_some() {
            return false;
        }
        match row.key {
            "prototype" if row.vtype == "object" && is_function(owner) => {
                let proto = self.plain();
                put_hidden(&proto, "constructor", Value::Object(owner.clone()));
                put_hidden(owner, key, Value::Object(proto));
                true
            }
            "@@toStringTag" if !row.accessor && row.vtype == "string" => match row.tag {
                Some(tag) => {
                    put_hidden(owner, key, Value::str(tag));
                    true
                }
                None => false,
            },
            "@@species" if row.accessor && row.name == "get [Symbol.species]|-" => {
                let get = self.native(|_, this, _| Ok(this.clone()));
                define_accessor(owner, key, Some(get), None, false);
                true
            }
            _ => false,
        }
    }

    /// True when `owner` has own property `key` of the row's kind (data or accessor).
    pub(crate) fn table_row_present(&self, owner: &Obj, key: &str, row: &Row<'_>) -> bool {
        match find_own(owner, key) {
            Some((Slot::Accessor { .. }, _)) => row.accessor,
            // a function row needs a function (`Error.prepareStackTrace` is a host value, not one)
            Some((Slot::Data(Value::Object(o)), _)) => {
                !row.accessor && (row.vtype != "function" || is_function(&o))
            }
            Some((Slot::Data(_), _)) => !row.accessor && row.vtype != "function",
            _ => false,
        }
    }
}

impl Interp {
    /// A builtin function that thaw-js's preludes define as a plain `function` has a [[Construct]] it should not
    /// have. By the spec's naming rule only constructors are capitalised (or the `constructor` key itself), so every
    /// other reachable prelude closure, and every accessor function, loses it. Natives are decided by
    /// `native_is_constructor` instead.
    pub(crate) fn mark_methods_non_constructors(&mut self) {
        let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
        let mut stack: Vec<Obj> = vec![self.global_object.clone()];
        for name in self.global_own_names(false) {
            if let Some(Value::Object(o)) = self.lookup(&self.global.clone(), &name) {
                if is_function(&o) && !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                    mark_closure(&o);
                }
                stack.push(o);
            }
        }
        while let Some(o) = stack.pop() {
            if !seen.insert(Rc::as_ptr(&o) as usize) {
                continue;
            }
            if let Some(p) = o.proto.borrow().clone() {
                stack.push(p);
            }
            let props: Vec<(Rc<str>, Slot)> = o
                .raw_props
                .borrow()
                .iter()
                .map(|p| (p.key.clone(), p.slot.clone()))
                .collect();
            for (key, slot) in props {
                match slot {
                    Slot::Data(Value::Object(f)) => {
                        let ctor_key = &*key == "constructor"
                            || key.starts_with(|c: char| c.is_ascii_uppercase());
                        if !ctor_key && &*key != "prototype" && is_function(&f) {
                            mark_closure(&f);
                        }
                        stack.push(f);
                    }
                    Slot::Accessor { get, set } => {
                        for f in [get, set].into_iter().flatten() {
                            if let Value::Object(f) = *f {
                                mark_closure(&f);
                                stack.push(f);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// A prelude closure (not a class) that is not a constructor.
fn mark_closure(f: &Obj) {
    if matches!(&*f.kind.borrow(), Kind::Closure { def, .. } if def.class.is_none()) {
        f.no_ctor.set(true);
    }
}
