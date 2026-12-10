//! Generators and async generators, built on the coroutine machinery of `eventloop.rs`.
//!
//! A generator object owns a lazily started coroutine thread; `next` / `throw` / `return` resume
//! it with a [`Resume`] and wait for the next [`Yield`]. Async generators queue their requests and
//! are driven from the event loop (an `await` inside the body suspends the driver, not the caller).
//! ponytail: one OS thread per started generator that is not run to completion (parked until exit).

use crate::builtin_table::set_fn_head;
use crate::co::{Resume, Yield};
use crate::eventloop::Co;
use crate::*;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GStatus {
    Start,
    Suspended,
    Running,
    Done,
}

#[derive(Clone, Copy)]
pub(crate) enum Req {
    Next,
    Throw,
    Return,
}

/// A generator that has not started: its function, its definition and the frame bound at the call (`this`,
/// `arguments` and the parameters live in it). Each field is one `Rc` clone (`def` is not a node: it is
/// read by `gc::obj_edges` only through its sole-owner rule, and a clone held here makes that rule fail).
pub(crate) struct GenStart {
    pub(crate) f: Value,
    pub(crate) def: Rc<FuncDef>,
    pub(crate) frame: Rc<Scope>,
}

pub(crate) struct GenData {
    pub(crate) status: Cell<GStatus>,
    pub(crate) start: RefCell<Option<GenStart>>,
    pub(crate) co: RefCell<Option<Rc<Co>>>,
    pub(crate) queue: RefCell<VecDeque<(Req, Value, Obj)>>,
    /// An async generator object: the `next`/`throw`/`return` of the other kind reject it as a receiver.
    pub(crate) is_async: bool,
}

fn gen_data(this: &Value) -> Option<Rc<GenData>> {
    match this {
        Value::Object(o) => match &*o.kind.borrow() {
            Kind::Generator(g) => Some(g.clone()),
            _ => None,
        },
        _ => None,
    }
}

impl Interp {
    pub(crate) fn iter_result(&self, v: Value, done: bool) -> Value {
        let o = self.plain();
        put(&o, "value", v);
        put(&o, "done", Value::Bool(done));
        Value::Object(o)
    }

    pub(crate) fn well_known_key(&mut self, name: &str) -> Rc<str> {
        let sym = self
            .lookup(&self.global.clone(), "Symbol")
            .unwrap_or(Value::Undefined);
        let tag = self.get(&sym, name).unwrap_or(Value::Undefined);
        self.key_of(&tag)
    }

    pub(crate) fn install_generators(&mut self) {
        let gp = self.plain();
        let agp = self.plain();
        self.rt.generator_proto = Some(gp.clone());
        self.rt.async_generator_proto = Some(agp.clone());
        self.install_function_kinds(&gp, &agp);
        // %AsyncIteratorPrototype%, the prototype of %AsyncGeneratorPrototype%: `[Symbol.asyncIterator]() { return this }`
        let aip = self.plain();
        *agp.proto.borrow_mut() = Some(aip.clone());
        let async_iter = self.native(|_, this, _| Ok(this.clone()));
        put_hidden(&aip, &self.well_known_key("asyncIterator"), async_iter);
        for (proto, asyn) in [(&gp, false), (&agp, true)] {
            for (name, req) in [
                ("next", Req::Next),
                ("throw", Req::Throw),
                ("return", Req::Return),
            ] {
                let f = self.native(move |it, this, args| {
                    let Some(g) = gen_data(this).filter(|g| g.is_async == asyn) else {
                        if asyn {
                            // an invalid receiver of an async generator method is a rejected promise
                            let p = it.new_promise();
                            let e = it.make_error(
                                "TypeError",
                                &format!("{name} method called on incompatible receiver"),
                            )?;
                            it.reject_promise(&p, e);
                            return Ok(Value::Object(p));
                        }
                        return it.throw_error(
                            "TypeError",
                            &format!("{name} method called on incompatible receiver"),
                        );
                    };
                    let v = arg(args, 0);
                    if asyn {
                        let Value::Object(o) = this else {
                            unreachable!()
                        };
                        it.agen_enqueue(o, &g, req, v)
                    } else {
                        it.gen_resume(&g, req, v)
                    }
                });
                if let Value::Object(o) = &f {
                    set_fn_head(o, name, 1.0);
                }
                put_hidden(proto, name, f);
            }
            let key = self.well_known_key(if asyn { "asyncIterator" } else { "iterator" });
            let me = self.native(|_, this, _| Ok(this.clone()));
            put_hidden(proto, &key, me);
            let tag = self.well_known_key("toStringTag");
            let name = if asyn { "AsyncGenerator" } else { "Generator" };
            put_with(proto, &tag, Value::str(name), false, false, true);
        }
    }

