//! `node:child_process` host: the `__thaw_child_process_*` functions the registry shim calls, plus a thread-local
//! process table the event loop polls (`__thaw_poll_platform_events` -> `__thaw_child_process_poll`).
//! Plain std/libc; the JSON event shapes match the retired-engine host so the one JavaScript shim serves both.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::builtins::json_quote;
use crate::host::Native;
use crate::json::parse_native;
use crate::*;

/// Chunks a reader may queue ahead of the event loop; past this the reader blocks and the child's pipe applies backpressure.
const OUT_QUEUE: usize = 64;
/// Output bytes handed to the loop per poll, so one poll never builds an arbitrarily large event batch.
const POLL_BYTES: usize = 1 << 20;

enum Ev {
    Out(Vec<u8>),
    Err(Vec<u8>),
    Eof,
}

struct Kid {
    child: std::process::Child,
    rx: Receiver<Ev>,
    stdin: Option<Sender<Vec<u8>>>,
    /// Bytes handed to the stdin writer thread and not yet written (lets the JS stream apply backpressure).
    queued: Arc<AtomicUsize>,
    refd: bool,
    open_pipes: u8,
    exited: bool,
    /// Events produced at spawn time (the `spawn` record, or `error` + `exit` for a failed spawn).
    pending: Vec<String>,
    /// The `exit` (close) record, held until the output pipes reach EOF.
    last: Option<String>,
}

#[derive(Default)]
struct Table {
    next: u32,
    kids: BTreeMap<u32, Kid>,
    failed: BTreeMap<u32, Vec<String>>,
    /// Output chunks of the last typed poll, fetched by index (`__thaw_child_process_chunk`).
    chunks: Vec<Vec<u8>>,
}

thread_local! {
    static TABLE: RefCell<Table> = RefCell::new(Table::default());
}

fn q(s: &str) -> String {
    let mut out = String::new();
    json_quote(s, &mut out);
    out
}

fn hex(bytes: &[u8]) -> String {
    crate::hexcodec::hex_encode(bytes)
}

fn unhex(s: &str) -> Vec<u8> {
    crate::hexcodec::hex_decode(s)
}

fn opt<'a>(o: &'a Native, key: &str) -> Option<&'a Native> {
    match o {
        Native::Object(kv) => kv.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn opt_str<'a>(o: &'a Native, key: &str) -> Option<&'a str> {
    match opt(o, key) {
        Some(Native::Str(s)) => Some(s),
        _ => None,
    }
}

fn opt_num(o: &Native, key: &str) -> Option<f64> {
    match opt(o, key) {
        Some(Native::Number(n)) => Some(*n),
        _ => None,
    }
}

fn error_code(e: &std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    match (e.raw_os_error(), e.kind()) {
        (Some(libc::EPERM), _) => "EPERM",
        (Some(libc::EACCES), _) | (_, PermissionDenied) => "EACCES",
        (_, NotFound) => "ENOENT",
        (_, InvalidInput) => "EINVAL",
        (_, Unsupported) => "ENOTSUP",
        _ => "UNKNOWN",
    }
}

pub(crate) fn id_opt(o: &Native, key: &str) -> Option<u32> {
    opt_num(o, key).map(|n| n as i32 as u32)
}

/// libuv refuses the id -1 with EINVAL before any setuid/setgid; Node reports it synchronously (throw or result.error).
fn minus_one_id(o: &Native) -> bool {
    [id_opt(o, "uid"), id_opt(o, "gid")].contains(&Some(u32::MAX))
}

