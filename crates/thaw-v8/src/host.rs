//! The globals of a host program: thaw-js's own JavaScript for the web APIs (included from its sources, not
//! copied), the natives under them written for V8, timers and the event loop.
//! ponytail: no sockets, file system or `fetch` transport yet.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::io::Write;
use std::time::{Duration, Instant};

// what `child.rs` imports from here
pub(crate) use crate::child_natives::Native;
use crate::os_native as os;
use crate::sockets::WATCHES;

struct Timer {
    due: Instant,
    refed: bool,
    run: v8::Global<v8::Function>,
}

#[derive(Default)]
struct Timers {
    next: u32,
    by_id: HashMap<u32, Timer>,
    // (due, id): timers due at the same instant run in creation order
    order: BTreeMap<(Instant, u32), ()>,
}

thread_local! {
    static STARTED: Instant = Instant::now();
    static TIMERS: RefCell<Timers> = RefCell::default();
    /// When the loop first waited, and how long it has waited in all.
    static LOOP: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
    /// Set by `process.exit` and by an uncaught error.
    static EXIT: Cell<Option<i32>> = const { Cell::new(None) };
}

pub(crate) type Scope<'a, 'b, 'c> = &'a mut v8::PinScope<'b, 'c>;

pub(crate) fn num(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> u32 {
    args.get(i).number_value(scope).unwrap_or(0.0) as u32
}

pub(crate) fn ret(scope: Scope, rv: &mut v8::ReturnValue, text: &str) {
    rv.set(v8::String::new(scope, text).unwrap().into());
}

/// The bytes of a typed array. A TypeError (thrown here, `None`) for anything else, such as an object that only
/// inherits from `Buffer.prototype`.
pub(crate) fn bytes_of(scope: Scope, value: v8::Local<v8::Value>) -> Option<Vec<u8>> {
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(value) else {
        let message = v8::String::new(scope, "argument must be a typed array").unwrap();
        let error = v8::Exception::type_error(scope, message);
        scope.throw_exception(error);
        return None;
    };
    let mut out = vec![0; view.byte_length()];
    view.copy_contents(&mut out);
    Some(out)
}

/// `(typed array, start, end)` arguments as the bytes they select.
fn window(scope: Scope, args: &v8::FunctionCallbackArguments) -> Option<Vec<u8>> {
    let mut bytes = bytes_of(scope, args.get(0))?;
    let start = (num(scope, args, 1) as usize).min(bytes.len());
    let end = (num(scope, args, 2) as usize).min(bytes.len());
    bytes.truncate(end.max(start));
    Some(bytes.split_off(start))
}

pub(crate) fn ret_bytes(scope: Scope, rv: &mut v8::ReturnValue, bytes: Vec<u8>) {
    let len = bytes.len();
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
    rv.set(v8::Uint8Array::new(scope, buffer, 0, len).unwrap().into());
}

fn hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [D[(b >> 4) as usize] as char, D[(b & 15) as usize] as char])
        .collect()
}

pub(crate) fn fill_os_random(mut out: &mut [u8]) {
    while !out.is_empty() {
        // SAFETY: getrandom writes at most `out.len()` bytes.
        let n = unsafe { libc::getrandom(out.as_mut_ptr().cast(), out.len(), 0) };
        if n <= 0 {
            panic!("OS random source unavailable");
        }
        out = &mut out[n as usize..];
    }
}

macro_rules! natives {
    ($scope:ident, $global:ident, $($name:literal => |$s:ident, $a:ident, $r:ident| $body:block)*) => {$({
        let f = v8::Function::new($scope, |$s: &mut v8::PinScope, $a: v8::FunctionCallbackArguments, mut $r: v8::ReturnValue| {
            let _ = (&$s, &$a, &mut $r);
            $body
        }).unwrap();
        let key = v8::String::new($scope, $name).unwrap();
        $global.set($scope, key.into(), f.into());
    })*};
}

pub(crate) use natives;

/// Drops what the loop holds of a worker's isolate, while that isolate is alive.
pub(crate) fn forget() {
    TIMERS.take();
    WATCHES.take();
    REJECTED.take();
    HANDLED.take();
}

pub(crate) fn mark_start() {
    STARTED.with(|_| {});
}

