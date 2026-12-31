//! Host functions behind the registry's `node:os`, `node:tty` and raw `process` stream shims:
//! `__thaw_os_*`, `__thaw_tty_write`, `__thaw_process_write_bytes`, `__thaw_process_is_tty`.
//! Plain std/libc (no dependency on the Thaw runtime crates); the JSON shapes match the retired-engine host.

use std::io::Write;

use crate::builtins::json_quote;
pub(crate) use crate::fs_native::*;
pub(crate) use crate::os_native::*;
use crate::*;

pub(crate) fn q(s: &str) -> String {
    let mut out = String::new();
    json_quote(s, &mut out);
    out
}

/// The v8 `heap_size_limit` when no resourceLimits cap is set: 4 GiB, the registry's own fallback figure.
const V8_DEFAULT_HEAP_LIMIT: usize = 4 << 30;

/// The `__thaw_memory_usage` figures of this thread (also served to `worker.getHeapStatistics()` by the worker itself).
pub(crate) fn memory_usage_json(it: &Interp) -> String {
    let used: usize = crate::gc_registry::live_objs()
        .iter()
        .map(|o| crate::estimate_bytes(o))
        .sum();
    let limit = if crate::heap_limit::enabled() {
        crate::heap_limit::limit().max(used)
    } else {
        V8_DEFAULT_HEAP_LIMIT.max(used)
    };
    let (code, bytecode, source) = code_figures(it);
    format!("{{\"malloc_size\":{used},\"malloc_limit\":{limit},\"memory_used_size\":{used},\"js_func_code_size\":{code},\"bytecode_size\":{bytecode},\"source_size\":{source}}}")
}

/// The v8 code figures of this thread as `(code_and_metadata, bytecode_and_metadata, source)` bytes. Each live function
/// (deduplicated by its `FuncDef`) counts its AST share (the struct and its source span); once compiled it also counts
/// its compiled body. Bytecode is the AST share of functions not yet compiled. Source is the text of every run.
// ponytail: the compiled body is counted at its top level (each statement and expression box's inline captures, not
// the boxes nested inside them); the AST share is the source span, not the parser's node tree. Upgrade path: walk the
// compiled tree when these figures must track V8's more closely.
fn code_figures(it: &Interp) -> (usize, usize, usize) {
    let mut seen = std::collections::HashSet::new();
    let (mut code, mut bytecode) = (0usize, 0usize);
    for o in crate::gc_registry::live_objs().iter() {
        let kind = o.kind.borrow();
        let crate::Kind::Closure { def, .. } = &*kind else {
            continue;
        };
        if !seen.insert(std::rc::Rc::as_ptr(def)) {
            continue;
        }
        let ast =
            std::mem::size_of::<crate::FuncDef>() + def.src.2.saturating_sub(def.src.1) as usize;
        let compiled = match def.cstate.try_borrow() {
            Ok(state) => match &*state {
                crate::compile::CState::Compiled(c) => Some(compiled_bytes(c)),
                _ => None,
            },
            Err(_) => None,
        };
        code += ast + compiled.unwrap_or(0);
        if compiled.is_none() {
            bytecode += ast;
        }
    }
    let source = it.sources.values().map(|text| text.len()).sum();
    (code, bytecode, source)
}

fn compiled_bytes(c: &crate::compile::CompiledFn) -> usize {
    std::mem::size_of::<crate::compile::CompiledFn>()
        + c.body
            .iter()
            .map(|st| std::mem::size_of_val(&**st))
            .sum::<usize>()
        + c.expr_body
            .as_ref()
            .map_or(0, |ex| std::mem::size_of_val(&**ex))
}

