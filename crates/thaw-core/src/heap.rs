//! A non-moving mark-sweep heap: small cells come from size-class blocks with free lists, large ones are allocated
//! singly. A cell is live when it is reachable from
//! - a cell with a handle count ([`Heap::retain`]: Rust code holding a value in its own heap),
//! - a word on the native stack between the collection and [`Heap::enter`] (scanned conservatively, since Rust and
//!   compiled code may keep a value anywhere there; a word that only looks like a pointer keeps its cell too).
//!
//! A value held anywhere else (a `Vec`, a `Box`) is invisible: such a holder must retain it.
//!
//! Nothing moves, so no write barrier and no stack maps are needed. Sticky-mark-bit generations, if large heaps
//! need them, would add a barrier where objects store a slot.

use std::alloc::{alloc_zeroed, dealloc, handle_alloc_error, Layout};
use std::collections::{BTreeMap, HashMap};
use std::ptr::NonNull;

use crate::value::Value;

/// What the heap needs to know about one kind of cell.
pub struct CellType {
    /// Report every value and cell the payload holds.
    pub trace: unsafe fn(payload: *mut u8, tracer: &mut Tracer),
    /// Release what the payload owns outside this heap. Must not touch other cells.
    pub finalize: Option<unsafe fn(payload: *mut u8)>,
}

#[repr(C, align(8))]
struct Header {
    kind: u8,
    state: u8,
    class: u8,
    /// A bit for the cell's owner; strings mark their atoms with it.
    flag: u8,
    handles: u32,
}

const FREE: u8 = 0;
const LIVE: u8 = 1;
const MARKED: u8 = 2;

const HEADER: usize = std::mem::size_of::<Header>();
const BLOCK: usize = 64 * 1024;
/// Cell sizes, header included.
const CLASSES: [usize; 12] = [16, 24, 32, 48, 64, 96, 128, 192, 256, 512, 1024, 2048];
const LARGE: u8 = u8::MAX;
const MIN_THRESHOLD: usize = 4 << 20;
const REGISTERS: usize = 1 << 17;

#[derive(Default)]
pub struct Tracer {
    todo: Vec<*mut Header>,
}

impl Tracer {
    pub fn value(&mut self, v: Value) {
        if let Some(p) = v.as_cell() {
            // SAFETY: a cell value points at the payload of a live cell of this heap.
            unsafe { self.cell(p) }
        }
    }

    /// # Safety
    /// `payload` is a pointer [`Heap::alloc`] returned for a cell that is still live.
    pub unsafe fn cell(&mut self, payload: *mut u8) {
        let h = payload.sub(HEADER).cast::<Header>();
        self.mark(h);
    }

    unsafe fn mark(&mut self, h: *mut Header) {
        if (*h).state == LIVE {
            (*h).state = MARKED;
            self.todo.push(h);
        }
    }
}

pub struct Heap {
    types: &'static [CellType],
    free: [Vec<NonNull<Header>>; CLASSES.len()],
    /// Base address of each block -> its size class.
    blocks: HashMap<usize, u8>,
    /// Header address -> total size.
    large: BTreeMap<usize, usize>,
    /// Highest stack address to scan; 0 outside `enter`.
    stack_base: usize,
    live_bytes: usize,
    since_gc: usize,
    threshold: usize,
    /// The interpreter's register file: the words below `top` are roots, treated like stack words.
    pub regs: Box<[Value]>,
    pub top: usize,
    /// Collect at every allocation (tests: a value the collector cannot see dies at once).
    pub stress: bool,
}

impl Heap {
    pub fn new(types: &'static [CellType]) -> Heap {
        Heap {
            types,
            free: Default::default(),
            blocks: HashMap::new(),
            large: BTreeMap::new(),
            stack_base: 0,
            live_bytes: 0,
            since_gc: 0,
            threshold: MIN_THRESHOLD,
            regs: vec![Value::UNDEFINED; REGISTERS].into_boxed_slice(),
            top: 0,
            stress: false,
        }
    }

    /// Run `f` with the stack of everything it calls treated as roots; `heap` finds the heap in `ctx`. Code that
    /// allocates runs inside.
    #[inline(never)]
    pub fn enter<C, R>(
        ctx: &mut C,
        heap: fn(&mut C) -> &mut Heap,
        f: impl FnOnce(&mut C) -> R,
    ) -> R {
        let anchor = 0usize;
        let outer = heap(ctx).stack_base;
        if outer == 0 {
            heap(ctx).stack_base = std::hint::black_box(&anchor) as *const usize as usize;
        }
        // a frame of its own: inlined here, `f`'s locals could sit above `anchor` and go unscanned
        #[inline(never)]
        fn below<C, R>(ctx: &mut C, f: impl FnOnce(&mut C) -> R) -> R {
            f(ctx)
        }
        let r = below(ctx, f);
        heap(ctx).stack_base = outer;
        r
    }

