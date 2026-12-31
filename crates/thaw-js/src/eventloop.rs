//! Promise, microtask queue, async functions, timers, the event loop and a minimal `process`.
//!
//! Ordering follows Node: after the main script and after every macrotask (timer / immediate)
//! the `process.nextTick` queue drains first, then the promise-job queue, repeating until both
//! are empty; unhandled rejections are checked at the end of each such drain.
//!
//! Async functions run on a coroutine: a dedicated OS thread with a strict hand-off protocol
//! (exactly one of {host, coroutine} runs at any time, synchronised by channels), so the
//! tree-walking evaluator can be suspended at `await` without being rewritten in CPS.
//! ponytail: thread per in-flight async call (~64 MiB virtual stack each, lazily committed);
//! a CPS/bytecode evaluator (M5) replaces it. An `Interp` must not be moved while a coroutine
//! is suspended (`Package` boxes it; `co_step` asserts it).

use crate::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::co::{self, Resume, Yield};
#[cfg(test)]
pub(crate) use crate::co_thread::{DISCONNECT_PARKS, TEST_READY_HOOKS};

/// Timer/immediate ids are unique across every realm and thread (async bodies run on coroutine threads).
static NEXT_TIMER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_timer_id() -> u64 {
    NEXT_TIMER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

const TIMEOUT_MAX: f64 = 2147483647.0;
const MAIN_FILE_LOADER: &str = include_str!("web/main_file.js");
const ESM_LOADER: &str = include_str!("web/worker_esm.js");
const BUILTIN_MODULES: &str = include_str!("web/builtin_modules.js");
const PROCESS_STDIN: &str = include_str!("web/process_stdin.js");
/// Per-thread evaluator state (depth, stack_limit, max_depth, run_id) carried across coroutine switches.
type CoSnapshot = (usize, usize, usize, u32);

pub(crate) enum PState {
    Pending,
    Fulfilled(Value),
    Rejected(Value),
}

pub(crate) struct PromiseData {
    pub(crate) state: PState,
    pub(crate) reactions: Vec<Reaction>,
    pub(crate) handled: bool,
}

/// One realm's promise-job queue. A reaction keeps the queue of the realm that registered it (`Reaction::queue`),
/// so its job runs on that realm, whichever realm settles the promise (vm contexts are separate Interps).
type JobQueue = Rc<Jobs>;

/// One realm's promise jobs. Under a compiled runtime every job also has an entry, keyed by `id`, in the
/// runtime's microtask queue, which orders it against native continuations and other realms' jobs.
struct Jobs {
    id: u64,
    jobs: RefCell<VecDeque<(Option<Value>, Job)>>,
}

impl Default for Jobs {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Jobs {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            jobs: RefCell::default(),
        }
    }
}

impl std::ops::Deref for Jobs {
    type Target = RefCell<VecDeque<(Option<Value>, Job)>>;
    fn deref(&self) -> &Self::Target {
        &self.jobs
    }
}

impl Jobs {
    fn push(&self, entry: (Option<Value>, Job)) {
        self.jobs.borrow_mut().push_back(entry);
        crate::host::js_job_queued(self.id);
    }
}

/// One `then` registration. Each field is the single `Rc` clone the promise owns (see `gc::obj_edges`).
pub(crate) struct Reaction {
    pub(crate) on_ful: Value,
    pub(crate) on_rej: Value,
    pub(crate) result: Option<Obj>,
    pub(crate) frame: Option<Value>,
    /// The job queue of the realm that called `then`: the handler belongs to that realm.
    queue: JobQueue,
}

enum Job {
    React {
        handler: Value,
        arg: Value,
        ok: bool,
        result: Option<Obj>,
    },
    Thenable {
        promise: Obj,
        thenable: Value,
        then: Value,
    },
    Call(Value, Vec<Value>),
}

/// A one-shot readiness watch: `cb` runs once when `fd` is readable (or hung up / invalid), then the watch is gone.
struct IoWatch {
    id: u64,
    fd: i32,
    cb: Value,
    refd: bool,
}

struct Timer {
    id: u64,
    expiry: f64,
    seq: u64,
    delay: f64,
    args: Vec<Value>,
    obj: Obj,
    refd: bool,
    frame: Option<Value>,
    /// The async_hooks id, when a hook was enabled at scheduling (see `hook_init`).
    async_id: Option<f64>,
}

struct Imm {
    id: u64,
    cb: Value,
    args: Vec<Value>,
    obj: Obj,
    refd: bool,
    frame: Option<Value>,
    async_id: Option<f64>,
}

/// The coroutine side of a coroutine, as the interpreter sees it (`Rt::cur_co` holds these).
pub(crate) struct CoCtx {
    pub(crate) inside: co::Inside,
    /// The body of an async generator: `yield` awaits its operand first.
    pub(crate) agen: bool,
    /// The coroutine's own call frames while it is suspended (`frames_suspend`); back on the shared
    /// stack at its next resume (`frames_resume`).
    pub(crate) frames: RefCell<Vec<crate::CallFrame>>,
    /// `Interp::frame_base` of the host that last resumed this coroutine, restored at `frames_return`.
    pub(crate) host_base: Cell<usize>,
}

pub(crate) struct Co {
    /// The host side of the coroutine's transport (`co.rs`).
    pub(crate) link: co::Link,
    pub(crate) ctx: Rc<CoCtx>,
    interp: *mut Interp,
    promise: Obj,
    /// Set for an async generator: its yields and completion are routed to the generator driver.
    pub(crate) gen: Option<Obj>,
    /// A generator's bound frame, kept by the host: the coroutine body must not drop the last reference to it, since
    /// a `Scope` dropped on the coroutine thread miscounts that thread's census and leaves a stale registry entry.
    pub(crate) _frame: Option<Rc<Scope>>,
}

#[derive(Default)]
pub(crate) struct Rt {
    micro: JobQueue,
    ticks: VecDeque<(Option<Value>, Value, Vec<Value>)>,
    unhandled: Vec<Obj>,
    /// Promises a call handed to compiled code unobserved: checked at the next loop turn, not at the next drain,
    /// because compiled code attaches its handler between two host calls.
    held_rejections: Vec<Obj>,
    /// The AsyncLocalStorage frame (an opaque JS value; None = undefined) in effect right now.
    pub(crate) actx: Option<Value>,
    pub(crate) cur_co: Vec<Rc<CoCtx>>,
    timers: Vec<Timer>,
    /// One-shot fd readiness watchers (a socket waiting for bytes instead of polling on a timer).
    io_watches: Vec<IoWatch>,
    immediates: Vec<Imm>,
    cleared: Vec<u64>,
    /// An async_hooks hook is enabled in this realm: timer operations then report to `__thaw_async_hook_bus`.
    async_hooks_on: bool,
    /// An AsyncLocalStorage exists here: the native sink stays on so reactions keep their context (sticky).
    async_frames_on: bool,
    pub(crate) arraybuffer_proto: Option<Obj>,
    /// SharedArrayBuffer.prototype; separate from ArrayBuffer.prototype (not an ArrayBuffer).
    pub(crate) sharedarraybuffer_proto: Option<Obj>,
    pub(crate) typed_base_proto: Option<Obj>,
    /// Prototype per `Ty`, in `Ty as usize` order.
    pub(crate) typed_protos: Vec<Obj>,
    /// Set by `construct` for the duration of entering a native constructor (`new Date()` vs `Date()`).
    pub(crate) constructing: bool,
    pub(crate) to_prim_key: Option<Rc<str>>,
    seq: u64,
    /// The loop turn's clock: the due test for timers. Timers take their start from the live clock.
    now: f64,
    /// True until the first loop turn starts: timers armed before it (by the main script) get a 2 ms
    /// head start, so that delays of 2 ms or less are due on the first turn, ahead of `setImmediate`.
    first_turn: bool,
    /// Set while a native wait drives this realm (`drive_once`): its timer callbacks are followed by the compiled
    /// runtime's promise jobs, as Node runs a microtask checkpoint after each callback.
    native_checkpoint: bool,
    promise_proto: Option<Obj>,
    timeout_proto: Option<Obj>,
    immediate_proto: Option<Obj>,
    pub(crate) has_instance_key: Option<Rc<str>>,
    /// The intrinsic `Function.prototype[Symbol.hasInstance]`: `instanceof` runs its native path for it.
    pub(crate) default_has_instance: Option<Obj>,
    /// The intrinsic `Promise` constructor (`then` compares `@@species` against it).
    pub(crate) promise_ctor: Option<Obj>,
    /// `arguments` objects: the %ThrowTypeError% of a strict `callee`, and the `Symbol.iterator` key with `Array.prototype.values`.
    pub(crate) args_thrower: Option<Value>,
    pub(crate) args_iter: Option<(Rc<str>, Value)>,
    /// Bound function (by address) -> its target, for `instanceof` (OrdinaryHasInstance unwraps a bound function).
    /// Entries whose bound function died are dropped when the map doubles.
    /// Bound function -> the token under which its `[target, this, ...args]` array sits in its `weak` table
    /// (`weak.rs`); no value is held here, so a bound function stays collectible.
    pub(crate) bound_targets:
        crate::FxMap<usize, (std::rc::Weak<crate::ObjData>, Rc<crate::weak::WkTok>)>,
    pub(crate) bound_sweep_at: usize,
    pub(crate) pending_nt: Option<Value>,
    /// Count of `super(...)` calls made so far: a derived constructor that returns without raising it never called super.
    pub(crate) super_calls: u64,
    /// The `this` binding a derived constructor ended with (Hole when it never called `super()`).
    pub(crate) ctor_this: Option<Value>,
    /// NamedEvaluation of an anonymous class: (the class's span start, the name) its static elements already see.
    pub(crate) class_name_hint: Option<(u32, Rc<str>)>,
    /// The value a sync generator's `yield*` is handing out is the inner iterator's own result object: the
    /// consumer's `next()` returns it as it is (set just before the suspend, taken by the resumer).
    pub(crate) yield_passthrough: bool,
    /// The new target of the native constructor being run by `construct_with`, and the `prototype` it already
    /// read (a native that must read it before allocating takes both, see `Interp::native_proto`).
    pub(crate) native_nt: Option<Value>,
    pub(crate) native_proto: Option<Value>,
    /// TypeError / ReferenceError of the realm whose `new` this realm is running (`throw_origin`).
    pub(crate) origin_errors: Option<(Option<Value>, Option<Value>)>,
    /// `Array.prototype.values`, `%ArrayIteratorPrototype%.next` and `%ArrayIteratorPrototype%`, captured on first use.
    pub(crate) array_iter_orig: Option<(Value, Value, Obj, Rc<str>)>,
    pub(crate) bigint_proto: Option<Obj>,
    pub(crate) generator_proto: Option<Obj>,
    pub(crate) async_generator_proto: Option<Obj>,
    /// %GeneratorFunction.prototype%, %AsyncFunction.prototype%, %AsyncGeneratorFunction.prototype%: the
    /// [[Prototype]] of the function objects of each kind (generators.rs `install_function_kinds`).
    pub(crate) generator_function_proto: Option<Obj>,
    pub(crate) async_function_proto: Option<Obj>,
    pub(crate) async_generator_function_proto: Option<Obj>,
    process: Option<Obj>,
    /// Print console output as it happens instead of buffering it in `Interp::out`.
    pub(crate) stream: bool,
    partial: String,
    /// The process state every realm of this host thread shares (`exitCode`, the exit request).
    pub(crate) shared: std::rc::Rc<crate::procstate::ProcessShared>,
    /// The `exit` event was emitted for this realm; it is emitted at most once.
    pub(crate) exit_emitted: bool,
    /// This realm started `process.stdin`, so its loop polls the stdin reader.
    pub(crate) stdin_started: bool,
    /// `process._exiting`: set once the `exit` event starts.
    pub(crate) exiting: bool,
    /// The `setUncaughtExceptionCaptureCallback` function; while set, it takes uncaught exceptions.
    pub(crate) capture_fn: Option<Value>,
    /// `process.finalization` callbacks not yet run (see process_members.rs `run_finalizers`).
    pub(crate) finalizers: Vec<crate::process_members::Finalizer>,
    /// A write to stdout/stderr failed with EPIPE (the reader closed): `.0` is set by the writer, `.1` once the
    /// stream's `error` event was queued; later writes are dropped (Node destroys the stream).
    pub(crate) epipe: (bool, bool),
}

impl Rt {
    pub(crate) fn note_bound(&mut self, bound: &Obj, tok: Rc<crate::weak::WkTok>) {
        if self.bound_targets.len() >= self.bound_sweep_at.max(256) {
            self.bound_targets.retain(|_, (w, _)| w.strong_count() > 0);
            self.bound_sweep_at = self.bound_targets.len() * 2;
        }
        self.bound_targets
            .insert(Rc::as_ptr(bound) as usize, (Rc::downgrade(bound), tok));
    }

    pub(crate) fn bound_target(&self, f: &Obj) -> Option<Value> {
        let (w, tok) = self.bound_targets.get(&(Rc::as_ptr(f) as usize))?;
        w.upgrade().filter(|o| Rc::ptr_eq(o, f))?;
        crate::weak::bound_parts(f, tok).map(|mut p| p.swap_remove(0))
    }

    /// The intrinsic prototypes and host objects this realm's loop holds (teardown roots, lib.rs).
    pub(crate) fn push_object_roots(&mut self, out: &mut Vec<Obj>) {
        out.extend(self.promise_proto.take());
        out.extend(self.timeout_proto.take());
        out.extend(self.immediate_proto.take());
        out.extend(self.bigint_proto.take());
        out.extend(self.generator_proto.take());
        out.extend(self.async_generator_proto.take());
        out.extend(self.generator_function_proto.take());
        out.extend(self.async_function_proto.take());
        out.extend(self.async_generator_function_proto.take());
        out.extend(self.process.take());
        out.append(&mut self.unhandled);
        out.append(&mut self.held_rejections);
    }
}

/// Node's `process.kill` signal names with their Linux numbers (the Node `process.kill` signal table).
#[cfg(unix)]
const PROCESS_SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", libc::SIGHUP),
    ("SIGINT", libc::SIGINT),
    ("SIGQUIT", libc::SIGQUIT),
    ("SIGABRT", libc::SIGABRT),
    ("SIGKILL", libc::SIGKILL),
    ("SIGUSR1", libc::SIGUSR1),
    ("SIGSEGV", libc::SIGSEGV),
    ("SIGUSR2", libc::SIGUSR2),
    ("SIGPIPE", libc::SIGPIPE),
    ("SIGALRM", libc::SIGALRM),
    ("SIGTERM", libc::SIGTERM),
    ("SIGCHLD", libc::SIGCHLD),
    ("SIGCONT", libc::SIGCONT),
    ("SIGSTOP", libc::SIGSTOP),
    ("SIGTSTP", libc::SIGTSTP),
];

/// Windows (libuv) signal numbers; only SIGINT, SIGTERM, SIGABRT and SIGSEGV can be hooked through the CRT.
#[cfg(windows)]
const PROCESS_SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", 1),
    ("SIGINT", libc::SIGINT),
    ("SIGQUIT", 3),
    ("SIGILL", 4),
    ("SIGABRT", libc::SIGABRT),
    ("SIGFPE", 8),
    ("SIGKILL", 9),
    ("SIGSEGV", libc::SIGSEGV),
    ("SIGTERM", libc::SIGTERM),
    ("SIGBREAK", 21),
];

/// Signals whose default action cannot (or must not) be replaced by a listener.
fn signal_not_hookable(sig: i32) -> bool {
    #[cfg(unix)]
    return matches!(
        sig,
        libc::SIGKILL
            | libc::SIGSTOP
            | libc::SIGSEGV
            | libc::SIGABRT
            | libc::SIGPIPE
            | libc::SIGCHLD
    );
    #[cfg(windows)]
    return !matches!(sig, libc::SIGINT | libc::SIGTERM);
}

static PENDING_SIGNALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) static HOOKED_SIGNALS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

extern "C" fn record_signal(sig: libc::c_int) {
    PENDING_SIGNALS.fetch_or(1 << sig, std::sync::atomic::Ordering::Relaxed);
}

impl Interp {
    /// Hook the OS signals `process` has listeners for (once each) and emit the ones that arrived.
    // ponytail: handlers are never restored to SIG_DFL when the last listener is removed.
    fn poll_process_signals(&mut self) -> R<()> {
        use std::sync::atomic::Ordering::Relaxed;
        // Node delivers OS signals to the main thread's `process` only; a worker never hooks or consumes them.
        if crate::worker::is_worker(self) {
            return Ok(());
        }
        for &(name, sig) in PROCESS_SIGNALS {
            if signal_not_hookable(sig) {
                continue;
            }
            if HOOKED_SIGNALS.load(Relaxed) & (1 << sig) == 0 && self.has_process_listeners(name) {
                // install the handler FIRST: a watcher (the test below) that sees the flag may send the signal at once,
                // and a signal arriving before the handler is in place takes the default action and ends the process
                unsafe { libc::signal(sig, record_signal as *const () as libc::sighandler_t) };
                HOOKED_SIGNALS.fetch_or(1 << sig, std::sync::atomic::Ordering::Release);
            }
        }
        // A realm consumes only the signals it has a listener for: another realm on this thread (or a test's
        // interpreter) polling first must not swallow a signal it cannot deliver.
        let mut emitted = false;
        for &(name, sig) in PROCESS_SIGNALS {
            if PENDING_SIGNALS.load(Relaxed) & (1 << sig) != 0 && self.has_process_listeners(name) {
                PENDING_SIGNALS.fetch_and(!(1 << sig), Relaxed);
                self.emit(name, &[Value::str(name), Value::Number(sig as f64)])?;
                emitted = true;
            }
        }
        if emitted {
            self.checkpoint()?;
        }
        Ok(())
    }
}

/// A Node-style error of `kind` with a `code` property, ready to throw.
pub(crate) fn node_error(it: &mut Interp, kind: &str, code: &str, msg: &str) -> Ctl {
    match it.make_error(kind, msg) {
        Ok(e) => {
            if let Value::Object(o) = &e {
                put(o, "code", Value::str(code));
                // runtime-created Node error: `String(error)` prints `Name [CODE]: message`
                put_hidden(o, "\0node", Value::str("1"));
            }
            Ctl::Throw(e)
        }
        Err(c) => c,
    }
}