/// Registers the natives the preludes (preludes.rs) and the bridge call.
pub(crate) fn install(scope: Scope) {
    STARTED.with(|_| {});
    let global = scope.get_current_context().global(scope);
    natives!(scope, global,
        // thaw-js's buffer.rs natives, for its Buffer prelude (buffer.js, unchanged)
        "__thaw_utf8_encode" => |s, a, r| {
            let text = a.get(0).to_rust_string_lossy(s).into_bytes();
            ret_bytes(s, &mut r, text);
        }
        "__thaw_utf8_decode" => |s, a, r| {
            let Some(bytes) = bytes_of(s, a.get(0)) else { return };
            let start = (num(s, &a, 1) as usize).min(bytes.len());
            let end = if a.get(2).is_undefined() { bytes.len() } else { (num(s, &a, 2) as usize).min(bytes.len()) };
            let slice = &bytes[start..end.max(start)];
            if a.get(3).boolean_value(s) && std::str::from_utf8(slice).is_err() {
                return;
            }
            ret(s, &mut r, &String::from_utf8_lossy(slice));
        }
        "__thaw_utf8_tail" => |s, a, r| {
            let Some(bytes) = bytes_of(s, a.get(0)) else { return };
            let tail = (1..=3.min(bytes.len())).find(|&k| matches!(std::str::from_utf8(&bytes[bytes.len() - k..]), Err(e) if e.valid_up_to() == 0 && e.error_len().is_none()));
            r.set_double(tail.unwrap_or(0) as f64);
        }
        "__thaw_hex_encode" => |s, a, r| {
            let Some(bytes) = window(s, &a) else { return };
            let text = hex(&bytes);
            ret(s, &mut r, &text);
        }
        "__thaw_hex_decode" => |s, a, r| {
            let text = a.get(0).to_rust_string_lossy(s);
            let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
            let bytes = text.as_bytes().as_chunks::<2>().0.iter().map_while(|p| Some(digit(p[0])? * 16 + digit(p[1])?)).collect();
            ret_bytes(s, &mut r, bytes);
        }
        "__thaw_latin1_decode" => |s, a, r| {
            let Some(mut bytes) = window(s, &a) else { return };
            if a.get(3).boolean_value(s) {
                bytes.iter_mut().for_each(|b| *b &= 0x7f);
            }
            let text = v8::String::new_from_one_byte(s, &bytes, v8::NewStringType::Normal).unwrap();
            r.set(text.into());
        }
        "__thaw_b64_encode" => |s, a, r| {
            const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let Some(bytes) = window(s, &a) else { return };
            let url = a.get(3).boolean_value(s);
            let table = if url { URL } else { STD };
            let mut out = String::new();
            for c in bytes.chunks(3) {
                let n = u32::from(c[0]) << 16 | u32::from(*c.get(1).unwrap_or(&0)) << 8 | u32::from(*c.get(2).unwrap_or(&0));
                for k in 0..4 {
                    if k <= c.len() { out.push(table[(n >> (18 - 6 * k) & 63) as usize] as char); } else if !url { out.push('='); }
                }
            }
            ret(s, &mut r, &out);
        }
        "__thaw_b64_decode" => |s, a, r| {
            let text = a.get(0).to_rust_string_lossy(s);
            let (mut acc, mut bits, mut out) = (0u32, 0u32, Vec::new());
            for c in text.chars() {
                let v = match c {
                    'A'..='Z' => c as u32 - 'A' as u32,
                    'a'..='z' => c as u32 - 'a' as u32 + 26,
                    '0'..='9' => c as u32 - '0' as u32 + 52,
                    '+' | '-' => 62,
                    '/' | '_' => 63,
                    '=' => break,
                    _ => continue,
                };
                acc = acc << 6 | v;
                bits += 6;
                if bits >= 8 { bits -= 8; out.push((acc >> bits & 255) as u8); }
            }
            ret_bytes(s, &mut r, out);
        }
        "__thaw_bytes_find" => |s, a, r| {
            let Some(hay) = bytes_of(s, a.get(0)) else { return };
            let needle = if a.get(1).is_array_buffer_view() { bytes_of(s, a.get(1)).unwrap_or_default() } else { vec![a.get(1).number_value(s).unwrap_or(0.0) as i64 as u8] };
            let from = a.get(2).number_value(s).unwrap_or(f64::NAN);
            let last = a.get(3).boolean_value(s);
            let found = (needle.len() <= hay.len()).then(|| {
                let max = hay.len() - needle.len();
                let hit = |i: &usize| hay[*i..*i + needle.len()] == needle[..];
                if last {
                    let from = if from.is_nan() { max as f64 } else { from.floor() };
                    (from >= 0.0).then(|| (0..=(from as usize).min(max)).rev().find(hit)).flatten()
                } else {
                    let from = if from.is_nan() { 0.0 } else { from.floor().max(0.0) };
                    (from <= max as f64).then(|| (from as usize..=max).find(hit)).flatten()
                }
            }).flatten();
            r.set_double(found.map_or(-1.0, |i| i as f64));
        }
        "__thaw_bytes_cmp" => |s, a, r| {
            let Some(x) = bytes_of(s, a.get(0)) else { return };
            let Some(y) = bytes_of(s, a.get(1)) else { return };
            let (ts, te, ss, se) = (num(s, &a, 2) as usize, num(s, &a, 3) as usize, num(s, &a, 4) as usize, num(s, &a, 5) as usize);
            let (sl, tl) = (se.saturating_sub(ss), te.saturating_sub(ts));
            let n = sl.min(tl).min(x.len().saturating_sub(ss)).min(y.len().saturating_sub(ts));
            let order = match x[ss.min(x.len())..][..n].cmp(&y[ts.min(y.len())..][..n]) { std::cmp::Ordering::Equal => sl.cmp(&tl), o => o };
            r.set_double(order as i8 as f64);
        }
        "__thaw_is_proxy" => |s, a, r| { r.set_bool(a.get(0).is_proxy()); }
        "__thaw_random_fill" => |s, a, r| {
            let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(a.get(0)) else { return };
            let len = view.byte_length();
            if len > 0 {
                // SAFETY: the view's `len` bytes are live while the call runs.
                fill_os_random(unsafe { std::slice::from_raw_parts_mut(view.data().cast::<u8>(), len) });
            }
        }
        "__timer_add" => |s, a, r| {
            let Ok(f) = v8::Local::<v8::Function>::try_from(a.get(0)) else { return };
            let run = v8::Global::new(s, f);
            let delay = Duration::from_millis(u64::from(num(s, &a, 1).max(1)));
            let id = TIMERS.with(|t| {
                let t = &mut *t.borrow_mut();
                t.next += 1;
                let due = Instant::now() + delay;
                t.order.insert((due, t.next), ());
                t.by_id.insert(t.next, Timer { due, refed: true, run });
                t.next
            });
            r.set_double(f64::from(id));
        }
        "__timer_remove" => |s, a, r| {
            let id = num(s, &a, 0);
            TIMERS.with(|t| {
                let t = &mut *t.borrow_mut();
                if let Some(timer) = t.by_id.remove(&id) {
                    t.order.remove(&(timer.due, id));
                }
            });
        }
        "__timer_ref" => |s, a, r| {
            let (id, refed) = (num(s, &a, 0), a.get(1).boolean_value(s));
            TIMERS.with(|t| if let Some(timer) = t.borrow_mut().by_id.get_mut(&id) { timer.refed = refed });
        }
        // mock timers mirror their clock into the cell compiled `Date` reads; no argument restores the wall clock
        "__thaw_test_mock_clock" => |s, a, _r| {
            if a.get(0).is_null_or_undefined() {
                if let Some(clear) = crate::bridge::host_symbol(c"thaw_mock_clock_clear") {
                    // SAFETY: the runtime's function of that name.
                    unsafe { std::mem::transmute::<*mut c_void, extern "C" fn()>(clear)() }
                }
            } else if let Some(set) = crate::bridge::host_symbol(c"thaw_mock_clock_set") {
                // SAFETY: the runtime's function of that name.
                unsafe { std::mem::transmute::<*mut c_void, extern "C" fn(f64)>(set)(a.get(0).number_value(s).unwrap_or(0.0)) }
            }
        }
        // `undefined` for text they reject, as thaw-js's
        "__thaw_btoa" => |s, a, r| {
            let text = a.get(0).to_rust_string_lossy(s);
            if let Some(out) = crate::hexcodec::btoa(&text) {
                ret(s, &mut r, &out);
            }
        }
        "__thaw_atob" => |s, a, r| {
            let text = a.get(0).to_rust_string_lossy(s);
            if let Some(out) = crate::hexcodec::atob(&text) {
                // Latin-1 characters, one byte each
                let bytes: Vec<u8> = out.chars().map(|c| c as u8).collect();
                let out = v8::String::new_from_one_byte(s, &bytes, v8::NewStringType::Normal).unwrap();
                r.set(out.into());
            }
        }
        // milliseconds since this thread's engine started
        "__thaw_perf_now" => |s, a, r| { r.set_double(STARTED.with(|t| t.elapsed().as_secs_f64() * 1000.0)); }
        // `[active, idle]` milliseconds of the event loop; zeros before it ran
        "__thaw_loop_stats" => |s, a, r| {
            let (active, idle) = LOOP.get().map_or((0.0, 0.0), |(start, idle)| {
                let elapsed = start.elapsed();
                let idle = idle.min(elapsed);
                ((elapsed - idle).as_secs_f64() * 1000.0, idle.as_secs_f64() * 1000.0)
            });
            let items = [active, idle].map(|n| v8::Number::new(s, n).into());
            r.set(v8::Array::new_with_elements(s, &items).into());
        }
        "__thaw_available_parallelism" => |s, a, r| {
            r.set_double(std::thread::available_parallelism().map_or(1, |n| n.get()) as f64);
        }
        "__thaw_url_parse" => |s, a, r| {
            let input = a.get(0).to_rust_string_lossy(s);
            let base = match a.get(1) {
                v if v.is_undefined() => None,
                v => match url::Url::parse(&v.to_rust_string_lossy(s)) {
                    Ok(base) => Some(base),
                    Err(_) => return,
                },
            };
            let Ok(u) = url::Url::options().base_url(base.as_ref()).parse(&input) else { return };
            let text = |s: &mut v8::PinScope<'_, '_>, t: &str| -> v8::Global<v8::Value> {
                let v: v8::Local<v8::Value> = v8::String::new(s, t).unwrap().into();
                v8::Global::new(s, v)
            };
            let mut items = vec![Some(u.scheme().to_string()), Some(u.username().to_string()), Some(u.password().unwrap_or("").to_string())];
            items.push((u.has_host() || u.scheme() == "file").then(|| u.host_str().unwrap_or("").to_string()));
            items.push(Some(u.port().map_or(String::new(), |p| p.to_string())));
            let tail = [u.cannot_be_a_base().then(|| u.path().to_string()), u.query().map(str::to_string), u.fragment().map(str::to_string)];
            items.push(None);
            items.extend(tail);
            let out = v8::Array::new(s, items.len() as i32);
            for (i, item) in items.iter().enumerate() {
                let value: v8::Local<v8::Value> = match item {
                    Some(t) => { let g = text(s, t); v8::Local::new(s, g) }
                    None => v8::null(s).into(),
                };
                out.set_index(s, i as u32, value);
            }
            if !u.cannot_be_a_base() {
                let segments: Vec<v8::Local<v8::Value>> = u.path_segments().map_or(vec![], |p| p.map(|p| v8::String::new(s, p).unwrap().into()).collect());
                let segments = v8::Array::new_with_elements(s, &segments);
                out.set_index(s, 5, segments.into());
            }
            r.set(out.into());
        }
        "__write" => |s, a, r| {
            // a typed array is written as it is: `pipe` splits characters between chunks
            let bytes = match v8::Local::<v8::ArrayBufferView>::try_from(a.get(1)) {
                Ok(_) => bytes_of(s, a.get(1)).unwrap_or_default(),
                Err(_) => a.get(1).to_rust_string_lossy(s).into_bytes(),
            };
            let fd = num(s, &a, 0);
            if crate::workers::capture(if fd == 2 { 2 } else { 1 }, &bytes) {
                return;
            }
            // flushed per call: compiled code writes to the same descriptors
            if fd == 2 {
                let _ = std::io::stderr().write_all(&bytes);
            } else {
                let mut out = std::io::stdout();
                let _ = out.write_all(&bytes).and_then(|()| out.flush());
            }
        }
        "__exit" => |s, a, r| {
            let code = a.get(0).number_value(s).unwrap_or(0.0) as i32;
            if crate::workers::exit(s, code) {
                return;
            }
            let _ = std::io::stdout().flush();
            std::process::exit(code);
        }
        // node:os (os_native.rs, shared with thaw-js)
        "__thaw_os_identity" => |s, a, r| { ret(s, &mut r, &os::identity()); }
        "__thaw_os_info" => |s, a, r| { ret(s, &mut r, &os::info()); }
        "__thaw_os_get_priority" => |s, a, r| {
            let pid = a.get(0).number_value(s).unwrap_or(0.0) as i32;
            ret(s, &mut r, &os::priority_result(os::get_priority(pid)));
        }
        "__thaw_os_set_priority" => |s, a, r| {
            let pid = a.get(0).number_value(s).unwrap_or(0.0) as i32;
            let priority = a.get(1).number_value(s).unwrap_or(0.0) as i32;
            ret(s, &mut r, &os::priority_result(os::set_priority(pid, priority)));
        }
        "__thaw_os_network_interfaces" => |s, a, r| {
            match os::network_interfaces_json() {
                Ok(json) => ret(s, &mut r, &json),
                Err(message) => {
                    let message = v8::String::new(s, &message).unwrap();
                    let error = v8::Exception::error(s, message);
                    s.throw_exception(error);
                }
            }
        }
        // `[user µs, system µs, maxrss KiB, …]` of `getrusage`, in `process.resourceUsage()`'s order
        "__thaw_rusage" => |s, a, r| {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            let thread = libc::RUSAGE_THREAD;
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let thread = libc::RUSAGE_SELF;
            let who = if a.get(0).boolean_value(s) { thread } else { libc::RUSAGE_SELF };
            // SAFETY: an all-zero `rusage` is valid, and `getrusage` fills it.
            let u = unsafe {
                let mut u: libc::rusage = std::mem::zeroed();
                libc::getrusage(who, &mut u);
                u
            };
            let micros = |t: libc::timeval| t.tv_sec as f64 * 1e6 + t.tv_usec as f64;
            let counts = [u.ru_maxrss, u.ru_minflt, u.ru_majflt, u.ru_nswap, u.ru_inblock, u.ru_oublock, u.ru_msgsnd, u.ru_msgrcv, u.ru_nsignals, u.ru_nvcsw, u.ru_nivcsw];
            let items: Vec<v8::Local<v8::Value>> = [micros(u.ru_utime), micros(u.ru_stime)]
                .into_iter()
                .chain(counts.into_iter().map(|n| n as f64))
                .map(|n| v8::Number::new(s, n).into())
                .collect();
            r.set(v8::Array::new_with_elements(s, &items).into());
        }
        // `[uid, euid, gid, egid]`
        "__thaw_ids" => |s, a, r| {
            // SAFETY: these four only read the process's ids.
            let ids = unsafe { [libc::getuid(), libc::geteuid(), libc::getgid(), libc::getegid()] };
            let items: Vec<v8::Local<v8::Value>> = ids.iter().map(|&n| v8::Number::new(s, f64::from(n)).into()).collect();
            r.set(v8::Array::new_with_elements(s, &items).into());
        }
        // seconds since this thread's engine started
        "__thaw_uptime" => |s, a, r| { r.set_double(STARTED.with(|t| t.elapsed().as_secs_f64())); }
        "__thaw_process_is_tty" => |s, a, r| {
            let fd = a.get(0).number_value(s).unwrap_or(0.0) as i32;
            r.set_bool(os::fd_is_tty(fd));
        }
        // process.stdin (thaw-js's process_stdin.js)
        "__thaw_process_start_stdin" => |s, a, r| { crate::stdin_native::start_stdin_fd(0); }
        "__thaw_process_set_stdin_ref" => |s, a, r| { crate::stdin_native::set_stdin_ref(a.get(0).boolean_value(s)); }
        "__thaw_process_set_raw_mode" => |s, a, r| {
            r.set_bool(crate::stdin_native::set_stdin_raw_mode(a.get(0).boolean_value(s)));
        }
    );
    crate::process::install(scope);
    crate::sockets::install(scope);
    crate::node::install(scope);
    crate::workers::install(scope);
}

