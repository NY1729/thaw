//! V8 backend of the `thaw_tjs_*` C ABI that compiled programs link (stage S0: `loadScript` and `callDynamic`
//! for primitives and JSON). Every other symbol of the ABI aborts naming itself (`abi.rs`).

mod abi;
mod aot;
mod async_hooks;
mod bridge;
#[path = "../../thaw-js/src/child.rs"]
#[allow(dead_code)]
mod child;
mod child_natives;
mod codecache;
mod crypto;
mod handles;
mod host;
#[path = "../../thaw-js/src/layout.rs"]
mod layout;
mod preludes;
mod process;
mod vm;
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
mod vmem;
mod workers;
// shared with thaw-js: neither file names an engine type
#[path = "../../thaw-js/src/dns.rs"]
mod dns;
#[path = "../../thaw-js/src/hexcodec.rs"]
#[allow(dead_code)]
mod hexcodec;
#[path = "../../thaw-js/src/hpack.rs"]
mod hpack;
#[path = "../../thaw-js/src/net.rs"]
#[allow(dead_code)]
mod net;
#[path = "../../thaw-js/src/os_native.rs"]
#[allow(dead_code)]
mod os_native;
mod sockets;
#[cfg(feature = "sqlite")]
mod sqlite;
#[path = "../../thaw-js/src/stdin_native.rs"]
#[allow(dead_code)]
mod stdin_native;
#[path = "../../thaw-js/src/udp.rs"]
mod udp;
/// What `os_native.rs` quotes its JSON with.
fn q(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}
#[path = "../../thaw-js/src/fs_native.rs"]
#[allow(dead_code)]
mod fs_native;
mod node;
#[path = "../../thaw-js/src/zlib.rs"]
#[allow(dead_code)]
mod zlib;
/// What `child.rs` asks of thaw-js.
mod json {
    pub(crate) use crate::child_natives::parse_native;
}
mod builtins {
    pub(crate) fn json_quote(s: &str, out: &mut String) {
        out.push_str(&crate::q(s));
    }
}
mod sys {
    pub(crate) fn kill(pid: i32, sig: i32) -> i32 {
        unsafe { libc::kill(pid as libc::pid_t, sig) }
    }
}
#[path = "../../thaw-js/src/tls.rs"]
#[allow(dead_code)]
mod tls;
mod tls_natives;

use std::sync::Once;

/// The preludes, already run (build.rs). Empty in a cross build.
static SNAPSHOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/preludes.snapshot"));

/// One isolate and context per thread. Never disposed from a thread-local destructor: tearing V8 down at process
/// exit is not safe. A worker thread disposes its own before it ends (`dispose`).
struct Runtime {
    isolate: *mut v8::OwnedIsolate,
    context: v8::Global<v8::Context>,
    bridge: v8::Global<v8::Object>,
    /// bridge.js's handle table, for the reads Rust answers itself.
    slots: v8::Global<v8::Array>,
}

thread_local! {
    static RUNTIME: std::cell::OnceCell<&'static Runtime> = const { std::cell::OnceCell::new() };
}

/// This thread's runtime, built on first use.
fn runtime() -> &'static Runtime {
    RUNTIME.with(|cell| *cell.get_or_init(|| Box::leak(Box::new(Runtime::new()))))
}

/// Disposes a worker thread's isolate, its last use of the engine. The `Global`s still held by thread-locals
/// check for a disposed isolate and do nothing.
fn dispose() {
    let isolate = runtime().isolate;
    host::forget();
    // SAFETY: `Runtime::new` boxed it, no scope on it is live, and nothing on this thread enters it again.
    drop(unsafe { Box::from_raw(isolate) });
}

/// Whether this thread's runtime exists. Every compiled program that links the engine makes the lifecycle calls
/// (event loop, next ticks, handle release); until it has run some script they must not build one, which costs
/// tens of MB and milliseconds.
fn started() -> bool {
    RUNTIME.with(|cell| cell.get().is_some())
}

/// No runtime, and serving the compiled program's own continuations and servers did not need one.
fn idle_without_runtime() -> bool {
    !started() && bridge::run_native() == 0 && bridge::poll_servers() == 0 && !started()
}

