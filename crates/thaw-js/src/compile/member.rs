//! Member access and array/object literals (plan TJ150 section 7, PR4). Each node calls the helper the AST arm
//! calls (`get`, `get_index`, `set`, `set_index`, `key_of`, `put`, `array`, `plain`), in the same order: the
//! object, then the key, then the right-hand side (`member_loc`, `eval_assign`, `Expr::Update`).

use std::rc::Rc;

use thaw_parser::ast as a;

use super::elem;
use super::expr::{self, combine, mk_ex};
use super::gen::{reject, Gen, CG};
use super::num::{self, Side};
use super::{bx, Ex, Frame, CR};
use crate::{bigint, put, Interp, Value, R};

/// The property of a member expression or literal, decided at compile time.
pub(crate) enum PropKey {
    Name(Rc<str>),
    Computed(Ex),
    /// A computed key that is a Number by construction (a bitwise node): no `Value` is built for it.
    Num(num::Nm),
    /// `o.#x`: the per-class-evaluation key resolved through the scope (`Interp::private_key`'s rule).
    Private(Box<Private>),
}

/// A private name of a member access. The scope lookup names are built once; the resolved key is cached by value,
/// so a read allocates nothing while the class evaluation (and with it the key) stays the same.
pub(crate) struct Private {
    lookup: String,
    fallback: Rc<str>,
    cache: std::cell::RefCell<Option<Rc<str>>>,
}

impl Private {
    fn new(name: &str) -> Box<Self> {
        Box::new(Private {
            lookup: format!("%pk:{name}"),
            fallback: format!("@@priv:{name}").into(),
            cache: Default::default(),
        })
    }

    fn key(&self, it: &Interp, f: &Frame) -> Rc<str> {
        match it.lookup(&f.scope, &self.lookup) {
            Some(Value::Str(k)) => {
                let mut c = self.cache.borrow_mut();
                match &*c {
                    Some(r) if **r == *k => r.clone(),
                    _ => {
                        let r: Rc<str> = Rc::from(&*k);
                        *c = Some(r.clone());
                        r
                    }
                }
            }
            _ => self.fallback.clone(),
        }
    }
}

/// A located property: an integer index (kept numeric, so `arr[i]` builds no key) or a string key.
enum MLoc {
    Index(Value, usize),
    Prop(Value, Rc<str>),
    /// An object key still awaiting ToPropertyKey (`Interp::settle_loc`).
    Raw(Value, Value),
}

pub(crate) fn prop_key(g: &mut Gen, p: &a::MemberProp) -> CG<PropKey> {
    match p {
        a::MemberProp::Ident(i) => Ok(PropKey::Name(g.name(&i.sym))),
        a::MemberProp::Computed(c) => Ok(match num::operand(g, &c.expr)? {
            Side::N(n) => PropKey::Num(n),
            side => PropKey::Computed(num::side_ex(side)),
        }),
        a::MemberProp::PrivateName(p) => Ok(PropKey::Private(Private::new(&p.name))),
    }
}

/// `member_loc`: the object is already evaluated, then the key. A non-negative integer Number stays numeric.
fn locate(it: &mut Interp, f: &mut Frame, obj: Value, key: &PropKey) -> CR<MLoc> {
    match key {
        PropKey::Name(n) => Ok(MLoc::Prop(obj, n.clone())),
        PropKey::Private(p) => Ok(MLoc::Prop(obj, p.key(it, f))),
        PropKey::Computed(e) => {
            let kv = e(it, f)?;
            if let Value::Number(n) = &kv {
                // range first (rejects NaN), then an exact-integer round trip
                if (0.0..4294967295.0).contains(n) && (*n as u32) as f64 == *n {
                    return Ok(MLoc::Index(obj, *n as usize));
                }
            }
            if matches!(kv, Value::Object(_)) {
                return Ok(MLoc::Raw(obj, kv));
            }
            Ok(MLoc::Prop(obj, it.key_of(&kv)))
        }
        // the same decision as the `Value::Number` arm above
        PropKey::Num(e) => {
            let n = e(it, f)?;
            if (0.0..4294967295.0).contains(&n) && (n as u32) as f64 == n {
                return Ok(MLoc::Index(obj, n as usize));
            }
            Ok(MLoc::Prop(obj, it.key_of(&Value::Number(n))))
        }
    }
}

/// The key of a callee `o.p` / `o[e]` as the AST call arm builds it (`member_key`): a computed key goes through
/// `key_of` only, with no integer shortcut.
pub(crate) fn callee_key(it: &mut Interp, f: &mut Frame, key: &PropKey) -> CR<Rc<str>> {
    match key {
        PropKey::Name(n) => Ok(n.clone()),
        PropKey::Private(p) => Ok(p.key(it, f)),
        PropKey::Computed(e) => {
            let v = e(it, f)?;
            bx(it.prop_key(&v))
        }
        PropKey::Num(e) => {
            let n = e(it, f)?;
            Ok(it.key_of(&Value::Number(n)))
        }
    }
}

