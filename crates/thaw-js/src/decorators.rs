//! ECMAScript decorators (stage 3, 2023-05): the decorator expressions of a class and its elements are
//! evaluated in source order, then applied to the elements and finally to the class, each call getting
//! `(value, context)`. `eval_class` collects the elements into [`DecoMember`]s and calls
//! [`Interp::apply_member_decorators`] once every element exists.
//!
//! Not implemented: `Symbol.metadata` (the context's `metadata` object is per class and not reachable
//! from the class), and decorator evaluation is not interleaved with the computed keys.

use std::collections::HashMap;

use crate::*;

/// What a decorated class carries for its constructor: initializer wrappers and `addInitializer` callbacks.
#[derive(Default)]
pub(crate) struct DecoInfo {
    /// instance field (or accessor storage) key -> initializer functions `(value) -> value`
    pub field_inits: RefCell<HashMap<Rc<str>, Vec<Value>>>,
    /// instance field key -> `addInitializer` callbacks, run on the instance right after the field is defined
    pub field_post: RefCell<HashMap<Rc<str>, Vec<Value>>>,
    /// `addInitializer` callbacks of instance methods and accessors, run on each instance before its fields
    pub instance_extra: RefCell<Vec<Value>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemberKind {
    Method,
    Getter,
    Setter,
    Field,
    Accessor,
}

/// One decorated class element, as `eval_class` defined it.
pub(crate) struct DecoMember {
    pub decs: Vec<Value>,
    pub kind: MemberKind,
    /// the property key, or the per-evaluation private key
    pub key: Rc<str>,
    pub private: bool,
    pub is_static: bool,
    /// `context.name`
    pub name: Value,
    /// the method / getter / setter function
    pub func: Option<Value>,
    /// an `accessor`'s private storage key
    pub storage: Option<Rc<str>>,
}

/// What applying a member's decorators produced.
pub(crate) struct Applied {
    pub func: Option<Value>,
    pub get: Option<Value>,
    pub set: Option<Value>,
    pub inits: Vec<Value>,
    pub extra: Vec<Value>,
}

pub(crate) fn member_has_decorators(m: &a::ClassMember) -> bool {
    match m {
        a::ClassMember::Method(c) => !c.function.decorators.is_empty(),
        a::ClassMember::PrivateMethod(c) => !c.function.decorators.is_empty(),
        a::ClassMember::ClassProp(p) => !p.decorators.is_empty(),
        a::ClassMember::PrivateProp(p) => !p.decorators.is_empty(),
        a::ClassMember::AutoAccessor(p) => !p.decorators.is_empty(),
        _ => false,
    }
}

pub(crate) fn member_decorators(m: &a::ClassMember) -> &[a::Decorator] {
    match m {
        a::ClassMember::Method(c) => &c.function.decorators,
        a::ClassMember::PrivateMethod(c) => &c.function.decorators,
        a::ClassMember::ClassProp(p) => &p.decorators,
        a::ClassMember::PrivateProp(p) => &p.decorators,
        a::ClassMember::AutoAccessor(p) => &p.decorators,
        _ => &[],
    }
}

impl Interp {
    /// The default getter and setter of an `accessor`: they read and write its private storage slot.
    pub(crate) fn accessor_pair(&mut self, storage: &Rc<str>) -> (Value, Value) {
        let k = storage.clone();
        let get = self.native(move |it, this, _| it.private_get(this, &k));
        let k = storage.clone();
        let set = self.native(move |it, this, args| {
            it.private_set(this, &k, arg(args, 0))?;
            Ok(Value::Undefined)
        });
        (get, set)
    }

    /// The decorator expressions' values, in source order.
    pub(crate) fn eval_decorators(
        &mut self,
        decs: &[a::Decorator],
        scope: &Rc<Scope>,
    ) -> R<Vec<Value>> {
        let mut out = Vec::with_capacity(decs.len());
        for d in decs {
            out.push(self.eval(&d.expr, scope)?);
        }
        Ok(out)
    }

