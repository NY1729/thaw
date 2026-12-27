//! Per-site position hints for named property reads (`o.name`, `o.name(...)`): a cheap stand-in for a hidden-class
//! inline cache that needs no object layout change. A site remembers where its key last sat in the own property
//! vector (and in the first prototype holder); objects built by the same code put a key at the same index, so the
//! next read is one bounds check plus one key compare instead of a scan. A stale hint is only a wrong guess: it is
//! validated against the key at that index every time.

use std::cell::Cell;
use std::rc::Rc;

use crate::{Interp, Kind, Obj, ObjData, Slot, Value, INDEX_MIN, R};

const BAIL_LIMIT: u8 = 4;

/// A read site's guesses: the own-property index and the prototype-holder index.
#[derive(Default)]
pub(crate) struct Hint {
    own: Cell<u32>,
    proto: Cell<u32>,
    /// Reads of this site the fast path gave up on (an accessor, a proxy, an exotic holder): a site that keeps
    /// bailing goes straight to the generic read instead of paying for the probe twice.
    bails: Cell<u8>,
    /// A write site's last adding chain: the stamps of the prototypes found not to hold the name.
    chain: [Cell<u32>; CHAIN],
}

const CHAIN: usize = 3;

enum Probe {
    Hit(Value),
    /// An accessor's getter, still to be called with the receiver.
    Getter(Value),
    Miss,
    Bail,
}

#[inline]
fn key_eq(have: &str, want: &str) -> bool {
    have.len() == want.len()
        && (have.as_ptr() == want.as_ptr() || have.as_bytes() == want.as_bytes())
}

/// The site's hinted slot holds this very name (the same allocation: see `Interp::intern`).
#[inline(always)]
fn same_name(have: &str, want: &str) -> bool {
    have.as_ptr() == want.as_ptr() && have.len() == want.len()
}