    /// %GeneratorFunction.prototype%, %AsyncFunction.prototype% and %AsyncGeneratorFunction.prototype%
    /// (the [[Prototype]] of generator, async and async generator functions), each with its
    /// `GeneratorFunction` / `AsyncFunction` / `AsyncGeneratorFunction` constructor (not a global). The
    /// generator ones link to %GeneratorPrototype% / %AsyncGeneratorPrototype% both ways.
    fn install_function_kinds(&mut self, gp: &Obj, agp: &Obj) {
        let fp = self.function_proto.clone();
        let function_ctor = self.lookup(&self.global.clone(), "Function");
        let kinds = [
            ("GeneratorFunction", "function*", Some(gp)),
            ("AsyncFunction", "async function", None),
            ("AsyncGeneratorFunction", "async function*", Some(agp)),
        ];
        let tag = self.well_known_key("toStringTag");
        for (name, keyword, instances) in kinds {
            let proto = new_obj(Some(fp.clone()), Kind::Plain);
            let ctor = self.native(move |it, _, args| {
                let src = crate::builtins::dynamic_function_source(it, args)?;
                it.eval_function(&format!("{keyword} {src}"))
            });
            let Value::Object(c) = &ctor else {
                unreachable!("a native is an object")
            };
            *c.proto.borrow_mut() = match &function_ctor {
                Some(Value::Object(f)) => Some(f.clone()),
                _ => Some(fp.clone()),
            };
            set_fn_head(c, name, 1.0);
            put_with(
                c,
                "prototype",
                Value::Object(proto.clone()),
                false,
                false,
                false,
            );
            put_with(&proto, "constructor", ctor.clone(), false, false, true);
            put_with(&proto, &tag, Value::str(name), false, false, true);
            if let Some(instances) = instances {
                put_with(
                    &proto,
                    "prototype",
                    Value::Object(instances.clone()),
                    false,
                    false,
                    true,
                );
                put_with(
                    instances,
                    "constructor",
                    Value::Object(proto.clone()),
                    false,
                    false,
                    true,
                );
            }
            match name {
                "GeneratorFunction" => self.rt.generator_function_proto = Some(proto),
                "AsyncFunction" => self.rt.async_function_proto = Some(proto),
                _ => self.rt.async_generator_function_proto = Some(proto),
            }
        }
    }

    pub(crate) fn make_generator(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
    ) -> R<Value> {
        // FunctionDeclarationInstantiation runs at the call, so a parameter error throws from the call itself
        // (sync and async generators alike). It runs before `prototype` is read, as the spec orders it.
        let caller_run = std::mem::replace(&mut self.run_id, def.src.0);
        let frame = self.bind_frame(f, def, scope, this, args, None);
        self.run_id = caller_run;
        let frame = frame?;
        gc_registry::capture_scope(&frame);
        let proto = match self.get(f, "prototype")? {
            Value::Object(p) if !is_symbol_object(&Value::Object(p.clone())) => Some(p),
            _ => {
                // the default is the generator prototype of the function's own realm
                let (is_async, realm) = (def.is_async, crate::vm::function_realm(self, f)?);
                crate::vm::with_realm(self, realm, |i| {
                    if is_async {
                        i.rt.async_generator_proto.clone()
                    } else {
                        i.rt.generator_proto.clone()
                    }
                })
                .flatten()
                .or_else(|| {
                    if def.is_async {
                        self.rt.async_generator_proto.clone()
                    } else {
                        self.rt.generator_proto.clone()
                    }
                })
            }
        };
        let data = Rc::new(GenData {
            status: Cell::new(GStatus::Start),
            start: RefCell::new(Some(GenStart {
                f: f.clone(),
                def: def.clone(),
                frame,
            })),
            co: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            is_async: def.is_async,
        });
        Ok(Value::Object(new_obj(proto, Kind::Generator(data))))
    }

