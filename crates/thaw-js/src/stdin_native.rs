//! The `process.stdin` reader thread and terminal raw mode, engine-free: thaw-v8 includes this file too.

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
            // libuv's read size, so a file or a full pipe arrives in Node's chunks
            let mut buffer = vec![0u8; 65536];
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
            StdinEvent::Data(value) => format!(
                r#"{{"type":"data","value":"{}"}}"#,
                crate::hexcodec::hex_encode(&value)
            ),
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

/// The reader is still open, referenced or not.
#[allow(dead_code)] // thaw-v8's loop
pub(crate) fn reading() -> bool {
    HOST_STDIN.with(|s| s.borrow().is_some())
}

pub(crate) fn set_stdin_ref(refed: bool) {
    HOST_STDIN_UNREFED.with(|flag| flag.set(!refed));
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

pub(crate) fn set_stdin_raw_mode(enabled: bool) -> bool {
    set_fd_raw_mode(0, enabled)
}
