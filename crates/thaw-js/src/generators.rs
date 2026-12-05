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

/// `%AsyncFromSyncIteratorPrototype%` (what `for await` / `yield*` wrap a sync iterator in) and
/// `%AsyncIteratorPrototype%[Symbol.asyncDispose]`, as JS over captured Promise intrinsics.
pub(crate) const ASYNC_ITER_PRELUDE: &str = r#"
(function () {
  var P = Promise, resolveP = P.resolve, thenP = P.prototype.then, rApply = Reflect.apply;
  var wmGet = WeakMap.prototype.get, wmSet = WeakMap.prototype.set;
  var records = new WeakMap();
  var AIP = Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype));
  function isObject(x) { return x !== null && (typeof x === 'object' || typeof x === 'function'); }
  function cap() {
    var c = {};
    c.promise = new P(function (res, rej) { c.resolve = res; c.reject = rej; });
    return c;
  }
  // IteratorClose for a throw completion: errors from `return` are dropped
  function closeQuiet(iterator) {
    try { var r = iterator.return; if (r !== undefined && r !== null) rApply(r, iterator, []); } catch (e) {}
  }
  function continuation(result, pc, iterator, closeOnRejection) {
    var done, value, wrapper;
    try { done = !!result.done; value = result.value; } catch (e) { pc.reject(e); return pc.promise; }
    try { wrapper = rApply(resolveP, P, [value]); }
    catch (e) {
      if (!done && closeOnRejection) closeQuiet(iterator);
      pc.reject(e); return pc.promise;
    }
    var closing = !done && closeOnRejection;
    thenP.call(wrapper,
      function (v) { pc.resolve({ value: v, done: done }); },
      function (err) { if (closing) closeQuiet(iterator); pc.reject(err); });
    return pc.promise;
  }
  var AFSP = Object.create(AIP);
  function def(o, name, f) { Object.defineProperty(o, name, { value: f, writable: true, enumerable: false, configurable: true }); }
  def(AFSP, 'next', { next: function (value) {
    var pc = cap(), rec = rApply(wmGet, records, [this]), result;
    try {
      result = arguments.length ? rApply(rec.next, rec.iterator, [value]) : rApply(rec.next, rec.iterator, []);
      if (!isObject(result)) throw new TypeError('Iterator result ' + String(result) + ' is not an object');
    } catch (e) { pc.reject(e); return pc.promise; }
    return continuation(result, pc, rec.iterator, true);
  } }.next);
  def(AFSP, 'return', { return: function (value) {
    var pc = cap(), rec = rApply(wmGet, records, [this]), it = rec.iterator, result;
    try {
      var ret = it.return;
      if (ret === undefined || ret === null) { pc.resolve({ value: value, done: true }); return pc.promise; }
      if (typeof ret !== 'function') throw new TypeError('Iterator return is not a function');
      result = arguments.length ? rApply(ret, it, [value]) : rApply(ret, it, []);
      if (!isObject(result)) throw new TypeError('Iterator result ' + String(result) + ' is not an object');
    } catch (e) { pc.reject(e); return pc.promise; }
    return continuation(result, pc, it, false);
  } }.return);
  def(AFSP, 'throw', { throw: function (value) {
    var pc = cap(), rec = rApply(wmGet, records, [this]), it = rec.iterator, result;
    try {
      var thr = it.throw;
      if (thr === undefined || thr === null) {
        // the sync iterator is closed, then the request fails with a TypeError (the protocol was violated)
        var ret = it.return;
        if (ret !== undefined && ret !== null) {
          var r = rApply(ret, it, []);
          if (!isObject(r)) throw new TypeError('Iterator result ' + String(r) + ' is not an object');
        }
        throw new TypeError('The iterator does not provide a \'throw\' method');
      }
      if (typeof thr !== 'function') throw new TypeError('Iterator throw is not a function');
      result = arguments.length ? rApply(thr, it, [value]) : rApply(thr, it, []);
      if (!isObject(result)) throw new TypeError('Iterator result ' + String(result) + ' is not an object');
    } catch (e) { pc.reject(e); return pc.promise; }
    return continuation(result, pc, it, true);
  } }.throw);
  def(globalThis, '__thaw_async_from_sync', function (iterator, next) {
    var o = Object.create(AFSP);
    rApply(wmSet, records, [o, { iterator: iterator, next: next }]);
    return o;
  });
  var dispose = { [Symbol.asyncDispose]() {
    var O = this, pc = cap();
    try {
      var ret = O.return;
      if (ret === undefined || ret === null) { pc.resolve(undefined); return pc.promise; }
      if (typeof ret !== 'function') throw new TypeError('return is not a function');
      var wrapper = rApply(resolveP, P, [rApply(ret, O, [])]);
      thenP.call(wrapper, function () { pc.resolve(undefined); }, function (e) { pc.reject(e); });
    } catch (e) { pc.reject(e); }
    return pc.promise;
  } }[Symbol.asyncDispose];
  def(AIP, Symbol.asyncDispose, dispose);
})();
"#;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GStatus {
    Start,
    Suspended,
    Running,
    /// A `return(value)` request is waiting for `value` to settle (AsyncGeneratorAwaitReturn): later requests queue up.
    AwaitingReturn,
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
                        let err = it.make_error(
                            "TypeError",
                            &format!("{name} method called on incompatible receiver"),
                        )?;
                        // an async generator method never throws: a bad receiver is a rejected promise
                        if asyn {
                            let p = it.new_promise();
                            it.reject_promise(&p, err);
                            return Ok(Value::Object(p));
                        }
                        return Err(Ctl::Throw(err));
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
                let src = crate::builtins::dynamic_function_source(it, args);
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
            if matches!(g.status.get(), GStatus::Running | GStatus::AwaitingReturn) {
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
                            // AsyncGeneratorAwaitReturn: the value is awaited (a thenable is unwrapped, a rejection
                            // rejects the request) before the request settles; the queue waits meanwhile
                            g.queue.borrow_mut().push_front((req, v.clone(), p.clone()));
                            g.status.set(GStatus::AwaitingReturn);
                            let waited = match self.promise_resolve_intrinsic(v) {
                                Ok(w) => w,
                                Err(Ctl::Throw(e)) => {
                                    g.status.set(GStatus::Done);
                                    g.queue.borrow_mut().pop_front();
                                    self.reject_promise(&p, e);
                                    continue;
                                }
                                Err(other) => return Err(other),
                            };
                            let (g1, o1, p1) = (g.clone(), gobj.clone(), p.clone());
                            let on_ful = self.native(move |it, _, a| {
                                g1.status.set(GStatus::Done);
                                g1.queue.borrow_mut().pop_front();
                                let r = it.iter_result(arg(a, 0), true);
                                it.resolve_promise(&p1, r)?;
                                it.agen_drive(&o1, &g1)?;
                                Ok(Value::Undefined)
                            });
                            let (g2, o2, p2) = (g.clone(), gobj.clone(), p.clone());
                            let on_rej = self.native(move |it, _, a| {
                                g2.status.set(GStatus::Done);
                                g2.queue.borrow_mut().pop_front();
                                it.reject_promise(&p2, arg(a, 0));
                                it.agen_drive(&o2, &g2)?;
                                Ok(Value::Undefined)
                            });
                            self.promise_then_native(&Value::Object(waited), on_ful, on_rej);
                            return Ok(());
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

    /// AsyncIteratorClose: `return()` is called and awaited; with `suppress` (a throw completion) any failure of the
    /// close itself is dropped, otherwise it surfaces (a non-object result is a TypeError).
    pub(crate) fn async_iterator_close(&mut self, iterator: &Value, suppress: bool) -> R<()> {
        let r = (|| -> R<()> {
            let ret = self.get(iterator, "return")?;
            if matches!(ret, Value::Undefined | Value::Null) {
                return Ok(());
            }
            if !ret.is_callable() {
                return self.throw_error("TypeError", "Iterator return is not a function");
            }
            let r = self.call(&ret, iterator, &[])?;
            let r = self.await_value(r)?;
            if !matches!(r, Value::Object(_)) {
                return self.throw_error("TypeError", "Iterator result is not an object");
            }
            Ok(())
        })();
        if suppress {
            Ok(())
        } else {
            r
        }
    }

    /// `(iterator, next)` of a `Symbol.asyncIterator` iterable; `None` if it has none.
    pub(crate) fn get_async_iterator(&mut self, iterable: &Value) -> R<Option<(Value, Value)>> {
        if matches!(iterable, Value::Undefined | Value::Null) {
            return Ok(None);
        }
        let key = self.well_known_key("asyncIterator");
        let method = self.get(iterable, &key)?;
        // GetMethod: undefined and null mean "none"; anything else that is not callable is a TypeError
        if matches!(method, Value::Undefined | Value::Null) {
            // CreateAsyncFromSyncIterator over the sync iterator, when there is one
            let Some((iter, next)) = self.get_iterator(iterable)? else {
                return Ok(None);
            };
            let g = self.global.clone();
            let make = self
                .lookup(&g, "__thaw_async_from_sync")
                .unwrap_or(Value::Undefined);
            let wrapper = self.call(&make, &Value::Undefined, &[iter, next])?;
            let next = self.get(&wrapper, "next")?;
            return Ok(Some((wrapper, next)));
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
                        self.close_iterator(&iter);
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
                        return Err(Ctl::Return(v));
                    }
                    let r = self.call(&rf, &iter, &[v])?;
                    let r = if async_iter { self.await_value(r)? } else { r };
                    if !matches!(r, Value::Object(_)) {
                        return self.throw_error("TypeError", "Iterator result is not an object");
                    }
                    if self.get(&r, "done")?.truthy() {
                        let value = self.get(&r, "value")?;
                        return Err(Ctl::Return(value));
                    }
                    let value = self.get(&r, "value")?;
                    received = self.yield_raw(value)?;
                    continue;
                }
            };
            let r = if async_iter { self.await_value(r)? } else { r };
            if !matches!(r, Value::Object(_)) {
                return self.throw_error("TypeError", "Iterator result is not an object");
            }
            if self.get(&r, "done")?.truthy() {
                return self.get(&r, "value");
            }
            let value = self.get(&r, "value")?;
            received = self.yield_raw(value)?;
        }
    }
}