fn command(cmd: &str, args: &Native, o: &Native) -> Command {
    let mut c = Command::new(cmd);
    if let Native::Array(a) = args {
        for a in a {
            if let Native::Str(s) = a {
                c.arg(s);
            }
        }
    }
    if let Some(dir) = opt_str(o, "cwd") {
        c.current_dir(dir);
    }
    if let Some(Native::Object(env)) = opt(o, "env") {
        c.env_clear();
        for (k, v) in env {
            if let Native::Str(v) = v {
                c.env(k, v);
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let detached = matches!(opt(o, "detached"), Some(Native::Bool(true)));
        // SAFETY: only async-signal-safe libc calls, no allocation. Like libuv: default signal
        // dispositions and an empty mask, so a host that ignores SIGINT/SIGPIPE cannot make children unkillable.
        unsafe {
            c.pre_exec(move || {
                for s in 1..32 {
                    if s != libc::SIGKILL && s != libc::SIGSTOP {
                        libc::signal(s, libc::SIG_DFL);
                    }
                }
                let mut mask: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut mask);
                libc::sigprocmask(libc::SIG_SETMASK, &mask, std::ptr::null_mut());
                if detached && libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        if let Some(g) = id_opt(o, "gid") {
            c.gid(g);
        }
        if let Some(u) = id_opt(o, "uid") {
            c.uid(u);
        }
    }
    c
}

pub(crate) fn spawn_retrying(c: &mut Command) -> std::io::Result<std::process::Child> {
    for _ in 0..50 {
        match c.spawn() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                std::thread::sleep(Duration::from_millis(2));
            }
            r => return r,
        }
    }
    c.spawn()
}

fn stdio_for(mode: &str) -> Stdio {
    match mode {
        "ignore" => Stdio::null(),
        "inherit" => Stdio::inherit(),
        _ => Stdio::piped(),
    }
}

/// One child output pipe: its read end, its fd for `poll(2)`, and whether it is stderr.
#[cfg(unix)]
struct Pipe {
    reader: Box<dyn Read + Send>,
    fd: libc::c_int,
    stderr: bool,
}

/// Starts the reader for a child's stdout/stderr and returns how many pipes must each send one `Eof`.
#[cfg(unix)]
fn pump(stdout: Option<ChildStdout>, stderr: Option<ChildStderr>, tx: SyncSender<Ev>) -> u8 {
    use std::os::unix::io::AsRawFd;
    let mut pipes = vec![];
    if let Some(p) = stdout {
        pipes.push(Pipe {
            fd: p.as_raw_fd(),
            reader: Box::new(p),
            stderr: false,
        });
    }
    if let Some(p) = stderr {
        pipes.push(Pipe {
            fd: p.as_raw_fd(),
            reader: Box::new(p),
            stderr: true,
        });
    }
    let n = pipes.len() as u8;
    std::thread::spawn(move || read_pipes(pipes, &tx));
    n
}

/// One thread polls every pipe. When several are readable, stdout is read first (as libuv does), so
/// cross-pipe order no longer depends on which reader thread the OS schedules first.
#[cfg(unix)]
fn read_pipes(mut pipes: Vec<Pipe>, tx: &SyncSender<Ev>) {
    let mut buf = [0u8; 65536];
    while !pipes.is_empty() {
        let mut fds: Vec<libc::pollfd> = pipes
            .iter()
            .map(|p| libc::pollfd {
                fd: p.fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: `fds` is a live array of `fds.len()` pollfd structs.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) } < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break; // leftover pipes still owe their Eof below
        }
        let mut closed = vec![false; pipes.len()];
        for (i, p) in pipes.iter_mut().enumerate() {
            if fds[i].revents == 0 {
                continue;
            }
            match p.reader.read(&mut buf) {
                Ok(n) if n > 0 => {
                    let v = buf[..n].to_vec();
                    let ev = if p.stderr { Ev::Err(v) } else { Ev::Out(v) };
                    if tx.send(ev).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                _ => {
                    closed[i] = true;
                    let _ = tx.send(Ev::Eof);
                }
            }
        }
        let mut keep = closed.into_iter().map(|c| !c);
        pipes.retain(|_| keep.next().unwrap_or(true));
    }
    for _ in pipes {
        let _ = tx.send(Ev::Eof);
    }
}

/// Non-unix fallback: one blocking reader thread per pipe.
#[cfg(not(unix))]
fn pump(stdout: Option<ChildStdout>, stderr: Option<ChildStderr>, tx: SyncSender<Ev>) -> u8 {
    let mut n = 0;
    if let Some(p) = stdout {
        pump_thread(p, tx.clone(), false);
        n += 1;
    }
    if let Some(p) = stderr {
        pump_thread(p, tx, true);
        n += 1;
    }
    n
}

#[cfg(not(unix))]
fn pump_thread(mut pipe: impl Read + Send + 'static, tx: SyncSender<Ev>, stderr: bool) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let v = buf[..n].to_vec();
                    if tx
                        .send(if stderr { Ev::Err(v) } else { Ev::Out(v) })
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = tx.send(Ev::Eof);
    });
}

