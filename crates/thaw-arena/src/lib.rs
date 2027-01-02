//! Bump allocation for generated values. Lambda invocation boundaries reclaim
//! request-only generations while preserving allocations reachable from
//! registered globals, including references stored in runtime side tables.
//!
//! This crate is linked into *compiled Thaw programs* as a plain static
//! archive (see `thaw-cli`'s link step), not used as a normal Rust
//! dependency for generated code -- generated LLVM IR calls
//! `thaw_arena_alloc` directly by symbol name. `thaw-runtime` also depends
//! on this crate so it can reset all request-owned allocations after every
//! Lambda invocation.

use std::alloc::Layout;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use bumpalo::Bump;
mod stats;
pub use stats::{
    register_stats_provider, stats_enabled, stats_summary, thaw_arena_print_stats, StatsSink,
};
/// Whether `THAW_ARENA_POISON` is set: the runtime also poisons its own freed objects (a destroyed Promise is kept
/// as a tombstone and settling it aborts, see `thaw-runtime`).
pub fn poison_enabled() -> bool {
    stats::poison_enabled()
}
mod string_cache;
mod strings;
#[cfg(test)]
mod weak_pin_tests;
pub use string_cache::{
    known_ascii_length, lookup as cached_string, set_oracle as set_string_cache_oracle,
    shared_bytes as cached_bytes, units as cached_units, Cached,
};
pub use strings::*;
pub mod error_wire;
pub mod exception;
pub mod simd_find;
pub mod stack_guard;
pub use stack_guard::with_thread_stack_guard;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AllocationId {
    pub base: usize,
    pub serial: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllocationSnapshot {
    pub id: AllocationId,
    pub size: usize,
    pub generation: usize,
    pub pointer_words: Vec<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeGraphSnapshot {
    pub epoch: u64,
    pub allocations: BTreeMap<usize, AllocationSnapshot>,
    pub references: BTreeMap<usize, Vec<usize>>,
    pub root_values: Vec<usize>,
    /// Addresses of registered root slots, which may themselves be side-edge owners.
    pub root_slots: Vec<usize>,
    pub pinned_counts: BTreeMap<usize, usize>,
    _thread_local: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeMark {
    pub allocation_starts: HashSet<usize>,
    pub owner_nodes: HashSet<usize>,
    pub retained_generations: HashSet<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    BorrowConflict,
    IdentityUnavailable,
}

/// A traced allocation. `serial` 0 means identity unavailable (the serial counter overflowed).
#[derive(Clone, Copy)]
struct AllocRecord {
    size: usize,
    generation: usize,
    serial: u64,
}

#[derive(Clone, Copy)]
struct PendingAllocation {
    base: usize,
    size: usize,
    serial: u64,
}

/// Hasher for sets keyed by addresses: one multiply, high bits folded down because addresses are
/// aligned and hashbrown indexes by the low bits. Not DoS-resistant, which a native address
/// set does not need.
#[derive(Default)]
struct AddrHasher(u64);

impl std::hash::Hasher for AddrHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type AddrSet = HashSet<usize, std::hash::BuildHasherDefault<AddrHasher>>;
type AddrMap<V> = HashMap<usize, V, std::hash::BuildHasherDefault<AddrHasher>>;

/// The addresses one owner refers to, in insertion order. Most owners have one (a JSON root token, its box),
/// which is held inline: no allocation per boxed value.
#[derive(Default)]
struct Edges {
    /// 0 when there are none.
    first: usize,
    rest: Vec<usize>,
}

impl Edges {
    fn replace(&mut self, previous: usize, next: usize) {
        if self.first == previous {
            self.first = if self.rest.is_empty() {
                0
            } else {
                self.rest.remove(0)
            };
        } else if let Some(index) = self.rest.iter().position(|&child| child == previous) {
            self.rest.remove(index);
        }
        if next == 0 {
        } else if self.first == 0 {
            self.first = next;
        } else {
            self.rest.push(next);
        }
    }

    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (self.first != 0)
            .then_some(self.first)
            .into_iter()
            .chain(self.rest.iter().copied())
    }
}

/// Capacity of the pending-record buffer kept across resets (24 bytes each).
const RETAINED_PENDING_RECORDS: usize = 128 * 1024;

/// More pending allocations than this are folded into `ALLOCATIONS` before a lookup; fewer are
/// scanned in place.
const PENDING_SCAN_LIMIT: usize = 32;
/// Newest pending records `contains_allocation` scans before it settles them.
const RECENT_SCAN_LIMIT: usize = 256;

thread_local! {
    static ARENA: RefCell<Bump> = RefCell::new({ stats::init(); Bump::new() });
    static RETAINED: RefCell<Vec<Bump>> = const { RefCell::new(Vec::new()) };
    /// Allocations that survived a reset (or were looked up since), keyed by base address.
    static ALLOCATIONS: RefCell<BTreeMap<usize, AllocRecord>> = const { RefCell::new(BTreeMap::new()) };
    /// Traced allocations since the last settle: appended in O(1), so allocation does not pay for
    /// an ordered-map insert. Folded into `ALLOCATIONS` only when a lookup needs many of them;
    /// a reset sorts them once and keeps just the live ones.
    static PENDING_ALLOCATIONS: RefCell<Vec<PendingAllocation>> = const { RefCell::new(Vec::new()) };
    static NEXT_ALLOCATION_ID: Cell<u64> = const { Cell::new(0) };
    static ROOTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    static RECLAIMED: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
    static REFERENCES: RefCell<AddrMap<Edges>> = RefCell::new(AddrMap::default());
    /// Side edges owned by a specific allocation incarnation. Keys include
    /// the byte-address node so multiple cell fields in one allocation remain
    /// independent when a bump address is reused.
    static ALLOCATION_REFERENCES: RefCell<HashMap<(AllocationId, usize), Vec<usize>>> =
        RefCell::new(HashMap::new());
    static TRACING: Cell<bool> = const { Cell::new(false) };
    /// Next allocation's upper bound and the lowest address of the slab small allocations are carved from (see
    /// `thaw_arena_alloc`); a base of `usize::MAX` = no slab.
    static SLAB_CURSOR: Cell<usize> = const { Cell::new(0) };
    static SLAB_BASE: Cell<usize> = const { Cell::new(usize::MAX) };
    static PINNED: RefCell<BTreeMap<usize, usize>> = const { RefCell::new(BTreeMap::new()) };
    /// Pins made conditional by `weaken_pin`: pinned address -> (how many of its pins are conditional, the live
    /// allocations (bases) that make them count).
    static WEAK_PINS: RefCell<BTreeMap<usize, (usize, Vec<usize>)>> = const { RefCell::new(BTreeMap::new()) };
    static RESET_HOOKS: RefCell<Vec<fn(bool)>> = const { RefCell::new(Vec::new()) };
    static METADATA_RESET_HOOKS: RefCell<Vec<fn(bool)>> = const { RefCell::new(Vec::new()) };
    static LAST_METADATA_HOOK: Cell<usize> = const { Cell::new(0) };
    static RESET_ACTIVE: Cell<bool> = const { Cell::new(false) };
    /// Bytes handed out since the last reset, and the amount after which
    /// `reset_if_grown` reclaims again.
    static BYTES_SINCE_RESET: Cell<usize> = const { Cell::new(0) };
    /// A worker's `resourceLimits`: bytes handed out since the last reset after which the hook runs (once).
    static MEMORY_LIMIT: Cell<Option<(usize, extern "C" fn())>> = const { Cell::new(None) };
    static NEXT_AUTO_RESET: Cell<usize> = const { Cell::new(AUTO_RESET_FLOOR) };
    /// Extra bytes each traced allocation adds to `BYTES_SINCE_RESET`: its tracing record, resident until a reset sorts
    /// it. Zero while the survivors are small (see `record_extra_for`), so the trigger and the poll fast path are
    /// the same single comparison as before.
    static RECORD_EXTRA: Cell<usize> = const { Cell::new(0) };
    /// Extra mark roots for one reset: the words of the stack scanned by `thaw_arena_poll`.
    static STACK_ROOTS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    /// Highest address of this thread's stack once `thaw_arena_enable_safepoints` ran; 0 = off.
    static SAFEPOINT_STACK_BASE: Cell<usize> = const { Cell::new(0) };
    /// Spare-capacity allocations (arrays grown by `push`): address -> total
    /// bytes. Addresses are reused after a reset, so every reset clears it.
    static CAPACITIES: RefCell<Capacities> = RefCell::new(Capacities::default());
}

/// Multiplicative hasher for address keys (never program input, so no collision-flooding concern).
#[derive(Default)]
struct AddressHasher(u64);

impl std::hash::Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0 ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

/// Spare-capacity table with a one-entry cache: a push loop grows one buffer, so nearly every lookup is the last one.
#[derive(Default)]
struct Capacities {
    last: (usize, usize),
    table: HashMap<usize, usize, std::hash::BuildHasherDefault<AddressHasher>>,
}

impl Capacities {
    fn get(&mut self, address: usize) -> usize {
        if self.last.0 == address {
            return self.last.1;
        }
        let size = self.table.get(&address).copied().unwrap_or(0);
        if size != 0 {
            self.last = (address, size);
        }
        size
    }

    fn insert(&mut self, address: usize, size: usize) {
        self.table.insert(address, size);
        self.last = (address, size);
    }

    fn clear(&mut self) {
        self.table.clear();
        self.last = (0, 0);
    }
}

/// Total bytes of a spare-capacity allocation registered at `pointer`, or 0.
pub fn allocation_capacity(pointer: *const u8) -> usize {
    CAPACITIES.with(|c| c.borrow_mut().get(pointer as usize))
}

/// Allocates like `thaw_arena_alloc` and records `size` as growable capacity.
pub fn alloc_with_capacity(size: usize, align: usize) -> *mut u8 {
    let pointer = thaw_arena_alloc(size, align);
    if !pointer.is_null() {
        register_capacity(pointer, size);
    }
    pointer
}

/// Records `size` growable bytes at `pointer`, which may point into an
/// allocation (an array whose front was removed).
pub fn register_capacity(pointer: *const u8, size: usize) {
    CAPACITIES.with(|c| c.borrow_mut().insert(pointer as usize, size));
}

/// Smallest allocation volume between two automatic resets. Each reset marks
/// the whole live native graph, so the threshold also grows with the
/// surviving bytes (see `reset_if_grown`) to keep the amortized cost linear.
const AUTO_RESET_FLOOR: usize = 1 << 20;

/// Up to this threshold the next reset waits for four times the surviving bytes, beyond it for twice: on a
/// large live graph the extra headroom would be resident memory.
const EAGER_GROWTH_BYTES: usize = 32 << 20;

/// The bytes to allocate before the next automatic reset.
fn next_reset_after(surviving: usize) -> usize {
    surviving
        .saturating_mul(4)
        .min(EAGER_GROWTH_BYTES)
        .max(surviving.saturating_mul(2))
        .max(AUTO_RESET_FLOOR)
}

/// Resident size of one tracing record (`PendingAllocation`, and about the same once settled into `ALLOCATIONS`).
const RECORD_BYTES: usize = std::mem::size_of::<PendingAllocation>();

/// What a traced allocation adds to the reset trigger for the given threshold: nothing while the threshold is
/// small (little live data: resets are cheap and the records few); once the survivors are large the records of the
/// garbage are a big share of what stays resident (24 B per ~36 B allocation), so they count toward it too.
fn record_extra_for(next: usize) -> usize {
    if next > AUTO_RESET_FLOOR * 4 && MEMORY_LIMIT.with(|limit| limit.get().is_none()) {
        RECORD_BYTES
    } else {
        0
    }
}

struct ResetGuard;

impl ResetGuard {
    fn acquire() -> Option<Self> {
        RESET_ACTIVE
            .try_with(|active| {
                if active.replace(true) {
                    None
                } else {
                    Some(Self)
                }
            })
            .ok()
            .flatten()
    }
}

impl Drop for ResetGuard {
    fn drop(&mut self) {
        let _ = RESET_ACTIVE.try_with(|active| active.set(false));
    }
}

/// A runtime-owned reference, released when its callback or watcher is dropped.
pub struct ArenaRoot(usize, std::marker::PhantomData<std::rc::Rc<()>>);

impl ArenaRoot {
    pub fn new(pointer: usize) -> Self {
        let pointer = if is_tracing() { pointer } else { 0 };
        if pointer != 0 {
            PINNED.with(|pinned| *pinned.borrow_mut().entry(pointer).or_default() += 1);
        }
        Self(pointer, std::marker::PhantomData)
    }

    /// The pinned address, or 0 when this root pins nothing (tracing off at creation).
    pub fn pointer(&self) -> usize {
        self.0
    }
}
impl Clone for ArenaRoot {
    fn clone(&self) -> Self {
        Self::new(self.0)
    }
}
impl Drop for ArenaRoot {
    fn drop(&mut self) {
        let _ = PINNED.try_with(|pinned| {
            let mut pinned = pinned.borrow_mut();
            if let Some(count) = pinned.get_mut(&self.0) {
                *count -= 1;
                let left = *count;
                if left == 0 {
                    pinned.remove(&self.0);
                }
                let _ = WEAK_PINS.try_with(|weak| {
                    let mut weak = weak.borrow_mut();
                    if let Some(entry) = weak.get_mut(&self.0) {
                        entry.0 = entry.0.min(left);
                        if entry.0 == 0 {
                            weak.remove(&self.0);
                        }
                    }
                });
            }
        });
    }
}

/// Makes the pin on `context` (one `ArenaRoot`) conditional: until `strengthen_pins` or the pin's release, a reset
/// roots `context` only if one of `owners` that it reaches through the words of traced allocations (its own, and those
/// of every allocation they point at, up to a scan budget) is live by other roots.
/// For a pin held on behalf of an object (a callback closure environment of an object's wrapper) that must not keep
/// that object alive by itself. Returns false, changing nothing, when `context` is not pinned, is not a traced
/// allocation, or mentions none of `owners` (the pin then stays unconditional).
pub fn weaken_pin(context: usize, owners: &[usize]) -> bool {
    /// The most bytes `weaken_pin` scans: the walk follows traced allocations to a fixpoint (an owner captured through
    /// any number of cells is found), but a closure whose environment reaches a huge graph must not make every
    /// collection scan it. Hitting the budget only ends the search early, so an owner not yet found stays
    /// unconditionally pinned (a leak as before, never a premature release: `found` only ever holds owners the walk
    /// actually reached from `context`).
    const WEAK_PIN_SCAN_BYTES: usize = 1 << 20;
    let Some((base, record)) = locate_allocation(context) else {
        return false;
    };
    let owner_bases: Vec<usize> = owners
        .iter()
        .filter_map(|&owner| locate_allocation(owner).map(|(b, _)| b))
        .collect();
    // The words of the environment and of every traced allocation reachable from it: a closure capturing an owner by
    // reference holds it through a cell, not in its own words. An owner is not walked into (its own contents are
    // not the environment's).
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::from([base]);
    let mut work = vec![(base, record.size)];
    let mut scanned = 0usize;
    while let Some((start, size)) = work.pop() {
        scanned = scanned.saturating_add(size);
        if scanned > WEAK_PIN_SCAN_BYTES {
            break;
        }
        for offset in (0..size.saturating_sub(std::mem::size_of::<usize>() - 1))
            .step_by(std::mem::size_of::<usize>())
        {
            let word = unsafe { ((start + offset) as *const usize).read_unaligned() };
            let Some((word_base, word_record)) = locate_allocation(word) else {
                continue;
            };
            if owner_bases.contains(&word_base) {
                found.push(word_base);
            } else if seen.insert(word_base) {
                work.push((word_base, word_record.size));
            }
        }
    }
    if found.is_empty() {
        return false;
    }
    let pinned = PINNED.with(|p| p.borrow().get(&context).copied().unwrap_or(0));
    WEAK_PINS.with(|weak| {
        let mut weak = weak.borrow_mut();
        let entry = weak.entry(context).or_default();
        if entry.0 >= pinned {
            return false;
        }
        entry.0 += 1;
        entry.1.extend(found);
        entry.1.sort_unstable();
        entry.1.dedup();
        true
    })
}

/// Undoes `weaken_pin` for every pin that was conditional on `owner` (its allocation base, or any address in it).
pub fn strengthen_pins(owner: usize) {
    let owner = locate_allocation(owner).map_or(owner, |(base, _)| base);
    WEAK_PINS.with(|weak| {
        weak.borrow_mut().retain(|_, (_, owners)| {
            owners.retain(|&o| o != owner);
            !owners.is_empty()
        })
    });
}

/// Enables invocation tracing before module initialization allocates values.
#[no_mangle]
pub extern "C" fn thaw_arena_enable_tracing() {
    // a slab taken before tracing was on is not zeroed
    drop_slab();
    TRACING.with(|tracing| tracing.set(true));
}

pub fn is_tracing() -> bool {
    TRACING.with(Cell::get)
}

thread_local! {
    static RECLAIM_ARMED: Cell<bool> = const { Cell::new(false) };
}

/// Called by the native event loop once it resets the arena between turns. From then on
/// producers of Rust-owned values (Json boxes) tie them to an arena token so the reset hook
/// frees them; before that nothing would ever run the hook, and the token would be pure cost.
pub fn arm_reclaim() {
    RECLAIM_ARMED.with(|armed| armed.set(true));
}

/// Counts Rust-heap bytes owned by arena-reclaimed values (Json trees) toward the next
/// automatic reset, which otherwise only sees arena bytes.
pub fn note_external_bytes(bytes: usize) {
    BYTES_SINCE_RESET.with(|since| since.set(since.get().saturating_add(bytes)));
}

/// True when tracing is on and a reset is going to run (see `arm_reclaim`).
#[inline]
pub fn reclaim_armed() -> bool {
    is_tracing() && RECLAIM_ARMED.with(Cell::get)
}

/// Whether an arena reset owns the Json boxes of this thread (`reclaim_armed`), or the thread-locals that say so are
/// already gone (thread exit): in both cases the caller must not free such a box itself.
pub fn json_boxes_owned_by_arena_or_exiting() -> bool {
    match (
        TRACING.try_with(Cell::get),
        RECLAIM_ARMED.try_with(Cell::get),
    ) {
        (Ok(tracing), Ok(armed)) => tracing && armed,
        _ => true,
    }
}

/// Tracks references held in runtime side tables rather than native fields.
pub fn replace_reference(owner: usize, previous: usize, next: usize) {
    if !is_tracing() {
        return;
    }
    REFERENCES.with(|references| {
        let mut references = references.borrow_mut();
        references.entry(owner).or_default().replace(previous, next);
    });
}

pub fn forget_references(owner: usize) {
    REFERENCES.with(|references| {
        references.borrow_mut().remove(&owner);
    });
}

/// Replaces one side-table edge owned by an exact live allocation generation.
/// Returns false when the owner address no longer belongs to `identity`.
pub fn replace_allocation_reference(
    identity: AllocationId,
    owner: usize,
    previous: usize,
    next: usize,
) -> bool {
    if allocation_identity(owner) != Some(identity) {
        return false;
    }
    ALLOCATION_REFERENCES.with(|references| {
        let mut references = references.borrow_mut();
        let children = references.entry((identity, owner)).or_default();
        if let Some(index) = children.iter().position(|&child| child == previous) {
            children.remove(index);
        }
        if next != 0 {
            children.push(next);
        }
        let empty = children.is_empty();
        if empty {
            references.remove(&(identity, owner));
        }
    });
    true
}

/// Removes one edge from a retired allocation generation without touching
/// edges that may now occupy the same raw owner address.
pub fn remove_allocation_reference(identity: AllocationId, owner: usize, child: usize) {
    ALLOCATION_REFERENCES.with(|references| {
        let mut references = references.borrow_mut();
        let key = (identity, owner);
        if let Some(children) = references.get_mut(&key) {
            if let Some(index) = children.iter().position(|&value| value == child) {
                children.remove(index);
            }
            let empty = children.is_empty();
            if empty {
                references.remove(&key);
            }
        }
    });
}

/// Marks what an owner keeps alive through memory the arena cannot scan: called once per address
/// the mark reaches, pushing further addresses onto `pending`. It must not allocate from the arena.
type TraceHook = fn(usize, &mut Vec<usize>);

thread_local! {
    static TRACE_HOOKS: RefCell<Vec<TraceHook>> = const { RefCell::new(Vec::new()) };
    static PRE_RESET_HOOKS: RefCell<Vec<fn()>> = const { RefCell::new(Vec::new()) };
    static ERROR_IDS_TAKEN: Cell<bool> = const { Cell::new(false) };
}

pub fn register_pre_reset_hook(hook: fn()) {
    PRE_RESET_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        if !hooks.contains(&hook) {
            hooks.push(hook);
        }
    });
}

