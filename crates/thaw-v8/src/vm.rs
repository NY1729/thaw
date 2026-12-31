//! `node:vm` over real V8 contexts: the `__thaw_vm_*` natives behind the shared `vm_context.js` glue. A contextified
//! sandbox is the backing store of its context's global object, through property interceptors as in Node's
//! `node_contextify.cc`. The sandbox holds the context's global under a private symbol and the context holds the
//! sandbox as interceptor data, so V8's GC collects the pair; there is no table and no `__thaw_vm_free`.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

use crate::host::Scope;

type Name<'s> = v8::Local<'s, v8::Name>;
type Object<'s> = v8::Local<'s, v8::Object>;

fn string<'s>(scope: &v8::PinScope<'s, '_>, text: &str) -> v8::Local<'s, v8::String> {
    v8::String::new(scope, text).unwrap()
}

fn sandbox<'s>(args: &v8::PropertyCallbackArguments<'s>) -> Object<'s> {
    args.data().cast()
}

fn getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: Name<'s>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let sandbox = sandbox(&args);
    if sandbox.has_real_named_property(scope, key) != Some(true) {
        return v8::Intercepted::kNo;
    }
    let Some(value) = sandbox.get_real_named_property(scope, key) else {
        return v8::Intercepted::kYes; // a getter threw
    };
    // the sandbox reads as the context's global object from inside
    if value.strict_equals(sandbox.into()) {
        rv.set(scope.get_current_context().global(scope).into());
    } else {
        rv.set(value);
    }
    v8::Intercepted::kYes
}

fn setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: Name<'s>,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    _rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let sandbox = sandbox(&args);
    let global = scope.get_current_context().global(scope);
    let on_global = global.get_real_named_property_attributes(scope, key);
    let on_sandbox = sandbox.get_real_named_property_attributes(scope, key);
    if on_global
        .iter()
        .chain(&on_sandbox)
        .any(|a| a.is_read_only())
    {
        return v8::Intercepted::kNo;
    }
    let declared = on_global.is_some() || on_sandbox.is_some();
    // a strict assignment to an undeclared name is a ReferenceError (one through `globalThis` then reaches the
    // definer)
    if !declared && args.should_throw_on_error() && !value.is_function() {
        return v8::Intercepted::kNo;
    }
    if sandbox.set(scope, key.into(), value).is_none() {
        return v8::Intercepted::kYes;
    }
    if on_sandbox.is_some() {
        v8::Intercepted::kYes
    } else {
        v8::Intercepted::kNo
    }
}

fn query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: Name<'s>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    match sandbox(&args).get_real_named_property_attributes(scope, key) {
        Some(attributes) => {
            rv.set_uint32(attributes.as_u32());
            v8::Intercepted::kYes
        }
        None => v8::Intercepted::kNo,
    }
}

fn deleter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: Name<'s>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    if sandbox(&args).delete(scope, key.into()) == Some(false) {
        rv.set_bool(false);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let all = v8::GetPropertyNamesArgs {
        property_filter: v8::PropertyFilter::ALL_PROPERTIES,
        key_conversion: v8::KeyConversionMode::ConvertToString,
        ..Default::default()
    };
    if let Some(names) = sandbox(&args).get_own_property_names(scope, all) {
        rv.set(names);
    }
}

fn definer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: Name<'s>,
    descriptor: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'s>,
    _rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let global = scope.get_current_context().global(scope);
    if global
        .get_real_named_property_attributes(scope, key)
        .is_some_and(|a| a.is_read_only() || a.is_dont_delete())
    {
        return v8::Intercepted::kNo;
    }
    let undefined: v8::Local<v8::Value> = v8::undefined(scope).into();
    let mut copy = if descriptor.has_get() || descriptor.has_set() {
        let get = if descriptor.has_get() {
            descriptor.get()
        } else {
            undefined
        };
        let set = if descriptor.has_set() {
            descriptor.set()
        } else {
            undefined
        };
        v8::PropertyDescriptor::new_from_get_set(get, set)
    } else {
        let value = if descriptor.has_value() {
            descriptor.value()
        } else {
            undefined
        };
        if descriptor.has_writable() {
            v8::PropertyDescriptor::new_from_value_writable(value, descriptor.writable())
        } else if descriptor.has_value() {
            v8::PropertyDescriptor::new_from_value(value)
        } else {
            return v8::Intercepted::kNo;
        }
    };
    if descriptor.has_enumerable() {
        copy.set_enumerable(descriptor.enumerable());
    }
    if descriptor.has_configurable() {
        copy.set_configurable(descriptor.configurable());
    }
    sandbox(&args).define_property(scope, key, &copy);
    v8::Intercepted::kYes
}

fn descriptor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key: Name<'s>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let sandbox = sandbox(&args);
    if sandbox.has_own_property(scope, key) != Some(true) {
        return v8::Intercepted::kNo;
    }
    if let Some(found) = sandbox.get_own_property_descriptor(scope, key) {
        rv.set(found);
    }
    v8::Intercepted::kYes
}

