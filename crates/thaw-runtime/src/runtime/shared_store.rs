// Cross-thread shared byte stores (`SharedArrayBuffer`) and the `Atomics.wait` / `notify` / `waitAsync` futex table.
//
// A shared store lives outside every thread's arena: a zeroed allocation of its maximum length (so a growable store never
// moves) behind a registry id and an explicit reference count. A message that carries a SharedArrayBuffer retains the
// store for the receiving thread instead of copying it; the allocation is freed when the last holder releases it.
// Waiters park per (store id, byte offset) in FIFO order; `notify` wakes the oldest first.

use std::sync::atomic::AtomicUsize;
use std::sync::Condvar;

/// One shared allocation.
struct SharedBlock {
    ptr: *mut u8,
    len: AtomicUsize,
    max: usize,
    refs: AtomicUsize,
}

// SAFETY: the allocation is plain bytes only accessed through atomics or by the program's own (racy by spec) element
// reads and writes; the block itself is immutable apart from its atomic fields.
unsafe impl Send for SharedBlock {}
unsafe impl Sync for SharedBlock {}

impl SharedBlock {
    fn layout(max: usize) -> std::alloc::Layout {
        std::alloc::Layout::from_size_align(max.max(1), 16).expect("shared store layout")
    }
}

impl Drop for SharedBlock {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `alloc_zeroed` with this layout and is freed exactly once.
        unsafe { std::alloc::dealloc(self.ptr, Self::layout(self.max)) };
    }
}

fn shared_table() -> &'static Mutex<HashMap<u64, Arc<SharedBlock>>> {
    static TABLE: OnceLock<Mutex<HashMap<u64, Arc<SharedBlock>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_SHARED_STORE: AtomicU64 = AtomicU64::new(1);

fn shared_block(id: u64) -> Option<Arc<SharedBlock>> {
    shared_table().lock().expect("shared table lock").get(&id).cloned()
}

fn shared_alloc(len: usize, max: usize) -> u64 {
    let max = max.max(len);
    if max > isize::MAX as usize / 2 {
        return 0;
    }
    // SAFETY: the layout has a non-zero size.
    let ptr = unsafe { std::alloc::alloc_zeroed(SharedBlock::layout(max)) };
    if ptr.is_null() {
        return 0;
    }
    let id = NEXT_SHARED_STORE.fetch_add(1, Ordering::Relaxed);
    let block = SharedBlock { ptr, len: AtomicUsize::new(len), max, refs: AtomicUsize::new(1) };
    shared_table().lock().expect("shared table lock").insert(id, Arc::new(block));
    id
}

fn shared_retain(id: u64) -> bool {
    match shared_block(id) {
        Some(block) => {
            block.refs.fetch_add(1, Ordering::AcqRel);
            true
        }
        None => false,
    }
}

/// Drops one reference; the store is freed (once nobody uses the block any more) at zero.
fn shared_release(id: u64) -> bool {
    let Some(block) = shared_block(id) else {
        return false;
    };
    if block.refs.fetch_sub(1, Ordering::AcqRel) == 1 {
        shared_table().lock().expect("shared table lock").remove(&id);
    }
    true
}

/// Growth only, within the reserved maximum; true when the store now has `new_len` bytes.
fn shared_grow(id: u64, new_len: usize) -> bool {
    let Some(block) = shared_block(id) else {
        return false;
    };
    let mut current = block.len.load(Ordering::Acquire);
    loop {
        if new_len < current || new_len > block.max {
            return false;
        }
        match block.len.compare_exchange(current, new_len, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(actual) => current = actual,
        }
    }
}

/// A new shared store of `len` bytes that can grow to `max`; returns its id (0 on failure). The caller owns one reference.
#[no_mangle]
pub extern "C" fn thaw_shared_alloc(len: f64, max: f64) -> f64 {
    shared_alloc(len as usize, max as usize) as f64
}

/// A message took another reference to the store (it crosses to another thread by id, not by copy).
#[no_mangle]
pub extern "C" fn thaw_shared_retain(id: f64) -> f64 {
    f64::from(u8::from(shared_retain(id as u64)))
}