/// Whether a ref'd timer or socket is still waiting.
pub(crate) fn pending() -> bool {
    TIMERS.with(|t| t.borrow().by_id.values().any(|t| t.refed))
        || WATCHES.with(|w| w.borrow().1.iter().any(|w| w.refed))
        || crate::bridge::pending_native()
        || crate::zlib::active_for(crate::node::realm())
        || crate::child::active()
        || crate::stdin_native::stdin_active()
        || crate::workers::active()
        || v8_tasks()
}

/// V8 has work of its own under way (an async `WebAssembly` compile), which keeps the program alive as in Node.
fn v8_tasks() -> bool {
    crate::started() && crate::enter(|scope, _| scope.has_pending_background_tasks())
}

/// Records an uncaught error: it is printed (a worker's goes to its parent) and ends the loop with status 1.
fn uncaught(scope: Scope, value: v8::Local<v8::Value>, text: &str) {
    if !crate::workers::uncaught(scope, value) {
        eprintln!("Uncaught {text}");
    }
    EXIT.set(Some(1));
}

/// The status `process.exit` or an uncaught error set.
pub(crate) fn exit_code() -> Option<i32> {
    EXIT.get()
}

/// Runs the queued `process.nextTick` callbacks; whether there were any.
pub(crate) fn run_ticks(scope: Scope) -> bool {
    v8::tc_scope!(let tc, scope);
    let global = tc.get_current_context().global(tc);
    let key = v8::String::new(tc, "__thaw_run_ticks").unwrap();
    let Some(run) = global
        .get(tc, key.into())
        .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
    else {
        return false;
    };
    match run.call(tc, global.into(), &[]) {
        Some(ran) => ran.boolean_value(tc),
        None => {
            thrown_in_loop(tc);
            false
        }
    }
}

