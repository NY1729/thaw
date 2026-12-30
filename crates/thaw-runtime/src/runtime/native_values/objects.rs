// The pointer-keyed tables are const-initialised (no lazy-init check on each `with`) and hash with the cheap
// pointer hasher: their keys are addresses, and none of them is ever iterated in table order.
thread_local! {
    static OBJECT_STATES: RefCell<PtrMap<u8>> = const { RefCell::new(ptr_map()) };
    // ponytail: side-table keeps the native object ABI stable; use object headers if profiling
    // shows the pointer lookup matters.
    static OBJECT_ACCESSORS: RefCell<PtrMap<HashMap<String, [usize; 2]>>> =
        const { RefCell::new(ptr_map()) };
    // Descriptor attributes belong to the original native allocation, not a
    // transient Json/retired-engine projection. Three bits model writable,
    // enumerable, and configurable for a visible fixed data field.
    static OBJECT_PROPERTY_FLAGS: RefCell<PtrMap<HashMap<String, u8>>> =
        const { RefCell::new(ptr_map()) };
    // The full typed view is retained when a pointer is structurally narrowed.
    // Layout checks include fields by exact name/type, regardless of order. The closure is an arena child of its owner and runs only on the
    // first reference projection.
    static OBJECT_PROJECTORS: RefCell<PtrMap<(String, usize)>> =
        const { RefCell::new(ptr_map()) };
    // A thrown Error record's `() -> Json` describer, so a catch can read the
    // record without any retired-engine projection. Arena child of its owner like a
    // projector.
    static OBJECT_DESCRIBERS: RefCell<PtrMap<usize>> = const { RefCell::new(ptr_map()) };
    // A structural alias can enumerate fields in a different order from the
    // physical allocation. Record its original byte offsets at the first
    // type-erasure boundary, without copying or changing the object ABI.
    #[allow(clippy::type_complexity)]
    static OBJECT_FIELD_OFFSETS: RefCell<PtrMap<(String, HashMap<String, u64>)>> =
        const { RefCell::new(ptr_map()) };
    // The source HIR type carries class ancestry in the marker field name;
    // the compiled object stores only that field's Boolean value. Keep the
    // marker beside the allocation so an extracted method can validate the
    // actual receiver after function values flow through aliases/containers.
    // ManuallyDrop: no destructor means no lazy-registration accessor call on every `with` (the table's pages and maps
    // are leaked when the thread exits, like the thread's arena chunks).
    static OBJECT_CLASS_IDENTITIES: RefCell<std::mem::ManuallyDrop<IdentityTable>> =
        const { RefCell::new(std::mem::ManuallyDrop::new(IdentityTable::new())) };
}


/// `address -> class index` for plain class instances: one byte per 8-byte granule in lazily allocated 32 KiB pages,
/// so recording an identity is a load and a store, a lookup the same, and a reset clears the reclaimed ranges with a
/// memset instead of visiting entries. Misaligned addresses and class indexes of 255 and above use `wide`.
struct ShadowMap {
    pages: PtrMap<Box<[std::cell::Cell<u8>; SHADOW_SLOTS]>>,
    /// the page last touched: (page key + 1, pointer to its slots); 0 = none. Pages are boxed, so it stays valid
    /// until a page is dropped, which resets it.
    last: Cell<(usize, *const std::cell::Cell<u8>)>,
    wide: PtrMap<u32>,
}

const SHADOW_PAGE_SHIFT: usize = 15;
const SHADOW_SLOTS: usize = 1 << (SHADOW_PAGE_SHIFT - 3);
/// more pages than this are dropped (not just zeroed) by `clear`
const SHADOW_KEEP_PAGES: usize = 1024;

impl ShadowMap {
    const fn new() -> Self {
        Self { pages: ptr_map(), last: Cell::new((0, std::ptr::null())), wide: ptr_map() }
    }

    fn page(&self, address: usize) -> Option<*const std::cell::Cell<u8>> {
        let key = address >> SHADOW_PAGE_SHIFT;
        let (last_key, last) = self.last.get();
        if last_key == key + 1 {
            return Some(last);
        }
        let page = self.pages.get(&key)?.as_ptr();
        self.last.set((key + 1, page));
        Some(page)
    }

    fn slot(address: usize) -> usize {
        (address >> 3) & (SHADOW_SLOTS - 1)
    }

    fn get(&self, address: usize) -> Option<u32> {
        if address & 7 == 0 {
            let value = self.page(address).map_or(0, |page| unsafe { (*page.add(Self::slot(address))).get() });
            if value != 0 && value != u8::MAX {
                return Some(u32::from(value) - 1);
            }
            if value == 0 && self.wide.is_empty() {
                return None;
            }
        }
        self.wide.get(&address).copied()
    }

    fn insert(&mut self, address: usize, class: u32) {
        if address & 7 != 0 || class >= u32::from(u8::MAX) - 1 {
            self.remove(address);
            self.wide.insert(address, class);
            return;
        }
        if !self.wide.is_empty() {
            self.wide.remove(&address);
        }
        let key = address >> SHADOW_PAGE_SHIFT;
        let page = match self.page(address) {
            Some(page) => page,
            None => {
                let page: Box<[std::cell::Cell<u8>; SHADOW_SLOTS]> = Box::new([const { std::cell::Cell::new(0) }; SHADOW_SLOTS]);
                let pointer = page.as_ptr();
                self.pages.insert(key, page);
                self.last.set((key + 1, pointer));
                pointer
            }
        };
        unsafe { (*page.add(Self::slot(address))).set(class as u8 + 1) };
    }

    /// `insert` for an object that has no class yet, in one page lookup: `Some(true)` when the slot was free or already
    /// holds `class`, `Some(false)` when it holds another class, `None` when this address or class needs the general
    /// path (misaligned, a wide class, or a non-empty wide map that might hold the address).
    fn set_if_free(&mut self, address: usize, class: u32) -> Option<bool> {
        if address & 7 != 0 || class >= u32::from(u8::MAX) - 1 || !self.wide.is_empty() {
            return None;
        }
        let page = match self.page(address) {
            Some(page) => page,
            None => {
                let key = address >> SHADOW_PAGE_SHIFT;
                let page: Box<[std::cell::Cell<u8>; SHADOW_SLOTS]> = Box::new([const { std::cell::Cell::new(0) }; SHADOW_SLOTS]);
                let pointer = page.as_ptr();
                self.pages.insert(key, page);
                self.last.set((key + 1, pointer));
                pointer
            }
        };
        let cell = unsafe { &*page.add(Self::slot(address)) };
        match cell.get() {
            0 => {
                cell.set(class as u8 + 1);
                Some(true)
            }
            held => Some(u32::from(held) == class + 1),
        }
    }

    fn remove(&mut self, address: usize) -> Option<u32> {
        let previous = self.get(address)?;
        if address & 7 == 0 {
            if let Some(page) = self.page(address) {
                let cell = unsafe { &*page.add(Self::slot(address)) };
                if cell.get() != 0 && cell.get() != u8::MAX {
                    cell.set(0);
                    return Some(previous);
                }
            }
        }
        self.wide.remove(&address);
        Some(previous)
    }

    fn clear(&mut self) {
        self.wide.clear();
        if self.pages.len() > SHADOW_KEEP_PAGES {
            self.pages.clear();
            self.last.set((0, std::ptr::null()));
        } else {
            for page in self.pages.values() {
                page.iter().for_each(|cell| cell.set(0));
            }
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&usize) -> bool) {
        self.wide.retain(|pointer, _| keep(pointer));
        for (key, page) in &self.pages {
            for (index, cell) in page.iter().enumerate() {
                if cell.get() != 0 && !keep(&((key << SHADOW_PAGE_SHIFT) | (index << 3))) {
                    cell.set(0);
                }
            }
        }
    }

    fn prune_reclaimed(&mut self) {
        self.wide.retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer));
        let pages = &self.pages;
        thaw_arena::for_each_reclaimed(|start, end| {
            let clear = |key: usize, page: &[std::cell::Cell<u8>; SHADOW_SLOTS]| {
                let base = key << SHADOW_PAGE_SHIFT;
                let (lo, hi) = (start.max(base), end.min(base + (1 << SHADOW_PAGE_SHIFT)));
                if lo < hi {
                    page[(lo - base) >> 3..(hi - base + 7) >> 3].iter().for_each(|cell| cell.set(0));
                }
            };
            if end <= start {
                return;
            }
            let (first, last) = (start >> SHADOW_PAGE_SHIFT, (end - 1) >> SHADOW_PAGE_SHIFT);
            if last - first < pages.len() {
                // few pages in the range: look each up
                (first..=last).for_each(|key| if let Some(page) = pages.get(&key) { clear(key, page) });
            } else {
                // a range wider than the page set (reclaimed ranges can span address gaps): visit the pages
                pages.iter().filter(|(&key, _)| key >= first && key <= last).for_each(|(&key, page)| clear(key, page));
            }
        });
    }
}

/// Withdraws the published shadow-page cursor (see `SHADOW_CURSOR`).
#[inline]
fn invalidate_shadow_cursor() {
    SHADOW_CURSOR.with(|cursor| cursor.set((0, std::ptr::null())));
}

#[cfg(test)]
thread_local! {
    /// Test switch: take the table path only, for the differential test of the cursor fast path.
    static CURSOR_OFF: Cell<bool> = const { Cell::new(false) };
}

/// The per-object class metadata. Almost every entry is a plain class instance whose metadata is exactly its
/// class's (ancestry + the class's one-marker set), so those live in `compact` as a 16-byte `address -> class`
/// bucket pointing at one shared metadata record per class. An object that needs anything else (a deleted
/// field, an own-key order, a second marker, a revealed marker) is promoted to `full` on its first mutation.
struct IdentityTable {
    full: PtrMap<ObjectClassMetadata>,
    compact: ShadowMap,
    classes: Vec<ObjectClassMetadata>,
    /// Per class: answers of `has_identity` for the names asked so far (a class's ancestry never changes, and `classes`
    /// only grows, so an answer cannot go stale). Keyed by the name's bytes, never its address.
    memos: Vec<std::cell::RefCell<NameMemo>>,
    /// Per class: answers for program-constant names, keyed by the name's address (see `has_identity_static`).
    addr_memos: Vec<AddrMemo>,
    by_marker: PtrMap<u32>,
}

/// A few (name address, answer) pairs, replaced round-robin: a plain `Cell` read for the common repeated query.
#[derive(Default)]
struct AddrMemo {
    slots: [Cell<(usize, bool)>; 4],
    next: Cell<u8>,
}

impl AddrMemo {
    fn get(&self, address: usize) -> Option<bool> {
        self.slots.iter().map(Cell::get).find(|(known, _)| *known == address).map(|(_, answer)| answer)
    }

    fn put(&self, address: usize, answer: bool) {
        let at = usize::from(self.next.get()) & 3;
        self.slots[at].set((address, answer));
        self.next.set(((at + 1) & 3) as u8);
    }
}

impl IdentityTable {
    const fn new() -> Self {
        Self { full: ptr_map(), compact: ShadowMap::new(), classes: Vec::new(), memos: Vec::new(), addr_memos: Vec::new(), by_marker: ptr_map() }
    }

    /// The shared class record of `parts` (registered once per distinct marker, by the caller's cache).
    fn register_class(&mut self, parts: &IdentityParts) -> u32 {
        // markers are interned: one record per marker allocation
        let key = std::rc::Rc::as_ptr(&parts.marker).cast::<u8>() as usize;
        if let Some(&known) = self.by_marker.get(&key) {
            return known;
        }
        let index = self.classes.len() as u32;
        self.memos.push(std::cell::RefCell::new(NameMemo::default()));
        self.addr_memos.push(AddrMemo::default());
        self.by_marker.insert(key, index);
        self.classes.push(ObjectClassMetadata {
            ancestry: Some(parts.ancestry.clone()),
            hidden_markers: MarkerSet(Some(parts.single.clone())),
            ..ObjectClassMetadata::default()
        });
        index
    }

    /// Whether `object`'s ancestry names `expected` (`thaw_object_has_class_identity`). A plain class instance answers
    /// from its class's name memo; an object with its own record scans that record's ancestry.
    fn has_identity(&self, object: usize, expected: &[u8]) -> bool {
        if !self.full.is_empty() {
            if let Some(metadata) = self.full.get(&object) {
                return ancestry_names(metadata, expected);
            }
        }
        let Some(class) = self.compact.get(object) else { return false };
        let mut memo = self.memos[class as usize].borrow_mut();
        if let Some(answer) = memo.get(expected) {
            return answer;
        }
        let answer = ancestry_names(&self.classes[class as usize], expected);
        memo.put(expected, answer);
        answer
    }

    /// `has_identity` for a program-constant name already answered for this object's class: `Some(answer)`, or
    /// `None` when the full path must run (the object has its own record, or the name is new to the class).
    #[inline]
    fn has_identity_known(&self, object: usize, name_address: usize) -> Option<bool> {
        if !self.full.is_empty() && self.full.contains_key(&object) {
            return None;
        }
        match self.compact.get(object) {
            None => Some(false),
            Some(class) => self.addr_memos[class as usize].get(name_address),
        }
    }

    /// Records the answer for `object`'s class (a plain class instance only; an object with its own record varies).
    fn remember_identity(&self, object: usize, name_address: usize, answer: bool) {
        if self.full.is_empty() || !self.full.contains_key(&object) {
            if let Some(class) = self.compact.get(object) {
                self.addr_memos[class as usize].put(name_address, answer);
            }
        }
    }

    /// The metadata of `object`: its own record, or the shared record of its class. Read-only.
    fn get(&self, object: &usize) -> Option<&ObjectClassMetadata> {
        if !self.full.is_empty() {
            if let Some(metadata) = self.full.get(object) {
                return Some(metadata);
            }
        }
        self.compact.get(*object).map(|class| &self.classes[class as usize])
    }

    #[cfg(test)]
    fn contains_key(&self, object: &usize) -> bool {
        self.full.contains_key(object) || self.compact.get(*object).is_some()
    }

    /// The object's own record when it has one; a compact entry is not promoted (callers that mutate only
    /// state a compact entry cannot hold, or that checked for the need first).
    fn get_mut(&mut self, object: &usize) -> Option<&mut ObjectClassMetadata> {
        self.full.get_mut(object)
    }

    /// The object's own record, created (or promoted from its compact class entry) when missing.
    fn entry_mut(&mut self, object: usize) -> &mut ObjectClassMetadata {
        invalidate_shadow_cursor();
        if let Some(class) = self.compact.remove(object) {
            let promoted = self.classes[class as usize].clone();
            return self.full.entry(object).or_insert(promoted);
        }
        self.full.entry(object).or_default()
    }

    /// `thaw_object_set_class_identity`: the plain case (a fresh object, or the same class again) stays compact.
    /// The plain-instance fast path of `set_identity`: true when `object` had no record and now holds `class` (or
    /// already held it); false leaves everything untouched for the full path.
    fn set_compact_if_free(&mut self, object: usize, class: u32) -> bool {
        let set = (self.full.is_empty() || !self.full.contains_key(&object)) && self.compact.set_if_free(object, class) == Some(true);
        if set && self.full.is_empty() && self.compact.wide.is_empty() {
            SHADOW_CURSOR.with(|cursor| cursor.set(self.compact.last.get()));
        }
        set
    }

    fn set_identity(&mut self, object: usize, class: u32, parts: &IdentityParts) {
        invalidate_shadow_cursor();
        if self.full.is_empty() || !self.full.contains_key(&object) {
            match self.compact.set_if_free(object, class) {
                Some(true) => return,
                // another class holds it: promoted below
                Some(false) => {}
                None => match self.compact.get(object) {
                    None => {
                        self.compact.insert(object, class);
                        return;
                    }
                    Some(existing) if existing == class => return,
                    Some(_) => {}
                },
            }
        }
        let metadata = self.entry_mut(object);
        metadata.ancestry = Some(parts.ancestry.clone());
        metadata.hidden_markers.insert_shared(&parts.marker, parts.single.clone());
        if let Some(order) = metadata.own_key_order.as_mut() {
            order.retain(|name| **name != *parts.marker);
        }
    }

