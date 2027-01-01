//! Reference counts of the script-side handle table (`js/bridge.js`), shared with it: retaining, and releasing all
//! but the last reference, only touch memory here. An id is `generation * 2^32 + slot + 1`.

use std::cell::{Cell, RefCell};

/// Slots per chunk; chunks are allocated as the table grows and never move.
const SLOTS: usize = 1 << 16;

type Chunk = [[Cell<u32>; 2]; SLOTS];

thread_local! {
    static CHUNKS: RefCell<Vec<&'static Chunk>> = RefCell::default();
}

/// The `[generation, references]` words of chunk `index`, as an `ArrayBuffer` over the same memory.
pub(crate) fn chunk_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: usize,
) -> v8::Local<'s, v8::ArrayBuffer> {
    let chunk = CHUNKS.with(|chunks| {
        let mut chunks = chunks.borrow_mut();
        while chunks.len() <= index {
            // leaked: the buffer handed to the isolate points into it
            chunks.push(Box::leak(Box::new(std::array::from_fn(|_| {
                Default::default()
            }))));
        }
        chunks[index]
    });
    unsafe extern "C" fn keep(_: *mut std::ffi::c_void, _: usize, _: *mut std::ffi::c_void) {}
    // SAFETY: the chunk lives for the rest of the process, so there is nothing to delete; `Cell` allows the writes.
    let store = unsafe {
        v8::ArrayBuffer::new_backing_store_from_ptr(
            std::ptr::from_ref(chunk).cast_mut().cast(),
            std::mem::size_of::<Chunk>(),
            keep,
            std::ptr::null_mut(),
        )
    };
    v8::ArrayBuffer::with_backing_store(scope, &store.make_shared())
}

/// Calls `with` on the live slot of `id`: its index and counts.
fn live<T>(id: u64, with: impl FnOnce(usize, &[Cell<u32>; 2]) -> T) -> Option<T> {
    let index = (id as u32).checked_sub(1)? as usize;
    // `try_with`: thread-local destructors may release handles after this table is gone.
    let chunk = CHUNKS
        .try_with(|chunks| chunks.borrow().get(index / SLOTS).copied())
        .ok()??;
    let slot = &chunk[index % SLOTS];
    (slot[0].get() == (id >> 32) as u32 && slot[1].get() > 0).then(|| with(index, slot))
}

/// The slot of a live `id` in bridge.js's table.
pub(crate) fn slot(id: u64) -> Option<u32> {
    live(id, |index, _| index as u32)
}

pub(crate) fn retain(id: u64) -> bool {
    live(id, |_, slot| slot[1].set(slot[1].get() + 1)).is_some()
}

pub(crate) fn release(id: u64) -> bool {
    let last = live(id, |index, slot| {
        let left = slot[1].get() - 1;
        slot[1].set(left);
        (left == 0).then_some(index)
    });
    if let Some(Some(index)) = last {
        let _ = crate::bridge::number("reclaim", &[crate::bridge::Arg::Num(index as f64)]);
    }
    last.is_some()
}

#[cfg(test)]
mod tests {
    use crate::bridge::{number, Arg};

    #[test]
    fn counts_are_shared_with_the_script_table() {
        let store = || number("store", &[Arg::Text("v")]).unwrap() as u64;
        let id = store();
        assert!(super::retain(id));
        assert!(super::release(id));
        assert!(super::release(id), "the last reference");
        assert!(!super::release(id) && !super::retain(id));
        // the slot is reused under a new generation
        let next = store();
        assert_eq!(next as u32, id as u32);
        assert_ne!(next, id);
        // released by the script, seen here
        assert_eq!(number("release", &[Arg::Num(next as f64)]), Ok(1.0));
        assert!(!super::retain(next));
    }

    #[test]
    fn rust_answers_queries_as_the_script_does() {
        let make = number("newFunction", &[Arg::Text(
            r#"["return [undefined, null, true, 0, -0, 1.5, NaN, -1/0, 1e21, '', 'a', 2n, Symbol(), {}, [], () => 1, new Proxy([], {})]"]"#,
        )])
        .unwrap();
        let list = number(
            "callHandle",
            &[
                Arg::Num(make),
                Arg::Text(r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#),
                Arg::Bool(false),
            ],
        )
        .unwrap();
        for i in 0..17 {
            let id = number(
                "getPropertyKey",
                &[Arg::Num(list), Arg::Text(&format!("\"{i}\""))],
            )
            .unwrap();
            assert!(crate::bridge::query_fast(id as u64, 0).is_some());
            for op in [0u8, 1, 4, 5, 6, 7, 9, 10, 14, 16] {
                if let Some(fast) = crate::bridge::query_fast(id as u64, op) {
                    let slow =
                        crate::bridge::text("query", &[Arg::Num(id), Arg::Num(f64::from(op))]);
                    assert_eq!(Ok(fast), slow, "value {i}, operation {op}");
                }
            }
        }
    }

    #[test]
    fn a_primitive_read_runs_the_getter_or_trap_once() {
        use crate::bridge::{get_primitive, Got};
        let make = number("newFunction", &[Arg::Text(
            r#"["let n = 0; const o = { get one() { return ++n }, t: true, z: null, s: 'x', get bad() { throw new RangeError('no ' + ++n) } }; return [o, new Proxy(o, { get: (t, k) => k === 'traps' ? n : (++n, t[k]) })]"]"#,
        )])
        .unwrap();
        let list = number(
            "callHandle",
            &[
                Arg::Num(make),
                Arg::Text(r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#),
                Arg::Bool(false),
            ],
        )
        .unwrap();
        let item =
            |key: &str| number("getPropertyKey", &[Arg::Num(list), Arg::Text(key)]).unwrap() as u64;
        let (o, proxy) = (item(r#""0""#), item(r#""1""#));
        let read = |id, key: &str| get_primitive(id, &format!("\"{key}\"")).unwrap();
        assert_eq!(read(o, "one"), Got::Number(1.0));
        assert_eq!(read(o, "t"), Got::Bool(true));
        assert_eq!(read(o, "z"), Got::Null);
        assert_eq!(read(o, "missing"), Got::Undefined);
        assert!(matches!(read(o, "s"), Got::Handle(Ok(id)) if id > 0.0));
        assert!(matches!(read(o, "bad"), Got::Handle(Err(text)) if text.contains("no 2")));
        // one trap and one getter
        assert_eq!(read(proxy, "one"), Got::Number(4.0));
        assert_eq!(read(proxy, "traps"), Got::Number(4.0));
        assert_eq!(get_primitive(0, r#""x""#), None);
    }

    /// A dynamic `buffer[i]` loop: one object stored and released over and over while many others are live.
    #[test]
    fn restoring_one_object_in_a_large_table_stays_fast() {
        for _ in 0..20_000 {
            number("newFunction", &[Arg::Text("[]")]).unwrap();
        }
        let start = std::time::Instant::now();
        for _ in 0..200_000 {
            let id = number("global", &[Arg::Text("Math")]).unwrap() as u64;
            assert!(super::release(id));
        }
        let elapsed = start.elapsed();
        assert!(elapsed.as_secs() < 10, "{elapsed:?}");
    }
}