/// The compiler's dynamic-value helpers (`getDynamicValue("__thaw_...")`) the retired-engine realm defines in its
/// runtime prelude; only the ones that are plain JavaScript.
// ponytail: graph-origin identity (`__thaw_strict_equal_dynamic` on shadow containers) and native-callback
// comparison are retired-engine-only; add when a thaw-js program compares such values.
const DYNAMIC_HELPERS: &str = r#"
(function () {
  function put(name, fn) { Object.defineProperty(globalThis, name, { value: fn, writable: false, configurable: false, enumerable: false }); }
  put('__thaw_unary_plus', function (v) { return +v; });
  put('__thaw_unary_minus', function (v) { return -v; });
  put('__thaw_unary_bitnot', function (v) { return ~v; });
  put('__thaw_has_byte_length', function (v) { try { return typeof v.byteLength === 'number' ? 1 : 0; } catch (e) { return 0; } });
  put('__thaw_all_byte_views', function (list) {
    if (!Array.isArray(list)) return 0;
    for (var i = 0; i < list.length; i++) if (!(list[i] instanceof Uint8Array) || !ArrayBuffer.isView(list[i])) return 0;
    return 1;
  });
  put('__thaw_received_text', function (v) {
    if (v === null || v === undefined) return ' Received ' + v;
    if (typeof v === 'function') return ' Received function ' + v.name;
    if (typeof v === 'object') { var n = v.constructor && v.constructor.name; return ' Received an instance of ' + (n || 'Object'); }
    return ' Received type ' + typeof v + ' (' + (typeof v === 'string' ? "'" + v.slice(0, 25) + "'" : String(v)) + ')';
  });
  put('__thaw_defer_thenable', function (value, known) {
    if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return value;
    var then = known;
    // native `await` passes the `then` it already read, so a getter runs once
    if (arguments.length < 2) try { then = value.then; } catch (error) { return Promise.reject(error); }
    if (typeof then !== 'function') return value;
    // a real Promise is awaited as it is, not adopted in later jobs
    if (then === Promise.prototype.then && value instanceof Promise) return value;
    return new Promise(function (resolve, reject) {
      Promise.resolve().then(function () {
        try { then.call(value, resolve, reject); } catch (error) { reject(error); }
      });
    });
  });
  put('__thaw_error_properties_json', function (error) {
    if (!error || (typeof error !== 'object' && typeof error !== 'function')) return '';
    var out = {};
    for (var key in error) {
      if (key === 'message' || key === 'name' || key === 'stack') continue;
      var value = error[key], type = typeof value;
      // an own `undefined` (`context: undefined`) crosses as the napi undefined marker, which decodes back to undefined
      if (type === 'undefined' && Object.prototype.hasOwnProperty.call(error, key)) { out[key] = { '$__thaw_napi_undefined$': true }; continue; }
      if (type === 'string' || type === 'number' || type === 'boolean' || value === null || type === 'object') out[key] = value;
    }
    if (error['\u0000node']) out['\u0000node'] = '1';
    // an emitter names itself on the Error it throws for an unlistened 'error' event (empty: a plain EventEmitter)
    var emittedOn = error[Symbol.for('thaw.emittedErrorOn')];
    if (typeof emittedOn === 'string') out['\u0000emit'] = emittedOn;
    // cycle- and depth-safe: a nested response/request graph (axios) is copied as far as it is a tree
    var stack = [];
    return JSON.stringify(out, function (k, v) {
      if (typeof v !== 'object' || v === null) return v;
      while (stack.length && stack[stack.length - 1] !== this) stack.pop();
      if (stack.length > 5 || stack.indexOf(v) >= 0) return undefined;
      stack.push(v);
      return v;
    });
  });
  put('__thaw_json_stringify_direct', function (v) { return JSON.stringify(v, function (key, item) { return typeof key === 'string' && /^\u0003R?\d+(:|$)/.test(key) ? undefined : item; }); });
  put('__thaw_update_dynamic_value', function (value, increment) { var updated = value; var old = increment ? updated++ : updated--; return [old, updated]; });
  put('__thaw_dynamic_add', function (l, r) { return l + r; });
  put('__thaw_dynamic_binary', function (op, l, r) { switch (op) { case '-': return l - r; case '*': return l * r; case '/': return l / r; case '%': return l % r; case '&': return l & r; case '|': return l | r; case '^': return l ^ r; case '<<': return l << r; default: return l >> r; } });
  put('__thaw_typeof_dynamic_value', function (v) { return typeof v; });
  put('__thaw_is_truthy_dynamic_value', function (v) { return !!v; });
  put('__thaw_is_undefined_dynamic_value', function (v) { return v === undefined; });
  put('__thaw_is_null_dynamic_value', function (v) { return v === null; });
  put('__thaw_is_nullish_dynamic_value', function (v) { return v == null; });
  put('__thaw_is_array_dynamic_value', function (v) { return Array.isArray(v); });
  put('__thaw_is_view_dynamic_value', function (v) { return ArrayBuffer.isView(v) || (typeof DataView === 'function' && v instanceof DataView); });
  put('__thaw_is_buffer_dynamic_value', function (v) { return typeof Buffer === 'function' && Buffer.isBuffer(v); });
  // A native Symbol reaches this realm as its wire text: compare it with a live Symbol through the property-key decode.
  put('__thaw_strict_equal_dynamic', function (l, r) {
    if (l === r) return true;
    if (typeof l === 'string' && typeof r === 'symbol') return globalThis.__thaw_property_key(l) === r;
    if (typeof r === 'string' && typeof l === 'symbol') return globalThis.__thaw_property_key(r) === l;
    return false;
  });
  put('__thaw_strict_equal_null_dynamic', function (v) { return v === null; });
  put('__thaw_strict_equal_undefined_dynamic', function (v) { return v === undefined; });
  put('__thaw_strict_equal_number_dynamic', function (text, v) { return typeof v === 'number' && v === Number(text); });
  put('__thaw_strict_equal_bigint_dynamic', function (digits, v) { return typeof v === 'bigint' && v === BigInt(digits); });
  put('__thaw_native_loose_equal', function (l, r, lk, rk) { return (lk === 1 ? BigInt(l) : l) == (rk === 1 ? BigInt(r) : r); });
  put('__thaw_instanceof_dynamic_value', function (v, target) { return typeof target === 'function' ? v instanceof target : false; });
  put('__thaw_instanceof_dynamic_value_by_name', function (name, v) {
    var c = globalThis[name];
    if (typeof c === 'function' && v instanceof c) return true;
    // an imported class is no (or another) global: match by the constructor name along the prototype chain
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) return false;
    for (var p = Object.getPrototypeOf(v); p; p = Object.getPrototypeOf(p)) {
      var k = Object.getOwnPropertyDescriptor(p, 'constructor');
      if (k && typeof k.value === 'function' && k.value.name === name) return true;
    }
    return false;
  });
})();
"#;

