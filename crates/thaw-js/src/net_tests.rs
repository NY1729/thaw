//! Host tests for the plain-TCP, zlib and misc hosts the registry's node:net / node:zlib shims call.
use super::*;

fn run_ok(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).unwrap_or_else(|_| panic!("script must run"));
    it.run_event_loop().unwrap_or_else(|_| panic!("event loop"));
    it.out.join("|")
}

#[test]
fn tcp_loopback_listen_connect_write_read() {
    let out = run_ok(
        r#"
        var l = __thaw_net_listen('127.0.0.1', 0).split(':'); // ok:<handle>:<port>
        var op = __thaw_net_connect_start('127.0.0.1', Number(l[2]));
        var conn;
        (function wait() {
          var r = __thaw_async_poll(op);
          if (r === 'pending') return setTimeout(wait, 1);
          conn = r.split(':'); // ok:<handle>:<ip>:<port>
          var acc;
          (function accept() {
            acc = __thaw_net_poll_accept(Number(l[1]));
            if (acc === 'err:pending') return setTimeout(accept, 1);
            acc = acc.split(':');
            console.log(__thaw_net_write(Number(conn[1]), Buffer.from('ping').toString('hex')));
            (function read() {
              var d = __thaw_net_poll_read(Number(acc[1]));
              if (d === 'pending') return setTimeout(read, 1);
              console.log(Buffer.from(d.slice(3), 'hex').toString());
              __thaw_net_destroy(Number(conn[1])); __thaw_net_destroy(Number(acc[1])); __thaw_net_close_listener(Number(l[1]));
            })();
          })();
        })();
        console.log(__thaw_net_connect('127.0.0.1', 70000));
        "#,
    );
    // The refused connect is synchronous, but a fast loopback can finish the whole accept chain before it
    // runs; only the order of `ok|ping` relative to each other and the presence of the error are fixed.
    let err = "err:port should be >= 0 and < 65536. Received 70000";
    assert!(
        out == format!("{err}|ok|ping")
            || out == format!("ok|{err}|ping")
            || out == format!("ok|ping|{err}"),
        "{out}"
    );
}

#[test]
fn zlib_one_shot_and_async_jobs_round_trip() {
    let _zlib_guard = crate::tests::zlib_global_guard();
    let out = run_ok(
        r#"
        var hex = __thaw_zlib_hex('compress', 'gzip', Buffer.from('hello hello hello').toString('hex'));
        console.log(Buffer.from(__thaw_zlib_hex('decompress', 'gzip', hex), 'hex').toString());
        var br = __thaw_zlib_hex('compress', 'brotli', Buffer.from('brotli!').toString('hex'));
        console.log(Buffer.from(__thaw_zlib_hex('decompress', 'brotli', br), 'hex').toString());
        var job = __thaw_zlib_async_start('compress', 'deflate', new Uint8Array([1, 2, 3, 4]), '{"level":9}');
        (function poll() {
          var done = JSON.parse(__thaw_zlib_async_poll());
          if (!done.length) return setTimeout(poll, 1);
          var packed = new Uint8Array(__thaw_zlib_async_take(done[0].handle));
          var back = __thaw_zlib_hex('decompress', 'deflate', Buffer.from(packed).toString('hex'));
          console.log(done[0].ok, back);
        })();
        "#,
    );
    assert_eq!(out, "hello hello hello|brotli!|true 01020304");
}

/// Runs `src` to completion and returns the console lines (`it.out` is taken, not moved: Interp has Drop).
fn udp_run(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).unwrap_or_else(|_| panic!("script must run"));
    it.run_event_loop().unwrap_or_else(|_| panic!("event loop"));
    std::mem::take(&mut it.out).join("|")
}

