// Byte-buffer <-> string encode/decode for `Buffer.from(str, enc)` and
// `buf.toString(enc)`. A byte buffer is a native number array (`f64`
// element slots, each a `u8` value); these read/write that layout the
// same way `arrays.rs` does. `include!`d into `lib.rs` after `arrays.rs`,
// so `native_array_length` / `arena_c_string` / the arena are in scope.

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_decode_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn encode_bytes(bytes: &[u8], encoding: &str) -> String {
    match encoding {
        "hex" => {
            let mut out = String::with_capacity(bytes.len() * 2);
            for byte in bytes {
                out.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
                out.push(char::from_digit((byte & 0xf) as u32, 16).unwrap());
            }
            out
        }
        "base64" | "base64url" => {
            let url = encoding == "base64url";
            let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
            for chunk in bytes.chunks(3) {
                let b = [
                    chunk[0],
                    *chunk.get(1).unwrap_or(&0),
                    *chunk.get(2).unwrap_or(&0),
                ];
                let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
                for i in 0..4 {
                    if i <= chunk.len() {
                        out.push(BASE64_ALPHABET[((n >> (18 - i * 6)) & 0x3f) as usize] as char);
                    } else if !url {
                        out.push('=');
                    }
                }
            }
            if url {
                out = out.replace('+', "-").replace('/', "_");
            }
            out
        }
        "utf16le" | "utf-16le" | "ucs2" | "ucs-2" => String::from_utf16_lossy(
            &bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect::<Vec<_>>(),
        ),
        "ascii" => bytes.iter().map(|&b| (b & 0x7f) as char).collect(),
        "latin1" | "binary" => bytes.iter().map(|&b| b as char).collect(),
        // "utf8" / "utf-8" / anything else: lossy UTF-8 decode.
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn decode_string(text: &[u8], encoding: &str) -> Vec<u8> {
    match encoding {
        "hex" => {
            let mut bytes = Vec::with_capacity(text.len() / 2);
            for pair in text.as_chunks::<2>().0 {
                let (Some(high), Some(low)) = ((pair[0] as char).to_digit(16), (pair[1] as char).to_digit(16)) else {
                    break;
                };
                bytes.push(((high << 4) | low) as u8);
            }
            bytes
        }
        "base64" | "base64url" => {
            let cleaned: Vec<u8> = text
                .iter()
                .copied()
                .map(|b| match b {
                    b'-' => b'+',
                    b'_' => b'/',
                    other => other,
                })
                .filter_map(base64_decode_value)
                .collect();
            let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);
            for chunk in cleaned.chunks(4) {
                if chunk.len() < 2 {
                    break;
                }
                let n = chunk
                    .iter()
                    .enumerate()
                    .fold(0u32, |acc, (i, &v)| acc | (u32::from(v) << (18 - i * 6)));
                out.push((n >> 16) as u8);
                if chunk.len() >= 3 {
                    out.push((n >> 8) as u8);
                }
                if chunk.len() >= 4 {
                    out.push(n as u8);
                }
            }
            out
        }
        "utf16le" | "utf-16le" | "ucs2" | "ucs-2" => {
            wtf8_decode_utf16(text).into_iter().flat_map(u16::to_le_bytes).collect()
        }
        "latin1" | "binary" | "ascii" => wtf8_decode_utf16(text).into_iter().map(|unit| unit as u8).collect(),
        _ => wtf8_to_well_formed(text),
    }
}

// A byte buffer is a pointer to a `ByteView` record over a shared `ByteStore`
// (the `ArrayBuffer`): one `u8` per byte. The compiled Buffer value is the
// ordinary array handle cell whose "data" word points at this record, so
// `.length` (record word 0) and every `compile_array_data` unwrap keep working.
// `subarray`/`slice` create a second record over the same store.

/// The backing store: an `ArrayBuffer`'s bytes.
#[repr(C)]
struct ByteStore {
    data: *mut u8,
    len: usize,
    /// The owner's pin id of a store that a JS `ArrayBuffer` owns (`thaw_bytes_from_external`), else 0.
    js: u64,
    /// `STORE_DETACHED` / `STORE_TRACKED`.
    flags: u64,
    /// The `ArrayBuffer` view of this store, created once so `buf.buffer === buf.buffer`.
    ab_view: *mut ByteView,
    /// Every view of a tracked store, newest first (`ByteView::next`): `transfer()` and `resize()` update all of them.
    views: *mut ByteView,
    /// `maxByteLength` of a resizable `ArrayBuffer` (its bytes are reserved inline up to here).
    max: usize,
}

/// `ab.transfer()` moved the bytes out: every view of the store reads length 0.
const STORE_DETACHED: u64 = 1;
/// The store is an `ArrayBuffer` (or has exposed one): its views are linked in `ByteStore::views`.
const STORE_TRACKED: u64 = 2;
/// A resizable `ArrayBuffer` (`ByteStore::max` is its `maxByteLength`, possibly 0).
const STORE_RESIZABLE: u64 = 4;
/// A single-thread `SharedArrayBuffer` store: it grows but never shrinks or detaches; `console_info` field 8 answers 1 for it.
const STORE_SAB: u64 = 32;
/// A view without an explicit length over a resizable store follows the store's length (`new Uint8Array(rab)`).
const BYTE_VIEW_TRACKING: u64 = 16;
/// A fixed-length view that a shrunk resizable store no longer covers: it reads length 0 until the store grows back.
const BYTE_VIEW_OUT_OF_BOUNDS: u64 = 32;
/// The store's bytes live outside the arena (`ByteStore::data` is a separate allocation released when the store's
/// records are reclaimed): stores above `EXTERNAL_THRESHOLD`, so a big buffer neither bloats an arena block nor gets
/// scanned as pointers.
const STORE_EXTERNAL: u64 = 8;
/// A `SharedArrayBuffer`: `ByteStore::js` is the id of a refcounted `shared_store` block (outside every arena) that other
/// threads' records share; reclaiming the record releases one reference.
const STORE_SHARED: u64 = 16;
/// Stores larger than this are allocated outside the arena.
const EXTERNAL_THRESHOLD: usize = 256 << 10;
/// The largest `maxByteLength` of a native resizable `ArrayBuffer` (the bytes are reserved up front; untouched pages cost nothing).
const MAX_RESIZABLE_BYTES: usize = 1 << 32;

/// A view record. `len` is first so `[len]...` readers see the length; `tag` is
/// `BYTE_VIEW_MAGIC | flags`, which tells a record from an `f64`-slot array (whose
/// first element would have to be exactly that NaN payload).
#[repr(C)]
struct ByteView {
    len: usize,
    tag: u64,
    base: *mut u8,
    store: *mut ByteStore,
    /// The next view of the same tracked store.
    next: *mut ByteView,
    /// The length the view was created with: a fixed-length view over a resizable store comes back in bounds
    /// when the store grows again (`resize()` restores `len` from here).
    fixed_len: usize,
}

/// Links `view` into its store's view list when the store is tracked.
unsafe fn register_view(view: *mut ByteView) {
    let store = unsafe { &mut *(*view).store };
    if store.flags & STORE_TRACKED != 0 {
        unsafe { (*view).next = store.views };
        store.views = view;
    }
}

const BYTE_VIEW_MAGIC: u64 = 0x7FF8_5EED_B17E_B100;
const BYTE_VIEW_FLAG_MASK: u64 = 0xFF;
/// Bits 6-7 of a typed array view's tag hold log2 of its element width (a view's `len` counts elements, so a
/// resize needs the width to recompute it).
const BYTE_VIEW_WIDTH_SHIFT: u32 = 6;

fn view_width(view: &ByteView) -> usize {
    1 << ((view.tag >> BYTE_VIEW_WIDTH_SHIFT) & 3)
}

fn width_tag(width: usize) -> u64 {
    u64::from(width.trailing_zeros() & 3) << BYTE_VIEW_WIDTH_SHIFT
}
/// A `Buffer` (as opposed to a plain `Uint8Array`): `slice` shares.
const BYTE_VIEW_BUFFER: u64 = 1;
/// The whole backing store as an `ArrayBuffer` (`buf.buffer`): `slice` copies and
/// `Buffer.from` / `new Uint8Array` over it share.
const BYTE_VIEW_ARRAY_BUFFER: u64 = 2;
/// A `DataView` over a range of the backing store.
const BYTE_VIEW_DATAVIEW: u64 = 4;
/// An `ArrayBuffer` whose contents were moved out by `transfer()`.
const BYTE_VIEW_DETACHED: u64 = 8;

unsafe fn is_byte_view(ptr: *const u8) -> bool {
    !ptr.is_null() && (unsafe { ptr.add(8).cast::<u64>().read_unaligned() } & !BYTE_VIEW_FLAG_MASK) == BYTE_VIEW_MAGIC
}

/// `ptr` as a view record: a record passes through, an `f64`-slot array (a value
/// whose static type was erased on the way) is narrowed into a fresh one.
unsafe fn coerce_view(ptr: *const u8) -> *const ByteView {
    if ptr.is_null() || unsafe { is_byte_view(ptr) } {
        return ptr.cast();
    }
    unsafe { thaw_bytes_from_array(ptr) }.cast()
}

fn view_flags(view: &ByteView) -> u64 {
    view.tag & BYTE_VIEW_FLAG_MASK
}

unsafe fn alloc_byte_owner(len: usize, flags: u64) -> *mut u8 {
    unsafe { alloc_byte_owner_cap(len, len, flags, 0, false) }
}

thread_local! {
    /// Out-of-arena store bytes: the owning view record (the arena allocation that tells when the store is
    /// reclaimed), the bytes and their size.
    static EXTERNAL_STORES: std::cell::RefCell<Vec<(usize, *mut u8, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// `THAW_ARENA_STATS` counters: stores allocated / freed, bytes live now and at the peak.
    static EXTERNAL_COUNTS: std::cell::Cell<[u64; 5]> = const { std::cell::Cell::new([0; 5]) };
    static EXTERNAL_STATS_REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn count_external(allocated: bool, bytes: usize) {
    EXTERNAL_COUNTS.with(|counts| {
        let mut c = counts.get();
        if allocated {
            c[0] += 1;
            c[2] += bytes as u64;
            c[4] = c[4].max(c[2] - c[3]);
        } else {
            c[1] += 1;
            c[3] += bytes as u64;
        }
        counts.set(c);
    });
}

fn external_stats(sink: &mut thaw_arena::StatsSink) {
    let c = EXTERNAL_COUNTS.try_with(|c| c.get()).unwrap_or([0; 5]);
    sink.add("bytes", "external_allocs", c[0]);
    sink.add("bytes", "external_frees", c[1]);
    sink.add("bytes", "external_live", c[2] - c[3]);
    sink.add("bytes", "external_peak", c[4]);
}

/// Arena reset hook: frees the out-of-arena bytes of every store whose records were reclaimed (all of them on a
/// non-tracing reset, the terminal cleanup).
fn release_external_stores(tracing: bool) {
    let dead: Vec<(usize, *mut u8, usize)> = EXTERNAL_STORES.with(|stores| {
        let mut stores = stores.borrow_mut();
        let (dead, live): (Vec<_>, Vec<_>) = std::mem::take(&mut *stores)
            .into_iter()
            .partition(|&(record, _, _)| !tracing || thaw_arena::was_reclaimed(record));
        *stores = live;
        dead
    });
    for (_, data, cap) in dead {
        // SAFETY: allocated in `alloc_byte_owner_cap` with exactly this layout.
        unsafe { std::alloc::dealloc(data, std::alloc::Layout::from_size_align_unchecked(cap, 16)) };
        count_external(false, cap);
    }
}

thread_local! {
    /// (owning record, shared block id) of every `SharedArrayBuffer` record of this thread.
    static SHARED_STORES: std::cell::RefCell<Vec<(usize, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn release_shared_stores(tracing: bool) {
    let dead: Vec<u64> = SHARED_STORES.with(|stores| {
        let mut stores = stores.borrow_mut();
        let (dead, live): (Vec<_>, Vec<_>) =
            std::mem::take(&mut *stores).into_iter().partition(|&(record, _)| !tracing || thaw_arena::was_reclaimed(record));
        *stores = live;
        dead.into_iter().map(|(_, id)| id).collect()
    });
    for id in dead {
        thaw_shared_release(id as f64);
    }
}

/// An `ArrayBuffer` record over the shared block `id`, which this record owns one reference of.
unsafe fn alloc_shared_record(id: u64) -> *mut u8 {
    let header = (std::mem::size_of::<ByteView>() + std::mem::size_of::<ByteStore>()).next_multiple_of(16);
    let block = thaw_arena::thaw_arena_alloc(header, 16);
    let data = thaw_shared_ptr(id as f64);
    if block.is_null() || data.is_null() {
        thaw_shared_release(id as f64);
        return std::ptr::null_mut();
    }
    let len = thaw_shared_len(id as f64) as usize;
    let view = block.cast::<ByteView>();
    let store = unsafe { block.add(std::mem::size_of::<ByteView>()) }.cast::<ByteStore>();
    unsafe {
        store.write(ByteStore {
            data,
            len,
            js: id,
            flags: STORE_TRACKED | STORE_SHARED | STORE_SAB,
            ab_view: view,
            views: view,
            max: 0,
        });
        view.write(ByteView {
            len,
            tag: BYTE_VIEW_MAGIC | BYTE_VIEW_ARRAY_BUFFER,
            base: data,
            store,
            next: std::ptr::null_mut(),
            fixed_len: len,
        });
    }
    thaw_arena::register_reset_hook(release_shared_stores);
    SHARED_STORES.with(|stores| stores.borrow_mut().push((block as usize, id)));
    block
}

/// `new SharedArrayBuffer(n)`: the bytes live in a refcounted block other threads can share.
#[no_mangle]
pub extern "C" fn thaw_sab_alloc(len: f64) -> *mut u8 {
    let len = if len.is_finite() && len > 0.0 { len as usize } else { 0 };
    let id = thaw_shared_alloc(len as f64, 0.0) as u64;
    if id == 0 {
        return std::ptr::null_mut();
    }
    unsafe { alloc_shared_record(id) }
}

/// A message carries the buffer to another thread: the id of its shared block with one more reference taken (the
/// receiver's `thaw_sab_from_id` consumes it); 0 for a buffer that is not shared.
///
/// # Safety
///
/// `buffer` must be a byte view record.
#[no_mangle]
pub unsafe extern "C" fn thaw_sab_share(buffer: *const u8) -> f64 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else { return 0.0 };
    let store = unsafe { &*view.store };
    if store.flags & STORE_SHARED == 0 || thaw_shared_retain(store.js as f64) == 0.0 {
        return 0.0;
    }
    store.js as f64
}

/// The receiving thread's `SharedArrayBuffer` over a block `thaw_sab_share` retained.
#[no_mangle]
pub extern "C" fn thaw_sab_from_id(id: f64) -> *mut u8 {
    unsafe { alloc_shared_record(id as u64) }
}

/// Like `alloc_byte_owner`, reserving `cap` bytes (`max` > 0: a resizable `ArrayBuffer` of that `maxByteLength`).
/// A store above `EXTERNAL_THRESHOLD` keeps its bytes outside the arena.
unsafe fn alloc_byte_owner_cap(len: usize, cap: usize, flags: u64, max: usize, resizable: bool) -> *mut u8 {
    let header = (std::mem::size_of::<ByteView>() + std::mem::size_of::<ByteStore>()).next_multiple_of(16);
    let external = cap > EXTERNAL_THRESHOLD;
    let Some(total) = header.checked_add(if external { 0 } else { cap }) else {
        return std::ptr::null_mut();
    };
    let block = thaw_arena::thaw_arena_alloc(total.max(header + 1), 16);
    if block.is_null() {
        return block;
    }
    let view = block.cast::<ByteView>();
    let store = unsafe { block.add(std::mem::size_of::<ByteView>()) }.cast::<ByteStore>();
    let data = if external {
        let Ok(layout) = std::alloc::Layout::from_size_align(cap, 16) else {
            return std::ptr::null_mut();
        };
        let data = unsafe { std::alloc::alloc_zeroed(layout) };
        if data.is_null() {
            return data;
        }
        thaw_arena::register_reset_hook(release_external_stores);
        if thaw_arena::stats_enabled() && !EXTERNAL_STATS_REGISTERED.with(|r| r.replace(true)) {
            thaw_arena::register_stats_provider(external_stats);
        }
        count_external(true, cap);
        // The bytes are invisible to the arena's own volume count; without this a churn of big stores never resets.
        thaw_arena::note_external_bytes(cap);
        EXTERNAL_STORES.with(|stores| stores.borrow_mut().push((block as usize, data, cap)));
        data
    } else {
        let data = unsafe { block.add(header) };
        unsafe { data.write_bytes(0, cap) };
        data
    };
    let tracked = flags & BYTE_VIEW_ARRAY_BUFFER != 0;
    unsafe {
        store.write(ByteStore {
            data,
            len,
            js: 0,
            flags: (if tracked { STORE_TRACKED } else { 0 })
                | (if resizable { STORE_RESIZABLE } else { 0 })
                | (if external { STORE_EXTERNAL } else { 0 }),
            ab_view: if tracked { view } else { std::ptr::null_mut() },
            views: if tracked { view } else { std::ptr::null_mut() },
            max,
        });
        view.write(ByteView {
            len,
            tag: BYTE_VIEW_MAGIC | flags,
            base: data,
            store,
            next: std::ptr::null_mut(),
            fixed_len: len,
        });
    }
    block
}

unsafe fn new_byte_view(parent: *const u8, start: usize, len: usize) -> *mut u8 {
    let parent = unsafe { coerce_view(parent) };
    let block = thaw_arena::thaw_arena_alloc(std::mem::size_of::<ByteView>(), 8);
    if block.is_null() || parent.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        let parent = &*parent;
        block.cast::<ByteView>().write(ByteView {
            len,
            tag: parent.tag,
            base: parent.base.add(start),
            store: parent.store,
            next: std::ptr::null_mut(),
            fixed_len: len,
        });
        register_view(block.cast());
    }
    block
}

unsafe fn view_bytes<'a>(view: *const u8) -> Option<&'a [u8]> {
    let view = unsafe { coerce_view(view).as_ref() }?;
    Some(unsafe { std::slice::from_raw_parts(view.base, view.len) })
}

unsafe fn view_bytes_mut<'a>(view: *mut u8) -> Option<&'a mut [u8]> {
    let view = unsafe { coerce_view(view).as_ref() }?;
    Some(unsafe { std::slice::from_raw_parts_mut(view.base, view.len) })
}

unsafe fn read_byte_array(array: *const u8) -> Option<Vec<u8>> {
    unsafe { view_bytes(array) }.map(<[u8]>::to_vec)
}

unsafe fn write_byte_array(bytes: &[u8]) -> *mut u8 {
    let output = unsafe { alloc_byte_owner(bytes.len(), BYTE_VIEW_BUFFER) };
    if let Some(target) = unsafe { view_bytes_mut(output) } {
        target.copy_from_slice(bytes);
    }
    output
}

fn encoding_str(encoding: *const c_char) -> String {
    if encoding.is_null() {
        return "utf8".to_string();
    }
    unsafe { CStr::from_ptr(encoding) }
        .to_string_lossy()
        .to_ascii_lowercase()
}

#[no_mangle]
/// `buf.toString(encoding)` -- a native number array of `u8` values
/// rendered as a string. `encoding` may be null (defaults to `utf8`).
///
/// # Safety
///
/// `array` must point to a Thaw array of `f64` element slots; `encoding`
/// must be null or a valid NUL-terminated C string.
pub unsafe extern "C" fn thaw_bytes_to_string(
    array: *const u8,
    encoding: *const c_char,
) -> *const c_char {
    let Some(bytes) = (unsafe { read_byte_array(array) }) else {
        return std::ptr::null();
    };
    let text = encode_bytes(&bytes, &encoding_str(encoding));
    arena_c_string(&text).map_or(std::ptr::null(), |value| value.cast())
}

#[no_mangle]
/// `Buffer.from(str, encoding)` -- a string decoded into a native number
/// array of `u8` values. `encoding` may be null (defaults to `utf8`).
///
/// # Safety
///
/// `text` / `encoding` must be null or valid native or NUL-terminated strings.
pub unsafe extern "C" fn thaw_bytes_from_string(
    text: *const c_char,
    encoding: *const c_char,
) -> *mut u8 {
    if text.is_null() {
        return std::ptr::null_mut();
    }
    let bytes = decode_string(unsafe { CStr::from_ptr(text) }.to_bytes(), &encoding_str(encoding));
    unsafe { write_byte_array(&bytes) }
}

/// Decode the default base64 alphabet only as far as the destination can
/// hold complete chunks. Positions are UTF-16 code-unit offsets in `text`.
fn decode_set_from_base64(text: &[u16], max_length: usize) -> (usize, Vec<u8>) {
    if max_length == 0 {
        return (0, Vec::new());
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4];
    let mut chunk_length = 0;
    let mut index = 0;
    let mut read = 0;
    while index < text.len() {
        // The five ASCII whitespace code units in SkipAsciiWhitespace.
        if matches!(text[index], 0x09 | 0x0a | 0x0c | 0x0d | 0x20) {
            index += 1;
            continue;
        }
        if text[index] == u16::from(b'=') && (chunk_length == 2 || chunk_length == 3) {
            let mut tail = index + 1;
            while tail < text.len() && matches!(text[tail], 0x09 | 0x0a | 0x0c | 0x0d | 0x20) {
                tail += 1;
            }
            if chunk_length == 2 && tail < text.len() && text[tail] == u16::from(b'=') {
                tail += 1;
            }
            while tail < text.len() && matches!(text[tail], 0x09 | 0x0a | 0x0c | 0x0d | 0x20) {
                tail += 1;
            }
            if tail == text.len() {
                let n = (u32::from(chunk[0]) << 18)
                    | (u32::from(chunk[1]) << 12)
                    | (u32::from(chunk[2]) << 6);
                bytes.push((n >> 16) as u8);
                if chunk_length == 3 {
                    bytes.push((n >> 8) as u8);
                }
                return (text.len(), bytes);
            }
        }
        let Some(value) = u8::try_from(text[index]).ok().and_then(base64_decode_value) else {
            // ponytail: Add setFrom SyntaxError/options validation with a separate decoder contract;
            // the generic Buffer decoder remains permissive.
            index += 1;
            continue;
        };
        index += 1;
        let remaining = max_length - bytes.len();
        if (remaining == 1 && chunk_length == 2)
            || (remaining == 2 && chunk_length == 3)
        {
            return (read, bytes);
        }
        chunk[chunk_length] = value;
        chunk_length += 1;
        if chunk_length == 4 {
            let n = (u32::from(chunk[0]) << 18)
                | (u32::from(chunk[1]) << 12)
                | (u32::from(chunk[2]) << 6)
                | u32::from(chunk[3]);
            bytes.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]);
            chunk_length = 0;
            read = index;
            if bytes.len() == max_length {
                return (read, bytes);
            }
        }
    }
    if chunk_length >= 2 {
        let n = (u32::from(chunk[0]) << 18)
            | (u32::from(chunk[1]) << 12)
            | (u32::from(chunk[2]) << 6);
        bytes.push((n >> 16) as u8);
        if chunk_length == 3 {
            bytes.push((n >> 8) as u8);
        }
    }
    (text.len(), bytes)
}

#[no_mangle]
/// `Uint8Array.prototype.setFromHex`/`setFromBase64`: decode `text` and
/// write its bytes into `array` from offset 0, up to the array's length.
/// Returns an arena object with adjacent `read` and `written` f64 fields.
///
/// # Safety
///
/// `array` must point to a Thaw array of `f64` element slots; `text` /
/// `encoding` must be null or a valid native or NUL-terminated string.
pub unsafe extern "C" fn thaw_bytes_set_from_string(
    array: *mut u8,
    text: *const c_char,
    encoding: *const c_char,
) -> *mut u8 {
    let result = thaw_arena::thaw_arena_alloc(16, 8);
    if result.is_null() {
        return result;
    }
    let (read, decoded) = if array.is_null() || text.is_null() {
        (0, Vec::new())
    } else if let Some(length) = unsafe { view_bytes(array) }.map(<[u8]>::len) {
        let source = unsafe { CStr::from_ptr(text) }.to_bytes();
        match encoding_str(encoding).as_str() {
            "base64" => decode_set_from_base64(&wtf8_decode_utf16(source), length),
            "hex" => {
                let mut decoded = decode_string(source, "hex");
                decoded.truncate(length);
                (decoded.len() * 2, decoded)
            }
            other => {
                let mut decoded = decode_string(source, other);
                decoded.truncate(length);
                (decoded.len(), decoded)
            }
        }
    } else {
        (0, Vec::new())
    };
    if let Some(target) = unsafe { view_bytes_mut(array) } {
        target[..decoded.len()].copy_from_slice(&decoded);
    }
    unsafe {
        result.cast::<f64>().write_unaligned(read as f64);
        result.add(8).cast::<f64>().write_unaligned(decoded.len() as f64);
    }
    result
}

#[no_mangle]
/// `Buffer.from(array)` for a `number[]` / byte buffer source -- a fresh
/// byte array holding each element truncated toward zero and taken mod
/// 256 (`300` -> `44`, `-1` -> `255`, `NaN` -> `0`), matching `Buffer`'s
/// own `ToUint8` element coercion. Always copies, so the result is
/// detached from the source array (also `Buffer.from(array)` semantics).
///
/// # Safety
///
/// `array` must point to a Thaw array of `f64` element slots.
pub unsafe extern "C" fn thaw_bytes_from_array(array: *const u8) -> *mut u8 {
    if unsafe { is_byte_view(array) } {
        return array.cast_mut();
    }
    let Some(length) = (unsafe { native_array_length(array) }) else {
        return std::ptr::null_mut();
    };
    let output = unsafe { alloc_byte_owner(length, BYTE_VIEW_BUFFER) };
    if let Some(target) = unsafe { view_bytes_mut(output) } {
        for (index, byte) in target.iter_mut().enumerate() {
            let slot = unsafe { array.add(8 + index * 8).cast::<f64>().read_unaligned() };
            *byte = slot as i64 as u8;
        }
    }
    output
}

#[no_mangle]
/// Widens a byte buffer into a fresh `[len][f64 slot...]` array buffer (the
/// layout every generic `number[]` operation reads). A copy.
///
/// # Safety
///
/// `buffer` must be null or a byte view record.
pub unsafe extern "C" fn thaw_bytes_to_array(buffer: *const u8) -> *mut u8 {
    if !buffer.is_null() && !unsafe { is_byte_view(buffer) } {
        return buffer.cast_mut();
    }
    let bytes = unsafe { view_bytes(buffer) }.unwrap_or_default();
    let output = thaw_arena::thaw_arena_alloc(8 + bytes.len() * 8, 8);
    if output.is_null() {
        return output;
    }
    unsafe { output.cast::<u64>().write(bytes.len() as u64) };
    for (index, &byte) in bytes.iter().enumerate() {
        unsafe { output.add(8 + index * 8).cast::<f64>().write_unaligned(f64::from(byte)) };
    }
    output
}

#[no_mangle]
/// Narrows the first `min(len, array.len)` slots of an `f64` array buffer
/// back into an existing byte buffer, in place (`ToUint8` per element).
///
/// # Safety
///
/// `buffer` must be a byte view record, `array` an `f64`-slot array buffer.
pub unsafe extern "C" fn thaw_bytes_store_array(buffer: *mut u8, array: *const u8) {
    let (Some(target), Some(length)) =
        (unsafe { view_bytes_mut(buffer) }, unsafe { native_array_length(array) })
    else {
        return;
    };
    for (index, byte) in target.iter_mut().enumerate().take(length) {
        let slot = unsafe { array.add(8 + index * 8).cast::<f64>().read_unaligned() };
        *byte = slot as i64 as u8;
    }
}

unsafe fn map_buffer_list(
    list: *const u8,
    convert: unsafe extern "C" fn(*const u8) -> *mut u8,
) -> *mut u8 {
    let Some(count) = (unsafe { native_array_length(list) }) else {
        return std::ptr::null_mut();
    };
    let output = thaw_arena::thaw_arena_alloc(8 + count * 8, 8);
    if output.is_null() {
        return output;
    }
    unsafe { output.cast::<u64>().write(count as u64) };
    for index in 0..count {
        let handle = unsafe { list.add(8 + index * 8).cast::<*const u8>().read() };
        let converted = if handle.is_null() {
            std::ptr::null_mut()
        } else {
            let data = unsafe { handle.cast::<*const u8>().read() };
            let converted = unsafe { convert(data) };
            let cell = thaw_arena::thaw_arena_alloc(16, 8);
            if !cell.is_null() {
                unsafe {
                    cell.cast::<*const u8>().write(converted);
                    cell.add(8).cast::<*const u8>().write(std::ptr::null());
                }
            }
            cell
        };
        unsafe { output.add(8 + index * 8).cast::<*mut u8>().write(converted) };
    }
    output
}

#[no_mangle]
/// A list of byte buffers as a list of `f64`-slot arrays (each element copied).
///
/// # Safety
///
/// `list` must be an array buffer of handles onto byte view records.
pub unsafe extern "C" fn thaw_bytes_widen_list(list: *const u8) -> *mut u8 {
    unsafe { map_buffer_list(list, thaw_bytes_to_array) }
}

#[no_mangle]
/// A list of `f64`-slot arrays as a list of byte buffers (each element copied).
///
/// # Safety
///
/// `list` must be an array buffer of handles onto `f64`-slot array buffers.
pub unsafe extern "C" fn thaw_bytes_narrow_list(list: *const u8) -> *mut u8 {
    unsafe { map_buffer_list(list, thaw_bytes_from_array) }
}

#[no_mangle]
/// Marks a fresh byte buffer as a plain `Uint8Array` (so `slice` copies).
///
/// # Safety
///
/// `buffer` must be null or a byte view record.
pub unsafe extern "C" fn thaw_bytes_as_u8(buffer: *mut u8) -> *mut u8 {
    if unsafe { is_byte_view(buffer) } {
        if let Some(view) = unsafe { buffer.cast::<ByteView>().as_mut() } {
            view.tag &= !BYTE_VIEW_BUFFER;
        }
    }
    buffer
}

#[no_mangle]
/// Gives `result` (a fresh byte buffer) the kind of `like`: a plain `Uint8Array` stays one through
/// `map` / `filter` / `toSorted` / `toReversed` / `with`, a `Buffer` stays a `Buffer`.
///
/// # Safety
///
/// `result` / `like` must be null or byte view records.
pub unsafe extern "C" fn thaw_bytes_retag_like(result: *mut u8, like: *const u8) -> *mut u8 {
    let like_is_buffer = unsafe { coerce_view(like).as_ref() }
        .is_some_and(|view| view_flags(view) & BYTE_VIEW_BUFFER != 0);
    if !like_is_buffer {
        return unsafe { thaw_bytes_as_u8(result) };
    }
    result
}

#[no_mangle]
/// `Buffer.from(buffer)`: a fresh copy that is a `Buffer`.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_clone(buffer: *const u8) -> *mut u8 {
    let bytes = unsafe { view_bytes(buffer) }.unwrap_or_default();
    unsafe { write_byte_array(bytes) }
}

