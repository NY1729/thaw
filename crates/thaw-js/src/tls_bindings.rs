//! The script-facing half of `tls.rs`, which holds no engine types and is shared with `thaw-v8`.

use crate::net::*;
use crate::net_bindings::{n, s};
use crate::tls::*;
use crate::zlib::hex_decode;
use crate::*;

fn ca_spec(it: &mut Interp, v: &Value) -> Result<Option<String>, String> {
    match v {
        Value::Undefined => Ok(None),
        Value::Str(_) => Ok(Some(it.to_str(v).to_string())),
        _ => Err("CA must be a string".to_string()),
    }
}

pub(crate) fn install(it: &mut Interp) {
    let g = it.global.clone();
    macro_rules! def {
        ($name:expr, $f:expr) => {{
            let f = it.native($f);
            g.declare($name, f, true);
        }};
    }
    // (host, port, serverName, ca[, cert, key[, options]])
    for (name, identity, with_options) in [
        ("__thaw_tls_connect", false, false),
        ("__thaw_tls_connect_with_identity", true, false),
        ("__thaw_tls_connect_with_options", true, true),
    ] {
        def!(name, move |it, _, a| {
            let (host, port, server_name) = (s(it, a, 0), n(it, a, 1), s(it, a, 2));
            let ca = match ca_spec(it, &arg(a, 3)) {
                Ok(v) => v,
                Err(e) => return Ok(Value::str(&format!("err:{e}"))),
            };
            let (cert, key) = if identity {
                (s(it, a, 4), s(it, a, 5))
            } else {
                (String::new(), String::new())
            };
            let port = match checked_port(port) {
                Ok(p) => p,
                Err(e) => return Ok(Value::str(&e)),
            };
            let opts = if with_options {
                s(it, a, 6)
            } else {
                "1".to_string()
            };
            let mut o =
                client_options(&host, port, &server_name, ca.as_deref(), &cert, &key, &opts);
            if !with_options {
                o.report_alpn = false;
            }
            Ok(Value::str(&tls_connect(o)))
        });
    }
    def!("__thaw_tls_connect_start", |it, _, a| {
        let (host, port, server_name) = (s(it, a, 0), n(it, a, 1), s(it, a, 2));
        let ca = match ca_spec(it, &arg(a, 3)) {
            Ok(v) => v,
            Err(e) => return Ok(Value::Number(f64::from(async_op_ready(format!("err:{e}"))))),
        };
        let (cert, key, options) = (s(it, a, 4), s(it, a, 5), s(it, a, 6));
        let port = match checked_port(port) {
            Ok(p) => p,
            Err(e) => return Ok(Value::Number(f64::from(async_op_ready(e)))),
        };
        let o = client_options(
            &host,
            port,
            &server_name,
            ca.as_deref(),
            &cert,
            &key,
            &options,
        );
        Ok(Value::Number(f64::from(tls_connect_start(o))))
    });
    def!("__thaw_tls_wrap_start", |it, _, a| {
        let (net_handle, server_name) = (n(it, a, 0), s(it, a, 1));
        let ca = match ca_spec(it, &arg(a, 2)) {
            Ok(v) => v,
            Err(e) => return Ok(Value::Number(f64::from(async_op_ready(format!("err:{e}"))))),
        };
        let (cert, key, options) = (s(it, a, 3), s(it, a, 4), s(it, a, 5));
        let o = client_options("", 0, &server_name, ca.as_deref(), &cert, &key, &options);
        Ok(Value::Number(f64::from(tls_wrap_start(o, net_handle))))
    });
    def!("__thaw_tls_write", |it, _, a| {
        let h = n(it, a, 0);
        Ok(Value::str(&tls_write(h, &hex_decode(&s(it, a, 1)))))
    });
    def!("__thaw_tls_finish", |it, _, a| Ok(Value::str(&tls_finish(
        n(it, a, 0)
    ))));
    def!("__thaw_tls_shutdown", |it, _, a| Ok(Value::str(
        &tls_shutdown_write(n(it, a, 0))
    )));
    def!("__thaw_tls_poll_read", |it, _, a| Ok(Value::str(
        &tls_poll_read(n(it, a, 0))
    )));
    def!("__thaw_tls_destroy", |it, _, a| {
        tls_destroy(n(it, a, 0));
        Ok(Value::Undefined)
    });
    def!("__thaw_tls_alpn", |it, _, a| Ok(Value::str(&tls_alpn(n(
        it, a, 0
    )))));
    def!("__thaw_tls_session_info", |it, _, a| Ok(Value::str(
        &tls_session_info(n(it, a, 0))
    )));
    def!("__thaw_tls_peer_certificate", |it, _, a| Ok(Value::str(
        &tls_certificate(n(it, a, 0), true)
    )));
    def!("__thaw_tls_local_certificate", |it, _, a| Ok(Value::str(
        &tls_certificate(n(it, a, 0), false)
    )));
    def!("__thaw_tls_peer_chain", |it, _, a| Ok(Value::str(
        &tls_peer_chain(n(it, a, 0))
    )));
    def!("__thaw_tls_certificate_metadata_hex", |it, _, a| Ok(
        Value::str(&tls_certificate_metadata_hex(&s(it, a, 0)))
    ));
    def!("__thaw_tls_peer_certificate_metadata", |it, _, a| Ok(
        Value::str(&tls_certificate_metadata(n(it, a, 0), true))
    ));
    def!("__thaw_tls_local_certificate_metadata", |it, _, a| Ok(
        Value::str(&tls_certificate_metadata(n(it, a, 0), false))
    ));
    def!("__thaw_tls_authorization", |it, _, a| Ok(Value::str(
        &tls_authorization(n(it, a, 0))
    )));
    def!("__thaw_tls_canonical_ip", |it, _, a| {
        Ok(Value::str(
            &s(it, a, 0)
                .parse::<std::net::IpAddr>()
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
        ))
    });
    // (host, port, cert, key) / (+ ca, rejectUnauthorized) / (+ ca, flags, "alpn|min,max")
    for (name, kind) in [
        ("__thaw_tls_server_listen", 0),
        ("__thaw_tls_server_listen_with_ca", 1),
        ("__thaw_tls_server_listen_with_options", 2),
    ] {
        def!(name, move |it, _, a| {
            let (host, port, cert, key) = (s(it, a, 0), n(it, a, 1), s(it, a, 2), s(it, a, 3));
            let ca = if kind == 0 {
                None
            } else {
                match ca_spec(it, &arg(a, 4)) {
                    Ok(v) => v,
                    Err(e) => return Ok(Value::str(&format!("err:{e}"))),
                }
            };
            let port = match checked_port(port) {
                Ok(p) => p,
                Err(e) => return Ok(Value::str(&e)),
            };
            let (request_cert, reject_unauthorized, alpn, versions) = match kind {
                0 => (false, true, String::new(), String::new()),
                1 => (true, arg(a, 5).truthy(), String::new(), String::new()),
                _ => {
                    let flags = n(it, a, 5);
                    let av = s(it, a, 6);
                    let (alpn, versions) = av.split_once('|').unwrap_or((av.as_str(), ""));
                    (
                        flags & 1 != 0,
                        flags & 2 != 0,
                        alpn.to_string(),
                        versions.to_string(),
                    )
                }
            };
            Ok(Value::str(&tls_server_listen(TlsServerOptions {
                host: &host,
                port,
                cert_spec: &cert,
                key_spec: &key,
                ca_spec: ca.as_deref(),
                request_cert,
                reject_unauthorized,
                alpn_spec: &alpn,
                versions_spec: &versions,
            })))
        });
    }
    def!("__thaw_tls_server_accept", |it, _, a| Ok(Value::str(
        &tls_server_accept(n(it, a, 0))
    )));
    def!("__thaw_tls_server_poll_accept", |it, _, a| Ok(Value::str(
        &tls_server_poll_accept(n(it, a, 0))
    )));
    def!("__thaw_tls_server_read", |it, _, a| Ok(Value::str(
        &tls_server_read(n(it, a, 0))
    )));
    def!("__thaw_tls_server_close", |it, _, a| {
        tls_server_close_listener(n(it, a, 0));
        Ok(Value::Undefined)
    });
}