#[test]
fn udp_loopback_bind_send_receive_close() {
    let out = udp_run(
        r#"
        var a = __thaw_udp_bind('127.0.0.1', 0).split('|'); // ok|<handle>|<ip>|<port>
        var c = __thaw_udp_bind('127.0.0.1', 0).split('|');
        console.log(__thaw_udp_send(Number(c[1]), Buffer.from('hi').toString('hex'), '127.0.0.1', Number(a[3])));
        (function poll() {
          var r = __thaw_udp_receive(Number(a[1]));
          if (r === 'pending') return setTimeout(poll, 1);
          var p = r.split('|'); // ok|<hex>|<ip>|<port>|<length>
          console.log(Buffer.from(p[1], 'hex').toString(), p[2], p[3] === c[3], p[4]);
          console.log(__thaw_udp_close(Number(a[1])), __thaw_udp_receive(Number(a[1])));
          __thaw_udp_close(Number(c[1]));
        })();
        "#,
    );
    assert_eq!(
        out,
        "ok|2|hi 127.0.0.1 true 2|undefined err|EBADF|socket is closed"
    );
}

#[test]
fn udp_bind_in_use_reports_eaddrinuse_like_node() {
    // Node 22: `bind EADDRINUSE 127.0.0.1:<port>`, code EADDRINUSE, errno -98.
    let out = udp_run(
        r#"
        var a = __thaw_udp_bind('127.0.0.1', 0).split('|');
        var r = __thaw_udp_bind('127.0.0.1', Number(a[3]));
        console.log(r === 'err|EADDRINUSE|bind EADDRINUSE 127.0.0.1:' + a[3]);
        __thaw_udp_close(Number(a[1]));
        "#,
    );
    assert_eq!(out, "true");
}

#[test]
fn udp_connect_disconnect_broadcast_and_options() {
    let out = udp_run(
        r#"
        var s = __thaw_udp_bind('127.0.0.1', 0).split('|'), h = Number(s[1]);
        var t = __thaw_udp_bind('127.0.0.1', 0).split('|');
        console.log(__thaw_udp_connect(h, '127.0.0.1', Number(t[3])), __thaw_udp_set_broadcast(h, true),
          __thaw_udp_option(h, 'ttl', '5', '', ''), __thaw_udp_option(h, 'multicast_loop', '1', '', ''),
          __thaw_udp_disconnect(h), __thaw_udp_close(h), __thaw_udp_close(Number(t[1])));
        "#,
    );
    assert_eq!(out, "ok ok ok ok ok undefined undefined");
}

/// A receive pump shaped like the node:dgram shim's `_startReceive`: a timer per poll, unref'd when the socket is unref'd.
/// After 200 ticks the pump prints `kept-alive` and closes the socket.
fn udp_pump_script(unref: bool) -> String {
    format!(
        r#"
        var s = __thaw_udp_bind('127.0.0.1', 0).split('|'), h = Number(s[1]), ticks = 0, timer = null;
        function pump() {{
          timer = null; ticks++;
          if (ticks === 200) {{ console.log('kept-alive'); __thaw_udp_close(h); return; }}
          __thaw_udp_receive(h);
          timer = setTimeout(pump, 1);
          if ({unref}) timer.unref();
        }}
        timer = setTimeout(pump, 1);
        if ({unref}) timer.unref();
        "#
    )
}

/// The scan reports `global:<name>` for a bundle's free names that no interpreter global declares; the dgram natives must be among the declared ones.
#[test]
fn udp_natives_are_declared_globals_for_the_scan() {
    let names = Interp::new().global_names();
    for name in [
        "__thaw_udp_bind",
        "__thaw_udp_send",
        "__thaw_udp_receive",
        "__thaw_udp_connect",
        "__thaw_udp_option",
        "__thaw_udp_set_broadcast",
        "__thaw_udp_disconnect",
        "__thaw_udp_close",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} is not a global");
    }
}

#[test]
fn udp_open_socket_with_a_ref_pump_keeps_the_loop_alive() {
    assert_eq!(udp_run(&udp_pump_script(false)), "kept-alive");
}

#[test]
fn udp_unref_pump_lets_the_event_loop_exit() {
    assert_eq!(udp_run(&udp_pump_script(true)), "");
}