    // ----- sync generators -----

    pub(crate) fn gen_resume(&mut self, g: &Rc<GenData>, req: Req, v: Value) -> R<Value> {
        let status = g.status.get();
        if status == GStatus::Running {
            return self.throw_error("TypeError", "Generator is already running");
        }
        if status == GStatus::Start && !matches!(req, Req::Next) {
            g.status.set(GStatus::Done);
            g.start.borrow_mut().take();
        }
        if g.status.get() == GStatus::Done {
            return match req {
                Req::Next => Ok(self.iter_result(Value::Undefined, true)),
                Req::Return => Ok(self.iter_result(v, true)),
                Req::Throw => Err(Ctl::Throw(v)),
            };
        }
        let (co, snap) = if status == GStatus::Start {
            let st = g.start.borrow_mut().take().expect("generator start state");
            let promise = self.new_promise();
            let r = self.new_co(
                &st.f,
                &st.def,
                &st.frame,
                &Value::Undefined,
                &[],
                promise,
                None,
            );
            match r {
                Ok((co, snap)) => {
                    *g.co.borrow_mut() = Some(co.clone());
                    (co, snap)
                }
                Err(e) => {
                    g.status.set(GStatus::Done);
                    return Err(e);
                }
            }
        } else {
            let co =
                g.co.borrow()
                    .clone()
                    .expect("suspended generator coroutine");
            self.rt.cur_co.push(co.ctx.clone());
            let snap = self.snapshot();
            let resume = match req {
                Req::Next => Resume::Value(v),
                Req::Throw => Resume::Throw(v),
                Req::Return => Resume::Return(v),
            };
            self.frames_resume(&co.ctx);
            co.link.send(self as *mut Interp as usize, resume);
            (co, snap)
        };
        g.status.set(GStatus::Running);
        let y = co.link.recv(self as *mut Interp as usize);
        self.frames_return(&co.ctx);
        self.restore(snap);
        self.rt.cur_co.pop();
        match y {
            Some(Yield::Yielded(v)) => {
                g.status.set(GStatus::Suspended);
                // `yield*` of a sync generator hands the inner iterator's result object out as it is
                if std::mem::take(&mut self.rt.yield_passthrough) {
                    return Ok(v);
                }
                Ok(self.iter_result(v, false))
            }
            Some(Yield::Done(r)) => {
                g.status.set(GStatus::Done);
                *g.co.borrow_mut() = None;
                Ok(self.iter_result(r?, true))
            }
            Some(Yield::Await(_)) => {
                g.status.set(GStatus::Done);
                unsupported("await")
            }
            None => panic!("generator thread terminated unexpectedly"),
        }
    }

    // ----- async generators -----

    fn agen_enqueue(&mut self, gobj: &Obj, g: &Rc<GenData>, req: Req, v: Value) -> R<Value> {
        let p = self.new_promise();
        g.queue.borrow_mut().push_back((req, v, p.clone()));
        self.agen_drive(gobj, g)?;
        Ok(Value::Object(p))
    }