/// A throw out of a loop callback: `uncaughtException` listeners take it, else it ends the program.
pub(crate) fn thrown_in_loop(tc: &mut v8::PinnedRef<v8::TryCatch<v8::HandleScope>>) {
    // a terminated worker unwinding is not an error
    if crate::workers::interrupted() {
        tc.reset();
        return;
    }
    let why = tc
        .stack_trace()
        .or_else(|| tc.exception())
        .map(|e| e.to_rust_string_lossy(tc))
        .unwrap_or_default();
    let exception = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
    tc.reset();
    let global = tc.get_current_context().global(tc);
    let key = v8::String::new(tc, "__thaw_emit_uncaught").unwrap();
    let emit = global
        .get(tc, key.into())
        .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok());
    let origin = v8::String::new(tc, "uncaughtException").unwrap();
    match emit.and_then(|f| f.call(tc, global.into(), &[exception, origin.into()])) {
        Some(handled) if handled.boolean_value(tc) => {}
        Some(_) => uncaught(tc, exception, &why),
        // the listener threw
        None => {
            let why = tc.exception().map(|e| e.to_rust_string_lossy(tc));
            let exception = tc.exception().unwrap_or(exception);
            tc.reset();
            uncaught(tc, exception, &why.unwrap_or_default());
            EXIT.set(Some(7));
        }
    }
}