#[no_mangle]
/// `structuredClone` of a native view: a fresh copy of the same kind (an `ArrayBuffer` stays one, a
/// `DataView` becomes a `DataView` over a copy of its range, a `Buffer` / `Uint8Array` stays that).
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_clone_kind(buffer: *const u8) -> *mut u8 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return std::ptr::null_mut();
    };
    let flags = view_flags(view);
    let bytes = unsafe { view_bytes(buffer) }.unwrap_or_default();
    let dataview = flags & BYTE_VIEW_DATAVIEW != 0;
    let kept = if dataview { BYTE_VIEW_ARRAY_BUFFER } else { flags & (BYTE_VIEW_BUFFER | BYTE_VIEW_ARRAY_BUFFER) };
    let output = unsafe { alloc_byte_owner(bytes.len(), kept) };
    if let Some(target) = unsafe { view_bytes_mut(output) } {
        target.copy_from_slice(bytes);
    }
    if dataview {
        return unsafe { thaw_dataview_new(output, f64::NAN, f64::NAN) };
    }
    output
}

#[no_mangle]
/// `buf.subarray(start, end)` / Buffer `slice`: a new view over the same
/// store. Indexes follow `relative_array_index` (negative counts from the
/// end, clamped).
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_subarray(buffer: *const u8, start: f64, end: f64) -> *mut u8 {
    let buffer = unsafe { coerce_view(buffer) }.cast::<u8>();
    let Some(len) = (unsafe { view_bytes(buffer) }).map(<[u8]>::len) else {
        return std::ptr::null_mut();
    };
    let start = relative_array_index(start, len);
    let end = relative_array_index(end, len).max(start);
    unsafe { new_byte_view(buffer, start, end - start) }
}

