//! A minimal AWS Lambda custom runtime client. This is what turns a
//! compiled Thaw program with a `function handler(event: string): string`
//! into an actual deployable Lambda function: it polls the Runtime API for
//! the next invocation, calls the handler with the raw event JSON, and
//! posts the handler's raw string result back.
//!
//! Deliberately a hand-rolled blocking HTTP/1.1 client over `TcpStream`
//! rather than hyper/tokio: the Runtime API is a fixed, local-only, plain
//! HTTP endpoint with no concurrency to speak of (one invocation at a time
//! per execution environment), and pulling in a full async runtime here
//! would fight the entire point of Thaw -- small binaries, fast cold
//! start. User-code `fetch()` uses the separate fd-driven HTTP/TLS state
//! machine later in this crate; the blocking client here remains specific to
//! the Lambda Runtime API.
//!
//! Known limitations, acceptable for what this talks to: no TLS and one
//! request per TCP connection.
#![allow(clippy::missing_safety_doc)]
#![cfg_attr(test, allow(unused_unsafe))]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::io::{Read, Write};
#[cfg(unix)]
use std::net::ToSocketAddrs;
use std::net::{SocketAddr, TcpStream};
use std::os::raw::c_char;
mod simd_case;
mod sys;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use sys::{poll, pollfd, RawFd, POLLIN, POLLNVAL, POLLOUT};
use thaw_arena::NativeStr as CStr;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore};

// `arrays.rs`/`maps.rs` call several `Json` helpers (`thaw_json_strict_
// equal`, `thaw_json_typeof`, ...) that are `extern "C"` declarations
// resolved at link time against thaw-std's own staticlib (see their own
// doc comments -- not a real Cargo dependency, so `thaw-std` only exists
// as a `[dev-dependencies]` entry here, the same way thaw-std's own
// `http.rs` mirrors this back with `#[cfg(test)] use thaw_runtime as
// _;`). Without this marker import, `cargo test -p thaw-runtime` in
// isolation never actually links thaw-std's rlib in (nothing here
// references it by path), and those externs are left unresolved.
#[cfg(test)]
use thaw_std as _;

include!("runtime/native_values/numbers.rs");
include!("runtime/native_values/bigint.rs");
include!("runtime/native_values/strings.rs");
include!("runtime/native_values/arrays.rs");
include!("runtime/native_values/array_provenance.rs");
include!("runtime/native_values/regex.rs");
include!("runtime/native_values/template_strings.rs");
include!("runtime/native_values/date.rs");
include!("runtime/native_values/temporal.rs");
include!("runtime/native_values/maps.rs");
include!("runtime/native_values/errors.rs");
include!("runtime/native_values/objects.rs");
include!("runtime/native_values/bytes.rs");
include!("runtime/abi.rs");

/// The Node-style error inspector (thaw-std). Compiled code registers it only when the program can build or
/// print rich errors, so a program that never does keeps the JSON/inspect machinery out of its executable.
static ERROR_INSPECTOR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// `console.log` of a string: ordinary text passes through; a framed or tagged Error text goes to the registered
/// inspector (`thaw_error_to_string` without one).
///
/// # Safety
/// `value` must be null or a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_error_console_text(value: *const c_char) -> *const c_char {
    if value.is_null() || unsafe { *value } as u8 >= 0x20 || unsafe { *value } == 0 {
        return value;
    }
    let inspector = ERROR_INSPECTOR.load(std::sync::atomic::Ordering::Relaxed);
    if inspector == 0 {
        return unsafe { thaw_error_to_string(value) };
    }
    let inspect: unsafe extern "C" fn(*const c_char) -> *const c_char =
        unsafe { std::mem::transmute(inspector) };
    unsafe { inspect(value) }
}

/// # Safety
/// `inspector` must be `thaw_error_console_inspect`.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_set_error_inspector(inspector: usize) {
    ERROR_INSPECTOR.store(inspector, std::sync::atomic::Ordering::Relaxed);
}

/// One line on stderr; unlike `eprintln!` a closed pipe (EPIPE) is ignored instead of panicking, which aborts
/// inside an `extern "C"` fn.
fn eprint_line(line: &str) {
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("{line}\n").as_bytes());
}

/// Prints an uncaught compiled exception before the process exits
/// unsuccessfully.
///
/// `error` is the exception channel's own raw tagged string (see
/// `errors.rs`'s doc comment: `\u{1}<Name>\u{1}<message>` or an
/// untagged plain string), never printed as-is before now -- the
/// control-byte markers aren't visible in a terminal, so `\u{1}Error
/// \u{1}boom` rendered as the illegible "Errorboom" (missing real
/// Node's own mandatory "Name: message" separator entirely). Routed
/// through `thaw_error_to_string` (`.toString()`/`String(error)`'s own
/// intrinsic) rather than `thaw_error_stack`: real Node prints a bare
/// `throw "text"`'s uncaught value completely unchanged (no "Error:"
/// prefix at all, confirmed against real Node -- it's not an `Error`),
/// and `thaw_error_to_string` already gives exactly that for an
/// untagged string, while still rendering a real tagged `Error`
/// correctly as "Name: message". `thaw_error_stack` always applies the
/// "defaults to `Error`" convention even to an untagged value (correct
/// for `.stack`, which conceptually only exists on an Error-like
/// object being coerced) -- using it here would have "fixed" the
/// tagged case while silently breaking the untagged one, caught by
/// checking a plain string throw against real Node before settling on
/// this function instead.
///
/// # Safety
/// `error` must be null or point to a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_report_uncaught(error: *const c_char) {
    if !error.is_null() {
        // thaw-std's inspector: the plain `Name: message` line, or Node's nested form when the
        // error carries own properties or a `cause`.
        let inspector = ERROR_INSPECTOR.load(std::sync::atomic::Ordering::Relaxed);
        let rendered = if inspector == 0 {
            unsafe { thaw_error_to_string(error) }
        } else {
            let inspect: unsafe extern "C" fn(*const c_char) -> *const c_char =
                unsafe { std::mem::transmute(inspector) };
            unsafe { inspect(error) }
        };
        let text = if rendered.is_null() {
            unsafe { CStr::from_ptr(error) }.to_string_lossy()
        } else {
            unsafe { CStr::from_ptr(rendered) }.to_string_lossy()
        };
        // A worker thread hands its uncaught error to the parent's `error` event instead of printing it.
        #[cfg(unix)]
        if worker_forward_uncaught(&text) {
            return;
        }
        eprint_line(&text);
    }
}

/// Reports a Promise rejection nobody handled. An Error prints like an uncaught throw; any other
/// reason also gets Node's `UnhandledPromiseRejection` description (`ERR_UNHANDLED_REJECTION`),
/// which is what Node prints for it (frames and the source excerpt are not reproducible).
///
/// # Safety
/// `error` must be null or point to a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_report_unhandled_rejection(error: *const c_char) {
    if error.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(error) }.to_string_lossy();
    if text.starts_with('\u{1}') || text == "Unhandled opaque Promise rejection" {
        unsafe { thaw_runtime_report_uncaught(error) };
        return;
    }
    // V8's no-side-effects string of the reason: objects become `#<Object>`.
    let reason = if text.starts_with('{') {
        "#<Object>".to_string()
    } else {
        text.into_owned()
    };
    eprint_line(&format!(
        "UnhandledPromiseRejection: This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason \"{reason}\". {{\n  code: 'ERR_UNHANDLED_REJECTION'\n}}"
    ));
}

type JsExceptionTextFn = extern "C" fn(u64) -> *const c_char;

thread_local! {
    /// thaw-js's renderer of a thrown value, registered with the job hooks (None without thaw-js).
    static JS_EXCEPTION_TEXT: Cell<Option<JsExceptionTextFn>> = const { Cell::new(None) };
}