/// The common read, flat: an ordinary object's own data property at the hinted index. `None` takes `probe`.
#[inline(always)]
fn hit(o: &ObjData, key: &str, cell: &Cell<u32>) -> Option<Value> {
    if o.args_mapped.get() || o.lazy_proto.get() {
        return None;
    }
    if !matches!(o.kind.try_borrow().as_deref(), Ok(Kind::Plain)) {
        return None;
    }
    let props = o.raw_props.v.try_borrow().ok()?;
    match props.get(cell.get() as usize) {
        Some(p) if same_name(&p.key, key) => match &p.slot {
            Slot::Data(v) => Some(v.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Kinds whose own data properties are exactly `raw_props` for an identifier-like key (no exotic `[[Get]]`).
#[inline]
fn plain_like(k: &Kind, key: &str) -> bool {
    match k {
        Kind::Plain | Kind::Map(_) | Kind::Set(_) | Kind::Promise(_) | Kind::RegExp(_) => true,
        Kind::Array(_) => key != "length",
        // String.prototype / Number.prototype / Boolean.prototype: only `length` and indices are exotic
        Kind::Wrapper(_) => key != "length",
        Kind::Closure { .. } | Kind::Native(_) => !matches!(key, "name" | "length" | "prototype"),
        _ => false,
    }
}

#[inline(always)]
fn probe(o: &ObjData, key: &str, cell: &Cell<u32>) -> Probe {
    if o.args_mapped.get() || o.lazy_proto.get() {
        return Probe::Bail;
    }
    match o.kind.try_borrow() {
        Ok(k) if plain_like(&k, key) => {}
        _ => return Probe::Bail,
    }
    let Ok(mut props) = o.raw_props.v.try_borrow() else {
        return Probe::Bail;
    };
    let h = cell.get() as usize;
    let i = match props.get(h) {
        Some(p) if key_eq(&p.key, key) => h,
        _ if props.len() < INDEX_MIN => match props.iter().position(|p| key_eq(&p.key, key)) {
            Some(i) => {
                cell.set(i as u32);
                i
            }
            None => return Probe::Miss,
        },
        _ => {
            // a large object has a hash index: ask it, then remember where the key sits
            drop(props);
            let Some(i) = o.position(key) else {
                return Probe::Miss;
            };
            cell.set(i as u32);
            props = match o.raw_props.v.try_borrow() {
                Ok(p) => p,
                Err(_) => return Probe::Bail,
            };
            i
        }
    };
    match &props[i].slot {
        Slot::Data(v) => Probe::Hit(v.clone()),
        Slot::Accessor { get: Some(g), .. } => Probe::Getter((**g).clone()),
        Slot::Accessor { .. } => Probe::Hit(Value::Undefined),
        Slot::LazyProto { .. } => Probe::Bail,
    }
}

/// `key` along the prototype chain: its value or getter, when every object on the way is an ordinary holder.
/// `Bail` sends the read to `Interp::get` (proxies, exotic kinds); `Miss` is never returned.
#[inline]
fn fast(o: &Obj, key: &str, hint: &Hint) -> Probe {
    match probe(o, key, &hint.own) {
        Probe::Miss => {}
        found => return found,
    }
    let Some(mut cur) = o.proto.try_borrow().ok().and_then(|p| p.clone()) else {
        return Probe::Bail;
    };
    loop {
        match probe(&cur, key, &hint.proto) {
            Probe::Miss => {}
            found => return found,
        }
        let next = match cur.proto.try_borrow() {
            Ok(p) => p.clone(),
            Err(_) => return Probe::Bail,
        };
        match next {
            Some(n) => cur = n,
            None => return Probe::Hit(Value::Undefined),
        }
    }
}

/// The write of `set_named` on an ordinary object: `Ok(replaced slot)`, or the value back when the generic path
/// must decide (accessor, read-only, frozen, exotic kind, setter or proxy up the chain).
fn set_fast(o: &Obj, key: &Rc<str>, value: Value, hint: &Hint) -> Result<Option<Slot>, Value> {
    if o.frozen.get()
        || o.args_mapped.get()
        || !matches!(o.kind.try_borrow().as_deref(), Ok(Kind::Plain))
    {
        return Err(value);
    }
    // the common write, flat: an own writable data property at the hinted index, under one borrow
    if let Ok(mut props) = o.raw_props.v.try_borrow_mut() {
        if let Some(p) = props.get_mut(hint.own.get() as usize) {
            if p.writable && same_name(&p.key, key) && matches!(p.slot, Slot::Data(_)) {
                return Ok(Some(std::mem::replace(&mut p.slot, Slot::Data(value))));
            }
        }
    }
    let (mut at, len) = {
        let Ok(props) = o.raw_props.v.try_borrow() else {
            return Err(value);
        };
        let h = hint.own.get() as usize;
        let at = match props.get(h) {
            Some(p) if key_eq(&p.key, key) => Some(h),
            _ if props.len() < INDEX_MIN => props.iter().position(|p| key_eq(&p.key, key)),
            _ => None,
        };
        (at, props.len())
    };
    if at.is_none() && len >= INDEX_MIN {
        at = o.position(key);
    }
    if let Some(i) = at {
        hint.own.set(i as u32);
        let Ok(mut props) = o.raw_props.v.try_borrow_mut() else {
            return Err(value);
        };
        return match props.get_mut(i) {
            Some(p) if p.writable && matches!(p.slot, Slot::Data(_)) => {
                Ok(Some(std::mem::replace(&mut p.slot, Slot::Data(value))))
            }
            _ => Err(value),
        };
    }
    // a new property: only on an extensible object whose chain holds no `key` (no setter, no read-only data, no
    // proxy, no typed array) can the write be a plain definition
    if o.ext.get() != 0 {
        return Err(value);
    }
    let mut cur = match o.proto.try_borrow() {
        Ok(p) => p.clone(),
        Err(_) => return Err(value),
    };
    let mut depth = 0;
    while let Some(c) = cur {
        match c.kind.try_borrow() {
            Ok(k) if plain_like(&k, key) => {}
            _ => return Err(value),
        }
        if c.lazy_proto.get() {
            return Err(value);
        }
        // the same key set as at the last add still lacks the name (the site's name never changes)
        let seen = hint.chain.get(depth);
        let stamp = c.raw_props.cached_stamp();
        if stamp == 0 || seen.is_none_or(|s| s.get() != stamp) {
            if c.position(key).is_some() {
                return Err(value);
            }
            if let Some(s) = seen {
                s.set(c.raw_props.stamp());
            }
        }
        depth += 1;
        cur = match c.proto.try_borrow() {
            Ok(p) => p.clone(),
            Err(_) => return Err(value),
        };
    }
    let Ok(mut props) = o.raw_props.try_borrow_mut() else {
        return Err(value);
    };
    crate::push_prop(
        o,
        &mut props,
        crate::Prop {
            key: key.clone(),
            slot: Slot::Data(value),
            enumerable: true,
            writable: true,
            configurable: true,
        },
    );
    hint.own.set((props.len() - 1) as u32);
    Ok(None)
}

impl Interp {
    /// `set_impl` for an identifier key: an own writable data property of an ordinary object takes the write at the
    /// site's hinted index, and a new property is added when nothing on the prototype chain could intercept it;
    /// anything else goes the generic way.
    #[inline]
    pub(crate) fn set_named(
        &mut self,
        target: &Value,
        key: &Rc<str>,
        value: Value,
        strict: bool,
        hint: &Hint,
    ) -> R<()> {
        let value = match target {
            Value::Object(o) if self.native_errors.is_empty() => {
                match set_fast(o, key, value, hint) {
                    Ok(old) => {
                        drop(old);
                        return Ok(());
                    }
                    Err(v) => v,
                }
            }
            _ => value,
        };
        self.set_impl(target, key, value, strict)
    }

    /// `get(target, key)` for an identifier key, through the site's hint.
    #[inline]
    pub(crate) fn get_named(&mut self, target: &Value, key: &str, hint: &Hint) -> R<Value> {
        match target {
            Value::Object(o) => {
                if let Some(v) = hit(o, key, &hint.own) {
                    return Ok(v);
                }
                if key == "length" {
                    if let Ok(Kind::Array(items)) = o.kind.try_borrow().as_deref() {
                        return Ok(Value::Number(crate::array_length(o, items.len())));
                    }
                }
                if hint.bails.get() < BAIL_LIMIT {
                    match fast(o, key, hint) {
                        Probe::Hit(v) => return Ok(v),
                        Probe::Getter(g) => return self.call_direct_owned(&g, target, &mut []),
                        _ => hint.bails.set(hint.bails.get() + 1),
                    }
                }
            }
            Value::Str(s) if key == "length" => return Ok(Value::Number(s.len16() as f64)),
            // a method of a primitive: the lookup starts at its prototype
            Value::Str(_) => {
                if let Probe::Hit(v) = fast(&self.string_proto, key, hint) {
                    return Ok(v);
                }
            }
            Value::Number(_) => {
                if let Probe::Hit(v) = fast(&self.number_proto, key, hint) {
                    return Ok(v);
                }
            }
            _ => {}
        }
        self.get(target, key)
    }
}
