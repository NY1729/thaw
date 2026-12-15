//! Registry of the live object records and captured scopes of this thread: the node set a cycle collector will
//! walk. Measurement only for now (`mem_trace` prints the counts); nothing is collected here.
//!
//! Thread-local like `mem_trace`. A realm's JS can run on other OS threads (the thread coroutine backend, the
//! default unless a native addon is registered): those threads have their own registries, and a node dropped on
//! a thread other than the one that created it cannot be removed from its registry.
//!
//! Entries are `Weak`, so the registry never keeps a node alive. A node's `Drop` frees its slot first (the slot is
//! `None` and goes on a free list; no other node is touched), so on the creating thread the registry holds exactly
//! the live nodes. The one exception is a node dropped on another thread: its entry stays as a `Weak` to a dead
//! node. That keeps the node's allocation (not its contents) until a sweep. `STALE` counts those removals; a sweep
//! runs only when `STALE` is non-zero (when the list must grow past its threshold, and at realm teardown), so a
//! single-threaded run never scans the lists. No `unsafe` is needed, which is why this is not a `*const` list:
//! a stale `Weak` is harmless, a stale raw pointer would be UB.
//!
//! Objects are registered eagerly (`new_obj`). Scopes are registered lazily: only the scopes a closure captures,
//! and their ancestors up to the first one already registered (`capture_scope`). A frame or block scope that no
//! closure captures never touches the registry; its `Drop` only reads one `Cell`.
use crate::{Obj, ObjData, Scope};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Removals that found their node's entry in another thread's list: those entries are stale until a sweep.
static STALE: AtomicUsize = AtomicUsize::new(0);

/// `reg_idx` of a node that is not in the registry.
pub(crate) const NONE: u32 = u32::MAX;

/// Registrations since the last collection attempt at which a young collection is due.
const YOUNG_MAX: usize = 8192;

/// The first sweep happens at this many entries.
const SWEEP_MIN: usize = 1024;

/// A node the registry lists; it keeps its own index in the list.
pub(crate) trait Node {
    fn reg_idx(&self) -> &Cell<u32>;
}

impl Node for ObjData {
    fn reg_idx(&self) -> &Cell<u32> {
        &self.reg_idx
    }
}

impl Node for Scope {
    fn reg_idx(&self) -> &Cell<u32> {
        &self.reg_idx
    }
}

struct List<T: Node> {
    /// Slot `i` holds the node whose `reg_idx` is `i`; a `None` slot is listed in `free`.
    entries: Vec<Option<Weak<T>>>,
    /// Empty slots, reused before the list grows.
    free: Vec<usize>,
    /// The length at which growing the list sweeps first.
    sweep_at: usize,
    /// The live count at which a collection is due (`usize::MAX` = the trigger is off).
    gc_at: usize,
    /// Slots registered since the last collection attempt (young generation); recorded only while the trigger is
    /// armed. A slot may since have been freed or reused: readers re-check the entry.
    young: Vec<u32>,
}

impl<T: Node> List<T> {
    const fn new() -> Self {
        List {
            entries: Vec::new(),
            free: Vec::new(),
            sweep_at: SWEEP_MIN,
            gc_at: usize::MAX,
            young: Vec::new(),
        }
    }

    fn live(&self) -> usize {
        self.entries.len() - self.free.len()
    }

    /// Slots are stable: no other node is touched, so an add or a remove costs the node itself plus one slot.
    /// Growing past `sweep_at` sweeps first, but only when some node died on another thread (`STALE`).
    fn add(&mut self, node: &Rc<T>) {
        let idx = match self.free.pop() {
            Some(i) => i,
            None => {
                if self.entries.len() >= self.sweep_at && STALE.load(Ordering::Relaxed) > 0 {
                    self.sweep();
                }
                match self.free.pop() {
                    Some(i) => i,
                    None => {
                        self.entries.push(None);
                        self.entries.len() - 1
                    }
                }
            }
        };
        node.reg_idx().set(idx as u32);
        self.entries[idx] = Some(Rc::downgrade(node));
        if self.gc_at != usize::MAX {
            self.young.push(idx as u32);
        }
        if self.live() >= self.gc_at {
            set_due(true);
        } else if self.young.len() >= YOUNG_MAX {
            set_due(false);
        }
    }