#[test]
fn hpack_hash_and_timer_ref_hosts() {
    let out = run_ok(
        r#"
        var enc = __thaw_hpack_huffman_encode(Buffer.from('www.example.com').toString('hex'));
        console.log(enc, Buffer.from(__thaw_hpack_huffman_decode(enc), 'hex').toString());
        console.log(__thaw_crypto_hash_hex('sha256', Buffer.from('abc').toString('hex')).slice(0, 16));
        var t = __thaw_set_timeout_ref(function () { console.log('never'); }, 10000, false);
        __thaw_set_timer_ref(t, false);
        console.log(Object.prototype.toString.call(process));
        "#,
    );
    assert_eq!(
        out,
        "f1e3c2e5f23a6ba0ab90f4ff www.example.com|ba7816bf8f01cfea|[object process]"
    );
}

#[test]
fn thrown_error_properties_survive_the_framed_text_round_trip() {
    let mut it = Interp::new();
    let err = it
        .run(
            "var e = new Error('Request failed'); e.name = 'AxiosError'; e.code = 'ERR_BAD_REQUEST'; e.isAxiosError = true;\n\
             var req = { path: '/x' }; req.self = req; e.response = { status: 404, data: 'nope', request: req, fn: function () {} };\n\
             e",
        )
        .unwrap_or_else(|_| panic!("script must run"));
    let (_, framed, _) = crate::host::frame_error(&mut it, &err)
        .unwrap()
        .expect("error-like value");
    let crate::Ctl::Throw(back) = crate::host::tagged_error(&mut it, &framed) else {
        panic!("tagged_error must produce a throw");
    };
    let g = Value::Object(it.global_object.clone());
    it.set(&g, "back", back).unwrap_or_else(|_| panic!("set"));
    it.run(
        "console.log(back.message, back.isAxiosError, back.code, back.response.status, back.response.data, typeof back.response.request.self, typeof back.response.fn);",
    )
    .unwrap_or_else(|_| panic!("script must run"));
    assert_eq!(
        it.out.join("|"),
        "Request failed true ERR_BAD_REQUEST 404 nope undefined undefined"
    );
}

#[test]
fn tls_loopback_handshake_alpn_and_round_trip_with_a_trusted_ca() {
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let cert = hex(include_str!("../tests/fixtures/tls/cert.pem"));
    let key = hex(include_str!("../tests/fixtures/tls/key.pem"));
    let ca = hex(include_str!("../tests/fixtures/tls/ca.pem"));
    let script = format!(
        r#"
        var cert = '{cert}', key = '{key}', ca = '{ca}';
        var l = __thaw_tls_server_listen('127.0.0.1', 0, cert, key).split(':'); // ok:<handle>:<port>
        // verification|alpn|deferName|versions
        var op = __thaw_tls_connect_start('127.0.0.1', Number(l[2]), 'localhost', ca, '', '', '1|' + Buffer.from('http/1.1').toString('hex') + '|0|');
        var client, server;
        (function step() {{
          if (!client) {{ var r = __thaw_async_poll(op); if (r !== 'pending') {{ client = r.split(':'); console.log(r.slice(0, 3)); }} }}
          if (!server) {{ var a = __thaw_tls_server_poll_accept(Number(l[1])); if (a.indexOf('ok:') === 0) server = a.split(':'); }}
          if (!client || !server) return setTimeout(step, 1);
          console.log(__thaw_tls_write(Number(client[1]), Buffer.from('hello tls').toString('hex')));
          (function read() {{
            var d = __thaw_tls_poll_read(Number(server[1]));
            if (d.indexOf('ok:') !== 0) {{ if (++reads > 2000) {{ console.log('gave up', d); return; }} return setTimeout(read, 1); }}
            console.log(Buffer.from(d.slice(3), 'hex').toString());
            console.log(JSON.parse(__thaw_tls_authorization(Number(client[1]))).authorized);
            __thaw_tls_destroy(Number(client[1])); __thaw_tls_server_close(Number(l[1]));
          }})();
        }})();
        "#
    );
    let out = run_ok(&script);
    assert_eq!(out, "ok:|ok|hello tls|true");
}