type Rejection = (v8::Global<v8::Promise>, v8::Global<v8::Value>);

thread_local! {
    /// Script promises rejected with no handler, oldest first.
    static REJECTED: RefCell<Vec<Rejection>> = const { RefCell::new(Vec::new()) };
    /// Reported promises that got a handler since, for `rejectionHandled`.
    static HANDLED: RefCell<Vec<v8::Global<v8::Promise>>> = const { RefCell::new(Vec::new()) };
}

/// Marks a promise reported as unhandled.
fn reported<'s>(scope: &v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Private> {
    let name = v8::String::new(scope, "thaw:reported-rejection");
    v8::Private::for_api(scope, name)
}

pub(crate) unsafe extern "C" fn promise_rejected(message: v8::PromiseRejectMessage) {
    v8::callback_scope!(unsafe scope, &message);
    let promise = message.get_promise();
    match message.get_event() {
        v8::PromiseRejectEvent::PromiseRejectWithNoHandler => {
            let reason = message
                .get_value()
                .unwrap_or_else(|| v8::undefined(scope).into());
            let entry = (
                v8::Global::new(scope, promise),
                v8::Global::new(scope, reason),
            );
            REJECTED.with(|r| r.borrow_mut().push(entry));
        }
        v8::PromiseRejectEvent::PromiseHandlerAddedAfterReject => {
            let key = reported(scope);
            let was_reported = promise.has_private(scope, key) == Some(true);
            let promise = v8::Global::new(scope, promise);
            if was_reported {
                HANDLED.with(|h| h.borrow_mut().push(promise));
            } else {
                REJECTED.with(|r| r.borrow_mut().retain(|(p, _)| *p != promise));
            }
        }
        _ => {}
    }
}