    /// `context.addInitializer`: collects callbacks until the decorator call that received it returns.
    fn add_initializer(&mut self, extra: &Rc<RefCell<Vec<Value>>>, done: &Rc<Cell<bool>>) -> Value {
        let (extra, done) = (extra.clone(), done.clone());
        self.native(move |it, _, args| {
            if done.get() {
                return it.throw_error(
                    "TypeError",
                    "Cannot add initializers after decoration has finished",
                );
            }
            let f = arg(args, 0);
            if !f.is_callable() {
                return it.throw_error("TypeError", "addInitializer expects a function");
            }
            extra.borrow_mut().push(f);
            Ok(Value::Undefined)
        })
    }

    /// `context.access` of an element: `has`, and `get` / `set` as the element allows.
    fn decorator_access(&mut self, kind: MemberKind, key: &Rc<str>, private: bool) -> Value {
        let access = self.plain();
        let k = key.clone();
        let has = if private {
            self.native(move |_, _, args| {
                Ok(Value::Bool(
                    matches!(arg(args, 0), Value::Object(o) if o.position(&k).is_some()),
                ))
            })
        } else {
            self.native(move |it, _, args| {
                let o = arg(args, 0);
                if !matches!(o, Value::Object(_)) {
                    return it.throw_error("TypeError", "Cannot use 'in' on a non-object");
                }
                Ok(Value::Bool(it.has_property(&o, &k)?))
            })
        };
        put(&access, "has", has);
        if kind != MemberKind::Setter {
            let k = key.clone();
            let get = self.native(move |it, _, args| {
                let o = arg(args, 0);
                if private {
                    it.private_get(&o, &k)
                } else {
                    it.get(&o, &k)
                }
            });
            put(&access, "get", get);
        }
        if matches!(
            kind,
            MemberKind::Setter | MemberKind::Field | MemberKind::Accessor
        ) {
            let k = key.clone();
            let set = self.native(move |it, _, args| {
                let (o, v) = (arg(args, 0), arg(args, 1));
                if private {
                    it.private_set(&o, &k, v)?;
                } else {
                    it.set(&o, &k, v)?;
                }
                Ok(Value::Undefined)
            });
            put(&access, "set", set);
        }
        Value::Object(access)
    }

    /// The context object a decorator call receives.
    fn decorator_context(
        &mut self,
        kind: &str,
        name: Value,
        element: Option<(bool, bool, Value)>,
        metadata: &Value,
        extra: &Rc<RefCell<Vec<Value>>>,
        done: &Rc<Cell<bool>>,
    ) -> Value {
        let ctx = self.plain();
        put(&ctx, "kind", Value::str(kind));
        put(&ctx, "name", name);
        if let Some((is_static, private, access)) = element {
            put(&ctx, "access", access);
            put(&ctx, "static", Value::Bool(is_static));
            put(&ctx, "private", Value::Bool(private));
        }
        put(&ctx, "metadata", metadata.clone());
        let add = self.add_initializer(extra, done);
        put(&ctx, "addInitializer", add);
        Value::Object(ctx)
    }

    /// Applies the class decorators (last first) to `class`: the replacement class, or `class` itself.
    pub(crate) fn apply_class_decorators(
        &mut self,
        decs: &[Value],
        class: Value,
        name: &Option<Rc<str>>,
        metadata: &Value,
        extra: &Rc<RefCell<Vec<Value>>>,
    ) -> R<Value> {
        let mut cur = class;
        let name_v = match name {
            Some(n) => Value::Str((&**n).into()),
            None => Value::Undefined,
        };
        for d in decs.iter().rev() {
            let done = Rc::new(Cell::new(false));
            let ctx = self.decorator_context("class", name_v.clone(), None, metadata, extra, &done);
            let r = self.call(d, &Value::Undefined, &[cur.clone(), ctx])?;
            done.set(true);
            match r {
                Value::Undefined => {}
                r if r.is_constructor() => cur = r,
                _ => {
                    return self.throw_error(
                        "TypeError",
                        "A class decorator must return a constructor or undefined",
                    )
                }
            }
        }
        Ok(cur)
    }