fn error_events(handle: u32, msg: &str, code: &str) -> Vec<String> {
    vec![
        format!(
            "{{\"handle\":{handle},\"type\":\"error\",\"message\":{},\"code\":{}}}",
            q(msg),
            q(code)
        ),
        format!("{{\"handle\":{handle},\"type\":\"exit\",\"code\":null,\"signal\":null}}"),
    ]
}

/// The error Node throws when a start fails synchronously: `code`, libuv's negative `errno`, `syscall` 'spawn',
/// `path` and the message 'spawn CODE'.
fn start_error(it: &mut Interp, cmd: &str, e: &std::io::Error) -> Ctl {
    let code = error_code(e);
    let err = match it.make_error("Error", &format!("spawn {code}")) {
        Ok(v) => v,
        Err(ctl) => return ctl,
    };
    if let Value::Object(o) = &err {
        put(o, "code", Value::str(code));
        put(
            o,
            "errno",
            Value::Number(f64::from(-e.raw_os_error().unwrap_or(0))),
        );
        put(o, "syscall", Value::str("spawn"));
        put(o, "path", Value::str(cmd));
    }
    Ctl::Throw(err)
}

pub(crate) fn spawn(cmd: &str, args: &str, options: &str) -> Result<u32, std::io::Error> {
    let (args, o) = (
        parse_native(args).unwrap_or(Native::Undefined),
        parse_native(options).unwrap_or(Native::Undefined),
    );
    if minus_one_id(&o) {
        return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
    }
    let handle = TABLE.with(|t| {
        let mut t = t.borrow_mut();
        t.next += 1;
        t.next
    });
    let modes: Vec<String> = match opt(&o, "stdio") {
        Some(Native::Array(a)) => a
            .iter()
            .map(|m| match m {
                Native::Str(s) => s.clone(),
                _ => "pipe".into(),
            })
            .collect(),
        _ => vec![],
    };
    let mode = |i: usize| modes.get(i).map_or("pipe", String::as_str);
    let mut c = command(cmd, &args, &o);
    c.stdin(stdio_for(mode(0)))
        .stdout(stdio_for(mode(1)))
        .stderr(stdio_for(mode(2)));
    // A refused uid/gid (EPERM for a non-root caller) fails the start synchronously, as in Node; other start
    // errors (ENOENT, ...) stay async 'error' events.
    let credential = id_opt(&o, "uid").is_some() || id_opt(&o, "gid").is_some();
    match spawn_retrying(&mut c) {
        Err(e) if credential && matches!(e.raw_os_error(), Some(libc::EPERM | libc::EINVAL)) => {
            return Err(e);
        }
        Err(e) => TABLE.with(|t| {
            t.borrow_mut()
                .failed
                .insert(handle, error_events(handle, &e.to_string(), error_code(&e)));
        }),
        Ok(mut child) => {
            let (tx, rx) = mpsc::sync_channel(OUT_QUEUE);
            let open_pipes = pump(child.stdout.take(), child.stderr.take(), tx);
            // Writes go through their own thread: a child that stops reading must not block the loop.
            let queued = Arc::new(AtomicUsize::new(0));
            let q2 = queued.clone();
            let stdin = child.stdin.take().map(|mut pipe| {
                let (s, r) = mpsc::channel::<Vec<u8>>();
                std::thread::spawn(move || {
                    while let Ok(chunk) = r.recv() {
                        let failed = pipe.write_all(&chunk).and_then(|()| pipe.flush()).is_err();
                        q2.fetch_sub(chunk.len(), Ordering::SeqCst);
                        if failed {
                            q2.store(0, Ordering::SeqCst);
                            break;
                        }
                    }
                });
                s
            });
            let pid = child.id();
            TABLE.with(|t| {
                t.borrow_mut().kids.insert(
                    handle,
                    Kid {
                        child,
                        rx,
                        stdin,
                        queued,
                        refd: true,
                        open_pipes,
                        exited: false,
                        last: None,
                        pending: vec![format!(
                            "{{\"handle\":{handle},\"type\":\"spawn\",\"pid\":{pid}}}"
                        )],
                    },
                );
            });
        }
    }
    Ok(handle)
}

