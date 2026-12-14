// Native worker threads: the thread, mailbox and event primitives under `node:worker_threads` for compiled programs.
//
// A worker is an OS thread that runs a compiled entry function with its own thread-local runtime (arena, promises,
// timers) and, when the program was built with thread-local globals, its own module state. Threads talk through
// mailboxes: a mutex-guarded queue plus an eventfd that is registered as an fd watcher on the receiving thread's
// event loop, so a message is a macrotask and a registered (ref'd) mailbox keeps that loop alive until it is
// unref'd or closed. Messages are opaque text (the Json graph codec on the compiled side).

/// Event kinds delivered to a `WorkerEventFn`.
const WORKER_EVENT_ONLINE: u32 = 0;
const WORKER_EVENT_MESSAGE: u32 = 1;
const WORKER_EVENT_ERROR: u32 = 2;
const WORKER_EVENT_EXIT: u32 = 3;

/// `(context, kind, text, exit code)`; `text` is null for online/exit and valid only during the call.
type WorkerEventFn = extern "C" fn(*mut u8, u32, *const c_char, i32);

enum WorkerEvent {
    Online,
    Message(String),
    Error(String),
    Exit(i32),
    /// Worker side only: stop at the next loop turn (`worker.terminate()`).
    Terminate,
}

/// A queue another thread can push to, with a wake fd the owner's event loop watches (an eventfd on Linux, the read end
/// of a non-blocking self-pipe on other unix systems).
struct Mailbox {
    queue: Mutex<VecDeque<WorkerEvent>>,
    /// The fd the owner watches for readability.
    wake: libc::c_int,
    /// The fd `push` writes to (the same eventfd on Linux).
    wake_write: libc::c_int,
}

/// Clears a mailbox wake fd: one read zeroes an eventfd counter; a pipe is read until it comes back short.
fn clear_wake(fd: libc::c_int) {
    let mut buffer = [0u8; 64];
    loop {
        // SAFETY: reads into a local buffer from a non-blocking wake fd.
        let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if read < buffer.len() as isize {
            break;
        }
    }
}