    /// `thaw_object_copy_class_identity` of a plain class instance: the target joins the class.
    fn copy_compact(&mut self, source: usize, target: usize) -> bool {
        invalidate_shadow_cursor();
        if self.full.contains_key(&source) || self.full.contains_key(&target) || self.compact.get(target).is_some() {
            return false;
        }
        let Some(class) = self.compact.get(source) else { return false };
        self.compact.insert(target, class);
        true
    }

    fn clear(&mut self) {
        invalidate_shadow_cursor();
        self.full.clear();
        self.compact.clear();
    }

    fn retain(&mut self, mut keep: impl FnMut(&usize) -> bool) {
        invalidate_shadow_cursor();
        self.full.retain(|pointer, _| keep(pointer));
        self.compact.retain(|pointer| keep(pointer));
    }

    /// Forgets every entry the last arena reset reclaimed.
    fn prune_reclaimed(&mut self) {
        invalidate_shadow_cursor();
        self.full.retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer));
        self.compact.prune_reclaimed();
    }
}

fn ancestry_names(metadata: &ObjectClassMetadata, expected: &[u8]) -> bool {
    metadata
        .ancestry
        .as_deref()
        .is_some_and(|identities| identities.as_bytes().split(|byte| *byte == 0x1f).any(|name| name == expected))
}

/// A handful of (name, answer) pairs, replaced round-robin.
#[derive(Default)]
struct NameMemo {
    entries: Vec<(Box<[u8]>, bool)>,
    next: usize,
}

const NAME_MEMO_MAX: usize = 8;

impl NameMemo {
    fn get(&self, name: &[u8]) -> Option<bool> {
        self.entries.iter().find(|(known, _)| **known == *name).map(|(_, answer)| *answer)
    }

    fn put(&mut self, name: &[u8], answer: bool) {
        let entry = (name.to_vec().into_boxed_slice(), answer);
        if self.entries.len() < NAME_MEMO_MAX {
            self.entries.push(entry);
        } else {
            self.entries[self.next] = entry;
            self.next = (self.next + 1) % NAME_MEMO_MAX;
        }
    }
}

#[derive(Default, Clone)]
struct ObjectClassMetadata {
    ancestry: Option<std::rc::Rc<str>>,
    hidden_markers: MarkerSet,
    // None keeps the static field-order fallback for ordinary fixed objects.
    // A copied object's physical slots can precede their actual creation.
    #[allow(clippy::box_collection)]
    own_key_order: Option<Box<Vec<String>>>,
    /// Optional fields deleted and then written again, in re-add order: they rank after every other key.
    readded: Vec<String>,
}

thread_local! {
    /// Set once any optional field is deleted; until then the per-field visibility queries return at once.
    static ANY_FIELD_DELETED: Cell<bool> = const { Cell::new(false) };
}

/// `delete object.field` of an optional field of a fixed-layout object: the field becomes absent (hidden from every
/// key query, `in` and `hasOwnProperty`) until it is written again. Returns false (nothing changes) when the object
/// is sealed or frozen, so the caller reports the failed delete.
///
/// # Safety
/// `key` must point to a live native string; `object` is only an identity.
#[no_mangle]
pub unsafe extern "C" fn thaw_object_delete_field(object: *const u8, key: *const c_char) -> bool {
    if object.is_null() || key.is_null() {
        return false;
    }
    let Ok(key) = thaw_arena::NativeStr::from_ptr(key).to_str() else {
        return false;
    };
    if thaw_object_state(object, 1) {
        return false;
    }
    register_identity_hook();
    mark_meta_used();
    ANY_FIELD_DELETED.set(true);
    thaw_arena::bump_object_epoch();
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let mut stored = stored.borrow_mut();
        let metadata = stored.entry_mut(object as usize);
        metadata.hidden_markers.insert(intern(key));
        metadata.readded.retain(|name| name != key);
        if let Some(order) = metadata.own_key_order.as_mut() {
            order.retain(|name| name != key);
        }
    });
    true
}

/// Whether `key` of `object` was deleted (and not written since).
///
/// # Safety
/// `key` must point to a live native string; `object` is only an identity.
#[no_mangle]
pub unsafe extern "C" fn thaw_object_field_deleted(object: *const u8, key: *const c_char) -> bool {
    if !ANY_FIELD_DELETED.get() || object.is_null() || key.is_null() {
        return false;
    }
    let Ok(key) = thaw_arena::NativeStr::from_ptr(key).to_str() else {
        return false;
    };
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        stored
            .borrow()
            .get(&(object as usize))
            .is_some_and(|metadata| metadata.hidden_markers.contains(key))
    })
}

/// A write to an optional field: a deleted field becomes present again and ranks after every other key.
///
/// # Safety
/// `key` must point to a live native string; `object` is only an identity.
#[no_mangle]
pub unsafe extern "C" fn thaw_object_field_restore(object: *const u8, key: *const c_char) {
    if !ANY_FIELD_DELETED.get() || object.is_null() || key.is_null() {
        return;
    }
    let Ok(key) = thaw_arena::NativeStr::from_ptr(key).to_str() else {
        return;
    };
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let mut stored = stored.borrow_mut();
        // only an object that hides `key` changes (a compact class entry hides just its own marker)
        if stored.get(&(object as usize)).is_some_and(|metadata| metadata.hidden_markers.contains(key)) {
            let metadata = stored.entry_mut(object as usize);
            if metadata.hidden_markers.remove(key) {
                thaw_arena::bump_object_epoch();
                metadata.readded.push(key.to_owned());
                if let Some(order) = metadata.own_key_order.as_mut() {
                    order.push(key.to_owned());
                }
            }
        }
    });
}

/// Hidden compiler marker names of one object. Every instance of a class holds the same one-marker
/// set, so the set is a shared refcounted slice (copy-on-write) rather than a per-object allocation.
#[derive(Clone, Default)]
struct MarkerSet(Option<std::rc::Rc<Vec<std::rc::Rc<str>>>>);

impl MarkerSet {
    fn contains(&self, marker: &str) -> bool {
        self.0.as_ref().is_some_and(|known| known.iter().any(|known| &**known == marker))
    }
    /// `insert` when the caller already holds the shared one-marker set of `marker`.
    fn insert_shared(&mut self, marker: &std::rc::Rc<str>, single: std::rc::Rc<Vec<std::rc::Rc<str>>>) {
        if self.contains(marker) {
            return;
        }
        match &mut self.0 {
            Some(known) => std::rc::Rc::make_mut(known).push(marker.clone()),
            None => self.0 = Some(single),
        }
    }
    fn insert(&mut self, marker: std::rc::Rc<str>) {
        if self.contains(&marker) {
            return;
        }
        match &mut self.0 {
            Some(known) => std::rc::Rc::make_mut(known).push(marker),
            None => self.0 = Some(single_marker_set(marker)),
        }
    }
    fn remove(&mut self, marker: &str) -> bool {
        if !self.contains(marker) {
            return false;
        }
        if let Some(known) = &mut self.0 {
            std::rc::Rc::make_mut(known).retain(|known| &**known != marker);
        }
        true
    }
    fn extend(&mut self, markers: MarkerSet) {
        for marker in markers.0.iter().flat_map(|known| known.iter()) {
            self.insert(marker.clone());
        }
    }
}

type MarkerSetCache = HashMap<
    std::rc::Rc<str>,
    std::rc::Rc<Vec<std::rc::Rc<str>>>,
    std::hash::BuildHasherDefault<PtrHasher>,
>;

/// The shared `{marker}` set of a class (one allocation per distinct marker).
fn single_marker_set(marker: std::rc::Rc<str>) -> std::rc::Rc<Vec<std::rc::Rc<str>>> {
    SINGLE_MARKER_SETS.with(|sets| {
        sets.borrow_mut().entry(marker.clone()).or_insert_with(|| std::rc::Rc::new(vec![marker])).clone()
    })
}

/// Pointer-keyed hasher: object addresses are already well spread, SipHash is the cost.
#[derive(Default)]
struct PtrHasher(u64);

