//! Shadow call stack for `Error.prepareStackTrace` / `Error.captureStackTrace`: the closures being run,
//! innermost last, pushed by the call paths (`lib.rs` `call_as`, `compile/call.rs`, `classes.rs`). The
//! Error prelude reads it through `__thaw_call_frames`.

use crate::*;

/// The function of a closure value, for matching against `Interp::call_frames`.
fn closure_def(v: &Value) -> Option<Rc<FuncDef>> {
    let Value::Object(o) = v else { return None };
    let kind = o.kind.borrow();
    match &*kind {
        Kind::Closure { def, .. } => Some(def.clone()),
        _ => None,
    }
}

/// The builtin JS helper that flags a runtime-created Node error: `error.code = 'ERR_X'` in builtin JS is routed
/// through it by `route_error_codes` (the one shared rewrite for every builtin run). A native, see
/// `install_call_frames`.
pub(crate) const NODE_CODE_HELPER: &str = "__thaw_node_code";

/// `src` with its simple `X.code = 'ERR_Y'` sites routed through the helper, computed once per `'static` text (the
/// shared-prelude cache is keyed on the text's address, so the routed text must be stable).
pub(crate) fn routed_builtin_source(src: &'static str) -> &'static str {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static ROUTED: OnceLock<Mutex<HashMap<usize, &'static str>>> = OnceLock::new();
    let mut routed = ROUTED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let key = src.as_ptr() as usize;
    if let Some(text) = routed.get(&key) {
        return text;
    }
    let text: &'static str = match thaw_node_builtins::route_error_codes(src, NODE_CODE_HELPER) {
        Some(text) => Box::leak(text.into_boxed_str()),
        None => src,
    };
    routed.insert(key, text);
    text
}

impl Interp {
    /// A mark for `frame_truncate`: the depth of the running coroutine's segment. Relative to
    /// `frame_base`, so it stays valid when the coroutine is resumed at another depth of the shared stack.
    pub(crate) fn frame_mark(&self) -> usize {
        self.call_frames.len().saturating_sub(self.frame_base)
    }

    /// Pops the frames pushed since `mark` (a `frame_mark`); never below the running segment's base.
    pub(crate) fn frame_truncate(&mut self, mark: usize) {
        self.call_frames.truncate(self.frame_base + mark);
    }

    pub(crate) fn install_call_frames(&mut self) {
        let g = self.global.clone();
        let f = self.native(|it, _, a| {
            // `skip` (the Error prelude's own function) is dropped from the top; `cut` (a `captureStackTrace`
            // `ctorOpt`) removes itself and everything above its topmost call, or every frame when it is absent.
            let limit = match arg(a, 1) {
                Value::Number(n) => n.max(0.0) as usize,
                _ => 0,
            };
            let skip = closure_def(&arg(a, 0));
            let cut = closure_def(&arg(a, 2));
            let frames = &it.call_frames;
            let mut end = frames.len();
            if let Some(s) = &skip {
                while end > 0 && Rc::ptr_eq(&frames[end - 1].0, s) {
                    end -= 1;
                }
            }
            if let Some(c) = &cut {
                end = frames[..end]
                    .iter()
                    .rposition(|(d, _, _)| Rc::ptr_eq(d, c))
                    .unwrap_or(0);
            }
            let picked: Vec<(Option<Rc<str>>, bool)> = frames[..end]
                .iter()
                .rev()
                .take(limit)
                .map(|(d, ctor, _)| (d.name.clone(), *ctor))
                .collect();
            let items = picked
                .into_iter()
                .map(|(name, ctor)| {
                    let name = name.map_or(Value::Null, |n| Value::str(&n));
                    it.array(vec![name, Value::Bool(ctor)])
                })
                .collect();
            Ok(it.array(items))
        });
        g.declare("__thaw_call_frames", f, true);
        // `__thaw_node_code(error, code)`: sets `error.code` and the hidden flag that makes `String(error)` print
        // `Name [CODE]: message`; the target of `route_error_codes` for every builtin run.
        let g = self.global.clone();
        let f = self.native(|_, _, a| {
            if let Value::Object(o) = &arg(a, 0) {
                put(o, "code", arg(a, 1));
                put_hidden(o, "\0node", Value::str("1"));
            }
            Ok(arg(a, 1))
        });
        g.declare("__thaw_node_code", f, true);
        // the `ERR_` code of an error so flagged, read without running a getter or a Proxy trap
        let f = self.native(|_, _, a| {
            let v = arg(a, 0);
            let Value::Object(o) = &v else {
                return Ok(Value::Undefined);
            };
            let flagged = crate::find_own(o, "\0node").is_some();
            Ok(match crate::find_own(o, "code") {
                Some((Slot::Data(Value::Str(code)), _)) if flagged && code.starts_with("ERR_") => {
                    Value::Str(code)
                }
                _ => Value::Undefined,
            })
        });
        g.declare("__thaw_node_code_of", f, true);
    }
}
