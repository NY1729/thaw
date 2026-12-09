//! One call of a compiled function: the frame, the `this` rule of `call_closure_ast`, and the body.

use std::rc::Rc;

use super::{unbox, CompiledFn, Flow, Frame};
use crate::{Ctl, Interp, Scope, Value, R};

/// Most empty slot buffers kept for reuse. Nested calls each hold one, so this bounds the pool, not the depth.
const FRAME_POOL_CAP: usize = 64;

/// Most empty argument buffers kept for reuse (`Interp::arg_pool`), as `FRAME_POOL_CAP`.
pub(super) const ARG_POOL_CAP: usize = 64;

/// Returns an argument buffer to the pool: its values are dropped now, and only the empty buffer is kept.
pub(super) fn give_arg_buf(it: &mut Interp, mut buf: Vec<Value>) {
    Value::clear_all(&mut buf);
    if it.arg_pool.len() < ARG_POOL_CAP {
        it.arg_pool.push(buf);
    }
}

impl CompiledFn {
    /// `run` for a caller holding the arguments as a shared slice: the values are copied into a pooled buffer
    /// first, so the caller's slice is left intact (`run` moves values out of its buffer).
    pub(crate) fn run_shared(
        &self,
        it: &mut Interp,
        callee: &Value,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
    ) -> R<Value> {
        let mut owned = it.arg_pool.pop().unwrap_or_default();
        owned.extend_from_slice(args);
        let r = self.run(it, callee, scope.clone(), this, &mut owned);
        give_arg_buf(it, owned);
        r
    }

    /// One call. `args` is the caller's buffer: each parameter value is moved out of it (the caller clears the
    /// rest), so no argument is cloned. `scope` is the closure's scope, moved into the frame.
    pub(crate) fn run(
        &self,
        it: &mut Interp,
        callee: &Value,
        scope: Rc<Scope>,
        this: &Value,
        args: &mut [Value],
    ) -> R<Value> {
        // the same normalisation as `call_closure_ast`: sloppy undefined/null `this` is the global object
        let this = if self.arrow || !self.uses_this {
            Value::Undefined
        } else if self.strict || scope.strict.get() {
            this.clone()
        } else {
            match this {
                Value::Undefined | Value::Null => it.sloppy_this_global(),
                // a sloppy function sees a primitive `this` as its wrapper object
                Value::Str(_) | Value::Number(_) | Value::Bool(_) | Value::BigInt(_) => {
                    Value::Object(it.box_primitive(this.clone()))
                }
                // a Symbol primitive is an object here: boxed like the others
                Value::Object(_) if crate::is_symbol_object(this) => {
                    Value::Object(it.box_primitive(this.clone()))
                }
                _ => this.clone(),
            }
        };
        // a recycled buffer (`resize` fills it with Undefined); a nested call finds the pool empty or smaller
        // and takes its own buffer, so no live frame is ever shared
        // `arguments` copies the values before the parameters move them out of `args`
        let arguments = match &self.frame {
            Some(init) if init.arguments => {
                let strict = self.strict || scope.strict.get();
                Some(it.make_arguments(args, callee, strict || !init.simple_params)?)
            }
            _ => None,
        };
        let mut slots = it.frame_pool.pop().unwrap_or_default();
        slots.reserve(self.nslots as usize);
        for _ in 0..self.nslots {
            slots.push(Value::Undefined);
        }
        if let Some(k) = self.self_slot {
            slots[k as usize] = callee.clone();
        }
        // in argument order, so a duplicate parameter name ends with the last argument (as `insert` does)
        for (i, slot) in self.param_slots.iter().enumerate() {
            if let Some(k) = slot {
                slots[*k as usize] = match args.get_mut(i) {
                    Some(a) => std::mem::replace(a, Value::Undefined),
                    None => Value::Undefined,
                };
            }
        }
        // the call's own `Scope` (as `call_closure_ast` makes): the parameters, then the `var`s, which are not
        // slots because an inner closure names them. A function without inner closures keeps the closure scope.
        let scope = match &self.frame {
            None => scope,
            Some(init) => {
                it.cstats.scope_frames += 1;
                let s = Scope::new(Some(scope));
                if self.strict {
                    s.strict.set(true);
                }
                if init.set_this {
                    s.set_this(this.clone());
                }
                if let Some(name) = &init.self_name {
                    s.declare_rc(name.clone(), callee.clone(), true);
                }
                if let Some(a) = arguments {
                    s.declare("arguments", a, true);
                }
                for (i, name) in &init.params {
                    let v = match args.get_mut(*i) {
                        Some(a) => std::mem::replace(a, Value::Undefined),
                        None => Value::Undefined,
                    };
                    s.declare_rc(name.clone(), v, true);
                }
                for name in &init.vars {
                    s.declare_if_absent(name);
                }
                for name in &init.tdz {
                    s.declare_rc(name.clone(), Value::Hole, true);
                }
                s
            }
        };
        let mut frame = Frame {
            slots,
            scope,
            this,
            ret: Value::Undefined,
        };
        let mut r = Ok(());
        for (i, rest, bind) in &self.param_binds {
            let v = if *rest {
                let tail = args.get_mut(*i..).unwrap_or(&mut []);
                it.array(
                    tail.iter_mut()
                        .map(|a| std::mem::replace(a, Value::Undefined))
                        .collect(),
                )
            } else {
                match args.get_mut(*i) {
                    Some(a) => std::mem::replace(a, Value::Undefined),
                    None => Value::Undefined,
                }
            };
            if let Err(e) = bind(it, &mut frame, v) {
                r = Err(*e);
                break;
            }
        }
        let r = match r {
            Ok(()) => self.body(it, &mut frame),
            Err(e) => Err(e),
        };
        // every exit path (return, throw, fallthrough) comes here: the values are dropped now, as the AST frame's
        // are at return, and only the empty buffer is kept
        let mut slots = std::mem::take(&mut frame.slots);
        Value::clear_all(&mut slots);
        if it.frame_pool.len() < FRAME_POOL_CAP {
            it.frame_pool.push(slots);
        }
        r
    }

    fn body(&self, it: &mut Interp, frame: &mut Frame) -> R<Value> {
        if let Some(e) = &self.expr_body {
            return unbox(e(it, frame));
        }
        for st in &self.body {
            match st(it, frame) {
                Ok(Flow::Next) => {}
                Ok(Flow::Return) => return Ok(std::mem::replace(&mut frame.ret, Value::Undefined)),
                // break/continue are compiled only inside a loop, so they cannot leave the body
                Ok(_) => return Ok(Value::Undefined),
                // an expression-level `Ctl::Return` (generator resumption) is a return value, as in the AST
                Err(b) => {
                    return match *b {
                        Ctl::Return(v) => Ok(v),
                        other => Err(other),
                    }
                }
            }
        }
        Ok(Value::Undefined)
    }
}
