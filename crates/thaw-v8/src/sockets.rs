//! The `__thaw_net_*` natives over thaw-js's `net.rs` (shared: it holds no engine types), and the fd watches the
//! event loop polls.
//! ponytail: TCP and unix sockets only; no TLS, UDP or DNS queries yet.

use std::cell::RefCell;

use crate::host::{num, ret, Scope};
use crate::net::*;
use crate::zlib::hex_decode;

pub(crate) struct Watch {
    pub(crate) id: u32,
    pub(crate) fd: i32,
    pub(crate) refed: bool,
    pub(crate) run: v8::Global<v8::Function>,
}

thread_local!(pub(crate) static WATCHES: RefCell<(u32, Vec<Watch>)> = RefCell::default());

fn text(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> String {
    args.get(i).to_rust_string_lossy(scope)
}

/// `dns.lookup` through the OS resolver, answered as thaw-js's `dns.rs` does (its bindings are engine-typed).
fn dns_lookup_json(hostname: &str) -> String {
    use std::net::ToSocketAddrs;
    match (hostname, 0u16).to_socket_addrs() {
        Ok(addrs) => {
            let mut addresses: Vec<serde_json::Value> = addrs
                .map(|addr| {
                    let ip = addr.ip();
                    serde_json::json!({ "address": ip.to_string(), "family": if ip.is_ipv4() { 4 } else { 6 } })
                })
                .collect();
            addresses.dedup();
            serde_json::json!({ "ok": true, "addresses": addresses }).to_string()
        }
        Err(error) => serde_json::json!({ "ok": false, "error": error.to_string() }).to_string(),
    }
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    crate::host::natives!(scope, global,
        "__thaw_dns_lookup" => |s, a, r| { let out = dns_lookup_json(&text(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_dns_lookup_start" => |s, a, r| {
            let hostname = text(s, &a, 0);
            let op = async_op_start(move || {
                let json = dns_lookup_json(&hostname);
                Box::new(move || json)
            });
            r.set_double(f64::from(op));
        }
        "__thaw_net_listen" => |s, a, r| {
            let (host, port) = (text(s, &a, 0), num(s, &a, 1));
            let out = checked_port(port).map_or_else(|e| e, |port| net_listen(&host, port));
            ret(s, &mut r, &out);
        }
        "__thaw_net_listen_path" => |s, a, r| { let out = net_listen_path(&text(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_connect" => |s, a, r| {
            let (host, port) = (text(s, &a, 0), num(s, &a, 1));
            let out = checked_port(port).map_or_else(|e| e, |port| net_connect(&host, port));
            ret(s, &mut r, &out);
        }
        "__thaw_net_connect_start" => |s, a, r| {
            let (host, port) = (text(s, &a, 0), num(s, &a, 1));
            r.set_double(f64::from(net_connect_start(&host, port)));
        }
        "__thaw_net_connect_path_start" => |s, a, r| { r.set_double(f64::from(net_connect_path_start(&text(s, &a, 0)))); }
        "__thaw_async_poll" => |s, a, r| { let out = async_op_poll(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_async_cancel" => |s, a, r| { async_op_cancel(num(s, &a, 0)); }
        "__thaw_net_accept" => |s, a, r| { let out = net_accept(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_poll_accept" => |s, a, r| { let out = net_poll_accept(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_adopt_fd" => |s, a, r| { let out = net_adopt_fd(num(s, &a, 0) as i32); ret(s, &mut r, &out); }
        "__thaw_net_poll_read" => |s, a, r| {
            let handle = num(s, &a, 0);
            let out = if a.get(1).boolean_value(s) { net_poll_read_impl(handle, true) } else { net_poll_read(handle) };
            ret(s, &mut r, &out);
        }
        "__thaw_net_read" => |s, a, r| { let out = net_read_all(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_write" => |s, a, r| {
            let (handle, bytes) = (num(s, &a, 0), hex_decode(&text(s, &a, 1)));
            let out = net_write(handle, &bytes);
            ret(s, &mut r, &out);
        }
        "__thaw_net_pending" => |s, a, r| { r.set_double(f64::from(net_pending_bytes(num(s, &a, 0)))); }
        "__thaw_net_finish" => |s, a, r| { let out = net_finish(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_shutdown" => |s, a, r| { let out = net_shutdown_write(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_destroy" => |s, a, r| { net_destroy_with(num(s, &a, 0), a.get(1).boolean_value(s)); }
        "__thaw_net_close_listener" => |s, a, r| { net_close_listener(num(s, &a, 0)); }
        "__thaw_net_local_addr" => |s, a, r| { let out = net_local_addr(num(s, &a, 0)); ret(s, &mut r, &out); }
        "__thaw_net_set_option" => |s, a, r| {
            let (kind, handle, option) = (text(s, &a, 0), num(s, &a, 1), text(s, &a, 2));
            let (enable, delay) = (a.get(3).boolean_value(s), num(s, &a, 4));
            let out = net_set_option(&kind, handle, &option, enable, delay);
            ret(s, &mut r, &out);
        }
        // (kind, handle, callback, refed) -> watch id, or 0: the caller then falls back to a timer. Runs once.
        "__thaw_net_watch" => |s, a, r| {
            let (kind, handle) = (text(s, &a, 0), num(s, &a, 1));
            let refed = a.get(3).boolean_value(s);
            let Ok(run) = v8::Local::<v8::Function>::try_from(a.get(2)) else { return };
            let run = v8::Global::new(s, run);
            let id = watch_fd(&kind, handle).map_or(0, |fd| WATCHES.with(|w| {
                let mut w = w.borrow_mut();
                w.0 += 1;
                let id = w.0;
                w.1.push(Watch { id, fd, refed, run });
                id
            }));
            r.set_double(f64::from(id));
        }
        "__thaw_net_unwatch" => |s, a, r| {
            let id = num(s, &a, 0);
            WATCHES.with(|w| w.borrow_mut().1.retain(|w| w.id != id));
        }
        "__thaw_net_watch_ref" => |s, a, r| {
            let (id, refed) = (num(s, &a, 0), a.get(1).boolean_value(s));
            WATCHES.with(|w| if let Some(w) = w.borrow_mut().1.iter_mut().find(|w| w.id == id) { w.refed = refed });
        }
    );
}