/// The indexed interceptors: index keys are forwarded as their names.
macro_rules! indexed {
    ($name:ident => $named:ident($($arg:ident: $type:ty),*) -> $rv:ty) => {
        fn $name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            index: u32,
            $($arg: $type,)*
            args: v8::PropertyCallbackArguments<'s>,
            rv: v8::ReturnValue<$rv>,
        ) -> v8::Intercepted {
            let key = string(scope, &index.to_string()).into();
            $named(scope, key, $($arg,)* args, rv)
        }
    };
}
indexed!(get_index => getter() -> v8::Value);
indexed!(set_index => setter(value: v8::Local<'s, v8::Value>) -> v8::Boolean);
indexed!(query_index => query() -> v8::Integer);
indexed!(delete_index => deleter() -> v8::Boolean);
indexed!(define_index => definer(description: &v8::PropertyDescriptor) -> v8::Boolean);
indexed!(describe_index => descriptor() -> v8::Value);

/// The context of `sandbox`, built on its first run.
fn context_of<'s>(scope: &mut v8::PinScope<'s, '_>, sandbox: Object) -> v8::Local<'s, v8::Context> {
    let sandbox = v8::Local::new(scope, sandbox);
    let name = string(scope, "thaw.vm.context");
    let key = v8::Private::for_api(scope, Some(name));
    if let Some(global) = sandbox
        .get_private(scope, key)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        return global.get_creation_context(scope).expect("vm context");
    }
    let template = v8::ObjectTemplate::new(scope);
    template.set_named_property_handler(
        v8::NamedPropertyHandlerConfiguration::new()
            .getter(getter)
            .setter(setter)
            .query(query)
            .deleter(deleter)
            .enumerator(enumerator)
            .definer(definer)
            .descriptor(descriptor)
            .data(sandbox.into()),
    );
    template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(get_index)
            .setter(set_index)
            .query(query_index)
            .deleter(delete_index)
            .definer(define_index)
            .descriptor(describe_index)
            .data(sandbox.into()),
    );
    let context = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_template: Some(template),
            ..Default::default()
        },
    );
    // the two realms share objects
    let token = scope.get_current_context().get_security_token(scope);
    context.set_security_token(token);
    let global = context.global(scope);
    sandbox.set_private(scope, key, global.into());
    context
}

/// Compiles (and unless `syntax_only`, runs) `code` in `context`, naming it `file` in stacks. `ms` > 0 limits the run.
/// What it throws is left pending for the caller of the native.
fn evaluate(
    scope: Scope,
    context: v8::Local<v8::Context>,
    code: v8::Local<v8::String>,
    file: v8::Local<v8::Value>,
    syntax_only: bool,
    ms: u64,
    rv: &mut v8::ReturnValue,
) {
    let scope = &mut v8::ContextScope::new(scope, context);
    let watchdog = (ms > 0).then(|| {
        let isolate = scope.thread_safe_handle();
        let (done, wait) = channel::<()>();
        let thread = std::thread::spawn(move || {
            let late =
                wait.recv_timeout(Duration::from_millis(ms)) == Err(RecvTimeoutError::Timeout);
            if late {
                isolate.terminate_execution();
            }
            late
        });
        (done, thread)
    });
    v8::tc_scope!(let tc, scope);
    let origin = (!file.is_undefined())
        .then(|| v8::ScriptOrigin::new(tc, file, 0, 0, false, 0, None, false, false, false, None));
    let script = v8::Script::compile(tc, code, origin.as_ref());
    let result = match script {
        Some(script) if !syntax_only => script.run(tc),
        _ => None,
    };
    if let Some((done, thread)) = watchdog {
        drop(done);
        if thread.join().unwrap_or(false) {
            tc.cancel_terminate_execution();
            tc.reset();
            let message = string(tc, &format!("Script execution timed out after {ms}ms"));
            let error = v8::Exception::error(tc, message);
            if let Ok(object) = v8::Local::<v8::Object>::try_from(error) {
                let key = string(tc, "code");
                let value = string(tc, "ERR_SCRIPT_EXECUTION_TIMEOUT");
                object.set(tc, key.into(), value.into());
            }
            tc.throw_exception(error);
            tc.rethrow();
            return;
        }
    }
    if tc.has_caught() {
        tc.rethrow();
    } else if let Some(result) = result {
        rv.set(result);
    }
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        "__thaw_vm_create" => |s, a, r| {
            thread_local!(static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
            NEXT.set(NEXT.get() + 1);
            r.set_uint32(NEXT.get());
        }
        // (id, code, filename, timeoutMs, sandbox): id -1 is runInThisContext
        "__thaw_vm_run" => |s, a, r| {
            let Some(code) = a.get(1).to_string(s) else { return };
            let ms = a.get(3).number_value(s).unwrap_or(0.0) as u64;
            let context = match v8::Local::<v8::Object>::try_from(a.get(4)) {
                Ok(sandbox) => context_of(s, sandbox),
                Err(_) => s.get_current_context(),
            };
            evaluate(s, context, code, a.get(2), false, ms, &mut r);
        }
        // (source, filename, syntaxOnly)
        "__thaw_vm_eval" => |s, a, r| {
            let Some(code) = a.get(0).to_string(s) else { return };
            let context = s.get_current_context();
            let only = a.get(2).boolean_value(s);
            evaluate(s, context, code, a.get(1), only, 0, &mut r);
        }
    );
}