/// Resident set size in bytes: the second `/proc/self/statm` field (pages); 0 when unreadable.
#[cfg(windows)]
pub(crate) fn process_rss_bytes() -> u64 {
    crate::sys::rss_bytes()
}

#[cfg(target_os = "macos")]
pub(crate) fn process_rss_bytes() -> u64 {
    // SAFETY: task_info fills a mach_task_basic_info of the stated size.
    unsafe {
        let mut info: libc::mach_task_basic_info = std::mem::zeroed();
        let mut count = libc::MACH_TASK_BASIC_INFO_COUNT;
        #[allow(deprecated)]
        let task = libc::mach_task_self();
        let status = libc::task_info(
            task,
            libc::MACH_TASK_BASIC_INFO,
            (&mut info as *mut libc::mach_task_basic_info).cast(),
            &mut count,
        );
        if status == 0 {
            info.resident_size
        } else {
            0
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn process_rss_bytes() -> u64 {
    let pages = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
        .unwrap_or(0);
    let page = crate::sys::page_size();
    pages * page
}

/// Monotonic nanoseconds for `process.hrtime` and `process.hrtime.bigint` (offset by 1s, as before).
fn hrtime_ns() -> u64 {
    (clock_ms() * 1e6) as u64 + 1_000_000_000
}

fn clock_ms() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0
}

thread_local! {
    // per thread: a worker runs its own event loop
    static LOOP_START: Cell<Option<Instant>> = const { Cell::new(None) };
    static LOOP_IDLE: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

thread_local! {
    // live `loop_inner` calls on this thread: a loop entered from a native callback nests inside the outer one
    static LOOP_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// One live `loop_inner` on this thread. `outermost` is true for the first, the only one that may reclaim the arena.
struct LoopDepth {
    outermost: bool,
}

impl LoopDepth {
    fn enter() -> Self {
        let outermost = LOOP_DEPTH.with(|depth| {
            let outer = depth.get() == 0;
            depth.set(depth.get() + 1);
            outer
        });
        LoopDepth { outermost }
    }
}

impl Drop for LoopDepth {
    fn drop(&mut self) {
        let _ = LOOP_DEPTH.try_with(|depth| depth.set(depth.get() - 1));
    }
}

/// Reclaim arena garbage between two queued ticks/jobs of the outermost event loop. A long chain of
/// `nextTick`/promise jobs (a stream cycle re-armed from its own `end` callback) never returns to a loop turn, so
/// the per-turn reset alone would never run; every job boundary here is the same quiescent point (no compiled
/// frame below the loop, and `ResetHold` still blocks the reset under a compiled callback's synchronous drain).
fn reclaim_between_jobs() {
    if LOOP_DEPTH.with(Cell::get) == 1 {
        thaw_arena::thaw_arena_reset_if_grown();
    }
}

fn mark_loop_started() {
    LOOP_START.with(|s| {
        if s.get().is_none() {
            s.set(Some(Instant::now()));
        }
    });
}

/// The loop has nothing to run: sleep, and count the time as idle.
fn loop_idle_sleep(d: Duration) {
    mark_loop_started();
    std::thread::sleep(d);
    LOOP_IDLE.with(|i| i.set(i.get() + d));
}

/// (active_ms, idle_ms) since the loop started; (0, 0) before it did.
fn host_loop_stats() -> (f64, f64) {
    match LOOP_START.with(|s| s.get()) {
        None => (0.0, 0.0),
        Some(start) => {
            let elapsed = start.elapsed();
            let idle = LOOP_IDLE.with(|i| i.get()).min(elapsed);
            (
                (elapsed - idle).as_secs_f64() * 1000.0,
                idle.as_secs_f64() * 1000.0,
            )
        }
    }
}

impl Interp {
    // ----- console plumbing (shared with process.stdout) -----

    pub(crate) fn emit_out(&mut self, text: &str, newline: bool) {
        let mut s = std::mem::take(&mut self.rt.partial);
        s.push_str(text);
        if newline {
            s.push('\n');
        }
        while let Some(i) = s.find('\n') {
            let line: String = s.drain(..=i).collect();
            let line = &*crate::builtins::lossy_out(&line[..line.len() - 1]);
            if self.rt.stream {
                if !crate::worker::capture_line(self, 1, &format!("{line}\n")) {
                    // Node's console swallows write errors; a failed pipe write must not panic.
                    self.write_fd(false, format!("{line}\n").as_bytes());
                }
            } else {
                self.out.push(line.to_string());
            }
        }
        self.rt.partial = s;
    }

    pub(crate) fn emit_err(&mut self, line: &str) {
        if self.rt.stream {
            if !crate::worker::capture_line(self, 2, &format!("{line}\n")) {
                self.write_fd(true, format!("{line}\n").as_bytes());
            }
        } else {
            self.err.push(line.to_string());
        }
    }

    /// `process.stderr.write` on the main thread: the bytes as written (no added newline), after any partial stdout line.
    pub(crate) fn emit_err_raw(&mut self, bytes: &[u8]) {
        self.flush_partial();
        self.write_fd(true, bytes);
    }

    /// Writes and flushes `bytes` on fd 1 or 2; a failure (EPIPE: the reader closed) is recorded in `rt.epipe`
    /// instead of panicking like `println!`.
    pub(crate) fn write_fd(&mut self, err: bool, bytes: &[u8]) {
        if !err && self.rt.epipe.1 {
            return;
        }
        let result = if err {
            let mut o = std::io::stderr().lock();
            std::io::Write::write_all(&mut o, bytes).and_then(|()| std::io::Write::flush(&mut o))
        } else {
            let mut o = std::io::stdout().lock();
            std::io::Write::write_all(&mut o, bytes).and_then(|()| std::io::Write::flush(&mut o))
        };
        if !err && matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe) {
            self.rt.epipe.0 = true;
        }
    }

    /// `process.stdout.write` of a typed array or ArrayBuffer on the main thread: the bytes as they are, flushed now.
    pub(crate) fn emit_out_raw(&mut self, bytes: &[u8]) {
        self.flush_partial();
        self.write_fd(false, bytes);
    }

    /// `process.stdout/stderr.write` in a worker: the bytes as written (no line split, no added newline), to the parent
    /// when it captures this fd, else to the process's own fd.
    pub(crate) fn emit_worker_raw(&mut self, fd: u8, bytes: &[u8]) {
        self.flush_partial();
        if crate::worker::capture_bytes(self, fd, bytes) {
            return;
        }
        if fd == 1 {
            let mut out = std::io::stdout().lock();
            let _ = std::io::Write::write_all(&mut out, bytes)
                .and_then(|()| std::io::Write::flush(&mut out));
        } else {
            let mut err = std::io::stderr().lock();
            let _ = std::io::Write::write_all(&mut err, bytes)
                .and_then(|()| std::io::Write::flush(&mut err));
        }
    }

    /// Makes `shared` this realm's process state (`process.exitCode`, the exit request). Call before any script runs.
    pub(crate) fn share_process_state(
        &mut self,
        shared: std::rc::Rc<crate::procstate::ProcessShared>,
    ) {
        self.rt.shared = shared;
    }

    /// `process.exitCode = code` (None is `undefined`), as every realm of the host sees it.
    pub(crate) fn set_exit_code(&mut self, code: Option<f64>) {
        self.rt.shared.exit_code.set(code);
    }

    // ----- promises -----

    pub(crate) fn new_promise(&mut self) -> Obj {
        self.new_promise_with(None)
    }

    /// A promise whose async_hooks trigger is `parent` (the result of `then`, or an await's derived promise).
    fn new_promise_child(&mut self, parent: &Obj) -> Obj {
        self.new_promise_with(Some(parent))
    }

    fn new_promise_with(&mut self, parent: Option<&Obj>) -> Obj {
        let p = new_obj(
            self.rt.promise_proto.clone(),
            Kind::Promise(Box::new(PromiseData {
                state: PState::Pending,
                reactions: Vec::new(),
                handled: false,
            })),
        );
        if self.rt.async_hooks_on {
            self.hook_promise(0, &p, parent);
        }
        p
    }

    /// `__thaw_async_hooks_promise(kind, promise, parent)`: 0 init, 1 before and 2 after a reaction or
    /// thenable job, 3 resolve. Only called while `rt.async_hooks_on`; the JS side owns the ids.
    fn hook_promise(&mut self, kind: u8, p: &Obj, parent: Option<&Obj>) {
        let parent = parent.map_or(Value::Undefined, |o| Value::Object(o.clone()));
        self.hook_promise_raw(kind, Value::Object(p.clone()), parent);
    }

    /// `__thaw_async_hooks_native(kind, key, parent)`: the id-only entry for native promises (see `native_hook_event`).
    pub(crate) fn hook_native_raw(&mut self, kind: u8, key: u64, parent: u64) {
        let Ok(Value::Object(f)) = self.get(
            &Value::Object(self.global_object.clone()),
            "__thaw_async_hooks_native",
        ) else {
            return;
        };
        let _ = self.call(
            &Value::Object(f),
            &Value::Undefined,
            &[
                Value::Number(f64::from(kind)),
                Value::Number(key as f64),
                Value::Number(parent as f64),
            ],
        );
    }

    fn hook_promise_raw(&mut self, kind: u8, p: Value, parent: Value) {
        let Ok(Value::Object(f)) = self.get(
            &Value::Object(self.global_object.clone()),
            "__thaw_async_hooks_promise",
        ) else {
            return;
        };
        // a hook callback's error is reported by the JS dispatcher; nothing here can throw
        let _ = self.call(
            &Value::Object(f),
            &Value::Undefined,
            &[Value::Number(f64::from(kind)), p, parent],
        );
    }

    fn need_callback(&mut self, cb: &Value) -> R<()> {
        if cb.is_callable() {
            return Ok(());
        }
        let shown = self.inspect(cb, false);
        let e = self.make_error(
            "TypeError",
            &format!(
                "The \"callback\" argument must be of type function. Received {}",
                received(cb, &shown)
            ),
        )?;
        if let Value::Object(o) = &e {
            put(o, "code", Value::str("ERR_INVALID_ARG_TYPE"));
        }
        Err(Ctl::Throw(e))
    }

    pub(crate) fn make_error(&mut self, class: &str, msg: &str) -> R<Value> {
        match self.throw_error::<()>(class, msg) {
            Err(Ctl::Throw(v)) => Ok(v),
            Err(e) => Err(e),
            Ok(()) => unreachable!(),
        }
    }

    fn settle(&mut self, p: &Obj, st: PState) {
        let (reactions, ok, val, handled) = {
            let mut k = p.kind.borrow_mut();
            let Kind::Promise(d) = &mut *k else { return };
            if !matches!(d.state, PState::Pending) {
                return;
            }
            let (ok, val) = match &st {
                PState::Fulfilled(v) => (true, v.clone()),
                PState::Rejected(v) => (false, v.clone()),
                PState::Pending => return,
            };
            d.state = st;
            (std::mem::take(&mut d.reactions), ok, val, d.handled)
        };
        if !ok && !handled {
            self.rt.unhandled.push(p.clone());
        }
        for r in reactions {
            // the job runs on the realm that registered the reaction, not on the one that settled it
            r.queue.push((
                r.frame,
                Job::React {
                    handler: if ok { r.on_ful } else { r.on_rej },
                    arg: val.clone(),
                    ok,
                    result: r.result,
                },
            ));
        }
        // once per promise: `settle` returns early for a promise that already settled
        if self.rt.async_hooks_on {
            self.hook_promise(3, p, None);
        }
    }

    pub(crate) fn reject_promise(&mut self, p: &Obj, reason: Value) {
        self.settle(p, PState::Rejected(reason));
    }

    /// The promise resolve procedure (adopts thenables through a job, like the spec).
    pub(crate) fn resolve_promise(&mut self, p: &Obj, v: Value) -> R<()> {
        if let Value::Object(o) = &v {
            if Rc::ptr_eq(o, p) {
                let e = self.make_error(
                    "TypeError",
                    "Chaining cycle detected for promise #<Promise>",
                )?;
                self.reject_promise(p, e);
                return Ok(());
            }
            let then = match self.get(&v, "then") {
                Ok(t) => t,
                Err(Ctl::Throw(e)) => {
                    self.reject_promise(p, e);
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            if then.is_callable() {
                self.queue_thenable(p, v, then);
                return Ok(());
            }
        }
        self.settle(p, PState::Fulfilled(v));
        Ok(())
    }

    /// The job that settles `p` from a thenable whose `then` has already been read.
    pub(crate) fn queue_thenable(&mut self, p: &Obj, thenable: Value, then: Value) {
        self.rt.micro.push((
            self.rt.actx.clone(),
            Job::Thenable {
                promise: p.clone(),
                thenable,
                then,
            },
        ));
    }

    /// `resolve` / `reject` function pair sharing one "already resolved" flag.
    fn resolvers(&mut self, p: &Obj) -> (Value, Value) {
        let done = Rc::new(Cell::new(false));
        let (p1, d1) = (p.clone(), done.clone());
        let res = self.native(move |it, _, a| {
            if !d1.replace(true) {
                it.resolve_promise(&p1, arg(a, 0))?;
            }
            Ok(Value::Undefined)
        });
        let p2 = p.clone();
        let rej = self.native(move |it, _, a| {
            if !done.replace(true) {
                it.reject_promise(&p2, arg(a, 0));
            }
            Ok(Value::Undefined)
        });
        // anonymous built-in functions of length 1 (`length` before `name`)
        for f in [&res, &rej] {
            if let Value::Object(o) = f {
                put_with(o, "length", Value::Number(1.0), false, false, true);
                put_with(o, "name", Value::str(""), false, false, true);
            }
        }
        (res, rej)
    }

    /// `p.then(on_ful, on_rej)` without the JS-visible `then` lookup (host code awaiting a promise).
    pub(crate) fn promise_then_native(&mut self, p: &Value, on_ful: Value, on_rej: Value) {
        if let Value::Object(o) = p {
            self.promise_then(o, on_ful, on_rej, None);
        }
    }

    fn promise_then(&mut self, p: &Obj, on_ful: Value, on_rej: Value, result: Option<Obj>) {
        let (ok, val) = {
            let mut k = p.kind.borrow_mut();
            let Kind::Promise(d) = &mut *k else { return };
            d.handled = true;
            match &d.state {
                PState::Pending => {
                    d.reactions.push(Reaction {
                        on_ful,
                        on_rej,
                        result,
                        frame: self.rt.actx.clone(),
                        queue: self.rt.micro.clone(),
                    });
                    return;
                }
                PState::Fulfilled(v) => (true, v.clone()),
                PState::Rejected(v) => (false, v.clone()),
            }
        };
        self.rt.micro.push((
            self.rt.actx.clone(),
            Job::React {
                handler: if ok { on_ful } else { on_rej },
                arg: val,
                ok,
                result,
            },
        ));
    }

    /// `PromiseResolve(%Promise%, v)`.
    pub(crate) fn promise_resolve_value(&mut self, v: Value) -> R<Obj> {
        if let Value::Object(o) = &v {
            let is_promise = matches!(&*o.kind.borrow(), Kind::Promise(_));
            if is_promise {
                // a promise is reused only when its `constructor` is %Promise% (the read is observable)
                let c = self.get(&v, "constructor")?;
                let same = matches!((&c, self.rt.promise_ctor.as_ref()), (Value::Object(a), Some(b)) if Rc::ptr_eq(a, b));
                if same {
                    return Ok(o.clone());
                }
            }
        }
        let p = self.new_promise();
        self.resolve_promise(&p, v)?;
        Ok(p)
    }

    /// `Promise.resolve/reject` receiver: TypeError unless an object; `None` for the intrinsic Promise.
    fn capability_ctor(
        &mut self,
        this: &Value,
        intrinsic: &Rc<RefCell<Option<Value>>>,
    ) -> R<Option<Value>> {
        if !matches!(this, Value::Object(_)) || is_symbol_object(this) {
            return self.throw_error("TypeError", "PromiseResolve called on non-object");
        }
        let same = intrinsic
            .borrow()
            .as_ref()
            .is_some_and(|i| strict_equals(i, this));
        Ok((!same).then(|| this.clone()))
    }

    /// NewPromiseCapability(C): `(promise, resolve, reject)`.
    fn new_capability(&mut self, c: &Value) -> R<(Value, Value, Value)> {
        if !c.is_callable() {
            return self.throw_error(
                "TypeError",
                "Promise resolve or reject function is not callable",
            );
        }
        let slot: Rc<RefCell<(Value, Value)>> =
            Rc::new(RefCell::new((Value::Undefined, Value::Undefined)));
        let exec = {
            let slot = slot.clone();
            self.native(move |it, _, a| {
                let mut s = slot.borrow_mut();
                if !matches!(s.0, Value::Undefined) || !matches!(s.1, Value::Undefined) {
                    drop(s);
                    return it.throw_error(
                        "TypeError",
                        "Promise executor has already been invoked with non-undefined arguments",
                    );
                }
                *s = (arg(a, 0), arg(a, 1));
                Ok(Value::Undefined)
            })
        };
        // GetCapabilitiesExecutor functions have `length` 2 and an empty `name`
        if let Value::Object(e) = &exec {
            crate::builtin_table::set_fn_head(e, "", 2.0);
        }
        let promise = self.construct(c, &[exec])?;
        let (res, rej) = slot.borrow().clone();
        if !res.is_callable() || !rej.is_callable() {
            return self.throw_error(
                "TypeError",
                "Promise resolve or reject function is not callable",
            );
        }
        Ok((promise, res, rej))
    }

    /// Run `f` with `frame` as the current async-context frame; the previous frame is restored afterwards.
    pub(crate) fn in_frame<T>(
        &mut self,
        frame: Option<Value>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let prev = std::mem::replace(&mut self.rt.actx, frame);
        let r = f(self);
        self.rt.actx = prev;
        r
    }

    /// Runs one job. With a hook enabled, a reaction job runs as `before`/`after` of its derived promise
    /// and a thenable job as `before`/`after` of the promise it resolves (Node's shape).
    fn run_job(&mut self, job: Job) -> R<()> {
        if !self.rt.async_hooks_on {
            return self.run_job_inner(job);
        }
        let scope = match &job {
            Job::React { result, .. } => result.clone(),
            Job::Thenable { promise, .. } => Some(promise.clone()),
            Job::Call(..) => None,
        };
        let Some(p) = scope else {
            return self.run_job_inner(job);
        };
        self.hook_promise(1, &p, None);
        let r = self.run_job_inner(job);
        self.hook_promise(2, &p, None);
        r
    }

    fn run_job_inner(&mut self, job: Job) -> R<()> {
        match job {
            Job::React {
                handler,
                arg,
                ok,
                result,
            } => {
                let outcome = if handler.is_callable() {
                    self.call(&handler, &Value::Undefined, &[arg])
                } else if ok {
                    Ok(arg)
                } else {
                    Err(Ctl::Throw(arg))
                };
                match (outcome, result) {
                    (Ok(v), Some(r)) => self.resolve_promise(&r, v),
                    (Err(Ctl::Throw(e)), Some(r)) => {
                        self.reject_promise(&r, e);
                        Ok(())
                    }
                    (Err(e @ (Ctl::Unsupported(_) | Ctl::Exit(_))), _) => Err(e),
                    _ => Ok(()),
                }
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => {
                let (res, rej) = self.resolvers(&promise);
                match self.call(&then, &thenable, &[res, rej.clone()]) {
                    Err(Ctl::Throw(e)) => {
                        self.call(&rej, &Value::Undefined, &[e])?;
                        Ok(())
                    }
                    Err(e) => Err(e),
                    Ok(_) => Ok(()),
                }
            }
            Job::Call(f, args) => match self.call(&f, &Value::Undefined, &args) {
                Err(e) => self.uncaught(e),
                Ok(_) => Ok(()),
            },
        }
    }

    /// Whether this realm has jobs queued that a native continuation must run behind (its own, or those of a
    /// vm context it created).
    pub(crate) fn has_job_work(&self) -> bool {
        !self.rt.micro.borrow().is_empty()
            || !self.rt.ticks.is_empty()
            || crate::vm::owned_jobs_pending(self.realm_id)
    }

    /// The next queued promise job of this realm, run here rather than from the runtime's queue. The queue
    /// borrow ends here, before the job runs.
    fn pop_job(&self) -> Option<(Option<Value>, Job)> {
        let job = self.rt.micro.borrow_mut().pop_front();
        if job.is_some() {
            crate::host::js_job_taken(self.rt.micro.id);
        }
        job
    }

    pub(crate) fn queued_jobs(&self) -> usize {
        self.rt.micro.borrow().len()
    }

    /// Moves the jobs queued since `queued_jobs` returned `mark` to the head of the queue (their runtime
    /// entries are interchangeable, so the caller only has to move as many of those).
    pub(crate) fn promote_jobs_since(&mut self, mark: usize) {
        let mut jobs = self.rt.micro.borrow_mut();
        let new = jobs.len().saturating_sub(mark);
        jobs.rotate_right(new);
    }

    pub(crate) fn job_queue_id(&self) -> u64 {
        self.rt.micro.id
    }

    /// Runs the head job: the runtime reached this realm's entry in the shared microtask queue.
    pub(crate) fn run_queued_job(&mut self) -> R<()> {
        let job = self.rt.micro.borrow_mut().pop_front();
        if let Some((frame, job)) = job {
            self.in_frame(frame, |it| it.run_job(job))?;
            reclaim_between_jobs();
        }
        Ok(())
    }

    /// A checkpoint of the event loop (after a macrotask callback): ticks, then the runtime's microtask
    /// queue (native continuations and every realm's jobs in enqueue order), then what only this realm's
    /// local drain covers (vm contexts, a build with no runtime, unhandled rejections).
    pub(crate) fn checkpoint(&mut self) -> R<()> {
        self.drain_ticks()?;
        crate::host::native_checkpoint();
        self.run_jobs()
    }

    /// Route an exception that escaped a callback to `process.on('uncaughtException')`, if any.
    fn uncaught(&mut self, e: Ctl) -> R<()> {
        self.uncaught_from(e, "uncaughtException")
    }

    /// `uncaught`, with the `origin` the listeners are told.
    fn uncaught_from(&mut self, e: Ctl, origin: &str) -> R<()> {
        match e {
            Ctl::Throw(v) => {
                // Node: every `uncaughtExceptionMonitor` listener runs first, then the `uncaughtException` handler
                if self.listener_count("uncaughtExceptionMonitor") > 0 {
                    self.emit("uncaughtExceptionMonitor", &[v.clone(), Value::str(origin)])?;
                }
                // a capture callback takes the exception instead of the `uncaughtException` listeners
                if let Some(capture) = self.rt.capture_fn.clone() {
                    self.call(&capture, &Value::Undefined, &[v])?;
                    Ok(())
                } else if self.listener_count("uncaughtException") > 0 {
                    // a listener that throws is fatal with Node's "handler failed" status 7
                    self.emit("uncaughtException", &[v, Value::str(origin)])
                        .inspect_err(|e| {
                            if matches!(e, Ctl::Throw(_)) {
                                crate::host::UNCAUGHT_HANDLER_FAILED
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        })?;
                    Ok(())
                } else {
                    Err(Ctl::Throw(v))
                }
            }
            e => Err(e),
        }
    }

    /// `__thaw_report_uncaught(error)`: hand an error to `process.on('uncaughtException')` or rethrow it.
    pub(crate) fn report_uncaught(&mut self, v: Value) -> R<Value> {
        self.uncaught(Ctl::Throw(v)).map(|()| Value::Undefined)
    }

    /// Drain `nextTick` callbacks, then promise jobs, until both queues are empty; then report
    /// unhandled rejections (which may queue more work).
    pub fn run_jobs(&mut self) -> R<()> {
        loop {
            loop {
                self.drain_ticks()?;
                while let Some((fr, j)) = self.pop_job() {
                    self.in_frame(fr, |it| it.run_job(j))?;
                    reclaim_between_jobs();
                }
                // the contexts this realm created drain at the same checkpoint, after this realm's own queue
                if self.rt.ticks.is_empty()
                    && self.rt.micro.borrow().is_empty()
                    && !crate::vm::drain_owned_jobs(self)?
                {
                    break;
                }
            }
            let pending = std::mem::take(&mut self.rt.unhandled);
            for p in pending {
                let reason = {
                    let k = p.kind.borrow();
                    match &*k {
                        Kind::Promise(d) if !d.handled => match &d.state {
                            PState::Rejected(v) => v.clone(),
                            _ => continue,
                        },
                        _ => continue,
                    }
                };
                if self.listener_count("unhandledRejection") > 0 {
                    self.emit("unhandledRejection", &[reason, Value::Object(p)])?;
                } else if matches!(&reason, Value::Object(o) if !matches!(&*o.kind.borrow(), Kind::Closure{..}|Kind::Native(_)) && self.get(&reason, "message").is_ok_and(|m| !matches!(m, Value::Undefined)))
                {
                    self.uncaught_from(Ctl::Throw(reason), "unhandledRejection")?;
                } else {
                    let shown = self.inspect(&reason, false);
                    let e = self.make_error(
                        "Error",
                        &format!("This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason \"{shown}\"."),
                    )?;
                    if let Value::Object(o) = &e {
                        put(o, "code", Value::str("ERR_UNHANDLED_REJECTION"));
                    }
                    self.uncaught_from(Ctl::Throw(e), "unhandledRejection")?;
                }
            }
            if !self.has_job_work() {
                return Ok(());
            }
        }
    }

    /// Run promise jobs only (queued `nextTick` callbacks stay queued). A native wait uses this first, so a native
    /// continuation whose watched Promise those jobs settle runs before the ticks, as an ES module body does in Node.
    pub fn run_micro_jobs(&mut self) -> R<()> {
        loop {
            while let Some((fr, j)) = self.pop_job() {
                self.in_frame(fr, |it| it.run_job(j))?;
                reclaim_between_jobs();
            }
            if !(self.rt.micro.borrow().is_empty() && !crate::vm::drain_owned_jobs(self)?) {
                continue;
            }
            return Ok(());
        }
    }

    /// Run queued `nextTick` callbacks only (promise jobs stay queued). The routed entry drains ticks before
    /// the native promise queue, as Node does for a main's own ticks.
    pub fn drain_ticks(&mut self) -> R<()> {
        while let Some((fr, f, a)) = self.rt.ticks.pop_front() {
            if let Err(e) = self.in_frame(fr, |it| it.call(&f, &Value::Undefined, &a)) {
                self.uncaught(e)?;
            }
            reclaim_between_jobs();
        }
        Ok(())
    }

    /// Fatal exit of a routed build: queued timers, immediates and jobs are dropped (Node runs none of them
    /// after an uncaught exception).
    pub(crate) fn drop_pending_work(&mut self) {
        self.rt.timers.clear();
        self.rt.io_watches.clear();
        self.rt.immediates.clear();
        self.rt.ticks.clear();
        self.rt.micro.borrow_mut().clear();
    }

    /// Whether this realm already emitted `exit` (it runs no more work after that).
    pub(crate) fn exit_emitted(&self) -> bool {
        self.rt.exit_emitted
    }

    /// Whether this realm has a `beforeExit` or `exit` listener (the idle pass is only observable then).
    pub(crate) fn exit_listeners(&self) -> bool {
        ["beforeExit", "exit"]
            .iter()
            .any(|name| self.listener_count(name) > 0)
    }

    /// One native-continuation checkpoint (`turn_hook`), if the host installed one. The compiled runtime
    /// drains its promise jobs here, so a promise a due timer queued runs before the next due timer.
    fn turn_checkpoint(&mut self) {
        if let Some(hook) = self.turn_hook {
            hook(self);
        }
    }

    // ----- async functions / await -----

    /// Call an async closure: run its body on a coroutine up to the first `await`.
    pub(crate) fn call_async(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
    ) -> R<Value> {
        let promise = self.new_promise();
        let (co, snap) = self.new_co(f, def, scope, this, args, promise.clone(), None)?;
        self.co_wait(&co, snap)?;
        Ok(Value::Object(promise))
    }

    /// Start the coroutine thread for a closure body. On success the coroutine's context is on
    /// `cur_co` and the caller must `co_wait` (or the generator equivalent) on the result.
    /// For a generator, `scope` is the frame `make_generator` already bound (`this`/`args` are then unused).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_co(
        &mut self,
        f: &Value,
        def: &Rc<FuncDef>,
        scope: &Rc<Scope>,
        this: &Value,
        args: &[Value],
        promise: Obj,
        gen: Option<Obj>,
    ) -> R<(Rc<Co>, CoSnapshot)> {
        let (link, inside) = co::new_pair();
        let ctx = Rc::new(CoCtx {
            inside,
            agen: gen.is_some(),
            frames: RefCell::new(Vec::new()),
            host_base: Cell::new(0),
        });
        let co = Rc::new(Co {
            link,
            ctx: ctx.clone(),
            interp: self as *mut Interp,
            promise,
            gen,
            _frame: def.is_gen.then(|| scope.clone()),
        });
        // The coroutine's segment starts at its own frame. An async call's frame was pushed by the
        // caller just before (`call_as`), so the segment starts one slot below; a generator's frame is
        // pushed here, since its first `next` is no call.
        let before = self.call_frames.len();
        let own_pushed = !def.is_gen
            && self
                .call_frames
                .last()
                .is_some_and(|(d, _, _)| Rc::ptr_eq(d, def));
        ctx.host_base.set(self.frame_base);
        self.frame_base = before - usize::from(own_pushed);
        if def.is_gen {
            self.call_frames.push((def.clone(), false, None));
        }
        let ip = self as *mut Interp;
        let (f, def, scope, this, args) = (
            f.clone(),
            def.clone(),
            scope.clone(),
            this.clone(),
            args.to_vec(),
        );
        let body: co::Body = Box::new(move || {
            // SAFETY: the host thread is blocked in `co_wait` until we send a message.
            let it = unsafe { &mut *ip };
            it.configure_stack(co::STACK_BYTES);
            let r = if def.is_gen {
                // the frame was bound at the call: only the body runs here
                let caller_run = std::mem::replace(&mut it.run_id, def.src.0);
                let r = it.run_body(&def, &scope);
                it.run_id = caller_run;
                r
            } else {
                it.call_closure_sync(&f, &def, &scope, &this, &args)
            };
            // the coroutine's frames end with its body (see `new_co` for the segment base)
            it.frame_truncate(0);
            r
            // every Rc captured above is dropped when this call returns, before the hand-back
        });
        // the context is current before the body can run: it may await at once
        self.rt.cur_co.push(ctx);
        let snap = self.snapshot();
        if !co::start(&co.link, &co.ctx.inside, ip as usize, body) {
            self.rt.cur_co.pop();
            self.call_frames.truncate(before);
            self.frame_base = co.ctx.host_base.get();
            return self.throw_error("RangeError", "cannot start coroutine (thread limit)");
        }
        Ok((co, snap))
    }

    /// Host side, before control passes to a coroutine: its own frames go back on top of this stack as
    /// its segment, and the host's segment base is kept for `frames_return`.
    pub(crate) fn frames_resume(&mut self, ctx: &CoCtx) {
        ctx.host_base.set(self.frame_base);
        self.frame_base = self.call_frames.len();
        let saved = std::mem::take(&mut *ctx.frames.borrow_mut());
        self.call_frames.extend(saved);
    }

    /// Host side, once the coroutine hands control back: the host's own segment is current again.
    pub(crate) fn frames_return(&mut self, ctx: &CoCtx) {
        self.frame_base = ctx.host_base.get();
    }

    /// Coroutine side, before it suspends: its segment leaves the shared stack until its next resume.
    pub(crate) fn frames_suspend(&mut self, ctx: &CoCtx) {
        let base = self.frame_base.min(self.call_frames.len());
        *ctx.frames.borrow_mut() = self.call_frames.split_off(base);
    }

    /// Per-thread evaluator state that must follow the thread across coroutine switches.
    pub(crate) fn snapshot(&self) -> CoSnapshot {
        (self.depth, self.stack_limit, self.max_depth, self.run_id)
    }

    pub(crate) fn restore(&mut self, s: CoSnapshot) {
        (self.depth, self.stack_limit, self.max_depth, self.run_id) = s;
    }

    /// Block until the coroutine yields or finishes, then act on what it did.
    pub(crate) fn co_wait(&mut self, co: &Rc<Co>, snap: CoSnapshot) -> R<()> {
        let y = co.link.recv(self as *mut Interp as usize);
        self.frames_return(&co.ctx);
        self.restore(snap);
        self.rt.cur_co.pop();
        match y {
            Some(Yield::Await(v)) => {
                // With a hook enabled, a non-promise operand gets a throwaway promise whose trigger is the
                // async function's promise, and the continuation runs as a derived promise (as in Node).
                let (p, derived) = if self.rt.async_hooks_on {
                    let p = match v {
                        Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Promise(_)) => o,
                        other => {
                            let t = self.new_promise_child(&co.promise);
                            self.resolve_promise(&t, other)?;
                            t
                        }
                    };
                    let derived = self.new_promise_child(&p);
                    (p, Some(derived))
                } else {
                    match self.promise_resolve_value(v) {
                        Ok(p) => (p, None),
                        // an abrupt `constructor` read throws at the `await`
                        Err(Ctl::Throw(e)) => return self.co_step(co, Resume::Throw(e)),
                        Err(e) => return Err(e),
                    }
                };
                let (c1, c2) = (co.clone(), co.clone());
                let on_ful = self.native(move |it, _, a| {
                    it.co_step(&c1, Resume::Value(arg(a, 0)))?;
                    Ok(Value::Undefined)
                });
                let on_rej = self.native(move |it, _, a| {
                    it.co_step(&c2, Resume::Throw(arg(a, 0)))?;
                    Ok(Value::Undefined)
                });
                self.promise_then(&p, on_ful, on_rej, derived);
                Ok(())
            }
            Some(Yield::Yielded(v)) => self.agen_yielded(co, v),
            Some(Yield::Done(r)) if co.gen.is_some() => self.agen_done(co, r),
            Some(Yield::Done(Ok(v))) => self.resolve_promise(&co.promise, v),
            Some(Yield::Done(Err(Ctl::Throw(e)))) => {
                self.reject_promise(&co.promise, e);
                Ok(())
            }
            Some(Yield::Done(Err(other))) => Err(other),
            None => panic!("async function thread terminated unexpectedly"),
        }
    }

    pub(crate) fn co_step(&mut self, co: &Rc<Co>, resume: Resume) -> R<()> {
        assert!(
            std::ptr::eq(co.interp, self),
            "an Interp must not be moved while an async function is suspended"
        );
        self.rt.cur_co.push(co.ctx.clone());
        let snap = self.snapshot();
        self.frames_resume(&co.ctx);
        co.link.send(self as *mut Interp as usize, resume);
        self.co_wait(co, snap)
    }

    /// `await v` inside a coroutine.
    pub(crate) fn await_value(&mut self, v: Value) -> R<Value> {
        let Some(ctx) = self.rt.cur_co.last().cloned() else {
            return Err(Ctl::Unsupported("await".into()));
        };
        let snap = self.snapshot();
        // the host runs from here until it resumes us
        self.frames_suspend(&ctx);
        let msg = ctx
            .inside
            .suspend(self as *mut Interp as usize, Yield::Await(v));
        self.restore(snap);
        match msg {
            Resume::Value(v) => Ok(v),
            Resume::Throw(e) => Err(Ctl::Throw(e)),
            Resume::Return(v) => Err(Ctl::Return(v)),
        }
    }

    // ----- timers / event loop -----

    /// Ref'd timeouts/intervals and ref'd immediates of this realm (what `process.getActiveResourcesInfo` lists).
    pub(crate) fn active_timer_counts(&self) -> (usize, usize) {
        (
            self.rt.timers.iter().filter(|t| t.refd).count(),
            self.rt.immediates.iter().filter(|i| i.refd).count(),
        )
    }

    /// `setImmediate(cb, ...args)`.
    fn add_immediate(&mut self, a: &[Value]) -> R<Value> {
        let cb = arg(a, 0);
        self.need_callback(&cb)?;
        let id = next_timer_id();
        let obj = new_obj(self.rt.immediate_proto.clone(), Kind::Plain);
        put_hidden(&obj, "@@tid", Value::Number(id as f64));
        let argv = if a.len() > 1 {
            self.array(a[1..].to_vec())
        } else {
            Value::Undefined
        };
        put(&obj, "_idleNext", Value::Null);
        put(&obj, "_idlePrev", Value::Null);
        put(&obj, "_onImmediate", cb.clone());
        put(&obj, "_argv", argv);
        put(&obj, "_destroyed", Value::Bool(false));
        let async_id = self.hook_init("Immediate", &Value::Object(obj.clone()))?;
        self.rt.immediates.push(Imm {
            id,
            cb,
            args: a.get(1..).unwrap_or(&[]).to_vec(),
            obj: obj.clone(),
            refd: true,
            frame: self.rt.actx.clone(),
            async_id,
        });
        Ok(Value::Object(obj))
    }

    fn add_timer(&mut self, args: &[Value], repeat: bool) -> R<Value> {
        self.schedule_timer(args, repeat, true)
    }

    /// `instrumented` false is an internal timer (the async_hooks destroy flush) that no hook sees.
    fn schedule_timer(&mut self, args: &[Value], repeat: bool, instrumented: bool) -> R<Value> {
        let cb = arg(args, 0);
        self.need_callback(&cb)?;
        let mut delay = match arg(args, 1) {
            Value::Undefined => 1.0,
            v => self.num(&v),
        };
        if !(1.0..=TIMEOUT_MAX).contains(&delay) {
            delay = 1.0;
        }
        // Node's `insert` truncates: 1.1, 1.8 and 1 are the same list, run in creation order
        delay = delay.trunc();
        if self.rt.seq.is_multiple_of(256) && std::env::var_os("THAW_JS_TIMER_TRACE").is_some() {
            eprintln!(
                "timer-trace seq={} timers={} immediates={} cleared={}",
                self.rt.seq,
                self.rt.timers.len(),
                self.rt.immediates.len(),
                self.rt.cleared.len()
            );
        }
        self.rt.seq += 1;
        let id = next_timer_id();
        let obj = new_obj(self.rt.timeout_proto.clone(), Kind::Plain);
        put_hidden(&obj, "@@tid", Value::Number(id as f64));
        // Node's own properties. The Rust-side `Timer` is authoritative for scheduling; firing
        // reads `_onTimeout`, `_repeat` and `_idleTimeout` back.
        let args_value = if args.len() > 2 {
            self.array(args[2..].to_vec())
        } else {
            Value::Undefined
        };
        put(&obj, "_idleTimeout", Value::Number(delay));
        put(&obj, "_idlePrev", Value::Null);
        put(&obj, "_idleNext", Value::Null);
        put(&obj, "_idleStart", Value::Number(clock_ms()));
        put(&obj, "_onTimeout", cb.clone());
        put(&obj, "_timerArgs", args_value);
        put(
            &obj,
            "_repeat",
            if repeat {
                Value::Number(delay)
            } else {
                Value::Null
            },
        );
        put(&obj, "_destroyed", Value::Bool(false));
        let async_id = if instrumented {
            self.hook_init("Timeout", &Value::Object(obj.clone()))?
        } else {
            None
        };
        self.rt.timers.push(Timer {
            id,
            // the head start is for timers armed before the first loop turn only
            expiry: clock_ms() + delay - if self.rt.first_turn { 2.0 } else { 0.0 },
            seq: self.rt.seq,
            delay,
            args: args.get(2..).unwrap_or(&[]).to_vec(),
            obj: obj.clone(),
            refd: true,
            frame: self.rt.actx.clone(),
            async_id,
        });
        Ok(Value::Object(obj))
    }

    /// The realm's `__thaw_async_hook_bus` while a hook is enabled here: the one test a timer operation makes when no hook is on.
    fn timer_bus(&mut self) -> Option<Obj> {
        if !self.rt.async_hooks_on {
            return None;
        }
        match self.get(
            &Value::Object(self.global_object.clone()),
            "__thaw_async_hook_bus",
        ) {
            Ok(Value::Object(bus)) => Some(bus),
            _ => None,
        }
    }

    /// `bus.init(type, handle)` for a timer that is scheduled while a hook is enabled; returns its async id.
    fn hook_init(&mut self, kind: &str, handle: &Value) -> R<Option<f64>> {
        let Some(bus) = self.timer_bus() else {
            return Ok(None);
        };
        let init = self.get(&Value::Object(bus.clone()), "init")?;
        match self.call(
            &init,
            &Value::Object(bus),
            &[Value::str(kind), handle.clone()],
        )? {
            Value::Number(n) => Ok(Some(n)),
            _ => Ok(None),
        }
    }

    /// `bus.before` / `bus.after` for a timer that has an async id; a no-op otherwise.
    fn hook_emit(&mut self, method: &str, id: Option<f64>) -> R<()> {
        let Some(id) = id else {
            return Ok(());
        };
        let Some(bus) = self.timer_bus() else {
            return Ok(());
        };
        let f = self.get(&Value::Object(bus.clone()), method)?;
        self.call(&f, &Value::Object(bus), &[Value::Number(id)])?;
        Ok(())
    }

    /// `bus.destroy`. It only queues the id (the bus runs no user code), so its errors are not reported.
    fn hook_destroy(&mut self, id: Option<f64>) {
        let _ = self.hook_emit("destroy", id);
    }

    /// The id of a Timeout/Immediate object (what crosses the host boundary in its place).
    pub(crate) fn timer_handle_id(&mut self, v: &Value) -> Option<u64> {
        let Value::Object(o) = v else { return None };
        find_own(o, "@@tid")?;
        self.timer_id(v)
    }

    /// The live Timeout/Immediate object for `id`, or the bare id once it is gone.
    pub(crate) fn timer_object(&self, id: u64) -> Value {
        self.rt
            .timers
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.obj.clone())
            .or_else(|| {
                self.rt
                    .immediates
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.obj.clone())
            })
            .map_or(Value::Number(id as f64), Value::Object)
    }

    fn timer_id(&mut self, v: &Value) -> Option<u64> {
        match v {
            Value::Number(n) => Some(*n as u64),
            Value::Str(s) => s.parse().ok(),
            Value::Object(o) => match find_own(o, "@@tid") {
                Some((Slot::Data(Value::Number(n)), _)) => Some(n as u64),
                _ => None,
            },
            _ => None,
        }
    }

    /// Remove timer/immediate `id` here, else in the realm that owns it. Ids are unique across realms.
    pub(crate) fn clear_timer_anywhere(&mut self, id: u64, immediate: bool) {
        let found = self.remove_timer_local(id);
        if immediate {
            self.rt.cleared.push(id);
        }
        if found {
            return;
        }
        crate::host::for_other_realms(self, |other| {
            other.remove_timer_local(id);
            if immediate {
                other.rt.cleared.push(id);
            }
        });
    }

    /// Remove timer/immediate `id` from this realm's tables and destroy its async resource; false if absent.
    fn remove_timer_local(&mut self, id: u64) -> bool {
        let (obj, dead) = match self.rt.timers.iter().position(|t| t.id == id) {
            Some(i) => {
                let t = self.rt.timers.remove(i);
                (t.obj, t.async_id)
            }
            None => match self.rt.immediates.iter().position(|t| t.id == id) {
                Some(i) => {
                    let t = self.rt.immediates.remove(i);
                    (t.obj, t.async_id)
                }
                None => return false,
            },
        };
        put(&obj, "_destroyed", Value::Bool(true));
        self.hook_destroy(dead);
        true
    }

    /// ref/unref/hasRef on a Timeout/Immediate. `Some(r)` sets, `None` reads. Here first, else in the realm that owns it,
    /// else (entry already cleared or fired) the value stored on the object.
    fn set_ref(&mut self, this: &Value, refd: Option<bool>) -> bool {
        let Some(id) = self.timer_id(this) else {
            return false;
        };
        // The flag also lives on the object, so a cleared timer (no table entry) still reports it.
        if let (Some(r), Value::Object(o)) = (refd, this) {
            put_hidden(o, "@@refd", Value::Bool(r));
        }
        let mut found = self.set_ref_local(id, refd);
        if found.is_none() {
            crate::host::for_other_realms(self, |other| {
                if let Some(r) = other.set_ref_local(id, refd) {
                    found = Some(r);
                }
            });
        }
        found.unwrap_or_else(|| self.stored_ref(this))
    }

    /// Ref state of a timer whose table entry is gone: the last `ref`/`unref` value, else Node's default
    /// (Timeout/Interval true; Immediate false, as Node reports for a cleared or fired one).
    fn stored_ref(&self, this: &Value) -> bool {
        let Value::Object(o) = this else {
            return false;
        };
        match find_own(o, "@@refd") {
            Some((Slot::Data(Value::Bool(b)), _)) => b,
            _ => {
                let proto = o.proto.borrow().clone();
                matches!((proto, &self.rt.timeout_proto), (Some(p), Some(t)) if Rc::ptr_eq(&p, t))
            }
        }
    }

    /// `None` when `id` is not in this realm's tables.
    fn set_ref_local(&mut self, id: u64, refd: Option<bool>) -> Option<bool> {
        if let Some(t) = self.rt.timers.iter_mut().find(|t| t.id == id) {
            if let Some(r) = refd {
                t.refd = r;
            }
            return Some(t.refd);
        }
        let t = self.rt.immediates.iter_mut().find(|t| t.id == id)?;
        if let Some(r) = refd {
            t.refd = r;
        }
        Some(t.refd)
    }

    /// `Timeout.refresh`: restart the delay, in the owning realm (using its clock).
    fn refresh_timer(&mut self, id: u64) {
        let now = clock_ms();
        if let Some(t) = self.rt.timers.iter_mut().find(|t| t.id == id) {
            t.expiry = now + t.delay;
            return;
        }
        crate::host::for_other_realms(self, |other| {
            let now = clock_ms();
            if let Some(t) = other.rt.timers.iter_mut().find(|t| t.id == id) {
                t.expiry = now + t.delay;
            }
        });
    }

    /// A timer is due or an immediate is queued, ref'd or not.
    pub(crate) fn has_due_callbacks(&self) -> bool {
        let now = clock_ms();
        !self.rt.immediates.is_empty() || self.rt.timers.iter().any(|t| t.expiry <= now)
    }

    fn run_timers(&mut self) -> R<()> {
        loop {
            let now = self.rt.now;
            let next = self
                .rt
                .timers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.expiry <= now)
                .min_by(|(_, a), (_, b)| {
                    a.expiry
                        .partial_cmp(&b.expiry)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(a.seq.cmp(&b.seq))
                })
                .map(|(i, _)| i);
            let Some(i) = next else { return Ok(()) };
            let (id, args, obj, frame, async_id) = {
                let t = &mut self.rt.timers[i];
                t.expiry = f64::INFINITY; // parked while its callback runs (`refresh` un-parks it)
                (
                    t.id,
                    t.args.clone(),
                    t.obj.clone(),
                    t.frame.clone(),
                    t.async_id,
                )
            };
            let this = Value::Object(obj.clone());
            // Node calls whatever `_onTimeout` holds now, and drops a timer whose callback was nulled
            let cb = self.get(&this, "_onTimeout")?;
            if !cb.is_callable() {
                self.remove_timer_local(id);
                self.checkpoint()?;
                continue;
            }
            // a repeat restarts from the clock read before its callback runs (as Node does)
            let start = clock_ms();
            self.hook_emit("before", async_id)?;
            let r = self.in_frame(frame, |it| it.call(&cb, &this, &args));
            self.hook_emit("after", async_id)?;
            if let Err(e) = r {
                self.uncaught(e)?;
            }
            // `_repeat` and `_idleTimeout` are read after the callback: it may turn a timeout into an interval or stop one
            let repeat = self.get(&this, "_repeat")?;
            let repeat = repeat.truthy()
                && !matches!(self.get(&this, "_idleTimeout")?, Value::Number(n) if n == -1.0);
            let interval = if repeat {
                let v = self.get(&this, "_repeat")?;
                Some(self.num(&v).trunc().max(1.0))
            } else {
                None
            };
            self.rt.seq += 1;
            let seq = self.rt.seq;
            // gone from the table: the callback cleared it
            if let Some(t) = self.rt.timers.iter_mut().find(|t| t.id == id) {
                if let Some(delay) = interval {
                    t.delay = delay;
                    t.expiry = start + delay;
                    t.seq = seq;
                } else if !t.expiry.is_finite() {
                    // not refreshed by its own callback
                    self.remove_timer_local(id);
                }
            }
            self.checkpoint()?;
            if self.rt.native_checkpoint {
                crate::host::native_checkpoint();
            }
            self.turn_checkpoint();
        }
    }

    /// Watch `fd` for readability: `cb` runs once, from the loop, when it is readable (or closed/invalid).
    pub(crate) fn io_watch_add(&mut self, fd: i32, cb: Value, refd: bool) -> u64 {
        let id = next_timer_id();
        self.rt.io_watches.push(IoWatch { id, fd, cb, refd });
        id
    }

    pub(crate) fn io_watch_remove(&mut self, id: u64) {
        self.rt.io_watches.retain(|w| w.id != id);
    }

    pub(crate) fn io_watch_ref(&mut self, id: u64, refd: bool) {
        if let Some(w) = self.rt.io_watches.iter_mut().find(|w| w.id == id) {
            w.refd = refd;
        }
    }

    /// Wait up to `d` for the loop's next wake-up: a plain sleep, or a `poll` on the watched fds when there are any.
    fn io_idle(&mut self, d: Duration) -> R<()> {
        if self.rt.io_watches.is_empty() {
            loop_idle_sleep(d);
            return Ok(());
        }
        let ms = d.as_secs_f64() * 1000.0;
        self.io_poll(ms.ceil().max(1.0) as i32)
    }

    /// `poll` the watched fds for up to `timeout_ms` and run the callbacks of the ready ones.
    #[cfg(unix)]
    fn io_poll(&mut self, timeout_ms: i32) -> R<()> {
        if self.rt.io_watches.is_empty() {
            return Ok(());
        }
        let mut fds: Vec<libc::pollfd> = self
            .rt
            .io_watches
            .iter()
            .map(|w| libc::pollfd {
                fd: w.fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        let started = Instant::now();
        // SAFETY: `fds` is a live, correctly sized array of pollfd.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout_ms) };
        if timeout_ms > 0 {
            mark_loop_started();
            LOOP_IDLE.with(|i| i.set(i.get() + started.elapsed()));
        }
        if ready <= 0 {
            return Ok(());
        }
        let ids: Vec<u64> = self
            .rt
            .io_watches
            .iter()
            .zip(fds.iter())
            .filter(|(_, p)| p.revents != 0)
            .map(|(w, _)| w.id)
            .collect();
        for id in ids {
            let Some(pos) = self.rt.io_watches.iter().position(|w| w.id == id) else {
                continue;
            };
            let watch = self.rt.io_watches.remove(pos);
            if let Err(e) = self.call(&watch.cb, &Value::Undefined, &[]) {
                self.uncaught(e)?;
            }
            self.checkpoint()?;
            if self.rt.native_checkpoint {
                crate::host::native_checkpoint();
            }
            self.turn_checkpoint();
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn io_poll(&mut self, timeout_ms: i32) -> R<()> {
        if timeout_ms > 0 {
            loop_idle_sleep(Duration::from_millis(timeout_ms as u64));
        }
        Ok(())
    }

    fn run_immediates(&mut self) -> R<()> {
        let batch = std::mem::take(&mut self.rt.immediates);
        for im in batch {
            // a clearImmediate from an earlier callback of this batch removes later ones (their destroy is emitted here)
            put(&im.obj, "_destroyed", Value::Bool(true));
            if self.rt.cleared.contains(&im.id) {
                self.hook_destroy(im.async_id);
                continue;
            }
            self.hook_emit("before", im.async_id)?;
            let r = self.in_frame(im.frame.clone(), |it| {
                it.call(&im.cb, &Value::Object(im.obj.clone()), &im.args)
            });
            self.hook_emit("after", im.async_id)?;
            self.hook_destroy(im.async_id);
            if let Err(e) = r {
                self.uncaught(e)?;
            }
            self.checkpoint()?;
            self.turn_checkpoint();
        }
        self.rt.cleared.clear();
        Ok(())
    }

    /// Drive jobs, timers and immediates until the promise `v` settles or no work remains; a
    /// non-promise settles at once. Does not emit `beforeExit`/`exit`.
    pub fn await_settled(&mut self, v: &Value) -> R<Option<Result<Value, Value>>> {
        if !self.is_promise(v) {
            return Ok(Some(Ok(v.clone())));
        }
        self.mark_handled(v);
        mark_loop_started();
        loop {
            self.run_jobs()?;
            if let Some(state) = self.promise_state(v) {
                return Ok(Some(state));
            }
            // a compiled native server in this process answers through the same poll and drain as the terminal loop
            let served = crate::host::drain_native_continuations(self);
            // another realm's loop (a socket or timer it owns) may be what settles this promise
            let others = crate::host::drive_other_realms_once(self as *const Interp);
            if self.promise_state(v).is_some() {
                continue;
            }
            if !self.loop_alive() && !crate::host::native_servers_live() && !others {
                return Ok(None);
            }
            self.rt.first_turn = false;
            self.rt.now = clock_ms();
            self.run_timers()?;
            // the loop's own platform poll: a worker's exit (or child/zlib result) settles promises too
            self.poll_platform_events()?;
            if !self.rt.immediates.is_empty() {
                self.run_immediates()?;
                continue;
            }
            // a timer or event just settled the promise: do not sleep toward the next unrelated timer
            if served || self.promise_state(v).is_some() {
                continue;
            }
            if let Some(next) = self
                .rt
                .timers
                .iter()
                .map(|t| t.expiry)
                .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            {
                let mut wait = next - clock_ms();
                // a live platform source is polled every 2 ms, not only at the next timer
                if self.platform_events_live() {
                    wait = wait.min(2.0);
                }
                if wait > 0.0 {
                    self.io_idle(Duration::from_secs_f64(wait / 1000.0))?;
                }
            } else if self.platform_events_live() {
                // nothing timed to wait for, but a platform event will arrive: poll again shortly
                self.io_idle(Duration::from_millis(2))?;
            } else if self.rt.io_watches.iter().any(|w| w.refd) {
                self.io_idle(Duration::from_millis(50))?;
            }
        }
    }

    /// One non-blocking turn of this realm's loop (jobs, platform events, due timers, immediates), for a realm
    /// driven from another realm's nested wait (`host::drive_other_realms_once`).
    pub(crate) fn drive_once(&mut self) -> R<()> {
        // Promise jobs and the native continuations they release run before any pending nextTick (Node: the
        // microtask queue, shared with the compiled code's promises, drains before the tick queue).
        loop {
            crate::host::native_checkpoint();
            self.run_micro_jobs()?;
            if self.rt.micro.borrow().is_empty() {
                break;
            }
        }
        self.checkpoint()?;
        self.rt.first_turn = false;
        self.rt.now = clock_ms();
        self.poll_platform_events()?;
        self.rt.native_checkpoint = true;
        let timers = self.run_timers();
        self.rt.native_checkpoint = false;
        timers?;
        if !self.rt.immediates.is_empty() {
            self.run_immediates()?;
        }
        self.checkpoint()
    }

    /// An uncaught error from a callback run by `drive_once`: exit code 1 and `exit`, as `fatal` does.
    pub(crate) fn report_nested_fatal(&mut self, e: Ctl) -> R<i32> {
        self.fatal(e)
    }

    /// Referenced timers/immediates or queued jobs remain.
    pub fn work_pending(&self) -> bool {
        // `unhandled`: a rejection settled from outside a job (a bridged native Promise) has no job to report it
        self.loop_alive()
            || self.has_job_work()
            || !self.rt.unhandled.is_empty()
            || !self.rt.held_rejections.is_empty()
    }

    fn report_held_rejections(&mut self) -> R<()> {
        self.rt.unhandled.append(&mut self.rt.held_rejections);
        // the loop may start with the microtask queue still busy (an async main resolved mid-queue): drain it
        // first, so its ticks wait until it is empty
        crate::host::native_checkpoint();
        self.run_jobs()
    }

    fn loop_alive(&self) -> bool {
        // a native-called callback threw: the compiled program's terminal checkpoint reports it and exits
        if crate::host::native_callback_failed() {
            return false;
        }
        // a parked (firing) timer does not keep a nested loop inside its own callback alive
        self.rt
            .timers
            .iter()
            .any(|t| t.refd && t.expiry.is_finite())
            || self.rt.io_watches.iter().any(|w| w.refd)
            || self.rt.immediates.iter().any(|i| i.refd)
            || crate::child::active()
            || crate::zlib::active_for(self.realm_id)
            || crate::worker::active(self)
            || self.stdin_live()
            || self.ipc_live()
            || crate::napi_bridge::pending()
            || crate::host::native_bridge_live()
            || crate::atomics::delivery_pending(self.realm_id)
            || crate::vm::owned_jobs_pending(self.realm_id)
    }

    /// This realm reads `process.stdin` and the reader is still open and referenced.
    fn stdin_live(&self) -> bool {
        self.rt.stdin_started && crate::sysio::stdin_active()
    }

    /// A platform source the loop must poll: while one is live, a sleep toward a timer wakes every 2 ms, and with no
    /// timer the loop ticks every 2 ms. Shared by `run_event_loop` and `await_settled`.
    fn platform_events_live(&self) -> bool {
        crate::child::active()
            || crate::zlib::active_for(self.realm_id)
            || crate::worker::active(self)
            || self.stdin_live()
            || self.ipc_live()
            || self.interrupt.is_some()
            || crate::host::native_servers_live()
            || crate::atomics::async_pending()
            || crate::napi_bridge::pending()
            || crate::host::native_bridge_live()
    }

    /// Call the shim-installed `globalThis.__thaw_poll_platform_events` (async zlib jobs, child process output and exits),
    /// then hand pending worker events to `globalThis.__thaw_worker_dispatch`.
    fn poll_platform_events(&mut self) -> R<()> {
        if crate::host::native_bridge_live() {
            crate::host::drain_native();
        }
        crate::napi_bridge::poll();
        self.io_poll(0)?;
        self.poll_process_signals()?;
        let g = Value::Object(self.global_object.clone());
        let f = self.get(&g, "__thaw_poll_platform_events")?;
        if matches!(f, Value::Object(_)) {
            self.call(&f, &g, &[])?;
            self.checkpoint()?;
        } else if crate::child::active() {
            // ponytail: this realm has no child_process hook (a call made through another package, e.g.
            // promisify(execFile)); the realm that owns the shim's `children` map drains the thread-wide table.
            // Ceiling: two realms each running their own shim can drain each other's events; upgrade = per-handle owner.
            let mut failed = None;
            crate::host::for_other_realms(self, |other| {
                if failed.is_some() {
                    return;
                }
                let og = Value::Object(other.global_object.clone());
                match other.get(&og, "__thaw_poll_platform_events") {
                    Ok(h @ Value::Object(_)) => {
                        if let Err(e) = other.call(&h, &og, &[]).and_then(|_| other.checkpoint()) {
                            failed = Some(e);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => failed = Some(e),
                }
            });
            if let Some(e) = failed {
                return Err(e);
            }
        }
        let events = crate::worker::poll(self);
        if events != "[]" {
            let f = self.get(&g, "__thaw_worker_dispatch")?;
            if matches!(f, Value::Object(_)) {
                self.call(&f, &g, &[Value::str(&events)])?;
                self.checkpoint()?;
            }
        }
        // Atomics.waitAsync waiters that a notify took since the last poll settle here, a loop turn after the notify
        let done = crate::atomics::poll_async(self);
        if done != "[]" {
            let f = self.get(&g, "__thaw_waitasync_dispatch")?;
            if matches!(f, Value::Object(_)) {
                self.call(&f, &g, &[Value::str(&done)])?;
                self.checkpoint()?;
            }
        }
        if self.rt.stdin_started {
            let events = crate::sysio::poll_stdin();
            if events != "[]" {
                let f = self.get(&g, "__thaw_stdin_dispatch")?;
                if matches!(f, Value::Object(_)) {
                    self.call(&f, &g, &[Value::str(&events)])?;
                    self.checkpoint()?;
                }
            }
        }
        self.poll_ipc()?;
        Ok(())
    }

    fn loop_inner(&mut self) -> R<()> {
        mark_loop_started();
        let depth = LoopDepth::enter();
        self.report_held_rejections()?;
        crate::worker::set_winding(self, false);
        let mut first = true;
        while self.loop_alive() || std::mem::take(&mut self.unrefed_turn) {
            self.rt.unhandled.append(&mut self.rt.held_rejections);
            crate::napi_weak::drain();
            if crate::gc_registry::due() {
                self.gc_safe_point();
            }
            // Reclaim per-turn garbage, as the retired-engine loop does at its turn boundary. Only the outermost loop does:
            // a nested loop runs inside a native callback whose frame may hold arena pointers no root covers.
            if depth.outermost {
                thaw_arena::thaw_arena_reset_if_grown();
            }
            self.check_interrupt()?;
            // ponytail: wall-clock slice, taken only at an iteration boundary so timer/immediate order within this
            // realm is unchanged. Upgrade: yield on a blocking native call too.
            if !std::mem::replace(&mut first, false) {
                if let Some(end) = self.slice_end {
                    if Instant::now() >= end && crate::host::other_packages_have_work() {
                        self.yielded = true;
                        return Ok(());
                    }
                }
            }
            self.rt.first_turn = false;
            self.rt.now = clock_ms();
            self.poll_platform_events()?;
            self.run_timers()?;
            // the compiled host's native continuations: a timer just resolved a native Promise they wait on
            if let Some(hook) = self.turn_hook {
                let ran = hook(self);
                // the hook reported a fatal failure (an unhandled native rejection): leave the loop at once,
                // before another timer can run; the host re-reads the failure and ends the process
                if self.yielded {
                    return Ok(());
                }
                if ran {
                    continue;
                }
            }
            if !self.rt.immediates.is_empty() {
                self.run_immediates()?;
                continue;
            }
            if !self.loop_alive() {
                break;
            }
            if let Some(next) = self
                .rt
                .timers
                .iter()
                .map(|t| t.expiry)
                .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            {
                let mut wait = next - clock_ms();
                // a worker wakes every 2ms so a terminate() is seen even while a timer is pending
                if self.platform_events_live() {
                    wait = wait.min(2.0);
                }
                if self.slice_end.is_some() && crate::host::other_packages_have_work() {
                    wait = wait.min(2.0);
                }
                if wait > 0.0 {
                    self.io_idle(Duration::from_secs_f64(wait / 1000.0))?;
                }
            } else if self.platform_events_live() {
                self.io_idle(Duration::from_millis(2))?;
            } else if self.rt.io_watches.iter().any(|w| w.refd) {
                self.io_idle(Duration::from_millis(50))?;
            }
        }
        crate::worker::set_winding(self, true);
        // held by the last turn's callbacks
        self.report_held_rejections()?;
        Ok(())
    }

    /// Run the event loop until no referenced timer/immediate remains, emitting `beforeExit` and
    /// `exit`. Returns the process exit code; an uncaught exception comes back as `Err`.
    pub fn run_event_loop(&mut self) -> R<i32> {
        // an exited realm runs nothing more (a routed build calls the loop once per terminal pass)
        if self.rt.exit_emitted {
            return Ok(self.exit_code());
        }
        let mut code = None;
        loop {
            match self.loop_inner() {
                Ok(()) => {
                    if self.yielded {
                        return Ok(0); // slice ended: not idle, so no beforeExit/exit; the host re-enters and reads `yielded`
                    }
                }
                Err(Ctl::Exit(c)) => {
                    code = Some(c);
                    break;
                }
                Err(e) => return self.fatal(e),
            }
            let before = self.exit_code();
            let before_exit = crate::process_members::run_finalizers(self, "beforeExit")
                .and_then(|()| self.emit("beforeExit", &[Value::Number(before as f64)]));
            match before_exit {
                Ok(_) => {}
                Err(Ctl::Exit(c)) => {
                    code = Some(c);
                    break;
                }
                Err(e) => return Err(e),
            }
            if !self.has_job_work() && !self.loop_alive() {
                break;
            }
        }
        let code = code.unwrap_or_else(|| self.exit_code());
        self.set_exit_code(Some(code as f64));
        self.emit_exit_event(code)?;
        crate::mem_trace::mem_trace_report("exit");
        Ok(self.exit_code())
    }

    /// `run_event_loop` without `beforeExit`/`exit`: a routed build's pass runs the loop and leaves the exit
    /// events to its idle pass, which runs once no native watch or server is left. A fatal error still emits
    /// `exit` with code 1, as `run_event_loop` does.
    pub(crate) fn run_loop_only(&mut self) -> R<i32> {
        match self.loop_inner() {
            Ok(()) => Ok(0),
            Err(Ctl::Exit(c)) => {
                self.set_exit_code(Some(c as f64));
                Ok(c)
            }
            Err(e) => self.fatal(e),
        }
    }

    /// Emits `exit` with `code` unless this realm already did.
    fn emit_exit_event(&mut self, code: i32) -> R<()> {
        if std::mem::replace(&mut self.rt.exit_emitted, true) {
            return Ok(());
        }
        if self.rt.async_hooks_on {
            self.hook_promise_raw(4, Value::Undefined, Value::Undefined);
        }
        self.rt.exiting = true;
        let exit = crate::process_members::run_finalizers(self, "exit")
            .and_then(|()| self.emit("exit", &[Value::Number(code as f64)]));
        match exit {
            Ok(_) | Err(Ctl::Exit(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Emits `exit` for a process ending with `code` from the host (`process.exit` in another realm, or a
    /// terminal exit). Listeners may still change `process.exitCode`; the host reads it after this.
    pub(crate) fn emit_exit_once(&mut self, code: i32) {
        let _ = self.emit_exit_event(code);
    }

    /// Leaves the pending or rejected promise `v` unobserved, so a rejection nobody handles is still reported.
    pub(crate) fn watch_rejection(&mut self, v: &Value) {
        let Value::Object(o) = v else { return };
        let rejected = match &mut *o.kind.borrow_mut() {
            Kind::Promise(d) => {
                d.handled = false;
                matches!(d.state, PState::Rejected(_))
            }
            _ => false,
        };
        if rejected {
            self.rt.held_rejections.push(o.clone());
        }
    }

    /// Mark a promise as observed by the embedder (no unhandled-rejection report).
    pub fn mark_handled(&self, v: &Value) {
        if let Value::Object(o) = v {
            if let Kind::Promise(d) = &mut *o.kind.borrow_mut() {
                d.handled = true;
            }
        }
    }

    pub fn is_promise(&self, v: &Value) -> bool {
        matches!(v, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Promise(_)))
    }

    /// `Some(Ok(value))` / `Some(Err(reason))` once settled, `None` while pending.
    pub fn promise_state(&self, v: &Value) -> Option<Result<Value, Value>> {
        let Value::Object(o) = v else { return None };
        let k = o.kind.borrow();
        let Kind::Promise(d) = &*k else { return None };
        match &d.state {
            PState::Pending => None,
            PState::Fulfilled(v) => Some(Ok(v.clone())),
            PState::Rejected(v) => Some(Err(v.clone())),
        }
    }

    fn exit_code(&self) -> i32 {
        self.rt.shared.exit_code.get().map_or(0, |n| n as i32)
    }

    /// Run a script as a program: evaluate it, then run the event loop. Returns the exit code.
    pub fn run_main(&mut self, source: &str) -> R<i32> {
        let ran = self.run_main_source(source);
        self.finish_main(ran)
    }

    /// Run a file as the main CommonJS module (`require`, relative paths, JSON, index files), then
    /// the event loop. Returns the exit code.
    pub fn run_main_file(&mut self, path: &str) -> R<i32> {
        let mut quoted = String::new();
        crate::builtins::json_quote(path, &mut quoted);
        let ran = self.run(&format!("globalThis.__thaw_run_main_file({quoted})"));
        self.finish_main(ran)
    }

    fn finish_main(&mut self, ran: R<Value>) -> R<i32> {
        match ran {
            Ok(_) => self.run_event_loop(),
            Err(Ctl::Exit(c)) => {
                self.set_exit_code(Some(c as f64));
                self.emit_exit_event(c)?;
                Ok(self.exit_code())
            }
            Err(e) => self.fatal(e),
        }
    }

    /// An uncaught exception: `exit` listeners still run, with code 1.
    fn fatal(&mut self, e: Ctl) -> R<i32> {
        self.set_exit_code(Some(1.0));
        let _ = self.emit_exit_event(1);
        Err(e)
    }

    /// Print console output as it happens (a `node`-like standalone run) instead of buffering it.
    pub fn set_stream(&mut self, on: bool) {
        self.rt.stream = on;
    }

    /// Flush a trailing partial `process.stdout.write` line.
    pub fn flush_partial(&mut self) {
        let rest = std::mem::take(&mut self.rt.partial);
        if rest.is_empty() {
            return;
        }
        if self.rt.stream {
            if !crate::worker::capture_line(self, 1, &rest) {
                // flushed at once: a partial line would stay in Rust's stdout buffer past the C `main` exit
                self.write_fd(false, rest.as_bytes());
            }
        } else {
            self.out.push(rest);
        }
    }

    // ----- process events -----

    /// Listeners `name` has on `process` in this realm: a function is one, an array is its length.
    pub(crate) fn listener_count(&self, name: &str) -> usize {
        let Some(p) = &self.rt.process else {
            return 0;
        };
        let Some(events) = crate::process_events::own_events(p) else {
            return 0;
        };
        match crate::process_events::own_value(&events, name) {
            Some(v) if v.is_callable() => 1,
            Some(Value::Object(o)) if matches!(&*o.kind.borrow(), Kind::Array(_)) => {
                let dense = match &*o.kind.borrow() {
                    Kind::Array(items) => items.len(),
                    _ => 0,
                };
                crate::array_length(&o, dense) as usize
            }
            Some(v) => self.array_items(&v).len(),
            None => 0,
        }
    }

    /// Whether `process.on(name)` has a listener in this realm.
    pub(crate) fn has_process_listeners(&self, name: &str) -> bool {
        self.listener_count(name) > 0
    }

    /// `process.emit(name, ...args)`, looked up through the property chain as Node's internals do.
    pub(crate) fn emit(&mut self, name: &str, args: &[Value]) -> R<bool> {
        let Some(p) = self.rt.process.clone() else {
            return Ok(false);
        };
        let this = Value::Object(p);
        let emit = self.get(&this, "emit")?;
        let mut argv = vec![Value::str(name)];
        argv.extend_from_slice(args);
        Ok(matches!(self.call(&emit, &this, &argv)?, Value::Bool(true)))
    }

    // ----- installation -----

    pub(crate) fn install_eventloop(&mut self) {
        let g = self.global.clone();
        self.rt.now = clock_ms();
        self.rt.first_turn = true;
        let promise_proto = self.plain();
        self.rt.promise_proto = Some(promise_proto.clone());

        // ----- Promise -----
        let intrinsic: Rc<RefCell<Option<Value>>> = Rc::default();
        let ctor = self.native(|it, this, args| {
            if !std::mem::take(&mut it.rt.constructing) {
                return it.throw_error(
                    "TypeError",
                    "Promise constructor cannot be invoked without 'new'",
                );
            }
            let exec = arg(args, 0);
            if !exec.is_callable() {
                let shown = it.inspect(&exec, false);
                return it.throw_error(
                    "TypeError",
                    &format!("Promise resolver {shown} is not a function"),
                );
            }
            let mut p = it.new_promise();
            // `class X extends Promise`: super() hands in the pre-allocated instance; settle that object, not a
            // copy (the executor's resolve functions must reach what `new X` returns)
            if let Value::Object(t) = this {
                let mut proto = t.proto.borrow().clone();
                let mut is_promise = false;
                while let Some(o) = proto {
                    if it
                        .rt
                        .promise_proto
                        .as_ref()
                        .is_some_and(|pp| Rc::ptr_eq(pp, &o))
                    {
                        is_promise = true;
                        break;
                    }
                    proto = o.proto.borrow().clone();
                }
                if is_promise && matches!(&*t.kind.borrow(), Kind::Plain) {
                    let k = std::mem::replace(&mut *p.kind.borrow_mut(), Kind::Plain);
                    *t.kind.borrow_mut() = k;
                    p = t.clone();
                }
            }
            let (res, rej) = it.resolvers(&p);
            match it.call(&exec, &Value::Undefined, &[res, rej.clone()]) {
                Err(Ctl::Throw(e)) => {
                    it.call(&rej, &Value::Undefined, &[e])?;
                }
                Err(e) => return Err(e),
                Ok(_) => {}
            }
            Ok(Value::Object(p))
        });
        *intrinsic.borrow_mut() = Some(ctor.clone());
        if let Value::Object(c) = &ctor {
            put_hidden(c, "prototype", Value::Object(promise_proto.clone()));
            put_hidden(&promise_proto, "constructor", ctor.clone());
            put_hidden(c, "name", Value::str("Promise"));
            self.set_native(c, "resolve", {
                let intrinsic = intrinsic.clone();
                move |it, this, a| {
                    let x = arg(a, 0);
                    match it.capability_ctor(this, &intrinsic)? {
                        None => Ok(Value::Object(it.promise_resolve_value(x)?)),
                        Some(c) => {
                            if matches!(&x, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Promise(_)))
                                && strict_equals(&it.get(&x, "constructor")?, &c)
                            {
                                return Ok(x);
                            }
                            let (promise, resolve, _) = it.new_capability(&c)?;
                            it.call(&resolve, &Value::Undefined, &[x])?;
                            Ok(promise)
                        }
                    }
                }
            });
            self.set_native(c, "reject", move |it, this, a| {
                match it.capability_ctor(this, &intrinsic)? {
                    None => {
                        let p = it.new_promise();
                        it.reject_promise(&p, arg(a, 0));
                        Ok(Value::Object(p))
                    }
                    Some(c) => {
                        let (promise, _, reject) = it.new_capability(&c)?;
                        it.call(&reject, &Value::Undefined, &[arg(a, 0)])?;
                        Ok(promise)
                    }
                }
            });
        }
        self.set_native(&promise_proto, "then", |it, this, a| {
            let Value::Object(p) = this else {
                return it.throw_error(
                    "TypeError",
                    "Method Promise.prototype.then called on incompatible receiver",
                );
            };
            if !matches!(&*p.kind.borrow(), Kind::Promise(_)) {
                return it.throw_error(
                    "TypeError",
                    "Method Promise.prototype.then called on incompatible receiver",
                );
            }
            // SpeciesConstructor(promise, %Promise%): `constructor`, then its @@species; anything but the
            // intrinsic goes through the self-hosted capability path (`__thaw_pthen`)
            let c = it.get(this, "constructor")?;
            if !matches!(c, Value::Undefined) {
                if !matches!(c, Value::Object(_)) {
                    return it.throw_error("TypeError", "The .constructor property is not an object");
                }
                let key = it.well_known_key("species");
                let sp = it.get(&c, &key)?;
                let intrinsic = matches!((&sp, it.rt.promise_ctor.as_ref()), (Value::Object(a), Some(b)) if Rc::ptr_eq(a, b));
                if !intrinsic && !matches!(sp, Value::Undefined | Value::Null) {
                    if !sp.is_constructor() {
                        return it.throw_error(
                            "TypeError",
                            "object.constructor[Symbol.species] is not a constructor",
                        );
                    }
                    // a realm without the self-hosted helper (a vm context) keeps the default path
                    let helper = it
                        .lookup(&it.global.clone(), "__thaw_pthen")
                        .unwrap_or(Value::Undefined);
                    if helper.is_callable() {
                        return it.call(
                            &helper,
                            &Value::Undefined,
                            &[this.clone(), sp, arg(a, 0), arg(a, 1)],
                        );
                    }
                }
            }
            let result = it.new_promise_child(p);
            let pick = |v: Value| if v.is_callable() { v } else { Value::Undefined };
            it.promise_then(p, pick(arg(a, 0)), pick(arg(a, 1)), Some(result.clone()));
            Ok(Value::Object(result))
        });
        // the species-free reaction registration the self-hosted `then` path uses
        let raw_then = self.native(|it, this, a| {
            let Value::Object(p) = this else {
                return it.throw_error(
                    "TypeError",
                    "Method Promise.prototype.then called on incompatible receiver",
                );
            };
            let result = it.new_promise_child(p);
            let pick = |v: Value| if v.is_callable() { v } else { Value::Undefined };
            it.promise_then(p, pick(arg(a, 0)), pick(arg(a, 1)), Some(result.clone()));
            Ok(Value::Object(result))
        });
        g.declare("__thaw_rawthen", raw_then, true);
        if let Value::Object(c) = &ctor {
            self.rt.promise_ctor = Some(c.clone());
        }
        g.declare("Promise", ctor, true);

        // ----- timers -----
        let timeout_proto = self.plain();
        let immediate_proto = self.plain();
        self.rt.timeout_proto = Some(timeout_proto.clone());
        self.rt.immediate_proto = Some(immediate_proto.clone());
        for (proto, class) in [(&timeout_proto, "Timeout"), (&immediate_proto, "Immediate")] {
            let ctor = self.native(|_, _, _| Ok(Value::Undefined));
            if let Value::Object(c) = &ctor {
                put_hidden(c, "prototype", Value::Object(proto.clone()));
                put_hidden(c, "name", Value::str(class));
            }
            put_hidden(proto, "constructor", ctor);
        }
        for proto in [&timeout_proto, &immediate_proto] {
            self.set_native(proto, "ref", |it, this, _| {
                it.set_ref(this, Some(true));
                Ok(this.clone())
            });
            self.set_native(proto, "unref", |it, this, _| {
                it.set_ref(this, Some(false));
                Ok(this.clone())
            });
            self.set_native(proto, "hasRef", |it, this, _| {
                Ok(Value::Bool(it.set_ref(this, None)))
            });
        }
        // Node: a Timeout/Interval converts to its numeric id (`+t`, `${t}`, `'a' + t`), and
        // `[Symbol.dispose]` clears it. Immediates have no toPrimitive; both classes get dispose.
        let to_prim = self.well_known_key("toPrimitive");
        let dispose = self.well_known_key("dispose");
        let tp = self.native(|it, this, _| {
            Ok(it
                .timer_id(this)
                .map_or(Value::Undefined, |id| Value::Number(id as f64)))
        });
        put_hidden(&timeout_proto, &to_prim, tp);
        for (proto, immediate) in [(&timeout_proto, false), (&immediate_proto, true)] {
            let d = self.native(move |it, this, _| {
                if let Some(id) = it.timer_id(this) {
                    it.clear_timer_anywhere(id, immediate);
                }
                Ok(Value::Undefined)
            });
            put_hidden(proto, &dispose, d);
        }
        self.set_native(&timeout_proto, "refresh", |it, this, _| {
            if let Some(id) = it.timer_id(this) {
                it.refresh_timer(id);
            }
            Ok(this.clone())
        });
        self.set_native(&timeout_proto, "close", |it, this, _| {
            if let Some(id) = it.timer_id(this) {
                it.clear_timer_anywhere(id, false);
            }
            Ok(this.clone())
        });
        for (name, repeat) in [("setTimeout", false), ("setInterval", true)] {
            let f = self.native(move |it, _, a| it.add_timer(a, repeat));
            g.declare(name, f, true);
        }
        for name in ["clearTimeout", "clearInterval"] {
            let f = self.native(|it, _, a| {
                if let Some(id) = it.timer_id(&arg(a, 0)) {
                    it.clear_timer_anywhere(id, false);
                }
                Ok(Value::Undefined)
            });
            g.declare(name, f, true);
        }
        let f = self.native(|it, _, a| it.add_immediate(a));
        g.declare("setImmediate", f, true);
        // Internal timer for async_hooks' deferred destroy: never reported to a hook.
        let f = self.native(|it, _, a| it.schedule_timer(a, false, false));
        g.declare("__thaw_set_timeout_internal", f, true);
        // Set by async_hooks when a hook is enabled or the last one is disabled in this realm.
        let f = self.native(|it, _, a| {
            let on = matches!(arg(a, 0), Value::Bool(true));
            it.rt.async_hooks_on = on;
            crate::host::native_async_hooks_set(it as *mut Interp, on || it.rt.async_frames_on);
            Ok(Value::Undefined)
        });
        g.declare("__thaw_async_hook_timers", f, true);
        // Set by AsyncLocalStorage's constructor: the native sink stays on (for reaction contexts) with no hook.
        let f = self.native(|it, _, _| {
            it.rt.async_frames_on = true;
            crate::host::native_async_frames_set(true);
            crate::host::native_async_hooks_set(it as *mut Interp, true);
            Ok(Value::Undefined)
        });
        g.declare("__thaw_async_frames_native", f, true);
        let f = self.native(|it, _, a| {
            if let Some(id) = it.timer_id(&arg(a, 0)) {
                it.clear_timer_anywhere(id, true);
            }
            Ok(Value::Undefined)
        });
        g.declare("clearImmediate", f, true);
        // Host-internal (not a Node global): runs the cycle collector so native finalizers of unreachable objects fire.
        let f = self.native(|it, _, _| {
            let cleared = it.collect_cycles();
            crate::napi_weak::drain();
            // A finalizer that posts its work (`node_api_post_finalizer`) runs on the next poll: take it now, so a
            // program that collects and then reads the finalizer's effect does not wait for a loop turn.
            crate::napi_bridge::poll();
            Ok(Value::Number(cleared as f64))
        });
        g.declare("__thaw_gc", f, true);
        let f = self.native(|it, _, a| {
            let cb = arg(a, 0);
            it.need_callback(&cb)?;
            it.rt
                .micro
                .push((it.rt.actx.clone(), Job::Call(cb, Vec::new())));
            Ok(Value::Undefined)
        });
        g.declare("queueMicrotask", f, true);

        let get = self.native(|it, _, _| Ok(it.rt.actx.clone().unwrap_or(Value::Undefined)));
        let swap = self.native(|it, _, a| {
            let next = match arg(a, 0) {
                Value::Undefined => None,
                v => Some(v),
            };
            Ok(std::mem::replace(&mut it.rt.actx, next).unwrap_or(Value::Undefined))
        });
        let bridge = new_obj(None, Kind::Plain);
        put(&bridge, "get", get);
        put(&bridge, "swap", swap);
        g.declare(
            "__thaw_async_context_bootstrap",
            Value::Object(bridge),
            true,
        );

        self.install_process();
    }

    /// `process.stdin` (web/process_stdin.js). Needs `__thaw_process_is_tty` from `install_sysio`.
    pub(crate) fn install_process_stdin(&mut self) {
        self.run_builtin(PROCESS_STDIN)
            .unwrap_or_else(|_| panic!("thaw-js process.stdin must evaluate"));
    }

    /// Promise combinators in JS; needs `Error`, so it runs after the main prelude.
    pub(crate) fn run_promise_prelude(&mut self) {
        self.run_prelude(PROMISE_PRELUDE)
            .unwrap_or_else(|_| panic!("thaw-js promise prelude must evaluate"));
    }

    /// Defines `__thaw_run_main_file` (the disk CommonJS loader), `__thaw_run_main_esm` (the data: ES-module entry) and
    /// the file-read host primitive.
    pub(crate) fn install_main_file_loader(&mut self) {
        let read = self.native(|it, _, a| {
            let path = it.to_str(&arg(a, 0)).to_string();
            match std::fs::read_to_string(&path) {
                Ok(source) => Ok(Value::str(&source)),
                Err(e) => it.throw_error("Error", &format!("{e}: {path}")),
            }
        });
        self.global.declare("__thaw_worker_read_source", read, true);
        // the Node builtin sources (thaw-node-builtins) by name, `undefined` when not served
        let builtin_source = self.native(|it, _, a| {
            let name = it.to_str(&arg(a, 0)).to_string();
            Ok(match thaw_node_builtins::source(&name) {
                Some(text) => Value::str(text),
                None => Value::Undefined,
            })
        });
        self.global
            .declare("__thaw_builtin_source", builtin_source, true);
        self.run_builtin(MAIN_FILE_LOADER)
            .unwrap_or_else(|_| panic!("thaw-js main file loader must evaluate"));
        self.run_builtin(BUILTIN_MODULES)
            .unwrap_or_else(|_| panic!("thaw-js builtin modules must evaluate"));
        self.run_builtin(ESM_LOADER)
            .unwrap_or_else(|_| panic!("thaw-js ES module loader must evaluate"));
    }

    fn install_process(&mut self) {
        let g = self.global.clone();
        let p = self.plain();
        self.rt.process = Some(p.clone());
        put(&p, "title", Value::str("node"));
        put(&p, "version", Value::str("v22.23.1"));
        put(&p, "platform", Value::str(crate::sysio::platform()));
        put(&p, "arch", Value::str(crate::sysio::arch()));
        // node-gyp / bindings read `process.config.variables` and `target_defaults`; only the ABI number
        // (`versions.modules`) is real, as a build-free runtime
        let config = self.plain();
        let variables = self.plain();
        put(&variables, "node_module_version", Value::Number(127.0));
        put(&config, "variables", Value::Object(variables));
        put(&config, "target_defaults", Value::Object(self.plain()));
        put(&p, "config", Value::Object(config));
        put(&p, "pid", Value::Number(std::process::id() as f64));
        // The compiled binary re-runs itself as `node` (thaw_tjs_run_cli handles `-e`).
        let arguments: Vec<String> = std::env::args().collect();
        let exec_path = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| arguments.first().cloned().unwrap_or_default());
        put(&p, "execPath", Value::str(&exec_path));
        // `exitCode` lives in the realm-shared state, so every package's `process` agrees on it.
        let exit_code_get = self.native(|it, _, _| {
            Ok(match it.rt.shared.exit_code.get() {
                Some(n) => Value::Number(n),
                None => Value::Undefined,
            })
        });
        let exit_code_set = self.native(|it, _, a| {
            let code = crate::process_members::validate_exit_code(it, &arg(a, 0))?;
            it.set_exit_code(code);
            Ok(Value::Undefined)
        });
        define_accessor(
            &p,
            "exitCode",
            Some(exit_code_get),
            Some(exit_code_set),
            true,
        );
        // Node 22.23.1's `process.versions` keys in Node's order; `v8` is thaw's own value.
        let versions = self.plain();
        for (k, v) in [
            ("node", "22.23.1"),
            ("acorn", "8.16.0"),
            ("ada", "2.9.2"),
            ("amaro", "1.1.8"),
            ("ares", "1.34.6"),
            ("brotli", "1.2.0"),
            ("cjs_module_lexer", "2.2.0"),
            ("cldr", "48.0"),
            ("icu", "78.2"),
            ("llhttp", "9.4.2"),
            ("modules", "127"),
            ("napi", "10"),
            ("nbytes", "0.1.3"),
            ("ncrypto", "0.0.1"),
            ("nghttp2", "1.69.0"),
            ("openssl", "3.5.9"),
            ("simdjson", "4.5.0"),
            ("simdutf", "6.4.2"),
            ("sqlite", "3.51.3"),
            ("tz", "2025c"),
            ("undici", "6.27.0"),
            ("unicode", "17.0"),
            ("uv", "1.52.1"),
            ("uvwasi", "0.0.23"),
            ("v8", "12.4.254.21-node.33"),
            ("zlib", "1.3.1.zlib-ng"),
            ("zstd", "1.5.7"),
        ] {
            put(&versions, k, Value::str(v));
        }
        put(&p, "versions", Value::Object(versions));
        let release = self.plain();
        put(&release, "name", Value::str("node"));
        put(&release, "lts", Value::str("Jod"));
        put(
            &release,
            "sourceUrl",
            Value::str("https://nodejs.org/download/release/v22.23.1/node-v22.23.1.tar.gz"),
        );
        put(
            &release,
            "headersUrl",
            Value::str("https://nodejs.org/download/release/v22.23.1/node-v22.23.1-headers.tar.gz"),
        );
        put(&p, "release", Value::Object(release));
        // Mirrors the retired engine context.rs: argv[0] is the host binary, then the forwarded arguments.
        let (node_argv, node_exec_argv) = node_argv_split(&arguments);
        let argv = self.array(node_argv.iter().map(|a| Value::str(a)).collect());
        put(&p, "argv", argv);
        let exec_argv = self.array(node_exec_argv.iter().map(|a| Value::str(a)).collect());
        put(&p, "execArgv", exec_argv);
        put(&p, "env", self.make_process_env());
        self.install_process_members(&p);
        self.set_native(&p, "cwd", |_, _, _| {
            Ok(Value::str(
                &std::env::current_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|_| "/".into()),
            ))
        });
        self.set_native(&p, "chdir", |it, _, a| {
            let dest = it.to_str(&arg(a, 0)).to_string();
            let cwd = std::env::current_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_else(|_| "/".into());
            if std::env::set_current_dir(&dest).is_err() {
                let e = it.make_error(
                    "Error",
                    &format!("ENOENT: no such file or directory, chdir '{cwd}' -> '{dest}'"),
                )?;
                if let Value::Object(o) = &e {
                    put(o, "errno", Value::Number(-2.0));
                    put(o, "code", Value::str("ENOENT"));
                    put(o, "syscall", Value::str("chdir"));
                    put(o, "path", Value::str(&cwd));
                    put(o, "dest", Value::str(&dest));
                }
                return Err(Ctl::Throw(e));
            }
            Ok(Value::Undefined)
        });
        self.set_native(&p, "binding", |it, _, a| {
            let name = it.to_str(&arg(a, 0));
            it.throw_error("Error", &format!("No such module: {name}"))
        });
        let perf_now = self.native(|_, _, _| Ok(Value::Number(clock_ms())));
        g.declare("__thaw_perf_now", perf_now, true);
        let loop_stats = self.native(|it, _, _| {
            let (active, idle) = host_loop_stats();
            Ok(it.array(vec![Value::Number(active), Value::Number(idle)]))
        });
        g.declare("__thaw_loop_stats", loop_stats, true);
        // Atomics.wait's only blocking primitive (extras.rs); ms <= 0 or non-finite returns at once.
        let sleep_ms = self.native(|it, _, a| {
            let ms = it.num(&arg(a, 0));
            if ms.is_finite() && ms > 0.0 {
                std::thread::sleep(std::time::Duration::from_secs_f64(ms / 1000.0));
            }
            Ok(Value::Undefined)
        });
        g.declare("__thaw_sleep_ms", sleep_ms, true);
        self.set_native(&p, "uptime", |_, _, _| {
            Ok(Value::Number(clock_ms() / 1000.0))
        });
        let hrtime = self.native(|it, _, a| {
            let ns = hrtime_ns();
            let (mut s, mut n) = ((ns / 1_000_000_000) as f64, (ns % 1_000_000_000) as f64);
            let time = arg(a, 0);
            if !matches!(time, Value::Undefined) {
                if !matches!(&time, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))
                {
                    return Err(crate::process_members::invalid_type(
                        it,
                        "time",
                        "must be an instance of Array",
                        &time,
                    ));
                }
                it.sparse_unsupported(&time)?;
                let prev = it.array_items(&time);
                if prev.len() != 2 {
                    let length = Value::Number(prev.len() as f64);
                    return Err(crate::process_members::out_of_range(
                        it, "time", "2", &length,
                    ));
                }
                s -= it.num(&prev[0]);
                n -= it.num(&prev[1]);
                if n < 0.0 {
                    s -= 1.0;
                    n += 1e9;
                }
            }
            Ok(it.array(vec![Value::Number(s), Value::Number(n)]))
        });
        if let Value::Object(h) = &hrtime {
            self.set_native(h, "bigint", |_, _, _| {
                Ok(crate::bigint::big(num_bigint::BigInt::from(hrtime_ns())))
            });
        }
        put_hidden(&p, "hrtime", hrtime);
        let memory_usage = self.native(|it, _, _| {
            let o = it.plain();
            put(&o, "rss", Value::Number(process_rss_bytes() as f64));
            for k in ["heapTotal", "heapUsed", "external", "arrayBuffers"] {
                put(&o, k, Value::Number(0.0));
            }
            Ok(Value::Object(o))
        });
        if let Value::Object(f) = &memory_usage {
            self.set_native(f, "rss", |_, _, _| {
                Ok(Value::Number(process_rss_bytes() as f64))
            });
        }
        put_hidden(&p, "memoryUsage", memory_usage);
        #[cfg(unix)]
        self.set_native(&p, "getuid", |_, _, _| {
            Ok(Value::Number(unsafe { libc::getuid() } as f64))
        });
        #[cfg(unix)]
        self.set_native(&p, "geteuid", |_, _, _| {
            Ok(Value::Number(unsafe { libc::geteuid() } as f64))
        });
        #[cfg(unix)]
        self.set_native(&p, "getgid", |_, _, _| {
            Ok(Value::Number(unsafe { libc::getgid() } as f64))
        });
        #[cfg(unix)]
        self.set_native(&p, "getegid", |_, _, _| {
            Ok(Value::Number(unsafe { libc::getegid() } as f64))
        });
        self.set_native(&p, "umask", |it, _, a| {
            let mask = match arg(a, 0) {
                Value::Undefined => None,
                Value::Number(n) => Some(n as crate::sys::mode_t),
                v => {
                    let text = it.to_str(&v).to_string();
                    match u32::from_str_radix(text.trim(), 8) {
                        Ok(m) => Some(m as crate::sys::mode_t),
                        Err(_) => {
                            return Err(node_error(
                                it,
                                "TypeError",
                                "ERR_INVALID_ARG_VALUE",
                                &format!(
                                "The argument 'mask' must be an octal string. Received '{text}'"
                            ),
                            ))
                        }
                    }
                }
            };
            // Setting a mask returns the previous one; a read sets 0 and restores it.
            let old = match mask {
                Some(m) => crate::sys::umask(m),
                None => {
                    let cur = crate::sys::umask(0);
                    crate::sys::umask(cur);
                    cur
                }
            };
            Ok(Value::Number(old as f64))
        });
        self.set_native(&p, "kill", |it, _, a| {
            let pid = match arg(a, 0) {
                Value::Number(n) if n.fract() == 0.0 => n as i32,
                _ => {
                    return Err(node_error(
                        it,
                        "TypeError",
                        "ERR_INVALID_ARG_TYPE",
                        "The \"pid\" argument must be of type number.",
                    ))
                }
            };
            let sig = arg(a, 1);
            let number: i32 = match &sig {
                Value::Undefined => libc::SIGTERM,
                Value::Number(n) => *n as i32,
                v => {
                    let text = it.to_str(v).to_string();
                    match PROCESS_SIGNALS.iter().find(|(name, _)| *name == text) {
                        Some((_, n)) => *n,
                        None => {
                            return Err(node_error(
                                it,
                                "TypeError",
                                "ERR_UNKNOWN_SIGNAL",
                                &format!("Unknown signal: {text}"),
                            ))
                        }
                    }
                }
            };
            let name = PROCESS_SIGNALS
                .iter()
                .find(|(_, n)| *n == number)
                .map(|(name, _)| *name);
            // A signal to this process with a listener is delivered as the listener's event, on the tick queue.
            if let Some(name) = name.filter(|name| {
                number != 0 && pid as u32 == std::process::id() && it.has_process_listeners(name)
            }) {
                let event = name.to_string();
                let deliver = it.native(move |it, _, _| {
                    it.emit(&event, &[Value::str(&event)])?;
                    Ok(Value::Undefined)
                });
                it.rt.ticks.push_back((it.rt.actx.clone(), deliver, vec![]));
                return Ok(Value::Bool(true));
            }
            if cfg!(windows) {
                return Err(node_error(
                    it,
                    "Error",
                    "ERR_UNSUPPORTED_OPERATION",
                    "unsupported on Windows: process.kill",
                ));
            }
            if crate::sys::kill(pid, number) != 0 {
                let raw = std::io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::EINVAL);
                let errno = if raw == libc::ESRCH || raw == libc::EPERM {
                    raw
                } else {
                    libc::EINVAL
                };
                let code = if errno == libc::ESRCH {
                    "ESRCH"
                } else if errno == libc::EPERM {
                    "EPERM"
                } else {
                    "EINVAL"
                };
                let e = it.make_error("Error", &format!("kill {code}"))?;
                if let Value::Object(o) = &e {
                    put(o, "errno", Value::Number(-(errno as f64)));
                    put(o, "code", Value::str(code));
                    put(o, "syscall", Value::str("kill"));
                }
                return Err(Ctl::Throw(e));
            }
            Ok(Value::Bool(true))
        });
        self.set_native(&p, "nextTick", |it, _, a| {
            let cb = arg(a, 0);
            it.need_callback(&cb)?;
            it.rt
                .ticks
                .push_back((it.rt.actx.clone(), cb, a.get(1..).unwrap_or(&[]).to_vec()));
            Ok(Value::Undefined)
        });
        self.set_native(&p, "exit", |it, _, a| {
            let code = match crate::process_members::validate_exit_code(it, &arg(a, 0))? {
                None => it.exit_code(),
                Some(n) => n as i32,
            };
            // The host ends the process at its boundary (host.rs), so every realm's exit listeners run.
            it.set_exit_code(Some(code as f64));
            it.rt.shared.exit_requested.set(true);
            Err(Ctl::Exit(code))
        });
        self.set_native(&p, "emitWarning", |it, _, a| {
            let first = arg(a, 0);
            // `(warning, options)` or `(warning, type, code)`
            let (mut kind, mut code) = (arg(a, 1), arg(a, 2));
            let opts = arg(a, 1);
            if matches!(opts, Value::Object(_)) && !opts.is_callable() {
                kind = it.get(&opts, "type")?;
                code = it.get(&opts, "code")?;
            }
            let warning = match &first {
                Value::Object(o) if crate::builtins::is_error_instance(o) => first.clone(),
                Value::Str(_) => {
                    let msg = it.to_str(&first);
                    let e = it.make_error("Error", &msg)?;
                    if let Value::Object(o) = &e {
                        put(o, "name", Value::str("Warning"));
                    }
                    e
                }
                _ => {
                    return Err(crate::process_members::invalid_type(
                        it,
                        "warning",
                        "must be of type string or an instance of Error",
                        &first,
                    ));
                }
            };
            if let Value::Object(o) = &warning {
                if !matches!(kind, Value::Undefined) {
                    let t = it.to_str(&kind);
                    put(o, "name", Value::str(&t));
                }
                if !matches!(code, Value::Undefined) {
                    put(o, "code", code.clone());
                }
            }
            // Node emits 'warning' asynchronously.
            let cb = it.native(move |it, _, _| {
                // Node's own default 'warning' listener prints to stderr whether or not user code listens.
                it.emit("warning", std::slice::from_ref(&warning))?;
                {
                    let name = it.get(&warning, "name")?;
                    let name = it.to_str(&name);
                    let msg = it.get(&warning, "message")?;
                    let msg = it.to_str(&msg);
                    let c = it.get(&warning, "code")?;
                    let prefix = if matches!(c, Value::Undefined) {
                        String::new()
                    } else {
                        format!("[{}] ", it.to_str(&c))
                    };
                    let pid = std::process::id();
                    // Node appends the `--trace-*` hint to the first warning of the process only.
                    static HINT_SHOWN: std::sync::atomic::AtomicBool =
                        std::sync::atomic::AtomicBool::new(false);
                    let hint = if HINT_SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        String::new()
                    } else {
                        let flag = if &*name == "DeprecationWarning" {
                            "--trace-deprecation"
                        } else {
                            "--trace-warnings"
                        };
                        format!("\n(Use `node {flag} ...` to show where the warning was created)")
                    };
                    it.emit_err(&format!("(node:{pid}) {prefix}{name}: {msg}{hint}"));
                }
                Ok(Value::Undefined)
            });
            it.rt.ticks.push_back((it.rt.actx.clone(), cb, vec![]));
            Ok(Value::Undefined)
        });
        self.install_process_events(&p);
        // the streams are emitters (`process.stdout.on('error', ..)`): they inherit the EventEmitter base
        let emitter_base = p
            .proto
            .borrow()
            .as_ref()
            .and_then(|pp| pp.proto.borrow().clone());
        for (name, is_err) in [("stdout", false), ("stderr", true)] {
            let s = self.plain();
            if let Some(base) = &emitter_base {
                *s.proto.borrow_mut() = Some(base.clone());
            }
            let stream_for_error = Value::Object(s.clone());
            self.set_native(&s, "write", move |it, _, a| {
                // a typed array or ArrayBuffer carries bytes; anything else is text
                let chunk = arg(a, 0);
                let raw = Interp::view_bytes(&chunk)
                    .or_else(|| buffer_json_bytes(it, &chunk))
                    .or_else(|| data_view_bytes(it, &chunk))
                    .or_else(|| encoded_text_bytes(it, &chunk, &arg(a, 1)));
                // Node rejects a non-text primitive; objects keep the text fallback (sysio_stdin_tests pins it)
                if raw.is_none() && !matches!(chunk, Value::Str(_) | Value::Object(_)) {
                    return Err(node_error(it, "TypeError", "ERR_INVALID_ARG_TYPE", "The \"chunk\" argument must be of type string or an instance of Buffer, TypedArray, or DataView."));
                }
                let text = match &raw {
                    Some(b) => String::from_utf8_lossy(b).into_owned(),
                    None => it.to_str(&chunk).to_string(),
                };
                // a main-thread stream writes its bytes as they come; a worker's output is captured by its parent
                let direct = it.rt.stream && !crate::worker::is_worker(it);
                if crate::worker::is_worker(it) {
                    let bytes = raw.clone().unwrap_or_else(|| text.as_bytes().to_vec());
                    it.emit_worker_raw(if is_err { 2 } else { 1 }, &bytes);
                } else if is_err {
                    if direct {
                        it.emit_err_raw(raw.as_deref().unwrap_or(text.as_bytes()));
                    } else {
                        it.emit_err(text.trim_end_matches('\n'));
                    }
                } else if let (true, Some(b)) = (direct, raw.as_deref()) {
                    it.emit_out_raw(b);
                } else {
                    it.emit_out(&text, false);
                    if direct {
                        it.flush_partial();
                    }
                }
                // The reader closed: Node emits `error` (EPIPE) on the stream on a later tick, uncaught without a listener.
                if !is_err && it.rt.epipe.0 && !it.rt.epipe.1 {
                    it.rt.epipe.1 = true;
                    let stream = stream_for_error.clone();
                    let cb = it.native(move |it, _, _| {
                        let err = it.make_error("Error", "write EPIPE")?;
                        if let Value::Object(o) = &err {
                            put(o, "errno", Value::Number(-32.0));
                            put(o, "code", Value::str("EPIPE"));
                            put(o, "syscall", Value::str("write"));
                        }
                        let emit = it.get(&stream, "emit")?;
                        it.call(&emit, &stream, &[Value::str("error"), err])?;
                        Ok(Value::Undefined)
                    });
                    it.rt.ticks.push_back((it.rt.actx.clone(), cb, vec![]));
                }
                // Node: write(chunk[, encoding][, callback]) calls the trailing callback on a later tick
                if let Some(cb) = a
                    .get(1..)
                    .unwrap_or(&[])
                    .iter()
                    .rev()
                    .find(|v| v.is_callable())
                {
                    it.rt
                        .ticks
                        .push_back((it.rt.actx.clone(), cb.clone(), vec![]));
                }
                Ok(Value::Bool(true))
            });
            // Node leaves isTTY undefined on a pipe or file
            if crate::sysio::fd_is_tty(if is_err { 2 } else { 1 }) {
                put(&s, "isTTY", Value::Bool(true));
            }
            put(&s, "fd", Value::Number(if is_err { 2.0 } else { 1.0 }));
            // Node: `process.stdout` is a getter (no setter), not a data property
            let stream = Value::Object(s);
            let get = self.native(move |_, _, _| Ok(stream.clone()));
            define_accessor(&p, name, Some(get), None, true);
        }
        g.declare("process", Value::Object(p), true);
    }
}

/// A string written with a byte encoding ('hex', 'latin1' / 'binary') as its bytes; None for any other string or
/// chunk. ponytail: hex stops at the first pair that is not two hex digits (as Node does), nothing else is checked.
fn encoded_text_bytes(it: &mut Interp, chunk: &Value, encoding: &Value) -> Option<Vec<u8>> {
    if !matches!(chunk, Value::Str(_)) || !matches!(encoding, Value::Str(_)) {
        return None;
    }
    let text = it.to_str(chunk).to_string();
    match it.to_str(encoding).to_string().to_lowercase().as_str() {
        "hex" => Some(
            text.as_bytes()
                .chunks(2)
                .take_while(|pair| pair.len() == 2 && pair.iter().all(u8::is_ascii_hexdigit))
                .map(|pair| {
                    u8::from_str_radix(std::str::from_utf8(pair).unwrap_or("0"), 16).unwrap_or(0)
                })
                .collect(),
        ),
        "latin1" | "binary" => Some(text.chars().map(|c| c as u32 as u8).collect()),
        _ => None,
    }
}

/// The window of a DataView (a JS object over an ArrayBuffer, so `view_bytes` does not see it): `instanceof` the
/// realm's DataView, then its buffer, byteOffset and byteLength.
fn data_view_bytes(it: &mut Interp, v: &Value) -> Option<Vec<u8>> {
    let global = it.global.clone();
    let ctor = it.lookup(&global, "DataView")?;
    if !crate::napi_ops::instance_of(it, v, &ctor).ok()? {
        return None;
    }
    let buffer = it.get(v, "buffer").ok()?;
    let off = it.get(v, "byteOffset").ok()?;
    let off = it.num(&off) as usize;
    let len = it.get(v, "byteLength").ok()?;
    let len = it.num(&len) as usize;
    let bytes = Interp::bytes_of_buffer(&buffer)?;
    let bytes = bytes.borrow();
    Some(bytes.get(off..off + len)?.to_vec())
}

/// `{"type":"Buffer","data":[0..255,...]}`: a Buffer inside a compiled `any`/Json comes back across the
/// boundary in Node's `Buffer.prototype.toJSON` shape; write it as its bytes. Strict: exactly those two
/// own keys, `data` an array whose every item is an integer 0..=255 (no getters or coercion run).
fn buffer_json_bytes(it: &mut Interp, v: &Value) -> Option<Vec<u8>> {
    let Value::Object(o) = v else { return None };
    if v.is_callable() || !matches!(&*o.kind.borrow(), Kind::Plain) {
        return None;
    }
    let keys = it.own_keys(v);
    if keys.len() != 2
        || !keys.iter().any(|k| &**k == "type")
        || !keys.iter().any(|k| &**k == "data")
    {
        return None;
    }
    let kind = it.get(v, "type").ok()?;
    if !matches!(kind, Value::Str(_)) || &*it.to_str(&kind) != "Buffer" {
        return None;
    }
    let data = it.get(v, "data").ok()?;
    let Value::Object(d) = &data else { return None };
    if !matches!(&*d.kind.borrow(), Kind::Array(_)) || crate::array_snapshot_unsafe(d) {
        return None;
    }
    it.array_items_raw(&data)
        .iter()
        .map(|item| match item {
            Value::Number(n) if n.fract() == 0.0 && (0.0..=255.0).contains(n) => Some(*n as u8),
            _ => None,
        })
        .collect()
}

/// How Node's `ERR_INVALID_ARG_TYPE` message describes a bad argument.
fn received(v: &Value, shown: &str) -> String {
    match v {
        Value::Undefined | Value::Hole => "undefined".into(),
        Value::Null => "null".into(),
        Value::Bool(b) => format!("type boolean ({b})"),
        Value::Number(_) => format!("type number ({shown})"),
        Value::Str(s) => format!("type string ('{s}')"),
        Value::BigInt(b) => format!("type bigint ({b}n)"),
        Value::Object(_) => "an instance of Object".into(),
    }
}

/// Promise combinators written in JS on top of the native `then`/`resolve`: same job counts as the spec.
const PROMISE_PRELUDE: &str = r#"
(function () {
  function def(o, name, f) {
    Object.defineProperty(o, name, { value: f, writable: true, enumerable: false, configurable: true });
  }
  var P = Promise;
  var markError = __thaw_mark_error;
  // CreateDataProperty on a result array (an index setter on Array.prototype must not see it)
  var createDataIndex = __thaw_create_data_index;
  var protoFrom = __thaw_proto_from;
  function cdp(a, i) { createDataIndex(a, i, undefined); }
  // AggregateError(errors, message, options): message, then cause, then the iterable `errors` (an own list)
  var AE = function AggregateError(errors, message) {
    var nt = new.target === undefined ? AE : new.target;
    var o = Reflect.construct(Error, [message, arguments[2]], nt);
    Object.setPrototypeOf(o, protoFrom(nt, AE));
    var list = [];
    for (var v of errors) createDataIndex(list, list.length, v);
    def(o, 'errors', list);
    def(o, 'stack', 'AggregateError' + (message !== undefined ? ': ' + o.message : ''));
    return o;
  };
  Object.setPrototypeOf(AE, Error);
  AE.prototype = Object.create(Error.prototype);
  def(AE.prototype, 'constructor', AE);
  def(AE.prototype, 'name', 'AggregateError');
  def(AE.prototype, 'message', '');
  AggregateError = AE;
  def(P.prototype, 'catch', function (r) { return this.then(undefined, r); });
  var PF = {
    finally(onFinally) {
      var promise = this;
      if (promise === null || (typeof promise !== 'object' && typeof promise !== 'function')) throw new TypeError('Promise.prototype.finally called on a non-object');
      var C = promise.constructor;
      if (C === undefined) C = P;
      else {
        if (C === null || (typeof C !== 'object' && typeof C !== 'function')) throw new TypeError('The .constructor property is not an object');
        var sp = C[Symbol.species];
        C = sp === undefined || sp === null ? P : sp;
        if (typeof C !== 'function') throw new TypeError('object.constructor[Symbol.species] is not a constructor');
      }
      var thenFinally = onFinally, catchFinally = onFinally;
      if (typeof onFinally === 'function') {
        thenFinally = (0, (value) => PResolve.call(C, onFinally()).then(() => value));
        catchFinally = (0, (reason) => PResolve.call(C, onFinally()).then(() => { throw reason; }));
      }
      return promise.then(thenFinally, catchFinally);
    },
  };
  def(P.prototype, 'finally', PF.finally);
  // The spec's combinator shape: `resolve` is read once before iterating, the iterable is stepped lazily, a
  // throw anywhere rejects (the executor throws) and the for-of closes the iterator.
  function resolver(C) {
    var resolve = C.resolve;
    if (typeof resolve !== 'function') throw new TypeError('Promise resolve or reject function is not callable');
    return function (x) { return resolve.call(C, x); };
  }
  // NewPromiseCapability(C), then the body; a throw (also after a for-of closed the iterator) rejects through it.
  // Element functions are arrows: anonymous, length 1, not constructors.
  function combine(C, name, body) {
    var cap = capability(C, name);
    try { body(cap.res, cap.rej, resolver(C)); } catch (e) { cap.rej(e); }
    return cap.promise;
  }
  def(P, 'all', function (it) {
    return combine(this, 'all', function (res, rej, resolve) {
      var out = [], left = 1, i = 0;
      for (var x of it) {
        let idx = i++, done = false;
        cdp(out, idx);
        left++;
        resolve(x).then((v) => { if (done) return; done = true; out[idx] = v; if (--left === 0) res(out); }, rej);
      }
      if (--left === 0) res(out);
    });
  });
  def(P, 'allSettled', function (it) {
    return combine(this, 'allSettled', function (res, rej, resolve) {
      var out = [], left = 1, i = 0;
      for (var x of it) {
        let idx = i++, done = false;
        cdp(out, idx);
        left++;
        resolve(x).then(
          (v) => { if (done) return; done = true; out[idx] = { status: 'fulfilled', value: v }; if (--left === 0) res(out); },
          (e) => { if (done) return; done = true; out[idx] = { status: 'rejected', reason: e }; if (--left === 0) res(out); });
      }
      if (--left === 0) res(out);
    });
  });
  def(P, 'race', function (it) {
    return combine(this, 'race', function (res, rej, resolve) {
      for (var x of it) resolve(x).then(res, rej);
    });
  });
  def(P, 'any', function (it) {
    return combine(this, 'any', function (res, rej, resolve) {
      var errs = [], left = 1, i = 0;
      for (var x of it) {
        let idx = i++, done = false;
        cdp(errs, idx);
        left++;
        resolve(x).then(res, (e) => {
          if (done) return;
          done = true;
          errs[idx] = e;
          if (--left === 0) rej(new AE(errs, 'All promises were rejected'));
        });
      }
      if (--left === 0) rej(new AE(errs, 'All promises were rejected'));
    });
  });
  // Promise.allKeyed / allSettledKeyed (await-dictionary): own enumerable keys (strings and symbols) in
  // [[OwnPropertyKeys]] order; the result is a null-prototype object. Methods and arrows keep the spec
  // shape: no `prototype`, not constructors, the element functions are anonymous with length 1.
  var ownKeys = Reflect.ownKeys, gopd = Object.getOwnPropertyDescriptor, create = Object.create;
  // NewPromiseCapability(C): the executor must be called, once, with two callables.
  function capability(C, name) {
    if (typeof C !== 'function') throw new TypeError('Promise.' + name + ' called on non-constructor');
    var res, rej;
    var promise = new C((a, b) => {
      if (res !== undefined || rej !== undefined) throw new TypeError('Promise executor has already been invoked');
      res = a;
      rej = b;
    });
    if (typeof res !== 'function' || typeof rej !== 'function') throw new TypeError('Promise resolve or reject function is not callable');
    return { promise: promise, res: res, rej: rej };
  }
  function keyed(C, name, promises, settled) {
    var cap = capability(C, name), res = cap.res, rej = cap.rej;
    try {
      var resolve = resolver(C);
      if (promises === null || (typeof promises !== 'object' && typeof promises !== 'function')) {
        throw new TypeError('Promise.' + name + ' called on a non-object');
      }
      var keys = [], vals = [], left = 1;
      var finish = function () {
        var out = create(null);
        for (var j = 0; j < keys.length; j++) {
          Object.defineProperty(out, keys[j], { value: vals[j], writable: true, enumerable: true, configurable: true });
        }
        res(out);
      };
      var all = ownKeys(promises);
      for (var n = 0; n < all.length; n++) {
        let key = all[n], desc = gopd(promises, key);
        if (desc === undefined || !desc.enumerable) continue;
        let next = resolve(promises[key]), i = keys.length, done = false;
        keys.push(key);
        vals.push(undefined);
        left++;
        if (settled) {
          next.then(
            (v) => { if (done) return; done = true; vals[i] = { status: 'fulfilled', value: v }; if (--left === 0) finish(); },
            (e) => { if (done) return; done = true; vals[i] = { status: 'rejected', reason: e }; if (--left === 0) finish(); });
        } else {
          next.then((v) => { if (done) return; done = true; vals[i] = v; if (--left === 0) finish(); }, rej);
        }
      }
      if (--left === 0) finish();
    } catch (e) { rej(e); }
    return cap.promise;
  }
  var K = {
    allKeyed(promises) { return keyed(this, 'allKeyed', promises, false); },
    allSettledKeyed(promises) { return keyed(this, 'allSettledKeyed', promises, true); },
  };
  def(P, 'allKeyed', K.allKeyed);
  def(P, 'allSettledKeyed', K.allSettledKeyed);
  var WR = {
    withResolvers() {
      var cap = capability(this, 'withResolvers');
      return { promise: cap.promise, resolve: cap.res, reject: cap.rej };
    },
    // Promise.try: a callback that returns a promise of this constructor is returned as is (PromiseResolve)
    try(callback, ...args) {
      var C = this;
      if (C === null || (typeof C !== 'object' && typeof C !== 'function')) throw new TypeError('Promise.try called on non-object');
      var value;
      try { value = Reflect.apply(callback, undefined, args); } catch (e) {
        var cap = capability(C, 'try');
        cap.rej(e);
        return cap.promise;
      }
      return PResolve.call(C, value);
    },
  };
  var nativeThen = __thaw_rawthen;
  var PT = {
    // `then` with a species constructor other than %Promise%: the result is a capability of that constructor
    then(self, S, onF, onR) {
      var cap = capability(S, 'then');
      var f = typeof onF === 'function' ? (v) => { try { cap.res(onF(v)); } catch (e) { cap.rej(e); } } : (v) => { cap.res(v); };
      var r = typeof onR === 'function' ? (e) => { try { cap.res(onR(e)); } catch (x) { cap.rej(x); } } : (e) => { cap.rej(e); };
      nativeThen.call(self, f, r);
      return cap.promise;
    },
  };
  Object.defineProperty(globalThis, '__thaw_pthen', { value: PT.then, writable: true, enumerable: false, configurable: true });
  var PResolve = P.resolve;
  def(P, 'withResolvers', WR.withResolvers);
  def(P, 'try', WR.try);
})();
"#;

/// Index of the `-e` flag among leading flags, the same rule as the retired engine `cli_eval`.
pub(crate) fn cli_eval_index(arguments: &[String]) -> Option<usize> {
    arguments
        .iter()
        .enumerate()
        .skip(1)
        .take_while(|(_, argument)| argument.starts_with('-'))
        .find_map(|(index, argument)| (argument == "-e").then_some(index))
}

/// The script a `node [flags] file.js [args]` start runs: the first non-flag argument, when it is a
/// `.js`/`.cjs` file that exists (the same rule as the retired engine `cli_script`).
pub(crate) fn cli_script_index(arguments: &[String]) -> Option<usize> {
    let index = arguments
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, argument)| (!argument.starts_with('-')).then_some(index))?;
    let script = arguments.get(index)?;
    let path = std::path::Path::new(script);
    matches!(
        path.extension().and_then(|value| value.to_str()),
        Some("js" | "cjs")
    )
    .then_some(index)
    .filter(|_| path.is_file())
}

/// `(process.argv, process.execArgv)` for the process arguments, matching the retired engine context.rs:
/// `-e SRC` keeps `-e SRC` in execArgv and drops it from argv; a script keeps its path first in argv
/// and the flags before it in execArgv; otherwise argv is every argument.
pub(crate) fn node_argv_split(arguments: &[String]) -> (Vec<String>, Vec<String>) {
    match cli_eval_index(arguments) {
        Some(index) => {
            let mut argv = vec![arguments.first().cloned().unwrap_or_default()];
            argv.extend(arguments.iter().skip(index + 2).cloned());
            (argv, arguments[1..arguments.len().min(index + 2)].to_vec())
        }
        None => match cli_script_index(arguments) {
            Some(index) => (
                [&arguments[..1], &arguments[index..]].concat(),
                arguments[1..index].to_vec(),
            ),
            // Node's `[node, script, ...args]` shape: the executable stands for the script slot.
            None => {
                let mut argv = arguments.to_vec();
                if let Some(exe) = arguments.first().cloned() {
                    argv.insert(0, exe);
                }
                (argv, Vec::new())
            }
        },
    }
}

#[cfg(test)]
mod cli_argv_tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn cli_eval_and_script_split_matches_cli_rules() {
        let (argv, exec) = node_argv_split(&args(&["app", "-e", "src", "tail"]));
        assert_eq!(argv, args(&["app", "tail"]));
        assert_eq!(exec, args(&["-e", "src"]));
        let (argv, exec) = node_argv_split(&args(&["app", "--x", "-e", "src"]));
        assert_eq!(argv, args(&["app"]));
        assert_eq!(exec, args(&["--x", "-e", "src"]));
        // A script (no -e) keeps the plain argument list, as before.
        let (argv, exec) = node_argv_split(&args(&["app", "a", "b"]));
        assert_eq!(argv, args(&["app", "app", "a", "b"]));
        assert!(exec.is_empty());
        // `-e` after a positional argument is not a flag, so it is not an eval.
        let (argv, _) = node_argv_split(&args(&["app", "a", "-e", "src"]));
        assert_eq!(argv, args(&["app", "app", "a", "-e", "src"]));
    }

    #[test]
    fn script_split_needs_an_existing_js_file_and_keeps_its_flags_in_exec_argv() {
        let dir =
            std::env::temp_dir().join(format!("thaw-cli-script-split-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("app.js");
        std::fs::write(&script, "").unwrap();
        let script = script.display().to_string();
        let (argv, exec) = node_argv_split(&args(&["app", "--no-warnings", &script, "tail"]));
        assert_eq!(argv, args(&["app", &script, "tail"]));
        assert_eq!(exec, args(&["--no-warnings"]));
        // A missing file or a non-JS extension is not a script start.
        let (argv, _) = node_argv_split(&args(&["app", "missing.js", "x"]));
        assert_eq!(argv, args(&["app", "app", "missing.js", "x"]));
        let (argv, _) = node_argv_split(&args(&["app", "notes.txt"]));
        assert_eq!(argv, args(&["app", "app", "notes.txt"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_eval_source_returns_the_exit_status() {
        assert_eq!(crate::host::run_eval_source("1 + 1"), 0);
        assert_eq!(crate::host::run_eval_source("process.exitCode = 3"), 3);
        assert_eq!(crate::host::run_eval_source("throw new Error('boom')"), 1);
    }

    #[test]
    fn process_exec_path_is_the_current_binary_not_a_hard_coded_node() {
        let mut it = Interp::new();
        it.run("console.log(process.execPath)").unwrap();
        let expected = std::env::current_exe().unwrap().display().to_string();
        assert_eq!(it.out.join("").trim(), expected);
    }
}

#[cfg(test)]
mod reclaim_between_jobs_tests {
    use super::*;

    /// Garbage plus enough traced allocation to cross the automatic-reset threshold.
    fn garbage_past_the_threshold() -> usize {
        let garbage = thaw_arena::thaw_arena_alloc(64, 8) as usize;
        for _ in 0..(2 << 20) / 4096 {
            thaw_arena::thaw_arena_alloc(4096, 8);
        }
        garbage
    }

    #[test]
    fn resets_only_at_the_outermost_loop_and_never_under_a_compiled_frame() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            // outside any loop (depth 0) and inside a nested loop (depth 2): no reset
            for depth in [0, 2] {
                LOOP_DEPTH.with(|d| d.set(depth));
                let garbage = garbage_past_the_threshold();
                reclaim_between_jobs();
                assert!(
                    !thaw_arena::was_reclaimed(garbage),
                    "depth {depth} must not reset"
                );
            }
            // the outermost loop, but a compiled callback's synchronous drain (ResetHold) is below: no reset
            LOOP_DEPTH.with(|d| d.set(1));
            let garbage = garbage_past_the_threshold();
            let hold = thaw_arena::ResetHold::new();
            reclaim_between_jobs();
            assert!(
                !thaw_arena::was_reclaimed(garbage),
                "a nested drain under a compiled frame must not reset"
            );
            drop(hold);
            // quiescent: the same call now reclaims
            reclaim_between_jobs();
            assert!(thaw_arena::was_reclaimed(garbage));
        })
        .join()
        .unwrap();
    }
}

#[cfg(test)]
mod process_state_tests {
    use super::*;

    fn output(it: &mut Interp, src: &str) -> String {
        it.out.clear();
        it.run(src)
            .unwrap_or_else(|_| panic!("script must run: {src}"));
        it.out.join("|")
    }

    #[test]
    fn exit_code_is_an_accessor_over_shared_state() {
        let mut it = Interp::new();
        assert_eq!(
            output(&mut it, "console.log(process.exitCode)"),
            "undefined"
        );
        assert_eq!(
            output(
                &mut it,
                "process.exitCode = 3; console.log(process.exitCode, typeof process.exitCode)"
            ),
            "3 number"
        );
        assert_eq!(it.rt.shared.exit_code.get(), Some(3.0));
    }

    #[test]
    fn two_interps_sharing_state_see_one_exit_code() {
        let shared = crate::procstate::host_shared();
        let mut a = Interp::new();
        let mut b = Interp::new();
        a.share_process_state(shared.clone());
        b.share_process_state(shared);
        a.run("process.exitCode = 6").unwrap();
        assert_eq!(output(&mut b, "console.log(process.exitCode)"), "6");
    }

    #[test]
    fn process_exit_with_no_argument_uses_the_shared_exit_code() {
        let mut it = Interp::new();
        assert_eq!(
            it.run_main("process.exitCode = 9; process.exit()").ok(),
            Some(9)
        );
    }

    #[test]
    fn plain_argv_duplicates_the_executable() {
        let words: Vec<String> = ["app", "a"].iter().map(|w| w.to_string()).collect();
        let (argv, exec) = node_argv_split(&words);
        assert_eq!(argv, ["app", "app", "a"]);
        assert!(exec.is_empty());
    }

    #[test]
    fn stdout_istty_is_absent_off_a_tty() {
        let mut it = Interp::new();
        let expected = if crate::sysio::fd_is_tty(1) {
            "boolean"
        } else {
            "undefined"
        };
        assert_eq!(
            output(&mut it, "console.log(typeof process.stdout.isTTY)"),
            expected
        );
    }

    #[test]
    fn stdout_write_rejects_a_non_text_chunk_like_node() {
        // Node 22: TypeError ERR_INVALID_ARG_TYPE, thrown synchronously (recorded with node v22.23.1)
        assert_eq!(
            main_output(
                "try { process.stdout.write(1); } catch (e) { console.log(e.name, e.code); }"
            ),
            "TypeError ERR_INVALID_ARG_TYPE"
        );
    }

    fn main_output(src: &str) -> String {
        let mut it = Interp::new();
        it.run_main(src)
            .unwrap_or_else(|_| panic!("program must run: {src}"));
        it.out.join("|")
    }

    #[test]
    fn process_ids_umask_and_rss_are_numbers() {
        assert_eq!(
            main_output(
                "console.log(typeof process.getuid(), typeof process.geteuid(), typeof process.getgid(), typeof process.getegid(), typeof process.umask(), typeof process.memoryUsage.rss(), process.memoryUsage().rss > 1048576)"
            ),
            "number number number number number number true"
        );
    }

    #[test]
    fn process_kill_own_pid_with_listener_is_delivered_on_the_tick_queue() {
        assert_eq!(
            main_output(
                "process.on('SIGUSR2', (s) => console.log('got', s)); console.log(process.kill(process.pid, 'SIGUSR2')); console.log('sync');"
            ),
            "true|sync|got SIGUSR2"
        );
    }

    #[test]
    fn process_kill_signal_zero_and_bad_arguments_match_node_errors() {
        assert_eq!(
            main_output("console.log(process.kill(process.pid, 0));"),
            "true"
        );
        assert_eq!(
            main_output(
                "try { process.kill(process.pid, 'SIGFOO'); } catch (e) { console.log(e.code); }"
            ),
            "ERR_UNKNOWN_SIGNAL"
        );
        assert_eq!(
            main_output("try { process.kill('1'); } catch (e) { console.log(e.code); }"),
            "ERR_INVALID_ARG_TYPE"
        );
        assert_eq!(
            main_output("try { process.kill(2147483646, 0); } catch (e) { console.log(e.code, e.syscall, e.errno); }"),
            "ESRCH kill -3"
        );
    }

    #[test]
    fn process_env_assignment_reads_back() {
        assert_eq!(
            main_output("process.env.THAW_W4_PROBE = 'hello'; console.log(process.env.THAW_W4_PROBE, typeof process.env.THAW_W4_PROBE); delete process.env.THAW_W4_PROBE; console.log(process.env.THAW_W4_PROBE === undefined);"),
            "hello string|true"
        );
    }

    #[test]
    #[allow(non_snake_case)]
    fn stdin_object_exists_with_isTTY_undefined_off_a_tty() {
        let mut it = Interp::new();
        let expected = if crate::sysio::fd_is_tty(0) {
            "boolean"
        } else {
            "undefined"
        };
        assert_eq!(
            output(
                &mut it,
                "console.log(typeof process.stdin.on, typeof process.stdin.isTTY)"
            ),
            format!("function {expected}")
        );
    }
}
