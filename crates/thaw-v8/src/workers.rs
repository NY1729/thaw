//! `node:worker_threads` on V8: one OS thread and one isolate per worker, under thaw-js's `worker_threads.js`,
//! `worker_bootstrap.js` and `worker_wire.js`. Messages cross threads as the wire strings of `worker_wire.js`; a
//! `SharedArrayBuffer` crosses as its V8 backing store. A port of thaw-js's `worker.rs` without SHARE_ENV, CPU and
//! heap figures, heap snapshots and profiles (a program that names them runs on thaw-js, `build.rs`).
//! The parent side is this thread's `STATE.workers`, the worker side its `STATE.side`; the event loop drains both.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsRawFd;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::host::{natives, num, ret, Scope};

/// The worker-side bootstrap, run in the worker's own realm before its source.
const BOOTSTRAP: &str = include_str!("../../thaw-js/src/web/worker_bootstrap.js");
const OPAQUE_ERROR: &str = r#"{"root":{"v":"uncaught exception"},"nodes":[]}"#;
const OOM_WIRE: &str = r#"{"root":{"r":0},"nodes":[{"t":"Error","n":"Error","m":"Worker terminated due to reaching memory limit: JS heap out of memory","k":"ERR_WORKER_OUT_OF_MEMORY"}]}"#;
/// Native stack of a worker thread; V8 keeps its own, smaller, script stack limit inside it.
const STACK: usize = 16 << 20;

// ----- waking a sleeping loop -----

/// The write end of the pipe a thread's event loop polls.
type Wake = Arc<PipeWriter>;

fn wake(to: &Wake) {
    // full pipe: a wake is pending already
    let _ = (&**to).write(&[1]);
}

fn wake_pipe() -> (PipeReader, Wake) {
    let (read, write) = std::io::pipe().expect("worker wake pipe");
    for fd in [read.as_raw_fd(), write.as_raw_fd()] {
        // SAFETY: setting a flag on an fd just opened here.
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }
    (read, Arc::new(write))
}

// ----- stopping a worker -----

/// `terminate()`, `process.exit` and the heap limit: the flag the loop checks and the isolate to interrupt.
#[derive(Default)]
struct Stop {
    flag: AtomicBool,
    oom: AtomicBool,
    /// `process.exit`'s code; -1 for `terminate()`.
    code: AtomicI32,
    isolate: Mutex<Option<v8::IsolateHandle>>,
}

impl Stop {
    fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
        if let Some(isolate) = locked(&self.isolate).as_ref() {
            isolate.terminate_execution();
        }
    }
}

// ----- messages -----

enum Cmd {
    Message(String),
    /// Stdin bytes as hex, and whether this is the end of the stream.
    Stdin(String, bool),
    Terminate,
    /// `postMessageToThread` from thread `source`, and the sender's ack id.
    Thread(u32, u32, String),
    /// The answer to a `postMessageToThread` this worker sent: ack id, status, error wire.
    ThreadAck(u32, String, String),
    /// A message to the port end at this address (routed by the main thread, see `PORT_ROUTES`).
    Port(u64, String),
    PortClose(u64),
}

enum Evt {
    Online,
    Message(String),
    Error(String),
    Exit(i32),
    /// Captured stdout (fd 1) or stderr (fd 2) bytes as hex.
    Stdio(u8, String),
    Thread(u32, String),
    ThreadAck(u32, String, String),
    Port(u64, String),
    PortClose(u64),
}

struct Worker {
    tx: Sender<Cmd>,
    rx: Receiver<Evt>,
    wake: Wake,
    stop: Arc<Stop>,
    refd: bool,
    exited: bool,
    /// The worker's loop has run dry: its `exit` is imminent.
    winding: Arc<AtomicBool>,
    token: u64,
    join: Option<JoinHandle<()>>,
}

impl Worker {
    fn send(&self, cmd: Cmd) -> bool {
        match self.tx.send(cmd) {
            Ok(()) => {
                wake(&self.wake);
                true
            }
            Err(mpsc::SendError(lost)) => {
                release_cmd(&lost);
                false
            }
        }
    }
}

struct Side {
    rx: Receiver<Cmd>,
    tx: Sender<Evt>,
    parent_wake: Wake,
    /// This worker's port token, the main thread's (the hub) and the spawning realm's.
    token: u64,
    hub: u64,
    parent: u64,
    thread_id: u32,
    ids: Arc<AtomicU32>,
    stop: Arc<Stop>,
    /// parentPort has a referenced `message` listener (set by the bootstrap).
    alive: bool,
    winding: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    next: u32,
    workers: BTreeMap<u32, Worker>,
    side: Option<Side>,
    /// A referenced port this realm listens on keeps the loop alive (set by messaging.js).
    ports_live: bool,
    /// This thread's port token as the main thread (allocated on first use).
    token: u64,
    /// `port` events for this realm's own ports, delivered by the next poll.
    local: Vec<String>,
    ids: Arc<AtomicU32>,
    /// The main thread's inbox for `postMessageToThread` from threads below its children.
    inbox: Option<Receiver<Cmd>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    /// This thread's wake pipe, once it has a worker or is one.
    static WAKE: RefCell<Option<(PipeReader, Wake)>> = const { RefCell::new(None) };
    /// The heap limit of the isolate this thread is about to create (0: V8's default).
    pub(crate) static HEAP_LIMIT: Cell<usize> = const { Cell::new(0) };
}