#[no_mangle]
/// `buf.fill(value, start, end)` for an already-encoded `pattern` (repeated and
/// truncated to the range; an empty pattern zero-fills). Indexes follow
/// `relative_array_index`.
///
/// # Safety
///
/// `buffer` / `pattern` must be byte view records.
pub unsafe extern "C" fn thaw_bytes_fill(buffer: *mut u8, pattern: *const u8, start: f64, end: f64) {
    let Some(target) = (unsafe { view_bytes_mut(buffer) }) else {
        return;
    };
    let pattern = unsafe { view_bytes(pattern) }.unwrap_or_default().to_vec();
    let start = relative_array_index(start, target.len());
    let end = relative_array_index(end, target.len()).max(start);
    let range = &mut target[start..end];
    if pattern.is_empty() {
        range.fill(0);
    } else if let [byte] = pattern.as_slice() {
        range.fill(*byte);
    } else {
        for (slot, byte) in range.iter_mut().zip(pattern.iter().cycle()) {
            *slot = *byte;
        }
    }
}

#[no_mangle]
/// In-place `buf.reverse()` (`order` 0) or numeric `buf.sort()` (`order` 1).
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_reorder(buffer: *mut u8, order: f64) {
    if let Some(bytes) = unsafe { view_bytes_mut(buffer) } {
        if order == 0.0 {
            bytes.reverse();
        } else {
            bytes.sort_unstable();
        }
    }
}

#[no_mangle]
/// `buf.buffer`: an `ArrayBuffer`-flagged view of the whole backing store.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_buffer(buffer: *const u8) -> *mut u8 {
    let buffer = unsafe { coerce_view(buffer) };
    let Some(view) = (unsafe { buffer.as_ref() }) else {
        return std::ptr::null_mut();
    };
    let store = unsafe { &mut *view.store };
    if !store.ab_view.is_null() {
        return store.ab_view.cast();
    }
    let block = thaw_arena::thaw_arena_alloc(std::mem::size_of::<ByteView>(), 8);
    if block.is_null() {
        return block;
    }
    // The store now has an `ArrayBuffer`, so it can be transferred: track its views from here on (the view that
    // exposed it first, then the `ArrayBuffer` itself).
    let first = store.flags & STORE_TRACKED == 0;
    store.flags |= STORE_TRACKED;
    let detached = store.flags & STORE_DETACHED != 0;
    unsafe {
        block.cast::<ByteView>().write(ByteView {
            len: if detached { 0 } else { store.len },
            tag: BYTE_VIEW_MAGIC | BYTE_VIEW_ARRAY_BUFFER | if detached { BYTE_VIEW_DETACHED } else { 0 },
            base: store.data,
            store: view.store,
            next: std::ptr::null_mut(),
            fixed_len: store.len,
        });
        if first {
            register_view(buffer.cast_mut());
        }
        register_view(block.cast());
    }
    store.ab_view = block.cast();
    block
}

#[no_mangle]
/// `new Uint8Array(source, byteOffset, length)` (`kind` 0) and `Buffer.from(source,
/// byteOffset, length)` (`kind` 1): over an `ArrayBuffer` (`buf.buffer`) the result
/// shares its memory; over a `Buffer` / `Uint8Array` it is a copy. A `NaN` offset or
/// length means "omitted".
///
/// # Safety
///
/// `source` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_from_buffer_like(
    source: *const u8,
    byte_offset: f64,
    length: f64,
    kind: f64,
) -> *mut u8 {
    let source = unsafe { coerce_view(source) };
    let Some(view) = (unsafe { source.as_ref() }) else {
        return std::ptr::null_mut();
    };
    let flags = if kind != 0.0 { BYTE_VIEW_BUFFER } else { 0 };
    let result = if view_flags(view) & BYTE_VIEW_ARRAY_BUFFER != 0 {
        let available = view.len;
        let start = if byte_offset.is_nan() { 0 } else { (byte_offset.max(0.0) as usize).min(available) };
        let count = if length.is_nan() { available - start } else { (length.max(0.0) as usize).min(available - start) };
        let created = unsafe { new_byte_view(source.cast(), start, count) };
        if length.is_nan() && unsafe { (*view.store).flags } & STORE_RESIZABLE != 0 {
            if let Some(made) = unsafe { created.cast::<ByteView>().as_mut() } {
                made.tag |= BYTE_VIEW_TRACKING;
            }
        }
        created
    } else {
        let bytes = unsafe { view_bytes(source.cast()) }.unwrap_or_default();
        let start = if byte_offset.is_nan() { 0 } else { (byte_offset.max(0.0) as usize).min(bytes.len()) };
        let count = if length.is_nan() { bytes.len() - start } else { (length.max(0.0) as usize).min(bytes.len() - start) };
        let output = unsafe { alloc_byte_owner(count, flags) };
        if let Some(target) = unsafe { view_bytes_mut(output) } {
            target.copy_from_slice(&bytes[start..start + count]);
        }
        output
    };
    if let Some(view) = unsafe { result.cast::<ByteView>().as_mut() } {
        view.tag = BYTE_VIEW_MAGIC | flags | (view.tag & BYTE_VIEW_TRACKING);
    }
    result
}

#[no_mangle]
/// `slice`: a shared view for a `Buffer`, a copy for a plain `Uint8Array`.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_slice(buffer: *const u8, start: f64, end: f64) -> *mut u8 {
    let buffer_flag = unsafe { coerce_view(buffer).as_ref() }
        .is_some_and(|view| view_flags(view) & BYTE_VIEW_BUFFER != 0);
    if buffer_flag {
        unsafe { thaw_bytes_subarray(buffer, start, end) }
    } else {
        unsafe { thaw_bytes_slice_copy(buffer, start, end) }
    }
}