#[no_mangle]
pub extern "C" fn thaw_shared_release(id: f64) -> f64 {
    f64::from(u8::from(shared_release(id as u64)))
}

/// A thaw-js `ArrayBuffer` aliasing a shared store crosses to another thread by id: the id of the block starting at
/// `ptr` with one more reference taken, 0 when `ptr` is not a shared store.
#[no_mangle]
pub extern "C" fn thaw_sab_share_ptr(ptr: *const u8) -> f64 {
    let found = shared_table().lock().expect("shared table lock").iter().find(|(_, block)| std::ptr::eq(block.ptr.cast_const(), ptr)).map(|(id, _)| *id);
    match found {
        Some(id) if shared_retain(id) => id as f64,
        _ => 0.0,
    }
}

/// The first byte of the store (stable for its lifetime); null for an unknown id.
#[no_mangle]
pub extern "C" fn thaw_shared_ptr(id: f64) -> *mut u8 {
    shared_block(id as u64).map_or(std::ptr::null_mut(), |block| block.ptr)
}

#[no_mangle]
pub extern "C" fn thaw_shared_len(id: f64) -> f64 {
    shared_block(id as u64).map_or(0.0, |block| block.len.load(Ordering::Acquire) as f64)
}

#[no_mangle]
pub extern "C" fn thaw_shared_grow(id: f64, new_len: f64) -> f64 {
    f64::from(u8::from(shared_grow(id as u64, new_len as usize)))
}

/// What an `Atomics.wait` call ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitOutcome {
    Ok,
    NotEqual,
    TimedOut,
    /// The waiting thread was asked to stop (`terminate()`, `process.exit`): it never resumes user code.
    Stopped,
}

#[allow(dead_code)] // Async is constructed once waitAsync is wired to the compiler
enum WaiterKind {
    Sync,
    /// `waitAsync`: a wake posts the token to the owning thread's mailbox, whose loop resolves the promise.
    Async { mailbox: Arc<Mailbox>, token: u64 },
}

struct Waiter {
    kind: WaiterKind,
    woken: Mutex<bool>,
    wake: Condvar,
}

type FutexKey = (u64, usize);

fn futex_table() -> &'static Mutex<HashMap<FutexKey, VecDeque<Arc<Waiter>>>> {
    static TABLE: OnceLock<Mutex<HashMap<FutexKey, VecDeque<Arc<Waiter>>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The element at `offset` (4 or 8 bytes wide, aligned) read atomically; `None` when it is out of range or misaligned.
fn load_shared_element(block: &SharedBlock, offset: usize, width: usize) -> Option<i64> {
    let len = block.len.load(Ordering::Acquire);
    if !offset.is_multiple_of(width) || offset + width > len {
        return None;
    }
    // SAFETY: in range of the live allocation and naturally aligned (the allocation is 16-byte aligned).
    unsafe {
        let at = block.ptr.add(offset);
        Some(match width {
            4 => i64::from((*(at as *const std::sync::atomic::AtomicI32)).load(Ordering::SeqCst)),
            _ => (*(at as *const std::sync::atomic::AtomicI64)).load(Ordering::SeqCst),
        })
    }
}

/// How often a parked waiter looks at its stop predicate.
const WAIT_SLICE: Duration = Duration::from_millis(20);

/// `Atomics.wait(ta, index, expected, timeout)` on the store `id`: parks while the element still equals `expected`.
/// The comparison and the enqueue happen under the futex lock, so a `notify` that follows a change is never missed.
fn futex_wait(
    id: u64,
    offset: usize,
    width: usize,
    expected: i64,
    timeout: Option<Duration>,
    should_stop: &dyn Fn() -> bool,
) -> WaitOutcome {
    let Some(block) = shared_block(id) else {
        return WaitOutcome::NotEqual;
    };
    let waiter = Arc::new(Waiter { kind: WaiterKind::Sync, woken: Mutex::new(false), wake: Condvar::new() });
    {
        let mut table = futex_table().lock().expect("futex lock");
        match load_shared_element(&block, offset, width) {
            Some(value) if value == expected => {}
            _ => return WaitOutcome::NotEqual,
        }
        table.entry((id, offset)).or_default().push_back(Arc::clone(&waiter));
    }
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut woken = waiter.woken.lock().expect("waiter lock");
    let outcome = loop {
        if *woken {
            return WaitOutcome::Ok;
        }
        if should_stop() {
            break WaitOutcome::Stopped;
        }
        let slice = match deadline {
            None => WAIT_SLICE,
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    break WaitOutcome::TimedOut;
                }
                (deadline - now).min(WAIT_SLICE)
            }
        };
        woken = waiter.wake.wait_timeout(woken, slice).expect("waiter wait").0;
    };
    drop(woken);
    // Leave the queue; if `notify` already took this waiter, that wake wins.
    let mut table = futex_table().lock().expect("futex lock");
    let removed = remove_waiter(&mut table, (id, offset), &waiter);
    if removed {
        outcome
    } else {
        WaitOutcome::Ok
    }
}