/// Runs `work` in this thread's context. Reentrant: compiled code calls back into the engine from inside an engine
/// call (a callback), and each level gets its own handle scope on the same isolate.
fn enter<T>(work: impl FnOnce(&mut v8::PinScope, &'static Runtime) -> T) -> T {
    let runtime = runtime();
    // SAFETY: the isolate belongs to this thread and is never dropped. V8 handle scopes nest, and each level is
    // dropped before the one that called it continues.
    let isolate: &mut v8::OwnedIsolate = unsafe { &mut *runtime.isolate };
    v8::scope!(let handles, &mut **isolate);
    let context = v8::Local::new(handles, &runtime.context);
    let scope = &mut v8::ContextScope::new(handles, context);
    work(scope, runtime)
}

impl Runtime {
    fn new() -> Self {
        static PLATFORM: Once = Once::new();
        PLATFORM.call_once(|| {
            v8::V8::initialize_platform(v8::new_default_platform(0, false).make_shared());
            v8::V8::initialize();
            // as Node and thaw-js: a write to a closed socket or pipe is EPIPE, not death
            // SAFETY: SIG_IGN installs no handler.
            unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
        });
        let mut params = v8::CreateParams::default();
        let limit = workers::HEAP_LIMIT.get();
        if limit > 0 {
            params = params.heap_limits(0, limit);
        }
        let mut isolate = v8::Isolate::new(if SNAPSHOT.is_empty() {
            params
        } else {
            params.snapshot_blob(SNAPSHOT.into())
        });
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        isolate.set_promise_reject_callback(host::promise_rejected);
        let (context, bridge, slots) = {
            v8::scope!(let handles, &mut isolate);
            // the snapshot's default context is bare (what a `vm` context starts from); the preludes' is its context 0
            let context = if SNAPSHOT.is_empty() {
                v8::Context::new(handles, Default::default())
            } else {
                v8::Context::from_snapshot(handles, 0, Default::default()).expect("prelude context")
            };
            let scope = &mut v8::ContextScope::new(handles, context);
            // V8 adds `WebAssembly` to a context after the snapshot restore: a prelude's additions would be lost
            run(scope, include_str!("../js/wasm_streaming.js")).expect("wasm_streaming.js");
            host::install(scope);
            crypto::install(scope);
            #[cfg(feature = "sqlite")]
            sqlite::install(scope);
            async_hooks::install(scope);
            bridge::install(scope);
            vm::install(scope);
            if SNAPSHOT.is_empty() {
                preludes::run(scope);
            }
            // not in the snapshot: it asks whether fd 0 is a terminal while loading
            run(
                scope,
                include_str!("../../thaw-js/src/web/process_stdin.js"),
            )
            .expect("process_stdin.js");
            let global = context.global(scope);
            let key = v8::String::new(scope, preludes::BRIDGE).unwrap();
            let api = global.get(scope, key.into()).expect("bridge.js");
            global.delete(scope, key.into());
            let api = v8::Local::<v8::Object>::try_from(api).expect("bridge.js is an object");
            let key = v8::String::new(scope, "slots").unwrap();
            let slots = api.get(scope, key.into()).expect("bridge.slots");
            let slots = v8::Local::<v8::Array>::try_from(slots).expect("bridge.slots");
            (
                v8::Global::new(scope, context),
                v8::Global::new(scope, api),
                v8::Global::new(scope, slots),
            )
        };
        bridge::install_hooks();
        Self {
            isolate: Box::into_raw(Box::new(isolate)),
            context,
            bridge,
            slots,
        }
    }
}

fn run<'s>(scope: &mut v8::PinScope<'s, '_>, source: &str) -> Option<v8::Local<'s, v8::Value>> {
    let source = v8::String::new(scope, source)?;
    v8::Script::compile(scope, source, None)?.run(scope)
}

/// The error text compiled code receives: `\u{1}name\u{1}message` (its framing of a thrown `Error`) for an
/// object with a string `message`, else `String(exception)`.
fn thrown(scope: &mut v8::PinScope, exception: Option<v8::Local<v8::Value>>) -> String {
    let Some(exception) = exception else {
        return "JavaScript execution failed".into();
    };
    let framed = v8::Local::<v8::Object>::try_from(exception)
        .ok()
        .and_then(|object| {
            let field = &mut |name: &str| {
                let key = v8::String::new(scope, name)?;
                let value = object.get(scope, key.into())?;
                value.is_string().then(|| value.to_rust_string_lossy(scope))
            };
            let message = field("message")?;
            let name = field("name").unwrap_or_else(|| "Error".into());
            Some(format!("\u{1}{name}\u{1}{message}"))
        });
    framed.unwrap_or_else(|| exception.to_rust_string_lossy(scope))
}

/// [`enter`] for work that may throw: the exception becomes the error text compiled code receives.
fn with_runtime<T>(work: impl FnOnce(&mut v8::PinScope) -> Option<T>) -> Result<T, String> {
    enter(|scope, _| {
        v8::tc_scope!(let scope, scope);
        match work(scope) {
            Some(value) => Ok(value),
            None => {
                let exception = scope.exception();
                Err(thrown(scope, exception))
            }
        }
    })
}

fn load(source: &str) -> Result<(), String> {
    with_runtime(|scope| run(scope, source).map(drop))
}

#[cfg(test)]
fn call(name: &str, wire: &str) -> Result<String, String> {
    bridge::text(
        "callByName",
        &[bridge::Arg::Text(name), bridge::Arg::Text(wire)],
    )
}

/// Runs this thread's pending jobs and timers to the end; the exit status.
fn run_event_loop() -> i32 {
    if idle_without_runtime() && (bridge::native_failed() || !bridge::native_work_pending()) {
        return 0;
    }
    enter(|scope, _| host::run_loop(scope))
}

#[cfg(test)]
mod tests {
    #[test]
    fn loads_a_script_and_calls_it_with_primitives_and_json() {
        super::load("globalThis.lib = { add(a, b) { return { sum: a + b.n, list: b.list, self: this === lib }; } };")
            .unwrap();
        let wire = r#"{"root":{"r":0},"nodes":[{"a":[{"v":1},{"r":1}]},{"o":[["n",{"v":2},7],["list",{"r":2},7]]},{"a":[{"v":"x"},{"nf":"NaN"}]}]}"#;
        assert_eq!(
            super::call("lib.add", wire).unwrap(),
            r#"{"root":{"r":0},"nodes":[{"o":[["sum",{"v":3},7],["list",{"r":1},7],["self",{"v":true},7]]},{"a":[{"v":"x"},{"nf":"NaN"}]}],"leases":[],"napiLeases":[]}"#
        );
        let error = super::call("missing", r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#).unwrap_err();
        assert_eq!(error, "\u{1}TypeError\u{1}missing is not a function");
    }

    #[test]
    fn a_native_called_from_a_script_can_call_back_into_the_engine() {
        super::load("globalThis.outer = () => { let n = 0; for (let i = 0; i < 100; i++) n += __nested(i); return n; }; globalThis.inner = (i) => i * 2;").unwrap();
        super::enter(|scope, _| {
            let nested = v8::Function::new(
                scope,
                |s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, mut r: v8::ReturnValue| {
                    let i = a.get(0).number_value(s).unwrap();
                    let wire = format!(r#"{{"root":{{"r":0}},"nodes":[{{"a":[{{"v":{i}}}]}}]}}"#);
                    let out = super::call("inner", &wire).unwrap();
                    let value: f64 = out
                        .strip_prefix(r#"{"root":{"v":"#)
                        .unwrap()
                        .split('}')
                        .next()
                        .unwrap()
                        .parse()
                        .unwrap();
                    r.set_double(value);
                },
            )
            .unwrap();
            let key = v8::String::new(scope, "__nested").unwrap();
            let global = scope.get_current_context().global(scope);
            global.set(scope, key.into(), nested.into());
        });
        let out = super::call("outer", r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#).unwrap();
        assert!(out.starts_with(r#"{"root":{"v":9900}"#), "{out}");
    }

    #[test]
    fn lifecycle_calls_do_not_build_a_runtime() {
        crate::abi::thaw_tjs_drain_next_ticks();
        assert_eq!(crate::abi::thaw_tjs_terminal_work_pending(), 0);
        assert_eq!(super::run_event_loop(), 0);
        assert_eq!(crate::abi::thaw_tjs_release_all_handles(), 0);
        assert!(!super::started());
    }

    #[test]
    fn web_globals_and_timers_behave_as_in_node() {
        super::load(include_str!("../tests/globals.js")).unwrap();
        assert_eq!(super::run_event_loop(), 0);
        let out = super::call("report", r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#).unwrap();
        let expected = include_str!("../tests/globals.expected").trim_end();
        let got: serde_free::Text = serde_free::root_string(&out);
        assert_eq!(got.0, expected);
    }

    #[test]
    fn crypto_answers_as_node_does() {
        super::load(include_str!("../tests/crypto.js")).unwrap();
        assert_eq!(super::run_event_loop(), 0);
        let out = super::call("report", r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#).unwrap();
        let expected = include_str!("../tests/crypto.expected").trim_end();
        assert_eq!(serde_free::root_string(&out).0, expected);
    }

    #[test]
    fn an_outside_signal_reaches_process_listeners_and_removal_restores_the_default() {
        const SIGNALS: [i32; 4] = [libc::SIGHUP, libc::SIGINT, libc::SIGUSR2, libc::SIGTERM];
        let disposition = |signal| {
            let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
            unsafe { libc::sigaction(signal, std::ptr::null(), &mut old) };
            old.sa_sigaction
        };
        super::load(
            "globalThis.got = [];
             const holding = setTimeout(() => got.push('timeout'), 30000);
             for (const name of ['SIGHUP', 'SIGINT', 'SIGUSR2', 'SIGTERM']) {
               process.once(name, (n, number) => {
                 got.push(n + ' ' + number);
                 if (got.length === 4) clearTimeout(holding);
               });
             }",
        )
        .unwrap();
        assert!(SIGNALS.iter().all(|&s| disposition(s) != libc::SIG_DFL));
        let sender = std::thread::spawn(|| {
            // the loop is asleep in its timer's wait by now
            std::thread::sleep(std::time::Duration::from_millis(100));
            for signal in SIGNALS {
                unsafe { libc::kill(libc::getpid(), signal) };
            }
        });
        assert_eq!(super::run_event_loop(), 0);
        sender.join().unwrap();
        super::load(
            "const all = got.sort().join();
             if (all !== 'SIGHUP 1,SIGINT 2,SIGTERM 15,SIGUSR2 12') throw new Error(all);",
        )
        .unwrap();
        assert!(SIGNALS.iter().all(|&s| disposition(s) == libc::SIG_DFL));
        // removal by hand, and a listener left in place does not keep the loop alive
        super::load(
            "const f = () => {};
             process.on('SIGINT', f); process.on('SIGHUP', f); process.off('SIGINT', f); process.removeAllListeners('SIGHUP');
             process.on('SIGUSR2', f);",
        )
        .unwrap();
        assert_eq!(disposition(libc::SIGINT), libc::SIG_DFL);
        assert_eq!(disposition(libc::SIGHUP), libc::SIG_DFL);
        assert_eq!(super::run_event_loop(), 0);
        super::load("process.removeAllListeners();").unwrap();
        assert_eq!(disposition(libc::SIGUSR2), libc::SIG_DFL);
    }

    #[test]
    fn async_webassembly_settles_and_keeps_the_program_alive() {
        super::load(
            "const bytes = new Uint8Array([0,97,115,109,1,0,0,0]);
             const res = () => new Response(bytes, { headers: { 'content-type': 'application/wasm' } });
             globalThis.seen = [];
             WebAssembly.compile(bytes).then(() => seen.push('compile'))
               .then(() => WebAssembly.instantiateStreaming(res())).then(() => seen.push('streaming'));",
        )
        .unwrap();
        assert_eq!(super::run_event_loop(), 0);
        super::load("if (seen.join() !== 'compile,streaming') throw new Error(seen.join());")
            .unwrap();
    }

    #[test]
    fn a_wait_async_timeout_fires_while_the_loop_polls_a_socket() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        super::load(&format!(
            "globalThis.seen = [];
             const server = +__thaw_net_listen('127.0.0.1', {port}).split(':')[1];
             const watch = __thaw_net_watch('listener', server, () => seen.push('socket'), true);
             const cell = new Int32Array(new SharedArrayBuffer(4));
             Atomics.waitAsync(cell, 0, 0, 50).value.then((v) => {{ seen.push(v); __thaw_net_unwatch(watch); }});"
        ))
        .unwrap();
        // wakes the poll should the timeout not: a failure instead of a hang
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let _ = std::net::TcpStream::connect(("127.0.0.1", port));
        });
        assert_eq!(super::run_event_loop(), 0);
        super::load("if (seen.join() !== 'timed-out') throw new Error(seen.join());").unwrap();
    }

    #[test]
    fn websocket_handshake_hash_is_sha1() {
        super::load(
            "const out = new Uint8Array(20); __thaw_hash('sha1', new TextEncoder().encode('a'.repeat(64) + 'bc'), out);
             if (Buffer.from(out).toString('hex') !== '28a94efdbe5a95150dc21e0856cb31546dd87433') throw new Error(Buffer.from(out).toString('hex'));",
        )
        .unwrap();
    }

    #[test]
    fn dns_lookup_answers_and_fails_as_thaw_js_does() {
        super::load(
            "if (!JSON.parse(__thaw_dns_lookup('localhost')).ok || JSON.parse(__thaw_dns_lookup('*'.repeat(64))).ok) throw new Error('dns');",
        )
        .unwrap();
    }

    /// The one string a wire result holds, without a JSON crate.
    mod serde_free {
        pub struct Text(pub String);
        pub fn root_string(wire: &str) -> Text {
            let body = wire.strip_prefix(r#"{"root":{"v":""#).expect(wire);
            let body = &body[..body.find(r#""},"nodes""#).expect(wire)];
            Text(
                body.replace("\\n", "\n")
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\"),
            )
        }
    }
}