#[no_mangle]
/// `Uint8Array.prototype.slice`: a copy of the range.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_slice_copy(buffer: *const u8, start: f64, end: f64) -> *mut u8 {
    let Some(bytes) = (unsafe { view_bytes(buffer) }) else {
        return std::ptr::null_mut();
    };
    let start = relative_array_index(start, bytes.len());
    let end = relative_array_index(end, bytes.len()).max(start);
    let flags = unsafe { coerce_view(buffer).as_ref() }.map_or(0, view_flags);
    let output = unsafe { alloc_byte_owner(end - start, flags) };
    if let Some(target) = unsafe { view_bytes_mut(output) } {
        target.copy_from_slice(&bytes[start..end]);
    }
    // `sab.slice()` is a `SharedArrayBuffer` again.
    if unsafe { coerce_view(buffer).as_ref() }.is_some_and(|view| flags & BYTE_VIEW_ARRAY_BUFFER != 0 && unsafe { (*view.store).flags } & STORE_SAB != 0) {
        if let Some(view) = unsafe { coerce_view(output).as_ref() } {
            unsafe { (*view.store).flags |= STORE_SAB };
        }
    }
    output
}

/// Element width in bytes for a `thaw_bytes_read`/`write` `width`/`kind`
/// pair; `None` for an unsupported combination. The fixed-name
/// accessors (`readUInt16BE` &c, `bytes_numeric_accessor`) only ever
/// pass 1/2/4 (int) or 4/8 (float); `readUIntLE`/`readIntBE` &c's
/// variable-width, integer-only sibling
/// (`bytes_variable_width_accessor`) can pass any of 1-6 (Node's own
/// `byteLength` range -- 7-8 would need a real `BigInt` native type
/// Thaw doesn't have, so `readUIntLE`/`writeUIntLE` &c go no further
/// than 6, and this validates that even though `decode_scalar`/
/// `encode_scalar` below happen to also work for 7/8).
fn accessor_width(width: f64) -> Option<usize> {
    match width as u32 {
        1..=6 | 8 => Some(width as usize),
        _ => None,
    }
}

/// Reassembles `width` little-endian bytes (already byte-swapped by the
/// caller if the accessor was big-endian) into the number the accessor
/// `kind` (0 = unsigned int, 1 = signed int, 2 = float) names. Integer
/// widths other than the fixed accessors' 1/2/4/8 (i.e. 3/5/6, from
/// `readUIntLE`/`readIntBE` &c) decode via the same generic bit
/// pattern -- `buf` is already zero-padded to 8 bytes above `le.len()`,
/// so treating it as a `u64` directly gives the correct unsigned value
/// for any length up to 8, and sign-extending from the *actual* bit
/// width (not always 64) gives the correct signed value.
fn decode_scalar(le: &[u8], kind: u32) -> f64 {
    let mut buf = [0u8; 8];
    buf[..le.len()].copy_from_slice(le);
    match (kind, le.len()) {
        (2, 4) => f64::from(f32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]])),
        (2, 8) => f64::from_le_bytes(buf),
        (1, len @ 1..=8) => sign_extend_from_width(u64::from_le_bytes(buf), len) as f64,
        (_, 1..=8) => u64::from_le_bytes(buf) as f64,
        _ => 0.0,
    }
}

/// Sign-extends the low `width` bytes of `raw` (already zero-extended
/// to 64 bits) from that width's own sign bit out to a full `i64`.
fn sign_extend_from_width(raw: u64, width: usize) -> i64 {
    let shift = 64 - (width * 8) as u32;
    ((raw << shift) as i64) >> shift
}

/// Encodes `value` into `width` little-endian bytes per the accessor
/// `kind`. Integer kinds truncate toward zero then wrap mod 2^bits
/// (`Buffer`'s own coercion, including widths 3/5/6 from `writeUIntLE`/
/// `writeIntBE` &c -- the low `width` bytes of the same `i64`
/// truncation already used for 1/2/4/8); floats use IEEE-754.
fn encode_scalar(value: f64, width: usize, kind: u32) -> [u8; 8] {
    let mut out = [0u8; 8];
    match (kind, width) {
        (2, 4) => out[..4].copy_from_slice(&(value as f32).to_le_bytes()),
        (2, 8) => out = value.to_le_bytes(),
        (_, 1..=8) => {
            let truncated = (value as i64).to_le_bytes();
            out[..width].copy_from_slice(&truncated[..width]);
        }
        _ => {}
    }
    out
}

#[no_mangle]
/// `buf.readUInt16BE(offset)` / `buf.readInt8(offset)` /
/// `buf.readDoubleLE(offset)` &c. -- a fixed-width scalar out of the
/// native byte layout. `kind` is 0 (unsigned int), 1 (signed int), or 2
/// (float); `le` is 1 for little-endian. An out-of-range offset reads as
/// `0` (no `RangeError` across this boundary).
///
/// # Safety
///
/// `buf` must be null or point to a Thaw array of `f64` element slots.
pub unsafe extern "C" fn thaw_bytes_read(
    buf: *const u8,
    offset: f64,
    width: f64,
    kind: f64,
    le: f64,
) -> f64 {
    let Some(bytes) = (unsafe { view_bytes(buf) }) else {
        return 0.0;
    };
    let Some(width) = accessor_width(width) else {
        return 0.0;
    };
    if !(offset.is_finite() && offset >= 0.0) {
        return 0.0;
    }
    let offset = offset as usize;
    if offset.checked_add(width).is_none_or(|end| end > bytes.len()) {
        return 0.0;
    }
    let mut le_bytes = vec![0u8; width];
    for index in 0..width {
        le_bytes[index] = if le != 0.0 {
            bytes[offset + index]
        } else {
            bytes[offset + width - 1 - index]
        };
    }
    decode_scalar(&le_bytes, kind as u32)
}

#[no_mangle]
/// `buf.writeUInt16BE(value, offset)` &c. -- writes a fixed-width scalar
/// into the native byte layout in place and returns `offset + width`
/// (Node's contract). An out-of-range offset is a no-op. `kind` / `le`
/// as `thaw_bytes_read`.
///
/// # Safety
///
/// `buf` must be null or point to a writable Thaw array of `f64` slots.
pub unsafe extern "C" fn thaw_bytes_write(
    buf: *mut u8,
    offset: f64,
    value: f64,
    width: f64,
    kind: f64,
    le: f64,
) -> f64 {
    let Some(target) = (unsafe { view_bytes_mut(buf) }) else {
        return offset;
    };
    let length = target.len();
    let Some(width) = accessor_width(width) else {
        return offset;
    };
    if !(offset.is_finite() && offset >= 0.0) {
        return offset;
    }
    let offset = offset as usize;
    let Some(end) = offset.checked_add(width) else { return offset as f64; };
    if end > length { return offset as f64; }
    let encoded = encode_scalar(value, width, kind as u32);
    for index in 0..width {
        let byte = if le != 0.0 {
            encoded[index]
        } else {
            encoded[width - 1 - index]
        };
        target[offset + index] = byte;
    }
    end as f64
}

#[no_mangle]
/// `buf.readBigInt64LE(offset)` / `buf.readBigUInt64BE(offset)` &c. --
/// the full-precision 64-bit sibling of `thaw_bytes_read`: an `f64`
/// return can only exactly represent 53 bits of integer, so this
/// returns the raw bit pattern as a genuine `i64` instead of routing
/// through `decode_scalar`'s `f64` path. Signed (`BigInt64`) and
/// unsigned (`BigUInt64`) share the exact same bit pattern here --
/// Thaw's `HirType::I64` is always a signed 64-bit integer (no
/// separate unsigned native type), so a `BigUInt64` value `>= 2^63`
/// round-trips correctly through `Buffer` but displays as negative via
/// `.toString()`/`console.log`, a deliberate, documented practical-
/// subset limitation (see `docs/design/byte-buffers.md`) rather than a
/// silent miscalculation. Out-of-range offset reads as `0`, matching
/// `thaw_bytes_read`'s own convention.
///
/// # Safety
///
/// `buf` must be null or point to a Thaw array of `f64` element slots.
pub unsafe extern "C" fn thaw_bytes_read_i64(buf: *const u8, offset: f64, le: f64) -> i64 {
    let Some(bytes) = (unsafe { view_bytes(buf) }) else {
        return 0;
    };
    if !(offset.is_finite() && offset >= 0.0) {
        return 0;
    }
    let offset = offset as usize;
    if offset.checked_add(8).is_none_or(|end| end > bytes.len()) {
        return 0;
    }
    let mut le_bytes = [0u8; 8];
    for index in 0..8 {
        le_bytes[index] = if le != 0.0 {
            bytes[offset + index]
        } else {
            bytes[offset + 8 - 1 - index]
        };
    }
    thaw_bigint_from_i64(i64::from_le_bytes(le_bytes))
}

#[no_mangle]
/// `buf.writeBigInt64LE(value, offset)` &c. -- the full-precision
/// 64-bit sibling of `thaw_bytes_write`; see `thaw_bytes_read_i64`'s
/// doc comment for why this takes/returns a real `i64` instead of
/// routing `value` through `encode_scalar`'s `f64` path. Returns
/// `offset + 8` (Node's contract); an out-of-range offset is a no-op.
///
/// # Safety
///
/// `buf` must be null or point to a writable Thaw array of `f64` slots.
pub unsafe extern "C" fn thaw_bytes_write_i64(
    buf: *mut u8,
    offset: f64,
    value: i64,
    le: f64,
) -> f64 {
    let value = thaw_bigint_to_i64_wrapping(value);
    let Some(target) = (unsafe { view_bytes_mut(buf) }) else {
        return offset;
    };
    let length = target.len();
    if !(offset.is_finite() && offset >= 0.0) {
        return offset;
    }
    let offset = offset as usize;
    let Some(end) = offset.checked_add(8) else { return offset as f64; };
    if end > length { return offset as f64; }
    let encoded = value.to_le_bytes();
    for index in 0..8 {
        let byte = if le != 0.0 {
            encoded[index]
        } else {
            encoded[8 - 1 - index]
        };
        target[offset + index] = byte;
    }
    end as f64
}

#[no_mangle]
/// `source.copy(target, targetStart, sourceStart, sourceEnd)` -- blits
/// bytes into `target` in place, returning the count copied. Offsets are
/// clamped to their buffers; a `sourceEnd` of `-1` means "the source
/// length". `source` is read as a value; `target`'s `f64` slots are
/// written directly.
///
/// # Safety
///
/// `source` must be null or a Thaw `f64`-slot array; `target` must be
/// null or a writable one.
pub unsafe extern "C" fn thaw_bytes_copy(
    source: *const u8,
    target: *mut u8,
    target_start: f64,
    source_start: f64,
    source_end: f64,
) -> f64 {
    // `memmove` semantics: source and target may overlap (views of one store).
    let src = unsafe { read_byte_array(source) }.unwrap_or_default();
    let Some(target_bytes) = (unsafe { view_bytes_mut(target) }) else {
        return 0.0;
    };
    let target_len = target_bytes.len();
    let clamp = |value: f64, hi: usize| -> usize {
        if value.is_finite() && value >= 0.0 {
            (value as usize).min(hi)
        } else {
            0
        }
    };
    let target_start = clamp(target_start, target_len);
    let source_start = clamp(source_start, src.len());
    let source_end = if source_end.is_finite() && source_end >= 0.0 {
        (source_end as usize).min(src.len())
    } else {
        src.len()
    };
    if source_end <= source_start {
        return 0.0;
    }
    let count = (source_end - source_start).min(target_len - target_start);
    target_bytes[target_start..target_start + count]
        .copy_from_slice(&src[source_start..source_start + count]);
    count as f64
}

#[no_mangle]
/// `buf.indexOf(needle, from)` / `lastIndexOf` -- a byte-subsequence
/// search. `needle` is already a byte buffer (thaw-hir decodes a string
/// / wraps a number first). Returns the first (or last, `last != 0`)
/// index at or after `from`, or `-1`. An empty needle returns `from`
/// clamped into the haystack (Node's rule). A negative / non-finite
/// `from` clamps into the haystack for empty needles. `+Infinity` starts
/// beyond any nonempty forward match; `NaN` and `-Infinity` start at 0.
///
/// # Safety
///
/// `haystack` / `needle` must be null or Thaw `f64`-slot arrays.
pub unsafe extern "C" fn thaw_bytes_index_of(
    haystack: *const u8,
    needle: *const u8,
    from: f64,
    last: f64,
) -> f64 {
    let hay = unsafe { view_bytes(haystack) }.unwrap_or_default();
    let nee = unsafe { view_bytes(needle) }.unwrap_or_default();
    // A negative offset counts from the end; before the start, a backward search finds nothing.
    let from = if from < 0.0 { from + hay.len() as f64 } else { from };
    if from < 0.0 && last != 0.0 && !nee.is_empty() {
        return -1.0;
    }
    let clamp_from = |hi: usize| -> usize {
        if from.is_nan() || from <= 0.0 {
            0
        } else if from.is_finite() {
            (from as usize).min(hi)
        } else {
            hi
        }
    };
    if nee.is_empty() {
        return clamp_from(hay.len()) as f64;
    }
    if nee.len() > hay.len() {
        return -1.0;
    }
    let last_start = hay.len() - nee.len();
    if last != 0.0 {
        let start = clamp_from(last_start).min(last_start);
        for index in (0..=start).rev() {
            if hay[index..index + nee.len()] == nee[..] {
                return index as f64;
            }
        }
        return -1.0;
    }
    let start = if from.is_sign_positive() && !from.is_nan() {
        from as usize
    } else {
        0
    };
    if start > last_start {
        return -1.0;
    }
    for index in start..=last_start {
        if hay[index..index + nee.len()] == nee[..] {
            return index as f64;
        }
    }
    -1.0
}