impl std::hash::Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_usize(&mut self, value: usize) {
        self.0 = (value as u64 >> 3).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type PtrMap<V> = HashMap<usize, V, std::hash::BuildHasherDefault<PtrHasher>>;

const fn ptr_map<V>() -> PtrMap<V> {
    HashMap::with_hasher(std::hash::BuildHasherDefault::new())
}

thread_local! {
    // marker/ancestry texts are short: the byte-wise hasher beats SipHash on every object creation
    static INTERNED: RefCell<std::collections::HashSet<std::rc::Rc<str>, std::hash::BuildHasherDefault<PtrHasher>>> =
        const { RefCell::new(std::collections::HashSet::with_hasher(std::hash::BuildHasherDefault::new())) };
    static SINGLE_MARKER_SETS: RefCell<MarkerSetCache> =
        const { RefCell::new(HashMap::with_hasher(std::hash::BuildHasherDefault::new())) };
}

/// One shared allocation per distinct marker/ancestry text.
fn intern(text: &str) -> std::rc::Rc<str> {
    INTERNED.with(|set| {
        let mut set = set.borrow_mut();
        if let Some(known) = set.get(text) {
            return known.clone();
        }
        let known: std::rc::Rc<str> = text.into();
        set.insert(known.clone());
        known
    })
}

/// Non-zero once any thread has recorded an accessor, descriptor flag, integrity state or deleted field. Generated
/// code owns a one-byte slot (initially 1, i.e. "check") registered through `thaw_object_meta_register`, reads it
/// (acquire) and skips the per-field `thaw_object_accessor` / `thaw_object_property_flags` calls while it is 0. The
/// state is monotonic and process-wide, so it is a superset of every thread's tables; the writer sets it (seq_cst)
/// before the first entry exists, so an object handed to another thread after that never sees a stale 0. A program
/// that never registers a slot keeps 1 and simply makes every call.
static META_USED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static META_SLOT: std::sync::atomic::AtomicPtr<std::sync::atomic::AtomicU8> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// # Safety
/// `slot` must point to a one-byte slot that lives for the whole process.
#[no_mangle]
pub unsafe extern "C" fn thaw_object_meta_register(slot: *mut u8) {
    use std::sync::atomic::Ordering::SeqCst;
    let slot = slot.cast::<std::sync::atomic::AtomicU8>();
    META_SLOT.store(slot, SeqCst);
    // a concurrent `mark_meta_used` either sees the slot above or is seen by this load
    (*slot).store(META_USED.load(SeqCst), SeqCst);
}

fn mark_meta_used() {
    use std::sync::atomic::Ordering::SeqCst;
    META_USED.store(1, SeqCst);
    let slot = META_SLOT.load(SeqCst);
    if !slot.is_null() {
        unsafe { (*slot).store(1, SeqCst) };
    }
}

const NON_EXTENSIBLE: u8 = 1;
const SEALED: u8 = 2;
const FROZEN: u8 = 4;
const PROPERTY_WRITABLE: u8 = 1;
const PROPERTY_ENUMERABLE: u8 = 2;
const PROPERTY_CONFIGURABLE: u8 = 4;
const PROPERTY_DEFAULT: u8 = PROPERTY_WRITABLE | PROPERTY_ENUMERABLE | PROPERTY_CONFIGURABLE;
/// Reported by `thaw_object_property_flags` for a declared field an `any` alias deleted (`delete p.name`).
const PROPERTY_ABSENT: u8 = 8;
/// A request to `thaw_object_{can_,}set_property_flags` that deletes the field (the alias `delete`).
const PROPERTY_DELETE_REQUEST: u8 = 8;
/// A request that makes a deleted field present again (a write through the alias); it ranks last.
const PROPERTY_RESTORE_REQUEST: u8 = 16;

fn object_field_absent(object: *const u8, property: &str) -> bool {
    ANY_FIELD_DELETED.get()
        && OBJECT_CLASS_IDENTITIES.with(|stored| {
            stored.borrow().get(&(object as usize)).is_some_and(|metadata| metadata.hidden_markers.contains(property))
        })
}

fn object_can_set_property_flags(object: *const u8, property: &str, requested: u8) -> bool {
    if object.is_null() {
        return false;
    }
    if requested == PROPERTY_RESTORE_REQUEST {
        return true;
    }
    if requested == PROPERTY_DELETE_REQUEST {
        return object_property_flags(object, property) & PROPERTY_CONFIGURABLE != 0;
    }
    if requested & !PROPERTY_DEFAULT != 0 {
        return false;
    }
    let current = object_property_flags(object, property);
    let configurable = current & PROPERTY_CONFIGURABLE != 0;
    configurable || !(requested & PROPERTY_CONFIGURABLE != 0
        || (requested ^ current) & PROPERTY_ENUMERABLE != 0
        || (current & PROPERTY_WRITABLE == 0 && requested & PROPERTY_WRITABLE != 0))
}

/// True while no descriptor flag or integrity state was ever recorded, i.e. every field has the
/// default flags. Plain field writes ask this on every store, so it must stay two `is_empty` probes.
fn object_flag_tables_empty() -> bool {
    OBJECT_PROPERTY_FLAGS.with(|stored| stored.borrow().is_empty())
        && OBJECT_STATES.with(|states| states.borrow().is_empty())
}

/// Effective descriptor flags for one physically present native data field.
/// A zero result is a valid fully restricted property; callers establish
/// existence from the allocation's trusted field layout before querying.
fn object_property_flags(object: *const u8, property: &str) -> u8 {
    let absent = if object_field_absent(object, property) { PROPERTY_ABSENT } else { 0 };
    absent | object_present_property_flags(object, property)
}

fn object_present_property_flags(object: *const u8, property: &str) -> u8 {
    if object_flag_tables_empty() { return PROPERTY_DEFAULT; }
    let mut flags = OBJECT_PROPERTY_FLAGS.with(|stored| stored.borrow()
        .get(&(object as usize)).and_then(|fields| fields.get(property)).copied()
        .unwrap_or(PROPERTY_DEFAULT));
    let state = OBJECT_STATES.with(|states| states.borrow()
        .get(&(object as usize)).copied().unwrap_or_default());
    if state & SEALED != 0 { flags &= !PROPERTY_CONFIGURABLE; }
    if state & FROZEN != 0 { flags &= !PROPERTY_WRITABLE; }
    flags
}

#[no_mangle]
/// # Safety
/// `property` points to a live native string; `object` is an opaque identity.
pub unsafe extern "C" fn thaw_object_property_flags(object: *const u8, property: *const c_char) -> u8 {
    if object.is_null() || property.is_null() { return 0; }
    if object_flag_tables_empty() && !ANY_FIELD_DELETED.get() { return PROPERTY_DEFAULT; }
    let Ok(property) = thaw_arena::NativeStr::from_ptr(property).to_str() else { return 0; };
    object_property_flags(object, property)
}

/// Records a successful descriptor update on the original native object.
/// The caller must first verify that the property is a visible physical
/// field, and must apply the corresponding JS target descriptor only when
/// this transition is allowed.
#[no_mangle]
/// # Safety
/// `property` points to a live native string; `object` is an opaque identity.
pub unsafe extern "C" fn thaw_object_set_property_flags(
    object: *const u8, property: *const c_char, requested: u8,
) -> bool {
    if property.is_null() { return false; }
    let property_ptr = property;
    let Ok(property) = thaw_arena::NativeStr::from_ptr(property).to_str() else { return false; };
    if !object_can_set_property_flags(object, property, requested) { return false; }
    if requested == PROPERTY_DELETE_REQUEST {
        return thaw_object_delete_field(object, property_ptr);
    }
    if requested == PROPERTY_RESTORE_REQUEST {
        thaw_object_field_restore(object, property_ptr);
        return true;
    }
    register_identity_hook();
    mark_meta_used();
    thaw_arena::bump_object_epoch();
    OBJECT_PROPERTY_FLAGS.with(|stored| {
        stored.borrow_mut().entry(object as usize).or_default()
            .insert(property.to_owned(), requested);
    });
    true
}

#[no_mangle]
/// Checks a descriptor transition before its value is written. The matching
/// setter rechecks the same owner state when the write has completed.
///
/// # Safety
/// `property` points to a live native string; `object` is an opaque identity.
pub unsafe extern "C" fn thaw_object_can_set_property_flags(
    object: *const u8, property: *const c_char, requested: u8,
) -> bool {
    if property.is_null() { return false; }
    let Ok(property) = thaw_arena::NativeStr::from_ptr(property).to_str() else { return false; };
    object_can_set_property_flags(object, property, requested)
}

/// A dynamic JSON object's last shared handle has been dropped.
#[no_mangle]
pub extern "C" fn thaw_object_clear_state(object: *const u8) {
    thaw_arena::bump_object_epoch();
    let _ = OBJECT_STATES.try_with(|states| {
        states.borrow_mut().remove(&(object as usize));
    });
}

#[no_mangle]
/// # Safety
/// `marker` must be a valid NUL-terminated class identity field name.
/// `object` is an arena-owned native object identity and is not dereferenced.
pub unsafe extern "C" fn thaw_object_set_class_identity(
    object: *const u8,
    marker: *const c_char,
) -> bool {
    if object.is_null() || marker.is_null() {
        return false;
    }
    let registered = with_identity(marker, |parts, class| {
        register_identity_hook();
        OBJECT_CLASS_IDENTITIES
            .with(|stored| stored.borrow_mut().set_identity(object as usize, class, parts));
    });
    registered.is_some()
}

thread_local! {
    /// Direct-mapped by marker address: the parts and class of a class constructor's constant marker.
    /// Whether `prune_object_states` is already in this thread's metadata reset hooks (the arena never removes one).
    /// The (marker address, class index) of the last constant marker registered: a loop building one class hits it
    /// with a single `Cell` read instead of probing `STATIC_MARKERS`.
    static LAST_MARKER: Cell<(usize, u32)> = const { Cell::new((0, 0)) };
    /// The identity table's last shadow page (page key + 1, pointer to its slots), published for the constructor fast
    /// path only while the table is *plain*: no object has its own record (`full` empty) and no address or class needs
    /// the `wide` map. Every `IdentityTable` method that can end that (or drop a page) clears it first, so a non-null
    /// cursor always names a live page of a plain table. No destructor, so the fast path costs one `fs`-relative load.
    static SHADOW_CURSOR: Cell<(usize, *const Cell<u8>)> = const { Cell::new((0, std::ptr::null())) };
    static PRUNE_HOOK_REGISTERED: Cell<bool> = const { Cell::new(false) };
    static STATIC_MARKERS: RefCell<[Option<(usize, IdentityParts, u32)>; 32]> = const { RefCell::new([const { None }; 32]) };
}

/// Frees the thread's identity table when the thread exits.
struct IdentityTeardown;

thread_local! {
    static IDENTITY_TEARDOWN: IdentityTeardown = const { IdentityTeardown };
}

#[cfg(test)]
static IDENTITY_TEARDOWNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Drop for IdentityTeardown {
    fn drop(&mut self) {
        invalidate_shadow_cursor();
        let _ = OBJECT_CLASS_IDENTITIES.try_with(|stored| {
            if let Ok(mut table) = stored.try_borrow_mut() {
                // SAFETY: the slot is replaced by an empty table right away, so it is never dropped twice.
                drop(unsafe { std::mem::ManuallyDrop::take(&mut *table) });
                *table = std::mem::ManuallyDrop::new(IdentityTable::new());
            }
        });
        #[cfg(test)]
        IDENTITY_TEARDOWNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The table is about to be populated on this thread: arrange its reset hook and its thread-exit teardown.
fn register_identity_hook() {
    // the table is a `ManuallyDrop` (see `OBJECT_CLASS_IDENTITIES`): free it at thread exit
    IDENTITY_TEARDOWN.with(|_| {});
    thaw_arena::register_metadata_reset_hook(prune_object_states);
}

/// Registers the identity table's reset hook once per thread (a plain flag load afterwards).
#[inline]
fn register_prune_hook() {
    if !PRUNE_HOOK_REGISTERED.with(Cell::get) {
        register_identity_hook();
        PRUNE_HOOK_REGISTERED.with(|registered| registered.set(true));
    }
}

#[no_mangle]
/// `thaw_object_set_class_identity` for a marker that is a constant of the generated program (a class constructor's
/// `ClassAlloc`): its address is stable and always names the same bytes, so the registration is found by address with
/// no `strlen` and no byte comparison. (Markers built at run time keep using `thaw_object_set_class_identity`.)
///
/// # Safety
/// `marker` must be a NUL-terminated class identity marker that lives, unchanged, as long as the program.
pub unsafe extern "C" fn thaw_object_set_class_identity_static(object: *const u8, marker: *const c_char) -> bool {
    if object.is_null() || marker.is_null() {
        return false;
    }
    // The constructor loop of one class: the same marker as last time and the object's shadow slot is free.
    let (last_marker, last_class) = LAST_MARKER.with(Cell::get);
    if last_marker == marker as usize {
        // A plain table's current shadow page: the slot is free (or already this class): one byte store.
        let (key, page) = SHADOW_CURSOR.with(Cell::get);
        let address = object as usize;
        #[cfg(test)]
        let key = if CURSOR_OFF.with(Cell::get) { 0 } else { key };
        if key == (address >> SHADOW_PAGE_SHIFT) + 1 && address & 7 == 0 && last_class < u32::from(u8::MAX) - 1 {
            // SAFETY: a published cursor names a live page of the plain table (see `SHADOW_CURSOR`).
            let cell = unsafe { &*page.add((address >> 3) & (SHADOW_SLOTS - 1)) };
            match cell.get() {
                0 => {
                    cell.set(last_class as u8 + 1);
                    return true;
                }
                held if u32::from(held) == last_class + 1 => return true,
                _ => {}
            }
        }
        if PRUNE_HOOK_REGISTERED.with(Cell::get)
            && OBJECT_CLASS_IDENTITIES.with(|stored| stored.borrow_mut().set_compact_if_free(object as usize, last_class))
        {
            return true;
        }
    }
    unsafe { set_class_identity_static_slow(object, marker) }
}

#[cold]
#[inline(never)]
unsafe fn set_class_identity_static_slow(object: *const u8, marker: *const c_char) -> bool {
    let address = marker as usize;
    let slot = (address >> 3 ^ address >> 9) & 31;
    let hit = STATIC_MARKERS.with(|slots| {
        let slots = slots.borrow();
        let Some((known, parts, class)) = slots[slot].as_ref().filter(|(known, ..)| *known == address) else {
            return false;
        };
        let _ = known;
        LAST_MARKER.with(|last| last.set((address, *class)));
        register_prune_hook();
        OBJECT_CLASS_IDENTITIES.with(|stored| stored.borrow_mut().set_identity(object as usize, *class, parts));
        true
    });
    if hit {
        return true;
    }
    let remembered = with_identity(marker, |parts, class| (parts.clone(), class));
    let Some((parts, class)) = remembered else { return false };
    STATIC_MARKERS.with(|slots| slots.borrow_mut()[slot] = Some((address, parts, class)));
    unsafe { thaw_object_set_class_identity(object, marker) }
}

/// What a class identity marker string yields: its interned ancestry text, the interned marker and the shared
/// one-marker set.
#[derive(Clone)]
struct IdentityParts {
    ancestry: std::rc::Rc<str>,
    marker: std::rc::Rc<str>,
    single: std::rc::Rc<Vec<std::rc::Rc<str>>>,
}

const IDENTITY_PARTS_MAX: usize = 32;

thread_local! {
    /// Markers seen at a given address (generated code passes the same constant for every instance of a class), so
    /// the three string-hash lookups of `intern` / `single_marker_set` run once per class, not once per object.
    /// An entry is used only when the string at the address still has the cached bytes.
    static IDENTITY_PARTS: RefCell<Vec<(usize, IdentityParts, u32)>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` on the parts of the marker at `pointer` and its class index in the identity table (`None` when it is
/// not a valid class identity marker). `f` runs with no cache borrow held on the miss path and a shared one on the
/// hit path, so it may touch the identity table but not this cache.
///
/// # Safety
/// `pointer` must be a valid NUL-terminated string.
unsafe fn with_identity<R>(pointer: *const c_char, f: impl FnOnce(&IdentityParts, u32) -> R) -> Option<R> {
    let bytes = CStr::from_ptr(pointer).to_bytes();
    let mut f = Some(f);
    let hit = IDENTITY_PARTS.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|(address, parts, _)| *address == pointer as usize && parts.marker.as_bytes() == bytes)
            .map(|(_, parts, class)| (f.take().expect("called once"))(parts, *class))
    });
    if hit.is_some() {
        return hit;
    }
    let marker = std::str::from_utf8(bytes).ok()?;
    let identities = marker.strip_prefix("__thaw_class_identity_\u{1e}")?;
    let marker = intern(marker);
    let parts = IdentityParts {
        ancestry: intern(identities),
        single: single_marker_set(marker.clone()),
        marker,
    };
    let class = OBJECT_CLASS_IDENTITIES.with(|stored| stored.borrow_mut().register_class(&parts));
    IDENTITY_PARTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= IDENTITY_PARTS_MAX {
            cache.remove(0);
        }
        cache.push((pointer as usize, parts.clone(), class));
    });
    Some((f.take().expect("called once"))(&parts, class))
}

#[no_mangle]
/// # Safety
/// Both pointers are opaque identities; `target` names a compiler-owned object.
pub unsafe extern "C" fn thaw_object_copy_class_identity(source: *const u8, target: *const u8) -> bool {
    if source.is_null() || target.is_null() { return false; }
    register_identity_hook();
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let mut stored = stored.borrow_mut();
        if stored.copy_compact(source as usize, target as usize) {
            return true;
        }
        let Some((ancestry, markers)) = stored.get(&(source as usize))
            .and_then(|metadata| metadata.ancestry.clone().map(|ancestry| (ancestry, metadata.hidden_markers.clone()))) else { return false };
        let metadata = stored.entry_mut(target as usize);
        metadata.ancestry = Some(ancestry);
        metadata.hidden_markers.extend(markers);
        true
    })
}

#[no_mangle]
/// # Safety
/// `expected` must be a valid NUL-terminated class name. `object` is used
/// only as an identity; no unverified receiver pointer is dereferenced.
pub unsafe extern "C" fn thaw_object_has_class_identity(
    object: *const u8,
    expected: *const c_char,
) -> bool {
    if object.is_null() || expected.is_null() {
        return false;
    }
    // Compared as bytes: a class name that is not UTF-8 cannot equal any (UTF-8) ancestry entry, and this runs on
    // every method call of a class instance, so skip the UTF-8 validation and the char-wise split.
    let expected = CStr::from_ptr(expected).to_bytes();
    OBJECT_CLASS_IDENTITIES.with(|stored| stored.borrow().has_identity(object as usize, expected))
}

thread_local! {
    /// Direct-mapped by name address: (address, byte length) of a program-constant class name already measured.
    static STATIC_NAMES: [Cell<(usize, usize)>; 32] = const { [const { Cell::new((0, 0)) }; 32] };
}

#[no_mangle]
/// `thaw_object_has_class_identity` for a name that is a constant of the generated program (an `intern_string`
/// global): its address always names the same bytes, so the length is measured once per address instead of
/// resolved through the string registry on every call. Names built at run time keep using
/// `thaw_object_has_class_identity`.
///
/// # Safety
/// `expected` must be a NUL-terminated class name that lives, unchanged, as long as the program.
pub unsafe extern "C" fn thaw_object_has_class_identity_static(
    object: *const u8,
    expected: *const c_char,
) -> bool {
    if object.is_null() || expected.is_null() {
        return false;
    }
    let address = expected as usize;
    if let Some(answer) = OBJECT_CLASS_IDENTITIES.with(|stored| stored.borrow().has_identity_known(object as usize, address)) {
        return answer;
    }
    let slot = (address >> 3 ^ address >> 9) & 31;
    let length = STATIC_NAMES.with(|names| {
        let (known, length) = names[slot].get();
        if known == address {
            return length;
        }
        let length = CStr::from_ptr(expected).to_bytes().len();
        names[slot].set((address, length));
        length
    });
    let expected = std::slice::from_raw_parts(expected.cast::<u8>(), length);
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let stored = stored.borrow();
        let answer = stored.has_identity(object as usize, expected);
        stored.remember_identity(object as usize, address, answer);
        answer
    })
}

/// `object.constructor.name` for a class instance: its most-derived class, without the
/// module-flattening `__thawmod<N>_` prefix. An object with no class identity is an `Object`.
#[no_mangle]
pub extern "C" fn thaw_object_class_name(object: *const u8) -> *const c_char {
    let name = OBJECT_CLASS_IDENTITIES.with(|stored| {
        let stored = stored.borrow();
        let leaf = stored
            .get(&(object as usize))
            .and_then(|metadata| metadata.ancestry.as_deref())
            .and_then(|identities| identities.split('\u{1f}').next())
            .unwrap_or("Object");
        let plain = match leaf.strip_prefix("__thawmod").and_then(|rest| rest.split_once('_')) {
            Some((digits, original)) if digits.bytes().all(|byte| byte.is_ascii_digit()) => original,
            _ => leaf,
        };
        // A monomorphised generic class is named `Box__thaw_f64`.
        plain.split("__thaw_").next().unwrap_or(plain).to_owned()
    });
    arena_c_string(&name).map_or(std::ptr::null(), |value| value.cast())
}

/// Marks a compiler-created physical marker as hidden without granting nominal
/// class identity to an ordinary object allocation.
#[no_mangle]
/// # Safety
/// `marker` must be a live native string for a compiler marker name. `object`
/// is an opaque arena allocation identity and is never dereferenced.
pub unsafe extern "C" fn thaw_object_hide_marker(
    object: *const u8,
    marker: *const c_char,
) -> bool {
    if object.is_null() || marker.is_null() {
        return false;
    }
    let Ok(marker) = thaw_arena::NativeStr::from_ptr(marker).to_str() else {
        return false;
    };
    if !marker.starts_with("__thaw_class_identity_\u{1e}") {
        return false;
    }
    register_identity_hook();
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let mut stored = stored.borrow_mut();
        if stored.get(&(object as usize)).is_some_and(|known| known.hidden_markers.contains(marker) && known.own_key_order.is_none()) {
            return;
        }
        thaw_arena::bump_object_epoch();
        let metadata = stored.entry_mut(object as usize);
        metadata.hidden_markers.insert(intern(marker));
        if let Some(order) = metadata.own_key_order.as_mut() {
            order.retain(|name| name != marker);
        }
    });
    true
}

/// Makes a physically present marker field public after a successful data
/// write, without changing the object's nominal class ancestry.
#[no_mangle]
/// # Safety
/// `marker` must be a live native string; `object` is an opaque identity.
pub unsafe extern "C" fn thaw_object_reveal_marker(
    object: *const u8,
    marker: *const c_char,
) -> bool {
    if object.is_null() || marker.is_null() {
        return false;
    }
    let Ok(marker) = thaw_arena::NativeStr::from_ptr(marker).to_str() else {
        return false;
    };
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let mut stored = stored.borrow_mut();
        if !stored.get(&(object as usize)).is_some_and(|metadata| metadata.hidden_markers.contains(marker)) {
            return false;
        }
        thaw_arena::bump_object_epoch();
        let metadata = stored.entry_mut(object as usize);
        metadata.hidden_markers.remove(marker);
        if let Some(order) = metadata.own_key_order.as_mut() {
            if !order.iter().any(|name| name == marker) {
                order.push(marker.to_owned());
            }
        }
        true
    })
}

/// Starts explicit own-key ordering without changing nominal ancestry or the
/// set of hidden compiler markers. Call before copying into a zeroed superset.
#[no_mangle]
pub extern "C" fn thaw_object_order_begin(object: *const u8) -> bool {
    if object.is_null() {
        return false;
    }
    register_identity_hook();
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        stored.borrow_mut().entry_mut(object as usize).own_key_order = Some(Box::default());
    });
    true
}

/// Records a successfully created visible field in an active order list.
/// Ordinary objects without an order list keep their static-layout fallback.
#[no_mangle]
/// # Safety
/// `key` must point to a live native string; `object` is only an identity.
pub unsafe extern "C" fn thaw_object_order_seed(object: *const u8, key: *const c_char) -> bool {
    if object.is_null() || key.is_null() {
        return false;
    }
    let Ok(key) = thaw_arena::NativeStr::from_ptr(key).to_str() else {
        return false;
    };
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        let mut stored = stored.borrow_mut();
        let Some(metadata) = stored.get_mut(&(object as usize)) else {
            return true;
        };
        if metadata.hidden_markers.contains(key) {
            return true;
        }
        if let Some(order) = metadata.own_key_order.as_mut() {
            if !order.iter().any(|name| name == key) {
                order.push(key.to_owned());
            }
        }
        true
    })
}

/// Returns a sortable own-key rank. Canonical array indices precede string
/// keys, while an active list distinguishes an uncreated physical slot from
/// an ordinary object using static order. `i64::MAX` means absent/invalid.
#[no_mangle]
/// # Safety
/// `key` must point to a live native string; `object` is only an identity.
pub unsafe extern "C" fn thaw_object_order_rank(
    object: *const u8,
    key: *const c_char,
    static_rank: i64,
) -> i64 {
    if object.is_null() || key.is_null() {
        return i64::MAX;
    }
    let Ok(key) = thaw_arena::NativeStr::from_ptr(key).to_str() else {
        return i64::MAX;
    };
    thaw_object_order_rank_for_key(object, key, static_rank)
}

#[no_mangle]
/// # Safety
/// `marker` must be a valid NUL-terminated field name. `object` is used
/// only as an opaque identity; a user-written same-name field is not hidden.
pub unsafe extern "C" fn thaw_object_marker_hidden(
    object: *const u8,
    marker: *const c_char,
) -> bool {
    if object.is_null() || marker.is_null() {
        return false;
    }
    let Ok(marker) = thaw_arena::NativeStr::from_ptr(marker).to_str() else {
        return false;
    };
    OBJECT_CLASS_IDENTITIES.with(|stored| {
        stored
            .borrow()
            .get(&(object as usize))
            .is_some_and(|metadata| metadata.hidden_markers.contains(marker))
    })
}

/// Records `preventExtensions` (1), `seal` (2), or `freeze` (3) for one
/// native object identity. Native layouts are fixed already; this table only
/// carries the observable integrity state across aliases and control flow.
#[no_mangle]
pub extern "C" fn thaw_object_set_state(object: *const u8, operation: u8) -> bool {
    if object.is_null() {
        return false;
    }
    let flags = match operation {
        1 => NON_EXTENSIBLE,
        2 => NON_EXTENSIBLE | SEALED,
        3 => NON_EXTENSIBLE | SEALED | FROZEN,
        _ => return false,
    };
    register_identity_hook();
    mark_meta_used();
    thaw_arena::bump_object_epoch();
    OBJECT_STATES.with(|states| {
        *states.borrow_mut().entry(object as usize).or_default() |= flags;
    });
    true
}

/// Propagates `source`'s own recorded integrity state (if any) onto
/// `target` too -- used when a statically `Object`-typed value crosses
/// into a `Json`-encoded representation (e.g. `Object.freeze({...})`
/// assigned into an `any`-typed binding). `Object`'s native layout and
/// `Json`'s boxed `serde_json::Value` are different allocations with
/// different addresses, so a frozen/sealed object's own state -- keyed
/// purely by pointer identity -- would otherwise silently vanish the
/// moment its JSON encoding (a genuinely new pointer) is built. A no-op
/// (returns `false`) when `source` was never frozen/sealed/prevented, so
/// this is safe to call unconditionally after every native-object-to-JSON
/// encoding.
#[no_mangle]
pub extern "C" fn thaw_object_copy_state(source: *const u8, target: *const u8) -> bool {
    if source.is_null() || target.is_null() {
        return false;
    }
    let Some(flags) = OBJECT_STATES.with(|states| states.borrow().get(&(source as usize)).copied())
    else {
        return false;
    };
    register_identity_hook();
    mark_meta_used();
    thaw_arena::bump_object_epoch();
    OBJECT_STATES.with(|states| {
        *states.borrow_mut().entry(target as usize).or_default() |= flags;
    });
    true
}

/// Queries extensible (0), sealed (1), or frozen (2) state, or (3) whether the object is still entirely default:
/// no integrity state, no descriptor flags and no alias-deleted field anywhere (a wrapper then has nothing to sync).
#[no_mangle]
pub extern "C" fn thaw_object_state(object: *const u8, query: u8) -> bool {
    if query == 3 {
        return !ANY_FIELD_DELETED.get()
            && OBJECT_STATES.with(|states| states.borrow().get(&(object as usize)).is_none_or(|flags| *flags == 0))
            && OBJECT_PROPERTY_FLAGS.with(|stored| !stored.borrow().contains_key(&(object as usize)));
    }
    let flags = OBJECT_STATES.with(|states| {
        states
            .borrow()
            .get(&(object as usize))
            .copied()
            .unwrap_or_default()
    });
    match query {
        0 => flags & NON_EXTENSIBLE == 0,
        1 => flags & SEALED != 0,
        2 => flags & FROZEN != 0,
        _ => false,
    }
}

#[no_mangle]
/// # Safety
/// `property` must point to a live native string for the duration of
/// this call. `object` and `closure` are opaque identities and are not read.
///
/// Call this only from generated code: a module that never does is compiled without any accessor lookup
/// (`drop_absent_accessor_lookups` in thaw-llvm).
pub unsafe extern "C" fn thaw_object_set_accessor(
    object: *const u8,
    property: *const c_char,
    closure: *mut u8,
    setter: bool,
) -> bool {
    if object.is_null() || property.is_null() || closure.is_null() {
        return false;
    }
    let Ok(property) = thaw_arena::NativeStr::from_ptr(property).to_str() else {
        return false;
    };
    register_identity_hook();
    mark_meta_used();
    OBJECT_ACCESSORS.with(|accessors| {
        let mut accessors = accessors.borrow_mut();
        let slot = &mut accessors
            .entry(object as usize)
            .or_default()
            .entry(property.to_owned())
            .or_default()[setter as usize];
        let previous = std::mem::replace(slot, closure as usize);
        thaw_arena::replace_reference(object as usize, previous, closure as usize);
    });
    true
}

#[no_mangle]
/// # Safety
/// `property` must point to a live native string for the duration of
/// this call. `object` is used only as an opaque identity.
pub unsafe extern "C" fn thaw_object_accessor(
    object: *const u8,
    property: *const c_char,
    setter: bool,
) -> *mut u8 {
    if object.is_null() || property.is_null() {
        return std::ptr::null_mut();
    }
    // Every native field read/write asks; most programs never register an accessor.
    if OBJECT_ACCESSORS.with(|accessors| accessors.borrow().is_empty()) {
        return std::ptr::null_mut();
    }
    let Ok(property) = thaw_arena::NativeStr::from_ptr(property).to_str() else {
        return std::ptr::null_mut();
    };
    OBJECT_ACCESSORS.with(|accessors| {
        accessors
            .borrow()
            .get(&(object as usize))
            .and_then(|properties| properties.get(property))
            .map(|slots| slots[setter as usize] as *mut u8)
            .unwrap_or(std::ptr::null_mut())
    })
}

/// Decodes compiler-owned `offset:hex(field-name);` entries. Hex field names
/// preserve NUL and every UTF-8 source name across the native string ABI.
fn parse_object_offset_layout(layout: &str) -> Option<HashMap<String, u64>> {
    let mut fields = HashMap::new();
    if layout.is_empty() { return Some(fields); }
    for entry in layout.split_terminator(';') {
        let (offset, hex_name) = entry.split_once(':')?;
        let offset = offset.parse::<u64>().ok()?;
        if hex_name.len() % 2 != 0 || !hex_name.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        if fields.insert(hex_name.to_owned(), offset).is_some() { return None; }
    }
    Some(fields)
}

/// The first registered descriptor, rather than the current structural
/// view, is the authority for native own-property names.
fn full_object_field_names(owner: *const u8) -> Option<Vec<String>> {
    let descriptor = OBJECT_FIELD_OFFSETS.with(|all| {
        all.borrow().get(&(owner as usize)).map(|(layout, _)| layout.clone())
    })?;
    object_layout_segments(&descriptor)?.into_iter().map(|segment| {
        let colon = segment.find(':')?;
        let length = segment[..colon].parse::<usize>().ok()?;
        let end = colon.checked_add(1)?.checked_add(length.checked_mul(2)?)?;
        let hex = segment.get(colon + 1..end)?;
        let bytes = hex.as_bytes().as_chunks::<2>().0.iter().map(|pair| {
            u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()
        }).collect::<Option<Vec<_>>>()?;
        String::from_utf8(bytes).ok()
    }).collect()
}

/// Compiler-internal slots of a native layout: accessor halves and `#private` fields are never own keys.
fn object_internal_accessor_slot(key: &str) -> bool {
    key.starts_with("__thaw_getter_") || key.starts_with("__thaw_setter_") || key.starts_with("__thaw_private_")
}

/// Whether a stored key is a Symbol's wire text (`\u{1f}@@name`, `\u{3}<id>[:desc]`,
/// `\u{3}R<id>:key`), never a string property name. Mirrors thaw-std's `is_symbol_key_wire`;
/// the crates stay independent, so the predicate is repeated rather than shared.
fn symbol_key_wire(key: &str) -> bool {
    if key.starts_with("\u{1f}@@") {
        return true;
    }
    let Some(rest) = key.strip_prefix('\u{3}') else {
        return false;
    };
    let rest = rest.strip_prefix('R').unwrap_or(rest);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && matches!(rest.as_bytes().get(digits), None | Some(b':'))
}

#[no_mangle]
pub extern "C" fn thaw_object_has_full_layout(owner: *const u8) -> bool {
    OBJECT_FIELD_OFFSETS.with(|all| all.borrow().contains_key(&(owner as usize)))
}

#[no_mangle]
/// # Safety
/// `key` points to a live native string.
pub unsafe extern "C" fn thaw_object_full_has_own(owner: *const u8, key: *const c_char) -> bool {
    if owner.is_null() || key.is_null() { return false; }
    let Ok(key) = thaw_arena::NativeStr::from_ptr(key).to_str() else { return false; };
    full_object_field_names(owner).is_some_and(|fields| {
        fields.iter().any(|field| field == key) && !object_internal_accessor_slot(key)
            && !OBJECT_CLASS_IDENTITIES.with(|states| states.borrow().get(&(owner as usize))
                .is_some_and(|state| state.hidden_markers.contains(key)))
            && thaw_object_order_rank_for_key(owner, key, 0) != i64::MAX
    })
}

/// Uses the same numeric-first and insertion-order rule as
/// `thaw_object_order_rank`, without allocating temporary native strings.
fn thaw_object_order_rank_for_key(owner: *const u8, key: &str, static_rank: i64) -> i64 {
    let index = key.parse::<u32>().ok()
        .filter(|&index| index != u32::MAX && index.to_string() == key);
    let string_rank = OBJECT_CLASS_IDENTITIES.with(|stored| {
        let stored = stored.borrow();
        if let Some(at) = stored.get(&(owner as usize)).and_then(|m| m.readded.iter().position(|name| name == key)) {
            return (1_i64 << 30) + at as i64;
        }
        stored.get(&(owner as usize))
            .and_then(|metadata| metadata.own_key_order.as_ref())
            .map_or(static_rank, |order| order.iter().position(|name| name == key)
                .map_or(i64::MAX, |index| i64::try_from(index).unwrap_or(i64::MAX)))
    });
    if string_rank == i64::MAX { return i64::MAX; }
    index.map_or_else(|| (1_i64 << 32).checked_add(string_rank).unwrap_or(i64::MAX), i64::from)
}

#[no_mangle]
/// Returns the original owner's visible own string keys. `include_non_enumerable`
/// selects the `getOwnPropertyNames`/`Reflect.ownKeys` string-key behavior.
pub extern "C" fn thaw_object_full_own_keys(
    owner: *const u8, include_non_enumerable: bool,
) -> *mut u8 {
    let Some(fields) = full_object_field_names(owner) else { return std::ptr::null_mut(); };
    let hidden = OBJECT_CLASS_IDENTITIES.with(|states| states.borrow()
        .get(&(owner as usize)).map(|state| state.hidden_markers.clone()).unwrap_or_default());
    let mut keys = fields.into_iter().enumerate().filter_map(|(index, key)| {
        if hidden.contains(&key) || object_internal_accessor_slot(&key) || symbol_key_wire(&key)
            || (!include_non_enumerable && object_property_flags(owner, &key) & PROPERTY_ENUMERABLE == 0) {
            return None;
        }
        let rank = thaw_object_order_rank_for_key(owner, &key, index as i64);
        (rank != i64::MAX).then_some((rank, key))
    }).collect::<Vec<_>>();
    keys.sort_by_key(|(rank, _)| *rank);
    let output = thaw_arena::thaw_arena_alloc((keys.len() + 1) * 8, 8);
    if output.is_null() { return output; }
    unsafe { output.cast::<i64>().write(keys.len() as i64); }
    for (index, (_, key)) in keys.iter().enumerate() {
        let Some(key) = arena_wtf8(key.as_bytes()) else { return std::ptr::null_mut(); };
        unsafe { output.add(8 + index * 8).cast::<*const u8>().write_unaligned(key); }
    }
    output
}

#[no_mangle]
/// Registers the physical field offsets of an arena-owned object before a
/// nonprefix structural alias erases its full type. A later narrower view may
/// repeat a subset; the first full owner layout remains authoritative.
///
/// # Safety
/// `layout` points to a live native string of compiler-generated entries.
pub unsafe extern "C" fn thaw_object_register_field_offsets(
    owner: *mut u8, layout: *const c_char, descriptor: *const c_char,
) -> bool {
    if owner.is_null() || layout.is_null() || descriptor.is_null()
        || !thaw_arena::contains_allocation(owner as usize) { return false; }
    let Ok(layout) = thaw_arena::NativeStr::from_ptr(layout).to_str() else { return false; };
    let Ok(descriptor) = thaw_arena::NativeStr::from_ptr(descriptor).to_str() else { return false; };
    let Some(fields) = parse_object_offset_layout(layout) else { return false; };
    let Some(segments) = object_layout_segments(descriptor) else { return false; };
    if segments.len() != fields.len() { return false; }
    thaw_arena::register_external_release_hook(prune_external_object_states);
    OBJECT_FIELD_OFFSETS.with(|all| {
        let mut all = all.borrow_mut();
        if let Some((physical, offsets)) = all.get(&(owner as usize)) {
            // A second structural view supplies apparent offsets. Validate
            // names and types against the first physical descriptor, then
            // keep its offsets intact. An unknown field cannot be inferred.
            return object_layout_contains(physical, descriptor)
                && fields.keys().all(|name| offsets.contains_key(name));
        }
        register_identity_hook();
        all.insert(owner as usize, (descriptor.to_owned(), fields));
        true
    })
}

#[no_mangle]
/// Resolves an aliased field through its physical owner layout. With no
/// registered alias, the caller's static offset remains correct. A registered
/// owner missing the field returns a sentinel that codegen must reject.
///
/// # Safety
/// `field` points to a live hex-encoded native string.
pub unsafe extern "C" fn thaw_object_field_offset(
    owner: *const u8, field: *const c_char, static_offset: u64,
) -> u64 {
    if owner.is_null() || field.is_null() { return u64::MAX; }
    let Ok(field) = thaw_arena::NativeStr::from_ptr(field).to_str() else { return u64::MAX; };
    OBJECT_FIELD_OFFSETS.with(|all| all.borrow().get(&(owner as usize))
        .map(|(_, fields)| fields.get(field).copied().unwrap_or(u64::MAX))
        .unwrap_or(static_offset))
}

/// Reads field-name/type pairs from the compiler's length-prefixed hex
/// layout token. A structural view may list the same fields in any order.
fn object_layout_segments(layout: &str) -> Option<Vec<&str>> {
    let mut segments = Vec::new();
    let mut cursor = 0usize;
    while cursor < layout.len() {
        let start = cursor;
        for _ in 0..2 {
            let colon = layout.get(cursor..)?.find(':')?.checked_add(cursor)?;
            let bytes = layout.get(cursor..colon)?.parse::<usize>().ok()?;
            let end = colon.checked_add(1)?.checked_add(bytes.checked_mul(2)?)?;
            let hex = layout.get(colon + 1..end)?;
            if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) { return None; }
            cursor = end;
        }
        segments.push(layout.get(start..cursor)?);
    }
    Some(segments)
}

fn object_layout_contains(actual: &str, expected: &str) -> bool {
    if actual == expected { return true; }
    let (Some(actual), Some(expected)) =
        (object_layout_segments(actual), object_layout_segments(expected)) else { return false; };
    let mut used = vec![false; actual.len()];
    expected.iter().all(|field| actual.iter().enumerate().any(|(index, actual)| {
        if !used[index] && actual == field {
            used[index] = true;
            true
        } else { false }
    }))
}

#[no_mangle]
/// # Safety
/// `layout` is a live native string; `owner` and `closure` are arena objects.
pub unsafe extern "C" fn thaw_object_register_projector(
    owner: *mut u8, layout: *const c_char, closure: *mut u8,
) -> bool {
    if owner.is_null() || layout.is_null() || closure.is_null()
        || !thaw_arena::contains_allocation(owner as usize) { return false; }
    let Ok(layout) = thaw_arena::NativeStr::from_ptr(layout).to_str() else { return false; };
    OBJECT_PROJECTORS.with(|projectors| {
        let mut projectors = projectors.borrow_mut();
        let previous = projectors.get(&(owner as usize));
        if let Some((existing, _)) = previous {
            if object_layout_contains(existing, layout) { return true; }
            if !object_layout_contains(layout, existing) { return false; }
        }
        register_identity_hook();
        let old = projectors.insert(owner as usize, (layout.to_owned(), closure as usize))
            .map(|(_, pointer)| pointer).unwrap_or_default();
        thaw_arena::replace_reference(owner as usize, old, closure as usize);
        true
    })
}

#[no_mangle]
/// # Safety
/// `layout` is a live native string; `owner` is an arena object.
pub unsafe extern "C" fn thaw_object_projector(
    owner: *const u8, layout: *const c_char,
) -> *mut u8 {
    if owner.is_null() || layout.is_null() { return std::ptr::null_mut(); }
    let Ok(layout) = thaw_arena::NativeStr::from_ptr(layout).to_str() else {
        return std::ptr::null_mut();
    };
    OBJECT_PROJECTORS.with(|projectors| projectors.borrow().get(&(owner as usize))
        .filter(|(actual, _)| object_layout_contains(actual, layout))
        .map(|(_, closure)| *closure as *mut u8)
        .unwrap_or(std::ptr::null_mut()))
}

#[no_mangle]
/// # Safety
/// `owner` and `closure` are arena objects.
pub unsafe extern "C" fn thaw_object_register_describer(owner: *mut u8, closure: *mut u8) -> bool {
    if owner.is_null() || closure.is_null() || !thaw_arena::contains_allocation(owner as usize) {
        return false;
    }
    OBJECT_DESCRIBERS.with(|describers| {
        register_identity_hook();
        let old = describers.borrow_mut().insert(owner as usize, closure as usize).unwrap_or_default();
        thaw_arena::replace_reference(owner as usize, old, closure as usize);
        true
    })
}

#[no_mangle]
/// # Safety
/// `owner` is an arena object.
pub unsafe extern "C" fn thaw_object_describer(owner: *const u8) -> *mut u8 {
    if owner.is_null() { return std::ptr::null_mut(); }
    OBJECT_DESCRIBERS.with(|describers| describers.borrow().get(&(owner as usize))
        .map(|closure| *closure as *mut u8).unwrap_or(std::ptr::null_mut()))
}

fn clear_object_states() {
    thaw_arena::bump_object_epoch();
    OBJECT_STATES.with(|states| states.borrow_mut().clear());
    OBJECT_ACCESSORS.with(|accessors| accessors.borrow_mut().clear());
    OBJECT_PROPERTY_FLAGS.with(|flags| flags.borrow_mut().clear());
    OBJECT_PROJECTORS.with(|projectors| projectors.borrow_mut().clear());
    OBJECT_DESCRIBERS.with(|describers| describers.borrow_mut().clear());
    OBJECT_FIELD_OFFSETS.with(|offsets| offsets.borrow_mut().clear());
    OBJECT_CLASS_IDENTITIES.with(|identities| identities.borrow_mut().clear());
}

/// An external (Rust-owned) record at `[base, base + length)` was freed: forget every per-address entry in it, so a
/// new record at the same address never matches a stale layout, projector or state.
fn prune_external_object_states(base: usize, length: usize) {
    thaw_arena::bump_object_epoch();
    let inside = |pointer: &usize| *pointer >= base && *pointer - base < length;
    let _ = OBJECT_STATES.try_with(|states| {
        if let Ok(mut table) = states.try_borrow_mut() {
            table.retain(|pointer, _| !inside(pointer));
        }
    });
    let _ = OBJECT_ACCESSORS.try_with(|accessors| {
        if let Ok(mut table) = accessors.try_borrow_mut() {
            table.retain(|pointer, _| !inside(pointer));
        }
    });
    let _ = OBJECT_PROPERTY_FLAGS.try_with(|flags| {
        if let Ok(mut table) = flags.try_borrow_mut() {
            table.retain(|pointer, _| !inside(pointer));
        }
    });
    let _ = OBJECT_PROJECTORS.try_with(|projectors| {
        if let Ok(mut table) = projectors.try_borrow_mut() {
            table.retain(|pointer, _| !inside(pointer));
        }
    });
    let _ = OBJECT_DESCRIBERS.try_with(|describers| {
        if let Ok(mut table) = describers.try_borrow_mut() {
            table.retain(|pointer, _| !inside(pointer));
        }
    });
    let _ = OBJECT_FIELD_OFFSETS.try_with(|offsets| {
        if let Ok(mut table) = offsets.try_borrow_mut() {
            table.retain(|pointer, _| !inside(pointer));
        }
    });
    let _ = OBJECT_CLASS_IDENTITIES.try_with(|identities| {
        if let Ok(mut table) = identities.try_borrow_mut() {
            table.retain(|pointer| !inside(pointer));
        }
    });
}

fn prune_object_states(tracing: bool) {
    if !tracing { clear_object_states(); return; }
    thaw_arena::bump_object_epoch();
    OBJECT_STATES.with(|states| states.borrow_mut().retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer)));
    OBJECT_ACCESSORS.with(|accessors| accessors.borrow_mut().retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer)));
    OBJECT_PROPERTY_FLAGS.with(|flags| flags.borrow_mut().retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer)));
    OBJECT_PROJECTORS.with(|projectors| projectors.borrow_mut().retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer)));
    OBJECT_DESCRIBERS.with(|describers| describers.borrow_mut().retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer)));
    OBJECT_FIELD_OFFSETS.with(|offsets| offsets.borrow_mut().retain(|pointer, _| !thaw_arena::was_reclaimed(*pointer)));
    OBJECT_CLASS_IDENTITIES.with(|identities| identities.borrow_mut().prune_reclaimed());
}