fn remove_waiter(table: &mut HashMap<FutexKey, VecDeque<Arc<Waiter>>>, key: FutexKey, waiter: &Arc<Waiter>) -> bool {
    let Some(queue) = table.get_mut(&key) else {
        return false;
    };
    let before = queue.len();
    queue.retain(|queued| !Arc::ptr_eq(queued, waiter));
    let removed = queue.len() != before;
    if queue.is_empty() {
        table.remove(&key);
    }
    removed
}

/// `Atomics.notify(ta, index, count)`: wakes up to `count` waiters, oldest first; returns how many it woke.
fn futex_notify(id: u64, offset: usize, count: usize) -> usize {
    let mut table = futex_table().lock().expect("futex lock");
    let Some(queue) = table.get_mut(&(id, offset)) else {
        return 0;
    };
    let mut woken = 0;
    while woken < count {
        let Some(waiter) = queue.pop_front() else {
            break;
        };
        match &waiter.kind {
            WaiterKind::Sync => {
                *waiter.woken.lock().expect("waiter lock") = true;
                waiter.wake.notify_one();
            }
            WaiterKind::Async { mailbox, token } => mailbox.push(WorkerEvent::Message(token.to_string())),
        }
        woken += 1;
    }
    if queue.is_empty() {
        table.remove(&(id, offset));
    }
    woken
}

/// `Atomics.waitAsync`: `NotEqual` when the element already differs, otherwise the waiter is queued and a wake posts
/// `token` (as a message) to `mailbox`. A timeout is the caller's business (`futex_cancel_async`).
#[allow(dead_code)]
fn futex_wait_async(id: u64, offset: usize, width: usize, expected: i64, mailbox: Arc<Mailbox>, token: u64) -> WaitOutcome {
    let Some(block) = shared_block(id) else {
        return WaitOutcome::NotEqual;
    };
    let waiter = Arc::new(Waiter { kind: WaiterKind::Async { mailbox, token }, woken: Mutex::new(false), wake: Condvar::new() });
    let mut table = futex_table().lock().expect("futex lock");
    match load_shared_element(&block, offset, width) {
        Some(value) if value == expected => {
            table.entry((id, offset)).or_default().push_back(waiter);
            WaitOutcome::Ok
        }
        _ => WaitOutcome::NotEqual,
    }
}

/// A `waitAsync` timeout: true when the token was still queued (and is now gone), false when a wake already took it.
#[allow(dead_code)]
fn futex_cancel_async(id: u64, offset: usize, token: u64) -> bool {
    let mut table = futex_table().lock().expect("futex lock");
    let Some(queue) = table.get_mut(&(id, offset)) else {
        return false;
    };
    let before = queue.len();
    queue.retain(|queued| !matches!(&queued.kind, WaiterKind::Async { token: queued_token, .. } if *queued_token == token));
    let removed = queue.len() != before;
    if queue.is_empty() {
        table.remove(&(id, offset));
    }
    removed
}