#[no_mangle]
/// `Buffer.byteLength(string, encoding)` -- the number of bytes the
/// string occupies in `encoding` (null defaults to `utf8`): the UTF-8
/// byte length, UTF-16 length / 2 for `hex`, a padded-length estimate for
/// `base64`, and the UTF-16 code-unit count for `latin1`.
///
/// # Safety
///
/// `text` / `encoding` must be null or valid native or NUL-terminated strings.
pub unsafe extern "C" fn thaw_bytes_byte_length(
    text: *const c_char,
    encoding: *const c_char,
) -> f64 {
    if text.is_null() {
        return 0.0;
    }
    let text = unsafe { CStr::from_ptr(text) }.to_bytes();
    match encoding_str(encoding).as_str() {
        "hex" => (wtf8_decode_utf16(text).len() / 2) as f64,
        "base64" | "base64url" => {
            let units = wtf8_decode_utf16(text);
            let padded = units.iter().rev().take(2).take_while(|&&unit| unit == b'=' as u16).count();
            ((units.len() - padded).saturating_mul(3) / 4) as f64
        }
        encoding => decode_string(text, encoding).len() as f64,
    }
}

#[no_mangle]
/// `Buffer.concat(list, totalLength)` -- flattens an array of byte
/// buffers into one fresh byte array, in order. A null / unreadable
/// entry contributes nothing (rather than faulting). `list` is the raw
/// outer `[len][elem...]` buffer; each element slot holds an inner array
/// *handle* (one word onto the inner `[len][elem...]` buffer), the same
/// nesting every `T[][]` uses. A non-negative `total` truncates or
/// zero-pads the result to exactly that many bytes (Node's optional
/// `totalLength`); a negative `total` means "no limit".
///
/// # Safety
///
/// `list` must point to a Thaw array whose element slots are array
/// handles onto `f64`-slot byte buffers.
pub unsafe extern "C" fn thaw_bytes_concat(list: *const u8, total: f64) -> *mut u8 {
    let Some(count) = (unsafe { native_array_length(list) }) else {
        return std::ptr::null_mut();
    };
    let mut result = Vec::new();
    for index in 0..count {
        let inner_handle = unsafe { list.add(8 + index * 8).cast::<*const u8>().read() };
        if inner_handle.is_null() {
            continue;
        }
        let inner_buffer = unsafe { inner_handle.cast::<*const u8>().read() };
        if let Some(bytes) = unsafe { view_bytes(inner_buffer) } {
            result.extend_from_slice(bytes);
        }
    }
    if total.is_finite() && total >= 0.0 {
        result.resize(total as usize, 0);
    }
    unsafe { write_byte_array(&result) }
}

#[no_mangle]
/// `a.equals(b)` -- byte-for-byte equality of two byte buffers. Both
/// pointers are raw `[len][elem...]` buffers (codegen unwraps the
/// handles). A null / unreadable side compares equal only to another
/// empty one.
///
/// # Safety
///
/// `a` / `b` must be null or point to Thaw arrays of `f64` element slots.
pub unsafe extern "C" fn thaw_bytes_equals(a: *const u8, b: *const u8) -> bool {
    let left = unsafe { view_bytes(a) }.unwrap_or_default();
    let right = unsafe { view_bytes(b) }.unwrap_or_default();
    left == right
}

#[no_mangle]
/// `source.compare(target, targetStart, targetEnd, sourceStart, sourceEnd)` after the JS-side argument validation: `-1`, `0` or
/// `1` like Node's `compareOffset`; `2` when `sourceStart` lies beyond the source and `3` when `targetStart` lies beyond the
/// target (both `ERR_OUT_OF_RANGE`).
///
/// # Safety
///
/// `source` / `target` must be null or byte view records.
pub unsafe extern "C" fn thaw_bytes_compare(source: *const u8, target: *const u8, target_start: f64, target_end: f64, source_start: f64, source_end: f64) -> f64 {
    let left = unsafe { view_bytes(source) }.unwrap_or_default();
    let right = unsafe { view_bytes(target) }.unwrap_or_default();
    // sourceStart >= sourceEnd (and then targetStart >= targetEnd) never reads either side.
    if source_start >= source_end {
        return if target_start >= target_end { 0.0 } else { -1.0 };
    }
    if target_start >= target_end {
        return 1.0;
    }
    if source_start > left.len() as f64 {
        return 2.0;
    }
    if target_start > right.len() as f64 {
        return 3.0;
    }
    let (ss, ts) = (source_start as usize, target_start as usize);
    let source_span = (source_end as usize).saturating_sub(ss);
    let target_span = (target_end as usize).saturating_sub(ts);
    let count = source_span.min(target_span).min(left.len() - ss).min(right.len() - ts);
    match left[ss..ss + count].cmp(&right[ts..ts + count]) {
        std::cmp::Ordering::Less => -1.0,
        std::cmp::Ordering::Greater => 1.0,
        std::cmp::Ordering::Equal => match source_span.cmp(&target_span) {
            std::cmp::Ordering::Less => -1.0,
            std::cmp::Ordering::Greater => 1.0,
            std::cmp::Ordering::Equal => 0.0,
        },
    }
}

#[no_mangle]
/// A view over a store the caller owns (a thaw-js `ArrayBuffer`), no copy: the store is `store_len` bytes at
/// `store_data`, the view covers `len` bytes at `offset` in it, `kind` is 0 `Buffer`, 1 `ArrayBuffer` (the whole
/// store), 2 `DataView`, 3 plain `Uint8Array`, and `js` is the owner's pin id (kept in `ByteStore::js`). Only the
/// two records are allocated here; the caller keeps the memory alive until this record is reclaimed.
///
/// # Safety
///
/// `store_data` is valid for `store_len` bytes, and `offset + len <= store_len`, until the caller releases it.
pub unsafe extern "C" fn thaw_bytes_from_external(
    store_data: *mut u8,
    store_len: usize,
    offset: usize,
    len: usize,
    kind: u8,
    js: u64,
) -> *mut u8 {
    // Kinds from 16 are typed arrays (`16 + TypedKind`): `len` counts elements, `offset` is in bytes.
    let typed = if kind >= 16 { typed_width(f64::from(kind - 16)) } else { None };
    if kind >= 16 && typed.is_none() {
        return std::ptr::null_mut();
    }
    let byte_len = len.checked_mul(typed.unwrap_or(1));
    if byte_len.and_then(|bytes| offset.checked_add(bytes)).is_none_or(|end| end > store_len) {
        return std::ptr::null_mut();
    }
    let header = std::mem::size_of::<ByteView>() + std::mem::size_of::<ByteStore>();
    let block = thaw_arena::thaw_arena_alloc(header, 16);
    if block.is_null() {
        return block;
    }
    if js != 0 {
        thaw_arena::register_metadata_reset_hook(reset_external_pins);
        thaw_arena::set_store_detach_hook(external_store_detached);
        EXTERNAL_PINS.with(|pins| pins.borrow_mut().push((js, block as usize)));
        // the aliased engine store stays alive until this view is reclaimed: its bytes count toward the next arena reset
        thaw_arena::note_external_bytes(store_len);
    }
    let (flags, view_len, view_offset) = match kind {
        0 => (BYTE_VIEW_BUFFER, len, offset),
        1 => (BYTE_VIEW_ARRAY_BUFFER, store_len, 0),
        2 => (BYTE_VIEW_DATAVIEW, len, offset),
        16.. => (typed.map_or(0, width_tag), len, offset),
        _ => (0, len, offset),
    };
    let view = block.cast::<ByteView>();
    let store = unsafe { block.add(std::mem::size_of::<ByteView>()) }.cast::<ByteStore>();
    // Every view of an engine-owned store is on the store's list from the start (not only once an `ArrayBuffer`
    // is exposed), so a subarray/slice/DataView made before an engine-side detach observes it too.
    let is_array_buffer = kind == 1;
    unsafe {
        store.write(ByteStore {
            data: store_data,
            len: store_len,
            js,
            flags: STORE_TRACKED,
            ab_view: if is_array_buffer { view } else { std::ptr::null_mut() },
            views: view,
            max: 0,
        });
        view.write(ByteView {
            len: view_len,
            tag: BYTE_VIEW_MAGIC | flags,
            base: store_data.add(view_offset),
            store,
            next: std::ptr::null_mut(),
            fixed_len: view_len,
        });
    }
    block
}

thread_local! {
    /// `(pin id, record address)` of every view over an engine-owned store (`thaw_bytes_from_external`), so a
    /// detach on the engine side can zero the views. Entries die with their record (`reset_external_pins`).
    static EXTERNAL_PINS: std::cell::RefCell<Vec<(u64, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn reset_external_pins(tracing: bool) {
    EXTERNAL_PINS.with(|pins| {
        let mut pins = pins.borrow_mut();
        if tracing {
            pins.retain(|(_, record)| !thaw_arena::was_reclaimed(*record));
        } else {
            pins.clear();
        }
    });
}

/// The engine detached the store pinned as `pin` (a transfer): every live view of it reads length 0, as in Node.
/// The memory itself is never freed under a view (the engine leaks a pinned store on detach), so a view that is
/// not reachable through the record list still reads valid, stale bytes.
fn external_store_detached(pin: u64) {
    let records: Vec<usize> = EXTERNAL_PINS.with(|pins| {
        pins.borrow().iter().filter(|(id, _)| *id == pin).map(|(_, record)| *record).collect()
    });
    for record in records {
        if thaw_arena::was_reclaimed(record) {
            continue;
        }
        let view = record as *mut ByteView;
        unsafe {
            let store = &mut *(*view).store;
            store.flags |= STORE_DETACHED;
            store.len = 0;
            (*view).len = 0;
            (*view).fixed_len = 0;
            (*view).tag |= BYTE_VIEW_DETACHED;
            let mut other = store.views;
            while !other.is_null() {
                (*other).len = 0;
                (*other).tag |= BYTE_VIEW_DETACHED;
                other = (*other).next;
            }
        }
    }
}

/// Element width in bytes of a native typed array kind (`TypedKind` codes in thaw-hir).
fn typed_width(kind: f64) -> Option<usize> {
    match kind as u8 {
        1 | 2 => Some(1),
        3 | 4 | 11 => Some(2),
        5..=7 => Some(4),
        8..=10 => Some(8),
        _ => None,
    }
}

#[no_mangle]
/// `new Int32Array(n)` and friends: a zero-filled native typed array of `n` elements. The record's `len` counts
/// elements (so `.length` is the plain word-0 read); the store's `len` counts bytes.
pub extern "C" fn thaw_typed_alloc(n: f64, kind: f64) -> *mut u8 {
    let Some(width) = typed_width(kind) else {
        return std::ptr::null_mut();
    };
    let n = if n.is_finite() && n > 0.0 { n as usize } else { 0 };
    let Some(bytes) = n.checked_mul(width) else {
        return std::ptr::null_mut();
    };
    let block = unsafe { alloc_byte_owner(bytes, 0) };
    if let Some(view) = unsafe { block.cast::<ByteView>().as_mut() } {
        view.len = n;
        view.fixed_len = n;
        view.tag |= width_tag(width);
    }
    block
}

#[no_mangle]
/// `new Int32Array(buffer, byteOffset?, length?)` over a native `ArrayBuffer` (a view sharing the memory); any other
/// byte source is copied (its bytes become the elements). A misaligned offset or an out-of-range length clamps.
///
/// # Safety
///
/// `source` must be a byte view record.
pub unsafe extern "C" fn thaw_typed_view(source: *const u8, byte_offset: f64, length: f64, kind: f64) -> *mut u8 {
    let (Some(view), Some(width)) = (unsafe { coerce_view(source).as_ref() }, typed_width(kind)) else {
        return std::ptr::null_mut();
    };
    if view_flags(view) & BYTE_VIEW_ARRAY_BUFFER == 0 {
        let bytes = unsafe { view_bytes(source) }.unwrap_or_default();
        let out = thaw_typed_alloc(bytes.len() as f64, kind);
        for (i, byte) in bytes.iter().enumerate() {
            unsafe { thaw_typed_set(out, i as f64, f64::from(*byte), kind) };
        }
        return out;
    }
    let start = if byte_offset.is_nan() { 0 } else { (byte_offset.max(0.0) as usize).min(view.len) };
    let start = start - start % width;
    let available = (view.len - start) / width;
    let count = if length.is_nan() { available } else { (length.max(0.0) as usize).min(available) };
    // No explicit length over a resizable buffer: the view follows the buffer's length.
    let tracking = length.is_nan() && unsafe { (*view.store).flags } & STORE_RESIZABLE != 0;
    let created = unsafe { new_byte_view(source, start, count * width) };
    if let Some(made) = unsafe { created.cast::<ByteView>().as_mut() } {
        made.tag = BYTE_VIEW_MAGIC | width_tag(width) | if tracking { BYTE_VIEW_TRACKING } else { 0 };
        made.len = count;
        made.fixed_len = count;
    }
    created
}

/// Reads the element at `at` as a number.
unsafe fn typed_read(at: *const u8, kind: u8) -> f64 {
    unsafe {
        match kind {
            1 => f64::from(at.cast::<i8>().read_unaligned()),
            2 => f64::from(at.read_unaligned()),
            3 => f64::from(at.cast::<i16>().read_unaligned()),
            4 => f64::from(at.cast::<u16>().read_unaligned()),
            5 => f64::from(at.cast::<i32>().read_unaligned()),
            6 => f64::from(at.cast::<u32>().read_unaligned()),
            7 => f64::from(at.cast::<f32>().read_unaligned()),
            11 => f16_bits_to_f64(at.cast::<u16>().read_unaligned()),
            _ => at.cast::<f64>().read_unaligned(),
        }
    }
}

/// Writes `value` at `at` converting like the spec's `ToInt8/ToUint8Clamp/...` (modulo wrap, clamp for kind 2).
unsafe fn typed_write(at: *mut u8, kind: u8, value: f64) {
    // Every integer kind but Uint8Clamped is the value truncated and wrapped modulo 2^32, then narrowed.
    let wrapped = if value.is_finite() { value.trunc().rem_euclid(4294967296.0) as u32 } else { 0 };
    unsafe {
        match kind {
            1 => at.cast::<i8>().write_unaligned(wrapped as i8),
            2 => at.write_unaligned(if value.is_nan() { 0 } else { value.clamp(0.0, 255.0).round_ties_even() as u8 }),
            3 => at.cast::<i16>().write_unaligned(wrapped as i16),
            4 => at.cast::<u16>().write_unaligned(wrapped as u16),
            7 => at.cast::<f32>().write_unaligned(value as f32),
            11 => at.cast::<u16>().write_unaligned(f64_to_f16_bits(value)),
            8 => at.cast::<f64>().write_unaligned(value),
            _ => at.cast::<u32>().write_unaligned(wrapped),
        }
    }
}

#[no_mangle]
/// `typed[i]`: the element as a number, or NaN (the `undefined` sentinel) for an out-of-range or non-integer index.
///
/// # Safety
///
/// `buffer` must be a typed array record made by `thaw_typed_alloc`.
pub unsafe extern "C" fn thaw_typed_get(buffer: *const u8, index: f64, kind: f64) -> f64 {
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return f64::NAN;
    };
    if !(index >= 0.0 && index.fract() == 0.0 && index < view.len as f64) {
        return f64::NAN;
    }
    unsafe { typed_read(view.base.add(index as usize * width), kind as u8) }
}

#[no_mangle]
/// `typed[i] = v`; an out-of-range or non-integer index is ignored. Returns `v`.
///
/// # Safety
///
/// `buffer` must be a typed array record made by `thaw_typed_alloc`.
pub unsafe extern "C" fn thaw_typed_set(buffer: *mut u8, index: f64, value: f64, kind: f64) -> f64 {
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return value;
    };
    if !(index >= 0.0 && index.fract() == 0.0 && index < view.len as f64) {
        return value;
    }
    unsafe { typed_write(view.base.add(index as usize * width), kind as u8, value) };
    value
}