impl Interp {
    pub(crate) fn install_sysio(&mut self) {
        self.run_builtin(DYNAMIC_HELPERS)
            .unwrap_or_else(|_| panic!("thaw-js dynamic helper prelude must evaluate"));
        #[cfg(unix)]
        ignore_sigpipe();
        let g = self.global.clone();
        self.install_child_process();
        let f = self.native(|it, _, a| it.report_uncaught(arg(a, 0)));
        g.declare("__thaw_report_uncaught", f, true);
        let f = self.native(|_, _, _| Ok(Value::str(&identity())));
        g.declare("__thaw_os_identity", f, true);
        let f = self.native(|_, _, _| Ok(Value::str(&info())));
        g.declare("__thaw_os_info", f, true);
        let f = self.native(|it, _, a| {
            Ok(Value::str(&priority_result(get_priority(
                it.num(&arg(a, 0)) as i32,
            ))))
        });
        g.declare("__thaw_os_get_priority", f, true);
        let f = self.native(|it, _, a| {
            let (pid, prio) = (it.num(&arg(a, 0)) as i32, it.num(&arg(a, 1)) as i32);
            Ok(Value::str(&priority_result(set_priority(pid, prio))))
        });
        g.declare("__thaw_os_set_priority", f, true);
        let f = self.native(|it, _, _| match network_interfaces_json() {
            Ok(json) => Ok(Value::str(&json)),
            Err(message) => it.throw_error("Error", &message),
        });
        g.declare("__thaw_os_network_interfaces", f, true);
        let f = self.native(|it, _, a| Ok(Value::Bool(fd_is_tty(it.num(&arg(a, 0)) as i32))));
        g.declare("__thaw_process_is_tty", f, true);
        // process.stdin (process_stdin.js): the reader thread, its ref state, and terminal raw mode
        let f = self.native(|it, _, _| {
            start_stdin_fd(0);
            it.rt.stdin_started = true;
            Ok(Value::Undefined)
        });
        g.declare("__thaw_process_start_stdin", f, true);
        let f = self.native(|_, _, a| {
            set_stdin_ref(arg(a, 0).truthy());
            Ok(Value::Undefined)
        });
        g.declare("__thaw_process_set_stdin_ref", f, true);
        let f = self.native(|_, _, a| Ok(Value::Bool(set_stdin_raw_mode(arg(a, 0).truthy()))));
        g.declare("__thaw_process_set_raw_mode", f, true);
        // The v8 figures (the registry's getHeapStatistics and memoryUsage): `estimate_bytes` summed over this thread's
        // live objects. The limit is the resourceLimits cap when one is set, else a constant (see `heap_limit`).
        // ponytail: the registry is per OS thread. Under the thread coroutine backend (THAW_JS_CO=thread, the default
        // off Linux x86_64/aarch64) an object built on a coroutine thread is missed by a read on another thread.
        // Upgrade path: move the object list with `host::park_host_tls` like `heap_limit::take`.
        let f = self.native(|it, _, _| Ok(Value::str(&memory_usage_json(it))));
        g.declare("__thaw_memory_usage", f, true);
        // This thread's heap snapshot as Node's `.heapsnapshot` JSON text (`heapsnap.rs`); the v8 module chunks it.
        let f = self.native(|_, _, _| Ok(Value::str(&crate::heapsnap::snapshot_json())));
        g.declare("__thaw_heap_snapshot", f, true);
        // (fd, raw) -> whether the terminal took the mode; registry tty.ReadStream.setRawMode calls it for its own fd
        let f = self.native(|it, _, a| {
            let fd = it.num(&arg(a, 0)) as i32;
            Ok(Value::Bool(
                fd >= 0 && set_fd_raw_mode(fd, arg(a, 1).truthy()),
            ))
        });
        g.declare("__thaw_tty_set_raw_mode", f, true);
        // (fd, hex) -> raw bytes to stdout/stderr, after any pending partial line
        let f = self.native(|it, _, a| {
            let fd = it.num(&arg(a, 0)) as i32;
            let Some(bytes) = unhex(&it.to_str(&arg(a, 1))).filter(|_| matches!(fd, 1 | 2)) else {
                return it.throw_error("TypeError", "invalid raw process output");
            };
            if fd == 1 {
                it.flush_partial();
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(&bytes).and_then(|()| out.flush());
            } else {
                let mut out = std::io::stderr().lock();
                let _ = out.write_all(&bytes).and_then(|()| out.flush());
            }
            Ok(Value::Undefined)
        });
        g.declare("__thaw_process_write_bytes", f, true);
        // (fd, hex) -> bytes to an arbitrary descriptor
        let f = self.native(|it, _, a| {
            let fd = it.num(&arg(a, 0)) as i32;
            let Some(bytes) = unhex(&it.to_str(&arg(a, 1))).filter(|_| fd >= 0) else {
                return it.throw_error("TypeError", "invalid tty output");
            };
            it.flush_partial();
            let _ = std::io::stdout().flush();
            #[cfg(unix)]
            {
                let mut left = &bytes[..];
                while !left.is_empty() {
                    let n = unsafe { libc::write(fd, left.as_ptr().cast(), left.len()) };
                    if n < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        return it.throw_error("Error", &e.to_string());
                    }
                    left = &left[n as usize..];
                }
            }
            Ok(Value::Undefined)
        });
        g.declare("__thaw_tty_write", f, true);
    }
}