pub fn register_trace_hook(hook: TraceHook) {
    TRACE_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        if !hooks.contains(&hook) {
            hooks.push(hook);
        }
    });
}

/// Records that some text now refers to an Error by its address (a `"\0id"` bag entry).
pub fn note_error_id() {
    ERROR_IDS_TAKEN.set(true);
}

/// Whether any such text exists on this thread; tracers skip walking their data otherwise.
pub fn error_ids_taken() -> bool {
    ERROR_IDS_TAKEN.get()
}

/// Pushes the address of every Error that `bytes` refers to by a `"\0id"` bag entry, at any depth
/// of JSON string escaping. Such a reference is decimal text, invisible to the word scan.
pub fn push_error_ids(bytes: &[u8], pending: &mut Vec<usize>) {
    const NEEDLE: &[u8] = b"u0000id";
    let mut rest = bytes;
    while let Some(at) = rest.windows(NEEDLE.len()).position(|w| w == NEEDLE) {
        rest = &rest[at + NEEDLE.len()..];
        let quote = rest
            .iter()
            .take_while(|&&b| b == b'\\' || b == b'"')
            .count();
        let Some(number) = rest[quote..].strip_prefix(b":") else {
            continue;
        };
        let id = number
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .fold(0usize, |n, b| {
                n.wrapping_mul(10).wrapping_add(usize::from(b - b'0'))
            });
        if id != 0 {
            pending.push(id);
        }
    }
}

/// Whether `owner` still has side-table references: after a reset, whether the mark reached it.
pub(crate) fn has_references(owner: usize) -> bool {
    REFERENCES.with(|references| references.borrow().contains_key(&owner))
}

/// Registers a process-lifetime pointer slot in generated module storage.
/// # Safety
/// `slot` must stay readable until process exit and contain an initialized
/// pointer-sized value whenever the arena is reset.
#[no_mangle]
pub unsafe extern "C" fn thaw_arena_register_root(slot: *const usize) {
    thaw_arena_enable_tracing();
    ROOTS.with(|roots| {
        let mut roots = roots.borrow_mut();
        if !roots.contains(&(slot as usize)) {
            roots.push(slot as usize);
        }
    });
}

/// Removes a process-lifetime root slot at module/JIT teardown.
///
/// # Safety
/// `slot` must have been registered with `thaw_arena_register_root` and must
/// remain readable for this call. The caller clears or releases its value
/// before unregistering so the slot cannot publish a stale arena pointer.
#[no_mangle]
pub unsafe extern "C" fn thaw_arena_unregister_root(slot: *const usize) -> u8 {
    let address = slot as usize;
    let removed = ROOTS.with(|roots| {
        let mut roots = roots.borrow_mut();
        let Some(index) = roots.iter().position(|root| *root == address) else {
            return false;
        };
        roots.swap_remove(index);
        true
    });
    if removed {
        forget_references(address);
    }
    u8::from(removed)
}

/// Whether the last reset reclaimed the allocation containing this identity.
pub fn was_reclaimed(pointer: usize) -> bool {
    RECLAIMED.with(|ranges| {
        let ranges = ranges.borrow();
        let index = ranges.partition_point(|&(start, _)| start <= pointer);
        index != 0 && pointer < ranges[index - 1].1
    })
}

/// Whether `pointer` is dead: reclaimed by the last reset and not handed out again since. Outside a reset hook,
/// `was_reclaimed` alone also matches a new allocation that reuses a reclaimed address.
pub fn is_dead(pointer: usize) -> bool {
    was_reclaimed(pointer) && !contains_allocation(pointer)
}

/// Calls `visit(start, end)` for every address range the last reset reclaimed (sorted, disjoint).
pub fn for_each_reclaimed(mut visit: impl FnMut(usize, usize)) {
    RECLAIMED.with(|ranges| {
        ranges
            .borrow()
            .iter()
            .for_each(|&(start, end)| visit(start, end))
    });
}

/// Moves every pending allocation into `ALLOCATIONS`.
fn flush_pending(
    allocations: &mut BTreeMap<usize, AllocRecord>,
    pending: &mut Vec<PendingAllocation>,
) {
    let generation = RETAINED.with(|retained| retained.borrow().len());
    for record in pending.drain(..) {
        let fresh = AllocRecord {
            size: record.size,
            generation,
            serial: record.serial,
        };
        // an earlier record at this base that is larger (see `same_base_winner`) stays
        match allocations.get(&record.base) {
            Some(known) if known.size > fresh.size => {}
            _ => {
                allocations.insert(record.base, fresh);
            }
        }
    }
}

/// The traced allocation with the greatest base `<= pointer` (a pending one wins a tie, being
/// newer), whether or not it contains `pointer`. `pending` must be sorted by base.
fn nearest_allocation(
    allocations: &BTreeMap<usize, AllocRecord>,
    pending: &[PendingAllocation],
    generation: usize,
    pointer: usize,
) -> Option<(usize, AllocRecord)> {
    let from_pending = pending
        .partition_point(|record| record.base <= pointer)
        .checked_sub(1)
        .map(|index| pending[index]);
    let from_table = allocations
        .range(..=pointer)
        .next_back()
        .map(|(&base, &record)| (base, record));
    match (from_pending, from_table) {
        (Some(new), Some((base, known))) if new.base >= base => {
            Some(newer_or_larger(new, base, known, generation))
        }
        (Some(new), None) => Some((new.base, new.into_record(generation))),
        (_, table) => table,
    }
}

/// A pending record against the table record at (or below) the same base: the newer wins, except that a one-byte
/// repeat of a larger survivor's base never replaces it.
fn newer_or_larger(
    new: PendingAllocation,
    table_base: usize,
    known: AllocRecord,
    generation: usize,
) -> (usize, AllocRecord) {
    if new.base == table_base && known.size > new.size {
        (table_base, known)
    } else {
        (new.base, new.into_record(generation))
    }
}

/// Two records at one base: a zero-size allocation (recorded as one byte) made right after an object repeats that
/// object's base. The larger record always wins, so the one-byte record can never hide the object before it (its
/// words would stop being scanned and whatever it points to would be reclaimed); on equal sizes the newer wins. The
/// larger record contains the one-byte one, so no pointer to that base is lost.
fn same_base_winner(older: PendingAllocation, newer: PendingAllocation) -> PendingAllocation {
    if older.size > newer.size {
        older
    } else {
        newer
    }
}

impl PendingAllocation {
    fn into_record(self, generation: usize) -> AllocRecord {
        AllocRecord {
            size: self.size,
            generation,
            serial: self.serial,
        }
    }
}

/// The tracked allocation containing `pointer`: its base address and record.
fn locate_allocation(pointer: usize) -> Option<(usize, AllocRecord)> {
    PENDING_ALLOCATIONS.with(|pending| {
        let mut pending = pending.try_borrow_mut().ok()?;
        ALLOCATIONS.with(|allocations| {
            let mut allocations = allocations.try_borrow_mut().ok()?;
            if pending.len() > PENDING_SCAN_LIMIT {
                flush_pending(&mut allocations, &mut pending);
            }
            let generation = RETAINED.with(|retained| retained.borrow().len());
            // A short, unsorted pending list: the newest allocation with the greatest base wins.
            let from_pending = pending.iter().filter(|record| record.base <= pointer).fold(
                None::<PendingAllocation>,
                |best, record| match best {
                    Some(best) if best.base > record.base => Some(best),
                    Some(best) if best.base == record.base => Some(same_base_winner(best, *record)),
                    _ => Some(*record),
                },
            );
            let from_table = allocations
                .range(..=pointer)
                .next_back()
                .map(|(&base, &record)| (base, record));
            let (base, record) = match (from_pending, from_table) {
                (Some(new), Some((base, known))) if new.base >= base => {
                    newer_or_larger(new, base, known, generation)
                }
                (Some(new), None) => (new.base, new.into_record(generation)),
                (_, Some(table)) => table,
                (None, None) => return None,
            };
            (pointer - base < record.size).then_some((base, record))
        })
    })
}

/// A foreign FFI pointer cannot be kept alive by an ArenaRoot. Check that a
/// prospective live-object owner still belongs to a tracked allocation
/// before attaching a retained JS wrapper or callback to it.
pub fn contains_allocation(pointer: usize) -> bool {
    if pointer == 0 || !is_tracing() {
        return false;
    }
    // The asked-about owner (a coroutine frame) is usually a recent allocation: look there first, so the
    // question does not move every pending record into the ordered map (`locate_allocation`).
    let recent = PENDING_ALLOCATIONS.with(|pending| {
        pending.try_borrow().is_ok_and(|pending| {
            pending
                .iter()
                .rev()
                .take(RECENT_SCAN_LIMIT)
                .any(|record| pointer.wrapping_sub(record.base) < record.size)
        })
    });
    recent || locate_allocation(pointer).is_some() || external_contains(pointer)
}

/// `hook(base, length)` of an unregistered external record.
type ExternalReleaseHook = fn(usize, usize);

thread_local! {
    /// Spans of Rust-owned native records (`base -> length`) that behave as live-object owners although the arena
    /// did not allocate them. They are never reclaimed by a reset; the owner unregisters them when it frees them.
    static EXTERNAL_ALLOCATIONS: RefCell<BTreeMap<usize, usize>> = const { RefCell::new(BTreeMap::new()) };
    static EXTERNAL_RELEASE_HOOKS: RefCell<Vec<ExternalReleaseHook>> = const { RefCell::new(Vec::new()) };
    /// External records their owner is done with (`base -> free`), freed once no traced pointer leads into them.
    static RETIRED_EXTERNAL: RefCell<BTreeMap<usize, fn(usize)>> = const { RefCell::new(BTreeMap::new()) };
    /// External records whose words are roots while their owner holds them.
    static ROOTED_EXTERNAL: RefCell<BTreeSet<usize>> = const { RefCell::new(BTreeSet::new()) };
}