/// `read_loc`
fn load(it: &mut Interp, loc: &MLoc) -> R<Value> {
    match loc {
        MLoc::Index(o, i) => it.get_index(o, *i),
        MLoc::Prop(o, k) => it.get(o, k),
        MLoc::Raw(o, kv) => {
            let k = it.raw_key(o, kv)?;
            it.get(o, &k)
        }
    }
}

/// `write_loc`
fn store(it: &mut Interp, loc: &MLoc, v: Value, strict: bool) -> R<()> {
    match loc {
        MLoc::Index(o, i) => it.set_index(o, *i, v, strict),
        MLoc::Prop(o, k) => it.set_impl(o, k, v, strict),
        MLoc::Raw(o, kv) => {
            let k = it.raw_key(o, kv)?;
            it.set_impl(o, &k, v, strict)
        }
    }
}

/// `settle_loc`: runs the pending ToPropertyKey of a `Raw` location once, before a read-modify-write reads it.
fn settle(it: &mut Interp, loc: MLoc) -> R<MLoc> {
    match loc {
        MLoc::Raw(o, kv) => {
            let k = it.raw_key(&o, &kv)?;
            Ok(MLoc::Prop(o, k))
        }
        l => Ok(l),
    }
}

/// `o.p` / `o[e]` as a value.
pub(crate) fn read(g: &mut Gen, m: &a::MemberExpr) -> CG<Ex> {
    if let Some(el) = elem::compile(g, m)? {
        return Ok(elem::ex(el));
    }
    let obj = expr::compile(g, &m.obj)?;
    let key = prop_key(g, &m.prop)?;
    if let PropKey::Name(name) = &key {
        let name = name.clone();
        let hint = crate::propic::Hint::default();
        // A local or `this` receiver is borrowed from the frame, not cloned: a read cannot write this frame's
        // slots (captured variables live in scopes), which the borrow of `f` also enforces.
        let slot = match &*m.obj {
            a::Expr::Ident(i) => g.resolve(&i.sym).map(|l| l.slot as usize),
            _ => None,
        };
        return Ok(match slot {
            Some(k) => mk_ex(move |it, f| bx(it.get_named(&f.slots[k], &name, &hint))),
            None if matches!(&*m.obj, a::Expr::This(_)) && !g.arrow => {
                mk_ex(move |it, f| bx(it.get_named(&f.this, &name, &hint)))
            }
            None => mk_ex(move |it, f| {
                let o = obj(it, f)?;
                bx(it.get_named(&o, &name, &hint))
            }),
        });
    }
    Ok(mk_ex(move |it, f| {
        let o = obj(it, f)?;
        let loc = locate(it, f, o, &key)?;
        bx(load(it, &loc))
    }))
}

/// The operator of a member assignment, decided at compile time.
#[derive(Clone, Copy)]
pub(crate) enum Rmw {
    Set,
    Logic(a::AssignOp),
    Arith(a::BinaryOp),
}

/// `o.p = e`, `o[i] op= e`, `o.p &&= e`. The value of the assignment is the stored value.
pub(crate) fn assign(g: &mut Gen, m: &a::MemberExpr, asg: &a::AssignExpr) -> CG<Ex> {
    use a::AssignOp as A;
    let rmw = match asg.op {
        A::Assign => Rmw::Set,
        op @ (A::AndAssign | A::OrAssign | A::NullishAssign) => Rmw::Logic(op),
        op => match crate::compound_binop(op) {
            Some(b) => Rmw::Arith(b),
            None => return reject(),
        },
    };
    if let Some(el) = elem::compile(g, m)? {
        let rhs = expr::compile(g, &asg.right)?;
        return Ok(elem::assign(el, rmw, rhs));
    }
    let obj = expr::compile(g, &m.obj)?;
    let key = prop_key(g, &m.prop)?;
    let rhs = expr::compile(g, &asg.right)?;
    let st = g.strict;
    if let (PropKey::Name(name), Rmw::Set) = (&key, rmw) {
        let name = name.clone();
        let hint = crate::propic::Hint::default();
        return Ok(mk_ex(move |it, f| {
            let strict = super::write_strict(st, f);
            let o = obj(it, f)?;
            let v = rhs(it, f)?;
            bx(it.set_named(&o, &name, v.clone(), strict, &hint))?;
            Ok(v)
        }));
    }
    Ok(mk_ex(move |it, f| {
        let strict = super::write_strict(st, f);
        let o = obj(it, f)?;
        let loc = locate(it, f, o, &key)?;
        let loc = if matches!(rmw, Rmw::Set) {
            loc
        } else {
            bx(settle(it, loc))?
        };
        let v = match rmw {
            Rmw::Set => rhs(it, f)?,
            Rmw::Logic(op) => {
                let cur = bx(load(it, &loc))?;
                let keep = match op {
                    A::AndAssign => !cur.truthy(),
                    A::OrAssign => cur.truthy(),
                    _ => !matches!(cur, Value::Undefined | Value::Null),
                };
                if keep {
                    return Ok(cur);
                }
                rhs(it, f)?
            }
            Rmw::Arith(bop) => {
                let cur = bx(load(it, &loc))?;
                let r = rhs(it, f)?;
                bx(combine(it, bop, &cur, &r))?
            }
        };
        bx(store(it, &loc, v.clone(), strict))?;
        Ok(v)
    }))
}