    /// Bytes held by cells that survived the last collection or were allocated since.
    pub fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    /// A zeroed cell of `kind` with `payload` bytes, 8-byte aligned. May collect first.
    pub fn alloc(&mut self, kind: u8, payload: usize) -> NonNull<u8> {
        debug_assert!((kind as usize) < self.types.len());
        if self.stress || self.since_gc >= self.threshold {
            self.collect();
        }
        let need = HEADER + payload;
        let (h, size, class) = match CLASSES.iter().position(|&c| c >= need) {
            Some(class) => {
                if self.free[class].is_empty() {
                    self.add_block(class);
                }
                let h = self.free[class].pop().expect("a new block has free cells");
                // SAFETY: a free cell of this class holds at least `need` bytes.
                unsafe { h.as_ptr().cast::<u8>().write_bytes(0, CLASSES[class]) };
                (h, CLASSES[class], class as u8)
            }
            None => {
                let layout = Self::large_layout(need);
                // SAFETY: the size is not zero.
                let p = unsafe { alloc_zeroed(layout) };
                let Some(h) = NonNull::new(p.cast::<Header>()) else {
                    handle_alloc_error(layout)
                };
                self.large.insert(p as usize, need);
                (h, need, LARGE)
            }
        };
        self.live_bytes += size;
        self.since_gc += size;
        // SAFETY: `h` is an exclusive, zeroed cell of `size` bytes.
        unsafe {
            h.as_ptr().write(Header {
                kind,
                state: LIVE,
                class,
                flag: 0,
                handles: 0,
            });
            NonNull::new_unchecked(h.as_ptr().cast::<u8>().add(HEADER))
        }
    }

    /// The kind a cell was allocated with.
    ///
    /// # Safety
    /// `payload` is a live cell of this heap.
    pub unsafe fn kind(payload: *mut u8) -> u8 {
        (*payload.sub(HEADER).cast::<Header>()).kind
    }

    /// # Safety
    /// `payload` is a live cell of this heap.
    pub unsafe fn flag(payload: *mut u8) -> bool {
        (*payload.sub(HEADER).cast::<Header>()).flag != 0
    }

    /// # Safety
    /// `payload` is a live cell of this heap.
    pub unsafe fn set_flag(payload: *mut u8) {
        (*payload.sub(HEADER).cast::<Header>()).flag = 1;
    }

    /// Keep a cell alive for a holder the collector does not scan.
    ///
    /// # Safety
    /// `payload` is a live cell of this heap.
    pub unsafe fn retain(payload: *mut u8) {
        let h = payload.sub(HEADER).cast::<Header>();
        (*h).handles = (*h).handles.checked_add(1).expect("handle count overflow");
    }

    /// Undo one [`Heap::retain`].
    ///
    /// # Safety
    /// `payload` is a live cell of this heap that was retained.
    pub unsafe fn release(payload: *mut u8) {
        let h = payload.sub(HEADER).cast::<Header>();
        debug_assert!((*h).handles > 0);
        (*h).handles -= 1;
    }

