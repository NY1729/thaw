//! The natives of the `node:fs` and `node:zlib` shims, over thaw-js's engine-free `fs_native.rs` and `zlib.rs`.
//! ponytail: no zstd (an opt-in of thaw-js), no `fs.watch` or stdin here.

use std::sync::atomic::Ordering;

use crate::host::{num, ret, Scope};
use crate::net::With;
use crate::{fs_native as fs, zlib};

/// The one realm compiled code runs in, as zlib's job table tags it.
pub(crate) const REALM: usize = 0;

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

fn fail(scope: Scope, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let error = v8::Exception::error(scope, message);
    scope.throw_exception(error);
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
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
            r.set_double(f64::from(zlib::start(op, format, bytes, options, REALM)));
        }
        "__thaw_zlib_async_poll" => |s, a, r| { let out = zlib::poll(REALM); ret(s, &mut r, &out); }
        "__thaw_zlib_async_take" => |s, a, r| {
            let h = num(s, &a, 0);
            let bytes = zlib::DONE.with(|d| d.borrow_mut().remove(&h)).map(|(_, bytes)| bytes).unwrap_or_default();
            array_buffer(s, &mut r, bytes);
        }
        "__thaw_zlib_active" => |s, a, r| { r.set_bool(zlib::active()); }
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
             if (new Uint8Array(__thaw_zlib_hex('decompress', 'gzip', new Uint8Array(z))).join() !== '104,105') throw new Error('zlib');",
        )
        .unwrap();
    }
}