/// One `Atomics` operation at element `index` of an integer typed array, sequentially consistent. `op`: 0 load,
/// 1 store (returns the stored integer), 2 add, 3 sub, 4 and, 5 or, 6 xor, 7 exchange, 8 compareExchange
/// (`value` expected, `replacement` new); the others return the previous value.
///
/// # Safety
///
/// `buffer` must be a typed array record of an integer kind and `index` in range (the lowering checks both).
#[no_mangle]
pub unsafe extern "C" fn thaw_atomics(buffer: *const u8, op: f64, index: f64, value: f64, replacement: f64, kind: f64) -> f64 {
    use std::sync::atomic::{AtomicI16, AtomicI32, AtomicI8, AtomicU16, AtomicU32, Ordering::SeqCst};
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return f64::NAN;
    };
    if !(index >= 0.0 && index < view.len as f64) {
        return f64::NAN;
    }
    let at = unsafe { view.base.add(index as usize * width) };
    if op == 9.0 || op == 10.0 {
        // `Atomics.wait` (value: expected, replacement: timeout in ms) / `Atomics.notify` (value: count) over the
        // refcounted store of a SharedArrayBuffer; a plain buffer has no other thread to wake.
        let store = unsafe { &*view.store };
        let shared = store.flags & STORE_SHARED != 0;
        let byte_offset = (at as usize - store.data as usize) as f64;
        if op == 10.0 {
            return if shared { thaw_atomics_notify(store.js as f64, byte_offset, if value.is_nan() { f64::INFINITY } else { value.max(0.0) }) } else { 0.0 };
        }
        if !shared {
            return 3.0;
        }
        let expected = if !value.is_finite() { 0 } else if width == 8 { value.trunc() as i64 } else { value.trunc() as i64 as i32 as i64 };
        let timeout = if replacement.is_nan() { f64::INFINITY } else { replacement.max(0.0) };
        // `thaw_atomics_wait` waits forever for a negative timeout; an infinite one is NaN to it.
        let code = thaw_atomics_wait(store.js as f64, byte_offset, width as f64, expected, if timeout.is_infinite() { f64::NAN } else { timeout });
        return if code == 3.0 { 0.0 } else { code };
    }
    // ToIntegerOrInfinity then the element conversion: truncate, wrap modulo 2^64 (enough for every width).
    // (Beyond 2^100 every double is a multiple of 2^48, so the low 32 bits are zero.)
    let wrap = |v: f64| -> i64 { if v.is_finite() && v.abs() < 1.2676506002282294e30 { (v.trunc() as i128) as i64 } else { 0 } };
    let (operand, replace) = (wrap(value), wrap(replacement));
    let stored = if value.is_nan() { 0.0 } else { value.trunc() };
    macro_rules! operate {
        ($atomic:ty, $int:ty) => {{
            let cell = unsafe { <$atomic>::from_ptr(at.cast::<$int>()) };
            let (v, r) = (operand as $int, replace as $int);
            let old = match op as u8 {
                0 => cell.load(SeqCst),
                1 => {
                    cell.store(v, SeqCst);
                    return stored;
                }
                2 => cell.fetch_add(v, SeqCst),
                3 => cell.fetch_sub(v, SeqCst),
                4 => cell.fetch_and(v, SeqCst),
                5 => cell.fetch_or(v, SeqCst),
                6 => cell.fetch_xor(v, SeqCst),
                7 => cell.swap(v, SeqCst),
                _ => match cell.compare_exchange(v, r, SeqCst, SeqCst) {
                    Ok(old) | Err(old) => old,
                },
            };
            f64::from(old)
        }};
    }
    match kind as u8 {
        1 => operate!(AtomicI8, i8),
        3 => operate!(AtomicI16, i16),
        4 => operate!(AtomicU16, u16),
        5 => operate!(AtomicI32, i32),
        _ => operate!(AtomicU32, u32),
    }
}

/// `thaw_atomics` for `BigInt64Array` / `BigUint64Array`: operands and the result are bigint handles.
///
/// # Safety
///
/// `buffer` must be a typed array record of a BigInt kind and `index` in range (the lowering checks both).
#[no_mangle]
pub unsafe extern "C" fn thaw_atomics_big(buffer: *const u8, op: f64, index: f64, value: i64, replacement: i64, kind: f64) -> i64 {
    use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::SeqCst};
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return thaw_bigint_from_i64(0);
    };
    if !(index >= 0.0 && index < view.len as f64) {
        return thaw_bigint_from_i64(0);
    }
    let at = unsafe { view.base.add(index as usize * 8) };
    let (v, r) = (thaw_bigint_to_i64_wrapping(value), thaw_bigint_to_i64_wrapping(replacement));
    macro_rules! operate {
        ($atomic:ty, $int:ty, $wrap:expr) => {{
            let cell = unsafe { <$atomic>::from_ptr(at.cast::<$int>()) };
            let (v, r) = (v as $int, r as $int);
            let old = match op as u8 {
                0 => cell.load(SeqCst),
                1 => {
                    cell.store(v, SeqCst);
                    return value;
                }
                2 => cell.fetch_add(v, SeqCst),
                3 => cell.fetch_sub(v, SeqCst),
                4 => cell.fetch_and(v, SeqCst),
                5 => cell.fetch_or(v, SeqCst),
                6 => cell.fetch_xor(v, SeqCst),
                7 => cell.swap(v, SeqCst),
                _ => match cell.compare_exchange(v, r, SeqCst, SeqCst) {
                    Ok(old) | Err(old) => old,
                },
            };
            $wrap(old)
        }};
    }
    if kind as u8 == 10 {
        operate!(AtomicU64, u64, thaw_bigint_from_u64)
    } else {
        operate!(AtomicI64, i64, thaw_bigint_from_i64)
    }
}

#[no_mangle]
/// `bigIntTyped[i]`: the element as a bigint handle (0n for an out-of-range index; the lowering checks bounds first).
///
/// # Safety
///
/// `buffer` must be a typed array record of a BigInt kind.
pub unsafe extern "C" fn thaw_typed_get_big(buffer: *const u8, index: f64, kind: f64) -> i64 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return thaw_bigint_from_i64(0);
    };
    if !(index >= 0.0 && index.fract() == 0.0 && index < view.len as f64) {
        return thaw_bigint_from_i64(0);
    }
    let raw = unsafe { view.base.add(index as usize * 8).cast::<u64>().read_unaligned() };
    if kind as u8 == 10 {
        thaw_bigint_from_u64(raw)
    } else {
        thaw_bigint_from_i64(raw as i64)
    }
}

#[no_mangle]
/// `bigIntTyped[i] = v`: wraps modulo 2^64; an out-of-range index is ignored. Returns `v`.
///
/// # Safety
///
/// `buffer` must be a typed array record of a BigInt kind.
pub unsafe extern "C" fn thaw_typed_set_big(buffer: *mut u8, index: f64, value: i64, _kind: f64) -> i64 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return value;
    };
    if index >= 0.0 && index.fract() == 0.0 && index < view.len as f64 {
        let wrapped = thaw_bigint_to_i64_wrapping(value);
        unsafe { view.base.add(index as usize * 8).cast::<i64>().write_unaligned(wrapped) };
    }
    value
}

#[no_mangle]
/// Widens a typed array into a fresh `[len][f64 slot...]` array (a copy).
///
/// # Safety
///
/// `buffer` must be a typed array record.
pub unsafe extern "C" fn thaw_typed_to_array(buffer: *const u8, kind: f64) -> *mut u8 {
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return std::ptr::null_mut();
    };
    let output = thaw_arena::thaw_arena_alloc(8 + view.len * 8, 8);
    if output.is_null() {
        return output;
    }
    unsafe { output.cast::<u64>().write(view.len as u64) };
    for index in 0..view.len {
        let at = unsafe { view.base.add(index * width) };
        if kind as u8 >= 9 && kind as u8 <= 10 {
            // A BigInt element widens to a bigint handle in the 8-byte slot.
            let raw = unsafe { at.cast::<u64>().read_unaligned() };
            let handle = if kind as u8 == 10 { thaw_bigint_from_u64(raw) } else { thaw_bigint_from_i64(raw as i64) };
            unsafe { output.add(8 + index * 8).cast::<i64>().write_unaligned(handle) };
        } else {
            let value = unsafe { typed_read(at, kind as u8) };
            unsafe { output.add(8 + index * 8).cast::<f64>().write_unaligned(value) };
        }
    }
    output
}

#[no_mangle]
/// Narrows the first `min(len, array.len)` slots of an `f64` array back into a typed array, in place, from `offset`.
///
/// # Safety
///
/// `buffer` must be a typed array record, `array` an `f64`-slot array buffer.
pub unsafe extern "C" fn thaw_typed_store_array(buffer: *mut u8, array: *const u8, offset: f64, kind: f64) {
    let (Some(view), Some(width), Some(length)) =
        (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind), unsafe { native_array_length(array) })
    else {
        return;
    };
    let offset = if offset.is_finite() && offset > 0.0 { offset as usize } else { 0 };
    for index in 0..length.min(view.len.saturating_sub(offset)) {
        let at = unsafe { view.base.add((offset + index) * width) };
        if kind as u8 >= 9 && kind as u8 <= 10 {
            let handle = unsafe { array.add(8 + index * 8).cast::<i64>().read_unaligned() };
            unsafe { at.cast::<i64>().write_unaligned(thaw_bigint_to_i64_wrapping(handle)) };
        } else {
            let slot = unsafe { array.add(8 + index * 8).cast::<f64>().read_unaligned() };
            unsafe { typed_write(at, kind as u8, slot) };
        }
    }
}