// ----- process.stdin on the main thread: a reader thread feeds the loop through `poll_stdin` -----
// Port of the retired engine processes.rs (`start_host_stdin` / `poll_host_stdin`) and filesystem.rs state.

enum StdinEvent {
    Data(Vec<u8>),
    End,
}

struct HostStdin {
    events: std::sync::mpsc::Receiver<StdinEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
}

thread_local! {
    static HOST_STDIN: std::cell::RefCell<Option<HostStdin>> = const { std::cell::RefCell::new(None) };
    /// `process.stdin.unref()`: stdin still delivers data but no longer keeps the loop alive.
    static HOST_STDIN_UNREFED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Starts the reader thread for descriptor `fd` (once per thread).
pub(crate) fn start_stdin_fd(fd: i32) {
    HOST_STDIN.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let (sender, events) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            loop {
                #[cfg(unix)]
                let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
                #[cfg(not(unix))]
                let read = {
                    let _ = fd;
                    std::io::Read::read(&mut std::io::stdin(), &mut buffer)
                        .map_or(-1, |n| n as isize)
                };
                if read < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if read == 0 {
                    break;
                }
                let data = buffer[..read as usize].to_vec();
                if sender.send(StdinEvent::Data(data)).is_err() {
                    return;
                }
            }
            let _ = sender.send(StdinEvent::End);
        });
        *slot.borrow_mut() = Some(HostStdin {
            events,
            thread: Some(thread),
        });
    });
}