    fn agen_drive(&mut self, gobj: &Obj, g: &Rc<GenData>) -> R<()> {
        loop {
            if g.status.get() == GStatus::Running {
                return Ok(());
            }
            let front = g.queue.borrow().front().cloned();
            let Some((req, v, p)) = front else {
                return Ok(());
            };
            if g.status.get() == GStatus::Start && !matches!(req, Req::Next) {
                g.status.set(GStatus::Done);
                g.start.borrow_mut().take();
            }
            match g.status.get() {
                GStatus::Done => {
                    g.queue.borrow_mut().pop_front();
                    match req {
                        Req::Next => {
                            let r = self.iter_result(Value::Undefined, true);
                            self.resolve_promise(&p, r)?;
                        }
                        Req::Return => {
                            // AsyncGeneratorAwaitReturn: later requests wait (`Running`) until the value settles
                            g.status.set(GStatus::Running);
                            match self.promise_resolve_value(v) {
                                Err(Ctl::Throw(e)) => {
                                    g.status.set(GStatus::Done);
                                    self.reject_promise(&p, e);
                                }
                                Err(e) => return Err(e),
                                Ok(pr) => {
                                    let (g1, o1, p1) = (g.clone(), gobj.clone(), p.clone());
                                    let on_ful = self.native(move |it, _, a| {
                                        g1.status.set(GStatus::Done);
                                        let r = it.iter_result(arg(a, 0), true);
                                        it.resolve_promise(&p1, r)?;
                                        it.agen_drive(&o1, &g1)?;
                                        Ok(Value::Undefined)
                                    });
                                    let (g2, o2, p2) = (g.clone(), gobj.clone(), p.clone());
                                    let on_rej = self.native(move |it, _, a| {
                                        g2.status.set(GStatus::Done);
                                        it.reject_promise(&p2, arg(a, 0));
                                        it.agen_drive(&o2, &g2)?;
                                        Ok(Value::Undefined)
                                    });
                                    self.promise_then_native(&Value::Object(pr), on_ful, on_rej);
                                }
                            }
                        }
                        Req::Throw => self.reject_promise(&p, v),
                    }
                }
                GStatus::Start => {
                    let st = g.start.borrow_mut().take().expect("generator start state");
                    let promise = self.new_promise();
                    let r = self.new_co(
                        &st.f,
                        &st.def,
                        &st.frame,
                        &Value::Undefined,
                        &[],
                        promise,
                        Some(gobj.clone()),
                    );
                    let (co, snap) = match r {
                        Ok(x) => x,
                        Err(e) => {
                            g.status.set(GStatus::Done);
                            return Err(e);
                        }
                    };
                    *g.co.borrow_mut() = Some(co.clone());
                    g.status.set(GStatus::Running);
                    return self.co_wait(&co, snap);
                }
                _ => {
                    let co =
                        g.co.borrow()
                            .clone()
                            .expect("suspended generator coroutine");
                    g.status.set(GStatus::Running);
                    let resume = match req {
                        Req::Next => Resume::Value(v),
                        Req::Throw => Resume::Throw(v),
                        Req::Return => Resume::Return(v),
                    };
                    return self.co_step(&co, resume);
                }
            }
        }
    }

    pub(crate) fn agen_yielded(&mut self, co: &Rc<Co>, v: Value) -> R<()> {
        let gobj = co.gen.clone().expect("async generator");
        let g = gen_data(&Value::Object(gobj.clone())).expect("generator data");
        g.status.set(GStatus::Suspended);
        if let Some((_, _, p)) = g.queue.borrow_mut().pop_front() {
            let r = self.iter_result(v, false);
            self.resolve_promise(&p, r)?;
        }
        self.agen_drive(&gobj, &g)
    }

    pub(crate) fn agen_done(&mut self, co: &Rc<Co>, r: R<Value>) -> R<()> {
        let gobj = co.gen.clone().expect("async generator");
        let g = gen_data(&Value::Object(gobj.clone())).expect("generator data");
        g.status.set(GStatus::Done);
        *g.co.borrow_mut() = None;
        let front = g.queue.borrow_mut().pop_front();
        if let Some((_, _, p)) = front {
            match r {
                Ok(v) => {
                    let r = self.iter_result(v, true);
                    self.resolve_promise(&p, r)?;
                }
                Err(Ctl::Throw(e)) => self.reject_promise(&p, e),
                Err(other) => return Err(other),
            }
        }
        self.agen_drive(&gobj, &g)
    }

    // ----- inside the generator body -----