    /// Applies the decorators of one element (last first) to its current value.
    pub(crate) fn apply_member_decorators(
        &mut self,
        m: &DecoMember,
        metadata: &Value,
    ) -> R<Applied> {
        let extra = Rc::new(RefCell::new(Vec::new()));
        let kind_name = match m.kind {
            MemberKind::Method => "method",
            MemberKind::Getter => "getter",
            MemberKind::Setter => "setter",
            MemberKind::Field => "field",
            MemberKind::Accessor => "accessor",
        };
        let access_key = m.storage.clone().unwrap_or_else(|| m.key.clone());
        let access_private = m.private || m.storage.is_some();
        let mut out = Applied {
            func: m.func.clone(),
            get: None,
            set: None,
            inits: Vec::new(),
            extra: Vec::new(),
        };
        // an `accessor` hands the decorators its `{ get, set }` pair
        let (mut get, mut set) = (None, None);
        if m.kind == MemberKind::Accessor {
            let (g, s) = self.accessor_pair(m.storage.as_ref().expect("accessor storage"));
            (get, set) = (Some(g), Some(s));
        }
        for d in m.decs.iter().rev() {
            let done = Rc::new(Cell::new(false));
            let access = self.decorator_access(m.kind, &access_key, access_private);
            let ctx = self.decorator_context(
                kind_name,
                m.name.clone(),
                Some((m.is_static, m.private, access)),
                metadata,
                &extra,
                &done,
            );
            let value = match m.kind {
                MemberKind::Method | MemberKind::Getter | MemberKind::Setter => {
                    out.func.clone().unwrap_or(Value::Undefined)
                }
                MemberKind::Field => Value::Undefined,
                MemberKind::Accessor => {
                    let pair = self.plain();
                    put(&pair, "get", get.clone().unwrap_or(Value::Undefined));
                    put(&pair, "set", set.clone().unwrap_or(Value::Undefined));
                    Value::Object(pair)
                }
            };
            let r = self.call(d, &Value::Undefined, &[value, ctx])?;
            done.set(true);
            if matches!(r, Value::Undefined) {
                continue;
            }
            match m.kind {
                MemberKind::Method | MemberKind::Getter | MemberKind::Setter => {
                    if !r.is_callable() {
                        return self.throw_error(
                            "TypeError",
                            "A method decorator must return a function or undefined",
                        );
                    }
                    out.func = Some(r);
                }
                MemberKind::Field => {
                    if !r.is_callable() {
                        return self.throw_error(
                            "TypeError",
                            "A field decorator must return a function or undefined",
                        );
                    }
                    out.inits.push(r);
                }
                MemberKind::Accessor => {
                    if !matches!(r, Value::Object(_)) {
                        return self.throw_error(
                            "TypeError",
                            "An accessor decorator must return an object or undefined",
                        );
                    }
                    for (prop, slot) in [("get", &mut get), ("set", &mut set)] {
                        match self.get(&r, prop)? {
                            Value::Undefined => {}
                            f if f.is_callable() => *slot = Some(f),
                            _ => {
                                return self.throw_error(
                                    "TypeError",
                                    &format!("An accessor decorator's {prop} must be a function"),
                                )
                            }
                        }
                    }
                    match self.get(&r, "init")? {
                        Value::Undefined => {}
                        f if f.is_callable() => out.inits.push(f),
                        _ => {
                            return self.throw_error(
                                "TypeError",
                                "An accessor decorator's init must be a function",
                            )
                        }
                    }
                }
            }
        }
        out.get = get;
        out.set = set;
        out.extra = extra.borrow().clone();
        Ok(out)
    }

    /// `value` passed through the initializer functions, each called with `this`.
    pub(crate) fn run_initializers(
        &mut self,
        inits: &[Value],
        this: &Value,
        mut value: Value,
    ) -> R<Value> {
        for f in inits {
            value = self.call(f, this, &[value])?;
        }
        Ok(value)
    }
}