#[cfg(test)]
mod object_state_tests {
    use super::*;

    /// A state recorded on a worker thread must reach the registered slot before the object can be handed anywhere.
    #[test]
    fn meta_slot_is_set_by_a_worker_thread_before_its_entry_exists() {
        use std::sync::atomic::{AtomicU8, Ordering};
        let slot: &'static AtomicU8 = Box::leak(Box::new(AtomicU8::new(1)));
        unsafe { thaw_object_meta_register(slot as *const AtomicU8 as *mut u8) };
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let object = Box::leak(Box::new([0u64; 2])).as_ptr() as usize;
            assert!(thaw_object_set_state(object as *const u8, 1));
            // the registered slot is already visible to this (and any later-synchronised) thread
            sender.send(object).unwrap();
            slot.load(Ordering::Acquire)
        });
        let _object = receiver.recv().unwrap();
        assert_eq!(slot.load(Ordering::Acquire), 1);
        assert_eq!(worker.join().unwrap(), 1);
        // re-registering copies the process-wide state, which is already 1
        let late: &'static AtomicU8 = Box::leak(Box::new(AtomicU8::new(0)));
        unsafe { thaw_object_meta_register(late as *const AtomicU8 as *mut u8) };
        assert_eq!(late.load(Ordering::Acquire), 1);
        META_SLOT.store(std::ptr::null_mut(), Ordering::SeqCst);
    }

    fn bumps(action: impl FnOnce()) -> bool {
        let before = thaw_arena::object_epoch();
        action();
        thaw_arena::object_epoch() != before
    }

    /// Every native write to the integrity/flag/deleted-field state must advance the epoch alias wrappers compare.
    #[test]
    fn every_object_state_writer_advances_the_epoch() {
        let object = 0x1000usize as *const u8;
        let other = 0x2000usize as *const u8;
        let name = std::ffi::CString::new("a").unwrap();
        assert!(bumps(|| { thaw_object_set_state(object, 1); }));
        assert!(bumps(|| { thaw_object_set_state(object, 3); }));
        assert!(bumps(|| { thaw_object_copy_state(object, other); }));
        assert!(bumps(|| unsafe { assert!(thaw_object_set_property_flags(other, name.as_ptr(), 2)); }));
        assert!(bumps(|| unsafe { assert!(thaw_object_set_property_flags(0x3000 as *const u8, name.as_ptr(), PROPERTY_DELETE_REQUEST)); }));
        assert!(bumps(|| unsafe { thaw_object_field_restore(0x3000 as *const u8, name.as_ptr()); }));
        assert!(bumps(|| { thaw_object_clear_state(object); }));
        assert!(bumps(|| prune_object_states(false)));
        assert!(bumps(|| prune_external_object_states(0x10, 8)));
    }

    /// A writer added later without an epoch bump would leave wrappers serving a stale view: every function that
    /// mutates the state tables (or the alias-deleted markers) must call `bump_object_epoch`.
    #[test]
    fn every_function_that_mutates_object_state_bumps_the_epoch() {
        let source = include_str!("objects.rs");
        let mutators = [
            "OBJECT_STATES.with(|states| {\n        *states.borrow_mut()",
            "OBJECT_STATES.with(|states| states.borrow_mut()",
            "states.borrow_mut().remove(",
            "OBJECT_PROPERTY_FLAGS.with(|stored| {\n        stored.borrow_mut()",
            "ANY_FIELD_DELETED.set(",
            "hidden_markers.insert(intern(key))",
            "hidden_markers.remove(key)",
            "hidden_markers.insert(intern(marker))",
            "hidden_markers.remove(marker)",
        ];
        let tests_start = source.find("mod object_state_tests").unwrap();
        let production = &source[..tests_start];
        let mut functions: Vec<&str> = Vec::new();
        let mut start = 0;
        for (index, _) in production.match_indices("\n") {
            let line = &production[index + 1..];
            let top_level = ["fn ", "pub fn ", "pub unsafe extern", "pub extern", "unsafe fn ", "pub unsafe fn "]
                .iter().any(|prefix| line.starts_with(prefix));
            if top_level {
                functions.push(&production[start..index]);
                start = index;
            }
        }
        functions.push(&production[start..]);
        let mut missed = Vec::new();
        for function in functions {
            if mutators.iter().any(|pattern| function.contains(pattern)) && !function.contains("bump_object_epoch()") {
                missed.push(function.lines().find(|l| l.contains("fn ")).unwrap_or("?").to_owned());
            }
        }
        assert!(missed.is_empty(), "object-state writers without an epoch bump: {missed:?}");
    }

    #[test]
    fn a_freed_external_record_leaves_no_layout_for_a_new_record_at_its_address() {
        thaw_arena::thaw_arena_enable_tracing();
        thaw_arena::register_external_release_hook(prune_external_object_states);
        let record = Box::new([0u64; 4]);
        let base = record.as_ptr() as usize;
        thaw_arena::register_external_allocation(base, 32);
        OBJECT_FIELD_OFFSETS.with(|all| {
            all.borrow_mut().insert(base + 8, ("old".to_string(), HashMap::from([("a".to_string(), 8)])));
        });
        OBJECT_STATES.with(|states| states.borrow_mut().insert(base, 1));
        thaw_arena::unregister_external_allocation(base);
        assert!(OBJECT_FIELD_OFFSETS.with(|all| all.borrow().is_empty()));
        assert!(OBJECT_STATES.with(|states| states.borrow().get(&base).is_none()));
        assert!(!thaw_arena::contains_allocation(base));
    }

    thread_local! {
        static RESET_RELEASE_ADD_FRESH_STATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    static RESET_OLD_OBJECT: u8 = 0;
    static RESET_FRESH_OBJECT: u8 = 0;

    fn add_fresh_state_during_release(_: bool) {
        if RESET_RELEASE_ADD_FRESH_STATE.with(|armed| armed.replace(false)) {
            // Reset callbacks must not inherit a metadata-table borrow from an earlier phase.
            OBJECT_STATES.with(|table| assert!(table.try_borrow_mut().is_ok()));
            OBJECT_ACCESSORS.with(|table| assert!(table.try_borrow_mut().is_ok()));
            OBJECT_PROPERTY_FLAGS.with(|table| assert!(table.try_borrow_mut().is_ok()));
            OBJECT_PROJECTORS.with(|table| assert!(table.try_borrow_mut().is_ok()));
            OBJECT_DESCRIBERS.with(|table| assert!(table.try_borrow_mut().is_ok()));
            OBJECT_FIELD_OFFSETS.with(|table| assert!(table.try_borrow_mut().is_ok()));
            OBJECT_CLASS_IDENTITIES.with(|table| assert!(table.try_borrow_mut().is_ok()));
            assert!(thaw_object_set_state(&RESET_FRESH_OBJECT, 3));
        }
    }

    #[test]
    fn object_state_query_three_reports_an_entirely_default_object() {
        static UNTOUCHED: u8 = 0;
        static FROZEN_OBJECT: u8 = 0;
        std::thread::spawn(|| {
            assert!(thaw_object_state(&UNTOUCHED, 3));
            assert!(thaw_object_set_state(&FROZEN_OBJECT, 3));
            assert!(!thaw_object_state(&FROZEN_OBJECT, 3));
            assert!(thaw_object_state(&UNTOUCHED, 3));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn reset_clears_old_state_before_release_callback_adds_fresh_state() {
        std::thread::spawn(|| {
            assert!(!thaw_arena::is_tracing());
            assert_ne!(
                &RESET_OLD_OBJECT as *const u8,
                &RESET_FRESH_OBJECT as *const u8
            );
            thaw_arena::register_reset_hook(add_fresh_state_during_release);
            assert!(thaw_object_set_state(&RESET_OLD_OBJECT, 3));
            RESET_RELEASE_ADD_FRESH_STATE.with(|armed| armed.set(true));

            thaw_arena::thaw_arena_reset();

            assert!(!thaw_object_state(&RESET_OLD_OBJECT, 2));
            assert!(thaw_object_state(&RESET_FRESH_OBJECT, 2));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn first_metadata_hook_registered_during_release_cleans_on_next_reset() {
        std::thread::spawn(|| {
            assert!(!thaw_arena::is_tracing());
            thaw_arena::register_reset_hook(add_fresh_state_during_release);
            RESET_RELEASE_ADD_FRESH_STATE.with(|armed| armed.set(true));
            thaw_arena::thaw_arena_reset();
            assert!(thaw_object_state(&RESET_FRESH_OBJECT, 2));

            thaw_arena::thaw_arena_reset();
            assert!(!thaw_object_state(&RESET_FRESH_OBJECT, 2));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn own_key_order_tracks_creation_hide_reveal_and_full_native_names() {
        clear_object_states();
        let object = 0_u8;
        let object = &object as *const u8;
        let marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}A").unwrap();
        let x = unsafe { thaw_arena::thaw_string_register_literal(b"x".as_ptr().cast(), 1) };
        let marker_name = marker.as_bytes();
        let marker_key = unsafe { thaw_arena::thaw_string_register_literal(
            marker_name.as_ptr().cast(), marker_name.len(),
        ) };
        let nul_name = b"x\0second";
        let nul_key = unsafe { thaw_arena::thaw_string_register_literal(
            nul_name.as_ptr().cast(), nul_name.len(),
        ) };
        let numeric = unsafe { thaw_arena::thaw_string_register_literal(b"2".as_ptr().cast(), 1) };

        assert_eq!(unsafe { thaw_object_order_rank(object, x, 7) }, (1_i64 << 32) + 7);
        assert!(unsafe { thaw_object_set_class_identity(object, marker.as_ptr()) });
        assert!(thaw_object_order_begin(object));
        assert!(unsafe { thaw_object_order_seed(object, marker_key) });
        assert_eq!(unsafe { thaw_object_order_rank(object, marker_key, 0) }, i64::MAX);
        assert!(unsafe { thaw_object_order_seed(object, x) });
        assert!(unsafe { thaw_object_order_seed(object, nul_key) });
        assert!(unsafe { thaw_object_order_seed(object, numeric) });
        assert_eq!(unsafe { thaw_object_order_rank(object, numeric, 99) }, 2);
        assert_eq!(unsafe { thaw_object_order_rank(object, x, 9) }, 1_i64 << 32);
        assert_eq!(unsafe { thaw_object_order_rank(object, nul_key, 9) }, (1_i64 << 32) + 1);
        assert!(unsafe { thaw_object_reveal_marker(object, marker_key) });
        assert_eq!(unsafe { thaw_object_order_rank(object, marker_key, 9) }, (1_i64 << 32) + 3);
        assert!(unsafe { thaw_object_hide_marker(object, marker_key) });
        assert_eq!(unsafe { thaw_object_order_rank(object, marker_key, 9) }, i64::MAX);
        assert!(unsafe { thaw_object_reveal_marker(object, marker_key) });
        assert_eq!(unsafe { thaw_object_order_rank(object, marker_key, 9) }, (1_i64 << 32) + 3);
        clear_object_states();
        assert_eq!(unsafe { thaw_object_order_rank(object, x, 7) }, (1_i64 << 32) + 7);
    }

    #[test]
    fn class_identity_tracks_actual_allocation_and_inherited_names() {
        clear_object_states();
        let object = 0_u8;
        let identity = &object as *const u8;
        let marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}Leaf\u{1f}Base$Name").unwrap();
        let leaf = std::ffi::CString::new("Leaf").unwrap();
        let base = std::ffi::CString::new("Base$Name").unwrap();
        let false_base = std::ffi::CString::new("Base").unwrap();
        let other = std::ffi::CString::new("Other").unwrap();
        assert!(unsafe { thaw_object_set_class_identity(identity, marker.as_ptr()) });
        assert!(unsafe { thaw_object_marker_hidden(identity, marker.as_ptr()) });
        assert!(unsafe { thaw_object_has_class_identity(identity, leaf.as_ptr()) });
        assert!(unsafe { thaw_object_has_class_identity(identity, base.as_ptr()) });
        assert!(!unsafe { thaw_object_has_class_identity(identity, false_base.as_ptr()) });
        assert!(!unsafe { thaw_object_has_class_identity(identity, other.as_ptr()) });
        clear_object_states();
        assert!(!unsafe { thaw_object_has_class_identity(identity, leaf.as_ptr()) });
    }

    #[test]
    fn repeated_static_registration_matches_the_string_path_for_held_and_promoted_objects() {
        clear_object_states();
        let markers = [
            c"__thaw_class_identity_\u{1e}ClsA\u{1f}Root",
            c"__thaw_class_identity_\u{1e}ClsB\u{1f}Root",
        ];
        let names = [c"ClsA", c"ClsB", c"Root", c"Other"];
        let statics = [0_u8; 64];
        let twins = [0_u8; 64];
        for round in 0..4 {
            for index in 0..64 {
                // a quarter of the objects are first claimed by the other class (conflict -> promoted path)
                let first = markers[(index + round) % 2];
                if index % 4 == 0 && round == 0 {
                    assert!(unsafe { thaw_object_set_class_identity(&statics[index], markers[(index + 1) % 2].as_ptr()) });
                    assert!(unsafe { thaw_object_set_class_identity(&twins[index], markers[(index + 1) % 2].as_ptr()) });
                }
                assert_eq!(
                    unsafe { thaw_object_set_class_identity_static(&statics[index], first.as_ptr()) },
                    unsafe { thaw_object_set_class_identity(&twins[index], first.as_ptr()) },
                );
            }
        }
        for index in 0..64 {
            for name in names {
                assert_eq!(
                    unsafe { thaw_object_has_class_identity(&statics[index], name.as_ptr()) },
                    unsafe { thaw_object_has_class_identity(&twins[index], name.as_ptr()) },
                    "object {index} {name:?}"
                );
            }
        }
    }

    #[test]
    fn static_has_class_identity_agrees_with_the_string_path_for_every_name_and_slot_collision() {
        clear_object_states();
        let markers: Vec<std::ffi::CString> = (0..80)
            .map(|n| std::ffi::CString::new(format!("__thaw_class_identity_\u{1e}Cls{n}\u{1f}Base{}", n % 5)).unwrap())
            .collect();
        // names live at distinct addresses (more than the 32 slots, so entries collide and refill), plus a
        // name that is a prefix of another and the empty name
        let names: Vec<std::ffi::CString> = (0..80)
            .map(|n| std::ffi::CString::new(format!("Cls{n}")).unwrap())
            .chain((0..5).map(|n| std::ffi::CString::new(format!("Base{n}")).unwrap()))
            .chain([std::ffi::CString::new("Cls").unwrap(), std::ffi::CString::new("").unwrap()])
            .collect();
        let objects = [0_u8; 80];
        for (index, marker) in markers.iter().enumerate() {
            assert!(unsafe { thaw_object_set_class_identity(&objects[index], marker.as_ptr()) });
        }
        for _round in 0..3 {
            for (index, _) in markers.iter().enumerate() {
                for name in &names {
                    let object = &objects[index] as *const u8;
                    assert_eq!(
                        unsafe { thaw_object_has_class_identity_static(object, name.as_ptr()) },
                        unsafe { thaw_object_has_class_identity(object, name.as_ptr()) },
                        "object {index} name {name:?}"
                    );
                }
            }
        }
        assert!(!unsafe { thaw_object_has_class_identity_static(std::ptr::null(), names[0].as_ptr()) });
        assert!(unsafe { thaw_object_has_class_identity_static(&objects[7], names[7].as_ptr()) });
        assert!(unsafe { thaw_object_has_class_identity_static(&objects[7], names[80 + 2].as_ptr()) });
    }

    #[test]
    fn static_class_identity_matches_the_string_path_for_every_marker_and_slot_collision() {
        clear_object_states();
        // many constant markers (more than the 32 direct-mapped slots, so slots collide and refill)
        let markers: Vec<std::ffi::CString> = (0..80)
            .map(|n| std::ffi::CString::new(format!("__thaw_class_identity_\u{1e}Cls{n}\u{1f}Base{}", n % 5)).unwrap())
            .collect();
        let objects = vec![0_u8; 400];
        for round in 0..3 {
            for (index, object) in objects.iter().enumerate() {
                let marker = &markers[(index * 7 + round) % markers.len()];
                let identity = object as *const u8;
                clear_object_states_for_test(identity);
                assert!(unsafe { thaw_object_set_class_identity_static(identity, marker.as_ptr()) });
                let class = format!("Cls{}", (index * 7 + round) % markers.len());
                let base = format!("Base{}", ((index * 7 + round) % markers.len()) % 5);
                let class = std::ffi::CString::new(class).unwrap();
                let base = std::ffi::CString::new(base).unwrap();
                assert!(unsafe { thaw_object_has_class_identity(identity, class.as_ptr()) });
                assert!(unsafe { thaw_object_has_class_identity(identity, base.as_ptr()) });
                let wrong = std::ffi::CString::new(format!("Cls{}", (index * 7 + round + 1) % markers.len())).unwrap();
                assert!(!unsafe { thaw_object_has_class_identity(identity, wrong.as_ptr()) });
            }
        }
        assert!(!unsafe { thaw_object_set_class_identity_static(std::ptr::null(), markers[0].as_ptr()) });
        assert!(!unsafe { thaw_object_set_class_identity_static(&0_u8, std::ptr::null()) });
        let plain = std::ffi::CString::new("NotAMarker").unwrap();
        assert!(!unsafe { thaw_object_set_class_identity_static(&0_u8, plain.as_ptr()) });
        clear_object_states();
    }

    fn clear_object_states_for_test(object: *const u8) {
        OBJECT_CLASS_IDENTITIES.with(|stored| {
            let mut stored = stored.borrow_mut();
            stored.full.remove(&(object as usize));
            stored.compact.remove(object as usize);
        });
    }

    #[test]
    fn hidden_marker_is_provenance_not_a_reserved_field_name() {
        clear_object_states();
        let ordinary = 0_u8;
        let builtin = 0_u8;
        let ordinary = &ordinary as *const u8;
        let builtin = &builtin as *const u8;
        let marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}AggregateError\u{1f}Error").unwrap();
        let aggregate = std::ffi::CString::new("AggregateError").unwrap();
        let invalid = std::ffi::CString::new("ordinary").unwrap();
        assert!(!unsafe { thaw_object_marker_hidden(std::ptr::null(), marker.as_ptr()) });
        assert!(!unsafe { thaw_object_marker_hidden(ordinary, std::ptr::null()) });
        assert!(!unsafe { thaw_object_hide_marker(ordinary, invalid.as_ptr()) });
        assert!(!unsafe { thaw_object_marker_hidden(ordinary, marker.as_ptr()) });
        assert!(unsafe { thaw_object_hide_marker(builtin, marker.as_ptr()) });
        assert!(unsafe { thaw_object_marker_hidden(builtin, marker.as_ptr()) });
        assert!(!unsafe { thaw_object_has_class_identity(builtin, aggregate.as_ptr()) });

        assert!(!unsafe { thaw_object_marker_hidden(ordinary, marker.as_ptr()) });
        // A registered native string can contain NUL after a real marker.
        // Query the full bytes, not its C-string prefix.
        static EMBEDDED_NUL: &[u8] = b"__thaw_class_identity_\x1eAggregateError\x1fError\0extra\0";
        let embedded = unsafe { thaw_arena::thaw_string_register_literal(
            EMBEDDED_NUL.as_ptr().cast(), EMBEDDED_NUL.len() - 1,
        ) };
        assert!(!unsafe { thaw_object_marker_hidden(builtin, embedded) });
        clear_object_states();
        assert!(!unsafe { thaw_object_marker_hidden(builtin, marker.as_ptr()) });
    }

    #[test]
    fn hidden_markers_follow_retained_and_reclaimed_arena_identities() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let retained = thaw_arena::thaw_arena_alloc(8, 8);
            let reclaimed = thaw_arena::thaw_arena_alloc(8, 8);
            assert!(!retained.is_null() && !reclaimed.is_null());
            let marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}Leaf").unwrap();
            let leaf = std::ffi::CString::new("Leaf").unwrap();
            assert!(unsafe { thaw_object_set_class_identity(retained, marker.as_ptr()) });
            assert!(unsafe { thaw_object_set_class_identity(reclaimed, marker.as_ptr()) });
            let root = thaw_arena::ArenaRoot::new(retained as usize);
            thaw_arena::thaw_arena_reset();
            assert!(unsafe { thaw_object_marker_hidden(retained, marker.as_ptr()) });
            assert!(unsafe { thaw_object_has_class_identity(retained, leaf.as_ptr()) });
            assert!(!unsafe { thaw_object_marker_hidden(reclaimed, marker.as_ptr()) });
            assert!(!unsafe { thaw_object_has_class_identity(reclaimed, leaf.as_ptr()) });
            let reused = thaw_arena::thaw_arena_alloc(8, 8);
            assert!(!reused.is_null());
            assert!(!unsafe { thaw_object_marker_hidden(reused, marker.as_ptr()) });
            drop(root);
            thaw_arena::thaw_arena_reset();
            assert!(!unsafe { thaw_object_marker_hidden(retained, marker.as_ptr()) });
        }).join().unwrap();
    }

    #[test]
    fn traced_reset_keeps_all_metadata_and_children_for_live_owner_only() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let live = thaw_arena::thaw_arena_alloc(8, 8);
            let dead = thaw_arena::thaw_arena_alloc(8, 8);
            let live_accessor = thaw_arena::thaw_arena_alloc(8, 8);
            let dead_accessor = thaw_arena::thaw_arena_alloc(8, 8);
            let live_projector = thaw_arena::thaw_arena_alloc(8, 8);
            let dead_projector = thaw_arena::thaw_arena_alloc(8, 8);
            let live_describer = thaw_arena::thaw_arena_alloc(8, 8);
            let dead_describer = thaw_arena::thaw_arena_alloc(8, 8);
            assert!([
                live, dead, live_accessor, dead_accessor, live_projector, dead_projector,
                live_describer, dead_describer,
            ].iter().all(|pointer| !pointer.is_null()));

            let live_marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}Live").unwrap();
            let dead_marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}Dead").unwrap();
            let property = thaw_arena::arena_string(b"field");
            let live_name = thaw_arena::arena_string(b"live-key");
            let dead_name = thaw_arena::arena_string(b"dead-key");
            let offsets = std::ffi::CString::new("0:61;").unwrap();
            let descriptor = std::ffi::CString::new("1:611:78").unwrap();
            assert!(!property.is_null() && !live_name.is_null() && !dead_name.is_null());

            unsafe {
                assert!(thaw_object_set_class_identity(live, live_marker.as_ptr()));
                assert!(thaw_object_set_class_identity(dead, dead_marker.as_ptr()));
                assert!(thaw_object_order_begin(live));
                assert!(thaw_object_order_begin(dead));
                assert!(thaw_object_order_seed(live, live_name));
                assert!(thaw_object_order_seed(dead, dead_name));
                assert!(thaw_object_set_property_flags(live, property, PROPERTY_ENUMERABLE));
                assert!(thaw_object_set_property_flags(dead, property, PROPERTY_ENUMERABLE));
                assert!(thaw_object_set_accessor(live, c"accessor".as_ptr(), live_accessor, false));
                assert!(thaw_object_set_accessor(dead, c"accessor".as_ptr(), dead_accessor, false));
                assert!(thaw_object_register_field_offsets(live, offsets.as_ptr(), descriptor.as_ptr()));
                assert!(thaw_object_register_field_offsets(dead, offsets.as_ptr(), descriptor.as_ptr()));
                assert!(thaw_object_register_projector(live, descriptor.as_ptr(), live_projector));
                assert!(thaw_object_register_projector(dead, descriptor.as_ptr(), dead_projector));
                assert!(thaw_object_register_describer(live, live_describer));
                assert!(thaw_object_register_describer(dead, dead_describer));
            }
            assert!(thaw_object_set_state(live, 3));
            assert!(thaw_object_set_state(dead, 3));
            let root = thaw_arena::ArenaRoot::new(live as usize);

            thaw_arena::thaw_arena_reset();

            assert!(thaw_object_state(live, 2));
            assert!(!thaw_object_state(dead, 2));
            assert!(OBJECT_ACCESSORS.with(|table| table.borrow().contains_key(&(live as usize))));
            assert!(!OBJECT_ACCESSORS.with(|table| table.borrow().contains_key(&(dead as usize))));
            assert!(OBJECT_PROPERTY_FLAGS.with(|table| table.borrow().contains_key(&(live as usize))));
            assert!(!OBJECT_PROPERTY_FLAGS.with(|table| table.borrow().contains_key(&(dead as usize))));
            assert!(OBJECT_CLASS_IDENTITIES.with(|table| table.borrow().get(&(live as usize))
                .is_some_and(|metadata| metadata.ancestry.as_deref() == Some("Live")
                    && metadata.hidden_markers.contains("__thaw_class_identity_\u{1e}Live")
                    && metadata.own_key_order.as_deref().is_some_and(|order|
                        order.len() == 1 && order[0] == "live-key"))));
            assert!(!OBJECT_CLASS_IDENTITIES.with(|table| table.borrow().contains_key(&(dead as usize))));
            assert!(OBJECT_FIELD_OFFSETS.with(|table| table.borrow().contains_key(&(live as usize))));
            assert!(!OBJECT_FIELD_OFFSETS.with(|table| table.borrow().contains_key(&(dead as usize))));
            assert!(OBJECT_PROJECTORS.with(|table| table.borrow().contains_key(&(live as usize))));
            assert!(!OBJECT_PROJECTORS.with(|table| table.borrow().contains_key(&(dead as usize))));
            assert!(OBJECT_DESCRIBERS.with(|table| table.borrow().contains_key(&(live as usize))));
            assert!(!OBJECT_DESCRIBERS.with(|table| table.borrow().contains_key(&(dead as usize))));
            assert!(!thaw_arena::was_reclaimed(live_accessor as usize));
            assert!(!thaw_arena::was_reclaimed(live_projector as usize));
            assert!(!thaw_arena::was_reclaimed(live_describer as usize));
            assert!(thaw_arena::was_reclaimed(dead_accessor as usize));
            assert!(thaw_arena::was_reclaimed(dead_projector as usize));
            assert!(thaw_arena::was_reclaimed(dead_describer as usize));

            drop(root);
            thaw_arena::thaw_arena_reset();
            assert!(!thaw_object_state(live, 2));
            assert!(!OBJECT_ACCESSORS.with(|table| table.borrow().contains_key(&(live as usize))));
            assert!(thaw_arena::was_reclaimed(live_accessor as usize));
            assert!(thaw_arena::was_reclaimed(live_projector as usize));
            assert!(thaw_arena::was_reclaimed(live_describer as usize));
        }).join().unwrap();
    }

    #[test]
    fn integrity_state_follows_pointer_identity_and_resets() {
        clear_object_states();
        let object = 0_u8;
        let identity = &object as *const u8;
        assert!(thaw_object_state(identity, 0));
        assert!(thaw_object_set_state(identity, 3));
        assert!(thaw_object_state(identity, 2));
        assert!(thaw_object_state(identity, 1));
        assert!(!thaw_object_state(identity, 0));
        clear_object_states();
        assert!(thaw_object_state(identity, 0));
    }

    #[test]
    fn accessor_names_preserve_embedded_nul() {
        clear_object_states();
        let object = 0_u8;
        let short_closure = 1_u8;
        let long_closure = 2_u8;
        let long_name = thaw_arena::owned_string("x\0y");
        assert!(!long_name.is_null());
        unsafe {
            let short = &short_closure as *const u8 as *mut u8;
            let long = &long_closure as *const u8 as *mut u8;
            assert!(thaw_object_set_accessor(&object, c"x".as_ptr(), short, false));
            assert!(thaw_object_accessor(&object, long_name, false).is_null());
            assert!(thaw_object_set_accessor(&object, long_name, long, false));
            assert_eq!(thaw_object_accessor(&object, c"x".as_ptr(), false), short);
            assert_eq!(thaw_object_accessor(&object, long_name, false), long);
            assert!(thaw_object_accessor(&object, long_name, true).is_null());
            clear_object_states();
            thaw_arena::destroy_string(long_name);
        }
    }

    #[test]
    fn accessors_follow_object_and_property_identity_and_reset() {
        clear_object_states();
        let object = 0_u8;
        let closure = 0_u8;
        let property = c"value";
        unsafe {
            assert!(thaw_object_set_accessor(
                &object,
                property.as_ptr(),
                &closure as *const u8 as *mut u8,
                false,
            ));
            assert_eq!(
                thaw_object_accessor(&object, property.as_ptr(), false),
                &closure as *const u8 as *mut u8
            );
            assert!(thaw_object_accessor(&object, property.as_ptr(), true).is_null());
            clear_object_states();
            assert!(thaw_object_accessor(&object, property.as_ptr(), false).is_null());
        }
    }
}