    fn yield_raw(&mut self, v: Value) -> R<Resume> {
        let Some(ctx) = self.rt.cur_co.last().cloned() else {
            return unsupported("yield");
        };
        let snap = self.snapshot();
        self.frames_suspend(&ctx);
        let msg = ctx
            .inside
            .suspend(self as *mut Interp as usize, Yield::Yielded(v));
        self.restore(snap);
        Ok(msg)
    }

    pub(crate) fn yield_value(&mut self, v: Value) -> R<Value> {
        let agen = self.rt.cur_co.last().is_some_and(|c| c.agen);
        let v = if agen { self.await_value(v)? } else { v };
        match self.yield_raw(v)? {
            Resume::Value(v) => Ok(v),
            Resume::Throw(e) => Err(Ctl::Throw(e)),
            Resume::Return(v) => {
                let v = if agen { self.await_value(v)? } else { v };
                Err(Ctl::Return(v))
            }
        }
    }

    /// One AsyncFromSyncIterator step as `for await` sees it: `valueWrapper = PromiseResolve(%Promise%, value)`
    /// whose settlement resolves the step's own promise one tick later, which is then awaited (two ticks and two
    /// constructor lookups for a promise value). Yields the awaited value.
    pub(crate) fn async_from_sync_value(&mut self, value: Value) -> R<Value> {
        let step = self.new_promise();
        let wrapper = match self.promise_resolve_value(value) {
            Ok(w) => w,
            // an abrupt PromiseResolve rejects the step's promise, which is still awaited
            Err(Ctl::Throw(e)) => {
                self.reject_promise(&step, e);
                return self.await_value(Value::Object(step));
            }
            Err(e) => return Err(e),
        };
        let (s1, s2) = (step.clone(), step.clone());
        let on_ful = self.native(move |it, _, a| {
            it.resolve_promise(&s1, arg(a, 0))?;
            Ok(Value::Undefined)
        });
        let on_rej = self.native(move |it, _, a| {
            it.reject_promise(&s2, arg(a, 0));
            Ok(Value::Undefined)
        });
        self.promise_then_native(&Value::Object(wrapper), on_ful, on_rej);
        self.await_value(Value::Object(step))
    }

    /// AsyncIteratorClose body: `GetMethod(iterator, "return")`, its call, the await and the object check.
    pub(crate) fn async_iterator_close(&mut self, iterator: &Value) -> R<()> {
        let ret = self.get(iterator, "return")?;
        if matches!(ret, Value::Undefined | Value::Null) {
            return Ok(());
        }
        if !ret.is_callable() {
            return self.throw_error("TypeError", "iterator.return is not a function");
        }
        let r = self.call(&ret, iterator, &[])?;
        let r = self.await_value(r)?;
        if !matches!(r, Value::Object(_)) {
            return self.throw_error("TypeError", "Iterator result is not an object");
        }
        Ok(())
    }

    /// `(iterator, next)` of a `Symbol.asyncIterator` iterable; `None` if it has none.
    pub(crate) fn get_async_iterator(&mut self, iterable: &Value) -> R<Option<(Value, Value)>> {
        if !matches!(iterable, Value::Object(_)) {
            return Ok(None);
        }
        let key = self.well_known_key("asyncIterator");
        let method = self.get(iterable, &key)?;
        // GetMethod: undefined and null mean "none"; anything else that is not callable is a TypeError
        if matches!(method, Value::Undefined | Value::Null) {
            return Ok(None);
        }
        if !method.is_callable() {
            return self.throw_error("TypeError", "Symbol.asyncIterator is not a function");
        }
        let iter = self.call(&method, iterable, &[])?;
        if !matches!(iter, Value::Object(_)) {
            return self.throw_error(
                "TypeError",
                "Result of the Symbol.asyncIterator method is not an object",
            );
        }
        let next = self.get(&iter, "next")?;
        Ok(Some((iter, next)))
    }