/// The console rendering of a thrown thaw-js value (tag 7: the packet's i64 slot holds its handle id).
fn js_exception_report_text(handle: u64) -> Option<Vec<u8>> {
    let render = JS_EXCEPTION_TEXT.with(Cell::get)?;
    let text = render(handle);
    // SAFETY: the renderer returns a NUL-terminated string it owns until its next call, or null.
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_bytes().to_vec())
}

/// Copies a terminal exception into owned report text before a listener can
/// reenter generated code. The public Promise rejection ABI permits opaque
/// pointers, so only an exact producer-supplied native-text pointer is read.
/// Typed primitive payloads remain printable even when that text is absent.
/// The caller must destroy the returned string exactly once.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_exception_report_text(
    error: *const c_char,
    native_text: *const c_char,
    tag: u64,
    f64_value: f64,
    i64_value: i64,
    bool_value: bool,
) -> *mut c_char {
    if error.is_null() {
        return std::ptr::null_mut();
    }
    let text: Vec<u8> = if error == native_text || is_detached_report_text(error) {
        // The copy has no identity for the Error side table, so bake the props into its text.
        unsafe { CStr::from_ptr(thaw_error_with_props(error)) }
            .to_bytes()
            .to_vec()
    } else {
        match tag {
            1 => javascript_number_string(f64_value).into_bytes(),
            2 => bigint_report_text(i64_value).into_bytes(),
            3 => bool_value.to_string().into_bytes(),
            5 => b"undefined".to_vec(),
            6 => b"null".to_vec(),
            4 => b"Uncaught opaque string exception".to_vec(),
            7 => js_exception_report_text(i64_value as u64)
                .unwrap_or_else(|| b"Uncaught opaque exception".to_vec()),
            _ => b"Uncaught opaque exception".to_vec(),
        }
    };
    thaw_arena::owned_string(text)
}

struct PromiseSubscription {
    resume: PromiseResumeFn,
    frame: *mut u8,
    /// async_hooks key of the promise this reaction resolves (0 = untracked). Set by linked
    /// subscriptions only while the hook sink is on.
    hook_key: u64,
    /// `hook_key` is an await's throwaway promise: its promiseResolve fires when `resume` returns.
    hook_settles: bool,
    // Rust subscriber and ready queues are invisible to the arena scanner.
    // Pin a suspended arena frame and callback payloads until resume returns.
    _frame_root: thaw_arena::ArenaRoot,
    _payload_roots: Vec<thaw_arena::ArenaRoot>,
}

struct ReadyContinuation {
    subscription: PromiseSubscription,
    result: *const u8,
    _result_root: thaw_arena::ArenaRoot,
}

/// One entry of the thread's microtask queue, which compiled code and thaw-js share so their jobs run in
/// enqueue order.
enum Ready {
    Native(ReadyContinuation),
    /// Run the head job of the thaw-js job queue with this id (the job itself stays in thaw-js).
    Js(u64),
}

/// Live promises in creation order with O(log n) insert/remove (destroy used to be a
/// linear `retain`, making await loops quadratic).
#[derive(Default)]
struct ActivePromises {
    seq: u64,
    by_ptr: std::collections::HashMap<usize, u64>,
    ordered: std::collections::BTreeMap<u64, *mut ThawPromise>,
}

impl ActivePromises {
    fn push(&mut self, promise: *mut ThawPromise) {
        self.seq += 1;
        if let Some(old) = self.by_ptr.insert(promise as usize, self.seq) {
            self.ordered.remove(&old);
        }
        self.ordered.insert(self.seq, promise);
    }

    fn remove(&mut self, promise: *mut ThawPromise) {
        if let Some(seq) = self.by_ptr.remove(&(promise as usize)) {
            self.ordered.remove(&seq);
        }
    }

    #[cfg(test)]
    fn contains(&self, promise: &*mut ThawPromise) -> bool {
        self.by_ptr.contains_key(&(*promise as usize))
    }

    fn iter(&self) -> impl Iterator<Item = &*mut ThawPromise> {
        self.ordered.values()
    }
}

thread_local! {
    /// Set by the generated entry point once only its own frame is left on the stack: the loop
    /// drivers may then reclaim arena memory between turns (see `native_turn_reset`).
    static TURN_RESET: Cell<bool> = const { Cell::new(false) };
    /// Nesting of `thaw_runtime_poll_one`: callbacks run inside it, so a loop they start is never
    /// at a quiescent point.
    static POLL_DEPTH: Cell<u32> = const { Cell::new(0) };
    static READY_CONTINUATIONS: RefCell<VecDeque<Ready>> =
        const { RefCell::new(VecDeque::new()) };
    /// Per thaw-js queue id, the entries to skip: thaw-js ran those jobs itself (a drain inside a call).
    static JS_JOB_SKIPS: RefCell<std::collections::HashMap<u64, usize>> =
        RefCell::new(std::collections::HashMap::new());
    static JS_JOB_SKIP_COUNT: Cell<usize> = const { Cell::new(0) };
    static TIMERS: RefCell<Vec<PromiseTimer>> = const { RefCell::new(Vec::new()) };
    static FD_WAITS: RefCell<Vec<PromiseFdWait>> = const { RefCell::new(Vec::new()) };
    static FD_WATCHERS: RefCell<Vec<FdWatcher>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_PROMISE_JOINS: Cell<usize> = const { Cell::new(0) };
    static ACTIVE_PROMISES: RefCell<ActivePromises> = RefCell::new(ActivePromises::default());
    /// Set when a promise rejects; cleared once a scan has reported every unhandled rejection, so idle polls skip the
    /// O(live promises) scans while nothing has rejected.
    static REJECTION_SCAN_DUE: Cell<bool> = const { Cell::new(false) };
    static UNHANDLED_REPORTER: Cell<Option<PromiseUnhandledFn>> = const { Cell::new(None) };
    static UNHANDLED_REPORTER_RESULT: Cell<Option<PromiseUnhandledResultFn>> = const { Cell::new(None) };
    static UNHANDLED_REPORTER_TEXT_RESULT: Cell<Option<PromiseUnhandledResultFn>> = const { Cell::new(None) };
    static REJECTION_HANDLED_REPORTER: Cell<Option<PromiseRejectionHandledFn>> = const { Cell::new(None) };
    static REJECTION_HANDLED_REPORTER_RESULT: Cell<Option<PromiseRejectionHandledResultFn>> = const { Cell::new(None) };
    static PENDING_REJECTION_HANDLED: Cell<usize> = const { Cell::new(0) };
    static UNHANDLED_FAILURE: Cell<bool> = const { Cell::new(false) };
    static PROMISE_REPORT_ACTIVITY: Cell<usize> = const { Cell::new(0) };
    // The current Lambda invocation's wall-clock deadline, derived from the
    // Runtime API's `Lambda-Runtime-Deadline-Ms` header, paired with the
    // countdown it started from (kept only to phrase the timeout message).
    // `None` outside a Lambda invocation, or when the header was missing.
    static INVOCATION_DEADLINE: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
}

static INVOCATION_TIMEOUT_ERROR: &[u8] = b"Task timed out\0";

/// Sets (or clears, when `None`) the current Lambda invocation's timeout
/// countdown. `handle_one_invocation` calls this once per invocation with the
/// remaining milliseconds derived from the Runtime API's deadline header.
fn set_invocation_deadline(remaining_ms: Option<u64>) {
    INVOCATION_DEADLINE.with(|cell| {
        cell.set(remaining_ms.map(|ms| {
            let budget = Duration::from_millis(ms);
            (Instant::now() + budget, budget)
        }))
    });
}

