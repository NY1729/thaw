//! `Reflect`: the thirteen static methods as natives over the object model. Proxy operations go to
//! the handler trap, or to the target when the trap is absent, the same routing the operators use.

use crate::*;

/// The `Object` functions captured at install time, so later user changes to `Object` do not reach
/// `Reflect`. They are proxy-aware themselves.
pub(crate) struct Intrinsics {
    gopd: Value,
    gopn: Value,
    gops: Value,
}

fn is_proxy(o: &Obj) -> bool {
    matches!(&*o.kind.borrow(), Kind::Proxy(_))
}

/// The `Object` functions `Reflect` relies on, read from the current `Object`.
pub(crate) fn intrinsics(it: &mut Interp) -> Rc<Intrinsics> {
    let object = it
        .lookup(&it.global.clone(), "Object")
        .unwrap_or(Value::Undefined);
    let grab = |it: &mut Interp, name: &str| it.get(&object, name).unwrap_or(Value::Undefined);
    Rc::new(Intrinsics {
        gopd: grab(it, "getOwnPropertyDescriptor"),
        gopn: grab(it, "getOwnPropertyNames"),
        gops: grab(it, "getOwnPropertySymbols"),
    })
}

fn obj(it: &mut Interp, name: &str, v: &Value) -> R<Obj> {
    match v {
        Value::Object(o) if !crate::proxy::is_obj(v) => {
            let _ = o;
            it.throw_error("TypeError", &format!("Reflect.{name} called on non-object"))
        }
        Value::Object(o) => Ok(o.clone()),
        _ => it.throw_error("TypeError", &format!("Reflect.{name} called on non-object")),
    }
}

/// `CreateListFromArrayLike`: an array's elements, or `length` and each index read through `[[Get]]`.
pub(crate) fn list_from(it: &mut Interp, v: &Value) -> R<Vec<Value>> {
    let Value::Object(o) = v else {
        return it.throw_error("TypeError", "CreateListFromArrayLike called on non-object");
    };
    if !crate::proxy::is_obj(v) {
        return it.throw_error("TypeError", "CreateListFromArrayLike called on non-object");
    }
    if matches!(&*o.kind.borrow(), Kind::Array(_)) {
        it.sparse_unsupported(v)?;
        return Ok(it.array_items(v));
    }
    let len = it.get(v, "length")?;
    let n = it.tonum(&len)?;
    let n = if n.is_nan() {
        0.0
    } else {
        n.trunc().clamp(0.0, 9007199254740991.0)
    };
    if n > 50_000_000.0 {
        return it.throw_error("RangeError", "Invalid array length");
    }
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n as usize {
        out.push(it.get(v, &i.to_string())?);
    }
    Ok(out)
}

/// Own property `key` as (slot, writable). Array elements and `length` count as writable data; a
/// frozen object has nothing writable.
fn own_prop(it: &Interp, o: &Obj, key: &str) -> Option<(Slot, bool)> {
    if matches!(&*o.kind.borrow(), Kind::Global) {
        // a context's global: the sandbox's own properties first, then the realm builtins
        if let Some(sb) = crate::vm::sandbox_of(o) {
            if let Some(found) = own_prop(it, &sb, key) {
                return Some(found);
            }
        }
        if let Some(p) = it.global_prop(key) {
            return Some((p.slot, p.writable));
        }
    }
    let writable = !o.frozen.get();
    if let Kind::Typed(t) = &*o.kind.borrow() {
        // elements are writable data; any other numeric key has no own property
        match t.key(key) {
            TypedKey::Index(i) => return t.get_value(i).map(|v| (Slot::Data(v), writable)),
            TypedKey::Invalid => return None,
            TypedKey::Ordinary => {}
        }
    }
    if let Kind::Wrapper(Value::Str(st)) = &*o.kind.borrow() {
        if key == "length" {
            return Some((Slot::Data(Value::Number(st.len16() as f64)), false));
        }
        if let Some(u) = array_index(key).and_then(|i| st.unit_at(i)) {
            return Some((
                Slot::Data(Value::Str(crate::builtins::units_str(&[u]).into())),
                false,
            ));
        }
    }
    if let Kind::Array(items) = &*o.kind.borrow() {
        if key == "length" {
            return Some((
                Slot::Data(Value::Number(array_length(o, items.len()))),
                o.len_writable(),
            ));
        }
        if let Some(e) = array_index(key).and_then(|i| array_entry(o, items, i)) {
            return Some((e.slot, e.writable && writable));
        }
        if let Some(v) = array_index(key).and_then(|i| array_elem(o, items, i)) {
            return Some((Slot::Data(v), writable));
        }
    }
    o.force_key(key);
    // no compaction: a run of `delete`s keeps its tombstones while their keys are probed
    let i = o.position_raw(key)?;
    let props = o.raw_props.v.borrow();
    Some((props[i].slot.clone(), props[i].writable && writable))
}