#[cfg(test)]
mod marker_reveal_tests {
    use super::*;

    #[test]
    fn reveal_removes_only_the_exact_hidden_key_and_keeps_ancestry() {
        clear_object_states();
        let object = 0_u8;
        let object = &object as *const u8;
        let first = std::ffi::CString::new("__thaw_class_identity_\u{1e}Leaf\u{1f}Base").unwrap();
        let sibling = std::ffi::CString::new("__thaw_class_identity_\u{1e}Other").unwrap();
        let leaf = std::ffi::CString::new("Leaf").unwrap();
        assert!(unsafe { thaw_object_set_class_identity(object, first.as_ptr()) });
        assert!(unsafe { thaw_object_hide_marker(object, sibling.as_ptr()) });
        assert!(unsafe { thaw_object_reveal_marker(object, first.as_ptr()) });
        assert!(!unsafe { thaw_object_marker_hidden(object, first.as_ptr()) });
        assert!(unsafe { thaw_object_marker_hidden(object, sibling.as_ptr()) });
        assert!(unsafe { thaw_object_has_class_identity(object, leaf.as_ptr()) });
        assert!(!unsafe { thaw_object_reveal_marker(object, first.as_ptr()) });
        assert!(unsafe { thaw_object_reveal_marker(object, sibling.as_ptr()) });
        assert!(!unsafe { thaw_object_marker_hidden(object, sibling.as_ptr()) });

        static EMBEDDED: &[u8] = b"__thaw_class_identity_\x1eOther\0tail\0";
        let full = unsafe { thaw_arena::thaw_string_register_literal(
            EMBEDDED.as_ptr().cast(), EMBEDDED.len() - 1,
        ) };
        assert!(unsafe { thaw_object_hide_marker(object, full) });
        assert!(!unsafe { thaw_object_reveal_marker(object, sibling.as_ptr()) });
        assert!(unsafe { thaw_object_marker_hidden(object, full) });
        assert!(unsafe { thaw_object_reveal_marker(object, full) });
        assert!(!unsafe { thaw_object_marker_hidden(object, full) });
        clear_object_states();
        assert!(!unsafe { thaw_object_has_class_identity(object, leaf.as_ptr()) });
    }
}