#[no_mangle]
/// A new typed array holding the elements of an `f64` array, converted.
///
/// # Safety
///
/// `array` must be an `f64`-slot array buffer.
pub unsafe extern "C" fn thaw_typed_from_array(array: *const u8, kind: f64) -> *mut u8 {
    let Some(length) = (unsafe { native_array_length(array) }) else {
        return std::ptr::null_mut();
    };
    let output = thaw_typed_alloc(length as f64, kind);
    unsafe { thaw_typed_store_array(output, array, 0.0, kind) };
    output
}

/// Resolves a relative `start`/`end` pair (negative counts from the end) against `len`, like `subarray`.
fn typed_range(len: usize, start: f64, end: f64) -> (usize, usize) {
    let resolve = |value: f64| -> usize {
        let value = if value.is_nan() { 0.0 } else { value.trunc() };
        if value < 0.0 { (len as f64 + value).max(0.0) as usize } else { value.min(len as f64) as usize }
    };
    let start = resolve(start);
    let end = resolve(end);
    (start, end.max(start))
}

#[no_mangle]
/// `typed.subarray(start, end)`: a view sharing the memory.
///
/// # Safety
///
/// `buffer` must be a typed array record.
pub unsafe extern "C" fn thaw_typed_subarray(buffer: *const u8, start: f64, end: f64, kind: f64) -> *mut u8 {
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return std::ptr::null_mut();
    };
    let (from, to) = typed_range(view.len, start, end);
    let created = unsafe { new_byte_view(buffer, from * width, (to - from) * width) };
    if let Some(made) = unsafe { created.cast::<ByteView>().as_mut() } {
        made.len = to - from;
        made.fixed_len = to - from;
        // An explicit end fixes the length; an open-ended sub-range of a length-tracking view keeps following it.
        made.tag &= !BYTE_VIEW_OUT_OF_BOUNDS;
        if end != f64::INFINITY {
            made.tag &= !BYTE_VIEW_TRACKING;
        }
    }
    created
}

#[no_mangle]
/// `typed.slice(start, end)`: a copy.
///
/// # Safety
///
/// `buffer` must be a typed array record.
pub unsafe extern "C" fn thaw_typed_slice(buffer: *const u8, start: f64, end: f64, kind: f64) -> *mut u8 {
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return std::ptr::null_mut();
    };
    let (from, to) = typed_range(view.len, start, end);
    let output = thaw_typed_alloc((to - from) as f64, kind);
    if let Some(target) = unsafe { coerce_view(output).as_ref() } {
        unsafe { std::ptr::copy_nonoverlapping(view.base.add(from * width), target.base, (to - from) * width) };
    }
    output
}

#[no_mangle]
/// In-place `reverse()` (order 0) or numeric `sort()` (order 1) of a typed array.
///
/// # Safety
///
/// `buffer` must be a typed array record.
pub unsafe extern "C" fn thaw_typed_reorder(buffer: *mut u8, order: f64, kind: f64) {
    let (Some(view), Some(width)) = (unsafe { coerce_view(buffer).as_ref() }, typed_width(kind)) else {
        return;
    };
    if kind as u8 >= 9 && kind as u8 <= 10 {
        let mut values: Vec<u64> = (0..view.len).map(|index| unsafe { view.base.add(index * 8).cast::<u64>().read_unaligned() }).collect();
        if order == 0.0 {
            values.reverse();
        } else if kind as u8 == 10 {
            values.sort_unstable();
        } else {
            values.sort_unstable_by_key(|raw| *raw as i64);
        }
        for (index, raw) in values.into_iter().enumerate() {
            unsafe { view.base.add(index * 8).cast::<u64>().write_unaligned(raw) };
        }
        return;
    }
    let mut values: Vec<f64> =
        (0..view.len).map(|index| unsafe { typed_read(view.base.add(index * width), kind as u8) }).collect();
    if order == 0.0 {
        values.reverse();
    } else {
        // Numeric order with -0 before +0 and NaN last.
        values.sort_by(|a, b| match (a.is_nan(), b.is_nan()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            _ => a.total_cmp(b),
        });
    }
    for (index, value) in values.into_iter().enumerate() {
        unsafe { typed_write(view.base.add(index * width), kind as u8, value) };
    }
}

#[no_mangle]
/// `Buffer.alloc(size)` -- a zero-filled byte buffer of `size` bytes
/// (clamped at 0; a fractional/negative size truncates like `Buffer`).
pub extern "C" fn thaw_bytes_alloc(size: f64) -> *mut u8 {
    let size = if size.is_finite() && size > 0.0 {
        size as usize
    } else {
        0
    };
    unsafe { alloc_byte_owner(size, BYTE_VIEW_BUFFER) }
}

#[no_mangle]
/// `Buffer.alloc(size, fill)` -- `size` bytes made of `pattern` repeated (a
/// truncated last repetition is kept). An empty or unreadable pattern leaves
/// the buffer zero-filled, as `Buffer.alloc(size, "")` does.
///
/// # Safety
///
/// `pattern` must be null or point to a Thaw byte array.
pub unsafe extern "C" fn thaw_bytes_alloc_fill(size: f64, pattern: *const u8) -> *mut u8 {
    let size = if size.is_finite() && size > 0.0 {
        size as usize
    } else {
        0
    };
    let pattern = unsafe { read_byte_array(pattern) }.unwrap_or_default();
    let bytes = if pattern.is_empty() {
        vec![0_u8; size]
    } else {
        pattern.iter().copied().cycle().take(size).collect()
    };
    unsafe { write_byte_array(&bytes) }
}

#[no_mangle]
/// `buf.byteOffset`: the position of `buffer` inside the buffer it was
/// viewed from (0 for an owner).
///
/// # Safety
///
/// `buffer` must be null or a Thaw `f64`-slot array.
pub unsafe extern "C" fn thaw_bytes_byte_offset(buffer: *const u8) -> f64 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return 0.0;
    };
    if view.tag & BYTE_VIEW_OUT_OF_BOUNDS != 0 {
        return 0.0;
    }
    let store = unsafe { &*view.store };
    (view.base as usize - store.data as usize) as f64
}

#[no_mangle]
/// `buf.buffer.byteLength`: the size of the shared backing store.
///
/// # Safety
///
/// `buffer` must be null or a byte view record.
pub unsafe extern "C" fn thaw_bytes_store_length(buffer: *const u8) -> f64 {
    unsafe { coerce_view(buffer).as_ref() }.map_or(0.0, |view| unsafe { (*view.store).len } as f64)
}

#[no_mangle]
/// `new ArrayBuffer(len)`: a zeroed store viewed as an `ArrayBuffer`.
pub extern "C" fn thaw_arraybuffer_alloc(len: f64) -> *mut u8 {
    let len = if len.is_finite() && len > 0.0 { len as usize } else { 0 };
    unsafe { alloc_byte_owner(len, BYTE_VIEW_ARRAY_BUFFER) }
}

#[no_mangle]
/// `new DataView(buffer, byteOffset, byteLength)` over an `ArrayBuffer` / `buf.buffer`
/// view. A `NaN` offset or length means "omitted"; the caller range-checks.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_dataview_new(buffer: *const u8, offset: f64, len: f64) -> *mut u8 {
    let Some(source) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return std::ptr::null_mut();
    };
    let start = if offset.is_nan() { 0 } else { (offset.max(0.0) as usize).min(source.len) };
    let count = if len.is_nan() { source.len - start } else { (len.max(0.0) as usize).min(source.len - start) };
    let view = unsafe { new_byte_view(buffer, start, count) };
    if let Some(made) = unsafe { view.cast::<ByteView>().as_mut() } {
        let tracking = if len.is_nan() && unsafe { (*source.store).flags } & STORE_RESIZABLE != 0 { BYTE_VIEW_TRACKING } else { 0 };
        made.tag = BYTE_VIEW_MAGIC | BYTE_VIEW_DATAVIEW | tracking;
    }
    view
}

/// `DataView.prototype.get*`: `kind` is `1`/`2`/`4`/`8` (unsigned ints), `-1`/`-2`/`-4`
/// (signed ints) or `-5`/`-9` (`Float32` / `Float64`; the width is `|kind| - 1` for floats).
/// The caller range-checks `offset`; out of range reads as `0`.
///
/// # Safety
///
/// `view` must be a byte view record.
#[no_mangle]
pub unsafe extern "C" fn thaw_dataview_get(view: *const u8, kind: f64, offset: f64, little: f64) -> f64 {
    let Some(bytes) = (unsafe { view_bytes(view) }) else { return 0.0 };
    let (width, signed, float) = dataview_kind(kind);
    let Some(chunk) = dataview_range(bytes.len(), offset, width).map(|start| &bytes[start..start + width]) else {
        return 0.0;
    };
    let mut le = [0u8; 8];
    le[..width].copy_from_slice(chunk);
    if little == 0.0 {
        le[..width].reverse();
    }
    if float && width == 2 {
        return f16_bits_to_f64(u16::from_le_bytes([le[0], le[1]]));
    }
    decode_scalar(&le[..width], if float { 2 } else { u32::from(signed) })
}

/// `DataView.prototype.set*`; see `thaw_dataview_get` for `kind`.
///
/// # Safety
///
/// `view` must be a byte view record.
#[no_mangle]
pub unsafe extern "C" fn thaw_dataview_set(view: *mut u8, kind: f64, offset: f64, value: f64, little: f64) {
    let Some(bytes) = (unsafe { view_bytes_mut(view) }) else { return };
    let (width, _, float) = dataview_kind(kind);
    let Some(start) = dataview_range(bytes.len(), offset, width) else { return };
    let mut le = if float {
        if width == 2 {
            f64_to_f16_bits(value).to_le_bytes().to_vec()
        } else if width == 4 { (value as f32).to_le_bytes().to_vec() } else { value.to_le_bytes().to_vec() }
    } else {
        // ToInt/ToUint: truncate, then wrap modulo 2^64 (the low `width` bytes are what is kept).
        let truncated = value.trunc();
        let wrapped = if !value.is_finite() {
            0
        } else if truncated.abs() < 9.0e18 {
            truncated as i64 as u64
        } else {
            truncated.rem_euclid(18446744073709551616.0) as u64
        };
        wrapped.to_le_bytes()[..width].to_vec()
    };
    if little == 0.0 {
        le.reverse();
    }
    bytes[start..start + width].copy_from_slice(&le);
}

fn dataview_kind(kind: f64) -> (usize, bool, bool) {
    match kind as i32 {
        -3 => (2, true, true),
        -5 => (4, true, true),
        -9 => (8, true, true),
        k if k < 0 => (-k as usize, true, false),
        k => (k as usize, false, false),
    }
}

fn dataview_range(len: usize, offset: f64, width: usize) -> Option<usize> {
    (offset >= 0.0 && offset.is_finite()).then_some(offset as usize).filter(|start| start.checked_add(width).is_some_and(|end| end <= len))
}

#[no_mangle]
/// Console / type-test support: `field` 2 is whether an `ArrayBuffer` is detached, `field` 3 the record's address, `field` 0 is the inspect kind (`0` Buffer / `Uint8Array`, `1`
/// `ArrayBuffer`, `2` `DataView`), `field` 1 the view length.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_console_info(buffer: *const u8, field: f64) -> f64 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else { return 0.0 };
    if field == 2.0 {
        return f64::from(u8::from(view.tag & BYTE_VIEW_DETACHED != 0));
    }
    // Field 3: the record's address, so `a === b` on two byte values is record identity (`buf.buffer === buf.buffer`).
    if field == 3.0 {
        return (view as *const ByteView as usize) as f64;
    }
    // Field 6: 1 when the view is detached or out of bounds (its methods then throw).
    if field == 6.0 {
        return f64::from(u8::from(view.tag & (BYTE_VIEW_DETACHED | BYTE_VIEW_OUT_OF_BOUNDS) != 0));
    }
    // Field 8: 1 for a `SharedArrayBuffer` (an `ArrayBuffer` store flagged `STORE_SAB`; its inspect kind stays 1).
    if field == 8.0 {
        return f64::from(u8::from(view_flags(view) & BYTE_VIEW_ARRAY_BUFFER != 0 && unsafe { (*view.store).flags } & STORE_SAB != 0));
    }
    // Field 7: 1 for a `SharedArrayBuffer` whose store is a refcounted block shared with other threads.
    if field == 7.0 {
        return f64::from(u8::from(unsafe { (*view.store).flags } & STORE_SHARED != 0));
    }
    // Fields 4 / 5: `ArrayBuffer.prototype.resizable` / `maxByteLength`.
    if field == 4.0 || field == 5.0 {
        let store = unsafe { &*view.store };
        return if field == 4.0 { f64::from(u8::from(store.flags & STORE_RESIZABLE != 0)) } else if store.flags & STORE_RESIZABLE != 0 { store.max as f64 } else { store.len as f64 };
    }
    if field != 0.0 {
        return view.len as f64;
    }
    let flags = view_flags(view);
    if flags & BYTE_VIEW_DATAVIEW != 0 {
        2.0
    } else if flags & BYTE_VIEW_ARRAY_BUFFER != 0 {
        1.0
    } else if flags & BYTE_VIEW_BUFFER == 0 {
        3.0 // a plain `Uint8Array`
    } else {
        0.0
    }
}