fn status_parts(s: &std::process::ExitStatus) -> (Option<i32>, Option<i32>) {
    #[cfg(unix)]
    let sig = std::os::unix::process::ExitStatusExt::signal(s);
    #[cfg(not(unix))]
    let sig: Option<i32> = None;
    (s.code(), sig)
}

fn num(v: Option<i32>) -> String {
    v.map_or("null".into(), |n| n.to_string())
}

/// Drain every child's queued output and lifecycle changes as a JSON array of events.
#[cfg(test)]
pub(crate) fn poll() -> String {
    poll_mode(false)
}

/// `typed`: output events carry a `chunk` index (bytes via `take_chunk`) instead of hex `value` text.
fn poll_mode(typed: bool) -> String {
    TABLE.with(|t| {
        let mut t = t.borrow_mut();
        let t = &mut *t;
        t.chunks.clear();
        let mut budget = POLL_BYTES;
        let mut out: Vec<String> = std::mem::take(&mut t.failed)
            .into_values()
            .flatten()
            .collect();
        let mut done = vec![];
        for (&h, k) in t.kids.iter_mut() {
            out.append(&mut k.pending);
            while budget > 0 {
                let Ok(ev) = k.rx.try_recv() else { break };
                let (name, v) = match ev {
                    Ev::Out(v) => ("stdout", v),
                    Ev::Err(v) => ("stderr", v),
                    Ev::Eof => {
                        k.open_pipes -= 1;
                        continue;
                    }
                };
                budget = budget.saturating_sub(v.len());
                out.push(if typed {
                    t.chunks.push(v);
                    format!(
                        "{{\"handle\":{h},\"type\":\"{name}\",\"chunk\":{}}}",
                        t.chunks.len() - 1
                    )
                } else {
                    format!(
                        "{{\"handle\":{h},\"type\":\"{name}\",\"value\":\"{}\"}}",
                        hex(&v)
                    )
                });
            }
            if !k.exited {
                if let Ok(Some(st)) = k.child.try_wait() {
                    k.exited = true;
                    k.stdin = None;
                    let (code, sig) = status_parts(&st);
                    // `exited` is the process ending; `exit` (close) additionally waits for pipe EOF.
                    out.push(format!(
                        "{{\"handle\":{h},\"type\":\"exited\",\"code\":{},\"signal\":{}}}",
                        num(code),
                        num(sig)
                    ));
                    // Stash the final record on the entry; emitted once the pipes close.
                    k.last = Some(format!(
                        "{{\"handle\":{h},\"type\":\"exit\",\"code\":{},\"signal\":{}}}",
                        num(code),
                        num(sig)
                    ));
                }
            }
            if k.exited && k.open_pipes == 0 {
                out.extend(k.last.take());
                done.push(h);
            }
        }
        for h in done {
            t.kids.remove(&h);
        }
        format!("[{}]", out.join(","))
    })
}

/// Referenced children (or undelivered spawn failures) keep the event loop alive.
pub(crate) fn active() -> bool {
    TABLE.with(|t| {
        let t = t.borrow();
        !t.failed.is_empty() || t.kids.values().any(|k| k.refd)
    })
}