#[cfg(test)]
mod full_native_own_key_tests {
    use super::*;

    #[test]
    fn rooted_key_array_keeps_its_arena_string_after_reset() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let owner = thaw_arena::thaw_arena_alloc(8, 8);
            assert!(!owner.is_null());
            let offsets = std::ffi::CString::new("0:61;").unwrap();
            let descriptor = std::ffi::CString::new("1:611:78").unwrap();
            assert!(unsafe { thaw_object_register_field_offsets(
                owner, offsets.as_ptr(), descriptor.as_ptr(),
            ) });
            let keys = thaw_object_full_own_keys(owner, false);
            assert!(!keys.is_null());
            assert_eq!(unsafe { keys.cast::<i64>().read() }, 1);
            let key = unsafe { keys.add(8).cast::<*const c_char>().read_unaligned() };
            assert_eq!(unsafe { thaw_arena::NativeStr::from_ptr(key) }.to_bytes(), b"a");
            let root = thaw_arena::ArenaRoot::new(keys as usize);
            thaw_arena::thaw_arena_reset();
            assert!(!thaw_arena::was_reclaimed(key as usize));
            assert_eq!(unsafe { thaw_arena::NativeStr::from_ptr(key) }.to_bytes(), b"a");
            drop(root);
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::was_reclaimed(key as usize));
        }).join().unwrap();
    }
}