pub(crate) fn is_extensible(it: &mut Interp, o: &Obj) -> R<bool> {
    if let Some(r) = it.proxy_is_extensible(o)? {
        return Ok(r);
    }
    Ok(o.ext.get() == 0 && !o.frozen.get())
}

pub(crate) fn prevent_extensions(it: &mut Interp, o: &Obj) -> R<bool> {
    if let Some(r) = it.proxy_prevent_extensions(o)? {
        return Ok(r);
    }
    o.ext.set(o.ext.get().max(1));
    Ok(true)
}

pub(crate) fn get(it: &mut Interp, o: &Obj, key: &str, recv: &Value) -> R<Value> {
    if matches!(recv, Value::Object(r) if Rc::ptr_eq(r, o)) {
        return it.get(&Value::Object(o.clone()), key);
    }
    // a different receiver: the first holder decides, a getter runs with the receiver as `this`
    // ponytail: array elements and typed-array indices are only seen when the receiver is the object itself
    let mut cur = o.clone();
    loop {
        if is_proxy(&cur) {
            return Ok(it.proxy_get(&cur, key, recv)?.unwrap_or(Value::Undefined));
        }
        match own_prop(it, &cur, key) {
            Some((Slot::Data(v), _)) => return Ok(v),
            Some((Slot::LazyProto { .. }, _)) => unreachable!("own_prop forces the key"),
            Some((Slot::Accessor { get, .. }, _)) => {
                return match get {
                    Some(getter) => it.call(&getter, recv, &[]),
                    None => Ok(Value::Undefined),
                }
            }
            None => {
                // an own property own_prop does not model (a closure's name/length, a regexp's lastIndex)
                if !matches!(&*cur.kind.borrow(), Kind::Plain)
                    && it.has_own_property(&Value::Object(cur.clone()), &Value::Str(key.into()))?
                {
                    return it.get(&Value::Object(cur.clone()), key);
                }
            }
        }
        let next = cur.proto.borrow().clone();
        match next {
            Some(p) => cur = p,
            // exotic own properties own_prop does not model (function name/length, string indices)
            None => return it.get(&Value::Object(o.clone()), key),
        }
    }
}