/// Blocking `Atomics.wait`: 0 "ok", 1 "not-equal", 2 "timed-out", 3 the thread is stopping. `timeout_ms` < 0 or NaN
/// waits forever. `width` is 4 (Int32Array) or 8 (BigInt64Array).
#[no_mangle]
pub extern "C" fn thaw_atomics_wait(id: f64, byte_offset: f64, width: f64, expected: i64, timeout_ms: f64) -> f64 {
    let timeout = (timeout_ms.is_finite() && timeout_ms >= 0.0).then(|| Duration::from_secs_f64(timeout_ms / 1000.0));
    let outcome = futex_wait(id as u64, byte_offset as usize, width as usize, expected, timeout, &thread_stop_requested);
    f64::from(match outcome {
        WaitOutcome::Ok => 0u8,
        WaitOutcome::NotEqual => 1,
        WaitOutcome::TimedOut => 2,
        WaitOutcome::Stopped => 3,
    })
}

/// `Atomics.notify`: how many waiters were woken.
#[no_mangle]
pub extern "C" fn thaw_atomics_notify(id: f64, byte_offset: f64, count: f64) -> f64 {
    let count = if count.is_nan() || count < 0.0 { usize::MAX } else { count as usize };
    futex_notify(id as u64, byte_offset as usize, count) as f64
}

#[cfg(test)]
mod shared_store_tests {
    use super::*;

    fn never() -> bool {
        false
    }

    fn store_with_i32s(count: usize) -> u64 {
        shared_alloc(count * 4, count * 4)
    }

    fn write_i32(id: u64, index: usize, value: i32) {
        let block = shared_block(id).unwrap();
        // SAFETY: in range and aligned.
        unsafe { (*(block.ptr.add(index * 4) as *const std::sync::atomic::AtomicI32)).store(value, Ordering::SeqCst) };
    }

    #[test]
    fn the_store_is_freed_when_the_last_reference_is_released() {
        let id = shared_alloc(16, 64);
        assert_ne!(id, 0);
        assert!(shared_retain(id));
        assert!(shared_release(id));
        assert!(shared_block(id).is_some());
        assert!(shared_release(id));
        assert!(shared_block(id).is_none());
        assert!(!shared_retain(id));
    }

    #[test]
    fn a_growable_store_grows_in_place_up_to_its_maximum_and_never_shrinks() {
        let id = shared_alloc(8, 32);
        let before = shared_block(id).unwrap().ptr;
        assert!(shared_grow(id, 16));
        assert!(!shared_grow(id, 8));
        assert!(!shared_grow(id, 33));
        assert_eq!(shared_block(id).unwrap().ptr, before);
        assert_eq!(thaw_shared_len(id as f64), 16.0);
        shared_release(id);
    }

    #[test]
    fn wait_reports_not_equal_and_timed_out() {
        let id = store_with_i32s(2);
        write_i32(id, 0, 5);
        assert_eq!(futex_wait(id, 0, 4, 6, Some(Duration::from_millis(5)), &never), WaitOutcome::NotEqual);
        let started = Instant::now();
        assert_eq!(futex_wait(id, 0, 4, 5, Some(Duration::from_millis(60)), &never), WaitOutcome::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(60));
        // misaligned and out of range never park
        assert_eq!(futex_wait(id, 2, 4, 5, Some(Duration::from_millis(5)), &never), WaitOutcome::NotEqual);
        assert_eq!(futex_wait(id, 8, 4, 0, Some(Duration::from_millis(5)), &never), WaitOutcome::NotEqual);
        assert!(futex_table().lock().unwrap().get(&(id, 0)).is_none());
        shared_release(id);
    }