/// Queues `data` (hex) for the child's stdin, or closes it (`end`); the writer thread keeps the loop unblocked.
pub(crate) fn send_stdin(handle: u32, data: &str, end: bool) {
    send_stdin_bytes(handle, unhex(data), end);
}

pub(crate) fn send_stdin_bytes(handle: u32, data: Vec<u8>, end: bool) {
    TABLE.with(|t| {
        if let Some(k) = t.borrow_mut().kids.get_mut(&handle) {
            if end {
                k.stdin = None;
            } else if let Some(tx) = &k.stdin {
                let n = data.len();
                k.queued.fetch_add(n, Ordering::SeqCst);
                if tx.send(data).is_err() {
                    k.queued.fetch_sub(n, Ordering::SeqCst);
                }
            }
        }
    });
}

/// Whether the child `handle` keeps the event loop alive (`ref`/`unref`).
pub(crate) fn set_ref(handle: u32, refd: bool) {
    TABLE.with(|t| t.borrow_mut().kids.get_mut(&handle).map(|k| k.refd = refd));
}

pub(crate) fn kill(handle: u32, sig: i32) -> bool {
    TABLE.with(|t| {
        let mut t = t.borrow_mut();
        let Some(k) = t.kids.get_mut(&handle) else {
            return false;
        };
        if k.exited {
            return false;
        }
        let sent = crate::sys::kill(k.child.id() as i32, sig) == 0;
        if sent && sig != 0 {
            k.stdin = None;
        }
        sent
    })
}

#[derive(Default)]
struct Capture {
    data: Mutex<Vec<u8>>,
    finished: AtomicBool,
}

fn capture(
    mut pipe: impl Read + Send + 'static,
    total: Arc<AtomicUsize>,
    max: Option<usize>,
    over: Arc<AtomicBool>,
) -> Arc<Capture> {
    let cap = Arc::new(Capture::default());
    let c = cap.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut buf) {
            if over.load(Ordering::SeqCst) {
                continue; // keep draining so the child dies of our signal, not a closed pipe
            }
            c.data
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .extend_from_slice(&buf[..n]);
            if max.is_some_and(|m| total.fetch_add(n, Ordering::SeqCst) + n > m) {
                over.store(true, Ordering::SeqCst);
            }
        }
        c.finished.store(true, Ordering::SeqCst);
    });
    cap
}

