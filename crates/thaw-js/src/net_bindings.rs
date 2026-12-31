//! The script-facing half of `net.rs`, which holds no engine types and is shared with `thaw-v8`.

use crate::net::*;
use crate::zlib::{hex_decode, hex_encode};
use crate::*;

pub(crate) fn s(it: &mut Interp, a: &[Value], i: usize) -> String {
    it.to_str(&arg(a, i)).to_string()
}

pub(crate) fn n(it: &mut Interp, a: &[Value], i: usize) -> u32 {
    it.num(&arg(a, i)) as u32
}

pub(crate) fn install(it: &mut Interp) {
    let g = it.global.clone();
    macro_rules! def {
        ($name:expr, $f:expr) => {{
            let f = it.native($f);
            g.declare($name, f, true);
        }};
    }
    def!("__thaw_net_connect", |it, _, a| {
        let (host, port) = (s(it, a, 0), n(it, a, 1));
        Ok(Value::str(&match checked_port(port) {
            Ok(port) => net_connect(&host, port),
            Err(e) => e,
        }))
    });
    def!("__thaw_net_connect_start", |it, _, a| {
        let (host, port) = (s(it, a, 0), n(it, a, 1));
        Ok(Value::Number(f64::from(net_connect_start(&host, port))))
    });
    def!("__thaw_net_connect_path_start", |it, _, a| {
        let path = s(it, a, 0);
        Ok(Value::Number(f64::from(net_connect_path_start(&path))))
    });
    def!("__thaw_net_listen_path", |it, _, a| {
        let path = s(it, a, 0);
        Ok(Value::str(&net_listen_path(&path)))
    });
    def!("__thaw_async_poll", |it, _, a| Ok(Value::str(
        &async_op_poll(n(it, a, 0))
    )));
    def!("__thaw_async_cancel", |it, _, a| {
        async_op_cancel(n(it, a, 0));
        Ok(Value::Undefined)
    });
    def!("__thaw_net_write", |it, _, a| {
        let h = n(it, a, 0);
        let bytes = hex_decode(&s(it, a, 1));
        Ok(Value::str(&net_write(h, &bytes)))
    });
    def!("__thaw_net_set_option", |it, _, a| {
        let (kind, h, option) = (s(it, a, 0), n(it, a, 1), s(it, a, 2));
        let (enable, delay) = (arg(a, 3).truthy(), n(it, a, 4));
        Ok(Value::str(&net_set_option(
            &kind, h, &option, enable, delay,
        )))
    });
    def!("__thaw_net_pending", |it, _, a| Ok(Value::Number(
        f64::from(net_pending_bytes(n(it, a, 0)))
    )));
    def!("__thaw_net_finish", |it, _, a| Ok(Value::str(&net_finish(
        n(it, a, 0)
    ))));
    def!("__thaw_net_shutdown", |it, _, a| Ok(Value::str(
        &net_shutdown_write(n(it, a, 0))
    )));
    def!("__thaw_net_poll_read", |it, _, a| {
        let h = n(it, a, 0);
        let retain = arg(a, 1).truthy();
        Ok(Value::str(&if retain {
            net_poll_read_impl(h, true)
        } else {
            net_poll_read(h)
        }))
    });
    def!("__thaw_net_destroy", |it, _, a| {
        net_destroy_with(n(it, a, 0), arg(a, 1).truthy());
        Ok(Value::Undefined)
    });
    def!("__thaw_net_listen", |it, _, a| {
        let (host, port) = (s(it, a, 0), n(it, a, 1));
        Ok(Value::str(&match checked_port(port) {
            Ok(port) => net_listen(&host, port),
            Err(e) => e,
        }))
    });
    def!("__thaw_net_adopt_fd", |it, _, a| Ok(Value::str(
        &net_adopt_fd(n(it, a, 0) as i32)
    )));
    def!("__thaw_net_accept", |it, _, a| Ok(Value::str(&net_accept(
        n(it, a, 0)
    ))));
    // (kind, handle, callback, refed) -> watch id, or 0 when the handle cannot be watched (the caller falls back to a timer)
    def!("__thaw_net_watch", |it, _, a| {
        let kind = s(it, a, 0);
        let handle = n(it, a, 1);
        let refed = arg(a, 3).truthy();
        Ok(Value::Number(match watch_fd(&kind, handle) {
            Some(fd) => it.io_watch_add(fd, arg(a, 2), refed) as f64,
            None => 0.0,
        }))
    });
    def!("__thaw_net_unwatch", |it, _, a| {
        let id = it.num(&arg(a, 0)) as u64;
        it.io_watch_remove(id);
        Ok(Value::Undefined)
    });
    def!("__thaw_net_watch_ref", |it, _, a| {
        let id = it.num(&arg(a, 0)) as u64;
        it.io_watch_ref(id, arg(a, 1).truthy());
        Ok(Value::Undefined)
    });
    def!("__thaw_net_poll_accept", |it, _, a| Ok(Value::str(
        &net_poll_accept(n(it, a, 0))
    )));
    def!("__thaw_net_read", |it, _, a| Ok(Value::str(&net_read_all(
        n(it, a, 0)
    ))));
    def!("__thaw_net_local_addr", |it, _, a| Ok(Value::str(
        &net_local_addr(n(it, a, 0))
    )));
    def!("__thaw_net_close_listener", |it, _, a| {
        net_close_listener(n(it, a, 0));
        Ok(Value::Undefined)
    });

    // ----- UDP (node:dgram): crate::udp holds the sockets and builds the wire strings -----
    def!("__thaw_udp_bind", |it, _, a| {
        let (host, port) = (s(it, a, 0), n(it, a, 1));
        Ok(Value::str(&crate::udp::bind(&host, port)))
    });
    def!("__thaw_udp_send", |it, _, a| {
        let (h, value, host, port) = (n(it, a, 0), s(it, a, 1), s(it, a, 2), n(it, a, 3));
        Ok(Value::str(&crate::udp::send(
            h,
            &hex_decode(&value),
            &host,
            port,
        )))
    });
    def!("__thaw_udp_receive", |it, _, a| Ok(Value::str(
        &crate::udp::receive(n(it, a, 0))
    )));
    def!("__thaw_udp_connect", |it, _, a| {
        let (h, host, port) = (n(it, a, 0), s(it, a, 1), n(it, a, 2));
        Ok(Value::str(&crate::udp::connect(h, &host, port)))
    });
    def!("__thaw_udp_option", |it, _, a| {
        let h = n(it, a, 0);
        let (name, x, y, z) = (s(it, a, 1), s(it, a, 2), s(it, a, 3), s(it, a, 4));
        Ok(Value::str(&crate::udp::option(h, &name, &x, &y, &z)))
    });
    def!("__thaw_udp_set_broadcast", |it, _, a| {
        let enabled = arg(a, 1).truthy();
        Ok(Value::str(&crate::udp::set_broadcast(n(it, a, 0), enabled)))
    });
    def!("__thaw_udp_disconnect", |it, _, a| Ok(Value::str(
        &crate::udp::disconnect(n(it, a, 0))
    )));
    def!("__thaw_udp_close", |it, _, a| {
        crate::udp::close(n(it, a, 0));
        Ok(Value::Undefined)
    });

    // ----- HPACK huffman (node:http2), hash, timer refs -----
    def!("__thaw_hpack_huffman_encode", |it, _, a| {
        let mut out = Vec::new();
        match httlib_huffman::encode(&hex_decode(&s(it, a, 0)), &mut out) {
            Ok(()) => Ok(Value::str(&hex_encode(&out))),
            Err(e) => it.throw_error("Error", &e.to_string()),
        }
    });
    def!("__thaw_hpack_huffman_decode", |it, _, a| {
        let mut out = Vec::new();
        match httlib_huffman::decode(
            &hex_decode(&s(it, a, 0)),
            &mut out,
            httlib_huffman::DecoderSpeed::FourBits,
        ) {
            Ok(()) => Ok(Value::str(&hex_encode(&out))),
            Err(e) => it.throw_error("Error", &e.to_string()),
        }
    });
    let _ = it.run_builtin(
        "(function () {\n\
         Object.defineProperty(process, Symbol.toStringTag, { value: 'process', configurable: true });\n\
         globalThis.__thaw_set_timeout_ref = function (cb, delay, refed) { var t = setTimeout(cb, delay); if (!refed) t.unref(); return t; };\n\
         globalThis.__thaw_set_timer_ref = function (t, refed) { if (t) { if (refed) t.ref(); else t.unref(); } };\n\
         })();",
    );
}

/// `node:dns`: crate::dns holds the resolver and builds the JSON answers.
pub(crate) fn install_dns(it: &mut Interp) {
    use crate::dns::*;
    let g = it.global.clone();
    macro_rules! def {
        ($name:expr, $f:expr) => {{
            let f = it.native($f);
            g.declare($name, f, true);
        }};
    }
    def!("__thaw_dns_lookup", |it, _, a| Ok(Value::str(
        &dns_lookup_json(s(it, a, 0))
    )));
    def!("__thaw_dns_lookup_start", |it, _, a| Ok(Value::Number(
        f64::from(dns_lookup_start(s(it, a, 0)))
    )));
    def!("__thaw_dns_query_start", |it, _, a| Ok(Value::Number(
        f64::from(dns_query_start(
            s(it, a, 0),
            s(it, a, 1),
            s(it, a, 2),
            n(it, a, 3),
            n(it, a, 4),
        ))
    )));
    def!("__thaw_dns_default_servers", |_, _, _| Ok(Value::str(
        &dns_default_servers()
    )));
}