impl Mailbox {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn new() -> Option<Arc<Mailbox>> {
        // SAFETY: plain eventfd creation; closed in `Drop`.
        let wake = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        (wake >= 0).then(|| Arc::new(Mailbox { queue: Mutex::new(VecDeque::new()), wake, wake_write: wake }))
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn new() -> Option<Arc<Mailbox>> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` has room for the two ends; both are configured and closed in `Drop`.
        unsafe {
            if libc::pipe(fds.as_mut_ptr()) != 0 {
                return None;
            }
            for fd in fds {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                let flags = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        Some(Arc::new(Mailbox { queue: Mutex::new(VecDeque::new()), wake: fds[0], wake_write: fds[1] }))
    }

    fn push(&self, event: WorkerEvent) {
        self.queue.lock().expect("mailbox lock").push_back(event);
        // An eventfd takes an 8-byte counter increment; a pipe takes any byte (a full pipe is already readable).
        let one = 1u64.to_ne_bytes();
        // SAFETY: writes to the wake fd this mailbox owns.
        unsafe { libc::write(self.wake_write, one.as_ptr().cast(), 8) };
    }

    /// The oldest queued event. The wake fd is cleared only when this took the last one (under the queue lock), so
    /// events left behind keep the fd readable and the owner's loop wakes again.
    fn take_one(&self) -> Option<WorkerEvent> {
        let mut queue = self.queue.lock().expect("mailbox lock");
        let event = queue.pop_front();
        if queue.is_empty() {
            clear_wake(self.wake);
        }
        event
    }

    /// Every queued event, after clearing the wake fd.
    fn drain(&self) -> Vec<WorkerEvent> {
        clear_wake(self.wake);
        self.queue.lock().expect("mailbox lock").drain(..).collect()
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        // SAFETY: the wake fds were created by `Mailbox::new` and are closed exactly once.
        unsafe {
            libc::close(self.wake);
            if self.wake_write != self.wake {
                libc::close(self.wake_write);
            }
        }
    }
}

/// The address of a worker's thread-local stop byte (`__thaw_worker_stop` of the compiled program), registered by the
/// program's C `main` on the worker thread. Loop back-edges and `catch` entries of programs that need to interrupt
/// synchronous code poll it; any thread may raise it while the worker is alive (the lock orders the write before the
/// thread's TLS goes away).
struct StopFlag {
    addr: Mutex<usize>,
}

impl StopFlag {
    fn raise(&self) {
        let addr = *self.addr.lock().expect("stop flag lock");
        if addr != 0 {
            // SAFETY: `addr` is the address of a live byte on the worker thread (cleared under the lock before it exits).
            unsafe { (*(addr as *const std::sync::atomic::AtomicU8)).store(1, std::sync::atomic::Ordering::Relaxed) };
        }
    }
}

/// What the spawning thread keeps per worker.
struct WorkerHandle {
    stop: Arc<StopFlag>,
    inbox: Arc<Mailbox>,
    outbox: Arc<Mailbox>,
    join: Option<thread::JoinHandle<()>>,
    /// `None` for a handle driven by `thaw_worker_poll` (no loop watcher: the poller's own timer keeps the loop alive).
    callback: Option<WorkerEventFn>,
    context: *mut u8,
    watcher: Option<u64>,
    /// Events drained from `inbox` but not yet polled.
    pending: VecDeque<WorkerEvent>,
}

/// The worker's unref'd mailbox watcher: clears the wake counter (the queue keeps its events for the poller or the port
/// listener) and, when a terminate request is queued, stops the worker's loop with exit code 1.
extern "C" fn worker_terminate_watch(_context: *mut u8, _events: i16) {
    let Some(inbox) = WORKER_SELF.with(|state| state.borrow().as_ref().map(|worker| Arc::clone(&worker.inbox))) else {
        return;
    };
    clear_wake(inbox.wake);
    let terminate = inbox.queue.lock().expect("mailbox lock").iter().any(|event| matches!(event, WorkerEvent::Terminate));
    if terminate {
        STOP_REQUESTED.with(|stop| stop.set(true));
        WORKER_SELF.with(|state| {
            if let Some(worker) = state.borrow_mut().as_mut() {
                worker.exit_code = 1;
                worker.terminated = true;
            }
        });
        thaw_runtime_abort_pending_work();
    }
}

/// Passed (leaked, then reclaimed) as the fd watcher context.
struct WatchContext {
    handle: u64,
}

/// The state of the thread that is itself a worker.
struct WorkerSelf {
    stop: Arc<StopFlag>,
    thread_id: u64,
    /// 0: the program's own entry; n > 0: the n-th separate worker file (a lazy module of the same program).
    entry_id: u64,
    data: CString,
    to_parent: Arc<Mailbox>,
    inbox: Arc<Mailbox>,
    callback: Option<(WorkerEventFn, *mut u8)>,
    watcher: Option<u64>,
    exit_code: i32,
    terminated: bool,
}

thread_local! {
    static WORKER_HANDLES: RefCell<HashMap<u64, WorkerHandle>> = RefCell::new(HashMap::new());
    static WORKER_SELF: RefCell<Option<WorkerSelf>> = const { RefCell::new(None) };
}

static NEXT_WORKER_HANDLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Thread ids: 0 is the main thread, workers count up from 1 (Node's `threadId`).
static NEXT_THREAD_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Port handles share the handle space of workers (`thaw_worker_post` / `poll` / `watch` take either) above this base.
const PORT_BASE: u64 = 1 << 40;
static NEXT_PORT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(PORT_BASE);

/// One end of a `MessageChannel`: its inbox is the peer's `postMessage` target. Any thread may watch or poll it (a
/// transferred port keeps its mailbox; only the watching thread changes).
struct PortState {
    inbox: Arc<Mailbox>,
    /// Events drained from the inbox but not yet polled.
    pending: Mutex<VecDeque<WorkerEvent>>,
}

fn port_table() -> &'static Mutex<HashMap<u64, Arc<PortState>>> {
    static PORTS: std::sync::OnceLock<Mutex<HashMap<u64, Arc<PortState>>>> = std::sync::OnceLock::new();
    PORTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn port_state(id: u64) -> Option<Arc<PortState>> {
    port_table().lock().expect("port table lock").get(&id).cloned()
}

/// A new `MessageChannel`: returns the id of port1; port2 is the id + 1. 0 when the mailboxes could not be created.
#[no_mangle]
pub extern "C" fn thaw_port_pair() -> f64 {
    let (Some(a), Some(b)) = (Mailbox::new(), Mailbox::new()) else {
        return 0.0;
    };
    let id = NEXT_PORT.fetch_add(2, std::sync::atomic::Ordering::Relaxed);
    let mut table = port_table().lock().expect("port table lock");
    table.insert(id, Arc::new(PortState { inbox: a, pending: Mutex::new(VecDeque::new()) }));
    table.insert(id + 1, Arc::new(PortState { inbox: b, pending: Mutex::new(VecDeque::new()) }));
    id as f64
}

/// `port.close()`: the peer's `close` event is queued, and this end is forgotten once both ends closed.
#[no_mangle]
pub extern "C" fn thaw_port_close(id: f64) {
    let id = id as u64;
    remove_closure_watch(id);
    if let Some(peer) = port_state(id ^ 1) {
        peer.inbox.push(WorkerEvent::Exit(0));
    }
}

/// The next event of a port as `thaw_worker_poll` kinds (2 message, 4 close), or 0.
fn poll_port(state: &PortState) -> Option<(u32, String)> {
    let mut pending = state.pending.lock().expect("port pending lock");
    if pending.is_empty() {
        pending.extend(state.inbox.drain());
    }
    match pending.pop_front()? {
        WorkerEvent::Message(text) => Some((WORKER_EVENT_MESSAGE + 1, text)),
        WorkerEvent::Exit(_) => Some((WORKER_EVENT_EXIT + 1, String::new())),
        _ => Some((0, String::new())),
    }
}

/// An entry that is a worker has `isMainThread === false`.
#[no_mangle]
pub extern "C" fn thaw_worker_is_main() -> f64 {
    f64::from(u8::from(WORKER_SELF.with(|state| state.borrow().is_none())))
}

#[no_mangle]
pub extern "C" fn thaw_worker_thread_id() -> f64 {
    WORKER_SELF.with(|state| state.borrow().as_ref().map_or(0, |worker| worker.thread_id)) as f64
}

/// The `workerData` graph text of this worker (empty on the main thread); valid for the thread's lifetime.
#[no_mangle]
pub extern "C" fn thaw_worker_data() -> *const c_char {
    WORKER_SELF.with(|state| {
        state.borrow().as_ref().map_or(c"".as_ptr(), |worker| worker.data.as_ptr())
    })
}

fn deliver_worker_event(callback: WorkerEventFn, context: *mut u8, event: &WorkerEvent) {
    match event {
        WorkerEvent::Online => callback(context, WORKER_EVENT_ONLINE, std::ptr::null(), 0),
        WorkerEvent::Message(text) | WorkerEvent::Error(text) => {
            let kind = if matches!(event, WorkerEvent::Message(_)) { WORKER_EVENT_MESSAGE } else { WORKER_EVENT_ERROR };
            if let Ok(text) = CString::new(text.as_str()) {
                callback(context, kind, text.as_ptr(), 0);
            }
        }
        WorkerEvent::Exit(code) => callback(context, WORKER_EVENT_EXIT, std::ptr::null(), *code),
        WorkerEvent::Terminate => {}
    }
}

/// The parent's watcher callback: a worker's mailbox became readable.
extern "C" fn parent_mailbox_ready(context: *mut u8, _events: i16) {
    // SAFETY: `context` is the leaked `WatchContext` of `thaw_worker_spawn`, alive while the watcher is registered.
    let handle = unsafe { (*context.cast::<WatchContext>()).handle };
    let Some((inbox, Some(callback), user)) = WORKER_HANDLES.with(|handles| {
        handles.borrow().get(&handle).map(|worker| (Arc::clone(&worker.inbox), worker.callback, worker.context))
    }) else {
        return;
    };
    for event in inbox.drain() {
        let exited = matches!(event, WorkerEvent::Exit(_));
        deliver_worker_event(callback, user, &event);
        if exited {
            finish_worker_handle(handle);
            return;
        }
    }
}

/// The worker has exited and its `exit` event was delivered: stop watching, join the thread, forget the handle.
fn finish_worker_handle(handle: u64) {
    remove_closure_watch(handle);
    let removed = WORKER_HANDLES.with(|handles| handles.borrow_mut().remove(&handle));
    if let Some(mut worker) = removed {
        if let Some(watcher) = worker.watcher.take() {
            thaw_runtime_unwatch_fd(watcher);
        }
        if let Some(join) = worker.join.take() {
            let _ = join.join();
        }
    }
}

/// Starts a worker thread running `entry` and returns its handle (0 when the thread could not start). `data` is the
/// `workerData` graph text. `callback(context, kind, text, code)` runs on the calling thread's event loop for the
/// worker's online / message / error / exit events, in that order; the registered mailbox keeps the loop alive
/// until `exit` (or `thaw_worker_set_ref(handle, 0)`).
#[no_mangle]
pub extern "C" fn thaw_worker_spawn(entry: extern "C" fn() -> i32, data: *const c_char, callback: WorkerEventFn, context: *mut u8) -> u64 {
    spawn_worker(entry, 0, data, Some(callback), context)
}

/// The compiled program's own entry (`main`), registered at startup by programs that spawn themselves.
static WORKER_SELF_ENTRY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[no_mangle]
pub extern "C" fn thaw_worker_register_entry(entry: extern "C" fn() -> i32) {
    WORKER_SELF_ENTRY.store(entry as usize, std::sync::atomic::Ordering::Release);
}

/// `new Worker(file, { workerData })` for a worker of the compiled program itself: a worker thread re-running the
/// registered entry. `entry_id` 0 is the program's own entry (`__filename`); n > 0 is the n-th separate worker file, which
/// the program's boot code dispatches on (`thaw_worker_entry_id`). Events are read with `thaw_worker_poll`.
/// 0 when no entry is registered or the thread did not start.
#[no_mangle]
pub extern "C" fn thaw_worker_spawn_entry(entry_id: f64, data: *const c_char) -> f64 {
    let entry = WORKER_SELF_ENTRY.load(std::sync::atomic::Ordering::Acquire);
    if entry == 0 {
        return 0.0;
    }
    // SAFETY: the address of an `extern "C" fn() -> i32` stored by `thaw_worker_register_entry`.
    let entry: extern "C" fn() -> i32 = unsafe { std::mem::transmute(entry) };
    spawn_worker(entry, entry_id as u64, data, None, std::ptr::null_mut()) as f64
}

/// The entry id of this worker thread (0 on the main thread and for the program's own entry).
#[no_mangle]
pub extern "C" fn thaw_worker_entry_id() -> f64 {
    WORKER_SELF.with(|state| state.borrow().as_ref().map_or(0, |worker| worker.entry_id)) as f64
}

thread_local! {
    /// `resourceLimits.maxOldGenerationSizeMb` of the next worker this thread spawns (0 = none).
    static NEXT_LIMIT_MB: Cell<usize> = const { Cell::new(0) };
}

/// Sets the memory limit (MB) of the next `thaw_worker_spawn_entry`.
#[no_mangle]
pub extern "C" fn thaw_worker_set_next_limit(megabytes: f64) {
    NEXT_LIMIT_MB.with(|limit| limit.set(if megabytes.is_finite() && megabytes > 0.0 { megabytes as usize } else { 0 }));
}

/// Raises this worker thread's own stop flag (a no-op on the main thread or without a registered flag).
fn raise_own_stop() {
    if let Some(stop) = WORKER_SELF.with(|state| state.borrow().as_ref().map(|worker| Arc::clone(&worker.stop))) {
        stop.raise();
    }
}

/// Registers the address of the program's thread-local stop byte for the calling worker thread.
#[no_mangle]
pub extern "C" fn thaw_worker_register_stop_flag(flag: *mut u8) {
    if let Some(stop) = WORKER_SELF.with(|state| state.borrow().as_ref().map(|worker| Arc::clone(&worker.stop))) {
        *stop.addr.lock().expect("stop flag lock") = flag as usize;
    }
}

/// The arena's limit hook on a worker thread: report `ERR_WORKER_OUT_OF_MEMORY` and stop the worker (exit code 1).
extern "C" fn worker_out_of_memory() {
    let to_parent = WORKER_SELF.with(|state| {
        state.borrow_mut().as_mut().map(|worker| {
            worker.exit_code = 1;
            Arc::clone(&worker.to_parent)
        })
    });
    if let Some(to_parent) = to_parent {
        to_parent.push(WorkerEvent::Error("Error [ERR_WORKER_OUT_OF_MEMORY]: Worker terminated due to reaching memory limit: JS heap out of memory".into()));
    }
    STOP_REQUESTED.with(|stop| stop.set(true));
    raise_own_stop();
    thaw_runtime_abort_pending_work();
}

fn spawn_worker(entry: extern "C" fn() -> i32, entry_id: u64, data: *const c_char, callback: Option<WorkerEventFn>, context: *mut u8) -> u64 {
    let limit_mb = NEXT_LIMIT_MB.with(|limit| limit.replace(0));
    let (Some(inbox), Some(outbox)) = (Mailbox::new(), Mailbox::new()) else {
        return 0;
    };
    let data = if data.is_null() {
        CString::default()
    } else {
        // SAFETY: the caller passes a NUL-terminated graph text.
        unsafe { std::ffi::CStr::from_ptr(data) }.to_owned()
    };
    let thread_id = NEXT_THREAD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (worker_to_parent, worker_inbox) = (Arc::clone(&inbox), Arc::clone(&outbox));
    let stop = Arc::new(StopFlag { addr: Mutex::new(0) });
    let worker_stop = Arc::clone(&stop);
    let spawned = thread::Builder::new().name(format!("thaw-worker-{thread_id}")).stack_size(64 << 20).spawn(move || {
        let wake = worker_inbox.wake;
        if limit_mb > 0 {
            thaw_arena::thaw_arena_set_memory_limit(limit_mb << 20, worker_out_of_memory);
        }
        WORKER_SELF.with(|state| {
            *state.borrow_mut() = Some(WorkerSelf {
                stop: Arc::clone(&worker_stop),
                thread_id,
                entry_id,
                data,
                to_parent: Arc::clone(&worker_to_parent),
                inbox: worker_inbox,
                callback: None,
                watcher: None,
                exit_code: 0,
                terminated: false,
            });
        });
        // A `terminate()` request ends the worker's loop even when nothing polls its port (it does not keep the loop alive).
        thaw_runtime_watch_fd_unref(wake, THAW_FD_READABLE, worker_terminate_watch, std::ptr::null_mut());
        worker_to_parent.push(WorkerEvent::Online);
        let status = entry();
        *worker_stop.addr.lock().expect("stop flag lock") = 0;
        // The entry's own event loop has run to idle: report how it ended (an explicit `process.exit` code wins).
        let code = WORKER_SELF.with(|state| state.borrow().as_ref().map_or(status, |worker| if worker.exit_code != 0 { worker.exit_code } else { status }));
        worker_to_parent.push(WorkerEvent::Exit(code));
    });
    let Ok(join) = spawned else {
        return 0;
    };
    let handle = NEXT_WORKER_HANDLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let watch = Box::into_raw(Box::new(WatchContext { handle })).cast::<u8>();
    let watcher = if callback.is_some() {
        thaw_runtime_watch_fd(inbox.wake, THAW_FD_READABLE, parent_mailbox_ready, watch)
    } else {
        0
    };
    WORKER_HANDLES.with(|handles| {
        handles.borrow_mut().insert(
            handle,
            WorkerHandle { stop, inbox, outbox, join: Some(join), callback, context, watcher: (watcher != 0).then_some(watcher), pending: VecDeque::new() },
        );
    });
    handle
}

/// Posts a message to worker `handle`; handle 0 posts from a worker to its parent. 1 when queued.
#[no_mangle]
pub extern "C" fn thaw_worker_post(handle: f64, message: *const c_char) -> f64 {
    f64::from(post_to_worker(handle as u64, message))
}

fn post_to_worker(handle: u64, message: *const c_char) -> u8 {
    if message.is_null() {
        return 0;
    }
    // SAFETY: the caller passes a NUL-terminated graph text.
    let text = unsafe { std::ffi::CStr::from_ptr(message) }.to_string_lossy().into_owned();
    if handle >= PORT_BASE {
        return match port_state(handle ^ 1) {
            Some(peer) => {
                peer.inbox.push(WorkerEvent::Message(text));
                1
            }
            None => 0,
        };
    }
    if handle == 0 {
        return WORKER_SELF.with(|state| match state.borrow().as_ref() {
            Some(worker) => {
                worker.to_parent.push(WorkerEvent::Message(text));
                1
            }
            None => 0,
        });
    }
    WORKER_HANDLES.with(|handles| match handles.borrow().get(&handle) {
        Some(worker) => {
            worker.outbox.push(WorkerEvent::Message(text));
            1
        }
        None => 0,
    })
}

/// On a worker thread: forwards an uncaught error's text to the parent as an `error` event and marks the worker's exit
/// code 1. False on the main thread (the caller prints it).
fn worker_forward_uncaught(text: &str) -> bool {
    WORKER_SELF.with(|state| match state.borrow_mut().as_mut() {
        // A stopped worker (`process.exit`, `terminate`, a memory limit) unwinds through the stop sentinel: not an error.
        Some(_) if thread_stop_requested() => true,
        Some(worker) => {
            worker.to_parent.push(WorkerEvent::Error(text.to_string()));
            worker.exit_code = 1;
            true
        }
        None => false,
    })
}

/// Reports an uncaught error of this worker to its parent (`worker.on('error')`).
///
/// # Safety
/// `text` must be null or point to a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn thaw_worker_report_error(text: *const c_char) {
    if text.is_null() {
        return;
    }
    // SAFETY: the caller passes a NUL-terminated text.
    let text = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy().into_owned();
    WORKER_SELF.with(|state| {
        if let Some(worker) = state.borrow().as_ref() {
            worker.to_parent.push(WorkerEvent::Error(text));
        }
    });
}

/// `worker.terminate()`: asks the worker to stop at its next loop turn. The `exit` event follows (code 1).
#[no_mangle]
pub extern "C" fn thaw_worker_terminate(handle: f64) {
    let handle = handle as u64;
    WORKER_HANDLES.with(|handles| {
        if let Some(worker) = handles.borrow().get(&handle) {
            worker.outbox.push(WorkerEvent::Terminate);
            worker.stop.raise();
        }
    });
}

/// `worker.ref()` / `worker.unref()`: whether the worker keeps the parent's loop alive.
#[no_mangle]
pub extern "C" fn thaw_worker_set_ref(handle: f64, referenced: f64) {
    let (handle, referenced) = (handle as u64, referenced as u8);
    let reregister = WORKER_HANDLES.with(|handles| {
        let mut handles = handles.borrow_mut();
        let worker = handles.get_mut(&handle)?;
        if referenced == 0 {
            if let Some(watcher) = worker.watcher.take() {
                thaw_runtime_unwatch_fd(watcher);
            }
            None
        } else if worker.watcher.is_none() {
            Some(worker.inbox.wake)
        } else {
            None
        }
    });
    if let Some(wake) = reregister {
        let watch = Box::into_raw(Box::new(WatchContext { handle })).cast::<u8>();
        let watcher = thaw_runtime_watch_fd(wake, THAW_FD_READABLE, parent_mailbox_ready, watch);
        WORKER_HANDLES.with(|handles| {
            if let Some(worker) = handles.borrow_mut().get_mut(&handle) {
                worker.watcher = (watcher != 0).then_some(watcher);
            }
        });
    }
}

/// The worker's own mailbox became readable: messages go to the registered `parentPort` listener; a terminate request
/// ends the loop.
extern "C" fn worker_mailbox_ready(_context: *mut u8, _events: i16) {
    let Some((inbox, listener)) = WORKER_SELF.with(|state| {
        state.borrow().as_ref().map(|worker| (Arc::clone(&worker.inbox), worker.callback))
    }) else {
        return;
    };
    for event in inbox.drain() {
        match event {
            WorkerEvent::Terminate => {
                WORKER_SELF.with(|state| {
                    if let Some(worker) = state.borrow_mut().as_mut() {
                        worker.exit_code = 1;
                        worker.terminated = true;
                        if let Some(watcher) = worker.watcher.take() {
                            thaw_runtime_unwatch_fd(watcher);
                        }
                    }
                });
                thaw_runtime_abort_pending_work();
                return;
            }
            other => {
                if let Some((callback, context)) = listener {
                    deliver_worker_event(callback, context, &other);
                }
            }
        }
    }
}

/// Worker side: `parentPort.on('message', ...)`. Registers the listener and ref's the worker's loop until
/// `thaw_worker_parent_set_ref(0)` or `thaw_worker_exit`. 1 when registered.
#[no_mangle]
pub extern "C" fn thaw_worker_listen_parent(callback: WorkerEventFn, context: *mut u8) -> u8 {
    let wake = WORKER_SELF.with(|state| {
        let mut state = state.borrow_mut();
        let worker = state.as_mut()?;
        worker.callback = Some((callback, context));
        worker.watcher.is_none().then(|| worker.inbox.wake)
    });
    if let Some(wake) = wake {
        let watcher = thaw_runtime_watch_fd(wake, THAW_FD_READABLE, worker_mailbox_ready, std::ptr::null_mut());
        WORKER_SELF.with(|state| {
            if let Some(worker) = state.borrow_mut().as_mut() {
                worker.watcher = (watcher != 0).then_some(watcher);
            }
        });
    }
    1
}

/// Worker side: `parentPort.unref()` / `ref()`; closing the port is `unref` plus dropping the listener.
#[no_mangle]
pub extern "C" fn thaw_worker_parent_set_ref(referenced: f64) {
    if referenced as u8 == 0 {
        WORKER_SELF.with(|state| {
            if let Some(worker) = state.borrow_mut().as_mut() {
                if let Some(watcher) = worker.watcher.take() {
                    thaw_runtime_unwatch_fd(watcher);
                }
            }
        });
    } else {
        let callback = WORKER_SELF.with(|state| state.borrow().as_ref().and_then(|worker| worker.callback));
        if let Some((callback, context)) = callback {
            thaw_worker_listen_parent(callback, context);
        }
    }
}

/// `process.exit(code)` inside a worker: the loop ends and the worker's exit code is `code`.
#[no_mangle]
pub extern "C" fn thaw_worker_exit(code: f64) {
    let code = code as i32;
    STOP_REQUESTED.with(|stop| stop.set(true));
    raise_own_stop();
    WORKER_SELF.with(|state| {
        if let Some(worker) = state.borrow_mut().as_mut() {
            worker.exit_code = code;
            if let Some(watcher) = worker.watcher.take() {
                thaw_runtime_unwatch_fd(watcher);
            }
        }
    });
    thaw_runtime_abort_pending_work();
}

/// A compiled closure that pumps a mailbox: `() => void`, run on the owning thread's event loop when the mailbox wakes.
struct ClosureWatch {
    watcher: u64,
    closure: usize,
    _root: Option<thaw_arena::ArenaRoot>,
}

thread_local! {
    /// Mailbox pump closures by worker handle (0 is this worker's own parent port).
    static CLOSURE_WATCHES: RefCell<HashMap<u64, ClosureWatch>> = RefCell::new(HashMap::new());
}

extern "C" fn closure_watch_ready(context: *mut u8, _events: i16) {
    let closure = context as usize as *const std::ffi::c_void;
    // SAFETY: a compiled closure is `[code pointer][captures...]` and its code takes the closure address first.
    unsafe {
        let code = *(closure as *const *const std::ffi::c_void);
        let call: unsafe extern "C" fn(*const std::ffi::c_void) = std::mem::transmute(code);
        call(closure);
    }
    thaw_runtime_callback_exception_check();
}

fn mailbox_wake(handle: u64) -> Option<libc::c_int> {
    if handle >= PORT_BASE {
        port_state(handle).map(|port| port.inbox.wake)
    } else if handle == 0 {
        WORKER_SELF.with(|state| state.borrow().as_ref().map(|worker| worker.inbox.wake))
    } else {
        WORKER_HANDLES.with(|handles| handles.borrow().get(&handle).map(|worker| worker.inbox.wake))
    }
}

fn register_closure_watch(handle: u64, closure: usize, referenced: bool) -> bool {
    let Some(wake) = mailbox_wake(handle) else {
        return false;
    };
    let context = closure as *mut u8;
    let watcher = if referenced {
        thaw_runtime_watch_fd(wake, THAW_FD_READABLE, closure_watch_ready, context)
    } else {
        thaw_runtime_watch_fd_unref(wake, THAW_FD_READABLE, closure_watch_ready, context)
    };
    if watcher == 0 {
        return false;
    }
    let root = thaw_arena::contains_allocation(closure).then(|| thaw_arena::ArenaRoot::new(closure));
    CLOSURE_WATCHES.with(|watches| watches.borrow_mut().insert(handle, ClosureWatch { watcher, closure, _root: root }));
    true
}

fn remove_closure_watch(handle: u64) -> Option<usize> {
    let watch = CLOSURE_WATCHES.with(|watches| watches.borrow_mut().remove(&handle))?;
    thaw_runtime_unwatch_fd(watch.watcher);
    Some(watch.closure)
}

/// Runs `closure` (a `() => void` that polls the mailbox) whenever mailbox `handle` wakes (0 is this worker's own
/// parent port); `referenced` keeps the event loop alive until `thaw_worker_unwatch` or the worker's exit.
#[no_mangle]
pub extern "C" fn thaw_worker_watch(handle: f64, closure: *const std::ffi::c_void, referenced: f64) -> f64 {
    let handle = handle as u64;
    remove_closure_watch(handle);
    f64::from(u8::from(!closure.is_null() && register_closure_watch(handle, closure as usize, referenced != 0.0)))
}

#[no_mangle]
pub extern "C" fn thaw_worker_unwatch(handle: f64) {
    remove_closure_watch(handle as u64);
}

/// `worker.ref()` / `worker.unref()` (and the `parentPort` equivalents) for a watched mailbox.
#[no_mangle]
pub extern "C" fn thaw_worker_watch_set_ref(handle: f64, referenced: f64) {
    let handle = handle as u64;
    if let Some(closure) = remove_closure_watch(handle) {
        register_closure_watch(handle, closure, referenced != 0.0);
    }
}

thread_local! {
    /// This worker was asked to stop (`terminate()` / `process.exit()`): host loops that interleave their own work (thaw-js)
    /// see it through `thaw_runtime_callback_failed` and return.
    static STOP_REQUESTED: Cell<bool> = const { Cell::new(false) };
}

fn thread_stop_requested() -> bool {
    STOP_REQUESTED.with(Cell::get)
}

thread_local! {
    /// The text and code of the event `thaw_worker_poll` returned last.
    static POLLED_EVENT: RefCell<(CString, i32)> = RefCell::new((CString::default(), 0));
}

/// Poll event kinds: 0 none, then the `WORKER_EVENT_*` kinds plus one, and 5 for "terminate requested".
const WORKER_POLL_TERMINATE: u32 = 5;

/// The next event of worker `handle` (0 = this worker's own parent port), or 0 when none is pending. The text and exit
/// code of the event are read with `thaw_worker_event_text` / `thaw_worker_event_code`.
#[no_mangle]
pub extern "C" fn thaw_worker_poll(handle: f64) -> f64 {
    let handle = handle as u64;
    if handle >= PORT_BASE {
        let Some((kind, text)) = port_state(handle).and_then(|port| poll_port(&port)) else {
            return 0.0;
        };
        POLLED_EVENT.with(|slot| *slot.borrow_mut() = (CString::new(text).unwrap_or_default(), 0));
        return f64::from(kind);
    }
    let event = if handle == 0 {
        WORKER_SELF.with(|state| state.borrow().as_ref()?.inbox.take_one())
    } else {
        WORKER_HANDLES.with(|handles| {
            let mut handles = handles.borrow_mut();
            let worker = handles.get_mut(&handle)?;
            worker.pending.pop_front().or_else(|| worker.inbox.take_one())
        })
    };
    let Some(event) = event else {
        return 0.0;
    };
    let (kind, text, code) = match event {
        WorkerEvent::Online => (WORKER_EVENT_ONLINE + 1, String::new(), 0),
        WorkerEvent::Message(text) => (WORKER_EVENT_MESSAGE + 1, text, 0),
        WorkerEvent::Error(text) => (WORKER_EVENT_ERROR + 1, text, 0),
        WorkerEvent::Exit(code) => (WORKER_EVENT_EXIT + 1, String::new(), code),
        WorkerEvent::Terminate => (WORKER_POLL_TERMINATE, String::new(), 0),
    };
    if kind == WORKER_EVENT_EXIT + 1 {
        finish_worker_handle(handle);
    }
    if kind == WORKER_POLL_TERMINATE {
        // `worker.terminate()` ends the worker with exit code 1 once its loop winds down.
        STOP_REQUESTED.with(|stop| stop.set(true));
        WORKER_SELF.with(|state| {
            if let Some(worker) = state.borrow_mut().as_mut() {
                worker.exit_code = 1;
                worker.terminated = true;
            }
        });
    }
    POLLED_EVENT.with(|slot| *slot.borrow_mut() = (CString::new(text).unwrap_or_default(), code));
    f64::from(kind)
}

#[no_mangle]
pub extern "C" fn thaw_worker_event_text() -> *const c_char {
    POLLED_EVENT.with(|slot| slot.borrow().0.as_ptr())
}

#[no_mangle]
pub extern "C" fn thaw_worker_event_code() -> f64 {
    POLLED_EVENT.with(|slot| f64::from(slot.borrow().1))
}

/// Marker the shim declares when the program interrupts worker code (compiled code polls the stop byte); never called.
#[no_mangle]
pub extern "C" fn thaw_worker_stop_polls() {}

#[cfg(test)]
mod mailbox_tests {
    use super::*;

    fn readable(fd: libc::c_int) -> bool {
        let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: polls one valid fd without blocking.
        unsafe { libc::poll(&mut poll, 1, 0) > 0 }
    }

    fn message(text: &str) -> WorkerEvent {
        WorkerEvent::Message(text.to_string())
    }

    fn text(event: Option<WorkerEvent>) -> Option<String> {
        match event {
            Some(WorkerEvent::Message(text)) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn take_one_keeps_the_wake_fd_readable_until_the_queue_is_empty() {
        let mailbox = Mailbox::new().expect("mailbox");
        assert!(!readable(mailbox.wake));
        for name in ["a", "b", "c"] {
            mailbox.push(message(name));
        }
        assert!(readable(mailbox.wake));
        assert_eq!(text(mailbox.take_one()).as_deref(), Some("a"));
        assert!(readable(mailbox.wake), "events remain, so the owner must be woken again");
        assert_eq!(text(mailbox.take_one()).as_deref(), Some("b"));
        // A push between polls queues behind the leftover (order is preserved) and keeps the fd readable.
        mailbox.push(message("d"));
        assert_eq!(text(mailbox.take_one()).as_deref(), Some("c"));
        assert!(readable(mailbox.wake));
        assert_eq!(text(mailbox.take_one()).as_deref(), Some("d"));
        assert!(!readable(mailbox.wake), "the last event clears the fd");
        assert!(mailbox.take_one().is_none());
        assert!(!readable(mailbox.wake));
        mailbox.push(message("e"));
        assert!(readable(mailbox.wake));
        assert_eq!(text(mailbox.take_one()).as_deref(), Some("e"));
    }

    #[test]
    fn drain_takes_everything_in_order_and_clears_the_fd() {
        let mailbox = Mailbox::new().expect("mailbox");
        mailbox.push(message("x"));
        mailbox.push(message("y"));
        let drained: Vec<_> = mailbox.drain().into_iter().map(|event| text(Some(event))).collect();
        assert_eq!(drained, vec![Some("x".to_string()), Some("y".to_string())]);
        assert!(!readable(mailbox.wake));
    }
}