/// `register_external_allocation` for a record the program writes arena pointers into (`res.statusMessage = text`),
/// which the arena does not otherwise see: its words are roots until it is retired or unregistered.
pub fn register_rooted_external_allocation(base: usize, length: usize) {
    register_external_allocation(base, length);
    ROOTED_EXTERNAL.with(|rooted| rooted.borrow_mut().insert(base));
}

/// Hands the lifetime of the registered external record at `base` to the collector: `free(base)` runs after the
/// first tracing reset that finds no pointer into the record. Its words are traced while it is still referenced.
/// `free` must unregister the record. Only call this when resets run (`reclaim_armed`).
pub fn retire_external_allocation(base: usize, free: fn(usize)) {
    ROOTED_EXTERNAL.with(|rooted| rooted.borrow_mut().remove(&base));
    RETIRED_EXTERNAL.with(|retired| retired.borrow_mut().insert(base, free));
}

/// `(base, length)` of every retired record, by ascending base.
fn retired_spans() -> Vec<(usize, usize)> {
    RETIRED_EXTERNAL.with(|retired| {
        EXTERNAL_ALLOCATIONS.with(|spans| {
            let spans = spans.borrow();
            retired
                .borrow()
                .keys()
                .filter_map(|base| spans.get(base).map(|&length| (*base, length)))
                .collect()
        })
    })
}

/// Pushes every word of the external record at `base`.
fn push_record_words(base: usize, length: usize, pending: &mut Vec<usize>) {
    for offset in (0..length.saturating_sub(std::mem::size_of::<usize>() - 1))
        .step_by(std::mem::size_of::<usize>())
    {
        pending.push(unsafe { ((base + offset) as *const usize).read_unaligned() });
    }
}

fn push_rooted_record_words(pending: &mut Vec<usize>) {
    ROOTED_EXTERNAL.with(|rooted| {
        EXTERNAL_ALLOCATIONS.with(|spans| {
            let spans = spans.borrow();
            for base in rooted.borrow().iter() {
                if let Some(&length) = spans.get(base) {
                    push_record_words(*base, length, pending);
                }
            }
        })
    })
}

/// Frees the retired records among `spans` that the last mark did not reach.
fn free_unreached_records(spans: &[(usize, usize)], reached: &AddrSet) {
    for &(base, _) in spans {
        if reached.contains(&base) {
            continue;
        }
        if let Some(free) = RETIRED_EXTERNAL.with(|retired| retired.borrow_mut().remove(&base)) {
            free(base);
        }
    }
}

fn external_contains(pointer: usize) -> bool {
    EXTERNAL_ALLOCATIONS.with(|spans| {
        spans
            .borrow()
            .range(..=pointer)
            .next_back()
            .is_some_and(|(&base, &length)| pointer - base < length)
    })
}

/// Declares `[base, base + length)` a Rust-owned native record that may own live JS wrappers and layouts.
pub fn register_external_allocation(base: usize, length: usize) {
    if base != 0 && length != 0 {
        EXTERNAL_ALLOCATIONS.with(|spans| spans.borrow_mut().insert(base, length));
    }
}

/// The owner is freeing (or reusing the address of) the record: the span stops counting as an allocation and every
/// registered side table drops what it recorded for addresses inside it.
pub fn unregister_external_allocation(base: usize) {
    // `try_with`: an owner dropped during thread teardown runs after these tables are gone.
    let Ok(Some(length)) = EXTERNAL_ALLOCATIONS.try_with(|spans| spans.borrow_mut().remove(&base))
    else {
        return;
    };
    let _ = RETIRED_EXTERNAL.try_with(|retired| retired.borrow_mut().remove(&base));
    let _ = ROOTED_EXTERNAL.try_with(|rooted| rooted.borrow_mut().remove(&base));
    let hooks = EXTERNAL_RELEASE_HOOKS
        .try_with(|hooks| hooks.borrow().clone())
        .unwrap_or_default();
    for hook in hooks {
        hook(base, length);
    }
}

/// `hook(base, length)` runs when an external record is unregistered, to prune per-address metadata.
pub fn register_external_release_hook(hook: fn(usize, usize)) {
    EXTERNAL_RELEASE_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        if !hooks.contains(&hook) {
            hooks.push(hook);
        }
    });
}

/// Returns the stable identity of a tracked allocation containing `pointer`.
pub fn allocation_identity(pointer: usize) -> Option<AllocationId> {
    if pointer == 0 || !is_tracing() {
        return None;
    }
    let (base, record) = locate_allocation(pointer)?;
    (record.serial != 0).then_some(AllocationId {
        base,
        serial: record.serial,
    })
}

/// Validates a complete, aligned byte range inside one tracked allocation and
/// returns that allocation's generation-safe identity plus the range offset.
/// Empty or overflowing ranges are rejected; callers must compare the returned
/// identity with the expected owner before writing through the range.
pub fn allocation_span_identity(
    pointer: usize,
    byte_len: usize,
    alignment: usize,
) -> Option<(AllocationId, usize)> {
    if pointer == 0
        || byte_len == 0
        || alignment == 0
        || !alignment.is_power_of_two()
        || !pointer.is_multiple_of(alignment)
        || !is_tracing()
    {
        return None;
    }
    let (base, record) = locate_allocation(pointer)?;
    let end = pointer.checked_sub(base)?.checked_add(byte_len)?;
    if end > record.size || record.serial == 0 {
        return None;
    }
    Some((
        AllocationId {
            base,
            serial: record.serial,
        },
        pointer - base,
    ))
}

/// Copies native tracing metadata and initialized pointer words without changing
/// roots, references, allocation metadata, or bump generations.
pub fn snapshot_native_graph() -> Result<NativeGraphSnapshot, SnapshotError> {
    let allocations = ALLOCATIONS.with(|allocations| {
        let mut allocations = allocations
            .try_borrow_mut()
            .map_err(|_| SnapshotError::BorrowConflict)?;
        PENDING_ALLOCATIONS.with(|pending| {
            let mut pending = pending
                .try_borrow_mut()
                .map_err(|_| SnapshotError::BorrowConflict)?;
            flush_pending(&mut allocations, &mut pending);
            Ok::<(), SnapshotError>(())
        })?;
        {
            let mut copied = BTreeMap::new();
            for (&base, record) in allocations.iter() {
                let (size, generation) = (record.size, record.generation);
                if record.serial == 0 {
                    return Err(SnapshotError::IdentityUnavailable);
                }
                let serial = record.serial;
                let mut pointer_words = Vec::new();
                for offset in (0..size.saturating_sub(std::mem::size_of::<usize>() - 1))
                    .step_by(std::mem::size_of::<usize>())
                {
                    pointer_words
                        .push(unsafe { ((base + offset) as *const usize).read_unaligned() });
                }
                copied.insert(
                    base,
                    AllocationSnapshot {
                        id: AllocationId { base, serial },
                        size,
                        generation,
                        pointer_words,
                    },
                );
            }
            Ok(copied)
        }
    })?;
    let mut references = REFERENCES.with(|references| {
        references
            .try_borrow()
            .map(|references| {
                references
                    .iter()
                    .map(|(&owner, children)| (owner, children.iter().collect::<Vec<_>>()))
                    .collect::<BTreeMap<_, _>>()
            })
            .map_err(|_| SnapshotError::BorrowConflict)
    })?;
    ALLOCATION_REFERENCES.with(|edges| {
        let edges = edges
            .try_borrow()
            .map_err(|_| SnapshotError::BorrowConflict)?;
        for (&(identity, owner), children) in edges.iter() {
            if allocations
                .get(&identity.base)
                .is_some_and(|allocation| allocation.id == identity)
            {
                references
                    .entry(owner)
                    .or_default()
                    .extend(children.iter().copied());
            }
        }
        Ok::<(), SnapshotError>(())
    })?;
    let root_values = ROOTS.with(|roots| {
        let roots = roots
            .try_borrow()
            .map_err(|_| SnapshotError::BorrowConflict)?;
        Ok(roots
            .iter()
            .map(|&slot| unsafe { (slot as *const usize).read_unaligned() })
            .collect())
    })?;
    let root_slots = ROOTS.with(|roots| {
        roots
            .try_borrow()
            .map(|roots| roots.clone())
            .map_err(|_| SnapshotError::BorrowConflict)
    })?;
    let pinned_counts = PINNED.with(|pinned| {
        pinned
            .try_borrow()
            .map(|pinned| pinned.clone())
            .map_err(|_| SnapshotError::BorrowConflict)
    })?;
    // Every traced allocation takes the next serial, so the serial counter is the epoch; it
    // stops advancing only if the counter is exhausted, when identities are unavailable too.
    let epoch = NEXT_ALLOCATION_ID.with(Cell::get);
    if epoch == u64::MAX {
        return Err(SnapshotError::IdentityUnavailable);
    }
    Ok(NativeGraphSnapshot {
        epoch,
        allocations,
        references,
        root_values,
        root_slots,
        pinned_counts,
        _thread_local: std::marker::PhantomData,
    })
}

/// Computes native reachability using only copied snapshot data.
pub fn mark_native_graph(snapshot: &NativeGraphSnapshot, roots: &[usize]) -> NativeMark {
    let mut mark = NativeMark::default();
    let mut pending = snapshot
        .root_values
        .iter()
        .copied()
        .chain(snapshot.root_slots.iter().copied())
        .chain(snapshot.pinned_counts.keys().copied())
        .chain(roots.iter().copied())
        .collect::<Vec<_>>();
    while let Some(pointer) = pending.pop() {
        if !mark.owner_nodes.insert(pointer) {
            continue;
        }
        if let Some(children) = snapshot.references.get(&pointer) {
            pending.extend(children.iter().copied());
        }
        let Some((&base, allocation)) = snapshot.allocations.range(..=pointer).next_back() else {
            continue;
        };
        if pointer - base >= allocation.size || !mark.allocation_starts.insert(base) {
            continue;
        }
        mark.retained_generations.insert(allocation.generation);
        pending.extend(allocation.pointer_words.iter().copied());
    }
    mark
}

#[no_mangle]
pub extern "C" fn thaw_arena_contains_allocation(pointer: *const u8) -> u8 {
    u8::from(contains_allocation(pointer as usize))
}

/// Registers thread-local side-table cleanup after each arena reset.
/// The hook receives whether tracing preserved reachable allocations; when
/// true, it may use `was_reclaimed` to discard only dead identities.
pub fn register_reset_hook(hook: fn(bool)) {
    RESET_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        if !hooks.contains(&hook) {
            hooks.push(hook);
        }
    });
}

fn run_reset_hooks(tracing: bool) {
    let hooks = RESET_HOOKS.with(|hooks| hooks.borrow().clone());
    for hook in hooks {
        hook(tracing);
    }
}

thread_local! {
    static OBJECT_EPOCH: Cell<u64> = const { Cell::new(0) };
}

/// Counts every change to a native object's integrity state, descriptor flags or alias-deleted fields (this
/// thread's side tables only: they are thread-local, so no other thread can change them). Alias wrappers compare it
/// to decide whether their cached view of that state is still current.
pub fn bump_object_epoch() {
    OBJECT_EPOCH.set(OBJECT_EPOCH.get().wrapping_add(1));
}

/// Resets completed on this thread. A value derived from arena-owned memory is stale once this changes.
pub fn reset_count() -> u64 {
    stats::RESETS.with(Cell::get)
}

/// The current [`bump_object_epoch`] count.
pub fn object_epoch() -> u64 {
    OBJECT_EPOCH.get()
}

thread_local! {
    static STORE_DETACH_HOOK: Cell<Option<fn(u64)>> = const { Cell::new(None) };
}

/// The compiled runtime's reaction to "the engine detached the store pinned as `pin`" (its views then read length 0).
pub fn set_store_detach_hook(hook: fn(u64)) {
    STORE_DETACH_HOOK.set(Some(hook));
}

/// The engine detached the store pinned as `pin`: tell the compiled views of it, if the runtime registered a hook.
pub fn store_detached(pin: u64) {
    if let Some(hook) = STORE_DETACH_HOOK.get() {
        hook(pin);
    }
}

/// Registers cleanup of Rust-only side-table metadata before release callbacks.
/// Hooks must not call Host/user code, allocate arena payloads, or reset recursively.
pub fn register_metadata_reset_hook(hook: fn(bool)) {
    // objects register on every creation: the hook registered last is one plain TLS load away
    let id = hook as usize;
    if LAST_METADATA_HOOK.get() == id {
        return;
    }
    LAST_METADATA_HOOK.set(id);
    METADATA_RESET_HOOKS.with(|hooks| {
        let mut hooks = hooks.borrow_mut();
        if !hooks.contains(&hook) {
            hooks.push(hook);
        }
    });
}

fn run_metadata_reset_hooks(tracing: bool) {
    let hooks = METADATA_RESET_HOOKS.with(|hooks| hooks.borrow().clone());
    for hook in hooks {
        hook(tracing);
    }
}

/// Runs `hook` once, on this thread, when the arena has handed out more than `max_bytes` since its last reset
/// (a worker's `maxOldGenerationSizeMb`; an approximation of live memory, not V8's heap).
#[no_mangle]
pub extern "C" fn thaw_arena_set_memory_limit(max_bytes: usize, hook: extern "C" fn()) {
    MEMORY_LIMIT.with(|limit| limit.set(Some((max_bytes, hook))));
}

/// Allocates `size` bytes aligned to `align` from the thread-local arena.
/// Returns a null pointer if `align` isn't a valid alignment (a power of
/// two) or the underlying allocation fails.
///
/// The pointer stays valid until reset, or longer when reachable from a
/// registered process-lifetime root on the same thread.
#[no_mangle]
pub extern "C" fn thaw_arena_alloc(size: usize, align: usize) -> *mut u8 {
    let mut zeroed = false;
    let pointer = match slab_alloc(size, align) {
        Some(pointer) => {
            // a tracing slab was zeroed when it was taken, and its memory is handed out once
            zeroed = true;
            pointer
        }
        None => {
            let Ok(layout) = Layout::from_size_align(size, align) else {
                return std::ptr::null_mut();
            };
            let pointer = ARENA.with(|arena| {
                arena
                    .borrow_mut()
                    .try_alloc_layout(layout)
                    .map(|allocation| allocation.as_ptr())
            });
            let Ok(pointer) = pointer else {
                return std::ptr::null_mut();
            };
            pointer
        }
    };
    let since = BYTES_SINCE_RESET.with(|bytes| {
        bytes.set(
            bytes
                .get()
                .saturating_add(size)
                .saturating_add(RECORD_EXTRA.with(Cell::get)),
        );
        bytes.get()
    });
    MEMORY_LIMIT.with(|limit| {
        if let Some((max, hook)) = limit.get() {
            if since > max {
                // One shot: the hook runs once per limit.
                limit.set(None);
                hook();
            }
        }
    });
    stats::ALLOCS.with(|c| c.set(c.get() + 1));
    stats::BYTES_TOTAL.with(|c| c.set(c.get() + size as u64));
    // always zeroed: compiled code declares this `allockind("alloc,zeroed")`
    if !zeroed {
        unsafe { pointer.write_bytes(0, size) };
    }
    if is_tracing() {
        // 0 marks "identity unavailable" once the serial counter is exhausted.
        let serial = NEXT_ALLOCATION_ID.with(|next| match next.get().checked_add(1) {
            Some(serial) => {
                next.set(serial);
                serial
            }
            None => 0,
        });
        PENDING_ALLOCATIONS.with(|pending| {
            pending.borrow_mut().push(PendingAllocation {
                base: pointer as usize,
                size: size.max(1),
                serial,
            });
        });
    }
    pointer
}