/// Reports what is still unhandled, as Node's default does: `unhandledRejection` listeners, else an uncaught
/// exception (base.js). Whether there was anything, as listeners may queue more work.
fn report_rejections(scope: Scope) -> bool {
    // below a running microtask the jobs that would attach a handler have not run yet
    let context = scope.get_current_context();
    if context
        .get_microtask_queue()
        .is_some_and(|q| q.is_running_microtasks())
    {
        return false;
    }
    let mut any = false;
    for promise in HANDLED.take() {
        any = true;
        let Some(report) = global_function(scope, "__thaw_rejection_handled") else {
            break;
        };
        v8::scope!(let inner, scope);
        v8::tc_scope!(let tc, inner);
        let report = v8::Local::new(tc, &report);
        let this = v8::undefined(tc).into();
        let promise = v8::Local::new(tc, &promise).into();
        if report.call(tc, this, &[promise]).is_none() {
            thrown_in_loop(tc);
        }
    }
    // one at a time: a listener may handle a later one
    while EXIT.get().is_none() {
        let Some((promise, reason)) = REJECTED.with(|r| {
            let mut r = r.borrow_mut();
            (!r.is_empty()).then(|| r.remove(0))
        }) else {
            break;
        };
        any = true;
        v8::scope!(let inner, scope);
        v8::tc_scope!(let tc, inner);
        let global = tc.get_current_context().global(tc);
        let key = v8::String::new(tc, "__thaw_unhandled").unwrap();
        let Some(report) = global
            .get(tc, key.into())
            .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
        else {
            break;
        };
        let promise = v8::Local::new(tc, &promise);
        let key = reported(tc);
        let yes = v8::Boolean::new(tc, true).into();
        promise.set_private(tc, key, yes);
        let args = [v8::Local::new(tc, &reason), promise.into()];
        match report.call(tc, global.into(), &args) {
            // the error nothing took
            Some(left) if !left.is_undefined() => {
                let key = v8::String::new(tc, "stack").unwrap();
                let stack = v8::Local::<v8::Object>::try_from(left)
                    .ok()
                    .and_then(|o| o.get(tc, key.into()))
                    .filter(|s| s.is_string())
                    .unwrap_or(left);
                let text = stack.to_rust_string_lossy(tc);
                uncaught(tc, left, &text);
            }
            Some(_) => {}
            // a listener threw
            None => thrown_in_loop(tc),
        }
    }
    any
}

/// Runs microtasks and the ticks they queue until both are empty, then reports unhandled rejections.
pub(crate) fn drain(scope: Scope) {
    loop {
        scope.perform_microtask_checkpoint();
        if !run_ticks(scope) && !report_rejections(scope) {
            break;
        }
    }
}

