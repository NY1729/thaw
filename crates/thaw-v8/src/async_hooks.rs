//! What thaw-js's `web/async_hooks.js` asks of its engine: the context frame (V8's continuation-preserved embedder
//! data, which V8 carries across promise reactions and `await`), V8's promise hook while a `createHook` is enabled,
//! and the compiled runtime's native promise sink (compiled `await` runs outside V8).

use std::cell::Cell;

use crate::host::Scope;

thread_local! {
    static HOOKS_ON: Cell<bool> = const { Cell::new(false) };
    /// Set by the first AsyncLocalStorage: the native sink stays on with no hook.
    static FRAMES_ON: Cell<bool> = const { Cell::new(false) };
    /// `queueMicrotask`'s own promise is not one the program made.
    static MUTED: Cell<bool> = const { Cell::new(false) };
    /// This thread registered the sink; the runtime's other threads have no realm to report to.
    static SINK_HERE: Cell<bool> = const { Cell::new(false) };
}

/// Calls the global `name`, which async_hooks.js defines. A hook's own error is reported by its dispatcher.
fn report(scope: &mut v8::PinScope, name: &str, args: &[v8::Local<v8::Value>]) {
    let global = scope.get_current_context().global(scope);
    let Some(key) = v8::String::new(scope, name) else {
        return;
    };
    let Some(f) = global
        .get(scope, key.into())
        .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
    else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let this = v8::undefined(tc).into();
    let _ = f.call(tc, this, args);
}

unsafe extern "C" fn promise_hook(
    kind: v8::PromiseHookType,
    promise: v8::Local<v8::Promise>,
    parent: v8::Local<v8::Value>,
) {
    if !HOOKS_ON.get() || MUTED.get() {
        return;
    }
    // thaw-js's numbering
    let kind = match kind {
        v8::PromiseHookType::Init => 0,
        v8::PromiseHookType::Before => 1,
        v8::PromiseHookType::After => 2,
        v8::PromiseHookType::Resolve => 3,
    };
    // reentrant: V8 is running, and `enter` nests a handle scope under the one in use
    crate::enter(|scope, _| {
        let promise = v8::Global::new(scope, promise);
        let parent = v8::Global::new(scope, parent);
        let args = [
            v8::Integer::new(scope, kind).into(),
            v8::Local::new(scope, promise).into(),
            v8::Local::new(scope, parent),
        ];
        report(scope, "__thaw_async_hooks_promise", &args);
    });
}

extern "C" fn native_event(kind: u8, key: u64, parent: u64) {
    if !SINK_HERE.get() {
        return;
    }
    crate::enter(|scope, _| {
        let args =
            [f64::from(kind), key as f64, parent as f64].map(|n| v8::Number::new(scope, n).into());
        report(scope, "__thaw_async_hooks_native", &args);
    });
}

/// Registers or clears the sink in the compiled runtime, when the program has one.
fn set_sink() {
    let on = HOOKS_ON.get() || FRAMES_ON.get();
    SINK_HERE.set(on);
    if let Some(set) = crate::bridge::host_symbol(c"thaw_runtime_async_hooks_set") {
        type Sink = extern "C" fn(u8, u64, u64);
        // SAFETY: the runtime's function of that name.
        let set: extern "C" fn(u8, Option<Sink>) = unsafe { std::mem::transmute(set) };
        set(u8::from(on), on.then_some(native_event as Sink));
    }
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        "__thaw_context_get" => |s, a, r| { r.set(s.get_continuation_preserved_embedder_data()); }
        // returns the previous frame
        "__thaw_context_swap" => |s, a, r| {
            r.set(s.get_continuation_preserved_embedder_data());
            s.set_continuation_preserved_embedder_data(a.get(0));
        }
        "__thaw_async_hook_timers" => |s, a, r| {
            HOOKS_ON.set(a.get(0).boolean_value(s));
            // never removed: it returns at once while no hook is enabled
            if HOOKS_ON.get() {
                s.set_promise_hook(promise_hook);
            }
            set_sink();
        }
        "__thaw_async_frames_native" => |s, a, r| {
            FRAMES_ON.set(true);
            if let Some(set) = crate::bridge::host_symbol(c"thaw_runtime_async_frames_set") {
                // SAFETY: the runtime's function of that name.
                let set: extern "C" fn(u8) = unsafe { std::mem::transmute(set) };
                set(1);
            }
            set_sink();
        }
        "__thaw_async_hook_mute" => |s, a, r| { MUTED.set(a.get(0).boolean_value(s)); }
    );
}