#[no_mangle]
/// First byte of a view record (null for a null record). Layout-independent access for other archives.
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_data(buffer: *const u8) -> *mut u8 {
    unsafe { coerce_view(buffer).as_ref() }.map_or(std::ptr::null_mut(), |view| view.base)
}

#[no_mangle]
/// Console support: the bytes to list for `buffer` (a `DataView` shows its whole store).
///
/// # Safety
///
/// `buffer` must be a byte view record.
pub unsafe extern "C" fn thaw_bytes_console_target(buffer: *const u8) -> *mut u8 {
    let is_dataview = unsafe { coerce_view(buffer).as_ref() }.is_some_and(|view| view_flags(view) & BYTE_VIEW_DATAVIEW != 0);
    if is_dataview { unsafe { thaw_bytes_buffer(buffer) } } else { buffer.cast_mut() }
}

/// IEEE half precision, round to nearest even (Rust's `f16` is still unstable).
fn f64_to_f16_bits(value: f64) -> u16 {
    let sign = ((value.to_bits() >> 48) & 0x8000) as u16;
    let magnitude = value.abs();
    if value.is_nan() {
        return sign | 0x7e00;
    }
    if magnitude >= 65520.0 {
        return sign | 0x7c00;
    }
    let exponent = ((magnitude.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    if exponent < -14 {
        // Subnormal (or zero): a multiple of 2^-24; rounding up to 1024 lands on the smallest normal.
        return sign | (magnitude * 16777216.0).round_ties_even() as u16;
    }
    let mut mantissa = ((magnitude / 2f64.powi(exponent) - 1.0) * 1024.0).round_ties_even() as u16;
    let mut biased = (exponent + 15) as u16;
    if mantissa == 1024 {
        mantissa = 0;
        biased += 1;
    }
    if biased >= 31 {
        return sign | 0x7c00;
    }
    sign | (biased << 10) | mantissa
}

fn f16_bits_to_f64(bits: u16) -> f64 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 31);
    let mantissa = f64::from(bits & 1023);
    sign * match exponent {
        0 => mantissa * 2f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mantissa / 1024.0) * 2f64.powi(exponent - 15),
    }
}

#[no_mangle]
/// `new ArrayBuffer(len, { maxByteLength })`: a zero-filled resizable `ArrayBuffer` whose `max` bytes are reserved
/// inline. Null (the caller throws a RangeError) when `len > max` or `max` is beyond the inline limit.
pub extern "C" fn thaw_arraybuffer_alloc_resizable(len: f64, max: f64) -> *mut u8 {
    let (len, max) = (if len.is_finite() && len > 0.0 { len as usize } else { 0 }, if max.is_finite() && max > 0.0 { max as usize } else { 0 });
    if len > max || max > MAX_RESIZABLE_BYTES {
        return std::ptr::null_mut();
    }
    unsafe { alloc_byte_owner_cap(len, max, BYTE_VIEW_ARRAY_BUFFER, max, true) }
}

#[no_mangle]
/// `new SharedArrayBuffer(len[, { maxByteLength }])` (`max` NaN: fixed length, not growable). Null on an invalid length.
pub extern "C" fn thaw_sab_alloc_local(len: f64, max: f64) -> *mut u8 {
    // A fixed-length buffer lives in a refcounted block other threads can share; a growable one stays thread-local.
    let output = if max.is_nan() { thaw_sab_alloc(len) } else { thaw_arraybuffer_alloc_resizable(len, max) };
    if let Some(view) = unsafe { coerce_view(output).as_ref() } {
        unsafe { (*view.store).flags |= STORE_SAB };
    }
    output
}

#[no_mangle]
/// `ab.resize(newLength)`: `0` done, `1` not resizable (or detached; the caller throws a TypeError), `2` a length
/// beyond `maxByteLength` (RangeError). Every view of the store is updated: the `ArrayBuffer` view and
/// length-tracking views follow the new length, fixed-length views go out of bounds (length 0) when the store no
/// longer covers them and come back when it grows.
///
/// # Safety
///
/// `buffer` must be an `ArrayBuffer` view record.
pub unsafe extern "C" fn thaw_arraybuffer_resize(buffer: *const u8, length: f64) -> f64 {
    let Some(view) = (unsafe { coerce_view(buffer).as_ref() }) else {
        return 1.0;
    };
    let store = unsafe { &mut *view.store };
    if store.flags & STORE_RESIZABLE == 0 || store.flags & STORE_DETACHED != 0 {
        return 1.0;
    }
    if !(length >= 0.0 && length.is_finite()) || length > store.max as f64 || (store.flags & STORE_SAB != 0 && length < store.len as f64) {
        return 2.0;
    }
    let new_len = length as usize;
    if new_len < store.len {
        unsafe { std::slice::from_raw_parts_mut(store.data.add(new_len), store.len - new_len) }.fill(0);
    }
    store.len = new_len;
    let mut current = store.views;
    while !current.is_null() {
        unsafe {
            let v = &mut *current;
            let offset = (v.base as usize).saturating_sub(store.data as usize);
            if v.tag & BYTE_VIEW_ARRAY_BUFFER != 0 {
                v.len = new_len;
            } else if v.tag & BYTE_VIEW_TRACKING != 0 {
                if offset <= new_len {
                    v.len = (new_len - offset) / view_width(v);
                    v.tag &= !BYTE_VIEW_OUT_OF_BOUNDS;
                } else {
                    v.len = 0;
                    v.tag |= BYTE_VIEW_OUT_OF_BOUNDS;
                }
            } else if offset + v.fixed_len * view_width(v) <= new_len {
                v.len = v.fixed_len;
                v.tag &= !BYTE_VIEW_OUT_OF_BOUNDS;
            } else {
                v.len = 0;
                v.tag |= BYTE_VIEW_OUT_OF_BOUNDS;
            }
            current = v.next;
        }
    }
    0.0
}

#[no_mangle]
/// `ab.transfer(newLength?)` / `ab.transferToFixedLength(newLength?)`: the contents move into a
/// fresh `ArrayBuffer` (a `NaN` length keeps the size) and `buffer` becomes detached.
///
/// # Safety
///
/// `buffer` must be an `ArrayBuffer` view record.
pub unsafe extern "C" fn thaw_arraybuffer_transfer(buffer: *mut u8, length: f64) -> *mut u8 {
    let Some(source) = (unsafe { coerce_view(buffer).cast_mut().as_mut() }) else {
        return std::ptr::null_mut();
    };
    let size = if length.is_nan() { source.len } else { length.max(0.0) as usize };
    let output = unsafe { alloc_byte_owner(size, BYTE_VIEW_ARRAY_BUFFER) };
    if let Some(target) = unsafe { view_bytes_mut(output) } {
        let copied = size.min(source.len);
        target[..copied].copy_from_slice(unsafe { std::slice::from_raw_parts(source.base, copied) });
    }
    // The bytes moved: every view of the store reads length 0, not just the one `transfer()` was called on.
    source.len = 0;
    source.tag |= BYTE_VIEW_DETACHED;
    let store = unsafe { &mut *source.store };
    store.flags |= STORE_DETACHED;
    let mut view = store.views;
    while !view.is_null() {
        unsafe {
            (*view).len = 0;
            (*view).tag |= BYTE_VIEW_DETACHED;
            view = (*view).next;
        }
    }
    output
}

#[cfg(test)]
mod external_store_tests {
    use super::*;

    #[test]
    fn a_non_tracing_reset_frees_every_out_of_arena_store() {
        let cap = EXTERNAL_THRESHOLD + 16;
        let layout = std::alloc::Layout::from_size_align(cap, 16).unwrap();
        let before = EXTERNAL_STORES.with(|stores| stores.borrow().len());
        for record in [0x10usize, 0x20, 0x30] {
            let data = unsafe { std::alloc::alloc_zeroed(layout) };
            EXTERNAL_STORES.with(|stores| stores.borrow_mut().push((record, data, cap)));
        }
        assert_eq!(EXTERNAL_STORES.with(|stores| stores.borrow().len()), before + 3);
        release_external_stores(false);
        assert_eq!(EXTERNAL_STORES.with(|stores| stores.borrow().len()), 0);
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;

    #[test]
    fn an_engine_detach_zeroes_the_views_over_an_external_store() {
        let mut backing = vec![9u8; 32];
        unsafe {
            let buffer = thaw_bytes_from_external(backing.as_mut_ptr(), 32, 8, 16, 0, 424242);
            assert_eq!((*buffer.cast::<ByteView>()).len as f64, 16.0);
            thaw_arena::store_detached(424242);
            assert_eq!((*buffer.cast::<ByteView>()).len as f64, 0.0);
            // a view derived from it before the detach observes the detach too (length 0)
            let attached = thaw_bytes_from_external(backing.as_mut_ptr(), 32, 0, 32, 0, 424244);
            let derived = thaw_bytes_subarray(attached, 4.0, 12.0);
            let sliced = thaw_bytes_slice(attached, 2.0, 6.0);
            let nested = thaw_bytes_subarray(derived, 1.0, 3.0);
            assert_eq!((*derived.cast::<ByteView>()).len as f64, 8.0);
            thaw_arena::store_detached(424244);
            assert_eq!((*derived.cast::<ByteView>()).len as f64, 0.0);
            assert_eq!((*sliced.cast::<ByteView>()).len as f64, 0.0);
            assert_eq!((*nested.cast::<ByteView>()).len as f64, 0.0);
            assert_eq!((*attached.cast::<ByteView>()).len as f64, 0.0);
            // a detach of another pin leaves a fresh view alone
            let other = thaw_bytes_from_external(backing.as_mut_ptr(), 32, 0, 32, 0, 424243);
            thaw_arena::store_detached(424242);
            assert_eq!((*other.cast::<ByteView>()).len as f64, 32.0);
        }
    }

    #[test]
    fn derived_views_keep_the_plain_uint8array_kind() {
        unsafe {
            let plain = thaw_bytes_as_u8(thaw_bytes_alloc(4.0));
            let kind = |view: *const u8| thaw_bytes_console_info(view, 0.0);
            assert_eq!(kind(plain), 3.0);
            assert_eq!(kind(thaw_bytes_subarray(plain, 1.0, 3.0)), 3.0);
            assert_eq!(kind(thaw_bytes_slice(plain, 1.0, 3.0)), 3.0);
            let buffer = thaw_bytes_alloc(4.0);
            assert_eq!(kind(thaw_bytes_slice(buffer, 1.0, 3.0)), 0.0);
            // a freshly narrowed result takes its source's kind
            assert_eq!(kind(thaw_bytes_retag_like(thaw_bytes_alloc(2.0), plain)), 3.0);
            assert_eq!(kind(thaw_bytes_retag_like(thaw_bytes_alloc(2.0), buffer)), 0.0);
        }
    }

    #[test]
    fn half_precision_conversion_rounds_like_ieee() {
        for (value, bits) in [
            (1.0, 0x3c00),
            (-2.0, 0xc000),
            (65504.0, 0x7bff),
            (65520.0, 0x7c00),
            (1.337, 0x3d59),
            (5.960464477539063e-8, 0x0001),
            (6.103515625e-5, 0x0400),
            (-0.0, 0x8000),
            (f64::INFINITY, 0x7c00),
        ] {
            assert_eq!(f64_to_f16_bits(value), bits, "{value}");
        }
        assert_eq!(f16_bits_to_f64(0x3d59), 1.3369140625);
        assert!(f16_bits_to_f64(f64_to_f16_bits(f64::NAN)).is_nan());
    }

    #[test]
    fn dataview_wraps_integers_and_checks_ranges() {
        unsafe {
            let buffer = thaw_arraybuffer_alloc(8.0);
            let view = thaw_dataview_new(buffer, 2.0, 4.0);
            thaw_dataview_set(view, -1.0, 0.0, -2.0, 1.0);
            thaw_dataview_set(view, -4.0, 0.0, 4294967295.0 + 3.0, 0.0);
            assert_eq!(thaw_dataview_get(view, 1.0, 0.0, 0.0), 0.0);
            assert_eq!(thaw_dataview_get(view, -4.0, 0.0, 0.0), 2.0);
            assert_eq!(thaw_dataview_get(view, -4.0, 1.0, 0.0), 0.0, "out of range reads 0");
            assert_eq!(thaw_bytes_console_info(view, 0.0), 2.0);
            assert_eq!(thaw_bytes_console_info(buffer, 0.0), 1.0);
        }
    }
}