    fn large_layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).expect("cell size overflows")
    }

    fn block_layout() -> Layout {
        Layout::from_size_align(BLOCK, BLOCK).expect("constant layout")
    }

    fn add_block(&mut self, class: usize) {
        // SAFETY: the size is not zero.
        let p = unsafe { alloc_zeroed(Self::block_layout()) };
        if p.is_null() {
            handle_alloc_error(Self::block_layout());
        }
        self.blocks.insert(p as usize, class as u8);
        let size = CLASSES[class];
        for i in (0..BLOCK / size).rev() {
            // SAFETY: cell `i` lies inside the block; zeroed memory is a `FREE` header.
            self.free[class].push(unsafe { NonNull::new_unchecked(p.add(i * size).cast()) });
        }
    }

    /// The cell that `word` points into, if any (a pointer to the header or anywhere in the payload).
    fn find(&self, word: usize) -> Option<*mut Header> {
        let base = word & !(BLOCK - 1);
        if let Some(&class) = self.blocks.get(&base) {
            let size = CLASSES[class as usize];
            let i = (word - base) / size;
            return (i < BLOCK / size).then_some((base + i * size) as *mut Header);
        }
        let (&start, &size) = self.large.range(..=word).next_back()?;
        (word < start + size).then_some(start as *mut Header)
    }

    #[inline(never)]
    fn scan_stack(&self, tracer: &mut Tracer) {
        if self.stack_base == 0 {
            return;
        }
        // callee-saved registers may hold the only copy of a pointer: spill them into this frame
        let mut regs = [0usize; 12];
        spill(&mut regs);
        let regs = std::hint::black_box(&regs);
        let mut at = regs.as_ptr() as usize & !7;
        while at < self.stack_base {
            // SAFETY: `at` lies between this frame and `enter`'s frame on this thread's stack.
            let word = unsafe { std::ptr::read_volatile(at as *const usize) };
            if let Some(h) = self.find(word) {
                // SAFETY: `find` returns headers of cells in this heap.
                unsafe { tracer.mark(h) };
            }
            at += 8;
        }
    }

    pub fn collect(&mut self) {
        let mut tracer = Tracer::default();
        // handle-held cells
        self.each_cell(|h| unsafe {
            if (*h).state == LIVE && (*h).handles > 0 {
                tracer.mark(h);
            }
        });
        self.scan_stack(&mut tracer);
        for v in &self.regs[..self.top] {
            if let Some(h) = self.find(v.bits() as usize) {
                // SAFETY: `find` returns headers of cells in this heap.
                unsafe { tracer.mark(h) };
            }
        }
        while let Some(h) = tracer.todo.pop() {
            // SAFETY: marked cells are live, and `kind` indexes `types` (checked at allocation).
            unsafe {
                (self.types[(*h).kind as usize].trace)(h.cast::<u8>().add(HEADER), &mut tracer)
            };
        }
        self.sweep();
        self.since_gc = 0;
        self.threshold = (self.live_bytes * 2).max(MIN_THRESHOLD);
    }

    fn each_cell(&self, mut f: impl FnMut(*mut Header)) {
        for (&base, &class) in &self.blocks {
            let size = CLASSES[class as usize];
            for i in 0..BLOCK / size {
                f((base + i * size) as *mut Header);
            }
        }
        for &p in self.large.keys() {
            f(p as *mut Header);
        }
    }

    /// Free what was not marked, in one pass: a finalizer sees only its own cell.
    fn sweep(&mut self) {
        let mut live = 0;
        let types = self.types;
        // SAFETY: an unmarked live cell is unreachable; it is finalized once and then free.
        let finalize = |h: *mut Header| unsafe {
            if let Some(finalize) = types[(*h).kind as usize].finalize {
                finalize(h.cast::<u8>().add(HEADER));
            }
            (*h).state = FREE;
        };
        for (&base, &class) in &self.blocks {
            let size = CLASSES[class as usize];
            let free = &mut self.free[class as usize];
            for i in 0..BLOCK / size {
                let h = (base + i * size) as *mut Header;
                // SAFETY: cell `i` of a block of this class.
                match unsafe { (*h).state } {
                    MARKED => {
                        unsafe { (*h).state = LIVE };
                        live += size;
                    }
                    LIVE => {
                        finalize(h);
                        // SAFETY: a cell of a block is not null.
                        free.push(unsafe { NonNull::new_unchecked(h) });
                    }
                    _ => {}
                }
            }
        }
        self.large.retain(|&p, &mut size| {
            let h = p as *mut Header;
            // SAFETY: a listed large cell is allocated.
            if unsafe { (*h).state } == MARKED {
                unsafe { (*h).state = LIVE };
                return true;
            }
            finalize(h);
            // SAFETY: allocated with this layout, and unlisted now.
            unsafe { dealloc(h.cast(), Self::large_layout(size)) };
            false
        });
        self.live_bytes = live + self.large.values().sum::<usize>();
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        // finalize what is left, then return the memory
        self.stack_base = 0;
        let mut all = Vec::new();
        self.each_cell(|h| unsafe {
            if (*h).state != FREE {
                all.push(h);
            }
        });
        for h in all {
            // SAFETY: every listed cell is live and finalized exactly here.
            unsafe {
                if let Some(finalize) = self.types[(*h).kind as usize].finalize {
                    finalize(h.cast::<u8>().add(HEADER));
                }
            }
        }
        for (&p, &size) in &self.large {
            // SAFETY: allocated with this layout.
            unsafe { dealloc(p as *mut u8, Self::large_layout(size)) };
        }
        for &base in self.blocks.keys() {
            // SAFETY: allocated with the block layout.
            unsafe { dealloc(base as *mut u8, Self::block_layout()) };
        }
    }
}