/// Small allocations are carved from a slab taken from the bump arena, so the common case is a cursor bump on
/// thread-local cells instead of a lazily-initialised `RefCell<Bump>` access per allocation. Like the bump arena the
/// slab fills downwards: the sweep splits its records into runs by descending address.
const SLAB_BYTES: usize = 16 * 1024;
/// Requests larger than this go to the bump arena directly.
const SLAB_MAX_REQUEST: usize = 256;

#[inline(always)]
fn slab_alloc(size: usize, align: usize) -> Option<*mut u8> {
    if size > SLAB_MAX_REQUEST || align > 16 || !align.is_power_of_two() {
        return None;
    }
    let top = SLAB_CURSOR.get();
    if top >= size {
        let start = (top - size) & !(align - 1);
        if start >= SLAB_BASE.get() {
            SLAB_CURSOR.set(start);
            return Some(start as *mut u8);
        }
    }
    slab_alloc_refill(size, align)
}

#[cold]
#[inline(never)]
fn slab_alloc_refill(size: usize, align: usize) -> Option<*mut u8> {
    let layout = Layout::from_size_align(SLAB_BYTES, 16).ok()?;
    let slab = ARENA
        .with(|arena| arena.borrow_mut().try_alloc_layout(layout).ok())?
        .as_ptr() as usize;
    if is_tracing() {
        // traced allocations are scanned conservatively and must start zeroed: once per slab, not per allocation
        unsafe { (slab as *mut u8).write_bytes(0, SLAB_BYTES) };
    }
    SLAB_BASE.set(slab);
    let start = (slab + SLAB_BYTES - size) & !(align - 1);
    SLAB_CURSOR.set(start);
    Some(start as *mut u8)
}

/// The arena is about to be reset, swapped or leaked: pointers into the current slab must not be handed out again.
fn drop_slab() {
    SLAB_CURSOR.set(0);
    SLAB_BASE.set(usize::MAX);
}

pub(crate) fn bytes_since_reset() -> usize {
    BYTES_SINCE_RESET.try_with(Cell::get).unwrap_or(0)
}

/// Bump chunks currently held (current arena plus retained generations).
pub(crate) fn chunk_count() -> usize {
    let count = |bump: &mut Bump| unsafe { bump.iter_allocated_chunks_raw().count() };
    let current = ARENA
        .try_with(|a| a.try_borrow_mut().map(|mut a| count(&mut a)).unwrap_or(0))
        .unwrap_or(0);
    let retained = RETAINED
        .try_with(|r| {
            r.try_borrow_mut()
                .map(|mut r| r.iter_mut().map(count).sum())
                .unwrap_or(0)
        })
        .unwrap_or(0);
    current + retained
}

thread_local! {
    static RESET_HOLDS: Cell<usize> = const { Cell::new(0) };
}

/// While alive, `thaw_arena_reset_if_grown` does nothing on this thread. Held by the embedded JS engine around a
/// call into compiled code: that frame owns Json boxes no reset root covers, and a nested event-loop drain
/// (a synchronous `await` of a JS promise) would otherwise reclaim them under it.
/// Nothing is deferred past the hold: the engine's outermost event-loop turn (no compiled frame below it, hence no
/// hold) still resets once the arena has grown, so a long callback only delays reclamation until it returns.
pub struct ResetHold(());

impl ResetHold {
    pub fn new() -> Self {
        RESET_HOLDS.with(|holds| holds.set(holds.get() + 1));
        ResetHold(())
    }
}

impl Default for ResetHold {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ResetHold {
    fn drop(&mut self) {
        let _ = RESET_HOLDS.try_with(|holds| holds.set(holds.get().saturating_sub(1)));
    }
}

/// Reclaims at a quiescent point of a long-lived program (an event loop turn
/// with no native frame holding arena pointers), the counterpart of the
/// per-invocation reset in Lambda programs. It only acts when tracing is on --
/// a plain bulk reset would free live values -- and only after the arena has
/// handed out `NEXT_AUTO_RESET` bytes, which then grows with the surviving
/// bytes so a large live graph is not re-marked on every turn.
#[no_mangle]
pub extern "C" fn thaw_arena_reset_if_grown() {
    if !is_tracing() || RESET_HOLDS.with(Cell::get) != 0 {
        return;
    }
    // THAW_ARENA_STRESS=N: test-only forced reset every Nth call.
    let forced = stats::stress_due();
    if !forced && BYTES_SINCE_RESET.with(Cell::get) < NEXT_AUTO_RESET.with(Cell::get) {
        return;
    }
    thaw_arena_reset_if_grown_forced();
}

/// The reset of `thaw_arena_reset_if_grown` once its threshold check has passed.
fn thaw_arena_reset_if_grown_forced() {
    thaw_arena_reset();
    let surviving: usize = ALLOCATIONS.with(|allocations| {
        allocations
            .borrow()
            .values()
            .map(|record| record.size)
            .sum()
    });
    // A reset costs time proportional to what survives, and at least twice that much must be allocated before the
    // next one (four times while that stays under `EAGER_GROWTH_BYTES`: small heaps spend less time collecting), so the amortised cost per allocated byte does not grow with the live graph (no thrashing on a large
    // live Map): the record extra only changes how fast small allocations (36 B + 24 B record) reach the threshold.
    let next = next_reset_after(surviving);
    NEXT_AUTO_RESET.with(|cell| cell.set(next));
    RECORD_EXTRA.with(|extra| extra.set(record_extra_for(next)));
}

/// Called once by the generated entry point (on the thread that runs the program) when the
/// compiler emitted `thaw_arena_poll` calls. Records the stack extent and arms Json-box
/// reclamation; stays off (polls are no-ops) if the stack extent cannot be determined.
#[no_mangle]
pub extern "C" fn thaw_arena_enable_safepoints() {
    #[cfg(all(
        target_os = "macos",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    unsafe {
        // Apple reports the stack's high address and its size.
        let me = libc::pthread_self();
        let high = libc::pthread_get_stackaddr_np(me) as usize;
        let size = libc::pthread_get_stacksize_np(me);
        if high != 0 && size != 0 {
            SAFEPOINT_STACK_BASE.with(|base| base.set(high));
            arm_reclaim();
        }
    }
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    unsafe {
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        if libc::pthread_getattr_np(libc::pthread_self(), &mut attr) != 0 {
            return;
        }
        let (mut low, mut size) = (std::ptr::null_mut(), 0usize);
        let ok = libc::pthread_attr_getstack(&attr, &mut low, &mut size) == 0;
        libc::pthread_attr_destroy(&mut attr);
        if ok && !low.is_null() {
            SAFEPOINT_STACK_BASE.with(|base| base.set(low as usize + size));
            arm_reclaim();
        }
    }
}

/// Loop back-edge poll of a generated function that no runtime frame can sit below (the
/// compiler removes the call elsewhere). When enough has been allocated it scans this thread's
/// stack, including spilled callee-saved registers, as extra roots and runs a normal reset.
#[no_mangle]
pub extern "C" fn thaw_arena_poll() {
    if SAFEPOINT_STACK_BASE.with(Cell::get) == 0 || !is_tracing() {
        return;
    }
    if !stats::stress_due() && BYTES_SINCE_RESET.with(Cell::get) < NEXT_AUTO_RESET.with(Cell::get) {
        return;
    }
    safepoint_reset();
}

#[inline(never)]
fn safepoint_reset() {
    let base = SAFEPOINT_STACK_BASE.with(Cell::get);
    let mut regs = [0usize; 12];
    // Callee-saved registers can hold the only copy of a caller's pointer.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::asm!(
            "mov [{0}], rbx", "mov [{0} + 8], rbp", "mov [{0} + 16], r12", "mov [{0} + 24], r13",
            "mov [{0} + 32], r14", "mov [{0} + 40], r15",
            in(reg) regs.as_mut_ptr(), options(nostack)
        );
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        std::arch::asm!(
            "stp x19, x20, [{0}]", "stp x21, x22, [{0}, #16]", "stp x23, x24, [{0}, #32]",
            "stp x25, x26, [{0}, #48]", "stp x27, x28, [{0}, #64]", "stp x29, x30, [{0}, #80]",
            in(reg) regs.as_mut_ptr(), options(nostack)
        );
    }
    let regs = std::hint::black_box(regs);
    let sp = &regs as *const _ as usize;
    if sp >= base {
        return;
    }
    let mut words: Vec<usize> = regs.to_vec();
    let mut at = sp & !(std::mem::size_of::<usize>() - 1);
    while at + std::mem::size_of::<usize>() <= base {
        words.push(unsafe { (at as *const usize).read() });
        at += std::mem::size_of::<usize>();
    }
    STACK_ROOTS.with(|roots| *roots.borrow_mut() = words);
    thaw_arena_reset_if_grown_forced();
    STACK_ROOTS.with(|roots| roots.borrow_mut().clear());
}

/// Reclaims generations with no values reachable from registered global roots.
/// With tracing disabled this is a plain bulk reset.
/// A same-thread reset called from a reset hook is ignored; callback allocations
/// are eligible for reclamation at the next independent reset.
/// `thaw-runtime` runs it once at every Lambda invocation boundary.
#[no_mangle]
pub extern "C" fn thaw_arena_reset() {
    let started = stats::stats_enabled().then(std::time::Instant::now);
    reset_inner();
    if let Some(started) = started {
        stats::RESET_NS.with(|c| c.set(c.get() + started.elapsed().as_nanos() as u64));
    }
}

/// The pending log, split into strictly descending runs. The bump arena allocates downward inside a chunk, so the
/// log is a handful of descending runs (one per chunk, plus one whenever the direction breaks: a new chunk at a
/// higher address, a zero-size allocation repeating a base, the first allocation after a reset). Lookups binary
/// search each run; no sort is needed. More than `MAX_FRESH_RUNS` runs fall back to one sorted run.
struct FreshIndex {
    records: Vec<PendingAllocation>,
    runs: Vec<FreshRun>,
    /// Run indices by ascending extent start, when no two run extents overlap (the normal case: chunks do not
    /// overlap); a lookup then touches exactly one run. Empty when extents overlap (a repeated base).
    by_start: Vec<usize>,
}

/// `records[start..end]` descend strictly by base; `lo..hi` is their address extent.
struct FreshRun {
    start: usize,
    end: usize,
    lo: usize,
    hi: usize,
}

const MAX_FRESH_RUNS: usize = 32;
/// A jump down by more than this starts a new run: one run spanning two distant chunks would overlap the runs
/// between them, and every lookup would then have to search every run.
const MAX_RUN_GAP: usize = 1 << 20;

fn split_runs(records: &[PendingAllocation]) -> Vec<FreshRun> {
    let mut runs: Vec<FreshRun> = Vec::new();
    let Some(first) = records.first() else {
        return runs;
    };
    // the open run lives in locals; a record whose base does not descend from the previous one closes it
    let (mut start, mut lo, mut hi, mut previous) =
        (0, first.base, first.base + first.size, first.base);
    for (index, record) in records.iter().enumerate().skip(1) {
        if record.base < previous && previous - record.base <= MAX_RUN_GAP {
            lo = lo.min(record.base);
            hi = hi.max(record.base + record.size);
        } else {
            runs.push(FreshRun {
                start,
                end: index,
                lo,
                hi,
            });
            (start, lo, hi) = (index, record.base, record.base + record.size);
        }
        previous = record.base;
    }
    runs.push(FreshRun {
        start,
        end: records.len(),
        lo,
        hi,
    });
    runs
}

/// The records sorted by base, a repeated base keeping the newest (the reference ordering).
fn sorted_fresh(log: &[PendingAllocation]) -> Vec<PendingAllocation> {
    let mut sorted = log.to_vec();
    sorted.sort_by_key(|record| record.base);
    sorted.dedup_by(|later, earlier| {
        let same = later.base == earlier.base;
        if same {
            *earlier = same_base_winner(*earlier, *later);
        }
        same
    });
    sorted
}

impl FreshIndex {
    fn new(mut records: Vec<PendingAllocation>) -> Self {
        let mut runs = split_runs(&records);
        if runs.len() > MAX_FRESH_RUNS {
            // one descending run, a repeated base keeping the newest
            let mut sorted = sorted_fresh(&records);
            sorted.reverse();
            records = sorted;
            runs = split_runs(&records);
        }
        let mut by_start: Vec<usize> = (0..runs.len()).collect();
        by_start.sort_unstable_by_key(|&index| runs[index].lo);
        if by_start
            .windows(2)
            .any(|pair| runs[pair[0]].hi > runs[pair[1]].lo)
        {
            by_start.clear();
        }
        Self {
            records,
            runs,
            by_start,
        }
    }

    fn lo(&self) -> Option<usize> {
        self.runs.iter().map(|run| run.lo).min()
    }

    fn hi(&self) -> Option<usize> {
        self.runs.iter().map(|run| run.hi).max()
    }

    /// The same answer as `nearest_allocation` over the sorted records: the allocation with the greatest base
    /// `<= pointer` (the newest record on a tie), whether or not it contains `pointer`.
    fn nearest(
        &self,
        allocations: &BTreeMap<usize, AllocRecord>,
        generation: usize,
        pointer: usize,
    ) -> Option<(usize, AllocRecord)> {
        let mut best: Option<PendingAllocation> = None;
        let candidates: &[usize] = if self.by_start.is_empty() {
            &[]
        } else {
            // disjoint extents: the greatest base <= pointer is in the last run starting at or below it
            let after = self
                .by_start
                .partition_point(|&index| self.runs[index].lo <= pointer);
            &self.by_start[after.saturating_sub(1)..after]
        };
        let all_runs;
        let runs: &mut dyn Iterator<Item = &FreshRun> = if self.by_start.is_empty() {
            all_runs = self.runs.iter();
            &mut { all_runs }
        } else {
            &mut candidates.iter().map(|&index| &self.runs[index])
        };
        for run in runs {
            let slice = &self.records[run.start..run.end];
            let index = slice.partition_point(|record| record.base > pointer);
            if let Some(&record) = slice.get(index) {
                // a repeated base: the larger record wins, the later (newer) run on equal sizes
                best = Some(match best {
                    Some(current) if current.base > record.base => current,
                    Some(current) if current.base == record.base => {
                        same_base_winner(current, record)
                    }
                    _ => record,
                });
            }
        }
        let from_table = allocations
            .range(..=pointer)
            .next_back()
            .map(|(&base, &record)| (base, record));
        match (best, from_table) {
            (Some(new), Some((base, known))) if new.base >= base => {
                Some(newer_or_larger(new, base, known, generation))
            }
            (Some(new), None) => Some((new.base, new.into_record(generation))),
            (_, table) => table,
        }
    }
}