#[test]
fn server_socket_with_unread_data_reads_eof_after_peer_destroy() {
    // The accepted side must see the buffered byte and then EOF once the peer is destroyed (the half-open read path
    // the registry shim's accepted-socket pump relies on to stop).
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let mut it = Interp::new();
            it.run(r#"
                var l = __thaw_net_listen('127.0.0.1', 0).split(':');
                var op = __thaw_net_connect_start('127.0.0.1', Number(l[2]));
                var conn = null, acc = null, wrote = false, closed = false;
                (function wait() {
                  if (!conn) { var r = __thaw_async_poll(op); if (r === 'pending') return setTimeout(wait, 1); conn = r.split(':'); }
                  if (!acc) { var a = __thaw_net_poll_accept(Number(l[1])); if (a === 'err:pending') return setTimeout(wait, 1); acc = a.split(':'); }
                  if (!wrote) { __thaw_net_write(Number(conn[1]), Buffer.from('x').toString('hex')); wrote = true; }
                  var d = __thaw_net_poll_read(Number(acc[1]), true);
                  if (d === 'pending') return setTimeout(wait, 1);
                  console.log(d);
                  if (d.indexOf('ok:') === 0 && !closed) { closed = true; __thaw_net_destroy(Number(conn[1])); return setTimeout(wait, 1); }
                  __thaw_net_destroy(Number(acc[1]));
                  __thaw_net_close_listener(Number(l[1]));
                })();
            "#).unwrap_or_else(|_| panic!("script must run"));
            it.run_event_loop().unwrap_or_else(|_| panic!("event loop"));
            let _ = sender.send(it.out.join("|"));
        })
        .expect("spawn");
    let out = receiver
        .recv_timeout(std::time::Duration::from_secs(15))
        .expect("server socket never reached EOF (hang)");
    assert_eq!(out, "ok:78|eof");
}

#[test]
fn destroy_right_after_write_still_delivers_the_written_bytes() {
    // Node (libuv) hands a small write to the kernel inside write(), so destroy() right after it (ws `send()` then
    // `terminate()`) still delivers the bytes. The writer thread's queue must not be lost to the close.
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let mut it = Interp::new();
            it.run(r#"
                var l = __thaw_net_listen('127.0.0.1', 0).split(':');
                var op = __thaw_net_connect_start('127.0.0.1', Number(l[2]));
                var conn = null, acc = null, sent = false, got = '';
                (function wait() {
                  if (!conn) { var r = __thaw_async_poll(op); if (r === 'pending') return setTimeout(wait, 1); conn = r.split(':'); }
                  if (!acc) { var a = __thaw_net_poll_accept(Number(l[1])); if (a === 'err:pending') return setTimeout(wait, 1); acc = a.split(':'); }
                  if (!sent) { sent = true; __thaw_net_write(Number(conn[1]), Buffer.from('hello').toString('hex')); }
                  var d = __thaw_net_poll_read(Number(acc[1]));
                  if (d === 'pending') return setTimeout(wait, 1);
                  if (d.indexOf('ok:') !== 0) return;
                  __thaw_net_write(Number(acc[1]), Buffer.from('echo').toString('hex'));
                  __thaw_net_destroy(Number(acc[1]));
                  (function read() {
                    var e = __thaw_net_poll_read(Number(conn[1]));
                    if (e === 'pending') return setTimeout(read, 1);
                    if (e.indexOf('ok:') === 0) { got += Buffer.from(e.slice(3), 'hex').toString(); return setTimeout(read, 1); }
                    console.log(got + '|' + e);
                    __thaw_net_destroy(Number(conn[1]));
                    __thaw_net_close_listener(Number(l[1]));
                  })();
                })();
            "#).unwrap_or_else(|_| panic!("script must run"));
            it.run_event_loop().unwrap_or_else(|_| panic!("event loop"));
            let _ = sender.send(it.out.join("|"));
        })
        .expect("spawn");
    let out = receiver
        .recv_timeout(std::time::Duration::from_secs(15))
        .expect("client never reached EOF (hang)");
    assert_eq!(out, "echo|eof");
}