#[cfg(test)]
mod copied_class_identity_tests {
    use super::*;

    #[test]
    fn class_identity_copy_preserves_only_authenticated_source_brands() {
        let source = thaw_arena::thaw_arena_alloc(16, 8);
        let target = thaw_arena::thaw_arena_alloc(16, 8);
        let plain = thaw_arena::thaw_arena_alloc(16, 8);
        let marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}Leaf\u{1f}Base").unwrap();
        let leaf = c"Leaf"; let base = c"Base";
        assert!(unsafe { thaw_object_set_class_identity(source, marker.as_ptr()) });
        assert!(unsafe { thaw_object_copy_class_identity(source, target) });
        assert!(unsafe { thaw_object_has_class_identity(target, leaf.as_ptr()) });
        assert!(unsafe { thaw_object_has_class_identity(target, base.as_ptr()) });
        assert!(!unsafe { thaw_object_copy_class_identity(plain, plain) });
        assert!(!unsafe { thaw_object_has_class_identity(plain, leaf.as_ptr()) });
    }
}

#[cfg(test)]
mod identity_table_oracle_tests {
    use super::*;
    use std::collections::HashMap as Model;

    /// The pre-split behaviour: one full metadata record per object.
    #[derive(Default)]
    struct OldTable(Model<usize, ObjectClassMetadata>);

    fn parts_of(marker: &str) -> IdentityParts {
        let marker_rc = intern(marker);
        IdentityParts {
            ancestry: intern(marker.strip_prefix("__thaw_class_identity_\u{1e}").unwrap()),
            single: single_marker_set(marker_rc.clone()),
            marker: marker_rc,
        }
    }

    fn same(left: Option<&ObjectClassMetadata>, right: Option<&ObjectClassMetadata>, what: &str) {
        let view = |m: Option<&ObjectClassMetadata>| {
            m.map(|m| {
                let mut markers = m.hidden_markers.0.iter().flat_map(|set| set.iter()).map(|k| k.to_string()).collect::<Vec<_>>();
                markers.sort();
                (m.ancestry.as_deref().map(str::to_owned), markers, m.own_key_order.as_deref().cloned(), m.readded.clone())
            })
        };
        assert_eq!(view(left), view(right), "{what}");
    }

    #[test]
    fn the_compact_table_matches_the_full_record_per_object_model() {
        let markers = [
            "__thaw_class_identity_\u{1e}A",
            "__thaw_class_identity_\u{1e}B\u{1f}A",
            "__thaw_class_identity_\u{1e}C",
        ];
        let parts = markers.map(parts_of);
        let mut table = IdentityTable::new();
        let classes = parts.clone().map(|p| table.register_class(&p));
        let mut old = OldTable::default();
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        for step in 0..4000 {
            let object = 0x1000 + 16 * next(12) as usize;
            let marker = next(3) as usize;
            match next(7) {
                0 | 1 => {
                    table.set_identity(object, classes[marker], &parts[marker]);
                    let m = old.0.entry(object).or_default();
                    m.ancestry = Some(parts[marker].ancestry.clone());
                    m.hidden_markers.insert_shared(&parts[marker].marker, parts[marker].single.clone());
                    if let Some(order) = m.own_key_order.as_mut() {
                        order.retain(|name| **name != *parts[marker].marker);
                    }
                }
                2 => {
                    let target = 0x1000 + 16 * next(12) as usize;
                    let copied = table.copy_compact(object, target) || {
                        let source = table.get(&object).and_then(|m| m.ancestry.clone().map(|a| (a, m.hidden_markers.clone())));
                        source.is_some_and(|(ancestry, markers)| {
                            let m = table.entry_mut(target);
                            m.ancestry = Some(ancestry);
                            m.hidden_markers.extend(markers);
                            true
                        })
                    };
                    let source = old.0.get(&object).and_then(|m| m.ancestry.clone().map(|a| (a, m.hidden_markers.clone())));
                    assert_eq!(copied, source.is_some(), "copy result at step {step}");
                    if let Some((ancestry, markers)) = source {
                        let m = old.0.entry(target).or_default();
                        m.ancestry = Some(ancestry);
                        m.hidden_markers.extend(markers);
                    }
                }
                3 => {
                    let key = markers[marker];
                    let hidden = table.get(&object).is_some_and(|m| m.hidden_markers.contains(key));
                    if !(hidden && table.get(&object).is_some_and(|m| m.own_key_order.is_none())) {
                        let m = table.entry_mut(object);
                        m.hidden_markers.insert(intern(key));
                        if let Some(order) = m.own_key_order.as_mut() {
                            order.retain(|name| name != key);
                        }
                    }
                    let m = old.0.entry(object).or_default();
                    m.hidden_markers.insert(intern(key));
                    if let Some(order) = m.own_key_order.as_mut() {
                        order.retain(|name| name != key);
                    }
                }
                4 => {
                    let key = markers[marker];
                    if table.get(&object).is_some_and(|m| m.hidden_markers.contains(key)) {
                        let m = table.entry_mut(object);
                        m.hidden_markers.remove(key);
                    }
                    if let Some(m) = old.0.get_mut(&object) {
                        m.hidden_markers.remove(key);
                    }
                }
                5 => {
                    table.entry_mut(object).own_key_order = Some(Box::default());
                    old.0.entry(object).or_default().own_key_order = Some(Box::default());
                }
                _ => {
                    let drop_below = 0x1000 + 16 * next(12) as usize;
                    table.retain(|pointer| *pointer >= drop_below);
                    old.0.retain(|pointer, _| *pointer >= drop_below);
                }
            }
            for probe in 0..12 {
                let at = 0x1000 + 16 * probe;
                same(table.get(&at), old.0.get(&at), &format!("object {probe} after step {step}"));
                assert_eq!(table.contains_key(&at), old.0.contains_key(&at));
                // `has_identity` (the class-name memo on the compact path) against the old string scan of the model
                for name in [&b"A"[..], b"B", b"C", b"", b"AB", b"B\x1fA", b"Z", b"A", b"B", b"C"] {
                    let expected = old.0.get(&at).is_some_and(|m| ancestry_names(m, name));
                    assert_eq!(table.has_identity(at, name), expected, "has_identity({name:?}) of object {probe} after step {step}");
                }
            }
        }
    }
}

#[cfg(test)]
mod shadow_map_tests {
    use super::*;
    use std::collections::HashMap as Model;

    fn class_marker(name: &str) -> std::ffi::CString {
        std::ffi::CString::new(format!("__thaw_class_identity_\u{1e}{name}")).unwrap()
    }

    /// Addresses over three pages and a page boundary, both granule-aligned and not, plus one far away.
    fn address(next: &mut impl FnMut(u64) -> u64) -> usize {
        let base = [0x10_0000usize, 0x10_0000 + (1 << SHADOW_PAGE_SHIFT) - 16, 0x18_0000, 0x7fff_ffff_f000][next(4) as usize];
        base + 8 * next(40) as usize + [0, 0, 0, 0, 1, 3, 4, 7][next(8) as usize]
    }

    /// The shadow map is the old `address -> class` hash map: same answers for set/get/remove/retain/clear over odd
    /// addresses and class indexes on both sides of the 253/254 byte boundary.
    #[test]
    fn the_shadow_map_matches_a_hash_map_model() {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        let classes = [0u32, 1, 2, 100, 252, 253, 254, 255, 256, 70_000];
        let mut shadow = ShadowMap::new();
        let mut model: Model<usize, u32> = Model::new();
        let mut touched: Vec<usize> = Vec::new();
        for step in 0..60_000 {
            let at = address(&mut next);
            touched.push(at);
            match next(12) {
                0..=4 => {
                    let class = classes[next(classes.len() as u64) as usize];
                    shadow.insert(at, class);
                    model.insert(at, class);
                }
                5..=7 => assert_eq!(shadow.remove(at), model.remove(&at), "remove {at:#x} at step {step}"),
                8 => {
                    let modulus = 2 + next(5) as usize;
                    shadow.retain(|pointer| (*pointer >> 3) % modulus != 0);
                    model.retain(|pointer, _| (*pointer >> 3) % modulus != 0);
                }
                9 if next(40) == 0 => {
                    shadow.clear();
                    model.clear();
                }
                _ => {}
            }
            assert_eq!(shadow.get(at), model.get(&at).copied(), "get {at:#x} at step {step}");
            if step % 997 == 0 {
                for &probe in &touched {
                    assert_eq!(shadow.get(probe), model.get(&probe).copied(), "probe {probe:#x} at step {step}");
                }
            }
        }
        for &probe in &touched {
            assert_eq!(shadow.get(probe), model.get(&probe).copied());
        }
    }