pub(crate) fn set(
    it: &mut Interp,
    o: &Obj,
    key: &str,
    v: Value,
    recv: &Value,
    intr: &Intrinsics,
) -> R<bool> {
    // integer-indexed [[Set]]: a numeric key of a typed array never reaches the prototype or a define
    if let Some(valid) = crate::typed::typed_own_key(o, key) {
        // an immutable buffer rejects every canonical numeric key, whatever the receiver
        if matches!(&*o.kind.borrow(), Kind::Typed(t) if crate::typed::is_immutable(&t.data)) {
            return Ok(false);
        }
        if matches!(recv, Value::Object(r) if std::rc::Rc::ptr_eq(r, o)) {
            it.set(&Value::Object(o.clone()), key, v)?;
            return Ok(true);
        }
        if !valid {
            return Ok(true);
        }
    }
    // OrdinarySet: the first holder of `key` along the chain decides, then the receiver takes the value
    let mut cur = o.clone();
    let holder_writable = loop {
        if is_proxy(&cur) {
            return set_via_proxy(it, &cur, key, v, recv, intr);
        }
        // a typed array on the chain owns every canonical numeric key: its [[Set]] never reaches the prototypes
        if !Rc::ptr_eq(&cur, o) {
            if let Some(valid) = crate::typed::typed_own_key(&cur, key) {
                if matches!(&*cur.kind.borrow(), Kind::Typed(t) if crate::typed::is_immutable(&t.data))
                {
                    return Ok(false);
                }
                if matches!(recv, Value::Object(r) if Rc::ptr_eq(r, &cur)) {
                    it.set(&Value::Object(cur.clone()), key, v)?;
                    return Ok(true);
                }
                if !valid {
                    return Ok(true);
                }
                break true;
            }
        }
        match own_prop(it, &cur, key) {
            Some((Slot::Accessor { set, .. }, _)) => {
                return match set {
                    Some(setter) => {
                        it.call(&setter, recv, &[v])?;
                        Ok(true)
                    }
                    None => Ok(false),
                };
            }
            Some((Slot::Data(_), writable)) => break writable,
            Some((Slot::LazyProto { .. }, _)) => unreachable!("own_prop forces the key"),
            None => {}
        }
        let next = cur.proto.borrow().clone();
        match next {
            Some(p) => cur = p,
            None => break true,
        }
    };
    if !holder_writable {
        return Ok(false);
    }
    // a symbol is a primitive receiver: it takes no property
    let Value::Object(r) = recv else {
        return Ok(false);
    };
    if matches!(&*r.kind.borrow(), Kind::Symbol { .. }) {
        return Ok(false);
    }
    let k = it.key_value(key);
    let existing = it.call(&intr.gopd, &Value::Undefined, &[recv.clone(), k])?;
    if let Value::Object(_) = &existing {
        let accessor = !matches!(it.get(&existing, "get")?, Value::Undefined)
            || !matches!(it.get(&existing, "set")?, Value::Undefined);
        if accessor || !it.get(&existing, "writable")?.truthy() {
            return Ok(false);
        }
        let d = it.plain();
        put(&d, "value", v);
        return define(it, r, key, &Value::Object(d));
    }
    // a proxy receiver answers through its `defineProperty` trap (and its invariants), not an extensibility pre-check
    if !is_proxy(r) && !is_extensible(it, r)? {
        return Ok(false);
    }
    let d = it.plain();
    put(&d, "value", v);
    put(&d, "writable", Value::Bool(true));
    put(&d, "enumerable", Value::Bool(true));
    put(&d, "configurable", Value::Bool(true));
    define(it, r, key, &Value::Object(d))
}

fn set_via_proxy(
    it: &mut Interp,
    p: &Obj,
    key: &str,
    v: Value,
    recv: &Value,
    _intr: &Intrinsics,
) -> R<bool> {
    it.proxy_set_full(p, key, &v, recv)
}

pub(crate) fn define(it: &mut Interp, o: &Obj, key: &str, desc: &Value) -> R<bool> {
    if is_proxy(o) {
        return it.proxy_define(o, key, desc);
    }
    it.try_define(o, key, desc)
}

/// `[[Delete]]` of own property `key`, shared by the `delete` operator, `Reflect.deleteProperty`,
/// the proxy fallthrough and the native property predicates. A refused delete is `false`.
// ponytail: sloppy semantics only; strict-mode code should throw a TypeError on a refused delete, but
// strictness is not tracked, so it never does.
pub(crate) fn delete_own(it: &mut Interp, o: &Obj, key: &str) -> R<bool> {
    let deleted = delete_own_ord(it, o, key)?;
    if deleted && o.args_mapped.get() {
        o.args_unmap(key);
    }
    Ok(deleted)
}