/// Survivors (base, record) and dead `(start, end)` ranges.
type SweepResult = (Vec<(usize, AllocRecord)>, Vec<(usize, usize)>);

/// Survivors (the live records, in base order) and the dead address ranges (sorted, disjoint): the extent of every
/// fresh run minus the live allocations inside it, plus each dead record of the old table. Work is proportional to
/// the survivors and the runs, not to the number of allocations.
fn sweep_by_runs(
    table: &BTreeMap<usize, AllocRecord>,
    fresh: &FreshIndex,
    live: &mut Vec<(usize, AllocRecord)>,
) -> SweepResult {
    live.sort_unstable_by_key(|(base, _)| *base);
    live.dedup_by_key(|(base, _)| *base);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for run in &fresh.runs {
        let mut from = run.lo;
        let mut index = live.partition_point(|(base, _)| *base < run.lo);
        while index < live.len() && live[index].0 < run.hi {
            let (base, record) = live[index];
            if base > from {
                ranges.push((from, base));
            }
            from = from.max(base + record.size);
            index += 1;
        }
        if from < run.hi {
            ranges.push((from, run.hi));
        }
    }
    for (&base, record) in table {
        if live
            .binary_search_by_key(&base, |(live_base, _)| *live_base)
            .is_err()
        {
            ranges.push((base, base + record.size));
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    (live.clone(), merged)
}

/// The sweep the runs replaced: every record, old and fresh, in base order (a fresh record replaces a table record
/// with the same base); live ones survive, dead ones form the reclaimed ranges. Kept as the cross-check.
fn reference_sweep(
    table: &BTreeMap<usize, AllocRecord>,
    fresh: &[PendingAllocation],
    live_sorted: &[usize],
    generation: usize,
) -> SweepResult {
    let mut survivors = Vec::new();
    // the dead records themselves (base, end): the reference's coalesced ranges also bridge the gaps between them
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut next_live = 0;
    let mut table = table
        .iter()
        .map(|(&base, &record)| (base, record))
        .peekable();
    let mut fresh_records = fresh
        .iter()
        .map(|record| (record.base, record.into_record(generation)))
        .peekable();
    loop {
        let take_table = match (table.peek(), fresh_records.peek()) {
            (Some(old), Some(new)) => {
                if old.0 == new.0 {
                    // a survivor repeated by a one-byte fresh record stays the survivor record
                    if old.1.size > new.1.size {
                        fresh_records.next();
                    } else {
                        table.next();
                    }
                    continue;
                }
                old.0 < new.0
            }
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let (base, record) = if take_table {
            table.next()
        } else {
            fresh_records.next()
        }
        .expect("peeked record");
        while next_live < live_sorted.len() && live_sorted[next_live] < base {
            next_live += 1;
        }
        if live_sorted.get(next_live) == Some(&base) {
            survivors.push((base, record));
        } else {
            ranges.push((base, base + record.size));
        }
    }
    (survivors, ranges)
}

/// Panics unless the run-based sweep kept exactly the reference survivors, reclaims every byte the reference
/// reclaims, and reclaims nothing a survivor occupies.
fn check_sweep_equivalence(
    survivors: &[(usize, AllocRecord)],
    ranges: &[(usize, usize)],
    expected_survivors: &[(usize, AllocRecord)],
    expected_ranges: &[(usize, usize)],
) {
    let key = |list: &[(usize, AllocRecord)]| -> Vec<(usize, usize, usize, u64)> {
        list.iter()
            .map(|(base, r)| (*base, r.size, r.generation, r.serial))
            .collect()
    };
    assert_eq!(
        key(survivors),
        key(expected_survivors),
        "survivor sets differ"
    );
    for &(start, end) in expected_ranges {
        let covering = ranges
            .partition_point(|&(s, _)| s <= start)
            .checked_sub(1)
            .map(|i| ranges[i]);
        assert!(
            covering.is_some_and(|(s, e)| s <= start && end <= e),
            "reference range {start:#x}..{end:#x} is not reclaimed"
        );
    }
    for &(base, record) in survivors {
        let after = ranges.partition_point(|&(s, _)| s < base + record.size);
        let overlaps = after.checked_sub(1).is_some_and(|i| ranges[i].1 > base);
        assert!(
            !overlaps,
            "survivor {base:#x} (+{}) is inside a reclaimed range",
            record.size
        );
    }
}

/// `THAW_ARENA_CHECK_SWEEP=1` (and every test build) cross-checks each tracing reset against the reference sweep.
fn sweep_check_enabled() -> bool {
    static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(test)
        || *CHECK.get_or_init(|| {
            std::env::var("THAW_ARENA_CHECK_SWEEP").is_ok_and(|v| !v.is_empty() && v != "0")
        })
}

fn reset_inner() {
    let Some(_reset_guard) = ResetGuard::acquire() else {
        return;
    };
    // owners that register their allocations lazily do so before anything is marked
    for hook in PRE_RESET_HOOKS.with(|hooks| hooks.borrow().clone()) {
        hook();
    }
    // (the string cache is pruned by a metadata reset hook once the arena has been reset; see `string_cache::prune`)
    let since = BYTES_SINCE_RESET.with(|bytes| bytes.replace(0)) as u64;
    stats::RESETS.with(|c| c.set(c.get() + 1));
    stats::PEAK_BYTES.with(|c| c.set(c.get().max(stats::LIVE_AFTER_RESET.with(Cell::get) + since)));
    CAPACITIES.with(|c| c.borrow_mut().clear());
    let roots = ROOTS.with(|roots| roots.borrow().clone());
    if !is_tracing() {
        strings::reset_lengths(false);
        stats::RECLAIMED_BYTES.with(|c| c.set(c.get() + since));
        stats::LIVE_AFTER_RESET.with(|c| c.set(0));
        drop_slab();
        ARENA.with(|arena| {
            let mut arena = arena.borrow_mut();
            if stats::poison_enabled() {
                poison_chunks(&mut arena);
            }
            arena.reset()
        });
        ALLOCATION_REFERENCES.with(|references| references.borrow_mut().clear());
        run_metadata_reset_hooks(false);
        run_reset_hooks(false);
        return;
    }
    let retired = retired_spans();
    let (retired_lo, retired_hi) = match (retired.first(), retired.last()) {
        (Some(&(lo, _)), Some(&(base, length))) => (lo, base + length - 1),
        _ => (usize::MAX, 0),
    };
    let mut reached_records = AddrSet::default();
    ALLOCATIONS.with(|allocations| {
        let mut allocations = allocations.borrow_mut();
        // Allocations since the last settle are sorted once and consulted in place; only the
        // live ones are ever inserted into the ordered map.
        let fresh_log = PENDING_ALLOCATIONS.with(|fresh| std::mem::take(&mut *fresh.borrow_mut()));
        stats::PEAK_PENDING.with(|c| c.set(c.get().max(fresh_log.len() as u64)));
        let check = sweep_check_enabled();
        let reference_fresh = check.then(|| sorted_fresh(&fresh_log));
        let fresh = FreshIndex::new(fresh_log);
        let current_generation = RETAINED.with(|retained| retained.borrow().len());
        let nearest = |pointer: usize| {
            let found = fresh.nearest(&allocations, current_generation, pointer);
            if let Some(sorted) = &reference_fresh {
                let expected =
                    nearest_allocation(&allocations, sorted, current_generation, pointer);
                assert_eq!(
                    found.map(|(base, record)| (base, record.size, record.serial)),
                    expected.map(|(base, record)| (base, record.size, record.serial)),
                    "run lookup disagrees with the sorted lookup at {pointer:#x}"
                );
            }
            found
        };
        // `arena_hi` is inclusive: a one-past-the-end pointer still resolves to its allocation.
        let arena_lo = allocations
            .keys()
            .next()
            .copied()
            .into_iter()
            .chain(fresh.lo())
            .min()
            .unwrap_or(usize::MAX);
        let arena_hi = allocations
            .iter()
            .next_back()
            .map(|(&base, record)| base + record.size)
            .into_iter()
            .chain(fresh.hi())
            .max()
            .unwrap_or(0);
        let (refs_lo, refs_hi) = REFERENCES.with(|references| {
            let references = references.borrow();
            // unordered: one pass for the range (the reset is linear in the table anyway)
            references
                .keys()
                .fold((usize::MAX, 0), |(lo, hi), &key| (lo.min(key), hi.max(key)))
        });
        let mut pending = roots
            .iter()
            .map(|&slot| unsafe { (slot as *const usize).read_unaligned() })
            .collect::<Vec<_>>();
        // A registered global slot can own side-table references (for
        // example, a Json binding Box plus its root token). Visit the slot
        // address as an owner node as well as visiting its current contents.
        pending.extend(roots.iter().copied());
        push_rooted_record_words(&mut pending);
        // A conditional pin (`weaken_pin`) is a root only for the part of its count that is not conditional; the
        // conditional part is added below once its owner proved live.
        let weak_pins = WEAK_PINS.with(|weak| weak.borrow().clone());
        PINNED.with(|pinned| {
            pending.extend(pinned.borrow().iter().filter_map(|(&key, &count)| {
                (count > weak_pins.get(&key).map_or(0, |w| w.0)).then_some(key)
            }))
        });
        // A conservative stack scan also accepts a one-past-the-end pointer (a loop induction
        // variable), which belongs to the allocation just before it.
        STACK_ROOTS.with(|words| {
            pending.extend(words.borrow().iter().flat_map(|&w| [w, w.wrapping_sub(1)]))
        });
        let phase = stats::stats_enabled().then(std::time::Instant::now);
        let mut live = AddrSet::default();
        let mut live_records: Vec<(usize, AllocRecord)> = Vec::new();
        let mut owners = AddrSet::default();
        let mut generations = HashSet::new();
        let mut activated: HashSet<usize> = HashSet::new();
        let trace_hooks = TRACE_HOOKS.with(|hooks| hooks.borrow().clone());
        'mark: loop {
            while let Some(pointer) = pending.pop() {
                // A retired external record lives while something points into it; what it points at lives with it.
                if pointer >= retired_lo && pointer <= retired_hi {
                    let after = retired.partition_point(|&(base, _)| base <= pointer);
                    if let Some(&(base, length)) = after.checked_sub(1).map(|i| &retired[i]) {
                        if pointer - base < length && reached_records.insert(base) {
                            pending.push(base);
                            push_record_words(base, length, &mut pending);
                        }
                    }
                }
                let found = nearest(pointer);
                if owners.insert(pointer) {
                    for hook in &trace_hooks {
                        hook(pointer, &mut pending);
                    }
                    REFERENCES.with(|references| {
                        if let Some(children) = references.borrow().get(&pointer) {
                            pending.extend(children.iter());
                        }
                    });
                    if let Some((base, record)) = found {
                        if pointer - base < record.size && record.serial != 0 {
                            let identity = AllocationId {
                                base,
                                serial: record.serial,
                            };
                            ALLOCATION_REFERENCES.with(|references| {
                                if let Some(children) =
                                    references.borrow().get(&(identity, pointer))
                                {
                                    pending.extend(children);
                                }
                            });
                        }
                    }
                }
                let Some((start, record)) = found else {
                    continue;
                };
                let size = record.size;
                if pointer - start >= size || !live.insert(start) {
                    continue;
                }
                generations.insert(record.generation);
                live_records.push((start, record));
                for offset in (0..size.saturating_sub(std::mem::size_of::<usize>() - 1))
                    .step_by(std::mem::size_of::<usize>())
                {
                    // Most words are numbers; only one inside an address range worth a lookup
                    // (the arena, or a side-table owner such as a Json Box) is queued.
                    let word = unsafe { ((start + offset) as *const usize).read_unaligned() };
                    if (word >= arena_lo && word <= arena_hi)
                        || (word >= refs_lo && word <= refs_hi)
                        || (word >= retired_lo && word <= retired_hi)
                    {
                        pending.push(word);
                    }
                }
            }
            // A conditional pin counts once one of its owners is live by the other roots; its words may make more live.
            for (&key, (_, owners_of)) in &weak_pins {
                if !activated.contains(&key) && owners_of.iter().any(|o| live.contains(o)) {
                    activated.insert(key);
                    pending.push(key);
                }
            }
            if pending.is_empty() {
                break 'mark;
            }
        }
        if let Some(phase) = phase {
            stats::MARK_NS.with(|c| c.set(c.get() + phase.elapsed().as_nanos() as u64));
        }
        let phase = stats::stats_enabled().then(std::time::Instant::now);
        // A conditional pin whose owners are all gone (the address may be reused) becomes an ordinary pin again.
        WEAK_PINS.with(|weak| {
            weak.borrow_mut()
                .retain(|_, (_, owners_of)| owners_of.iter().any(|o| live.contains(o)))
        });
        REFERENCES.with(|references| {
            references
                .borrow_mut()
                .retain(|owner, _| live.contains(owner) || owners.contains(owner))
        });
        ALLOCATION_REFERENCES.with(|references| {
            references.borrow_mut().retain(|(identity, owner), _| {
                live.contains(&identity.base)
                    && nearest(identity.base).is_some_and(|(base, record)| {
                        base == identity.base
                            && record.serial == identity.serial
                            && *owner >= identity.base
                            && *owner - identity.base < record.size
                    })
            });
        });
        // Survivors are the live records; everything else the fresh runs and the old table held is dead.
        let (survivors, dead_ranges) = sweep_by_runs(&allocations, &fresh, &mut live_records);
        if let Some(sorted) = &reference_fresh {
            let mut live_starts: Vec<usize> = live.iter().copied().collect();
            live_starts.sort_unstable();
            let (expected_survivors, expected_ranges) =
                reference_sweep(&allocations, sorted, &live_starts, current_generation);
            check_sweep_equivalence(
                &survivors,
                &dead_ranges,
                &expected_survivors,
                &expected_ranges,
            );
        }
        // A run's extent (and a bridged table range) can span the gap between two chunks, which holds memory the
        // arena never handed out (malloc heap, chunk footers): keep only the bytes inside the used part of a chunk.
        let dead_ranges = clip_to_chunks(dead_ranges, &chunk_extents());
        RECLAIMED.with(|ranges| {
            if stats::poison_enabled() {
                // Dead memory: any later read through a stale pointer shows 0xDD. Per record, never per range: a
                // run's extent can span the gap between two chunks, which holds foreign memory.
                let dead = |base: &usize| !live.contains(base);
                for record in fresh.records.iter().filter(|record| dead(&record.base)) {
                    unsafe { (record.base as *mut u8).write_bytes(0xDD, record.size) };
                }
                for (&base, record) in allocations.iter().filter(|(base, _)| dead(base)) {
                    unsafe { (base as *mut u8).write_bytes(0xDD, record.size) };
                }
            }
            *ranges.borrow_mut() = dead_ranges;
        });
        let live_bytes: u64 = survivors.iter().map(|(_, r)| r.size as u64).sum();
        stats::LIVE_AFTER_RESET.with(|c| c.set(live_bytes));
        stats::RECLAIMED_BYTES
            .with(|c| c.set(c.get() + RECLAIMED.with(|r| ranges_bytes(&r.borrow()))));
        *allocations = survivors.into_iter().collect();
        // Keep a modest buffer for the next cycle's records: regrowing it from empty (and
        // faulting its pages in again) every reset costs more than the 3 MB it holds.
        let mut fresh = fresh.records;
        fresh.clear();
        fresh.shrink_to(RETAINED_PENDING_RECORDS);
        PENDING_ALLOCATIONS.with(|pending| {
            let mut pending = pending.borrow_mut();
            if pending.is_empty() {
                *pending = std::mem::take(&mut fresh);
            }
        });
        RETAINED.with(|retained| {
            let mut retained = retained.borrow_mut();
            let current = retained.len();
            drop_slab();
            if generations.contains(&current) {
                ARENA.with(|arena| retained.push(std::mem::take(&mut *arena.borrow_mut())));
            } else {
                ARENA.with(|arena| arena.borrow_mut().reset());
            }
            // ponytail: retain whole bump generations containing live values;
            // per-allocation reclamation is needed only if retained slack matters.
            let mut mapping = BTreeMap::new();
            let mut index = 0;
            let mut old_index = 0;
            retained.retain(|_| {
                let keep = generations.contains(&old_index);
                if keep {
                    mapping.insert(old_index, index);
                    index += 1;
                }
                old_index += 1;
                keep
            });
            for record in allocations.values_mut() {
                record.generation = mapping[&record.generation];
            }
        });
        if let Some(phase) = phase {
            stats::SWEEP_NS.with(|c| c.set(c.get() + phase.elapsed().as_nanos() as u64));
        }
    });
    strings::reset_lengths(true);
    free_unreached_records(&retired, &reached_records);
    let hooks = stats::stats_enabled().then(std::time::Instant::now);
    run_metadata_reset_hooks(true);
    run_reset_hooks(true);
    if let Some(hooks) = hooks {
        stats::HOOK_NS.with(|c| c.set(c.get() + hooks.elapsed().as_nanos() as u64));
    }
}

/// The used part (`[start, end)`) of every bump chunk, current arena and retained generations, sorted.
fn chunk_extents() -> Vec<(usize, usize)> {
    let mut extents = Vec::new();
    let mut add = |bump: &mut Bump| {
        for (pointer, length) in unsafe { bump.iter_allocated_chunks_raw() } {
            extents.push((pointer as usize, pointer as usize + length));
        }
    };
    ARENA.with(|arena| add(&mut arena.borrow_mut()));
    RETAINED.with(|retained| retained.borrow_mut().iter_mut().for_each(&mut add));
    extents.sort_unstable();
    extents
}

/// Test support: one address strictly inside each gap between two bump chunks (memory the arena never handed out).
#[doc(hidden)]
pub fn foreign_addresses_between_chunks() -> Vec<usize> {
    chunk_extents()
        .windows(2)
        .filter(|pair| pair[0].1 < pair[1].0)
        .map(|pair| pair[0].1 + (pair[1].0 - pair[0].1) / 2)
        .collect()
}

/// `ranges` (sorted, disjoint) restricted to `chunks` (sorted, disjoint): only bytes the arena handed out stay.
fn clip_to_chunks(ranges: Vec<(usize, usize)>, chunks: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut clipped = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let mut index = chunks.partition_point(|&(_, chunk_end)| chunk_end <= start);
        while let Some(&(chunk_start, chunk_end)) = chunks.get(index) {
            if chunk_start >= end {
                break;
            }
            let (lo, hi) = (start.max(chunk_start), end.min(chunk_end));
            if lo < hi {
                clipped.push((lo, hi));
            }
            index += 1;
        }
    }
    if sweep_check_enabled() {
        for &(start, end) in &clipped {
            assert!(
                chunks.iter().any(|&(lo, hi)| lo <= start && end <= hi),
                "reclaimed range {start:#x}..{end:#x} lies outside every chunk"
            );
        }
    }
    clipped
}

fn ranges_bytes(ranges: &[(usize, usize)]) -> u64 {
    ranges.iter().map(|(start, end)| (end - start) as u64).sum()
}

/// `THAW_ARENA_POISON`: fills every used chunk with 0xDD before a bulk reset.
fn poison_chunks(arena: &mut Bump) {
    for chunk in unsafe { arena.iter_allocated_chunks_raw() } {
        unsafe { chunk.0.write_bytes(0xDD, chunk.1) };
    }
}

/// Called by a thread that is about to exit while values it allocated may still be referenced
/// (a coroutine thread handing its results back to the host). Leaks this thread's arena and
/// retained generations instead of freeing them on thread exit.
// ponytail: each finished coroutine thread leaks its bump chunks (and its retained generations).
// Upgrade path: adopt the arena into the host thread's RETAINED generations so it is reclaimed.
#[no_mangle]
pub extern "C" fn thaw_arena_detach_thread() {
    drop_slab();
    ARENA.with(|arena| std::mem::forget(std::mem::take(&mut *arena.borrow_mut())));
    RETAINED.with(|retained| std::mem::forget(std::mem::take(&mut *retained.borrow_mut())));
}

#[cfg(test)]
mod external_tests {
    use super::*;

    #[test]
    fn external_records_count_as_allocations_until_unregistered() {
        thaw_arena_enable_tracing();
        let record = Box::new([0u64; 8]);
        let base = record.as_ptr() as usize;
        assert!(!contains_allocation(base));
        register_external_allocation(base, 64);
        assert!(contains_allocation(base));
        assert!(contains_allocation(base + 56));
        assert!(!contains_allocation(base + 64));
        unregister_external_allocation(base);
        assert!(!contains_allocation(base));
    }

    #[test]
    fn unregister_runs_release_hooks_with_the_span() {
        thread_local! { static SEEN: Cell<(usize, usize)> = const { Cell::new((0, 0)) }; }
        fn hook(base: usize, length: usize) {
            SEEN.with(|seen| seen.set((base, length)));
        }
        register_external_release_hook(hook);
        register_external_allocation(0x7000_0000, 16);
        unregister_external_allocation(0x7000_0000);
        assert_eq!(SEEN.with(Cell::get), (0x7000_0000, 16));
    }
}

#[cfg(test)]
mod tests {
    /// Recent and old allocations are both found, through the newest-records scan and past it.
    #[test]
    fn contains_allocation_finds_recent_and_older_records() {
        thaw_arena_enable_tracing();
        let old = thaw_arena_alloc(64, 8) as usize;
        for _ in 0..2 * RECENT_SCAN_LIMIT {
            thaw_arena_alloc(8, 8);
        }
        let new = thaw_arena_alloc(64, 8) as usize;
        for base in [new, old] {
            assert!(contains_allocation(base));
            assert!(contains_allocation(base + 63));
        }
        let foreign = 0u64;
        assert!(!contains_allocation(&foreign as *const u64 as usize));
    }

    /// Traced allocations start zeroed even though a slab is zeroed once, not per allocation: across a reset (the
    /// slab's memory is reused dirty) and when tracing is switched on after a slab was already taken.
    #[test]
    fn traced_slab_allocations_are_zeroed_after_reset_and_late_tracing() {
        let dirty = |count: usize| {
            for _ in 0..count {
                let pointer = thaw_arena_alloc(24, 8);
                unsafe { pointer.write_bytes(0xAB, 24) };
            }
        };
        dirty(10);
        thaw_arena_enable_tracing();
        let check = |count: usize| {
            for _ in 0..count {
                let pointer = thaw_arena_alloc(24, 8);
                assert!(unsafe { std::slice::from_raw_parts(pointer, 24) }
                    .iter()
                    .all(|byte| *byte == 0));
                unsafe { pointer.write_bytes(0xCD, 24) };
            }
        };
        check(2000);
        thaw_arena_reset();
        check(2000);
    }

    /// Small allocations come from slabs: across slab refills they must stay aligned and disjoint, and a reset must
    /// not keep handing out pieces of the discarded slab.
    #[test]
    fn small_allocations_cross_slab_boundaries_disjoint_and_survive_reset() {
        fn fill(count: usize) -> Vec<(usize, usize)> {
            let mut ranges = Vec::new();
            for index in 0..count {
                let size = 1 + (index * 37) % 256;
                let align = 1usize << (index % 5);
                let pointer = thaw_arena_alloc(size, align);
                assert!(!pointer.is_null());
                assert_eq!(pointer as usize % align, 0);
                unsafe { pointer.write_bytes(index as u8, size) };
                ranges.push((pointer as usize, size));
            }
            for (index, (base, size)) in ranges.iter().enumerate() {
                let bytes = unsafe { std::slice::from_raw_parts(*base as *const u8, *size) };
                assert!(
                    bytes.iter().all(|byte| *byte == index as u8),
                    "allocation {index} was overwritten"
                );
            }
            ranges
        }
        // ~400 KiB: many 16 KiB slabs
        let mut ranges = fill(3000);
        ranges.sort_unstable();
        assert!(
            ranges
                .windows(2)
                .all(|pair| pair[0].0 + pair[0].1 <= pair[1].0),
            "overlapping allocations"
        );
        thaw_arena_reset();
        let mut again = fill(3000);
        again.sort_unstable();
        assert!(
            again
                .windows(2)
                .all(|pair| pair[0].0 + pair[0].1 <= pair[1].0),
            "overlapping allocations after reset"
        );
        // zero-sized and over-aligned requests still work
        assert!(!thaw_arena_alloc(0, 1).is_null());
        assert_eq!(thaw_arena_alloc(24, 64) as usize % 64, 0);
    }

    use super::*;

    #[test]
    fn spare_capacity_lookup_survives_interleaved_buffers_and_clears_on_reset() {
        let first = alloc_with_capacity(64, 8);
        let second = alloc_with_capacity(128, 8);
        let plain = thaw_arena_alloc(32, 8);
        assert_eq!(allocation_capacity(first), 64);
        assert_eq!(allocation_capacity(second), 128);
        assert_eq!(allocation_capacity(first), 64);
        assert_eq!(allocation_capacity(plain), 0);
        assert_eq!(allocation_capacity(std::ptr::null()), 0);
        thaw_arena_reset();
        assert_eq!(allocation_capacity(first), 0);
        assert_eq!(allocation_capacity(second), 0);
    }

    #[test]
    fn stats_count_allocations_and_resets() {
        thaw_arena_alloc(64, 8);
        thaw_arena_alloc(16, 8);
        let summary = stats_summary();
        assert!(
            summary.contains("thaw-arena arena: allocs=2 bytes=80 "),
            "{summary}"
        );
        assert!(summary.contains("since_reset=80"), "{summary}");
        thaw_arena_reset();
        let summary = stats_summary();
        assert!(summary.contains("resets=1 reclaimed=80 "), "{summary}");
        assert!(summary.contains("since_reset=0"), "{summary}");
        assert!(
            summary.contains("thaw-arena heap: arena_bytes=0"),
            "{summary}"
        );
    }

    #[test]
    fn stats_provider_lines_are_rendered() {
        fn provider(sink: &mut StatsSink) {
            sink.add("custom", "a", 1);
            sink.add("custom", "b", 2);
        }
        register_stats_provider(provider);
        register_stats_provider(provider);
        assert_eq!(
            stats_summary()
                .matches("thaw-arena custom: a=1 b=2\n")
                .count(),
            1
        );
    }

    thread_local! {
        static RESET_TEST_EVENTS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        static RESET_TEST_LATE_ARMED: Cell<bool> = const { Cell::new(false) };
        static RESET_TEST_LATE_STATE: Cell<bool> = const { Cell::new(false) };
        static NESTED_RESET_ARMED: Cell<bool> = const { Cell::new(false) };
        static NESTED_RESET_FRESH: Cell<usize> = const { Cell::new(0) };
        static NESTED_RESET_OLD_AFTER_NESTED: Cell<bool> = const { Cell::new(false) };
        static NESTED_RESET_OLD_IN_B: Cell<bool> = const { Cell::new(false) };
        static NESTED_RESET_HOOK_COUNTS: RefCell<[usize; 2]> = const { RefCell::new([0; 2]) };
        static NESTED_RESET_METADATA_COUNT: Cell<usize> = const { Cell::new(0) };
        static NESTED_RESET_OLD: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn allocation_span_requires_full_aligned_pointer_width_within_one_generation() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let width = std::mem::size_of::<usize>();
            let align = std::mem::align_of::<usize>();
            let short = thaw_arena_alloc(width - 1, align) as usize;
            assert!(allocation_span_identity(short, width, align).is_none());

            let base = thaw_arena_alloc(width + 1, align) as usize;
            let identity = allocation_identity(base).unwrap();
            assert_eq!(
                allocation_span_identity(base, width, align),
                Some((identity, 0))
            );
            assert!(
                allocation_span_identity(base + 1, width, align).is_none(),
                "an unaligned pointer field cannot be published"
            );
            assert!(
                allocation_span_identity(base + width, width, 1).is_none(),
                "a pointer-sized field cannot extend past the allocation end"
            );
            assert_ne!(
                allocation_span_identity(base, width, align)
                    .unwrap()
                    .0
                    .serial,
                0
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn error_ids_are_found_at_any_json_escaping_depth() {
        let mut found = Vec::new();
        push_error_ids(
            br#"{"\u0000id":12,"a":"x\u0005{\"\\u0000id\":34}","u0000id":"n"}"#,
            &mut found,
        );
        assert_eq!(found, [12, 34]);
    }

    #[test]
    fn registered_global_slot_side_edge_survives_reset() {
        std::thread::spawn(|| {
            let mut global_slot = 0usize;
            let slot = &mut global_slot as *mut usize;
            unsafe { thaw_arena_register_root(slot) };
            unsafe { thaw_arena_register_root(slot) };

            let child = thaw_arena_alloc(8, 8) as usize;
            unsafe {
                (child as *mut usize).write(0);
            }
            replace_reference(slot as usize, 0, child);
            let snapshot = snapshot_native_graph().unwrap();
            assert!(snapshot.root_slots.contains(&(slot as usize)));
            assert!(mark_native_graph(&snapshot, &[])
                .owner_nodes
                .contains(&child));
            thaw_arena_reset();
            assert!(
                !was_reclaimed(child),
                "the global slot's side edge retains its child"
            );

            replace_reference(slot as usize, child, 0);
            thaw_arena_reset();
            assert!(
                was_reclaimed(child),
                "removing the global edge releases its child"
            );
            assert_eq!(unsafe { thaw_arena_unregister_root(slot) }, 1);
            assert_eq!(unsafe { thaw_arena_unregister_root(slot) }, 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn copied_mark_keeps_owner_nodes_distinct_from_allocation_starts() {
        let snapshot = NativeGraphSnapshot {
            epoch: 0,
            allocations: BTreeMap::from([
                (
                    100,
                    AllocationSnapshot {
                        id: AllocationId {
                            base: 100,
                            serial: 1,
                        },
                        size: 16,
                        generation: 3,
                        pointer_words: vec![205, 9999],
                    },
                ),
                (
                    200,
                    AllocationSnapshot {
                        id: AllocationId {
                            base: 200,
                            serial: 2,
                        },
                        size: 8,
                        generation: 4,
                        pointer_words: vec![],
                    },
                ),
            ]),
            references: BTreeMap::from([(205, vec![200, 200])]),
            root_values: vec![104],
            root_slots: vec![],
            pinned_counts: BTreeMap::new(),
            _thread_local: std::marker::PhantomData,
        };
        let mark = mark_native_graph(&snapshot, &[]);
        assert_eq!(mark.owner_nodes, HashSet::from([104, 205, 200, 9999]));
        assert_eq!(mark.allocation_starts, HashSet::from([100, 200]));
        assert_eq!(mark.retained_generations, HashSet::from([3, 4]));
        assert_eq!(snapshot.references[&205], vec![200, 200]);
    }

    fn reset_test_metadata_hook(_: bool) {
        assert!(METADATA_RESET_HOOKS.with(|hooks| hooks.try_borrow_mut().is_ok()));
        assert!(RESET_HOOKS.with(|hooks| hooks.try_borrow_mut().is_ok()));
        RESET_TEST_EVENTS.with(|events| events.borrow_mut().push(2));
    }

    fn reset_test_release_hook(_: bool) {
        assert!(METADATA_RESET_HOOKS.with(|hooks| hooks.try_borrow_mut().is_ok()));
        assert!(RESET_HOOKS.with(|hooks| hooks.try_borrow_mut().is_ok()));
        RESET_TEST_EVENTS.with(|events| events.borrow_mut().push(1));
    }

    fn reset_test_late_metadata_hook(_: bool) {
        RESET_TEST_LATE_STATE.with(|state| state.set(false));
    }

    fn reset_test_late_release_hook(_: bool) {
        if RESET_TEST_LATE_ARMED.with(|armed| armed.replace(false)) {
            RESET_TEST_LATE_STATE.with(|state| state.set(true));
            register_metadata_reset_hook(reset_test_late_metadata_hook);
        }
    }

    fn nested_reset_metadata_hook(_: bool) {
        NESTED_RESET_METADATA_COUNT.with(|count| count.set(count.get() + 1));
    }

    fn nested_reset_release_a(_: bool) {
        NESTED_RESET_HOOK_COUNTS.with(|counts| counts.borrow_mut()[0] += 1);
        if NESTED_RESET_ARMED.with(|armed| armed.replace(false)) {
            let fresh = thaw_arena_alloc(8, 8) as usize;
            NESTED_RESET_FRESH.with(|pointer| pointer.set(fresh));
            thaw_arena_reset();
            thaw_arena_reset();
            let old = NESTED_RESET_OLD.with(Cell::get);
            NESTED_RESET_OLD_AFTER_NESTED.with(|reclaimed| reclaimed.set(was_reclaimed(old)));
        }
    }

    fn nested_reset_release_b(_: bool) {
        NESTED_RESET_HOOK_COUNTS.with(|counts| counts.borrow_mut()[1] += 1);
        let old = NESTED_RESET_OLD.with(Cell::get);
        NESTED_RESET_OLD_IN_B.with(|reclaimed| reclaimed.set(was_reclaimed(old)));
    }

    #[test]
    fn nested_reset_preserves_outer_classification_and_fresh_allocations() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let old = thaw_arena_alloc(8, 8) as usize;
            let survivor = thaw_arena_alloc(8, 8) as usize;
            let _survivor_pin = ArenaRoot::new(survivor);
            NESTED_RESET_OLD.with(|pointer| pointer.set(old));
            register_reset_hook(nested_reset_release_a);
            register_reset_hook(nested_reset_release_b);
            NESTED_RESET_ARMED.with(|armed| armed.set(true));

            thaw_arena_reset();

            assert!(NESTED_RESET_OLD_AFTER_NESTED.with(Cell::get));
            assert!(NESTED_RESET_OLD_IN_B.with(Cell::get));
            let fresh = NESTED_RESET_FRESH.with(Cell::get);
            assert!(contains_allocation(fresh));
            assert_eq!(
                NESTED_RESET_HOOK_COUNTS.with(|counts| counts.borrow()[1]),
                1
            );

            let fresh_pin = ArenaRoot::new(fresh);
            thaw_arena_reset();
            assert!(contains_allocation(fresh));
            drop(fresh_pin);
            thaw_arena_reset();
            assert!(was_reclaimed(fresh));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn nested_reset_is_ignored_without_tracing_and_later_reset_runs() {
        std::thread::spawn(|| {
            register_reset_hook(nested_reset_release_a);
            register_reset_hook(nested_reset_release_b);
            register_metadata_reset_hook(nested_reset_metadata_hook);
            NESTED_RESET_ARMED.with(|armed| armed.set(true));
            thaw_arena_reset();

            assert_eq!(
                NESTED_RESET_HOOK_COUNTS.with(|counts| *counts.borrow()),
                [1, 1]
            );
            assert_eq!(NESTED_RESET_METADATA_COUNT.with(Cell::get), 1);
            thaw_arena_reset();
            assert_eq!(
                NESTED_RESET_HOOK_COUNTS.with(|counts| *counts.borrow()),
                [2, 2]
            );
            assert_eq!(NESTED_RESET_METADATA_COUNT.with(Cell::get), 2);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn metadata_hooks_run_once_before_release_hooks_in_both_reset_modes() {
        for tracing in [false, true] {
            std::thread::spawn(move || {
                if tracing {
                    thaw_arena_enable_tracing();
                }
                register_reset_hook(reset_test_release_hook);
                register_metadata_reset_hook(reset_test_metadata_hook);
                register_metadata_reset_hook(reset_test_metadata_hook);
                thaw_arena_reset();
                assert_eq!(
                    RESET_TEST_EVENTS.with(|events| events.borrow().clone()),
                    vec![2, 1]
                );
            })
            .join()
            .unwrap();
        }
    }

    #[test]
    fn metadata_hook_registered_during_release_starts_next_reset() {
        std::thread::spawn(|| {
            register_reset_hook(reset_test_late_release_hook);
            RESET_TEST_LATE_ARMED.with(|armed| armed.set(true));
            thaw_arena_reset();
            assert!(RESET_TEST_LATE_STATE.with(Cell::get));
            thaw_arena_reset();
            assert!(!RESET_TEST_LATE_STATE.with(Cell::get));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn allocates_distinct_writable_regions() {
        let a = thaw_arena_alloc(8, 8);
        let b = thaw_arena_alloc(8, 8);
        assert!(!a.is_null());
        assert!(!b.is_null());
        assert_ne!(a, b);

        unsafe {
            (a as *mut u64).write(0x1122_3344_5566_7788);
            (b as *mut u64).write(0x99);
            assert_eq!((a as *const u64).read(), 0x1122_3344_5566_7788);
            assert_eq!((b as *const u64).read(), 0x99);
        }
    }

    #[test]
    fn external_records_root_their_words_and_retired_ones_live_while_referenced() {
        thread_local! {
            static FREED: Cell<usize> = const { Cell::new(0) };
        }
        fn free(base: usize) {
            unregister_external_allocation(base);
            FREED.set(base);
        }
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let value = thaw_arena_alloc(32, 8) as usize;
            let record = Box::new([value]);
            let base = record.as_ptr() as usize;
            register_rooted_external_allocation(base, 8);
            thaw_arena_reset();
            assert!(
                contains_allocation(value),
                "a rooted record keeps what it holds"
            );

            let slot = Box::new(base);
            unsafe { thaw_arena_register_root(&*slot) };
            retire_external_allocation(base, free);
            thaw_arena_reset();
            assert_eq!(FREED.get(), 0, "a referenced retired record stays");
            assert!(contains_allocation(value), "and so does what it holds");

            unsafe { thaw_arena_unregister_root(&*slot) };
            thaw_arena_reset();
            assert_eq!(FREED.get(), base);
            assert!(!contains_allocation(value));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reset_reclaims_and_stays_usable() {
        for _ in 0..1000 {
            assert!(!thaw_arena_alloc(64, 8).is_null());
        }
        thaw_arena_reset();
        assert!(!thaw_arena_alloc(64, 8).is_null());
    }

    #[test]
    fn rejects_non_power_of_two_alignment() {
        assert!(thaw_arena_alloc(8, 3).is_null());
    }

    #[test]
    fn records_count_toward_the_reset_trigger_only_once_survivors_are_large() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            // small survivors: the trigger is unchanged (payload only)
            thaw_arena_alloc(64, 8);
            thaw_arena_reset_if_grown_forced();
            assert_eq!(RECORD_EXTRA.with(Cell::get), 0);
            // survivors above four floors: each traced allocation also counts its record
            let kept = ArenaRoot::new(thaw_arena_alloc(3 * AUTO_RESET_FLOOR, 8) as usize);
            thaw_arena_reset_if_grown_forced();
            assert_eq!(RECORD_EXTRA.with(Cell::get), RECORD_BYTES);
            let before = bytes_since_reset();
            thaw_arena_alloc(16, 8);
            assert_eq!(bytes_since_reset() - before, 16 + RECORD_BYTES);
            // and the survivors going away restores the plain trigger
            drop(kept);
            thaw_arena_reset_if_grown_forced();
            assert_eq!(RECORD_EXTRA.with(Cell::get), 0);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reset_if_grown_reclaims_only_after_enough_traced_allocation() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let garbage = thaw_arena_alloc(64, 8) as usize;
            thaw_arena_reset_if_grown();
            assert!(
                !was_reclaimed(garbage),
                "below the threshold nothing is reclaimed"
            );
            let kept = ArenaRoot::new(thaw_arena_alloc(64, 8) as usize);
            for _ in 0..(AUTO_RESET_FLOOR / 4096 + 1) {
                thaw_arena_alloc(4096, 8);
            }
            thaw_arena_reset_if_grown();
            assert!(was_reclaimed(garbage));
            assert!(!was_reclaimed(kept.0));
            drop(kept);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn poll_keeps_what_only_the_stack_points_to() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            thaw_arena_enable_safepoints();
            // The heap box hides the base address; the stack holds only an interior pointer.
            let base = Box::new(thaw_arena_alloc(64, 8) as usize);
            let interior = std::hint::black_box(*base + 8);
            let end = std::hint::black_box(thaw_arena_alloc(64, 8) as usize + 64);
            let end_base = Box::new(end - 64);
            for _ in 0..(AUTO_RESET_FLOOR / 4096 + 1) {
                thaw_arena_alloc(4096, 8);
            }
            thaw_arena_poll();
            // Stale stack words may keep a few of the 4 KiB blocks; the bulk goes.
            assert!(stats::RECLAIMED_BYTES.with(Cell::get) > (AUTO_RESET_FLOOR / 2) as u64);
            assert!(
                !was_reclaimed(*base),
                "an interior stack pointer keeps its allocation"
            );
            assert!(
                !was_reclaimed(*end_base),
                "a one-past-the-end stack pointer does too"
            );
            std::hint::black_box((interior, end));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn lookups_and_reset_see_allocations_still_pending_and_already_settled() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            // More than PENDING_SCAN_LIMIT allocations settle into the ordered map on a lookup;
            // later ones stay pending and are found by scanning.
            let settled: Vec<usize> = (0..100).map(|_| thaw_arena_alloc(24, 8) as usize).collect();
            let first = allocation_identity(settled[0] + 8).unwrap();
            assert_eq!(first.base, settled[0]);
            let late = thaw_arena_alloc(24, 8) as usize;
            let late_id = allocation_identity(late + 16).unwrap();
            assert_eq!(
                (late_id.base, late_id.serial),
                (late, first.serial + settled.len() as u64)
            );
            assert!(contains_allocation(settled[99] + 23));
            assert!(!contains_allocation(settled[99] + 24 + 4096));
            // Two allocations (one settled, one pending) are kept by roots; everything else goes.
            let keep_settled = ArenaRoot::new(settled[50]);
            let keep_pending = ArenaRoot::new(thaw_arena_alloc(24, 8) as usize);
            let garbage = thaw_arena_alloc(24, 8) as usize;
            thaw_arena_reset();
            assert!(was_reclaimed(settled[0]) && was_reclaimed(late) && was_reclaimed(garbage));
            assert!(!was_reclaimed(settled[50]) && !was_reclaimed(keep_pending.0));
            assert!(contains_allocation(settled[50]) && contains_allocation(keep_pending.0));
            assert!(!contains_allocation(garbage));
            drop((keep_settled, keep_pending));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reset_if_grown_is_inert_without_tracing() {
        std::thread::spawn(|| {
            let value = thaw_arena_alloc(8, 8).cast::<u64>();
            unsafe { value.write(7) };
            for _ in 0..(AUTO_RESET_FLOOR / 4096 + 1) {
                thaw_arena_alloc(4096, 8);
            }
            thaw_arena_reset_if_grown();
            assert_eq!(unsafe { value.read() }, 7);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn roots_preserve_transitive_values_and_release_replaced_values() {
        let mut root = 0_usize;
        unsafe { thaw_arena_register_root(&raw const root) };
        let object = thaw_arena_alloc(8, 8).cast::<usize>();
        let child = thaw_arena_alloc(8, 8).cast::<usize>();
        unsafe {
            object.write(child as usize);
            child.write(42);
        }
        root = object as usize;
        assert_eq!(root, object as usize);
        thaw_arena_reset();
        assert_eq!(unsafe { child.read() }, 42);
        let replacement = thaw_arena_alloc(8, 8).cast::<usize>();
        unsafe {
            replacement.write(99);
            object.write(replacement as usize);
        }
        thaw_arena_reset();
        assert!(was_reclaimed(child as usize));
        assert_eq!(unsafe { replacement.read() }, 99);
        root = 0;
        assert_eq!(root, 0);
        let pinned = ArenaRoot::new(object as usize);
        let copy = pinned.clone();
        drop(pinned);
        thaw_arena_reset();
        assert!(!was_reclaimed(object as usize));
        assert_eq!(unsafe { replacement.read() }, 99);
        drop(copy);
        thaw_arena_reset();
        assert!(was_reclaimed(object as usize));
        ROOTS.with(|roots| roots.borrow_mut().clear());
        TRACING.with(|tracing| tracing.set(false));
    }

    #[test]
    fn detached_thread_arena_outlives_thread() {
        const PAYLOAD: usize = 480;
        let address = std::thread::spawn(|| {
            let pointer = thaw_arena_alloc(PAYLOAD, 1);
            assert!(!pointer.is_null());
            unsafe { std::ptr::write_bytes(pointer, b'x', PAYLOAD) };
            thaw_arena_detach_thread();
            pointer as usize
        })
        .join()
        .unwrap();
        // Reuse the freed heap on this thread: many buffers of the freed chunk's size class.
        let churn: Vec<Vec<u8>> = (0..50_000).map(|i| vec![0xAA; 300 + i % 400]).collect();
        let bytes = unsafe { std::slice::from_raw_parts(address as *const u8, PAYLOAD) };
        assert!(bytes.iter().all(|&b| b == b'x'));
        drop(churn);
    }
}

#[cfg(test)]
mod zero_size_record_tests {
    use super::*;

    /// A zero-size allocation made right after a live object repeats that object's base. Its one-byte record must not
    /// replace the object's own record: the object's words (here, the address of a second live object) are still
    /// scanned by the next reset.
    #[test]
    fn a_zero_size_allocation_does_not_hide_the_live_object_before_it() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let slot: &'static mut usize = Box::leak(Box::new(0usize));
            let slot_address = slot as *mut usize;
            unsafe { thaw_arena_register_root(slot_address) };
            let child = thaw_arena_alloc(16, 8) as usize;
            unsafe { (child as *mut usize).write(0xC41D) };
            let parent = thaw_arena_alloc(16, 8) as usize;
            unsafe { (parent as *mut usize).write(child) };
            unsafe { slot_address.write(parent) };
            let empty = thaw_arena_alloc(0, 8) as usize;
            assert_eq!(
                empty, parent,
                "the zero-size allocation shares the parent's base"
            );
            thaw_arena_reset();
            assert!(!was_reclaimed(parent), "the live parent was reclaimed");
            assert!(
                !was_reclaimed(child),
                "the child reachable only through the parent was reclaimed"
            );
            assert_eq!(unsafe { (child as *const usize).read() }, 0xC41D);
            // the same through the non-reset lookup used to attach wrappers to an owner
            assert!(contains_allocation(parent));
            assert_eq!(
                locate_allocation(parent).map(|(_, record)| record.size),
                Some(16)
            );
        })
        .join()
        .unwrap();
    }

    /// The same repeat of a base, but the object is a survivor of an earlier reset (so it is in the table, not the
    /// pending log) when the zero-size allocation is made.
    #[test]
    fn a_zero_size_allocation_does_not_hide_a_survivor_of_an_earlier_reset() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let slot: &'static mut usize = Box::leak(Box::new(0usize));
            let slot_address = slot as *mut usize;
            unsafe { thaw_arena_register_root(slot_address) };
            let child = thaw_arena_alloc(16, 8) as usize;
            unsafe { (child as *mut usize).write(0xC41D) };
            let parent = thaw_arena_alloc(16, 8) as usize;
            unsafe { (parent as *mut usize).write(child) };
            unsafe { slot_address.write(parent) };
            thaw_arena_reset();
            // the next allocation is below the survivors only if the chunk continues; whatever it is, a
            // zero-size allocation at the parent's base must not shrink its record
            let again = thaw_arena_alloc(0, 8) as usize;
            if again == parent {
                thaw_arena_reset();
                assert!(
                    !was_reclaimed(child),
                    "child lost after a zero-size repeat of a survivor's base"
                );
                assert_eq!(unsafe { (child as *const usize).read() }, 0xC41D);
            }
            assert_eq!(
                locate_allocation(parent).map(|(_, record)| record.size),
                Some(16)
            );
        })
        .join()
        .unwrap();
    }

    /// Two dead runs in descending chunks with foreign memory (a registered live object) in the gap between them:
    /// the gap must not be reclaimed.
    #[test]
    fn clipping_keeps_foreign_memory_between_chunks_out_of_the_reclaimed_ranges() {
        let chunks = [(0x1000usize, 0x2000usize), (0x5000, 0x6000)];
        // one coalesced dead range spanning both chunks and the gap, plus one ending inside the gap
        let clipped = clip_to_chunks(vec![(0x1800, 0x5800)], &chunks);
        assert_eq!(clipped, vec![(0x1800, 0x2000), (0x5000, 0x5800)]);
        assert_eq!(
            clip_to_chunks(vec![(0x0800, 0x1100), (0x2400, 0x2800)], &chunks),
            vec![(0x1000, 0x1100)]
        );
    }

    /// Through the real reset: a live, registered, non-arena object whose address lies between two chunks is not
    /// reported reclaimed, and its identity-like registration survives.
    #[test]
    fn a_live_non_arena_address_between_descending_chunks_is_not_reclaimed() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            // fill several chunks so that the dead run spans chunk boundaries (bump chunks double in size)
            let mut allocations = Vec::new();
            for _ in 0..40_000 {
                allocations.push(thaw_arena_alloc(512, 8) as usize);
            }
            let extents = chunk_extents();
            assert!(extents.len() > 1, "needs more than one chunk");
            let mut gap_addresses = Vec::new();
            for pair in extents.windows(2) {
                if pair[0].1 < pair[1].0 {
                    gap_addresses.push(pair[0].1 + (pair[1].0 - pair[0].1) / 2);
                }
            }
            assert!(!gap_addresses.is_empty(), "needs a gap between two chunks");
            thaw_arena_reset();
            for gap in gap_addresses {
                assert!(
                    !was_reclaimed(gap),
                    "gap address {gap:#x} reported reclaimed"
                );
            }
        })
        .join()
        .unwrap();
    }

    /// More than `PENDING_SCAN_LIMIT` pending records fold into the table before a lookup: the larger record must
    /// survive that path too.
    #[test]
    fn the_flush_path_keeps_the_larger_record_at_a_repeated_base() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let parent = thaw_arena_alloc(16, 8) as usize;
            let empty = thaw_arena_alloc(0, 8) as usize;
            assert_eq!(empty, parent);
            for _ in 0..PENDING_SCAN_LIMIT + 8 {
                thaw_arena_alloc(8, 8);
            }
            assert_eq!(
                locate_allocation(parent).map(|(_, record)| record.size),
                Some(16)
            );
            assert!(contains_allocation(parent + 15));
        })
        .join()
        .unwrap();
    }

    /// Random chains of live objects with zero-size allocations dropped in at random (often straight after a live
    /// object, so at its base): every live object keeps its bytes and its link across resets.
    #[test]
    fn random_zero_size_allocations_never_hide_live_objects() {
        std::thread::spawn(|| {
            thaw_arena_enable_tracing();
            let mut seed = 0x9E37_79B9_7F4A_7C15u64;
            let mut next = move |bound: u64| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed % bound
            };
            let slot: &'static mut usize = Box::leak(Box::new(0usize));
            let slot_address = slot as *mut usize;
            unsafe { thaw_arena_register_root(slot_address) };
            let mut chain: Vec<usize> = Vec::new();
            for round in 0..150 {
                for _ in 0..1 + next(6) {
                    let size = 16 + 8 * next(5) as usize;
                    let node = thaw_arena_alloc(size, 8) as usize;
                    unsafe {
                        (node as *mut usize).write(0);
                        (node as *mut usize).add(1).write(0xA000 + chain.len());
                    }
                    match chain.last() {
                        Some(&last) => unsafe { (last as *mut usize).write(node) },
                        None => unsafe { slot_address.write(node) },
                    }
                    chain.push(node);
                    for _ in 0..next(3) {
                        thaw_arena_alloc(0, 8);
                    }
                    for _ in 0..next(20) {
                        thaw_arena_alloc(1 + next(40) as usize, 8);
                    }
                }
                thaw_arena_reset();
                let mut at = unsafe { slot_address.read() };
                for (index, &expected) in chain.iter().enumerate() {
                    assert_eq!(at, expected, "round {round}: link {index}");
                    assert!(
                        !was_reclaimed(at),
                        "round {round}: live node {index} reclaimed"
                    );
                    assert_eq!(
                        unsafe { (at as *const usize).add(1).read() },
                        0xA000 + index
                    );
                    at = unsafe { (at as *const usize).read() };
                }
            }
        })
        .join()
        .unwrap();
    }
}

#[cfg(test)]
mod run_sweep_tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn next(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % bound
        }
    }

    /// One chain `root slot -> head -> ... ` that grows by one allocation per round (so survivors of earlier resets
    /// stay in the table while new ones come from the fresh log), next to thousands of dead allocations of mixed
    /// sizes (including zero-size ones that repeat a base). Live objects must keep their bytes across every reset
    /// and every dead one must be reclaimed. A closure and its captured environment are the same shape: an
    /// allocation holding the address of another one, reachable only through a root.
    fn exercise_rooted_chain(rounds: usize) {
        thaw_arena_enable_tracing();
        let slot: &'static mut usize = Box::leak(Box::new(0usize));
        let slot_address = slot as *mut usize;
        unsafe { thaw_arena_register_root(slot_address) };
        let mut chain: Vec<usize> = Vec::new();
        for round in 0..rounds {
            // live: a node = [next, round tag]
            let node = thaw_arena_alloc(16, 8) as usize;
            unsafe {
                (node as *mut usize).write(0);
                (node as *mut usize).add(1).write(0xC0DE_0000 + round);
            }
            match chain.last() {
                Some(&last) => unsafe { (last as *mut usize).write(node) },
                None => unsafe { slot_address.write(node) },
            }
            chain.push(node);
            // the first loop iteration is a zero-size allocation made directly after the live node: it repeats the
            // node's base and must not hide the node's record
            let mut dead = Vec::new();
            for i in 0..400 {
                let size = if i % 17 == 0 {
                    0
                } else {
                    1 + (i * 7 + round) % 90
                };
                let pointer = thaw_arena_alloc(size, if i % 5 == 0 { 16 } else { 8 }) as usize;
                if pointer != 0 && size >= 8 {
                    unsafe { (pointer as *mut usize).write(0xDEAD_0000 + i) };
                }
                dead.push(pointer);
            }
            thaw_arena_reset();
            let mut at = unsafe { slot_address.read() };
            for (index, &expected) in chain.iter().enumerate() {
                assert_eq!(
                    at, expected,
                    "round {round}: chain link {index} moved or was lost"
                );
                assert!(
                    !was_reclaimed(at),
                    "round {round}: live node {index} was reclaimed"
                );
                assert_eq!(
                    unsafe { (at as *const usize).add(1).read() },
                    0xC0DE_0000 + index,
                    "round {round}: node {index} bytes changed"
                );
                at = unsafe { (at as *const usize).read() };
            }
            for (i, pointer) in dead.iter().enumerate() {
                assert!(
                    // a zero-size allocation made right after a node shares its base
                    chain.contains(pointer) || was_reclaimed(*pointer),
                    "round {round}: dead allocation {i} at {pointer:#x} survived the reset"
                );
            }
        }
        assert_eq!(unsafe { thaw_arena_unregister_root(slot_address) }, 1);
    }

    #[test]
    fn rooted_objects_and_closures_survive_many_resets_and_dead_ones_are_reclaimed() {
        std::thread::spawn(|| exercise_rooted_chain(60))
            .join()
            .unwrap();
    }

    /// Each worker thread has its own arena, records and roots: concurrent chains do not disturb each other, and a
    /// result handed back to the spawning thread is still intact after the worker's resets.
    #[test]
    fn workers_keep_independent_arenas_across_resets_and_hand_results_back() {
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                std::thread::spawn(move || {
                    exercise_rooted_chain(30 + worker);
                    thaw_arena_enable_tracing();
                    let result = thaw_arena_alloc(8, 8) as usize;
                    unsafe { (result as *mut usize).write(0x600D + worker) };
                    thaw_arena_detach_thread();
                    result
                })
            })
            .collect();
        for (worker, handle) in workers.into_iter().enumerate() {
            let result = handle.join().unwrap();
            assert_eq!(unsafe { (result as *const usize).read() }, 0x600D + worker);
        }
    }

    /// Random pending logs (descending runs, repeated bases, zero-size records), old survivors and live sets: the
    /// run-based sweep and lookup must agree with the sorted reference on every one.
    // Two distant chunks must not end up in one run, whose extent would overlap every run between them.
    #[test]
    fn a_large_gap_starts_a_new_run() {
        let record = |base, serial| PendingAllocation {
            base,
            size: 8,
            serial,
        };
        let log = [
            record(0x4000_0000, 1),
            record(0x3fff_fff0, 2),
            record(0x1000, 3),
        ];
        assert_eq!(split_runs(&log).len(), 2);
    }

    #[test]
    fn run_based_sweep_matches_the_sorted_reference() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        for round in 0..3000 {
            let mut log = Vec::new();
            let mut serial = 0;
            let runs = 1 + rng.next(if round % 7 == 0 { 40 } else { 4 });
            for run in 0..runs {
                // chunks never overlap: every run gets its own address region
                let mut top = 0x10_0000 + run as usize * 0x2_0000 + 0x1_0000;
                for _ in 0..rng.next(30) {
                    let size = rng.next(48) as usize;
                    top = top
                        .saturating_sub(size.max(1) + rng.next(3) as usize * 8)
                        .max(0x1000);
                    serial += 1;
                    log.push(PendingAllocation {
                        base: top,
                        size: size.max(1),
                        serial,
                    });
                }
                if rng.next(4) == 0 {
                    if let Some(&last) = log.last() {
                        // the same base again, as a zero-size allocation does
                        serial += 1;
                        log.push(PendingAllocation {
                            base: last.base,
                            size: 1,
                            serial,
                        });
                    }
                }
            }
            let mut table = BTreeMap::new();
            for _ in 0..rng.next(6) {
                let base = 0x80_0000 + rng.next(64) as usize * 0x100;
                table.insert(
                    base,
                    AllocRecord {
                        size: 1 + rng.next(64) as usize,
                        generation: 0,
                        serial: 1000 + base as u64,
                    },
                );
            }
            let sorted = sorted_fresh(&log);
            let generation = 1;
            let index = FreshIndex::new(log.clone());
            for _ in 0..40 {
                let pointer = 0x800 + rng.next(0x90_0000) as usize;
                let found = index
                    .nearest(&table, generation, pointer)
                    .map(|(b, r)| (b, r.size, r.serial));
                let expected = nearest_allocation(&table, &sorted, generation, pointer)
                    .map(|(b, r)| (b, r.size, r.serial));
                assert_eq!(found, expected, "round {round} pointer {pointer:#x}");
            }
            let mut live: Vec<(usize, AllocRecord)> = Vec::new();
            for record in &sorted {
                if rng.next(4) == 0 {
                    live.push((record.base, record.into_record(generation)));
                }
            }
            for (&base, &record) in &table {
                if rng.next(3) == 0 && !live.iter().any(|(b, _)| *b == base) {
                    live.push((base, record));
                }
            }
            let mut live_starts: Vec<usize> = live.iter().map(|(b, _)| *b).collect();
            live_starts.sort_unstable();
            let (survivors, ranges) = sweep_by_runs(&table, &index, &mut live);
            let (expected_survivors, expected_ranges) =
                reference_sweep(&table, &sorted, &live_starts, generation);
            check_sweep_equivalence(&survivors, &ranges, &expected_survivors, &expected_ranges);
        }
    }

    #[test]
    fn only_small_heaps_grow_four_times() {
        let mb = 1 << 20;
        assert_eq!(next_reset_after(0), AUTO_RESET_FLOOR);
        assert_eq!(next_reset_after(5 * mb), 20 * mb);
        assert_eq!(next_reset_after(12 * mb), 32 * mb);
        assert_eq!(next_reset_after(100 * mb), 200 * mb);
    }
}