/// `++o.p` / `o[i]--` and friends (the `Expr::Update` arm for a member target).
pub(crate) fn update(g: &mut Gen, m: &a::MemberExpr, inc: bool, prefix: bool) -> CG<Ex> {
    if let Some(el) = elem::compile(g, m)? {
        return Ok(elem::update(el, inc, prefix));
    }
    let obj = expr::compile(g, &m.obj)?;
    let key = prop_key(g, &m.prop)?;
    let st = g.strict;
    Ok(mk_ex(move |it, f| {
        let strict = super::write_strict(st, f);
        let o = obj(it, f)?;
        let loc = locate(it, f, o, &key)?;
        let loc = bx(settle(it, loc))?;
        let old = bx(load(it, &loc))?;
        if let Value::BigInt(b) = &old {
            let one = num_bigint::BigInt::from(1);
            let new = bigint::big(if inc { &**b + one } else { &**b - one });
            bx(store(it, &loc, new.clone(), strict))?;
            return Ok(if prefix { new } else { old.clone() });
        }
        let n = it.num(&old);
        let new = if inc { n + 1.0 } else { n - 1.0 };
        bx(store(it, &loc, Value::Number(new), strict))?;
        Ok(Value::Number(if prefix { new } else { n }))
    }))
}

/// `[a, , b]`: no spread (the analyzer blocks it), holes become `Value::Hole`.
pub(crate) fn array(g: &mut Gen, arr: &a::ArrayLit) -> CG<Ex> {
    // (element, is spread); a hole is `None`
    let mut items: Vec<(Option<Ex>, bool)> = Vec::with_capacity(arr.elems.len());
    for el in &arr.elems {
        items.push(match el {
            Some(el) => (Some(expr::compile(g, &el.expr)?), el.spread.is_some()),
            None => (None, false),
        });
    }
    Ok(mk_ex(move |it, f| {
        let mut vals = Vec::with_capacity(items.len());
        for (x, spread) in &items {
            match x {
                Some(x) if *spread => {
                    let v = x(it, f)?;
                    match bx(it.iter_protocol(&v))? {
                        Some(more) => vals.extend(more),
                        None => return bx(it.throw_error("TypeError", "value is not iterable")),
                    }
                }
                Some(x) => vals.push(x(it, f)?),
                None => vals.push(Value::Hole),
            }
        }
        Ok(it.array(vals))
    }))
}

fn prop_name(g: &mut Gen, k: &a::PropName) -> CG<PropKey> {
    Ok(match k {
        a::PropName::Ident(i) => PropKey::Name(g.name(&i.sym)),
        a::PropName::Str(s) => PropKey::Name(g.name(&crate::builtins::wtf8_to_str(&s.value))),
        a::PropName::Num(n) => PropKey::Name(g.name(&crate::number_to_string(n.value))),
        a::PropName::BigInt(b) => PropKey::Name(g.name(&b.value.to_string())),
        a::PropName::Computed(c) => PropKey::Computed(expr::compile(g, &c.expr)?),
    })
}

/// One entry of an object literal: `key: value` (the bool: an anonymous function value takes its key as `name`,
/// the interpreter's `Prop::KeyValue` rule) or `...source`.
enum Field {
    Prop(PropKey, Ex, bool),
    Spread(Ex),
    /// A method (`Method`) or accessor (`Get`, `Set`): the key, then a closure over the call's scope.
    Func(PropKey, Rc<a::Function>, FuncKind),
}

#[derive(Clone, Copy)]
enum FuncKind {
    Method,
    Get,
    Set,
}