/// `None` when no invocation deadline is active. `Some(Duration::ZERO)` once
/// it has passed, so callers can tell "expired" apart from "no deadline" and
/// still use the value to cap how long they block waiting for other events.
fn invocation_deadline_remaining() -> Option<Duration> {
    INVOCATION_DEADLINE
        .with(Cell::get)
        .map(|(deadline, _)| deadline.saturating_duration_since(Instant::now()))
}

/// Force-settles `promise` with a timeout error once its invocation's
/// deadline has passed, mirroring the real Runtime API's own behavior for a
/// handler that runs past its configured timeout. Safe to call on an
/// already-settled promise -- the Promise ABI accepts only the first settle.
fn reject_for_invocation_deadline(promise: *mut ThawPromise) {
    let seconds = INVOCATION_DEADLINE
        .with(Cell::get)
        .map_or(0.0, |(_, budget)| budget.as_secs_f64());
    let message = format!("Task timed out after {seconds:.2} seconds");
    let error = arena_c_string(&message).unwrap_or(INVOCATION_TIMEOUT_ERROR.as_ptr());
    reject_native_text(promise, error);
}

/// Clears every thread-local queue that could still hold a pointer into the
/// request arena `InvocationArenaReset` is about to reset: an abandoned
/// coroutine (deadline timeout, or genuine deadlock with no possible
/// progress) can leave its own pending timers/fd-waits registered, and a
/// later invocation's event loop must never resume them into reused memory.
/// `FD_WATCHERS` is deliberately untouched -- those back long-lived
/// subscriptions (such as N-API filesystem watchers) that outlive one
/// invocation by design.
fn purge_pending_async_state() {
    // Abandoned aggregate callback Boxes may outlive cleared queues. Release
    // their temporary pins and make any later callback ignore arena payloads.
    cancel_pending_aggregate_states();
    uncount_pending_promise_all_states_for_invocation();
    // thaw-js's jobs live outside the arena and stay queued in their realm, so their entries stay too
    READY_CONTINUATIONS.with(|queue| queue.borrow_mut().retain(|r| matches!(r, Ready::Js(_))));
    TIMERS.with(|timers| timers.borrow_mut().clear());
    NATIVE_TIMERS.with(|timers| timers.borrow_mut().clear());
    FD_WAITS.with(|waits| waits.borrow_mut().clear());
    clear_orphaned_rejections();
    ACTIVE_PROMISE_JOINS.with(|count| count.set(0));
    PROMISE_REPORT_ACTIVITY.with(|activity| activity.set(0));
    set_invocation_deadline(None);
}

struct PromiseTimer {
    deadline: Instant,
    promise: *mut ThawPromise,
}

struct PromiseFdWait {
    fd: libc::c_int,
    interests: u8,
    promise: *mut ThawPromise,
    deadline: Option<Instant>,
}

#[derive(Clone)]
struct FdWatcher {
    id: u64,
    /// An unref'd watcher is still polled but does not keep the loop alive (`server.unref()`).
    unref: bool,
    fd: libc::c_int,
    interests: u8,
    callback: FdWatcherFn,
    context: *mut u8,
    _root: thaw_arena::ArenaRoot,
}

static NEXT_FD_WATCHER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

static INVALID_FD_ERROR: &[u8] = b"invalid file descriptor\0";
static FD_TIMEOUT_ERROR: &[u8] = b"file descriptor wait timed out\0";
static PROMISE_ALL_INVALID_ERROR: &[u8] = b"Promise.all received an invalid promise\0";
static PROMISE_RACE_INVALID_ERROR: &[u8] = b"Promise.race received an invalid promise\0";
static PROMISE_CYCLE_ERROR: &[u8] = b"Chaining cycle detected for promise\0";
static PROMISE_ANY_REJECTED_ERROR: &[u8] = b"\x01AggregateError\x01All promises were rejected\0";
static PROMISE_SETTLED_FULFILLED: &[u8] = b"fulfilled\0";
static PROMISE_SETTLED_REJECTED: &[u8] = b"rejected\0";
static PROMISE_SETTLED_EMPTY_REASON: &[u8] = b"\0";

fn fd_poll_timeout_ms(timeout: Option<Duration>) -> i32 {
    match timeout {
        Some(duration) => duration
            .as_nanos()
            .div_ceil(1_000_000)
            .min(i32::MAX as u128) as i32,
        None => -1,
    }
}

fn poll_fd_waits(timeout: Option<Duration>) -> usize {
    let wait_count = FD_WAITS.with(|waits| waits.borrow().len());
    let mut pollfds = FD_WAITS.with(|waits| {
        waits
            .borrow()
            .iter()
            .map(|wait| pollfd {
                fd: wait.fd,
                events: (if wait.interests & THAW_FD_READABLE != 0 {
                    POLLIN
                } else {
                    0
                }) | (if wait.interests & THAW_FD_WRITABLE != 0 {
                    POLLOUT
                } else {
                    0
                }),
                revents: 0,
            })
            .collect::<Vec<_>>()
    });
    FD_WATCHERS.with(|watchers| {
        pollfds.extend(watchers.borrow().iter().map(|watcher| pollfd {
            fd: watcher.fd,
            events: poll_events(watcher.interests),
            revents: 0,
        }));
    });
    if pollfds.is_empty() {
        return 0;
    }
    let fd_delay = FD_WAITS.with(|waits| {
        let now = Instant::now();
        waits
            .borrow()
            .iter()
            .filter_map(|wait| wait.deadline)
            .map(|deadline| deadline.saturating_duration_since(now))
            .min()
    });
    let timeout = match (timeout, fd_delay) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(delay), None) | (None, Some(delay)) => Some(delay),
        (None, None) => None,
    };
    let timeout_ms = fd_poll_timeout_ms(timeout);
    let ready = unsafe { poll(pollfds.as_mut_ptr(), pollfds.len(), timeout_ms) };
    if ready < 0 {
        return 0;
    }

    let completed = FD_WAITS.with(|waits| {
        let mut waits = waits.borrow_mut();
        let mut completed = Vec::new();
        let now = Instant::now();
        for index in (0..wait_count).rev() {
            let timed_out = waits[index]
                .deadline
                .is_some_and(|deadline| deadline <= now);
            if pollfds[index].revents != 0 || timed_out {
                completed.push((
                    waits.swap_remove(index).promise,
                    pollfds[index].revents,
                    timed_out,
                ));
            }
        }
        completed
    });
    let count = completed.len();
    for (promise, events, timed_out) in completed {
        if timed_out && events == 0 {
            reject_native_text(promise, FD_TIMEOUT_ERROR.as_ptr());
        } else if events & POLLNVAL != 0 {
            reject_native_text(promise, INVALID_FD_ERROR.as_ptr());
        } else {
            thaw_promise_resolve(promise, std::ptr::dangling::<u8>());
        }
    }
    let ready_watchers = FD_WATCHERS.with(|watchers| {
        watchers
            .borrow()
            .iter()
            .zip(&pollfds[wait_count..])
            .filter(|(_, pollfd)| pollfd.revents != 0)
            .map(|(watcher, pollfd)| (watcher.clone(), pollfd.revents))
            .collect::<Vec<_>>()
    });
    let mut watcher_count = 0;
    for (watcher, events) in ready_watchers {
        // A callback that threw is reported by the terminal checkpoint first; nothing may run before that.
        if CALLBACK_FAILED.with(Cell::get) {
            break;
        }
        let registered = FD_WATCHERS.with(|watchers| {
            watchers
                .borrow()
                .iter()
                .any(|current| current.id == watcher.id)
        });
        if registered {
            (watcher.callback)(watcher.context, events);
            watcher_count += 1;
        }
    }
    count + watcher_count
}

/// Whether an fd wait or a ref'd watcher exists: an unref'd watcher alone does not keep the loop running.
fn fd_waits_keep_alive() -> bool {
    FD_WAITS.with(|waits| !waits.borrow().is_empty())
        || FD_WATCHERS.with(|watchers| watchers.borrow().iter().any(|watcher| !watcher.unref))
}