    #[test]
    fn notify_wakes_the_oldest_waiters_first_and_reports_the_count() {
        let id = store_with_i32s(1);
        let order = Arc::new(Mutex::new(Vec::new()));
        let mut threads = Vec::new();
        for index in 0..4 {
            let order = Arc::clone(&order);
            threads.push(thread::spawn(move || {
                let outcome = futex_wait(id, 0, 4, 0, None, &never);
                order.lock().unwrap().push((index, outcome));
            }));
            // each waiter enqueues before the next starts
            while futex_table().lock().unwrap().get(&(id, 0)).map_or(0, VecDeque::len) != index + 1 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(futex_notify(id, 0, 2), 2);
        while order.lock().unwrap().len() < 2 {
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(30));
        assert_eq!(order.lock().unwrap().len(), 2, "only the notified count wakes");
        let mut first_two: Vec<usize> = order.lock().unwrap().iter().map(|(index, _)| *index).collect();
        first_two.sort_unstable();
        assert_eq!(first_two, vec![0, 1], "oldest waiters first");
        assert_eq!(futex_notify(id, 0, usize::MAX), 2);
        assert_eq!(futex_notify(id, 0, 1), 0);
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(order.lock().unwrap().iter().all(|(_, outcome)| *outcome == WaitOutcome::Ok));
        shared_release(id);
    }

    #[test]
    fn a_stopping_thread_leaves_its_wait() {
        let id = store_with_i32s(1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waiter_stop = Arc::clone(&stop);
        let waiter = thread::spawn(move || futex_wait(id, 0, 4, 0, None, &|| waiter_stop.load(Ordering::SeqCst)));
        thread::sleep(Duration::from_millis(40));
        stop.store(true, Ordering::SeqCst);
        assert_eq!(waiter.join().unwrap(), WaitOutcome::Stopped);
        assert_eq!(futex_notify(id, 0, 1), 0, "a stopped waiter no longer holds a queue slot");
        shared_release(id);
    }

    #[cfg(unix)]
    #[test]
    fn wait_async_is_woken_by_notify_and_cancelled_by_its_timeout() {
        let id = store_with_i32s(1);
        let mailbox = Mailbox::new().expect("mailbox");
        assert_eq!(futex_wait_async(id, 0, 4, 1, Arc::clone(&mailbox), 7), WaitOutcome::NotEqual);
        assert_eq!(futex_wait_async(id, 0, 4, 0, Arc::clone(&mailbox), 7), WaitOutcome::Ok);
        assert_eq!(futex_wait_async(id, 0, 4, 0, Arc::clone(&mailbox), 8), WaitOutcome::Ok);
        assert!(futex_cancel_async(id, 0, 8));
        assert!(!futex_cancel_async(id, 0, 8));
        assert_eq!(futex_notify(id, 0, 5), 1);
        let events = mailbox.drain();
        assert!(matches!(events.as_slice(), [WorkerEvent::Message(token)] if token == "7"));
        assert!(!futex_cancel_async(id, 0, 7), "a woken token is no longer cancellable");
        shared_release(id);
    }

    #[test]
    fn ping_pong_between_two_threads_loses_no_wake() {
        const ROUNDS: i32 = 20_000;
        let id = store_with_i32s(2);
        let block = shared_block(id).unwrap();
        let word = |index: usize| -> &'static std::sync::atomic::AtomicI32 {
            // SAFETY: the store outlives the threads (released after the joins) and the offsets are aligned.
            unsafe { &*(block.ptr.add(index * 4) as *const std::sync::atomic::AtomicI32) }
        };
        let (ping, pong) = (word(0), word(1));
        let echo = thread::spawn(move || {
            for round in 1..=ROUNDS {
                while ping.load(Ordering::SeqCst) != round {
                    futex_wait(id, 0, 4, i64::from(round - 1), Some(Duration::from_secs(10)), &never);
                }
                pong.store(round, Ordering::SeqCst);
                futex_notify(id, 4, 1);
            }
        });
        for round in 1..=ROUNDS {
            ping.store(round, Ordering::SeqCst);
            futex_notify(id, 0, 1);
            while pong.load(Ordering::SeqCst) != round {
                futex_wait(id, 4, 4, i64::from(round - 1), Some(Duration::from_secs(10)), &never);
            }
        }
        echo.join().unwrap();
        shared_release(id);
    }

    #[test]
    fn many_threads_notified_in_a_storm_all_wake() {
        const WAITERS: usize = 32;
        let id = store_with_i32s(1);
        let woken = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..WAITERS)
            .map(|_| {
                let woken = Arc::clone(&woken);
                thread::spawn(move || {
                    if futex_wait(id, 0, 4, 0, Some(Duration::from_secs(10)), &never) == WaitOutcome::Ok {
                        woken.fetch_add(1, Ordering::SeqCst);
                    }
                })
            })
            .collect();
        let mut total = 0;
        while total < WAITERS {
            total += futex_notify(id, 0, usize::MAX);
            thread::yield_now();
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(woken.load(Ordering::SeqCst), WAITERS);
        shared_release(id);
    }
}