/// Calls one loop callback, then drains its microtasks.
fn turn(scope: Scope, run: &v8::Global<v8::Function>) {
    v8::scope!(let turn, scope);
    v8::tc_scope!(let tc, turn);
    let run = v8::Local::new(tc, run);
    let this = v8::undefined(tc).into();
    if run.call(tc, this, &[]).is_none() {
        thrown_in_loop(tc);
    }
    drain(tc);
}

/// The global `name`, when it is a function.
pub(crate) fn global_function(scope: Scope, name: &str) -> Option<v8::Global<v8::Function>> {
    v8::scope!(let inner, scope);
    let global = inner.get_current_context().global(inner);
    let key = v8::String::new(inner, name)?;
    let value = global.get(inner, key.into())?;
    let function = v8::Local::<v8::Function>::try_from(value).ok()?;
    Some(v8::Global::new(inner, function))
}

/// Sleeps until a watched fd is readable or `timeout` passes (`None`: until an fd is), and returns the ready watches'
/// callbacks. A watch runs once.
fn wait_io(timeout: Option<Duration>) -> Vec<(v8::Global<v8::Function>, v8::Global<v8::Value>)> {
    let mut fds: Vec<libc::pollfd> = WATCHES.with(|w| {
        w.borrow()
            .1
            .iter()
            .map(|w| libc::pollfd {
                fd: w.fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect()
    });
    // a hooked signal ends the sleep too (`deliver_signals` reads the pipe); it does not keep the program alive
    // another thread's message ends the sleep too, and a live worker is something to sleep for
    let idle = fds.is_empty() && !crate::workers::active();
    fds.extend(
        crate::process::wake_fd()
            .into_iter()
            .chain(crate::workers::wake_fd())
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            }),
    );
    let timeout = if idle {
        Some(timeout.unwrap_or_default())
    } else {
        timeout
    };
    if fds.is_empty() {
        std::thread::sleep(timeout.unwrap_or_default());
        return Vec::new();
    }
    // rounded up: poll must not return before the timer is due
    let ms = timeout.map_or(-1, |t| {
        t.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
    });
    // SAFETY: `fds` is a live array of its length.
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) } <= 0 {
        return Vec::new();
    }
    crate::workers::drain_wake();
    WATCHES.with(|w| {
        let watches = &mut w.borrow_mut().1;
        let mut ready = fds.iter();
        let (run, keep): (Vec<_>, Vec<_>) = std::mem::take(watches)
            .into_iter()
            .partition(|_| ready.next().is_some_and(|fd| fd.revents != 0));
        *watches = keep;
        run.into_iter().map(|w| (w.run, w.frame)).collect()
    })
}

/// The next due timer's callback (base.js re-arms a repeating one).
fn due_timer() -> Option<v8::Global<v8::Function>> {
    TIMERS.with(|t| {
        let t = &mut *t.borrow_mut();
        let (due, id) = t.order.keys().next().copied()?;
        if due > Instant::now() {
            return None;
        }
        t.order.remove(&(due, id));
        Some(t.by_id.remove(&id)?.run)
    })
}

/// Hands what the `process.stdin` reader has read since the last turn to process_stdin.js. An unref'd stdin still
/// delivers while something else keeps the loop alive.
fn deliver_stdin(scope: Scope) {
    let events = crate::stdin_native::poll_stdin();
    if events == "[]" {
        return;
    }
    let Some(dispatch) = global_function(scope, "__thaw_stdin_dispatch") else {
        return;
    };
    {
        v8::scope!(let turn, scope);
        v8::tc_scope!(let tc, turn);
        let dispatch = v8::Local::new(tc, &dispatch);
        let this = v8::undefined(tc).into();
        let events = v8::String::new(tc, &events).unwrap().into();
        if dispatch.call(tc, this, &[events]).is_none() {
            thrown_in_loop(tc);
        }
    }
    drain(scope);
}

/// Emits `process`'s event for each signal that arrived.
fn deliver_signals(scope: Scope) {
    for (name, number) in crate::process::take_signals() {
        let Some(emit) = global_function(scope, "__thaw_signal_event") else {
            return;
        };
        {
            v8::scope!(let turn, scope);
            v8::tc_scope!(let tc, turn);
            let emit = v8::Local::new(tc, &emit);
            let this = v8::undefined(tc).into();
            let name = v8::String::new(tc, name).unwrap().into();
            let number = v8::Integer::new(tc, number).into();
            if emit.call(tc, this, &[name, number]).is_none() {
                thrown_in_loop(tc);
            }
        }
        drain(scope);
    }
}