fn delete_own_ord(it: &mut Interp, o: &Obj, key: &str) -> R<bool> {
    if is_proxy(o) {
        return Ok(it.proxy_delete(o, key)?.unwrap_or(true));
    }
    if matches!(&*o.kind.borrow(), Kind::Global) {
        if let Some(sb) = crate::vm::sandbox_of(o) {
            if own_prop(it, &sb, key).is_some() {
                return delete_own(it, &sb, key);
            }
        }
        if let Some(deleted) = it.delete_global_binding(key) {
            // a property made with `Object.defineProperty(globalThis, ..)` also lives on the global object itself
            if deleted {
                o.remove_prop_if(key, true);
            }
            return Ok(deleted);
        }
        // a non-configurable builtin (`NaN`, `undefined`, `Infinity`) refuses the delete, as in Node
        if it.global_prop(key).is_some_and(|p| !p.configurable) {
            return Ok(false);
        }
    }
    // a typed array's element is never deletable; any other numeric key is not an own property
    if let Some(valid) = crate::typed::typed_own_key(o, key) {
        return Ok(!valid);
    }
    if crate::is_legacy_fn_key(o, key) {
        return Ok(false);
    }
    // a String object's `length` and index properties are non-configurable
    if let Kind::Wrapper(Value::Str(text)) = &*o.kind.borrow() {
        if key == "length" || array_index(key).is_some_and(|i| i < text.len16()) {
            return Ok(false);
        }
    }
    // a closure's `name`/`length` is synthesized on read (no `Prop`): deleting it records a tombstone
    if matches!(key, "name" | "length") && crate::synth_fn_own(o, key).is_some() {
        if o.frozen.get() || o.ext.get() == 2 {
            return Ok(false);
        }
        o.mark_synth_gone(key);
        return Ok(true);
    }
    if own_prop(it, o, key).is_none() {
        return Ok(true);
    }
    // array elements have no Prop: they are configurable unless the object is frozen or sealed
    if o.frozen.get() || o.ext.get() == 2 {
        return Ok(false);
    }
    // a side-table element carries its own [[Configurable]]
    if let Some(i) = array_index(key) {
        let entry = match &*o.kind.borrow() {
            Kind::Array(items) => array_entry(o, items, i),
            _ => None,
        };
        if let Some(e) = entry {
            if !e.configurable {
                return Ok(false);
            }
            if let Some(s) = o.sparse.get() {
                s.borrow_mut().elems.remove(&(i as u32));
            }
        }
    }
    if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
        if key == "length" {
            return Ok(false);
        }
        if let Some(i) = array_index(key) {
            match items.get_mut(i) {
                Some(slot) => *slot = Value::Hole,
                None => {
                    if let Some(s) = o.sparse.get() {
                        s.borrow_mut().elems.remove(&(i as u32));
                    }
                }
            }
        }
    }
    if !o.remove_prop_if(key, true) {
        return Ok(false);
    }
    if matches!(key, "name" | "length") && matches!(&*o.kind.borrow(), Kind::Closure { .. }) {
        o.mark_synth_gone(key);
    }
    if let Some(id) = crate::host::native_error_target(it, o, key) {
        crate::host::native_error_write(id, key, None);
    }
    Ok(true)
}

pub(crate) fn get_prototype_of(it: &mut Interp, o: &Obj) -> R<Value> {
    if is_proxy(o) {
        return Ok(it.proxy_get_prototype_of(o)?.unwrap_or(Value::Null));
    }
    Ok(o.proto.borrow().clone().map_or(Value::Null, Value::Object))
}

pub(crate) fn set_prototype_of(it: &mut Interp, o: &Obj, p: Option<Obj>) -> R<bool> {
    if is_proxy(o) {
        let pv = p.map_or(Value::Null, Value::Object);
        return Ok(it.proxy_set_prototype_of(o, &pv)?.unwrap_or(false));
    }
    let same = match (&*o.proto.borrow(), &p) {
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return Ok(true);
    }
    // %Object.prototype% is an immutable-prototype exotic object
    if Rc::ptr_eq(o, &it.object_proto) || !is_extensible(it, o)? {
        return Ok(false);
    }
    // a cycle through `o` is refused; a proxy on the new chain ends the walk (ponytail: not followed)
    let mut q = p.clone();
    while let Some(x) = q.take() {
        if Rc::ptr_eq(&x, o) {
            return Ok(false);
        }
        if is_proxy(&x) {
            break;
        }
        q = x.proto.borrow().clone();
    }
    *o.proto.borrow_mut() = p;
    Ok(true)
}