pub(crate) fn sync(cmd: &str, args: &str, options: &str) -> String {
    let (args, o) = (
        parse_native(args).unwrap_or(Native::Undefined),
        parse_native(options).unwrap_or(Native::Undefined),
    );
    let fail = |e: &std::io::Error, code: &str| {
        format!(
            "{{\"error\":{},\"code\":{},\"errno\":null,\"path\":{}}}",
            q(&e.to_string()),
            q(code),
            q(cmd)
        )
    };
    if minus_one_id(&o) {
        return fail(&std::io::Error::from_raw_os_error(libc::EINVAL), "EINVAL");
    }
    // A signal outside 0..=64 can never be delivered: refuse before spawning, like the retired-engine host.
    if opt_num(&o, "killSignal").is_some_and(|n| !(0.0..=64.0).contains(&n)) {
        return fail(&std::io::Error::from_raw_os_error(libc::EINVAL), "EINVAL");
    }
    let mut c = command(cmd, &args, &o);
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let sig = opt_num(&o, "killSignal").map_or(15, |n| n as i32);
    let timeout = opt_num(&o, "timeout")
        .filter(|n| *n > 0.0)
        .map(|n| Duration::from_millis(n as u64));
    let max = opt_num(&o, "maxBuffer").map(|n| n as usize);
    let mut child = match spawn_retrying(&mut c) {
        Ok(c) => c,
        Err(e) => return fail(&e, error_code(&e)),
    };
    let pid = child.id();
    let (total, over) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let out = capture(
        child.stdout.take().expect("piped"),
        total.clone(),
        max,
        over.clone(),
    );
    let err = capture(
        child.stderr.take().expect("piped"),
        total,
        max,
        over.clone(),
    );
    let input = opt_str(&o, "input").map(unhex).unwrap_or_default();
    let mut stdin = child.stdin.take().expect("piped");
    // 0 = writing, 1 = done, 2 = the write failed (EPIPE: the child stopped reading its input)
    let writer = Arc::new(std::sync::atomic::AtomicU8::new(0));
    let w = writer.clone();
    std::thread::spawn(move || {
        w.store(
            if stdin.write_all(&input).is_ok() {
                1
            } else {
                2
            },
            Ordering::SeqCst,
        );
    });
    let started = Instant::now();
    let (mut killed_at, mut timed_out) = (None, false);
    let mut exit_seen: Option<Instant> = None;
    let status = loop {
        // A write failure caused by our own kill is not an input error.
        if killed_at.is_none() && writer.load(Ordering::SeqCst) == 2 {
            let _ = child.kill();
            let _ = child.wait();
            return format!(
                "{{\"error\":{},\"code\":\"EPIPE\",\"pid\":{pid}}}",
                q(&std::io::Error::from_raw_os_error(libc::EPIPE).to_string())
            );
        }
        if let Ok(Some(st)) = child.try_wait() {
            let both =
                || out.finished.load(Ordering::SeqCst) && err.finished.load(Ordering::SeqCst);
            // A grandchild may hold the pipes open forever after we killed the child: stop waiting shortly.
            let abandon =
                killed_at.is_some_and(|t: Instant| t.elapsed() > Duration::from_millis(100));
            // The writer settles within moments of the child's exit unless a grandchild still holds the stdin pipe open.
            let seen = *exit_seen.get_or_insert_with(Instant::now);
            let settled = writer.load(Ordering::SeqCst) != 0
                || killed_at.is_some()
                || seen.elapsed() > Duration::from_millis(200);
            if (both() && settled) || abandon {
                break st;
            }
        } else if killed_at.is_none() {
            if timeout.is_some_and(|l| started.elapsed() >= l) {
                timed_out = true;
            }
            if timed_out || over.load(Ordering::SeqCst) {
                crate::sys::kill(pid as i32, sig);
                killed_at = Some(Instant::now());
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let (code, signal) = status_parts(&status);
    let take = |c: &Capture| {
        hex(&std::mem::take(
            &mut *c.data.lock().unwrap_or_else(|p| p.into_inner()),
        ))
    };
    format!(
        "{{\"pid\":{pid},\"status\":{},\"signal\":{},\"stdout\":\"{}\",\"stderr\":\"{}\",\"timedOut\":{timed_out},\"maxBufferExceeded\":{}}}",
        num(code),
        num(signal),
        take(&out),
        take(&err),
        over.load(Ordering::SeqCst)
    )
}

impl Interp {
    pub(crate) fn install_child_process(&mut self) {
        let g = self.global.clone();
        let s = |a: &[Value], i: usize, it: &mut Interp| it.to_str(&arg(a, i)).to_string();
        let f = self.native(move |it, _, a| {
            // Flush parent output first so an inheriting child's lines land after it.
            it.flush_partial();
            let cmd = s(a, 0, it);
            match spawn(&cmd, &s(a, 1, it), &s(a, 2, it)) {
                Ok(handle) => Ok(Value::Number(f64::from(handle))),
                Err(e) => Err(start_error(it, &cmd, &e)),
            }
        });
        g.declare("__thaw_child_process_spawn", f, true);
        let f = self.native(move |it, _, a| {
            Ok(Value::str(&sync(&s(a, 0, it), &s(a, 1, it), &s(a, 2, it))))
        });
        g.declare("__thaw_child_process_sync", f, true);
        let f = self.native(|it, _, a| {
            let (h, sig) = (it.num(&arg(a, 0)) as u32, it.num(&arg(a, 1)) as i32);
            Ok(Value::Bool(kill(h, sig)))
        });
        g.declare("__thaw_child_process_kill", f, true);
        let f = self.native(|it, _, a| {
            set_ref(it.num(&arg(a, 0)) as u32, arg(a, 1).truthy());
            Ok(Value::Undefined)
        });
        g.declare("__thaw_child_process_ref", f, true);
        let f = self.native(move |it, _, a| {
            let (h, end) = (it.num(&arg(a, 0)) as u32, arg(a, 2).truthy());
            // a typed array crosses as bytes; the legacy hex string still works
            match Interp::typed_of(&arg(a, 1)) {
                Some(buf) => send_stdin_bytes(h, buf.window(), end),
                None => send_stdin(h, &s(a, 1, it), end),
            }
            Ok(Value::Bool(true))
        });
        g.declare("__thaw_child_process_stdin", f, true);
        let f = self.native(|_, _, a| Ok(Value::str(&poll_mode(arg(a, 0).truthy()))));
        g.declare("__thaw_child_process_poll", f, true);
        let f = self.native(|it, _, a| {
            let i = it.num(&arg(a, 0)) as usize;
            let bytes = TABLE.with(|t| t.borrow_mut().chunks.get_mut(i).map(std::mem::take));
            Ok(it.array_buffer_from_vec(bytes.unwrap_or_default()))
        });
        g.declare("__thaw_child_process_chunk", f, true);
        let f = self.native(|it, _, a| {
            let h = it.num(&arg(a, 0)) as u32;
            let n = TABLE.with(|t| {
                t.borrow()
                    .kids
                    .get(&h)
                    .map_or(0, |k| k.queued.load(Ordering::SeqCst))
            });
            Ok(Value::Number(n as f64))
        });
        g.declare("__thaw_child_process_stdin_queued", f, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `sh -c script` through `spawn`/`poll`; returns output chunks as (is_stderr, bytes) in delivery order.
    fn run_sh(script: &str) -> Vec<(bool, Vec<u8>)> {
        spawn("/bin/sh", &format!("[\"-c\",{}]", q(script)), "{}").expect("sh starts");
        let mut got = vec![];
        let start = Instant::now();
        loop {
            let Native::Array(events) = parse_native(&poll()).expect("poll json") else {
                panic!("poll returns an array");
            };
            for e in &events {
                match opt_str(e, "type") {
                    Some("stdout") => got.push((false, unhex(opt_str(e, "value").unwrap_or("")))),
                    Some("stderr") => got.push((true, unhex(opt_str(e, "value").unwrap_or("")))),
                    Some("exit") => return got,
                    _ => {}
                }
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "child did not exit"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    #[cfg(unix)]
    fn earlier_stderr_is_delivered_before_later_stdout() {
        let got = run_sh("printf x >&2; sleep 0.3; printf abcd");
        assert_eq!(got, vec![(true, b"x".to_vec()), (false, b"abcd".to_vec())]);
    }

    #[test]
    #[cfg(unix)]
    fn readable_pipes_are_delivered_stdout_first() {
        use std::os::unix::io::FromRawFd;
        // Both pipes already hold data and are closed, so the first poll sees both readable at once.
        let pipe_with = |data: &[u8]| {
            let mut fds = [0; 2];
            assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
            unsafe { std::fs::File::from_raw_fd(fds[1]) }
                .write_all(data)
                .unwrap();
            fds[0]
        };
        let err = pipe_with(b"x");
        let out = pipe_with(b"abcd");
        let file = |fd| unsafe { std::fs::File::from_raw_fd(fd) };
        let pipes = vec![
            Pipe {
                fd: out,
                reader: Box::new(file(out)),
                stderr: false,
            },
            Pipe {
                fd: err,
                reader: Box::new(file(err)),
                stderr: true,
            },
        ];
        let (tx, rx) = mpsc::sync_channel(64);
        read_pipes(pipes, &tx);
        let got: Vec<String> = rx
            .try_iter()
            .map(|e| match e {
                Ev::Out(v) => format!("out {}", String::from_utf8_lossy(&v)),
                Ev::Err(v) => format!("err {}", String::from_utf8_lossy(&v)),
                Ev::Eof => "eof".into(),
            })
            .collect();
        assert_eq!(got, ["out abcd", "err x", "eof", "eof"]);
    }
}