    pub(crate) fn yield_star(&mut self, iterable: Value) -> R<Value> {
        let agen = self.rt.cur_co.last().is_some_and(|c| c.agen);
        if !agen {
            if let Some(mut items) = self.iter_items_live(&iterable) {
                while let Some(item) = items.next(self) {
                    self.yield_value(item)?;
                }
                return Ok(Value::Undefined);
            }
        }
        let (iter, next, async_iter) = match if agen {
            self.get_async_iterator(&iterable)?
        } else {
            None
        } {
            Some((i, n)) => (i, n, true),
            None => match self.get_iterator(&iterable)? {
                Some((i, n)) => (i, n, false),
                None => return self.throw_error("TypeError", "yield* operand is not iterable"),
            },
        };
        let mut received = Resume::Value(Value::Undefined);
        loop {
            let r = match received {
                Resume::Value(v) => self.call(&next, &iter, &[v])?,
                Resume::Throw(e) => {
                    let t = self.get(&iter, "throw")?;
                    if !t.is_callable() {
                        if async_iter {
                            self.close_iterator(&iter);
                        } else {
                            // IteratorClose with a normal completion: an error from `return` replaces the TypeError
                            self.iterator_close(&iter, false)?;
                        }
                        return self.throw_error(
                            "TypeError",
                            "The iterator does not provide a 'throw' method",
                        );
                    }
                    self.call(&t, &iter, &[e])?
                }
                Resume::Return(v) => {
                    let rf = self.get(&iter, "return")?;
                    if !rf.is_callable() {
                        // an async generator awaits the value it returns past an iterator without `return`
                        let v = if agen { self.await_value(v)? } else { v };
                        return Err(Ctl::Return(v));
                    }
                    let r = self.call(&rf, &iter, &[v])?;
                    let r = if async_iter { self.await_value(r)? } else { r };
                    if !matches!(r, Value::Object(_)) {
                        return self.throw_error("TypeError", "Iterator result is not an object");
                    }
                    if self.get(&r, "done")?.truthy() {
                        let value = self.get(&r, "value")?;
                        let value = if agen && !async_iter {
                            self.await_value(value)?
                        } else {
                            value
                        };
                        return Err(Ctl::Return(value));
                    }
                    received = self.yield_inner_result(&iter, r, agen, async_iter)?;
                    received = self.unwrap_resumption(agen, received)?;
                    continue;
                }
            };
            let r = if async_iter { self.await_value(r)? } else { r };
            if !matches!(r, Value::Object(_)) {
                return self.throw_error("TypeError", "Iterator result is not an object");
            }
            if self.get(&r, "done")?.truthy() {
                let value = self.get(&r, "value")?;
                // a sync iterator under an async generator is wrapped (AsyncFromSyncIterator): its value is awaited
                return if agen && !async_iter {
                    self.await_value(value)
                } else {
                    Ok(value)
                };
            }
            received = self.yield_inner_result(&iter, r, agen, async_iter)?;
            received = self.unwrap_resumption(agen, received)?;
        }
    }

    /// AsyncGeneratorUnwrapYieldResumption: a `return` resumption of an async generator awaits its value; a
    /// rejection becomes a throw completion at the yield.
    fn unwrap_resumption(&mut self, agen: bool, r: Resume) -> R<Resume> {
        match r {
            Resume::Return(v) if agen => match self.await_value(v) {
                Ok(v) => Ok(Resume::Return(v)),
                Err(Ctl::Throw(e)) => Ok(Resume::Throw(e)),
                Err(e) => Err(e),
            },
            other => Ok(other),
        }
    }

    /// Hands the inner iterator's result `r` on: an async generator yields its `value` (awaited first when the
    /// iterator is a sync one: a rejection closes that iterator and throws into the generator), a sync generator
    /// yields the result object itself (GeneratorYield(innerResult)), whose `value` is not read.
    fn yield_inner_result(
        &mut self,
        iter: &Value,
        r: Value,
        agen: bool,
        async_iter: bool,
    ) -> R<Resume> {
        if agen {
            let value = self.get(&r, "value")?;
            let value = if async_iter {
                value
            } else {
                match self.await_value(value) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = self.iterator_close(iter, true);
                        return Err(e);
                    }
                }
            };
            self.yield_raw(value)
        } else {
            self.rt.yield_passthrough = true;
            self.yield_raw(r)
        }
    }
}