/// `server.ref()` / `server.unref()` for a watcher registered with `thaw_runtime_watch_fd`.
#[no_mangle]
pub extern "C" fn thaw_runtime_fd_watcher_set_ref(id: u64, referenced: bool) -> bool {
    FD_WATCHERS.with(|watchers| {
        match watchers
            .borrow_mut()
            .iter_mut()
            .find(|watcher| watcher.id == id)
        {
            Some(watcher) => {
                watcher.unref = !referenced;
                true
            }
            None => false,
        }
    })
}

fn has_fd_waits() -> bool {
    FD_WAITS.with(|waits| !waits.borrow().is_empty())
        || FD_WATCHERS.with(|watchers| watchers.borrow().iter().any(|watcher| !watcher.unref))
}

fn poll_events(interests: u8) -> i16 {
    (if interests & THAW_FD_READABLE != 0 {
        POLLIN
    } else {
        0
    }) | (if interests & THAW_FD_WRITABLE != 0 {
        POLLOUT
    } else {
        0
    })
}

#[no_mangle]
pub extern "C" fn thaw_runtime_watch_fd(
    fd: libc::c_int,
    interests: u8,
    callback: FdWatcherFn,
    context: *mut u8,
) -> u64 {
    watch_fd(fd, interests, callback, context, false)
}

/// Like `thaw_runtime_watch_fd`, but the watcher does not keep the event loop alive (Node's `unref`).
#[no_mangle]
pub extern "C" fn thaw_runtime_watch_fd_unref(
    fd: libc::c_int,
    interests: u8,
    callback: FdWatcherFn,
    context: *mut u8,
) -> u64 {
    watch_fd(fd, interests, callback, context, true)
}

fn watch_fd(
    fd: libc::c_int,
    interests: u8,
    callback: FdWatcherFn,
    context: *mut u8,
    unref: bool,
) -> u64 {
    if fd < 0 || interests == 0 || interests & !(THAW_FD_READABLE | THAW_FD_WRITABLE) != 0 {
        return 0;
    }
    // ponytail: no fd readiness on Windows until a pseudo-fd table exists; registration fails instead of never firing.
    if cfg!(windows) {
        return 0;
    }
    let id = NEXT_FD_WATCHER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    FD_WATCHERS.with(|watchers| {
        watchers.borrow_mut().push(FdWatcher {
            id,
            fd,
            interests,
            callback,
            context,
            unref,
            _root: thaw_arena::ArenaRoot::new(context as usize),
        });
    });
    id
}

#[no_mangle]
pub extern "C" fn thaw_runtime_unwatch_fd(id: u64) -> bool {
    FD_WATCHERS.with(|watchers| {
        let mut watchers = watchers.borrow_mut();
        let Some(index) = watchers.iter().position(|watcher| watcher.id == id) else {
            return false;
        };
        watchers.swap_remove(index);
        true
    })
}

/// Blocks until the next timer or fd event, dispatches it, and drains one
/// queued continuation. Returns false when no event source remains.
#[no_mangle]
pub extern "C" fn thaw_runtime_run_one_event() -> bool {
    promote_due_timers();
    let progressed = thaw_runtime_poll_one() != 0;
    // A reported unhandled rejection is fatal (Node exits 1): stop driving the loop so a
    // live server cannot keep it blocked in `poll` forever.
    if UNHANDLED_FAILURE.with(Cell::get) {
        return false;
    }
    if progressed {
        return true;
    }
    let delay = next_timer_delay();
    if has_fd_waits() && (fd_waits_keep_alive() || delay.is_some()) {
        poll_fd_waits(delay);
        let _ = thaw_runtime_poll_one();
        true
    } else if let Some(delay) = delay {
        if !delay.is_zero() {
            thread::sleep(delay);
        }
        promote_due_timers();
        let _ = thaw_runtime_poll_one();
        true
    } else {
        false
    }
}

/// Sink for native async_hooks events, registered by thaw-js: 0 init, 1 before, 2 after, 3 promiseResolve,
/// 4 reaction context (a reaction was subscribed under `key`; sent only while `ASYNC_FRAMES_ON`).
pub type AsyncHookSinkFn = extern "C" fn(kind: u8, key: u64, parent: u64);

static ASYNC_HOOK_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ASYNC_HOOK_SINK: Mutex<Option<AsyncHookSinkFn>> = Mutex::new(None);
static ASYNC_HOOK_KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Set by `thaw_runtime_async_frames_set`: reactions also report kind 4 (see `subscribe_with_roots`).
pub(crate) static ASYNC_FRAMES_ON: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

thread_local! {
    /// Set while the sink runs: events and keys raised by the hook callback itself are dropped.
    static ASYNC_HOOK_EMITTING: Cell<bool> = const { Cell::new(false) };
}

/// Registers (`on` != 0 with a sink) or clears the process-wide native async_hooks sink. While it is
/// unregistered, native promises get no key and emit nothing. Only thaw-js's createHook calls this.
#[no_mangle]
pub extern "C" fn thaw_runtime_async_hooks_set(on: u8, sink: Option<AsyncHookSinkFn>) {
    let sink = if on != 0 { sink } else { None };
    *ASYNC_HOOK_SINK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = sink;
    ASYNC_HOOK_ON.store(sink.is_some(), std::sync::atomic::Ordering::Relaxed);
}

/// Turns on the reaction-context event (kind 4) for the sink: thaw-js sets it once an AsyncLocalStorage exists,
/// so programs that never create one emit no extra events. Sticky for the process.
#[no_mangle]
pub extern "C" fn thaw_runtime_async_frames_set(on: u8) {
    ASYNC_FRAMES_ON.store(on != 0, std::sync::atomic::Ordering::Relaxed);
}

