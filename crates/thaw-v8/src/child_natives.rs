//! The `__thaw_child_process_*` natives of the `node:child_process` shim, over thaw-js's engine-free `child.rs`.
//! `child.rs` reads its options as thaw-js's `Native`; this file supplies that type and its parser.

use crate::child;
use crate::host::{bytes_of, num, ret, ret_bytes, Scope};

pub(crate) enum Native {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<Native>),
    Object(Vec<(String, Native)>),
}

impl From<serde_json::Value> for Native {
    fn from(value: serde_json::Value) -> Self {
        use serde_json::Value as V;
        match value {
            V::Null => Native::Null,
            V::Bool(b) => Native::Bool(b),
            V::Number(n) => Native::Number(n.as_f64().unwrap_or(0.0)),
            V::String(s) => Native::Str(s),
            V::Array(a) => Native::Array(a.into_iter().map(Native::from).collect()),
            V::Object(o) => Native::Object(o.into_iter().map(|(k, v)| (k, v.into())).collect()),
        }
    }
}

// ponytail: a lone surrogate in an argument fails the parse (thaw-js keeps it); decode lossily if it ever matters
pub(crate) fn parse_native(text: &str) -> Result<Native, serde_json::Error> {
    serde_json::from_str::<serde_json::Value>(text).map(Native::from)
}

fn text(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> String {
    args.get(i).to_rust_string_lossy(scope)
}

/// The error Node throws when a start fails synchronously.
fn throw_start_error(s: Scope, cmd: &str, e: &std::io::Error) {
    let code = child::error_code(e);
    let message = v8::String::new(s, &format!("spawn {code}")).unwrap();
    let error = v8::Exception::error(s, message);
    if let Ok(object) = v8::Local::<v8::Object>::try_from(error) {
        for (name, value) in [("code", code), ("syscall", "spawn"), ("path", cmd)] {
            let name = v8::String::new(s, name).unwrap();
            let value = v8::String::new(s, value).unwrap();
            object.set(s, name.into(), value.into());
        }
        let name = v8::String::new(s, "errno").unwrap();
        let errno = v8::Integer::new(s, -e.raw_os_error().unwrap_or(0));
        object.set(s, name.into(), errno.into());
    }
    s.throw_exception(error);
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        "__thaw_child_process_spawn" => |s, a, r| {
            let (cmd, args, options) = (text(s, &a, 0), text(s, &a, 1), text(s, &a, 2));
            match child::spawn(&cmd, &args, &options) {
                Ok(handle) => r.set_double(f64::from(handle)),
                Err(e) => throw_start_error(s, &cmd, &e),
            }
        }
        "__thaw_child_process_sync" => |s, a, r| {
            let (cmd, args, options) = (text(s, &a, 0), text(s, &a, 1), text(s, &a, 2));
            let out = child::sync(&cmd, &args, &options);
            ret(s, &mut r, &out);
        }
        "__thaw_child_process_kill" => |s, a, r| {
            r.set_bool(child::kill(num(s, &a, 0), num(s, &a, 1) as i32));
        }
        "__thaw_child_process_ref" => |s, a, r| {
            child::set_ref(num(s, &a, 0), a.get(1).boolean_value(s));
        }
        "__thaw_child_process_stdin" => |s, a, r| {
            let (handle, end) = (num(s, &a, 0), a.get(2).boolean_value(s));
            // a typed array crosses as bytes; the legacy hex string still works
            if a.get(1).is_array_buffer_view() {
                let Some(bytes) = bytes_of(s, a.get(1)) else { return };
                child::send_stdin_bytes(handle, bytes, end);
            } else {
                child::send_stdin(handle, &text(s, &a, 1), end);
            }
            r.set_bool(true);
        }
        "__thaw_child_process_poll" => |s, a, r| {
            let out = child::poll_mode(a.get(0).boolean_value(s));
            ret(s, &mut r, &out);
        }
        "__thaw_child_process_chunk" => |s, a, r| {
            let bytes = child::take_chunk(num(s, &a, 0) as usize);
            ret_bytes(s, &mut r, bytes);
        }
        "__thaw_child_process_stdin_queued" => |s, a, r| {
            r.set_double(child::stdin_queued(num(s, &a, 0)) as f64);
        }
    );
}
