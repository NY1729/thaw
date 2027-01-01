//! The `__thaw_tls_*` natives over thaw-js's `tls.rs` (shared: no engine types), as its `tls_bindings.rs`.

use crate::host::{num, ret, Scope};
use crate::net::{async_op_ready, checked_port};
use crate::tls::*;
use crate::zlib::hex_decode;

type Args<'s, 'a> = &'a v8::FunctionCallbackArguments<'s>;

fn text(scope: Scope, args: Args, i: i32) -> String {
    args.get(i).to_rust_string_lossy(scope)
}

fn ca_spec(scope: Scope, args: Args, i: i32) -> Result<Option<String>, String> {
    match args.get(i) {
        v if v.is_undefined() => Ok(None),
        v if v.is_string() => Ok(Some(v.to_rust_string_lossy(scope))),
        _ => Err("CA must be a string".to_string()),
    }
}

/// (host, port, serverName, ca[, cert, key[, options]]); `arity` is how many of them this native reads.
fn connect(scope: Scope, args: Args, arity: i32) -> String {
    let (host, port, server_name) = (
        text(scope, args, 0),
        num(scope, args, 1),
        text(scope, args, 2),
    );
    let ca = match ca_spec(scope, args, 3) {
        Ok(ca) => ca,
        Err(e) => return format!("err:{e}"),
    };
    let (cert, key) = if arity > 4 {
        (text(scope, args, 4), text(scope, args, 5))
    } else {
        Default::default()
    };
    let port = match checked_port(port) {
        Ok(port) => port,
        Err(e) => return e,
    };
    let options = if arity > 6 {
        text(scope, args, 6)
    } else {
        "1".to_string()
    };
    let mut o = client_options(
        &host,
        port,
        &server_name,
        ca.as_deref(),
        &cert,
        &key,
        &options,
    );
    o.report_alpn = arity > 6;
    tls_connect(o)
}