impl Interp {
    pub(crate) fn install_reflect(&mut self) {
        let object = self
            .lookup(&self.global.clone(), "Object")
            .unwrap_or(Value::Undefined);
        let grab = |it: &mut Interp, name: &str| it.get(&object, name).unwrap_or(Value::Undefined);
        let intr = Rc::new(Intrinsics {
            gopd: grab(self, "getOwnPropertyDescriptor"),
            gopn: grab(self, "getOwnPropertyNames"),
            gops: grab(self, "getOwnPropertySymbols"),
        });
        let r = self.plain();
        self.set_native(&r, "get", |it, _, args| {
            let o = obj(it, "get", &arg(args, 0))?;
            let key = it.prop_key(&arg(args, 1))?;
            let recv = args
                .get(2)
                .cloned()
                .unwrap_or_else(|| Value::Object(o.clone()));
            get(it, &o, &key, &recv)
        });
        {
            let i = intr.clone();
            self.set_native(&r, "set", move |it, _, args| {
                let o = obj(it, "set", &arg(args, 0))?;
                let key = it.prop_key(&arg(args, 1))?;
                let recv = args
                    .get(3)
                    .cloned()
                    .unwrap_or_else(|| Value::Object(o.clone()));
                Ok(Value::Bool(set(it, &o, &key, arg(args, 2), &recv, &i)?))
            });
        }
        self.set_native(&r, "has", |it, _, args| {
            let o = obj(it, "has", &arg(args, 0))?;
            let key = it.prop_key(&arg(args, 1))?;
            Ok(Value::Bool(it.has_property(&Value::Object(o), &key)?))
        });
        {
            let i = intr.clone();
            self.set_native(&r, "ownKeys", move |it, _, args| {
                let o = obj(it, "ownKeys", &arg(args, 0))?;
                if is_proxy(&o) {
                    let keys = it.proxy_own_keys(&o, false)?.unwrap_or_default();
                    return Ok(it.array(keys));
                }
                let names = it.call(&i.gopn, &Value::Undefined, &[Value::Object(o.clone())])?;
                let syms = it.call(&i.gops, &Value::Undefined, &[Value::Object(o.clone())])?;
                let mut keys = it.array_items(&names);
                keys.extend(it.array_items(&syms));
                Ok(it.array(keys))
            });
        }
        self.set_native(&r, "defineProperty", |it, _, args| {
            let o = obj(it, "defineProperty", &arg(args, 0))?;
            let key = it.prop_key(&arg(args, 1))?;
            let desc = arg(args, 2);
            Ok(Value::Bool(define(it, &o, &key, &desc)?))
        });
        {
            let i = intr.clone();
            self.set_native(&r, "getOwnPropertyDescriptor", move |it, _, args| {
                let o = obj(it, "getOwnPropertyDescriptor", &arg(args, 0))?;
                let key = it.prop_key(&arg(args, 1))?;
                let k = Value::Str((&*key).into());
                it.call(&i.gopd, &Value::Undefined, &[Value::Object(o), k])
            });
        }
        self.set_native(&r, "deleteProperty", |it, _, args| {
            let o = obj(it, "deleteProperty", &arg(args, 0))?;
            let key = it.prop_key(&arg(args, 1))?;
            Ok(Value::Bool(delete_own(it, &o, &key)?))
        });
        self.set_native(&r, "getPrototypeOf", |it, _, args| {
            let o = obj(it, "getPrototypeOf", &arg(args, 0))?;
            get_prototype_of(it, &o)
        });
        self.set_native(&r, "setPrototypeOf", |it, _, args| {
            let o = obj(it, "setPrototypeOf", &arg(args, 0))?;
            let p = match arg(args, 1) {
                Value::Object(p) if crate::proxy::is_obj(&arg(args, 1)) => Some(p),
                Value::Null => None,
                _ => {
                    return it.throw_error(
                        "TypeError",
                        "Object prototype may only be an Object or null",
                    )
                }
            };
            Ok(Value::Bool(set_prototype_of(it, &o, p)?))
        });
        self.set_native(&r, "isExtensible", |it, _, args| {
            let o = obj(it, "isExtensible", &arg(args, 0))?;
            Ok(Value::Bool(is_extensible(it, &o)?))
        });
        self.set_native(&r, "preventExtensions", |it, _, args| {
            let o = obj(it, "preventExtensions", &arg(args, 0))?;
            Ok(Value::Bool(prevent_extensions(it, &o)?))
        });
        self.set_native(&r, "apply", |it, _, args| {
            let f = arg(args, 0);
            if !f.is_callable() {
                return it.throw_error("TypeError", "Reflect.apply target is not a function");
            }
            let list = list_from(it, &arg(args, 2))?;
            it.call(&f, &arg(args, 1), &list)
        });
        self.set_native(&r, "construct", |it, _, args| {
            let target = arg(args, 0);
            if !target.is_constructor() {
                return it
                    .throw_error("TypeError", "Reflect.construct target is not a constructor");
            }
            let list = list_from(it, &arg(args, 1))?;
            let nt = args.get(2).cloned().unwrap_or_else(|| target.clone());
            if !nt.is_constructor() {
                return it.throw_error(
                    "TypeError",
                    "Reflect.construct newTarget is not a constructor",
                );
            }
            it.construct_with(&target, &list, &nt)
        });
        self.global.declare("Reflect", Value::Object(r), true);
        // namespace-like globals carry `Symbol.toStringTag` (Node prints them as `Object [Math] {}`)
        let tag = self.well_known_key("toStringTag");
        for name in ["Math", "JSON", "Reflect"] {
            if let Some(Value::Object(o)) = self.lookup(&self.global.clone(), name) {
                put_hidden(&o, &tag, Value::str(name));
            }
        }
    }
}