#[inline(always)]
fn spill(out: &mut [usize; 12]) {
    // SAFETY: only copies registers into `out`.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::asm!(
            "mov [{o}], rbx", "mov [{o} + 8], rbp", "mov [{o} + 16], r12", "mov [{o} + 24], r13",
            "mov [{o} + 32], r14", "mov [{o} + 40], r15", "mov [{o} + 48], rsi", "mov [{o} + 56], rdi",
            o = in(reg) out.as_mut_ptr(),
            options(nostack, preserves_flags),
        );
    }
    // SAFETY: as above.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        std::arch::asm!(
            "stp x19, x20, [{o}]", "stp x21, x22, [{o}, #16]", "stp x23, x24, [{o}, #32]",
            "stp x25, x26, [{o}, #48]", "stp x27, x28, [{o}, #64]", "str x29, [{o}, #80]",
            o = in(reg) out.as_mut_ptr(),
            options(nostack, preserves_flags),
        );
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    compile_error!("conservative stack scanning needs a register spill for this target");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DROPPED: AtomicUsize = AtomicUsize::new(0);

    /// Kind 0: one value. Kind 1: opaque bytes with a counted finalizer.
    static TYPES: [CellType; 2] = [
        CellType {
            trace: |p, t| unsafe { t.value(*p.cast::<Value>()) },
            finalize: None,
        },
        CellType {
            trace: |_, _| {},
            finalize: Some(|_| {
                DROPPED.fetch_add(1, Ordering::SeqCst);
            }),
        },
    ];

    fn link(heap: &mut Heap, next: Value) -> *mut u8 {
        let p = heap.alloc(0, 8).as_ptr();
        unsafe { p.cast::<Value>().write(next) };
        p
    }

    // These run outside `enter`, so only handles are roots and what dies is exact.
    #[test]
    fn a_retained_cell_keeps_what_it_reaches_and_release_frees_it() {
        let mut heap = Heap::new(&TYPES);
        let tail = link(&mut heap, Value::number(1.5));
        let mid = link(&mut heap, Value::cell(tail));
        let head = link(&mut heap, Value::cell(mid));
        unsafe { Heap::retain(head) };
        link(&mut heap, Value::cell(head)); // garbage pointing into the live chain
        heap.collect();
        assert_eq!(heap.live_bytes(), 3 * 16);
        assert_eq!(unsafe { *tail.cast::<Value>() }.as_number(), Some(1.5));
        unsafe { Heap::release(head) };
        heap.collect();
        assert_eq!(heap.live_bytes(), 0);
        // the freed cells are used again, zeroed
        let again = heap.alloc(0, 8).as_ptr();
        assert_eq!(unsafe { *again.cast::<Value>() }, Value::EMPTY);
        assert_eq!(heap.blocks.len(), 1);
    }

    #[test]
    fn garbage_is_finalized_once_small_and_large() {
        let mut heap = Heap::new(&TYPES);
        let before = DROPPED.load(Ordering::SeqCst);
        heap.alloc(1, 40);
        let large = heap.alloc(1, 100_000).as_ptr();
        unsafe { large.add(99_999).write(7) };
        heap.collect();
        heap.collect();
        assert_eq!(DROPPED.load(Ordering::SeqCst), before + 2);
        assert_eq!(heap.live_bytes(), 0);
        heap.alloc(1, 40);
        drop(heap);
        assert_eq!(DROPPED.load(Ordering::SeqCst), before + 3);
    }

    #[test]
    fn a_cycle_is_collected() {
        let mut heap = Heap::new(&TYPES);
        let a = link(&mut heap, Value::NULL);
        let b = link(&mut heap, Value::cell(a));
        unsafe { a.cast::<Value>().write(Value::cell(b)) };
        heap.collect();
        assert_eq!(heap.live_bytes(), 0);
    }

    #[test]
    fn values_on_the_stack_survive_collection_at_every_allocation() {
        let mut heap = Heap::new(&TYPES);
        heap.stress = true;
        Heap::enter(
            &mut heap,
            |h| h,
            |heap| {
                let mut head = Value::NULL;
                for i in 0..500 {
                    let node = link(heap, head);
                    head = Value::cell(node);
                    // unrelated garbage that would reuse a wrongly freed node
                    let junk = link(heap, Value::int(-i));
                    std::hint::black_box(junk);
                }
                let mut length = 0;
                let mut at = head;
                while let Some(p) = at.as_cell() {
                    length += 1;
                    at = unsafe { *p.cast::<Value>() };
                }
                assert_eq!(length, 500);
                // a pointer into the middle of a cell keeps it too
                let big = heap.alloc(0, 100_000).as_ptr();
                let inside = std::hint::black_box(unsafe { big.add(50_000) });
                heap.collect();
                assert!(heap.live_bytes() >= 100_000);
                std::hint::black_box(inside);
            },
        );
    }
}