    /// Entries in the reclaimed ranges of a tracing reset are forgotten, the rest keep their class.
    #[test]
    fn a_tracing_reset_forgets_only_reclaimed_identities() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let marker = class_marker("Leaf");
            let objects: Vec<*const u8> = (0..12).map(|_| thaw_arena::thaw_arena_alloc(16, 8) as *const u8).collect();
            for &object in &objects {
                assert!(unsafe { thaw_object_set_class_identity(object, marker.as_ptr()) });
            }
            let roots: Vec<_> = objects.iter().step_by(3).map(|&object| thaw_arena::ArenaRoot::new(object as usize)).collect();
            thaw_arena::thaw_arena_reset();
            for (index, &object) in objects.iter().enumerate() {
                let alive = index % 3 == 0;
                assert_eq!(!thaw_arena::was_reclaimed(object as usize), alive, "object {index}");
                assert_eq!(unsafe { thaw_object_has_class_identity(object, c"Leaf".as_ptr()) }, alive, "identity of object {index}");
            }
            drop(roots);
        })
        .join()
        .unwrap();
    }

    /// With tracing off (no arena polls in the program) every reset reclaims the whole arena: the identities go with
    /// it, and an object allocated at a reused address does not inherit the old class.
    #[test]
    fn a_non_tracing_reset_forgets_every_identity() {
        std::thread::spawn(|| {
            clear_object_states();
            assert!(!thaw_arena::is_tracing(), "this test needs the non-tracing path");
            let marker = class_marker("Leaf");
            let objects: Vec<*const u8> = (0..300).map(|_| thaw_arena::thaw_arena_alloc(16, 8) as *const u8).collect();
            for &object in &objects {
                assert!(unsafe { thaw_object_set_class_identity(object, marker.as_ptr()) });
                assert!(unsafe { thaw_object_has_class_identity(object, c"Leaf".as_ptr()) });
            }
            thaw_arena::thaw_arena_reset();
            for (index, &object) in objects.iter().enumerate() {
                assert!(!unsafe { thaw_object_has_class_identity(object, c"Leaf".as_ptr()) }, "object {index} kept its class");
            }
            let again = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
            assert!(!unsafe { thaw_object_has_class_identity(again, c"Leaf".as_ptr()) });
        })
        .join()
        .unwrap();
    }

    /// The static-marker path across resets with address reuse, on several threads: the once-per-thread hook flag still
    /// leaves the identity table pruned by every reset, a reused address starts with no class, and a thread that
    /// registered nothing earlier gets its own hook (flags and tables are per thread).
    #[test]
    fn static_class_identity_survives_resets_and_address_reuse_per_thread() {
        static FIRST: &std::ffi::CStr = c"__thaw_class_identity_\u{1e}First";
        static SECOND: &std::ffi::CStr = c"__thaw_class_identity_\u{1e}Second";
        let threads: Vec<_> = (0..3)
            .map(|thread| {
                std::thread::spawn(move || {
                    clear_object_states();
                    for round in 0..6 {
                        let (marker, name, other) =
                            if (round + thread) % 2 == 0 { (FIRST, c"First", c"Second") } else { (SECOND, c"Second", c"First") };
                        let objects: Vec<*const u8> = (0..40).map(|_| thaw_arena::thaw_arena_alloc(16, 8) as *const u8).collect();
                        for &object in &objects {
                            assert!(unsafe { thaw_object_set_class_identity_static(object, marker.as_ptr()) });
                            assert!(unsafe { thaw_object_has_class_identity(object, name.as_ptr()) });
                            assert!(!unsafe { thaw_object_has_class_identity(object, other.as_ptr()) });
                        }
                        thaw_arena::thaw_arena_reset();
                        for &object in &objects {
                            assert!(!unsafe { thaw_object_has_class_identity(object, name.as_ptr()) }, "thread {thread} round {round}");
                        }
                        // the address, handed out again, carries no class until one is set
                        let again = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
                        assert!(!unsafe { thaw_object_has_class_identity(again, name.as_ptr()) });
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    /// The last-marker fast path never lets a recycled address keep the previous occupant's class: addresses are
    /// reclaimed by a tracing reset, handed out again, and registered with the other class (the fast path warm for
    /// that class), on several threads at once.
    #[test]
    fn last_marker_fast_path_never_leaks_a_class_to_a_recycled_address() {
        static A: &std::ffi::CStr = c"__thaw_class_identity_\u{1e}ClsA";
        static B: &std::ffi::CStr = c"__thaw_class_identity_\u{1e}ClsB";
        let threads: Vec<_> = (0..3)
            .map(|_| {
                std::thread::spawn(|| {
                    clear_object_states();
                    thaw_arena::thaw_arena_enable_tracing();
                    for round in 0..20 {
                        let (marker, name, other) = if round % 2 == 0 { (A, c"ClsA", c"ClsB") } else { (B, c"ClsB", c"ClsA") };
                        let mut seen = std::collections::HashSet::new();
                        for _ in 0..64 {
                            let object = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
                            seen.insert(object as usize);
                            assert!(!unsafe { thaw_object_has_class_identity(object, name.as_ptr()) });
                            assert!(!unsafe { thaw_object_has_class_identity(object, other.as_ptr()) });
                            assert!(unsafe { thaw_object_set_class_identity_static(object, marker.as_ptr()) });
                            assert!(unsafe { thaw_object_has_class_identity(object, name.as_ptr()) });
                            assert!(!unsafe { thaw_object_has_class_identity(object, other.as_ptr()) });
                        }
                        thaw_arena::thaw_arena_reset();
                        // the freed addresses are reused next round by the other class
                        let again = thaw_arena::thaw_arena_alloc(16, 8) as usize;
                        let _ = (again, seen);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    /// A long-lived object keeps its class across many resets while the churn around it is reclaimed, on the tracing
    /// path.
    #[test]
    fn a_long_lived_object_keeps_its_class_across_many_resets() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let marker = class_marker("Leaf");
            let keeper = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
            assert!(unsafe { thaw_object_set_class_identity(keeper, marker.as_ptr()) });
            let _root = thaw_arena::ArenaRoot::new(keeper as usize);
            for round in 0..200 {
                for _ in 0..50 {
                    let churn = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
                    assert!(unsafe { thaw_object_set_class_identity(churn, marker.as_ptr()) });
                }
                thaw_arena::thaw_arena_reset();
                assert!(unsafe { thaw_object_has_class_identity(keeper, c"Leaf".as_ptr()) }, "round {round}");
            }
        })
        .join()
        .unwrap();
    }

    /// Shadow bytes of addresses the arena never handed out (live malloc'd objects, and addresses in and next to the
    /// gaps between bump chunks) survive a reset that reclaims their arena neighbours: the reclaimed ranges are
    /// exact, so the memset over them cannot reach these entries.
    #[test]
    fn shadow_entries_of_foreign_addresses_survive_a_neighbouring_reclaim() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let marker = class_marker("Leaf");
            let boxes: Vec<*const u8> = (0..64).map(|_| Box::leak(Box::new([0u64; 2])).as_ptr() as *const u8).collect();
            for _ in 0..40_000 {
                thaw_arena::thaw_arena_alloc(512, 8);
            }
            let mut foreign: Vec<usize> = boxes.iter().map(|&pointer| pointer as usize).collect();
            for gap in thaw_arena::foreign_addresses_between_chunks() {
                let aligned = gap & !7;
                foreign.extend([aligned, aligned + 8, aligned.saturating_sub(8)]);
            }
            assert!(foreign.len() > boxes.len(), "needs a gap between two chunks");
            foreign.sort_unstable();
            foreign.dedup();
            // arena objects around them, so reclaimed ranges sit next to the foreign addresses
            let arena_objects: Vec<usize> = (0..2_000).map(|_| thaw_arena::thaw_arena_alloc(16, 8) as usize).collect();
            for &address in foreign.iter().chain(&arena_objects) {
                assert!(unsafe { thaw_object_set_class_identity(address as *const u8, marker.as_ptr()) });
            }
            thaw_arena::thaw_arena_reset();
            for &address in &foreign {
                assert!(
                    unsafe { thaw_object_has_class_identity(address as *const u8, c"Leaf".as_ptr()) },
                    "identity of foreign address {address:#x} was wiped"
                );
            }
            for &address in &arena_objects {
                assert!(thaw_arena::was_reclaimed(address));
                assert!(!unsafe { thaw_object_has_class_identity(address as *const u8, c"Leaf".as_ptr()) });
            }
        })
        .join()
        .unwrap();
    }

    /// Each thread has its own table: an identity set on a worker is invisible to the spawning thread at the same
    /// address and survives the worker's own resets.
    #[test]
    fn workers_keep_independent_identity_tables() {
        clear_object_states();
        let marker = class_marker("Leaf");
        let local = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
        assert!(unsafe { thaw_object_set_class_identity(local, marker.as_ptr()) });
        let workers: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    thaw_arena::thaw_arena_enable_tracing();
                    let marker = class_marker("Leaf");
                    let object = thaw_arena::thaw_arena_alloc(16, 8) as *const u8;
                    assert!(unsafe { thaw_object_set_class_identity(object, marker.as_ptr()) });
                    let _root = thaw_arena::ArenaRoot::new(object as usize);
                    for _ in 0..20 {
                        thaw_arena::thaw_arena_alloc(16, 8);
                        thaw_arena::thaw_arena_reset();
                    }
                    assert!(unsafe { thaw_object_has_class_identity(object, c"Leaf".as_ptr()) });
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        assert!(unsafe { thaw_object_has_class_identity(local, c"Leaf".as_ptr()) });
    }
}

#[cfg(test)]
mod foreign_memory_reset_tests {
    use super::*;

    /// A live object that is not arena memory keeps its class identity and object state across a tracing reset even
    /// when its address lies between two real bump chunks (the addresses are only table keys here, never read).
    /// A thread that registers class identities gives its table back when it exits (the table lives in a
    /// `ManuallyDrop`, so the thread-exit guard must run).
    #[test]
    fn a_thread_that_registered_identities_frees_its_table_on_exit() {
        let before = IDENTITY_TEARDOWNS.load(std::sync::atomic::Ordering::SeqCst);
        std::thread::spawn(|| unsafe {
            let object = thaw_arena::thaw_arena_alloc(16, 8);
            assert!(thaw_object_set_class_identity_static(object, c"__thaw_class_identity_\u{1e}Teardown".as_ptr()));
            assert!(thaw_object_has_class_identity_static(object, c"Teardown".as_ptr()));
        })
        .join()
        .unwrap();
        assert!(IDENTITY_TEARDOWNS.load(std::sync::atomic::Ordering::SeqCst) > before);
    }

    /// The shadow-cursor fast path of `thaw_object_set_class_identity_static` must be invisible: the same random
    /// sequence of identity sets, queries, promotions to an own record, identity copies and clears gives the same
    /// answers with the cursor on and with it forced off.
    #[test]
    fn the_shadow_cursor_fast_path_matches_the_table_path_under_random_operations() {
        fn run(cursor_off: bool, seed: u64) -> Vec<u8> {
            std::thread::spawn(move || {
                CURSOR_OFF.with(|off| off.set(cursor_off));
                let mut state = seed;
                let mut next = move |bound: u64| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state % bound
                };
                let markers = [c"__thaw_class_identity_\u{1e}A", c"__thaw_class_identity_\u{1e}B\u{1f}A", c"__thaw_class_identity_\u{1e}C"];
                let names = [c"A", c"B", c"C"];
                let objects: Vec<*const u8> = (0..300).map(|_| thaw_arena::thaw_arena_alloc(16, 8).cast_const()).collect();
                let mut log = Vec::new();
                let mut sticky = 0usize;
                for _ in 0..6000 {
                    let object = objects[next(objects.len() as u64) as usize];
                    match next(12) {
                        0..=6 => {
                            if next(6) == 0 {
                                sticky = next(3) as usize;
                            }
                            let marker = markers[sticky];
                            // the same marker repeatedly exercises the last-marker fast path
                            for _ in 0..1 + next(8) {
                                log.push(u8::from(unsafe { thaw_object_set_class_identity_static(object, marker.as_ptr()) }));
                            }
                        }
                        7..=9 => {
                            for name in names {
                                log.push(u8::from(unsafe { thaw_object_has_class_identity_static(object, name.as_ptr()) }));
                            }
                        }
                        10 => OBJECT_CLASS_IDENTITIES.with(|stored| {
                            // promote to an own record (what a deleted field or a second marker does)
                            stored.borrow_mut().entry_mut(object as usize);
                        }),
                        _ => {
                            let target = objects[next(objects.len() as u64) as usize];
                            log.push(u8::from(unsafe { thaw_object_copy_class_identity(object, target) }));
                        }
                    }
                    if next(30) == 0 {
                        OBJECT_CLASS_IDENTITIES.with(|stored| stored.borrow_mut().clear());
                    }
                }
                log
            })
            .join()
            .unwrap()
        }
        for seed in [0x9E37_79B9_7F4A_7C15u64, 0xD1B5_4A32_D192_ED03, 0x1234_5678_9ABC_DEF1] {
            assert_eq!(run(false, seed), run(true, seed), "seed {seed:#x}");
        }
    }

    /// A stale cursor must not survive an object getting its own record: setting another class on that object
    /// afterwards has to reach the record (its ancestry then names the new class), not just the shadow byte.
    #[test]
    fn promoting_an_object_withdraws_the_shadow_cursor() {
        std::thread::spawn(|| unsafe {
            let a = c"__thaw_class_identity_\u{1e}A";
            let b = c"__thaw_class_identity_\u{1e}B";
            let objects: Vec<*const u8> = (0..6).map(|_| thaw_arena::thaw_arena_alloc(16, 8).cast_const()).collect();
            let [x, w, v, u, _, _] = objects[..] else { unreachable!() };
            assert!(thaw_object_set_class_identity_static(x, a.as_ptr()));
            assert!(thaw_object_set_class_identity_static(w, b.as_ptr()));
            // the second B set makes B the last marker; the third publishes the cursor
            assert!(thaw_object_set_class_identity_static(v, b.as_ptr()));
            assert!(thaw_object_set_class_identity_static(u, b.as_ptr()));
            assert!(SHADOW_CURSOR.with(|cursor| !cursor.get().1.is_null()), "the cursor is published");
            OBJECT_CLASS_IDENTITIES.with(|stored| {
                stored.borrow_mut().entry_mut(x as usize);
            });
            assert!(SHADOW_CURSOR.with(|cursor| cursor.get().1.is_null()), "promotion withdraws it");
            assert!(thaw_object_set_class_identity_static(x, b.as_ptr()));
            assert!(thaw_object_has_class_identity_static(x, c"B".as_ptr()));
        })
        .join()
        .unwrap();
    }

    /// Every table operation that can end the plain-table state (or drop a shadow page) must withdraw the published
    /// cursor. Each case republishes it, runs one operation, and asserts it is gone, so removing any one
    /// `invalidate_shadow_cursor()` fails exactly its own case.
    #[test]
    fn each_identity_table_mutation_withdraws_the_shadow_cursor() {
        fn publish(objects: &[*const u8]) {
            let a = c"__thaw_class_identity_\u{1e}A";
            for object in objects {
                assert!(unsafe { thaw_object_set_class_identity_static(*object, a.as_ptr()) });
            }
            assert!(SHADOW_CURSOR.with(|cursor| !cursor.get().1.is_null()), "the cursor is published");
        }
        fn withdrawn(case: &str) {
            assert!(SHADOW_CURSOR.with(|cursor| cursor.get().1.is_null()), "{case} withdraws the cursor");
        }
        std::thread::spawn(|| unsafe {
            let objects: Vec<*const u8> = (0..8).map(|_| thaw_arena::thaw_arena_alloc(16, 8).cast_const()).collect();
            let table = |op: &dyn Fn(&mut IdentityTable)| OBJECT_CLASS_IDENTITIES.with(|stored| op(&mut stored.borrow_mut()));

            publish(&objects[..4]);
            assert!(thaw_object_copy_class_identity(objects[1], objects[5]));
            withdrawn("copy_compact");

            publish(&objects[..4]);
            table(&|t| t.retain(|_| true));
            withdrawn("retain");

            publish(&objects[..4]);
            table(&|t| t.prune_reclaimed());
            withdrawn("prune_reclaimed");

            publish(&objects[..4]);
            table(&|t| t.clear());
            withdrawn("clear");

            // last: a misaligned address lands in the `wide` map, so the table is no longer plain afterwards
            publish(&objects[..4]);
            let a = c"__thaw_class_identity_\u{1e}A";
            assert!(thaw_object_set_class_identity_static(objects[6].add(1), a.as_ptr()));
            withdrawn("set_identity (a wide entry)");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn identity_and_state_of_a_foreign_address_between_chunks_survive_a_reset() {
        std::thread::spawn(|| {
            clear_object_states();
            thaw_arena::thaw_arena_enable_tracing();
            let marker = std::ffi::CString::new("__thaw_class_identity_\u{1e}Leaf").unwrap();
            // several chunks (bump chunks grow), so a descending dead run spans chunk boundaries
            for _ in 0..40_000 {
                thaw_arena::thaw_arena_alloc(512, 8);
            }
            let gaps = thaw_arena::foreign_addresses_between_chunks();
            assert!(!gaps.is_empty(), "needs a gap between two chunks");
            for &gap in &gaps {
                let object = gap as *const u8;
                assert!(unsafe { thaw_object_set_class_identity(object, marker.as_ptr()) });
                assert!(thaw_object_set_state(object, 1));
                assert!(!thaw_object_state(object, 3));
            }
            thaw_arena::thaw_arena_reset();
            for &gap in &gaps {
                let object = gap as *const u8;
                assert!(!thaw_arena::was_reclaimed(gap));
                assert!(unsafe { thaw_object_has_class_identity(object, c"Leaf".as_ptr()) }, "identity of {gap:#x} lost");
                assert!(!thaw_object_state(object, 3), "state of {gap:#x} lost");
            }
        })
        .join()
        .unwrap();
    }
}