/// A fresh async_hooks key for a promise being created, or 0 while the sink is off or a hook runs.
fn async_hook_new_key() -> u64 {
    if !ASYNC_HOOK_ON.load(std::sync::atomic::Ordering::Relaxed)
        || ASYNC_HOOK_EMITTING.with(Cell::get)
    {
        return 0;
    }
    ASYNC_HOOK_KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// The throwaway promise of an `await` on a promise with key `parent`: an id-only resource (no
/// `ThawPromise`), 0 while the sink is off.
fn async_hook_throwaway(parent: u64) -> u64 {
    let key = async_hook_new_key();
    async_hook_emit(0, key, parent);
    key
}

/// Emits one native async_hooks event to the registered sink. Key 0 (untracked) and events raised
/// while a hook callback runs are dropped.
fn async_hook_emit(kind: u8, key: u64, parent: u64) {
    if key == 0
        || !ASYNC_HOOK_ON.load(std::sync::atomic::Ordering::Relaxed)
        || ASYNC_HOOK_EMITTING.with(Cell::get)
    {
        return;
    }
    let sink = *ASYNC_HOOK_SINK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let Some(sink) = sink else { return };
    ASYNC_HOOK_EMITTING.with(|emitting| emitting.set(true));
    sink(kind, key, parent);
    ASYNC_HOOK_EMITTING.with(|emitting| emitting.set(false));
}

thread_local! {
    /// The async function whose plain `await <literal>` operand is being evaluated (see `thaw_promise_await_outer`).
    static AWAIT_OUTER: Cell<u64> = const { Cell::new(0) };
}

/// Compiled code calls this before the value wrapper of a plain `await <literal>` is created, with
/// `promise` the async function's own completion promise: V8 triggers that wrapper from it, and the
/// next untriggered promise created on this thread takes it. Only emitted in modules that import
/// `async_hooks`.
///
/// # Safety
///
/// `promise` is null or a live promise handle.
#[no_mangle]
pub unsafe extern "C" fn thaw_promise_await_outer(promise: *const ThawPromise) {
    let key = unsafe { promise.as_ref() }.map_or(0, |promise| promise.hook_key);
    AWAIT_OUTER.with(|outer| outer.set(key));
}

fn enqueue_continuation(subscription: PromiseSubscription, result: *const u8) {
    READY_CONTINUATIONS.with(|ready| {
        ready
            .borrow_mut()
            .push_back(Ready::Native(ReadyContinuation {
                subscription,
                result,
                _result_root: thaw_arena::ArenaRoot::new(result as usize),
            }));
    });
}

/// thaw-js queued a job on its queue `queue`: it runs when this entry is reached.
#[no_mangle]
pub extern "C" fn thaw_runtime_queue_js_job(queue: u64) {
    READY_CONTINUATIONS.with(|ready| ready.borrow_mut().push_back(Ready::Js(queue)));
}

/// thaw-js ran the head job of `queue` itself: the oldest entry for it is void.
#[no_mangle]
pub extern "C" fn thaw_runtime_cancel_js_job(queue: u64) {
    JS_JOB_SKIPS.with(|skips| *skips.borrow_mut().entry(queue).or_insert(0) += 1);
    JS_JOB_SKIP_COUNT.with(|count| count.set(count.get() + 1));
}

/// Drops void thaw-js entries from the front of the queue, so an empty-queue test sees only real work.
fn drop_cancelled_js_jobs() {
    while JS_JOB_SKIP_COUNT.with(Cell::get) != 0 {
        let void = READY_CONTINUATIONS.with(|ready| {
            let mut ready = ready.borrow_mut();
            let Some(&Ready::Js(queue)) = ready.front() else {
                return false;
            };
            JS_JOB_SKIPS.with(|skips| {
                let mut skips = skips.borrow_mut();
                let Some(skip) = skips.get_mut(&queue) else {
                    return false;
                };
                *skip -= 1;
                if *skip == 0 {
                    skips.remove(&queue);
                }
                ready.pop_front();
                true
            })
        });
        if !void {
            break;
        }
        JS_JOB_SKIP_COUNT.with(|count| count.set(count.get() - 1));
    }
}

fn ready_is_empty() -> bool {
    drop_cancelled_js_jobs();
    READY_CONTINUATIONS.with(|ready| ready.borrow().is_empty())
}

/// A ready continuation moved off a coroutine thread by `thaw_runtime_park_ready`. Arena pins are
/// per-thread, so the roots are released on park and retaken by `thaw_runtime_adopt_ready`.
struct ParkedContinuation {
    resume: PromiseResumeFn,
    frame: *mut u8,
    payload_roots: Vec<usize>,
    result: *const u8,
    hook_key: u64,
    hook_settles: bool,
}

enum Parked {
    Native(ParkedContinuation),
    Js(u64),
}

// SAFETY: the pointers are opaque. Hand-offs are strict: the parking thread is blocked until the
// host adopts the entry, so only one thread touches a parked continuation at a time.
unsafe impl Send for ParkedContinuation {}

/// Continuations parked by coroutine threads for their host (process-wide, see `thaw_runtime_park_ready`).
static PARKED_CONTINUATIONS: Mutex<VecDeque<Parked>> = Mutex::new(VecDeque::new());

/// Moves this thread's ready continuations into the process-wide parked queue. thaw-js calls it
/// just before a coroutine hands control back to its host, which calls `thaw_runtime_adopt_ready`.
/// Continuations settled on a coroutine thread would otherwise sit in that thread's queue, which
/// the host's `thaw_runtime_poll_one` never reads.
#[no_mangle]
pub extern "C" fn thaw_runtime_park_ready() {
    // void entries go away with their skip counts before the queue leaves this thread
    let mut ready = VecDeque::new();
    while !ready_is_empty() {
        ready.extend(READY_CONTINUATIONS.with(|queue| queue.borrow_mut().pop_front()));
    }
    if ready.is_empty() {
        return;
    }
    let mut parked = PARKED_CONTINUATIONS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    for entry in ready {
        let continuation = match entry {
            Ready::Js(queue) => {
                parked.push_back(Parked::Js(queue));
                continue;
            }
            Ready::Native(continuation) => continuation,
        };
        let ReadyContinuation {
            subscription,
            result,
            _result_root: result_root,
        } = continuation;
        let PromiseSubscription {
            resume,
            frame,
            hook_key,
            hook_settles,
            _frame_root: frame_root,
            _payload_roots: payload_roots,
        } = subscription;
        parked.push_back(Parked::Native(ParkedContinuation {
            resume,
            frame,
            payload_roots: payload_roots
                .iter()
                .map(thaw_arena::ArenaRoot::pointer)
                .collect(),
            result,
            hook_key,
            hook_settles,
        }));
        drop((frame_root, result_root, payload_roots));
    }
}

/// Moves the parked continuations into this thread's ready queue, re-rooting them here. No-op
/// when nothing is parked.
#[no_mangle]
pub extern "C" fn thaw_runtime_adopt_ready() {
    let mut parked = PARKED_CONTINUATIONS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if parked.is_empty() {
        return;
    }
    READY_CONTINUATIONS.with(|queue| {
        let mut queue = queue.borrow_mut();
        for entry in parked.drain(..) {
            let continuation = match entry {
                Parked::Js(id) => {
                    queue.push_back(Ready::Js(id));
                    continue;
                }
                Parked::Native(continuation) => continuation,
            };
            queue.push_back(Ready::Native(ReadyContinuation {
                subscription: PromiseSubscription {
                    resume: continuation.resume,
                    frame: continuation.frame,
                    hook_key: continuation.hook_key,
                    hook_settles: continuation.hook_settles,
                    _frame_root: thaw_arena::ArenaRoot::new(continuation.frame as usize),
                    _payload_roots: continuation
                        .payload_roots
                        .into_iter()
                        .map(thaw_arena::ArenaRoot::new)
                        .collect(),
                },
                result: continuation.result,
                _result_root: thaw_arena::ArenaRoot::new(continuation.result as usize),
            }));
        }
    });
}

thread_local! {
    /// thaw-js's job hooks for this thread (see `thaw_runtime_set_js_job_hooks`): run the head job of a
    /// queue, and run the `nextTick` callbacks once the microtask queue is empty.
    static JS_JOB_HOOKS: Cell<Option<(extern "C" fn(u64), extern "C" fn() -> u8)>> =
        const { Cell::new(None) };
}

/// Registers thaw-js's job hooks for this thread: `run` runs the head job of the queue a
/// `thaw_runtime_queue_js_job` entry named; `ticks` is called when the queue is empty and answers non-zero
/// if it ran or queued anything.
/// # Safety
/// `hooks` must be null or point to writable `RuntimeHooks` storage.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_set_js_job_hooks(
    run: extern "C" fn(u64),
    ticks: extern "C" fn() -> u8,
    hooks: *mut RuntimeHooks,
    exception_text: JsExceptionTextFn,
) {
    JS_JOB_HOOKS.with(|slot| slot.set(Some((run, ticks))));
    JS_EXCEPTION_TEXT.with(|slot| slot.set(Some(exception_text)));
    if !hooks.is_null() {
        // SAFETY: the engine passes a pointer to its own slot, valid for this call.
        unsafe {
            *hooks = RuntimeHooks {
                server_poll: Some(poll_registered_servers),
                unhandled_failure: Some(peek_unhandled_failure),
            };
        }
    }
}

thread_local! {
    /// thaw-js's turn hook (`thaw_runtime_set_js_turn_hook`): one non-blocking turn of its realms.
    static JS_TURN_HOOK: Cell<Option<extern "C" fn() -> u8>> = const { Cell::new(None) };
}