/// The stdin events since the last poll, as a JSON array: `[{"type":"data","value":"<hex>"}, {"type":"end"}]`.
pub(crate) fn poll_stdin() -> String {
    let items: Vec<String> = take_stdin_events()
        .into_iter()
        .map(|event| match event {
            StdinEvent::Data(value) => format!(r#"{{"type":"data","value":"{}"}}"#, hex(&value)),
            StdinEvent::End => r#"{"type":"end"}"#.to_string(),
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// The bytes read since the last call, and whether the stream has ended. The IPC channel (ipc.rs) reads through this.
pub(crate) fn drain_stdin() -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut ended = false;
    for event in take_stdin_events() {
        match event {
            StdinEvent::Data(value) => bytes.extend_from_slice(&value),
            StdinEvent::End => ended = true,
        }
    }
    (bytes, ended)
}

/// Drains the reader's queue. The reader is joined and forgotten once it reports the end (the last event is `End`).
fn take_stdin_events() -> Vec<StdinEvent> {
    HOST_STDIN.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(stdin) = slot.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut finished = false;
        loop {
            match stdin.events.try_recv() {
                Ok(data @ StdinEvent::Data(_)) => events.push(data),
                Ok(StdinEvent::End) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    events.push(StdinEvent::End);
                    finished = true;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        if finished {
            if let Some(thread) = stdin.thread.take() {
                let _ = thread.join();
            }
            *slot = None;
        }
        events
    })
}

/// stdin keeps the loop alive: started, and not unref'd.
pub(crate) fn stdin_active() -> bool {
    !HOST_STDIN_UNREFED.with(std::cell::Cell::get) && HOST_STDIN.with(|s| s.borrow().is_some())
}

fn set_stdin_ref(refed: bool) {
    HOST_STDIN_UNREFED.with(|flag| flag.set(!refed));
}

/// Like Node (libuv), never die of SIGPIPE: a write to a pipe whose reader is gone must surface as EPIPE.
#[cfg(unix)]
pub(crate) fn ignore_sigpipe() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    });
}

/// Original terminal settings of every descriptor currently in raw mode (restored at exit).
#[cfg(unix)]
static ORIGINAL_STDIN_TERMIOS: std::sync::Mutex<Vec<(libc::c_int, libc::termios)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(unix)]
static STDIN_RESTORE_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Puts the terminal settings of every raw-mode descriptor back. Called at exit (`atexit`, and by the host
/// before `_exit`, which skips `atexit`).
#[cfg(unix)]
pub(crate) fn restore_stdin_termios() {
    let saved = std::mem::take(
        &mut *ORIGINAL_STDIN_TERMIOS
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    );
    for (fd, termios) in saved {
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &termios);
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn restore_stdin_termios() {}

#[cfg(unix)]
extern "C" fn restore_stdin_termios_at_exit() {
    restore_stdin_termios();
}

/// Switches a terminal descriptor into (or out of) raw mode; the original settings are restored at exit.
#[cfg(unix)]
pub(crate) fn set_fd_raw_mode(fd: libc::c_int, enabled: bool) -> bool {
    if !enabled {
        let saved = {
            let mut originals = ORIGINAL_STDIN_TERMIOS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            originals
                .iter()
                .position(|(saved, _)| *saved == fd)
                .map(|index| originals.remove(index).1)
        };
        return match saved {
            Some(termios) => (unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) }) == 0,
            None => true,
        };
    }
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return false;
    }
    {
        let mut originals = ORIGINAL_STDIN_TERMIOS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !originals.iter().any(|(saved, _)| *saved == fd) {
            originals.push((fd, termios));
        }
    }
    unsafe {
        libc::cfmakeraw(&mut termios);
    }
    let changed = unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } == 0;
    if changed && !STDIN_RESTORE_REGISTERED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        unsafe {
            libc::atexit(restore_stdin_termios_at_exit);
        }
    }
    changed
}

#[cfg(not(unix))]
pub(crate) fn set_fd_raw_mode(_fd: i32, _enabled: bool) -> bool {
    false
}

fn set_stdin_raw_mode(enabled: bool) -> bool {
    set_fd_raw_mode(0, enabled)
}

impl Interp {
    pub(crate) fn install_fs_host(&mut self) {
        let f = self.native(|it, _, a| {
            let (op, path, value) = (
                it.to_str(&arg(a, 0)),
                it.to_str(&arg(a, 1)),
                it.to_str(&arg(a, 2)),
            );
            Ok(Value::str(&host_fs(&op, &path, &value, arg(a, 3).truthy())))
        });
        self.global.declare("__thaw_fs", f, true);
        // `__thaw_fs_take()`: the bytes parked by the last binary read (`recursive` set on a read) as a fresh
        // ArrayBuffer, in place of the hex text of `data`.
        let take = self.native(|it, _, _| Ok(it.array_buffer_from_vec(take_read_bytes())));
        self.global.declare("__thaw_fs_take", take, true);
    }
}