/// (host, port, cert, key) / (+ ca, rejectUnauthorized) / (+ ca, flags, "alpn|min,max")
fn listen(scope: Scope, args: Args, arity: i32) -> String {
    let (host, port) = (text(scope, args, 0), num(scope, args, 1));
    let (cert, key) = (text(scope, args, 2), text(scope, args, 3));
    let ca = match if arity == 4 {
        Ok(None)
    } else {
        ca_spec(scope, args, 4)
    } {
        Ok(ca) => ca,
        Err(e) => return format!("err:{e}"),
    };
    let port = match checked_port(port) {
        Ok(port) => port,
        Err(e) => return e,
    };
    let (request_cert, reject_unauthorized, extra) = match arity {
        4 => (false, true, String::new()),
        6 => (true, args.get(5).boolean_value(scope), String::new()),
        _ => {
            let flags = num(scope, args, 5);
            (flags & 1 != 0, flags & 2 != 0, text(scope, args, 6))
        }
    };
    let (alpn, versions) = extra.split_once('|').unwrap_or((extra.as_str(), ""));
    tls_server_listen(TlsServerOptions {
        host: &host,
        port,
        cert_spec: &cert,
        key_spec: &key,
        ca_spec: ca.as_deref(),
        request_cert,
        reject_unauthorized,
        alpn_spec: alpn,
        versions_spec: versions,
    })
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        "__thaw_tls_connect" => |s, a, r| { let out = connect(s, &a, 4); ret(s, &mut r, &out); }
        "__thaw_tls_connect_with_identity" => |s, a, r| { let out = connect(s, &a, 6); ret(s, &mut r, &out); }
        "__thaw_tls_connect_with_options" => |s, a, r| { let out = connect(s, &a, 7); ret(s, &mut r, &out); }
        "__thaw_tls_connect_start" => |s, a, r| {
            let (host, port, server_name) = (text(s, &a, 0), num(s, &a, 1), text(s, &a, 2));
            let started = match ca_spec(s, &a, 3).map_err(|e| format!("err:{e}")).and_then(|ca| Ok((ca, checked_port(port)?))) {
                Ok((ca, port)) => {
                    let (cert, key, options) = (text(s, &a, 4), text(s, &a, 5), text(s, &a, 6));
                    tls_connect_start(client_options(&host, port, &server_name, ca.as_deref(), &cert, &key, &options))
                }
                Err(e) => async_op_ready(e),
            };
            r.set_double(f64::from(started));
        }
        "__thaw_tls_wrap_start" => |s, a, r| {
            let (handle, server_name) = (num(s, &a, 0), text(s, &a, 1));
            let started = match ca_spec(s, &a, 2) {
                Ok(ca) => {
                    let (cert, key, options) = (text(s, &a, 3), text(s, &a, 4), text(s, &a, 5));
                    tls_wrap_start(client_options("", 0, &server_name, ca.as_deref(), &cert, &key, &options), handle)
                }
                Err(e) => async_op_ready(format!("err:{e}")),
            };
            r.set_double(f64::from(started));
        }
        "__thaw_tls_write" => |s, a, r| {
            let (handle, bytes) = (num(s, &a, 0), hex_decode(&text(s, &a, 1)));
            let out = tls_write(handle, &bytes);
            ret(s, &mut r, &out);
        }
        "__thaw_tls_finish" => |s, a, r| { let out = tls_finish(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_shutdown" => |s, a, r| { let out = tls_shutdown_write(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_poll_read" => |s, a, r| { let out = tls_poll_read(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_destroy" => |s, a, r| { tls_destroy(num(s, &a, 0)); }
        "__thaw_tls_alpn" => |s, a, r| { let out = tls_alpn(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_session_info" => |s, a, r| { let out = tls_session_info(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_peer_certificate" => |s, a, r| { let out = tls_certificate(num(s, &a, 0), true); ret(s, &mut r, &out); }
        "__thaw_tls_local_certificate" => |s, a, r| { let out = tls_certificate(num(s, &a, 0), false); ret(s, &mut r, &out); }
        "__thaw_tls_peer_chain" => |s, a, r| { let out = tls_peer_chain(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_certificate_metadata_hex" => |s, a, r| { let out = tls_certificate_metadata_hex(&text(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_peer_certificate_metadata" => |s, a, r| { let out = tls_certificate_metadata(num(s, &a, 0), true); ret(s, &mut r, &out); }
        "__thaw_tls_local_certificate_metadata" => |s, a, r| { let out = tls_certificate_metadata(num(s, &a, 0), false); ret(s, &mut r, &out); }
        "__thaw_tls_authorization" => |s, a, r| { let out = tls_authorization(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_canonical_ip" => |s, a, r| {
            let out = text(s, &a, 0).parse::<std::net::IpAddr>().map(|ip| ip.to_string()).unwrap_or_default();
            ret(s, &mut r, &out);
        }
        "__thaw_tls_server_listen" => |s, a, r| { let out = listen(s, &a, 4); ret(s, &mut r, &out); }
        "__thaw_tls_server_listen_with_ca" => |s, a, r| { let out = listen(s, &a, 6); ret(s, &mut r, &out); }
        "__thaw_tls_server_listen_with_options" => |s, a, r| { let out = listen(s, &a, 7); ret(s, &mut r, &out); }
        "__thaw_tls_server_accept" => |s, a, r| { let out = tls_server_accept(num(s, &a, 0)); crate::sockets::accepted(true, &out); ret(s, &mut r, &out); }
        "__thaw_tls_server_poll_accept" => |s, a, r| { let out = tls_server_poll_accept(num(s, &a, 0)); crate::sockets::accepted(true, &out); ret(s, &mut r, &out); }
        "__thaw_tls_server_read" => |s, a, r| { let out = tls_server_read(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_tls_server_close" => |s, a, r| { tls_server_close_listener(num(s, &a, 0)); }
    );
}
