//! The natives of the `node:fs` and `node:zlib` shims, over thaw-js's engine-free `fs_native.rs` and `zlib.rs`.
//! ponytail: no `fs.watch` here.

use std::sync::atomic::Ordering;

use crate::host::{num, ret, Scope};
use crate::net::With;
use crate::{fs_native as fs, zlib};

/// This thread's realm, as zlib's job table tags it: each worker takes the results of its own jobs.
pub(crate) fn realm() -> usize {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    thread_local!(static ID: usize = NEXT.fetch_add(1, Ordering::Relaxed));
    ID.with(|id| *id)
}

fn text(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> String {
    args.get(i).to_rust_string_lossy(scope)
}

fn options(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> zlib::ZlibOptions {
    let json = if args.get(i).is_undefined() {
        String::new()
    } else {
        text(scope, args, i)
    };
    zlib::ZlibOptions::parse(&json)
}

/// A typed array (bytes, answered as an `ArrayBuffer`) or the legacy hex string (answered as hex).
fn input(scope: Scope, value: v8::Local<v8::Value>) -> (Vec<u8>, bool) {
    match v8::Local::<v8::ArrayBufferView>::try_from(value) {
        Ok(view) => {
            let mut out = vec![0; view.byte_length()];
            view.copy_contents(&mut out);
            (out, true)
        }
        Err(_) => (zlib::hex_decode(&value.to_rust_string_lossy(scope)), false),
    }
}

fn array_buffer(scope: Scope, rv: &mut v8::ReturnValue, bytes: Vec<u8>) {
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    rv.set(v8::ArrayBuffer::with_backing_store(scope, &store).into());
}

fn output(scope: Scope, rv: &mut v8::ReturnValue, bytes: Vec<u8>, binary: bool) {
    if binary {
        array_buffer(scope, rv, bytes);
    } else {
        ret(scope, rv, &zlib::hex_encode(&bytes));
    }
}

pub(crate) fn fail(scope: Scope, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let error = v8::Exception::error(scope, message);
    scope.throw_exception(error);
}

/// The members of `process` that only the running program knows (the preludes ran when thaw was built).
fn process(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    let key = v8::String::new(scope, "process").unwrap();
    let Some(process) = global
        .get(scope, key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let string = |scope: Scope, text: &str| -> v8::Global<v8::Value> {
        let text: v8::Local<v8::Value> = v8::String::new(scope, text).unwrap().into();
        v8::Global::new(scope, text)
    };
    let set =
        |scope: Scope, object: v8::Local<v8::Object>, name: &str, value: v8::Local<v8::Value>| {
            let name = v8::String::new(scope, name).unwrap();
            object.set(scope, name.into(), value);
        };
    // base.js made `env` (a proxy that stores strings): fill it
    let key = v8::String::new(scope, "env").unwrap();
    if let Some(env) = process
        .get(scope, key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        for (name, value) in std::env::vars_os() {
            let value = string(scope, &value.to_string_lossy());
            let value = v8::Local::new(scope, value);
            // defines on the proxy's target, so the real variable is not rewritten
            let name = v8::String::new(scope, &name.to_string_lossy()).unwrap();
            env.create_data_property(scope, name.into(), value);
        }
    }
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    // Node's `[node, script, ...args]`: the executable stands for the script too
    let argv: Vec<v8::Local<v8::Value>> = [exe.clone(), exe.clone()]
        .into_iter()
        .chain(
            std::env::args_os()
                .skip(1)
                .map(|a| a.to_string_lossy().into_owned()),
        )
        .map(|a| v8::String::new(scope, &a).unwrap().into())
        .collect();
    let argv = v8::Array::new_with_elements(scope, &argv);
    set(scope, process, "argv", argv.into());
    let argv0 = std::env::args_os().next().unwrap_or_default();
    let argv0 = string(scope, &argv0.to_string_lossy());
    let argv0 = v8::Local::new(scope, argv0);
    set(scope, process, "argv0", argv0);
    let exe = v8::String::new(scope, &exe).unwrap();
    set(scope, process, "execPath", exe.into());
    for (name, id) in [
        ("pid", std::process::id()),
        ("ppid", std::os::unix::process::parent_id()),
    ] {
        let id = v8::Integer::new_from_unsigned(scope, id);
        set(scope, process, name, id.into());
    }
    crate::host::natives!(scope, process,
        "cwd" => |s, a, r| {
            let dir = std::env::current_dir().map_or_else(|_| "/".into(), |d| d.display().to_string());
            ret(s, &mut r, &dir);
        }
        "chdir" => |s, a, r| {
            let to = text(s, &a, 0);
            if let Err(e) = std::env::set_current_dir(&to) {
                let from = std::env::current_dir().map_or_else(|_| "/".into(), |d| d.display().to_string());
                let code = fs::fs_code(&e);
                let message = v8::String::new(s, &format!("{code}: {e}, chdir '{from}' -> '{to}'")).unwrap();
                let error = v8::Exception::error(s, message);
                if let Ok(object) = v8::Local::<v8::Object>::try_from(error) {
                    for (name, value) in [("code", &code[..]), ("syscall", "chdir"), ("path", &from[..]), ("dest", &to[..])] {
                        let name = v8::String::new(s, name).unwrap();
                        let value = v8::String::new(s, value).unwrap();
                        object.set(s, name.into(), value.into());
                    }
                }
                s.throw_exception(error);
            }
        }
    );
}

pub(crate) fn install(scope: Scope) {
    process(scope);
    crate::child_natives::install(scope);
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        // `[rss, heapTotal, heapUsed, external]` of `process.memoryUsage`
        "__thaw_memory_usage" => |s, a, r| {
            let resident = std::fs::read_to_string("/proc/self/statm").ok()
                .and_then(|t| t.split(' ').nth(1)?.parse::<usize>().ok())
                .unwrap_or(0);
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
            let heap = s.get_heap_statistics();
            let values = [resident * page, heap.total_heap_size(), heap.used_heap_size(), heap.external_memory()]
                .map(|n| v8::Number::new(s, n as f64).into());
            let values = v8::Array::new_with_elements(s, &values);
            r.set(values.into());
        }
        // V8's own `.heapsnapshot` JSON; the v8 module chunks it
        "__thaw_heap_snapshot" => |s, a, r| {
            let mut json = Vec::new();
            s.take_heap_snapshot(|chunk| {
                json.extend_from_slice(chunk);
                true
            });
            ret(s, &mut r, &String::from_utf8_lossy(&json));
        }
        // `process.env` writes; no value deletes
        "__thaw_env_set" => |s, a, r| {
            let name = text(s, &a, 0);
            // a worker's `process.env` is its own copy; else the names `setenv` accepts (it panics on the others)
            if !crate::workers::is_worker() && !name.is_empty() && !name.contains(['=', '\0']) {
                if a.get(1).is_undefined() {
                    std::env::remove_var(name);
                } else {
                    std::env::set_var(name, text(s, &a, 1).split('\0').next().unwrap_or(""));
                }
            }
        }
        "__thaw_fs" => |s, a, r| {
            let (op, path, value) = (text(s, &a, 0), text(s, &a, 1), text(s, &a, 2));
            let out = fs::host_fs(&op, &path, &value, a.get(3).boolean_value(s));
            ret(s, &mut r, &out);
        }
        "__thaw_fs_take" => |s, a, r| { array_buffer(s, &mut r, fs::take_read_bytes()); }
        "__thaw_zlib_hex" => |s, a, r| {
            let (op, format) = (text(s, &a, 0), text(s, &a, 1));
            let (bytes, binary) = input(s, a.get(2));
            let options = options(s, &a, 3);
            let result = if op == "compress" {
                zlib::compress_bytes_with(&format, &bytes, &options)
            } else {
                zlib::decompress_bytes_with(&format, &bytes, &options)
            };
            match result {
                Ok(b) => output(s, &mut r, b, binary),
                Err(e) => fail(s, &e.to_string()),
            }
        }
        "__thaw_zlib_stream_create" => |s, a, r| {
            let (op, format) = (text(s, &a, 0), text(s, &a, 1));
            let options = options(s, &a, 2);
            match zlib::WebZlibStream::new(&op, &format, &options) {
                Ok(stream) => {
                    let h = zlib::NEXT_STREAM.fetch_add(1, Ordering::Relaxed).max(1);
                    zlib::STREAMS.with(|m| m.borrow_mut().insert(h, stream));
                    r.set_double(f64::from(h));
                }
                Err(e) => fail(s, &e.to_string()),
            }
        }
        "__thaw_zlib_stream_write" => |s, a, r| {
            let h = num(s, &a, 0);
            let (bytes, binary) = input(s, a.get(1));
            let finish = a.get(2).boolean_value(s);
            let result = zlib::STREAMS.with(|m| {
                let mut m = m.borrow_mut();
                if finish {
                    m.remove(&h).map(|stream| stream.finish(&bytes))
                } else {
                    m.get_mut(&h).map(|stream| stream.write_and_flush(&bytes))
                }
            });
            match result {
                None => fail(s, "unknown stream handle"),
                Some(Ok(b)) => output(s, &mut r, b, binary),
                Some(Err(e)) => fail(s, &e.to_string()),
            }
        }
        "__thaw_zlib_stream_drop" => |s, a, r| {
            let h = num(s, &a, 0);
            r.set_bool(zlib::STREAMS.with(|m| m.borrow_mut().remove(&h).is_some()));
        }
        "__thaw_zlib_stream_pending" => |s, a, r| {
            let h = num(s, &a, 0);
            r.set_bool(zlib::STREAMS.with(|m| m.borrow().get(&h).is_some_and(|stream| stream.pending())));
        }
        "__thaw_zlib_stream_params" => |s, a, r| {
            let (h, level) = (num(s, &a, 0), a.get(1).number_value(s).unwrap_or(0.0) as i32);
            match zlib::STREAMS.with(|m| m.borrow_mut().get_mut(&h).map(|stream| stream.set_level(level))) {
                None => fail(s, "unknown stream handle"),
                Some(Ok(applied)) => r.set_bool(applied),
                Some(Err(e)) => fail(s, &e.to_string()),
            }
        }
        "__thaw_zlib_async_start" => |s, a, r| {
            let (op, format) = (text(s, &a, 0), text(s, &a, 1));
            if !a.get(2).is_array_buffer_view() {
                let message = v8::String::new(s, "zlib input must be a typed array").unwrap();
                let error = v8::Exception::type_error(s, message);
                s.throw_exception(error);
                return;
            }
            let (bytes, _) = input(s, a.get(2));
            let options = options(s, &a, 3);
            // invalid zstd options throw at call time, as Node does; the job would only report them later
            #[cfg(feature = "zstd")]
            if format == "zstd" || format == "zstdStream" {
                if let Err(e) = zlib::zstd::check(&op, &options) {
                    return fail(s, &e.to_string());
                }
            }
            r.set_double(f64::from(zlib::start(op, format, bytes, options, realm())));
        }
        "__thaw_zlib_async_poll" => |s, a, r| { let out = zlib::poll(realm()); ret(s, &mut r, &out); }
        "__thaw_zlib_async_take" => |s, a, r| {
            let h = num(s, &a, 0);
            let bytes = zlib::DONE.with(|d| d.borrow_mut().remove(&h)).map(|(_, bytes)| bytes).unwrap_or_default();
            array_buffer(s, &mut r, bytes);
        }
        "__thaw_zlib_active" => |s, a, r| { r.set_bool(zlib::active()); }
    );
    #[cfg(feature = "zstd")]
    crate::host::natives!(scope, global,
        "__thaw_zlib_zstd_available" => |s, a, r| { r.set_bool(true); }
        "__thaw_zlib_zstd_stream_write" => |s, a, r| {
            let h = num(s, &a, 0);
            let (bytes, binary) = input(s, a.get(1));
            let directive = num(s, &a, 2);
            let result = zlib::STREAMS.with(|m| {
                let mut m = m.borrow_mut();
                if directive == 2 {
                    m.remove(&h).map(|mut stream| stream.zstd_write(&bytes, directive))
                } else {
                    m.get_mut(&h).map(|stream| stream.zstd_write(&bytes, directive))
                }
            });
            match result {
                None => fail(s, "unknown stream handle"),
                Some(Ok(b)) => output(s, &mut r, b, binary),
                Some(Err(e)) => fail(s, &e.to_string()),
            }
        }
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn fs_and_zlib_natives_answer_as_thaw_js_does() {
        crate::load(
            "if (!JSON.parse(__thaw_fs('stat', '/', '', false)).directory) throw new Error('stat');
             if (JSON.parse(__thaw_fs('read', '/dev/null', '', true)).bin !== true || __thaw_fs_take().byteLength) throw new Error('read');
             const h = __thaw_zlib_stream_create('compress', 'gzip');
             const z = __thaw_zlib_stream_write(h, new Uint8Array([104, 105]), true);
             if (!(process.pid > 0) || process.cwd() === '/' || !process.env.PATH) throw new Error('process');
             if (new Uint8Array(__thaw_zlib_hex('decompress', 'gzip', new Uint8Array(z))).join() !== '104,105') throw new Error('zlib');
             const s = __thaw_zlib_stream_create('compress', 'zstd');
             const f = __thaw_zlib_zstd_stream_write(s, new Uint8Array([104, 105]), 2);
             if (!__thaw_zlib_zstd_available() || new Uint8Array(__thaw_zlib_hex('decompress', 'zstd', new Uint8Array(f))).join() !== '104,105') throw new Error('zstd');",
        )
        .unwrap();
    }

    /// Names a builtin only uses behind a `typeof` / existence check, or that travel with one that does route to thaw-js.
    const V8_MAY_LACK: &[&str] = &[
        "__thaw_process_write_bytes",
        "__thaw_run_main_file",
        "__thaw_tty_set_raw_mode",
        "__thaw_tty_write",
        "__thaw_vm_eval",
        "__thaw_vm_free",
        // only for file workers, which run on thaw-js
        "__thaw_worker_read_source",
        // not natives: the builtins and bundles define these themselves (globals, locals, method names, markers);
        // thaw-js only names them too
        "__thaw_",
        "__thaw_sqlite_",
        "__thaw_adopt_socket",
        "__thaw_bundle_builtin_names",
        "__thaw_bundle_cjs_export_names",
        "__thaw_bundle_cjs_namespace",
        "__thaw_bundle_commonjs_contexts",
        "__thaw_bundle_create_require",
        "__thaw_bundle_entry_key",
        "__thaw_bundle_export_graphs",
        "__thaw_bundle_factories",
        "__thaw_bundle_factory_spans",
        "__thaw_bundle_import_maps",
        "__thaw_bundle_origin_for",
        "__thaw_bundle_require_maps",
        "__thaw_closeWithCallback",
        "__thaw_endNow",
        "__thaw_esm_origin_",
        "__thaw_listenPathWithCallback",
        "__thaw_listenWithCallback",
        "__thaw_listenWithHostCallback",
        "__thaw_native_registered",
        "__thaw_onClientError",
        "__thaw_onConnection",
        "__thaw_onError",
        "__thaw_onTimeout",
        "__thaw_poll_platform_events",
        "__thaw_private_origin_key",
        "__thaw_private_origin_spec",
        "__thaw_require",
        "__thaw_setTimeoutWithCallback",
        "__thaw_vm_context",
        "__thaw_vm_prototypes",
    ];

    fn names(dir: &std::path::Path, found: &mut std::collections::BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if file != "tests" {
                    names(&path, found);
                }
                continue;
            }
            if file.ends_with("tests.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for (at, _) in text.match_indices("__thaw_") {
                let end = text[at..]
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(text.len() - at);
                found.insert(text[at..at + end].to_string());
            }
        }
    }

    #[test]
    fn process_hrtime() {
        crate::load(r#"
          const t = process.hrtime(), a = process.hrtime.bigint(), d = process.hrtime(t);
          const code = (f) => { try { f(); } catch (e) { return e.code; } };
          if (!(a > 0n && process.hrtime.bigint() >= a && d[0] >= 0 && d[1] >= 0 && d[1] < 1e9)) throw new Error(`hrtime ${d}`);
          if (code(() => process.hrtime(1)) !== 'ERR_INVALID_ARG_TYPE' || code(() => process.hrtime([1])) !== 'ERR_OUT_OF_RANGE') throw new Error('hrtime arguments');
        "#)
        .unwrap();
    }

    /// Every native thaw-js has and a builtin names must exist on V8, send the program to thaw-js, or be listed above.
    #[test]
    fn thaw_js_only_natives_fall_back() {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let (mut thaw_js, mut builtins) = Default::default();
        names(&crates.join("thaw-js/src"), &mut thaw_js);
        names(&crates.join("thaw-registry/src/registry"), &mut builtins);
        names(&crates.join("thaw-node-builtins/src"), &mut builtins);
        // `sqlite` is a cargo feature: its natives are checked when it is on
        let mut elsewhere = vec!["needs-thaw-js", "tls"];
        if !cfg!(feature = "sqlite") {
            elsewhere.push("sqlite");
        }
        let uncovered: Vec<&String> = builtins
            .intersection(&thaw_js)
            .filter(|name| {
                let features = thaw_bridge::required_runtime_features(name);
                !elsewhere.iter().any(|f| features.contains(f))
                    && !V8_MAY_LACK.contains(&name.as_str())
            })
            .collect();
        crate::load(&format!(
            "const lacks = {uncovered:?}.filter((n) => !(n in globalThis)); if (lacks.length) throw new Error('not on V8 and no thaw-js fallback: ' + lacks.join(' '));"
        ))
        .unwrap();
        crate::load("if (!__thaw_util_types.isDate(new Date()) || __thaw_util_types.isNumberObject(1)) throw new Error('util.types');").unwrap();
    }
}