/// `{ k: v, s, [c]: v, ...o }`: key then value, each in source order, then `put` (no methods or accessors).
pub(crate) fn object(g: &mut Gen, o: &a::ObjectLit) -> CG<Ex> {
    let mut fields: Vec<Field> = Vec::with_capacity(o.props.len());
    for p in &o.props {
        let p = match p {
            a::PropOrSpread::Prop(p) => p,
            a::PropOrSpread::Spread(sp) => {
                fields.push(Field::Spread(expr::compile(g, &sp.expr)?));
                continue;
            }
        };
        let field = match &**p {
            a::Prop::KeyValue(kv) => Field::Prop(
                prop_name(g, &kv.key)?,
                expr::compile(g, &kv.value)?,
                crate::is_anonymous_fn_def(&kv.value),
            ),
            a::Prop::Shorthand(i) => Field::Prop(
                PropKey::Name(g.name(&i.sym)),
                expr::compile(g, &a::Expr::Ident(i.clone()))?,
                false,
            ),
            a::Prop::Method(m) => Field::Func(
                prop_name(g, &m.key)?,
                Rc::from(m.function.clone()),
                FuncKind::Method,
            ),
            a::Prop::Getter(gt) => Field::Func(
                prop_name(g, &gt.key)?,
                Rc::from(gt.function.clone()),
                FuncKind::Get,
            ),
            a::Prop::Setter(st) => Field::Func(
                prop_name(g, &st.key)?,
                Rc::from(st.function.clone()),
                FuncKind::Set,
            ),
            _ => return reject(),
        };
        fields.push(field);
    }
    let n_fields = fields
        .iter()
        .filter(|f| matches!(f, Field::Prop(..) | Field::Func(..)))
        .count();
    Ok(mk_ex(move |it, f| {
        let obj = it.plain_with_capacity(n_fields);
        for field in &fields {
            let (k, v, name_it) = match field {
                Field::Prop(k, v, name_it) => (k, v, name_it),
                Field::Func(k, func, kind) => {
                    let k = prop_key_value(it, f, k)?;
                    let name = it.fn_name_of_key(&k);
                    it.cstats.closures_created += 1;
                    match kind {
                        FuncKind::Method => {
                            let home = it.method_home_scope(func, &obj, &f.scope);
                            let m = bx(it.method_value(Some(name), func, &home))?;
                            put(&obj, &k, m);
                        }
                        FuncKind::Get => {
                            let home = it.method_home_scope(func, &obj, &f.scope);
                            let m = bx(it.method_value(
                                Some(format!("get {name}").into()),
                                func,
                                &home,
                            ))?;
                            crate::define_accessor(&obj, &k, Some(m), None, true);
                        }
                        FuncKind::Set => {
                            let home = it.method_home_scope(func, &obj, &f.scope);
                            let m = bx(it.method_value(
                                Some(format!("set {name}").into()),
                                func,
                                &home,
                            ))?;
                            crate::define_accessor(&obj, &k, None, Some(m), true);
                        }
                    }
                    continue;
                }
                Field::Spread(e) => {
                    let src = e(it, f)?;
                    bx(it.copy_data_properties(&obj, &src, &[]))?;
                    continue;
                }
            };
            let k = prop_key_value(it, f, k)?;
            let v = v(it, f)?;
            if *name_it {
                crate::name_anonymous_fn(&v, &it.fn_name_of_key(&k));
            }
            crate::put_rc(&obj, &k, v);
        }
        Ok(Value::Object(obj))
    }))
}

/// The property name of a literal field: a name, or a computed key evaluated now.
fn prop_key_value(it: &mut Interp, f: &mut Frame, k: &PropKey) -> CR<Rc<str>> {
    Ok(match k {
        PropKey::Name(n) => n.clone(),
        PropKey::Private(p) => p.key(it, f),
        PropKey::Computed(e) => {
            let kv = e(it, f)?;
            bx(it.prop_key(&kv))?
        }
        PropKey::Num(e) => {
            let n = e(it, f)?;
            it.key_of(&Value::Number(n))
        }
    })
}

/// `super.x` / `super[k]`: the home object's prototype, then the key, then the read with the current `this`.
pub(crate) fn super_prop(g: &mut Gen, sp: &a::SuperPropExpr) -> CG<Ex> {
    let key = match &sp.prop {
        a::SuperProp::Ident(i) => PropKey::Name(Rc::from(i.sym.as_ref())),
        a::SuperProp::Computed(c) => PropKey::Computed(expr::compile(g, &c.expr)?),
    };
    Ok(mk_ex(move |it, f| {
        let this = bx(it.this_checked(&f.scope))?;
        // the key expression, then GetSuperBase, then ToPropertyKey
        let kv = match &key {
            PropKey::Computed(e) => Some(e(it, f)?),
            _ => None,
        };
        let base = bx(it.super_base(&f.scope))?;
        let k = match (&key, kv) {
            (PropKey::Name(n), _) => n.clone(),
            (_, Some(kv)) => bx(it.prop_key(&kv))?,
            _ => unreachable!("only a computed key has a value"),
        };
        bx(it.super_get(&base, &k, &this))
    }))
}
