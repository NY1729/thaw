//! The `process` members that reach the operating system (signals, ids, umask, `.env` files), under the JavaScript
//! in base.js. Messages and codes are thaw-js's (process_members.rs).

use std::io::{Error, Write};

use crate::host::{num, Scope};
use crate::os_native::{parse_dotenv, PROCESS_SIGNALS};

/// Throws an `Error` with `code` and, for a file error, `errno`/`syscall`/`path`.
fn throw(scope: Scope, message: &str, fields: &[(&str, &str)], errno: Option<i32>) {
    let message = v8::String::new(scope, message).unwrap();
    let error = v8::Exception::error(scope, message);
    if let Ok(object) = v8::Local::<v8::Object>::try_from(error) {
        for (name, value) in fields {
            let name = v8::String::new(scope, name).unwrap();
            let value = v8::String::new(scope, value).unwrap();
            object.set(scope, name.into(), value.into());
        }
        if let Some(errno) = errno {
            let name = v8::String::new(scope, "errno").unwrap();
            let value = v8::Integer::new(scope, errno);
            object.set(scope, name.into(), value.into());
        }
    }
    scope.throw_exception(error);
}

/// A failed `set*id` / `setgroups` / `initgroups`, as Node's errno error.
fn check(scope: Scope, syscall: &str, status: libc::c_int) {
    if status == 0 {
        return;
    }
    let error = Error::last_os_error();
    let code = match error.raw_os_error() {
        Some(libc::EINVAL) => "EINVAL",
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::EACCES) => "EACCES",
        _ => "EPERM",
    };
    let message = format!("{code}: {}, {syscall}", error.to_string().to_lowercase());
    throw(scope, &message, &[("code", code)], None);
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        "__thaw_signals" => |s, a, r| {
            let table = v8::Object::new(s);
            for (name, number) in PROCESS_SIGNALS {
                let name = v8::String::new(s, name).unwrap();
                let number = v8::Integer::new(s, *number);
                table.set(s, name.into(), number.into());
            }
            r.set(table.into());
        }
        // 0, or the errno
        "__thaw_kill" => |s, a, r| {
            let pid = a.get(0).number_value(s).unwrap_or(0.0) as libc::pid_t;
            let signal = a.get(1).number_value(s).unwrap_or(0.0) as i32;
            let status = crate::sys::kill(pid, signal);
            r.set_int32(if status == 0 { 0 } else { Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) });
        }
        // the previous mask; no argument only reads it
        "__thaw_umask" => |s, a, r| {
            let mask = (!a.get(0).is_undefined()).then(|| num(s, &a, 0) as libc::mode_t);
            // SAFETY: `umask` only swaps the process's mask.
            let old = unsafe {
                let old = libc::umask(mask.unwrap_or(0));
                if mask.is_none() {
                    libc::umask(old);
                }
                old
            };
            r.set_uint32(old);
        }
        "__thaw_getgroups" => |s, a, r| {
            // SAFETY: the second call fills at most the `n` slots the first one counted.
            let groups = unsafe {
                let n = libc::getgroups(0, std::ptr::null_mut()).max(0);
                let mut groups = vec![0 as libc::gid_t; n as usize];
                let got = libc::getgroups(n, groups.as_mut_ptr());
                groups.truncate(got.max(0) as usize);
                groups
            };
            let items: Vec<v8::Local<v8::Value>> = groups.iter().map(|&g| v8::Number::new(s, f64::from(g)).into()).collect();
            r.set(v8::Array::new_with_elements(s, &items).into());
        }
        "__thaw_setuid" => |s, a, r| { let id = num(s, &a, 0); check(s, "setuid", unsafe { libc::setuid(id) }); }
        "__thaw_seteuid" => |s, a, r| { let id = num(s, &a, 0); check(s, "seteuid", unsafe { libc::seteuid(id) }); }
        "__thaw_setgid" => |s, a, r| { let id = num(s, &a, 0); check(s, "setgid", unsafe { libc::setgid(id) }); }
        "__thaw_setegid" => |s, a, r| { let id = num(s, &a, 0); check(s, "setegid", unsafe { libc::setegid(id) }); }
        "__thaw_setgroups" => |s, a, r| {
            let Ok(list) = v8::Local::<v8::Array>::try_from(a.get(0)) else { return };
            let groups: Vec<libc::gid_t> = (0..list.length())
                .map(|i| list.get_index(s, i).and_then(|v| v.number_value(s)).unwrap_or(0.0) as libc::gid_t)
                .collect();
            // SAFETY: the pointer and length are the vector's.
            check(s, "setgroups", unsafe { libc::setgroups(groups.len() as _, groups.as_ptr()) });
        }
        "__thaw_initgroups" => |s, a, r| {
            let user = std::ffi::CString::new(a.get(0).to_rust_string_lossy(s)).unwrap_or_default();
            let gid = num(s, &a, 1);
            // SAFETY: `user` is NUL-terminated.
            check(s, "initgroups", unsafe { libc::initgroups(user.as_ptr(), gid as _) });
        }
        // `process.loadEnvFile`: a name already set wins over the file
        "__thaw_load_env_file" => |s, a, r| {
            let path = a.get(0).to_rust_string_lossy(s);
            let text = match std::fs::read(&path) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) => {
                    let code = match e.kind() {
                        std::io::ErrorKind::NotFound => "ENOENT",
                        std::io::ErrorKind::PermissionDenied => "EACCES",
                        std::io::ErrorKind::IsADirectory => "EISDIR",
                        _ => "EIO",
                    };
                    let reason = e.to_string().split(" (os error").next().unwrap_or("").to_lowercase();
                    let message = format!("{code}: {reason}, open '{path}'");
                    let fields = [("code", code), ("syscall", "open"), ("path", &path[..])];
                    return throw(s, &message, &fields, Some(-e.raw_os_error().unwrap_or(libc::EIO)));
                }
            };
            // the pairs to assign, which the caller stores through `process.env`
            let items: Vec<v8::Local<v8::Value>> = parse_dotenv(&text)
                .into_iter()
                .filter(|(name, value)| !name.contains(['=', '\0']) && !value.contains('\0') && std::env::var_os(name).is_none())
                .map(|(name, value)| {
                    let pair = [&name, &value].map(|t| v8::String::new(s, t).unwrap().into());
                    v8::Array::new_with_elements(s, &pair).into()
                })
                .collect();
            r.set(v8::Array::new_with_elements(s, &items).into());
        }
        "__thaw_abort" => |s, a, r| { std::process::abort(); }
        "__thaw_really_exit" => |s, a, r| {
            let code = a.get(0).number_value(s).unwrap_or(0.0);
            let _ = std::io::stdout().flush();
            std::process::exit(if code.is_finite() { code as i32 } else { 0 });
        }
    );
}