fn with<T>(work: impl FnOnce(&mut State) -> T) -> T {
    STATE.with(|s| work(&mut s.borrow_mut()))
}

fn my_wake() -> Wake {
    WAKE.with(|w| w.borrow_mut().get_or_insert_with(wake_pipe).1.clone())
}

/// The fd the event loop polls so that another thread's send ends its sleep.
pub(crate) fn wake_fd() -> Option<i32> {
    WAKE.with(|w| w.borrow().as_ref().map(|(read, _)| read.as_raw_fd()))
}

pub(crate) fn drain_wake() {
    WAKE.with(|w| {
        if let Some((read, _)) = w.borrow().as_ref() {
            let mut read = read;
            while matches!(read.read(&mut [0; 64]), Ok(1..)) {}
        }
    });
}

pub(crate) fn is_worker() -> bool {
    STATE.with(|s| s.try_borrow().is_ok_and(|s| s.side.is_some()))
}

/// This worker was told to stop: its loop ends and what its script throws on the way is not an error.
pub(crate) fn interrupted() -> bool {
    STATE.with(|s| {
        s.try_borrow().is_ok_and(|s| {
            s.side
                .as_ref()
                .is_some_and(|side| side.stop.flag.load(Ordering::SeqCst))
        })
    })
}

/// A `SharedArrayBuffer` has crossed threads: a notify from another thread posts a task that wakes no fd.
static SHARED: AtomicBool = AtomicBool::new(false);

/// Whether the loop must look again shortly for another thread's `Atomics.notify`.
// ponytail: a fixed 5 ms poll while a shared buffer is in use; a V8 platform with a task hook would wake exactly.
pub(crate) fn watches_shared_memory() -> bool {
    SHARED.load(Ordering::Relaxed) && with(|s| s.side.is_some() || !s.workers.is_empty())
}

/// Whether the loop must stay alive for workers.
pub(crate) fn active() -> bool {
    with(|s| {
        s.side.as_ref().is_some_and(|side| side.alive)
            || s.ports_live
            || !s.local.is_empty()
            || s.workers
                .values()
                .any(|w| !w.exited && (w.refd || w.winding.load(Ordering::Acquire)))
    })
}

// ----- cross-thread tables -----

fn locked<T>(table: &Mutex<T>) -> MutexGuard<'_, T> {
    table.lock().unwrap_or_else(|e| e.into_inner())
}

struct Store(v8::SharedRef<v8::BackingStore>);
// SAFETY: a shared array buffer's backing store is made to be used by several isolates (its count is atomic).
unsafe impl Send for Store {}

/// Blocks in flight: the wire carries only the id. The one decode that reads a wire takes its entry out, and
/// `release_wire` takes out those of a wire nobody decodes.
static SAB_IN_FLIGHT: Mutex<BTreeMap<u64, Store>> = Mutex::new(BTreeMap::new());
/// Moved `ArrayBuffer`s: the bytes, and the maxByteLength of a resizable one.
type Moved = (Vec<u8>, Option<usize>);
static AB_IN_FLIGHT: Mutex<BTreeMap<u64, Moved>> = Mutex::new(BTreeMap::new());
static BLOCK_NEXT: AtomicU64 = AtomicU64::new(1);

struct ThreadEntry {
    tx: Sender<Cmd>,
    wake: Wake,
    token: u64,
}

/// `postMessageToThread`'s table, keyed by (hub token, thread id).
static THREADS: Mutex<BTreeMap<(u64, u32), ThreadEntry>> = Mutex::new(BTreeMap::new());

/// A port end's route: the realm that owns it and the address of its peer end.
#[derive(Clone, Copy)]
struct Route {
    owner: u64,
    peer: u64,
}

// Every port end that crosses threads has an address; a message to it goes to the realm that owns it, through the
// main thread. `PORT_FLIGHT` holds the ends encoded but not yet decoded, `PORT_HANGUPS` (owner, peer) the closes
// of released ones, `PORT_PARENT` each live worker's spawner. Each table is locked alone.
static PORT_ROUTES: Mutex<BTreeMap<u64, Route>> = Mutex::new(BTreeMap::new());
static PORT_FLIGHT: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());
static PORT_HANGUPS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static PORT_PARENT: Mutex<BTreeMap<u64, u64>> = Mutex::new(BTreeMap::new());
static PORT_NEXT: AtomicU64 = AtomicU64::new(1);