/// Registers thaw-js's turn hook: a non-blocking pass over its realms (timers, sockets, watched promises) that
/// answers non-zero while any of them still has work. A native wait (`thaw_runtime_run_until_resolved`) calls it,
/// so a frame suspended on a thaw-js Promise does not sleep through that realm's work.
#[no_mangle]
pub extern "C" fn thaw_runtime_set_js_turn_hook(turn: extern "C" fn() -> u8) {
    JS_TURN_HOOK.with(|slot| slot.set(Some(turn)));
}

/// Runtime callbacks the JS engine can call (same layout as the engine's `RuntimeHooks`).
#[repr(C)]
pub struct RuntimeHooks {
    server_poll: Option<extern "C" fn() -> u8>,
    unhandled_failure: Option<extern "C" fn() -> u8>,
}

extern "C" fn peek_unhandled_failure() -> u8 {
    u8::from(UNHANDLED_FAILURE.with(Cell::get))
}

thread_local! {
    /// Native `http.Server` poll registered by thaw-std (bit 0 live, bit 1 callback ran).
    static SERVER_POLL_HOOK: Cell<Option<extern "C" fn() -> u8>> = const { Cell::new(None) };
}

#[no_mangle]
pub extern "C" fn thaw_runtime_set_server_poll_hook(hook: extern "C" fn() -> u8) {
    SERVER_POLL_HOOK.with(|slot| slot.set(Some(hook)));
}

extern "C" fn poll_registered_servers() -> u8 {
    SERVER_POLL_HOOK.with(Cell::get).map_or(0, |hook| hook())
}

/// Runs thaw-js's `nextTick` callbacks (the microtask queue is empty); whether any work appeared.
fn run_js_ticks() -> bool {
    JS_JOB_HOOKS
        .with(Cell::get)
        .is_some_and(|(_, ticks)| ticks() != 0)
}

fn promote_due_timers() {
    let now = Instant::now();
    let due = TIMERS.with(|timers| {
        let mut timers = timers.borrow_mut();
        let mut due = Vec::new();
        let mut i = 0;
        while i < timers.len() {
            if timers[i].deadline <= now {
                due.push(timers.swap_remove(i).promise);
            } else {
                i += 1;
            }
        }
        due
    });
    for promise in due {
        // A timer has no payload; a non-null sentinel distinguishes a
        // resolved timer from an invalid/no-progress result at the ABI edge.
        let result = std::ptr::dangling::<u8>();
        thaw_promise_resolve(promise, result);
    }
}