    /// Frees `node`'s slot (its index is `reg_idx`), if this list holds it: a node dropped on another thread is
    /// not here, and its stale entry is left for `sweep`.
    fn remove(&mut self, node: &T) {
        let idx = node.reg_idx().get();
        if idx == NONE {
            return;
        }
        let Some(slot) = self.entries.get_mut(idx as usize) else {
            return;
        };
        if slot
            .as_ref()
            .is_some_and(|w| std::ptr::eq(w.as_ptr(), node))
        {
            // Dropping the `Weak` here touches only `node`, which is being dropped anyway.
            *slot = None;
            self.free.push(idx as usize);
        } else {
            // Dropped on another thread: its entry is in the creating thread's list and goes stale there.
            STALE.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Frees the slots whose node is gone (dead on another thread) and sets the next growth threshold.
    fn sweep(&mut self) {
        for (i, slot) in self.entries.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|w| w.strong_count() == 0) {
                *slot = None;
                self.free.push(i);
            }
        }
        self.sweep_at = (2 * self.live()).max(SWEEP_MIN);
    }
}

thread_local! {
    static OBJS: RefCell<List<ObjData>> = const { RefCell::new(List::new()) };
    static SCOPES: RefCell<List<Scope>> = const { RefCell::new(List::new()) };
    /// Set by `add` when a list reaches its `gc_at`; read at the interpreter's safe points (`due`).
    static DUE: Cell<bool> = const { Cell::new(false) };
    /// Set with `DUE` when the due collection is a full one (a live count reached its `gc_at`).
    static DUE_FULL: Cell<bool> = const { Cell::new(false) };
    /// The trigger's floor on this thread (`usize::MAX` = never armed). See `threshold`.
    static FLOOR: Cell<usize> = const { Cell::new(usize::MAX) };
    /// Bytes of byte stores created since the last full collection (see `note_bytes`).
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

/// Byte stores created between two forced collections: a store is one object whatever its size, so a loop that
/// makes large buffers would otherwise hold them (and the compiled program's pinned stores behind them) until
/// the object count alone reaches its threshold.
const BYTES_TRIGGER: usize = 32 << 20;

/// Counts `n` bytes of a new byte store; past `BYTES_TRIGGER` a full collection becomes due.
#[inline]
pub(crate) fn note_bytes(n: usize) {
    if n < 4096 {
        return;
    }
    let armed = FLOOR.with(Cell::get) != usize::MAX;
    let total = BYTES.with(|b| {
        let t = b.get().saturating_add(n);
        b.set(t);
        t
    });
    if armed && total >= BYTES_TRIGGER {
        BYTES.with(|b| b.set(0));
        set_due(true);
    }
}

#[cold]
fn set_due(full: bool) {
    DUE.with(|d| d.set(true));
    if full {
        DUE_FULL.with(|d| d.set(true));
    }
}

/// Whether the collection that is due is a full one; reading it clears the mark.
pub(crate) fn take_due_full() -> bool {
    DUE_FULL.with(|d| d.replace(false))
}

/// Whether a collection is due on this thread: one thread-local load, read at each safe point.
#[inline]
pub(crate) fn due() -> bool {
    DUE.with(Cell::get)
}

pub(crate) fn clear_due() {
    DUE.with(|d| d.set(false));
}

/// The live count at which a list next makes a collection due: `max(floor, 2 x live)`, or 0 for a floor of 0 (every
/// registration is due; stress mode).
pub(crate) fn threshold(floor: usize, live: usize) -> usize {
    if floor == 0 {
        0
    } else {
        floor.max(live.saturating_mul(2))
    }
}

/// Arms the trigger on this thread: a collection is due once a list's live count reaches `floor`.
pub(crate) fn arm(floor: usize) {
    FLOOR.with(|f| f.set(floor));
    set_thresholds();
}

/// `arm`, unless this thread is already armed. `Interp::build` calls it for every realm; a later realm must not
/// reset a threshold that collections have raised.
pub(crate) fn arm_default(floor: usize) {
    if FLOOR.with(Cell::get) == usize::MAX {
        arm(floor);
    }
}

/// Re-sets the thresholds from the live counts after a collection attempt (also a skipped one, so a busy or
/// disabled collector does not re-trigger at every safe point). A no-op when the trigger is off.
/// A young attempt (`full` false) leaves the full thresholds alone: they follow the live counts of the last full one,
/// or they would run away from a growing heap at every young attempt.
pub(crate) fn rearm(full: bool) {
    if FLOOR.with(Cell::get) != usize::MAX {
        clear_young();
        if full {
            BYTES.with(|b| b.set(0));
            set_thresholds();
        }
    }
}

/// Starts a new young generation: every node registered so far counts as old.
pub(crate) fn clear_young() {
    let _ = OBJS.try_with(|r| {
        if let Ok(mut l) = r.try_borrow_mut() {
            l.young.clear();
        }
    });
    let _ = SCOPES.try_with(|r| {
        if let Ok(mut l) = r.try_borrow_mut() {
            l.young.clear();
        }
    });
}

fn set_thresholds() {
    let floor = FLOOR.with(Cell::get);
    let _ = OBJS.try_with(|r| {
        if let Ok(mut l) = r.try_borrow_mut() {
            l.gc_at = threshold(floor, l.live());
        }
    });
    let _ = SCOPES.try_with(|r| {
        if let Ok(mut l) = r.try_borrow_mut() {
            l.gc_at = threshold(floor, l.live());
        }
    });
}

/// Adds a new object record. Called once, from `new_obj`.
#[inline]
pub(crate) fn register_obj(obj: &Obj) {
    let _ = OBJS.try_with(|r| r.borrow_mut().add(obj));
}

/// Removes `node` from the object list; called from its `Drop`, before its fields drop.
#[inline]
pub(crate) fn unregister_obj(node: &ObjData) {
    let _ = OBJS.try_with(|r| r.borrow_mut().remove(node));
}

/// Registers `scope` and each ancestor not yet registered. Called for every scope a closure captures.
pub(crate) fn capture_scope(scope: &Rc<Scope>) {
    let mut cur = scope;
    while cur.reg_idx.get() == NONE {
        let _ = SCOPES.try_with(|r| r.borrow_mut().add(cur));
        match &cur.parent {
            Some(p) => cur = p,
            None => break,
        }
    }
}

/// Removes `node` from the scope list; called from `Scope::drop`.
pub(crate) fn unregister_scope(node: &Scope) {
    // The common case (a frame no closure captured) returns before touching the thread-local.
    if node.reg_idx.get() == NONE {
        return;
    }
    let _ = SCOPES.try_with(|r| r.borrow_mut().remove(node));
}

/// Drops the stale entries of both lists (nodes that died on another thread). Called at realm teardown.
pub(crate) fn sweep_stale() {
    if STALE.load(Ordering::Relaxed) == 0 {
        return;
    }
    let _ = OBJS.try_with(|r| r.borrow_mut().sweep());
    let _ = SCOPES.try_with(|r| r.borrow_mut().sweep());
}

/// The registry of the realm that is handing control to another thread (thread coroutine backend): the node lists and
/// the trigger state. It travels with the control like the other host tables (`host::park_host_tls`), so the JS
/// that runs on a coroutine thread registers into, and drops from, the same lists as the host thread's JS, and one
/// collection sees the whole realm. Only one thread runs at a time, so the lists are never used by two threads at once.
pub(crate) struct Parked {
    objs: List<ObjData>,
    scopes: List<Scope>,
    due: bool,
    due_full: bool,
    floor: usize,
}

// SAFETY: the lists hold `Weak` handles to `Rc` nodes, which are not `Send`; the hand-off is strictly alternating
// (see `host::SendHostTls`), so no two threads touch a node or a list at the same time.
unsafe impl Send for Parked {}

/// Moves this thread's registry out, leaving an empty one.
pub(crate) fn take() -> Parked {
    Parked {
        objs: OBJS.with(|r| std::mem::replace(&mut *r.borrow_mut(), List::new())),
        scopes: SCOPES.with(|r| std::mem::replace(&mut *r.borrow_mut(), List::new())),
        due: DUE.with(|d| d.replace(false)),
        due_full: DUE_FULL.with(|d| d.replace(false)),
        floor: FLOOR.with(|f| f.replace(usize::MAX)),
    }
}

/// Puts back a registry from `take`; the one it replaces is the empty one `take` left (or a fresh thread's).
pub(crate) fn restore(p: Parked) {
    let _ = OBJS.try_with(|r| *r.borrow_mut() = p.objs);
    let _ = SCOPES.try_with(|r| *r.borrow_mut() = p.scopes);
    DUE.with(|d| d.set(p.due));
    DUE_FULL.with(|d| d.set(p.due_full));
    FLOOR.with(|f| f.set(p.floor));
}

/// Registered `(objects, scopes)` on this thread, stale entries included.
pub(crate) fn counts() -> (usize, usize) {
    let o = OBJS.try_with(|r| r.borrow().live()).unwrap_or(0);
    let s = SCOPES.try_with(|r| r.borrow().live()).unwrap_or(0);
    (o, s)
}

/// The live registered objects, as strong handles (the census walks them; the caller drops them).
pub(crate) fn live_objs() -> Vec<Obj> {
    OBJS.try_with(|r| {
        r.borrow()
            .entries
            .iter()
            .flatten()
            .filter_map(Weak::upgrade)
            .collect()
    })
    .unwrap_or_default()
}

/// Strong handles to the registered nodes, by slot (`reg_idx` is the index): `None` for a free slot or a node that
/// died on another thread. `young` limits the handles to the slots registered since the last collection attempt (the
/// other slots are `None` too, so they are outside the collection: references from them count as external). The
/// list is borrowed only while the handles are cloned, so the caller may drop them. Empty if the list is busy
/// (`try_borrow`), which makes a collection a no-op.
pub(crate) fn snapshot(young: bool) -> (Vec<Option<Obj>>, Vec<Option<Rc<Scope>>>) {
    fn take<T: Node>(r: &RefCell<List<T>>, young: bool) -> Vec<Option<Rc<T>>> {
        let Ok(l) = r.try_borrow() else {
            return Vec::new();
        };
        if !young {
            return l
                .entries
                .iter()
                .map(|w| w.as_ref().and_then(Weak::upgrade))
                .collect();
        }
        let mut v: Vec<Option<Rc<T>>> = std::iter::repeat_with(|| None)
            .take(l.entries.len())
            .collect();
        for &i in &l.young {
            if let Some(Some(w)) = l.entries.get(i as usize) {
                v[i as usize] = w.upgrade();
            }
        }
        v
    }
    let objs = OBJS.try_with(|r| take(r, young)).unwrap_or_default();
    let scopes = SCOPES.try_with(|r| take(r, young)).unwrap_or_default();
    (objs, scopes)
}

/// Checks that every entry is live, points back at its node, and that each node's index names its entry.
#[cfg(test)]
pub(crate) fn check_invariants() -> Result<(), String> {
    OBJS.with(|r| {
        for (i, w) in r.borrow().entries.iter().enumerate() {
            let Some(w) = w else { continue };
            let o = w.upgrade().ok_or(format!("obj entry {i} is dead"))?;
            if o.reg_idx.get() as usize != i {
                return Err(format!("obj entry {i} has reg_idx {}", o.reg_idx.get()));
            }
        }
        Ok(())
    })?;
    SCOPES.with(|r| {
        for (i, w) in r.borrow().entries.iter().enumerate() {
            let Some(w) = w else { continue };
            let s = w.upgrade().ok_or(format!("scope entry {i} is dead"))?;
            if s.reg_idx.get() as usize != i {
                return Err(format!("scope entry {i} has reg_idx {}", s.reg_idx.get()));
            }
        }
        Ok(())
    })
}

/// The `(objects, scopes)` thresholds (`gc_at`) currently set on this thread.
#[cfg(test)]
pub(crate) fn gc_at_for_test() -> (usize, usize) {
    let o = OBJS.with(|r| r.borrow().gc_at);
    let s = SCOPES.with(|r| r.borrow().gc_at);
    (o, s)
}