fn port_address() -> u64 {
    PORT_NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The ids of the `"t":"<kind>","id":N` nodes in a wire, also escaped (a wire nested in a JSON string).
fn node_ids(wire: &str, kind: &str) -> Vec<u64> {
    let plain = format!(r#""t":"{kind}","id":"#);
    let escaped = plain.replace('"', r#"\""#);
    let mut ids = Vec::new();
    for pattern in [plain, escaped] {
        let mut rest = wire;
        while let Some(at) = rest.find(&pattern) {
            rest = &rest[at + pattern.len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            ids.extend(digits.parse::<u64>());
        }
    }
    ids
}

/// The `(address, peer address)` of each `Port` node in a wire.
fn port_nodes(wire: &str) -> Vec<(u64, u64)> {
    fn digits(s: &str) -> (&str, &str) {
        s.split_at(s.bytes().take_while(u8::is_ascii_digit).count())
    }
    let mut found = Vec::new();
    for (open, mid) in [
        (r#""t":"Port","p":"#, r#","q":"#),
        (r#"\"t\":\"Port\",\"p\":"#, r#",\"q\":"#),
    ] {
        let mut rest = wire;
        while let Some(at) = rest.find(open) {
            rest = &rest[at + open.len()..];
            let (p, after_p) = digits(rest);
            rest = after_p;
            if let Some(tail) = after_p.strip_prefix(mid) {
                let (q, after_q) = digits(tail);
                if let (Ok(p), Ok(q)) = (p.parse(), q.parse()) {
                    found.push((p, q));
                }
                rest = after_q;
            }
        }
    }
    found
}

/// Frees what a wire nobody will decode carries.
fn release_wire(wire: &str) {
    for id in node_ids(wire, "SAB") {
        locked(&SAB_IN_FLIGHT).remove(&id);
    }
    for id in node_ids(wire, "ABT") {
        locked(&AB_IN_FLIGHT).remove(&id);
    }
    for (addr, peer) in port_nodes(wire) {
        if locked(&PORT_FLIGHT).remove(&addr) {
            locked(&PORT_ROUTES).remove(&addr);
            let owner = locked(&PORT_ROUTES).get(&peer).map(|r| r.owner);
            if let Some(owner) = owner {
                locked(&PORT_HANGUPS).push((owner, peer));
            }
        }
    }
}

fn release_cmd(cmd: &Cmd) {
    if let Cmd::Message(v) | Cmd::Thread(_, _, v) | Cmd::Port(_, v) = cmd {
        release_wire(v);
    }
}

fn release_evt(evt: &Evt) {
    if let Evt::Message(v) | Evt::Error(v) | Evt::Thread(_, v) | Evt::Port(_, v) = evt {
        release_wire(v);
    }
}

fn quoted(s: &str) -> String {
    crate::q(s)
}

fn port_item(addr: u64, wire: Option<&str>) -> String {
    match wire {
        Some(v) => format!(r#"{{"type":"port","addr":{addr},"value":{}}}"#, quoted(v)),
        None => format!(r#"{{"type":"portClose","addr":{addr}}}"#),
    }
}

impl State {
    /// This realm's port token: a worker's, else the main thread's own.
    fn realm_token(&mut self) -> u64 {
        if let Some(side) = &self.side {
            return side.token;
        }
        if self.token == 0 {
            self.token = port_address();
        }
        self.token
    }

    fn hub(&mut self) -> u64 {
        match &self.side {
            Some(side) => side.hub,
            None => self.realm_token(),
        }
    }

    fn thread_id(&self) -> u32 {
        self.side.as_ref().map_or(0, |side| side.thread_id)
    }

    /// A worker the main thread spawned reaches the main thread through its parent channel.
    fn child_of_main(&self) -> bool {
        self.side
            .as_ref()
            .is_some_and(|side| side.parent == side.hub)
    }

    fn ids(&self) -> Arc<AtomicU32> {
        self.side
            .as_ref()
            .map_or(&self.ids, |side| &side.ids)
            .clone()
    }

    fn to_parent(&self, e: Evt) {
        if let Some(side) = &self.side {
            match side.tx.send(e) {
                Ok(()) => wake(&side.parent_wake),
                Err(mpsc::SendError(lost)) => release_evt(&lost),
            }
        }
    }

    /// Routes a port event to the thread that owns `addr`; the item for this realm when that is this one.
    fn route_port(&mut self, addr: u64, wire: Option<String>, from_above: bool) -> Option<String> {
        let me = self.realm_token();
        let owner = locked(&PORT_ROUTES).get(&addr).map(|r| r.owner);
        if let Some(owner) = owner {
            if owner == me {
                return Some(port_item(addr, wire.as_deref()));
            }
            if let Some(child) = child_toward(me, owner) {
                let cmd = match wire {
                    Some(v) => Cmd::Port(addr, v),
                    None => Cmd::PortClose(addr),
                };
                match self.workers.values().find(|w| w.token == child) {
                    Some(w) => {
                        w.send(cmd);
                    }
                    None => release_cmd(&cmd),
                }
                return None;
            }
            if !from_above && self.side.is_some() {
                self.to_parent(match wire {
                    Some(v) => Evt::Port(addr, v),
                    None => Evt::PortClose(addr),
                });
                return None;
            }
        }
        if let Some(v) = &wire {
            release_wire(v);
        }
        None
    }

    fn thread_send(&mut self, target: u32, ack: u32, wire: String) -> bool {
        if target == 0 && self.child_of_main() {
            self.to_parent(Evt::Thread(ack, wire));
            return true;
        }
        let key = (self.hub(), target);
        let cmd = Cmd::Thread(self.thread_id(), ack, wire);
        let cmd = match locked(&THREADS).get(&key) {
            Some(entry) => match entry.tx.send(cmd) {
                Ok(()) => {
                    wake(&entry.wake);
                    return true;
                }
                Err(mpsc::SendError(cmd)) => cmd,
            },
            None => cmd,
        };
        release_cmd(&cmd);
        false
    }

    fn thread_reply(&mut self, source: u32, ack: u32, status: String, wire: String) {
        if source == 0 && self.child_of_main() {
            self.to_parent(Evt::ThreadAck(ack, status, wire));
            return;
        }
        let key = (self.hub(), source);
        if let Some(entry) = locked(&THREADS).get(&key) {
            let _ = entry.tx.send(Cmd::ThreadAck(ack, status, wire));
            wake(&entry.wake);
        }
    }
}

/// The direct child of thread `me` whose subtree holds thread `owner`.
fn child_toward(me: u64, owner: u64) -> Option<u64> {
    let parents = locked(&PORT_PARENT);
    let mut at = owner;
    while let Some(&parent) = parents.get(&at) {
        if parent == me {
            return Some(at);
        }
        at = parent;
    }
    None
}

/// The routes a finished thread owned go with it: their peers must hear a close.
fn close_owned_ports(token: u64) -> Vec<u64> {
    let mut routes = locked(&PORT_ROUTES);
    let owned: Vec<u64> = routes
        .iter()
        .filter(|(_, r)| r.owner == token)
        .map(|(addr, _)| *addr)
        .collect();
    owned
        .into_iter()
        .filter_map(|addr| routes.remove(&addr))
        .map(|r| r.peer)
        .collect()
}

// ----- spawning -----

struct Spawn {
    source: String,
    opts: String,
    heap: usize,
    side: Side,
    wake: (PipeReader, Wake),
}

fn spawn(
    source: String,
    opts: String,
    heap_mb: f64,
    token: u64,
    thread_id: u32,
) -> std::io::Result<u32> {
    let (tx, cmd_rx) = mpsc::channel();
    let (evt_tx, rx) = mpsc::channel();
    let stop = Arc::new(Stop {
        code: AtomicI32::new(-1),
        ..Stop::default()
    });
    let winding = Arc::new(AtomicBool::new(false));
    let my_wake = my_wake();
    let (read, worker_wake) = wake_pipe();
    // a limit below what the runtime itself needs would kill every worker at start
    let heap = if heap_mb.is_finite() && heap_mb > 0.0 {
        (heap_mb.max(8.0) * f64::from(1u32 << 20)) as usize
    } else {
        0
    };
    with(|s| {
        let parent = s.realm_token();
        let hub = s.hub();
        if s.side.is_none() && s.inbox.is_none() {
            let (inbox_tx, inbox_rx) = mpsc::channel();
            locked(&THREADS).insert(
                (parent, 0),
                ThreadEntry {
                    tx: inbox_tx,
                    wake: my_wake.clone(),
                    token: parent,
                },
            );
            s.inbox = Some(inbox_rx);
        }
        locked(&PORT_PARENT).insert(token, parent);
        // registered before the thread starts, so a send from now on is queued for it
        locked(&THREADS).insert(
            (hub, thread_id),
            ThreadEntry {
                tx: tx.clone(),
                wake: worker_wake.clone(),
                token,
            },
        );
        let spawn = Spawn {
            source,
            opts,
            heap,
            side: Side {
                rx: cmd_rx,
                tx: evt_tx,
                parent_wake: my_wake,
                token,
                hub,
                parent,
                thread_id,
                ids: s.ids(),
                stop: stop.clone(),
                alive: false,
                winding: winding.clone(),
            },
            wake: (read, worker_wake.clone()),
        };
        let join = std::thread::Builder::new()
            .name("thaw-v8-worker".into())
            .stack_size(STACK)
            .spawn(move || run_worker(spawn))?;
        s.next += 1;
        let id = s.next;
        s.workers.insert(
            id,
            Worker {
                tx,
                rx,
                wake: worker_wake,
                stop,
                refd: true,
                exited: false,
                winding,
                token,
                join: Some(join),
            },
        );
        Ok(id)
    })
}

unsafe extern "C" fn near_heap_limit(data: *mut std::ffi::c_void, limit: usize, _: usize) -> usize {
    // SAFETY: the `Stop` the worker thread holds for as long as its isolate runs.
    let stop = unsafe { &*data.cast::<Stop>() };
    stop.oom.store(true, Ordering::SeqCst);
    stop.stop();
    // room to unwind
    limit * 2
}

/// Runs on the worker thread: the script, then its event loop; always ends with an `Exit` event.
fn run_worker(spawn: Spawn) {
    let Spawn {
        source,
        opts,
        heap,
        side,
        wake: pipe,
    } = spawn;
    let exit_tx = side.tx.clone();
    let parent_wake = side.parent_wake.clone();
    let key = (side.hub, side.thread_id);
    let stop = side.stop.clone();
    WAKE.set(Some(pipe));
    HEAP_LIMIT.set(heap);
    with(|s| s.side = Some(side));
    let code = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let code = if stop.flag.load(Ordering::SeqCst) {
            0
        } else {
            run_script(&source, &opts, &stop)
        };
        stop_children();
        // leaving the thread table and taking the queue happen under one lock: a send either queued before this
        // (its wire is released here) or finds no thread
        let unread: Vec<Cmd> = {
            let mut threads = locked(&THREADS);
            threads.remove(&key);
            with(|s| {
                s.side
                    .as_ref()
                    .map_or_else(Vec::new, |side| side.rx.try_iter().collect())
            })
        };
        unread.iter().for_each(release_cmd);
        release_wire(&opts);
        code
    }))
    .unwrap_or(1);
    locked(&THREADS).remove(&key);
    if crate::started() {
        *locked(&stop.isolate) = None;
        crate::dispose();
    }
    let _ = exit_tx.send(Evt::Exit(code));
    wake(&parent_wake);
}

fn run_script(source: &str, opts: &str, stop: &Arc<Stop>) -> i32 {
    crate::enter(|scope, _| {
        *locked(&stop.isolate) = Some(scope.thread_safe_handle());
        if HEAP_LIMIT.get() > 0 {
            scope
                .add_near_heap_limit_callback(near_heap_limit, Arc::as_ptr(stop).cast_mut().cast());
        }
    });
    // a `terminate()` that came before the isolate could be interrupted
    if stop.flag.load(Ordering::SeqCst) {
        return 0;
    }
    let code = crate::enter(|scope, runtime| {
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "__thaw_worker_opts").unwrap();
        let value = v8::String::new(scope, opts).unwrap();
        global.set(scope, key.into(), value.into());
        {
            v8::tc_scope!(let tc, scope);
            if crate::run(tc, BOOTSTRAP).is_none() {
                return stopped(stop).unwrap_or_else(|| {
                    let why = tc.exception().map(|e| e.to_rust_string_lossy(tc));
                    eprintln!("thaw-v8: worker bootstrap: {}", why.unwrap_or_default());
                    1
                });
            }
        }
        crate::bridge::worker_require(scope, runtime);
        with(|s| s.to_parent(Evt::Online));
        {
            v8::tc_scope!(let tc, scope);
            if crate::run(tc, source).is_none() {
                crate::host::thrown_in_loop(tc);
            }
        }
        loop {
            while crate::host::loop_turn(scope) {}
            if stop.flag.load(Ordering::SeqCst) || crate::host::exit_code().is_some() {
                break;
            }
            set_winding(true);
            if !crate::host::pending() {
                crate::host::before_exit(scope);
            }
            if !crate::host::pending() {
                break;
            }
            set_winding(false);
        }
        stopped(stop)
            .or_else(crate::host::exit_code)
            .unwrap_or_else(|| crate::host::exit_event(scope))
    });
    // an `exit` listener may have hit the limit
    if stop.oom.load(Ordering::SeqCst) {
        with(|s| s.to_parent(Evt::Error(OOM_WIRE.into())));
        return 1;
    }
    stopped(stop).unwrap_or(code)
}

/// The exit code of a stopped worker: `process.exit`'s, else 1.
fn stopped(stop: &Stop) -> Option<i32> {
    stop.flag
        .load(Ordering::SeqCst)
        .then(|| match stop.code.load(Ordering::SeqCst) {
            code if code >= 0 && !stop.oom.load(Ordering::SeqCst) => code,
            _ => 1,
        })
}

/// `process.exit` of a worker ends the worker alone; false on the main thread.
pub(crate) fn exit(scope: Scope, code: i32) -> bool {
    let Some(stop) = with(|s| s.side.as_ref().map(|side| side.stop.clone())) else {
        return false;
    };
    stop.code.store(code.max(0), Ordering::SeqCst);
    stop.stop();
    // the termination is taken at the next interrupt check: nothing after the call may run
    crate::run(scope, "for (;;);");
    true
}

/// An error nothing in this worker took: it goes to the parent's `error` listeners. False on the main thread.
pub(crate) fn uncaught(scope: Scope, value: v8::Local<v8::Value>) -> bool {
    if !is_worker() {
        return false;
    }
    let wire = crate::host::global_function(scope, "__thaw_worker_encode")
        .and_then(|encode| {
            v8::tc_scope!(let tc, scope);
            let encode = v8::Local::new(tc, &encode);
            let this = v8::undefined(tc).into();
            encode
                .call(tc, this, &[value])
                .map(|w| w.to_rust_string_lossy(tc))
        })
        .unwrap_or_else(|| OPAQUE_ERROR.into());
    with(|s| s.to_parent(Evt::Error(wire)));
    true
}

/// A worker's write to fd 1 or 2 goes to the parent, which captures it or writes it itself.
pub(crate) fn capture(fd: u8, bytes: &[u8]) -> bool {
    if !is_worker() {
        return false;
    }
    let hex = bytes.iter().map(|b| format!("{b:02x}")).collect();
    with(|s| s.to_parent(Evt::Stdio(fd, hex)));
    true
}

fn set_winding(winding: bool) {
    with(|s| {
        if let Some(side) = &s.side {
            side.winding.store(winding, Ordering::Release);
            wake(&side.parent_wake);
        }
    });
}

/// How long a stopping worker waits for each child it terminated to exit.
// ponytail: one fixed grace per child; a child stuck forever keeps its thread until process exit.
const STOP_GRACE: Duration = Duration::from_secs(1);

/// Before a worker ends: each child it still has is terminated and joined; their ports close for their peers.
fn stop_children() {
    let stop_event = |evt: Evt| match evt {
        Evt::Port(addr, wire) => with(|s| s.to_parent(Evt::Port(addr, wire))),
        Evt::PortClose(addr) => with(|s| s.to_parent(Evt::PortClose(addr))),
        other => release_evt(&other),
    };
    while let Some((_, mut w)) = with(|s| s.workers.pop_first()) {
        let mut stuck = false;
        if !w.exited {
            w.stop.stop();
            w.send(Cmd::Terminate);
            let deadline = Instant::now() + STOP_GRACE;
            loop {
                match w
                    .rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(evt) => {
                        let exit = matches!(evt, Evt::Exit(_));
                        stop_event(evt);
                        if exit {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        stuck = true;
                        break;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        while let Ok(evt) = w.rx.try_recv() {
            stop_event(evt);
        }
        locked(&PORT_PARENT).remove(&w.token);
        for peer in close_owned_ports(w.token) {
            with(|s| s.route_port(peer, None, false));
        }
        if let Some(join) = w.join.take() {
            if stuck {
                eprintln!("thaw-v8: a worker's child did not stop within {STOP_GRACE:?}; its thread is left running");
            } else {
                let _ = join.join();
            }
        }
    }
}

// ----- delivery -----

enum Item {
    Json(String),
    Route(u64, Option<String>, bool),
}

/// Pending events as the JSON array the dispatch functions take. `ports_only`: only port deliveries (the
/// synchronous `receiveMessageOnPort`), the rest waits for the next turn.
fn pump(ports_only: bool) -> String {
    with(|s| {
        let mut items: Vec<Item> = s.local.drain(..).map(Item::Json).collect();
        let mut exited_tokens = Vec::new();
        for (id, w) in s.workers.iter_mut() {
            while !w.exited {
                let e = match w.rx.try_recv() {
                    Ok(e) => e,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => Evt::Exit(1),
                };
                let json = match e {
                    Evt::Online => format!(r#"{{"handle":{id},"type":"online"}}"#),
                    Evt::Message(v) => format!(
                        r#"{{"handle":{id},"type":"message","value":{}}}"#,
                        quoted(&v)
                    ),
                    Evt::Error(v) => {
                        format!(r#"{{"handle":{id},"type":"error","value":{}}}"#, quoted(&v))
                    }
                    Evt::Exit(code) => {
                        w.exited = true;
                        exited_tokens.push(w.token);
                        format!(r#"{{"handle":{id},"type":"exit","code":{code}}}"#)
                    }
                    Evt::Stdio(fd, hex) => {
                        let name = if fd == 1 { "stdout" } else { "stderr" };
                        format!(r#"{{"handle":{id},"type":"{name}","value":"{hex}"}}"#)
                    }
                    Evt::Thread(ack, v) => format!(
                        r#"{{"handle":{id},"type":"thread","ack":{ack},"value":{}}}"#,
                        quoted(&v)
                    ),
                    Evt::ThreadAck(ack, status, v) => format!(
                        r#"{{"handle":{id},"type":"threadAck","ack":{ack},"status":{},"value":{}}}"#,
                        quoted(&status),
                        quoted(&v)
                    ),
                    Evt::Port(addr, v) => {
                        items.push(Item::Route(addr, Some(v), false));
                        continue;
                    }
                    Evt::PortClose(addr) => {
                        items.push(Item::Route(addr, None, false));
                        continue;
                    }
                };
                items.push(Item::Json(json));
            }
        }
        // thread messages from below the main thread's children (no handle)
        if let Some(inbox) = &s.inbox {
            for cmd in inbox.try_iter() {
                match cmd {
                    Cmd::Thread(source, ack, v) => {
                        items.push(Item::Json(thread_item(source, ack, &v)))
                    }
                    Cmd::ThreadAck(ack, status, v) => {
                        items.push(Item::Json(ack_item(ack, &status, &v)))
                    }
                    other => release_cmd(&other),
                }
            }
        }
        for token in exited_tokens {
            locked(&PORT_PARENT).remove(&token);
            items.extend(
                close_owned_ports(token)
                    .into_iter()
                    .map(|peer| Item::Route(peer, None, false)),
            );
        }
        // the hang-ups this realm owns
        let me = s.side.as_ref().map_or(s.token, |side| side.token);
        let mine: Vec<u64> = std::iter::once(me)
            .chain(s.workers.values().map(|w| w.token))
            .collect();
        locked(&PORT_HANGUPS).retain(|(owner, peer)| {
            let ours = mine.contains(owner);
            if ours {
                items.push(Item::Route(*peer, None, false));
            }
            !ours
        });
        s.workers.retain(|_, w| {
            if w.exited {
                while let Ok(e) = w.rx.try_recv() {
                    release_evt(&e);
                }
                if let Some(j) = w.join.take() {
                    let _ = j.join();
                }
            }
            !w.exited
        });
        if let Some(side) = &s.side {
            for cmd in side.rx.try_iter() {
                match cmd {
                    Cmd::Message(v) => items.push(Item::Json(format!(
                        r#"{{"type":"message","value":{}}}"#,
                        quoted(&v)
                    ))),
                    Cmd::Stdin(hex, end) => items.push(Item::Json(format!(
                        r#"{{"type":"stdin","value":"{hex}","end":{end}}}"#
                    ))),
                    Cmd::Thread(source, ack, v) => {
                        items.push(Item::Json(thread_item(source, ack, &v)))
                    }
                    Cmd::ThreadAck(ack, status, v) => {
                        items.push(Item::Json(ack_item(ack, &status, &v)))
                    }
                    Cmd::Port(addr, v) => items.push(Item::Route(addr, Some(v), true)),
                    Cmd::PortClose(addr) => items.push(Item::Route(addr, None, true)),
                    // the parent stopped the isolate already
                    Cmd::Terminate => {}
                }
            }
        }
        let mut out = Vec::new();
        for item in items {
            match item {
                Item::Json(json) if ports_only && !json.starts_with(r#"{"type":"port"#) => {
                    s.local.push(json);
                }
                Item::Json(json) => out.push(json),
                Item::Route(addr, wire, from_above) => {
                    out.extend(s.route_port(addr, wire, from_above));
                }
            }
        }
        format!("[{}]", out.join(","))
    })
}

fn thread_item(source: u32, ack: u32, wire: &str) -> String {
    format!(
        r#"{{"type":"thread","source":{source},"ack":{ack},"value":{}}}"#,
        quoted(wire)
    )
}

fn ack_item(ack: u32, status: &str, wire: &str) -> String {
    format!(
        r#"{{"type":"threadAck","ack":{ack},"status":{},"value":{}}}"#,
        quoted(status),
        quoted(wire)
    )
}

/// Hands this thread's pending events to its dispatch function; whether there were any.
pub(crate) fn dispatch(scope: Scope) -> bool {
    // nothing to poll on a thread without workers, ports or a parent
    let idle =
        with(|s| s.side.is_none() && s.inbox.is_none() && s.local.is_empty() && s.token == 0);
    if idle {
        return false;
    }
    let events = pump(false);
    if events == "[]" {
        return false;
    }
    let Some(run) = crate::host::global_function(scope, "__thaw_worker_dispatch") else {
        return false;
    };
    {
        v8::tc_scope!(let tc, scope);
        let run = v8::Local::new(tc, &run);
        let this = v8::undefined(tc).into();
        let events = v8::String::new(tc, &events).unwrap().into();
        if run.call(tc, this, &[events]).is_none() {
            crate::host::thrown_in_loop(tc);
        }
    }
    crate::host::drain(scope);
    true
}

// ----- natives -----

fn text(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> String {
    args.get(i).to_rust_string_lossy(scope)
}

/// A token, address or id a script passes as a number.
fn big(scope: Scope, args: &v8::FunctionCallbackArguments, i: i32) -> u64 {
    args.get(i).number_value(scope).unwrap_or(0.0) as u64
}

fn throw(scope: Scope, message: &str) {
    let message = v8::String::new(scope, message).unwrap();
    let error = v8::Exception::error(scope, message);
    scope.throw_exception(error);
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    natives!(scope, global,
        // (source, opts, maxOldGenerationSizeMb, stackSizeMb, shareEnv, token, file, esm, threadId)
        "__thaw_worker_spawn" => |s, a, r| {
            // `eval: true` workers only: the other forms are routed to thaw-js by the build
            if a.get(4).boolean_value(s) || !a.get(6).is_undefined() || a.get(7).boolean_value(s) {
                return throw(s, "thaw-v8: only `eval: true` workers without SHARE_ENV are supported");
            }
            let (source, opts) = (text(s, &a, 0), text(s, &a, 1));
            let heap = a.get(2).number_value(s).unwrap_or(-1.0);
            let (token, id) = (big(s, &a, 5), num(s, &a, 8));
            match spawn(source, opts, heap, token, id) {
                Ok(handle) => r.set_double(f64::from(handle)),
                Err(e) => throw(s, &format!("worker thread: {e}")),
            }
        }
        "__thaw_worker_post" => |s, a, _r| {
            let (h, wire) = (num(s, &a, 0), text(s, &a, 1));
            with(|state| match state.workers.get(&h) {
                Some(w) => { w.send(Cmd::Message(wire)); }
                None => release_wire(&wire),
            });
        }
        "__thaw_worker_stdin" => |s, a, r| {
            let (h, hex, end) = (num(s, &a, 0), text(s, &a, 1), a.get(2).boolean_value(s));
            let sent = with(|state| match state.workers.get(&h) {
                Some(w) if !w.exited => w.send(Cmd::Stdin(hex, end)),
                _ => false,
            });
            r.set_bool(sent);
        }
        "__thaw_worker_terminate" => |s, a, _r| {
            let h = num(s, &a, 0);
            with(|state| if let Some(w) = state.workers.get(&h) {
                w.stop.stop();
                w.send(Cmd::Terminate);
            });
        }
        "__thaw_worker_ref" => |s, a, _r| {
            let (h, refd) = (num(s, &a, 0), a.get(1).boolean_value(s));
            with(|state| if let Some(w) = state.workers.get_mut(&h) { w.refd = refd; });
        }
        "__thaw_worker_send" => |s, a, _r| {
            let wire = text(s, &a, 0);
            with(|state| state.to_parent(Evt::Message(wire)));
        }
        "__thaw_worker_set_alive" => |s, a, _r| {
            let alive = a.get(0).boolean_value(s);
            with(|state| if let Some(side) = &mut state.side { side.alive = alive; });
        }
        // `postMessageToThread`: the target's port token (or -1), the next `threadId`, send and reply
        "__thaw_thread_token" => |s, a, r| {
            let target = num(s, &a, 0);
            let token = with(|state| {
                if target == 0 && state.side.is_some() {
                    return Some(state.hub());
                }
                let key = (state.hub(), target);
                locked(&THREADS).get(&key).map(|entry| entry.token)
            });
            r.set_double(token.map_or(-1.0, |t| t as f64));
        }
        "__thaw_thread_next" => |s, a, r| {
            r.set_double(f64::from(with(|state| state.ids()).fetch_add(1, Ordering::Relaxed) + 1));
        }
        "__thaw_thread_send" => |s, a, r| {
            let (target, ack, wire) = (num(s, &a, 0), num(s, &a, 1), text(s, &a, 2));
            r.set_bool(with(|state| state.thread_send(target, ack, wire)));
        }
        "__thaw_thread_reply" => |s, a, _r| {
            let (source, ack) = (num(s, &a, 0), num(s, &a, 1));
            let (status, wire) = (text(s, &a, 2), text(s, &a, 3));
            with(|state| state.thread_reply(source, ack, status, wire));
        }
        "__thaw_wire_release" => |s, a, _r| { release_wire(&text(s, &a, 0)); }
        // MessagePort ends across threads (messaging.js)
        "__thaw_port_address" => |s, a, r| { r.set_double(port_address() as f64); }
        "__thaw_port_owner" => |s, a, r| {
            let addr = big(s, &a, 0);
            r.set_double(locked(&PORT_ROUTES).get(&addr).map_or(0, |route| route.owner) as f64);
        }
        "__thaw_port_hub" => |s, a, r| { r.set_double(with(State::hub) as f64); }
        "__thaw_port_move" => |s, a, _r| {
            let (p, q, dest, peer_here) = (big(s, &a, 0), big(s, &a, 1), big(s, &a, 2), a.get(3).boolean_value(s));
            let me = with(State::realm_token);
            {
                let mut routes = locked(&PORT_ROUTES);
                routes.insert(p, Route { owner: dest, peer: q });
                if peer_here {
                    routes.insert(q, Route { owner: me, peer: p });
                }
            }
            locked(&PORT_FLIGHT).insert(p);
        }
        "__thaw_port_landed" => |s, a, _r| {
            let addr = big(s, &a, 0);
            locked(&PORT_FLIGHT).remove(&addr);
        }
        "__thaw_port_send" => |s, a, _r| {
            let (addr, wire) = (big(s, &a, 0), text(s, &a, 1));
            with(|state| if state.side.is_some() {
                state.to_parent(Evt::Port(addr, wire));
            } else if let Some(item) = state.route_port(addr, Some(wire), false) {
                state.local.push(item);
            });
        }
        "__thaw_port_closed" => |s, a, _r| {
            let (own, peer, notify) = (big(s, &a, 0), big(s, &a, 1), a.get(2).boolean_value(s));
            locked(&PORT_ROUTES).remove(&own);
            if notify {
                with(|state| if state.side.is_some() {
                    state.to_parent(Evt::PortClose(peer));
                } else if let Some(item) = state.route_port(peer, None, false) {
                    state.local.push(item);
                });
            }
        }
        "__thaw_port_live" => |s, a, _r| {
            let live = a.get(0).boolean_value(s);
            with(|state| state.ports_live = live);
        }
        "__thaw_worker_poll_ports" => |s, a, r| { let out = pump(true); ret(s, &mut r, &out); }
        // shared and moved buffers of a message
        "__thaw_sab_export" => |s, a, r| {
            let Ok(buffer) = v8::Local::<v8::SharedArrayBuffer>::try_from(a.get(0)) else {
                return throw(s, "not a SharedArrayBuffer");
            };
            let id = BLOCK_NEXT.fetch_add(1, Ordering::Relaxed);
            locked(&SAB_IN_FLIGHT).insert(id, Store(buffer.get_backing_store()));
            SHARED.store(true, Ordering::Relaxed);
            r.set_double(id as f64);
        }
        "__thaw_sab_import" => |s, a, r| {
            let id = big(s, &a, 0);
            let Some(store) = locked(&SAB_IN_FLIGHT).remove(&id) else {
                return throw(s, "unknown shared buffer");
            };
            r.set(v8::SharedArrayBuffer::with_backing_store(s, &store.0).into());
        }
        // ponytail: the bytes are copied, then the sender's buffer detached
        "__thaw_ab_take" => |s, a, r| {
            let Ok(buffer) = v8::Local::<v8::ArrayBuffer>::try_from(a.get(0)) else {
                return throw(s, "not an ArrayBuffer");
            };
            if !buffer.is_detachable() {
                return throw(s, "Cannot transfer a non-detachable ArrayBuffer");
            }
            let mut bytes = vec![0; buffer.byte_length()];
            let view = v8::Uint8Array::new(s, buffer, 0, bytes.len()).unwrap();
            view.copy_contents(&mut bytes);
            let max = (|| {
                let key = v8::String::new(s, "resizable")?;
                if !buffer.get(s, key.into())?.is_true() {
                    return None;
                }
                let key = v8::String::new(s, "maxByteLength")?;
                Some(buffer.get(s, key.into())?.number_value(s)? as usize)
            })();
            buffer.detach(None);
            let id = BLOCK_NEXT.fetch_add(1, Ordering::Relaxed);
            locked(&AB_IN_FLIGHT).insert(id, (bytes, max));
            r.set_double(id as f64);
        }
        "__thaw_ab_import" => |s, a, r| {
            let id = big(s, &a, 0);
            let Some((bytes, max)) = locked(&AB_IN_FLIGHT).remove(&id) else {
                return throw(s, "unknown transferred buffer");
            };
            let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
            let buffer = v8::ArrayBuffer::with_backing_store(s, &store);
            let max = match max {
                Some(max) => v8::Number::new(s, max as f64).into(),
                None => v8::undefined(s).into(),
            };
            r.set(v8::Array::new_with_elements(s, &[buffer.into(), max]).into());
        }
    );
    // a resizable buffer has no constructor in the V8 API
    crate::run(
        scope,
        "globalThis.__thaw_ab_put = (id) => { const [moved, max] = __thaw_ab_import(id); if (max === undefined) return moved; \
         const buffer = new ArrayBuffer(moved.byteLength, { maxByteLength: max }); new Uint8Array(buffer).set(new Uint8Array(moved)); return buffer; };",
    )
    .expect("__thaw_ab_put");
}