#[test]
fn native_destroy_right_after_write_still_delivers_the_written_bytes() {
    // The same sequence without the JS interpreter's delay between the two calls: write() then destroy() back to back.
    use crate::net::{net_destroy, net_write, NET_STREAMS};
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    let (server, _) = listener.accept().unwrap();
    NET_STREAMS.lock().unwrap().1.insert(7777, server.into());
    assert_eq!(net_write(7777, b"hello"), "ok");
    net_destroy(7777);
    let mut got = Vec::new();
    client.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"hello");
}

#[test]
fn tls_peer_closing_without_close_notify_reads_as_eof() {
    // Node (OpenSSL, IGNORE_UNEXPECTED_EOF) reads a peer that drops TCP without close_notify as a plain EOF.
    let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let cert = hex(include_str!("../tests/fixtures/tls/cert.pem"));
    let key = hex(include_str!("../tests/fixtures/tls/key.pem"));
    let ca = hex(include_str!("../tests/fixtures/tls/ca.pem"));
    let script = format!(
        r#"
        var cert = '{cert}', key = '{key}', ca = '{ca}';
        var l = __thaw_tls_server_listen('127.0.0.1', 0, cert, key).split(':');
        var op = __thaw_tls_connect_start('127.0.0.1', Number(l[2]), 'localhost', ca, '', '', '1|' + Buffer.from('http/1.1').toString('hex') + '|0|');
        var client, server, reads = 0;
        (function step() {{
          if (!client) {{ var r = __thaw_async_poll(op); if (r !== 'pending') client = r.split(':'); }}
          if (!server) {{ var a = __thaw_tls_server_poll_accept(Number(l[1])); if (a.indexOf('ok:') === 0) server = a.split(':'); }}
          if (!client || !server) return setTimeout(step, 1);
          // the server drops its TCP socket with no TLS close_notify
          __thaw_tls_destroy(Number(server[1]));
          (function read() {{
            var d = __thaw_tls_poll_read(Number(client[1]));
            if (d === 'pending') {{ if (++reads > 2000) {{ console.log('gave up'); return; }} return setTimeout(read, 1); }}
            console.log(d);
            __thaw_tls_destroy(Number(client[1])); __thaw_tls_server_close(Number(l[1]));
          }})();
        }})();
        "#
    );
    let out = run_ok(&script);
    assert_eq!(out, "eof");
}

/// A readiness watch fires from the loop when the fd becomes readable (a pending connection on a listener), and a
/// peer that closes first also wakes a watch on the accepted stream.
#[test]
fn readiness_watch_fires_for_a_pending_connection_and_for_a_peer_close() {
    let out = run_ok(
        r#"
        var l = __thaw_net_listen('127.0.0.1', 0).split(':');
        var client = __thaw_net_connect('127.0.0.1', Number(l[2])).split(':');
        __thaw_net_watch('listener', Number(l[1]), function () {
          var acc = __thaw_net_poll_accept(Number(l[1])).split(':');
          console.log('accepted');
          var h = Number(acc[1]);
          __thaw_net_watch('tcp', h, function () { console.log('peer', __thaw_net_poll_read(h, true)); }, true);
          __thaw_net_destroy(Number(client[1]));
        }, true);
        "#,
    );
    assert_eq!(out, "accepted|peer eof");
}

/// `drop_pending_work` (exit / fatal path) must drop readiness watchers with the timers, or a listening server's
/// watch keeps the process alive after an unhandled rejection.
#[test]
fn dropping_pending_work_drops_readiness_watchers() {
    let mut it = Interp::new();
    it.run(
        "var l = __thaw_net_listen('127.0.0.1', 0).split(':'); globalThis.w = __thaw_net_watch('listener', Number(l[1]), function () {}, true);",
    )
    .unwrap_or_else(|_| panic!("script must run"));
    assert!(it.work_pending(), "a referenced watch keeps the loop alive");
    it.drop_pending_work();
    assert!(!it.work_pending(), "the watch is dropped with the other pending work");
}