fn next_timer_delay() -> Option<Duration> {
    let now = Instant::now();
    let promise_timer = TIMERS.with(|timers| {
        timers
            .borrow()
            .iter()
            .map(|timer| timer.deadline.saturating_duration_since(now))
            .min()
    });
    match (promise_timer, next_native_timer_delay()) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Called by the generated entry point after the user's `main` returned, when no generated frame
/// other than the entry point's remains. Arms arena reclamation between native loop turns.
/// `THAW_ARENA_NATIVE_RESET=0` keeps it off.
#[no_mangle]
pub extern "C" fn thaw_runtime_enable_turn_reset() {
    let off = std::env::var("THAW_ARENA_NATIVE_RESET").is_ok_and(|v| v == "0");
    TURN_RESET.with(|flag| flag.set(!off));
    if !off {
        thaw_arena::arm_reclaim();
    }
}

/// Reclaims arena memory at the outermost loop turn: only the entry point's driver loops reach
/// here with no poll (and so no callback) on the stack. Roots are the registered globals plus
/// every `ArenaRoot` held by continuations, timers and promises; `thaw_arena_reset_if_grown`
/// still waits for its allocation threshold (or `THAW_ARENA_STRESS`).
fn native_turn_reset() {
    if TURN_RESET.with(Cell::get) && POLL_DEPTH.with(Cell::get) == 0 {
        thaw_arena::thaw_arena_reset_if_grown();
    }
}

struct PollDepth;

impl PollDepth {
    fn enter() -> Self {
        POLL_DEPTH.with(|d| d.set(d.get() + 1));
        PollDepth
    }
}

impl Drop for PollDepth {
    fn drop(&mut self) {
        POLL_DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Runs one ready continuation or dispatches ready I/O and returns 1. Returns
/// 0 when neither source is ready. I/O and retired-engine integrations can alternate
/// their own polling with this function without a multi-threaded executor.
#[no_mangle]
pub extern "C" fn thaw_runtime_poll_one() -> u8 {
    let _depth = PollDepth::enter();
    count_poll(false);
    // Node emits `rejectionHandled` after the microtask queue drains, so the late
    // handler's own continuation runs first.
    if ready_is_empty() {
        report_pending_rejection_handled();
    }
    promote_due_timers();
    let io_events = poll_fd_waits(Some(Duration::ZERO));
    drop_cancelled_js_jobs();
    let next = READY_CONTINUATIONS.with(|ready| ready.borrow_mut().pop_front());
    let Some(next) = next else {
        // ticks run before unhandled rejections are reported, as in Node
        if run_js_ticks() {
            return 1;
        }
        report_registered_unhandled_rejections();
        // A rejection listener can enqueue a continuation or another rejection.
        // Recheck after dispatch so an idle drain does not stop before that work.
        let reporting_work = PENDING_REJECTION_HANDLED.with(|pending| pending.get() != 0)
            || (REJECTION_SCAN_DUE.with(Cell::get)
                && ACTIVE_PROMISES.with(|active| {
                    active.borrow().iter().any(|promise| {
                        let promise = unsafe { &**promise };
                        promise.rejected && !promise.handled && !promise.reported_unhandled
                    })
                }));
        // Ready continuations and rejection reports come first: promise jobs drain between timers.
        if io_events == 0
            && !reporting_work
            && !UNHANDLED_FAILURE.with(Cell::get)
            && run_one_native_timer()
        {
            return 1;
        }
        return u8::from(io_events != 0 || !ready_is_empty() || reporting_work);
    };
    let continuation = match next {
        Ready::Js(queue) => {
            if let Some((run, _)) = JS_JOB_HOOKS.with(Cell::get) {
                count_poll(true);
                run(queue);
            }
            return 1;
        }
        Ready::Native(continuation) => continuation,
    };
    let hook_key = continuation.subscription.hook_key;
    let settles = continuation.subscription.hook_settles;
    async_hook_emit(1, hook_key, 0);
    count_poll(true);
    let resuming = RESUMING.with(|slot| {
        slot.replace((
            continuation.subscription.resume as usize,
            continuation.subscription.frame as usize,
        ))
    });
    (continuation.subscription.resume)(continuation.subscription.frame, continuation.result);
    RESUMING.with(|slot| slot.set(resuming));
    if settles {
        async_hook_emit(3, hook_key, 0);
    }
    async_hook_emit(2, hook_key, 0);
    drop(continuation);
    1
}

/// Returns a Promise which settles when `fd` becomes readable or writable.
/// `interests` is a bitmask of `THAW_FD_READABLE`/`THAW_FD_WRITABLE`.
/// The caller retains ownership of the descriptor and must keep it open until
/// settlement or Promise destruction.
#[no_mangle]
pub extern "C" fn thaw_runtime_wait_fd(fd: libc::c_int, interests: u8) -> *mut ThawPromise {
    thaw_runtime_wait_fd_until(fd, interests, None)
}

/// Like `thaw_runtime_wait_fd`, but rejects if readiness is not observed
/// within `milliseconds`.
#[no_mangle]
pub extern "C" fn thaw_runtime_wait_fd_timeout(
    fd: libc::c_int,
    interests: u8,
    milliseconds: u64,
) -> *mut ThawPromise {
    thaw_runtime_wait_fd_until(
        fd,
        interests,
        Some(Instant::now() + Duration::from_millis(milliseconds)),
    )
}

fn thaw_runtime_wait_fd_until(
    fd: libc::c_int,
    interests: u8,
    deadline: Option<Instant>,
) -> *mut ThawPromise {
    let promise = thaw_promise_new();
    if fd < 0 || interests == 0 || interests & !(THAW_FD_READABLE | THAW_FD_WRITABLE) != 0 {
        reject_native_text(promise, INVALID_FD_ERROR.as_ptr());
        return promise;
    }
    if cfg!(windows) {
        let _ = deadline;
        reject_native_text(promise, sys::UNSUPPORTED_FD.as_ptr());
        return promise;
    }
    FD_WAITS.with(|waits| {
        waits.borrow_mut().push(PromiseFdWait {
            fd,
            interests,
            promise,
            deadline,
        });
    });
    promise
}

include!("runtime/http.rs");
include!("runtime/timers.rs");
#[cfg(unix)]
include!("runtime/workers.rs");

/// Worker threads are unix-only for now (their mailboxes are fd-based). Elsewhere no thread is ever asked to stop, and
/// the shared-store wait table (which delivers `Atomics.waitAsync` results through a mailbox) gets inert stand-ins.
#[cfg(not(unix))]
fn thread_stop_requested() -> bool {
    false
}

#[cfg(not(unix))]
#[allow(dead_code)]
enum WorkerEvent {
    Message(String),
}

#[cfg(not(unix))]
struct Mailbox;

#[cfg(not(unix))]
impl Mailbox {
    fn push(&self, _event: WorkerEvent) {}
}
include!("runtime/shared_store.rs");

/// Drains all continuations which are ready now and returns how many ran.
/// Callbacks may enqueue more work; that work is included in the same drain.
#[no_mangle]
pub extern "C" fn thaw_runtime_run_until_idle() -> usize {
    let mut count = 0;
    loop {
        // A native-called callback threw: nothing may run until the terminal checkpoint reports it (or hands it to
        // an `uncaughtException` listener), including on a later call that starts with the failure still pending.
        if CALLBACK_FAILED.with(Cell::get) {
            break;
        }
        native_turn_reset();
        if thaw_runtime_poll_one() == 0 {
            break;
        }
        count += 1;
    }
    count
}

/// A microtask checkpoint for thaw-js between its timer callbacks: runs the queued promise jobs, then reports a
/// late-handled rejection (as `thaw_runtime_poll_one` does once the queue is empty), without starting any timer.
#[no_mangle]
pub extern "C" fn thaw_runtime_microtask_checkpoint() {
    loop {
        if CALLBACK_FAILED.with(Cell::get) {
            return;
        }
        if ready_is_empty() {
            report_pending_rejection_handled();
            if ready_is_empty() {
                if run_js_ticks() {
                    continue;
                }
                return;
            }
        }
        thaw_runtime_poll_one();
    }
}

/// Timers and fd waits can become ready after an idle drain returns zero.
#[no_mangle]
pub extern "C" fn thaw_runtime_async_work_pending() -> u8 {
    u8::from(
        !ready_is_empty()
            || TIMERS.with(|timers| !timers.borrow().is_empty())
            || native_timers_keep_alive()
            || fd_waits_keep_alive(),
    )
}

/// An unhandled fatal error ends the process at once, as in Node: pending timers,
/// continuations and fd waits must never fire after it.
#[no_mangle]
pub extern "C" fn thaw_runtime_abort_pending_work() {
    purge_pending_async_state();
    // A fatal exit also ends listening servers: live fd watchers (an `http.Server`)
    // must not keep the terminal loop waiting after the failure was reported.
    FD_WATCHERS.with(|watchers| watchers.borrow_mut().clear());
}

/// The compiled program's pending-exception slot (`__thaw_pending_exception`), registered at process entry so native
/// code that calls a user callback (an `http.Server` handler) can tell that the callback threw.
static EXCEPTION_SLOT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[no_mangle]
pub extern "C" fn thaw_runtime_register_exception_slot(slot: *const *const c_char) {
    EXCEPTION_SLOT.store(slot as usize, std::sync::atomic::Ordering::Release);
    THREAD_EXCEPTION_SLOT.with(|cell| cell.set(slot as usize));
}

thread_local! {
    /// The pending-exception slot of the program instance running on this thread (its own copy when the program's
    /// globals are thread-local); 0 falls back to the process-wide registration.
    static THREAD_EXCEPTION_SLOT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Native code raises a JavaScript exception: `text` is an error text from `thaw_error_frame` (with any
/// `code` set through `thaw_error_set_prop`). The compiled caller of a native closure sees the pending
/// exception right after the call returns and unwinds to its `catch`, exactly as for a thrown user error.
#[no_mangle]
#[allow(clippy::not_unsafe_ptr_arg_deref)] // `text` is only stored, never dereferenced
pub extern "C" fn thaw_runtime_set_pending_exception(text: *const c_char) {
    let slot = EXCEPTION_SLOT.load(std::sync::atomic::Ordering::Acquire) as *mut *const c_char;
    if !slot.is_null() {
        unsafe { slot.write_volatile(text) };
    }
    // The text is a framed error string, so it is also the exception's native-text provenance: a catch that
    // reaches it through a dynamic call (an untyped callable) must read it back as that error, not as an opaque value.
    let native_text =
        EXCEPTION_NATIVE_TEXT_SLOT.load(std::sync::atomic::Ordering::Acquire) as *mut *const c_char;
    if !native_text.is_null() {
        unsafe { native_text.write_volatile(text) };
    }
}

/// The compiled program's native-text provenance slot (`__thaw_pending_exception_native_text`), registered next to
/// the pending-exception slot so `thaw_runtime_set_pending_exception` can mark its text as native text.
static EXCEPTION_NATIVE_TEXT_SLOT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[no_mangle]
pub extern "C" fn thaw_runtime_register_exception_native_text_slot(slot: *const *const c_char) {
    EXCEPTION_NATIVE_TEXT_SLOT.store(slot as usize, std::sync::atomic::Ordering::Release);
}

/// Called by native code right after it ran a user callback. When the callback left a pending exception this
/// flags the failure so the host loops return to the terminal checkpoint, which reports the uncaught error (or hands it to
/// an `uncaughtException` listener) instead of the loop serving on with the exception unseen. Returns whether it threw.
#[no_mangle]
pub extern "C" fn thaw_runtime_callback_exception_check() -> u8 {
    let own = THREAD_EXCEPTION_SLOT.with(std::cell::Cell::get);
    let slot = if own != 0 {
        own
    } else {
        EXCEPTION_SLOT.load(std::sync::atomic::Ordering::Acquire)
    } as *const *const c_char;
    if slot.is_null() || unsafe { slot.read_volatile() }.is_null() {
        return 0;
    }
    // No abort here: the terminal checkpoint first offers the error to `process.on('uncaughtException')`
    // listeners and only aborts pending work when none handled it.
    CALLBACK_FAILED.with(|failed| failed.set(true));
    1
}

/// The terminal checkpoint handled the callback's error (an `uncaughtException` listener ran): loops resume.
#[no_mangle]
pub extern "C" fn thaw_runtime_callback_failed_clear() {
    CALLBACK_FAILED.with(|failed| failed.set(false));
}

thread_local! {
    // Set once a native-called user callback threw (see `thaw_runtime_callback_exception_check`): a host event loop that
    // interleaves its own work (thaw-js) stops on it so the terminal checkpoint can report the uncaught error.
    // Per thread: a worker's failed callback must not stop another thread's loop.
    static CALLBACK_FAILED: Cell<bool> = const { Cell::new(false) };
}

#[no_mangle]
pub extern "C" fn thaw_runtime_callback_failed() -> u8 {
    u8::from(CALLBACK_FAILED.with(Cell::get) || thread_stop_requested())
}

#[no_mangle]
pub extern "C" fn thaw_runtime_shutdown_wait() {
    // Only native timers pending: sleep to the next one instead of polling every millisecond.
    let only_timers = native_timers_pending()
        && !fd_waits_keep_alive()
        && ready_is_empty()
        && TIMERS.with(|timers| timers.borrow().is_empty());
    let nap = if only_timers {
        next_native_timer_delay()
            .unwrap_or_default()
            .min(Duration::from_millis(25))
    } else {
        Duration::ZERO
    };
    std::thread::sleep(nap.max(Duration::from_millis(1)));
}

/// Reports rejections nobody handled yet. The generated entry point calls it
/// before it destroys the async `main` completion promise: a `main` that
/// throws before its first suspension is already rejected when it returns, so
/// no poll ever saw it and destroying it would hide the failure (exit 0).
#[no_mangle]
pub extern "C" fn thaw_runtime_report_unhandled() {
    report_registered_unhandled_rejections();
}

/// Drives detached Promise combinator children to completion. A rejected
/// parent may already have resumed user code, but its child async frames still
/// borrow the current request arena and must finish before that arena resets.
#[no_mangle]
pub extern "C" fn thaw_runtime_drain_detached() -> usize {
    let mut count = 0;
    while ACTIVE_PROMISE_JOINS.with(Cell::get) != 0 {
        // Past its deadline the invocation is abandoned: the awaiting handler
        // and its completion promise are already released, so resuming the
        // remaining children would settle freed outputs. The caller's purge
        // discards them instead.
        if invocation_deadline_remaining() == Some(Duration::ZERO) {
            break;
        }
        if thaw_runtime_poll_one() != 0 {
            count += 1;
            continue;
        }
        let delay = next_timer_delay();
        if has_fd_waits() {
            poll_fd_waits(delay);
        } else if let Some(delay) = delay {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
        } else {
            break;
        }
    }
    count
}

/// Creates a promise resolved by the runtime timer queue after at least
/// `milliseconds`. No worker thread is created.
#[no_mangle]
pub extern "C" fn thaw_sleep_ms(milliseconds: u64) -> *mut ThawPromise {
    let promise = thaw_promise_new();
    TIMERS.with(|timers| {
        timers.borrow_mut().push(PromiseTimer {
            deadline: Instant::now() + Duration::from_millis(milliseconds),
            promise,
        });
    });
    promise
}

/// Milliseconds elapsed since this process started, matching the Web/Node
/// `performance.now()` contract: a monotonic clock unaffected by wall-clock
/// adjustments, unlike `Date.now()`. The reference point (process start) is
/// implementation-defined by the spec, so any fixed monotonic epoch is
/// spec-compliant; there's no meaningful "request start" to anchor to
/// instead, since a warm Lambda execution environment reuses one process
/// across many invocations.
static PROCESS_START: OnceLock<Instant> = OnceLock::new();

#[no_mangle]
pub extern "C" fn thaw_performance_now() -> f64 {
    PROCESS_START
        .get_or_init(Instant::now)
        .elapsed()
        .as_secs_f64()
        * 1000.0
}

#[no_mangle]
pub extern "C" fn thaw_process_pid() -> f64 {
    f64::from(std::process::id())
}

#[no_mangle]
pub extern "C" fn thaw_process_ppid() -> f64 {
    #[cfg(target_family = "unix")]
    {
        f64::from(unsafe { libc::getppid() })
    }
    #[cfg(not(target_family = "unix"))]
    {
        0.0
    }
}

/// A blocking `await` whose Promise nothing can settle any more: Node ends the process with a warning and
/// exit code 13 (`Detected unsettled top-level await`).
#[no_mangle]
pub extern "C" fn thaw_runtime_unsettled_await() {
    eprint_line("Warning: Detected unsettled top-level await");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(13);
}

/// `thaw_runtime_run_until_resolved` for a blocking `await` in synchronous
/// code. The awaiter observes the settlement, so a rejection counts as handled
/// exactly as it does for a coroutine subscription.
///
/// # Safety
///
/// Same contract as `thaw_runtime_run_until_resolved`.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_await_blocking(promise: *mut ThawPromise) -> *const u8 {
    unsafe { thaw_promise_mark_handled(promise) };
    unsafe { thaw_runtime_run_until_resolved(promise) }
}

/// Drives ready continuations and timers until `promise` settles. Returns its
/// result/error pointer; use `thaw_promise_state` to distinguish fulfillment
/// from rejection. Returns null for an invalid handle or no possible progress.
///
/// # Safety
///
/// `promise` must be null or point to a live `ThawPromise` for the duration of
/// this call. No other thread may mutate or destroy it concurrently.
#[no_mangle]
pub unsafe extern "C" fn thaw_runtime_run_until_resolved(promise: *const ThawPromise) -> *const u8 {
    loop {
        let Some(promise_ref) = (unsafe { promise.as_ref() }) else {
            return std::ptr::null();
        };
        if let Some(result) = promise_ref.result {
            return result;
        }
        if invocation_deadline_remaining() == Some(Duration::ZERO) {
            reject_for_invocation_deadline(promise.cast_mut());
            continue;
        }
        native_turn_reset();
        if thaw_runtime_poll_one() != 0 {
            continue;
        }
        // A native http.Server's listening/close callbacks run here, so code awaiting them proceeds.
        if poll_registered_servers() & 2 != 0 {
            continue;
        }
        if unsafe { thaw_promise_state(promise) } != 0 {
            continue;
        }
        // A reported unhandled rejection is fatal (Node exits 1): timers no longer run, so sleeping to the
        // next one would spin forever.
        if UNHANDLED_FAILURE.with(Cell::get) {
            return std::ptr::null();
        }
        // thaw-js work (a socket, a timer, a watched Promise) is turned here, not slept through
        let turned = JS_TURN_HOOK.with(Cell::get).map_or(0, |turn| turn());
        if turned == 2 {
            // a watched Promise settled: its continuation is queued
            continue;
        }
        // 1: a thaw-js realm has work; 3: only a watched Promise, which matters only while the wait sleeps on fds
        let js_live = turned == 1 || (turned == 3 && has_fd_waits());
        if unsafe { thaw_promise_state(promise) } != 0 {
            continue;
        }
        let delay = match (next_timer_delay(), invocation_deadline_remaining()) {
            (Some(timer), Some(deadline)) => Some(timer.min(deadline)),
            (Some(timer), None) => Some(timer),
            (None, Some(deadline)) => Some(deadline),
            (None, None) => None,
        };
        let delay = if js_live {
            Some(delay.map_or(Duration::from_millis(2), |d| {
                d.min(Duration::from_millis(2))
            }))
        } else {
            delay
        };
        if has_fd_waits() {
            poll_fd_waits(delay);
        } else if let Some(delay) = delay {
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
        } else {
            return std::ptr::null();
        }
    }
}

/// Opaque C-ABI promise shared by generated coroutines and runtime bridges.
/// Result ownership remains with the producer and must outlive all resume
/// callbacks. V2 coroutine frames will normally keep results in the request
/// arena, so the Lambda request boundary remains the lifetime boundary.
#[repr(C)]
pub struct ThawPromise {
    result: Option<*const u8>,
    fulfilled_provenance: *const ExceptionProvenance,
    rejection_text: Option<Vec<u8>>,
    rejected: bool,
    exception_tag: u64,
    exception_f64: f64,
    exception_i64: i64,
    exception_bool: bool,
    exception_object: *const u8,
    exception_native: *const ExceptionProvenance,
    aggregate_errors: *const u8,
    handled: bool,
    reported_unhandled: bool,
    subscribers: Vec<PromiseSubscription>,
    internal_references: usize,
    references: usize,
    external_root: Option<thaw_arena::ArenaRoot>,
    /// async_hooks identity: 0 while no hook sink is registered (untracked), else a process-wide key.
    hook_key: u64,
}

include!("runtime/promises.rs");

include!("runtime/lambda.rs");

#[cfg(test)]
mod tests;
