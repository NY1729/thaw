//! thaw-js's `__thaw_zlib_*` natives over `zlib.rs`.

use std::sync::atomic::Ordering;

use super::*;
use crate::*;

/// A host input: a typed array (bytes, answered as an `ArrayBuffer`) or the legacy hex string (answered as hex).
fn bytes_in(it: &mut Interp, v: &Value) -> (Vec<u8>, bool) {
    match Interp::typed_of(v) {
        Some(buf) => (buf.window(), true),
        None => (hex_decode(&it.to_str(v)), false),
    }
}

fn bytes_out(it: &Interp, bytes: Vec<u8>, binary: bool) -> Value {
    if binary {
        it.array_buffer_from_vec(bytes)
    } else {
        Value::str(&hex_encode(&bytes))
    }
}

pub(crate) fn install(it: &mut Interp) {
    let g = it.global.clone();
    let f = it.native(|it, _, a| {
        let (op, format) = (
            it.to_str(&arg(a, 0)).to_string(),
            it.to_str(&arg(a, 1)).to_string(),
        );
        let (input, binary) = bytes_in(it, &arg(a, 2));
        let options = ZlibOptions::parse(&if matches!(arg(a, 3), Value::Undefined) {
            String::new()
        } else {
            it.to_str(&arg(a, 3)).to_string()
        });
        let r = if op == "compress" {
            compress_bytes_with(&format, &input, &options)
        } else {
            decompress_bytes_with(&format, &input, &options)
        };
        match r {
            Ok(b) => Ok(bytes_out(it, b, binary)),
            Err(e) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_hex", f, true);
    let f = it.native(|it, _, a| {
        let (op, format) = (
            it.to_str(&arg(a, 0)).to_string(),
            it.to_str(&arg(a, 1)).to_string(),
        );
        let options = ZlibOptions::parse(&if matches!(arg(a, 2), Value::Undefined) {
            String::new()
        } else {
            it.to_str(&arg(a, 2)).to_string()
        });
        match WebZlibStream::new(&op, &format, &options) {
            Ok(s) => {
                let h = NEXT_STREAM.fetch_add(1, Ordering::Relaxed).max(1);
                STREAMS.with(|m| m.borrow_mut().insert(h, s));
                Ok(Value::Number(f64::from(h)))
            }
            Err(e) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_stream_create", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        let (input, binary) = bytes_in(it, &arg(a, 1));
        let finish = arg(a, 2).truthy();
        let r = STREAMS.with(|m| {
            let mut m = m.borrow_mut();
            if finish {
                m.remove(&h).map(|s| s.finish(&input))
            } else {
                m.get_mut(&h).map(|s| s.write_and_flush(&input))
            }
        });
        match r {
            None => it.throw_error("Error", "unknown stream handle"),
            Some(Ok(b)) => Ok(bytes_out(it, b, binary)),
            Some(Err(e)) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_stream_write", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        Ok(Value::Bool(
            STREAMS.with(|m| m.borrow_mut().remove(&h).is_some()),
        ))
    });
    g.declare("__thaw_zlib_stream_drop", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        Ok(Value::Bool(
            STREAMS.with(|m| m.borrow().get(&h).is_some_and(|s| s.pending())),
        ))
    });
    g.declare("__thaw_zlib_stream_pending", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        let level = it.num(&arg(a, 1)) as i32;
        let r = STREAMS.with(|m| m.borrow_mut().get_mut(&h).map(|s| s.set_level(level)));
        match r {
            None => it.throw_error("Error", "unknown stream handle"),
            Some(Ok(applied)) => Ok(Value::Bool(applied)),
            Some(Err(e)) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_stream_params", f, true);
    #[cfg(feature = "zstd")]
    {
        let f = it.native(|it, _, a| {
            let h = it.num(&arg(a, 0)) as u32;
            let (input, binary) = bytes_in(it, &arg(a, 1));
            let directive = it.num(&arg(a, 2)) as u32;
            let r = STREAMS.with(|m| {
                let mut m = m.borrow_mut();
                if directive == 2 {
                    m.remove(&h).map(|mut s| s.zstd_write(&input, directive))
                } else {
                    m.get_mut(&h).map(|s| s.zstd_write(&input, directive))
                }
            });
            match r {
                None => it.throw_error("Error", "unknown stream handle"),
                Some(Ok(b)) => Ok(bytes_out(it, b, binary)),
                Some(Err(e)) => it.throw_error("Error", &e.to_string()),
            }
        });
        g.declare("__thaw_zlib_zstd_stream_write", f, true);
    }
    let f = it.native(|it, _, a| {
        let (op, format) = (
            it.to_str(&arg(a, 0)).to_string(),
            it.to_str(&arg(a, 1)).to_string(),
        );
        let Some(buf) = Interp::typed_of(&arg(a, 2)) else {
            return it.throw_error("TypeError", "zlib input must be a typed array");
        };
        let input = buf.window();
        let options = ZlibOptions::parse(&it.to_str(&arg(a, 3)));
        #[cfg(feature = "zstd")]
        if format == "zstd" || format == "zstdStream" {
            // invalid zstd options throw at call time, as Node does; the job would only report them later
            if let Err(error) = zstd::check(&op, &options) {
                return it.throw_error("Error", &error.to_string());
            }
        }
        Ok(Value::Number(f64::from(start(
            op,
            format,
            input,
            options,
            it.realm_id,
        ))))
    });
    g.declare("__thaw_zlib_async_start", f, true);
    let f = it.native(|it, _, _| Ok(Value::str(&poll(it.realm_id))));
    g.declare("__thaw_zlib_async_poll", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        let bytes = DONE
            .with(|d| d.borrow_mut().remove(&h))
            .map(|(_, bytes)| bytes)
            .unwrap_or_default();
        Ok(it.array_buffer_from_vec(bytes))
    });
    g.declare("__thaw_zlib_async_take", f, true);
    let f = it.native(|_, _, _| Ok(Value::Bool(active())));
    g.declare("__thaw_zlib_active", f, true);
    #[cfg(feature = "zstd")]
    {
        let f = it.native(|_, _, _| Ok(Value::Bool(true)));
        g.declare("__thaw_zlib_zstd_available", f, true);
    }
}