/// One round of the loop: the ready sockets, then one due timer (so sockets are polled between timers). `false`
/// when nothing ref'd is left or an error ended the program.
pub(crate) fn loop_turn(scope: Scope) -> bool {
    if crate::workers::interrupted() {
        return false;
    }
    // script jobs queue native continuations and those settle script promises: until all queues are empty
    let servers = loop {
        // what V8 posted to this thread (a finished compile, a notified `Atomics.waitAsync`) settles its promise here
        while v8::Platform::pump_message_loop(&v8::V8::get_current_platform(), scope, false) {}
        drain(scope);
        // compiled `http` servers are served here too: the client they answer may be a script socket
        let servers = crate::bridge::poll_servers();
        if crate::bridge::run_native() == 0 && servers & 2 == 0 {
            break servers & 1 != 0;
        }
        if EXIT.get().is_some() || crate::bridge::native_failed() {
            return false;
        }
    };
    let delivered = crate::workers::dispatch(scope);
    if crate::workers::interrupted()
        || EXIT.get().is_some()
        || crate::bridge::native_failed()
        || !(servers || delivered || pending())
    {
        return false;
    }
    let next = TIMERS.with(|t| t.borrow().order.keys().next().map(|k| k.0));
    let mut wait = next.map(|due| due.saturating_duration_since(Instant::now()));
    // native work (its own timers and sockets) is not in this poll: look again shortly
    if servers || crate::bridge::pending_native() {
        wait = Some(wait.map_or(Duration::from_millis(1), |w| {
            w.min(Duration::from_millis(1))
        }));
    }
    // a zlib job's thread, a child process, the stdin reader and V8's compile threads wake no fd here: look again
    // shortly
    if crate::workers::watches_shared_memory() {
        let tick = Duration::from_millis(5);
        wait = Some(wait.map_or(tick, |w| w.min(tick)));
    }
    if delivered {
        wait = Some(Duration::ZERO);
    }
    let jobs = crate::zlib::active_for(crate::node::realm()) || crate::child::active();
    if jobs || crate::stdin_native::reading() || v8_tasks() {
        let tick = Duration::from_millis(1);
        wait = Some(wait.map_or(tick, |w| w.min(tick)));
    }
    let waiting = Instant::now();
    let ready = wait_io(wait);
    let (start, idle) = LOOP.get().unwrap_or((waiting, Duration::ZERO));
    LOOP.set(Some((start, idle + waiting.elapsed())));
    deliver_signals(scope);
    deliver_stdin(scope);
    for (run, frame) in ready {
        let frame = v8::Local::new(scope, &frame);
        let previous = scope.get_continuation_preserved_embedder_data();
        scope.set_continuation_preserved_embedder_data(frame);
        turn(scope, &run);
        scope.set_continuation_preserved_embedder_data(previous);
    }
    if let Some(run) = due_timer() {
        turn(scope, &run);
    }
    if jobs {
        if let Some(poll) = global_function(scope, "__thaw_poll_platform_events") {
            turn(scope, &poll);
        }
    }
    true
}

/// Runs timers and socket callbacks until none that is ref'd remains. Returns the exit status.
pub(crate) fn run_loop(scope: Scope) -> i32 {
    loop {
        while loop_turn(scope) {}
        // an uncaught error ends the process here, as in Node: a live server would otherwise keep compiled
        // code's terminal loop going
        if let Some(status) = EXIT.take() {
            let _ = std::io::stdout().flush();
            std::process::exit(status);
        }
        // compiled code still has work: not the end yet
        if pending() || crate::bridge::native_work_pending() || crate::bridge::native_failed() {
            return 0;
        }
        before_exit(scope);
        if !(pending() || crate::bridge::native_work_pending()) {
            break;
        }
    }
    exit_event(scope)
}

/// `beforeExit`, again for as long as its listeners bring the loop back to life.
pub(crate) fn before_exit(scope: Scope) {
    if let Some(emit) = global_function(scope, "__thaw_before_exit_event") {
        turn(scope, &emit);
    }
    drain(scope);
}

/// Emits `process`'s `exit` (once) and returns the program's status.
pub(crate) fn exit_event(scope: Scope) -> i32 {
    v8::tc_scope!(let tc, scope);
    let global = tc.get_current_context().global(tc);
    let key = v8::String::new(tc, "__thaw_exit_event").unwrap();
    let Some(run) = global
        .get(tc, key.into())
        .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
    else {
        return 0;
    };
    match run.call(tc, global.into(), &[]) {
        Some(status) => status.int32_value(tc).unwrap_or(0),
        None => {
            if crate::workers::interrupted() {
                return 1;
            }
            let why = tc
                .stack_trace()
                .or_else(|| tc.exception())
                .map(|e| e.to_rust_string_lossy(tc));
            let exception = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            tc.reset();
            uncaught(tc, exception, &why.unwrap_or_default());
            EXIT.take().unwrap_or(1)
        }
    }
}
