//! Byte storage (`ArrayBuffer`) and the views of it that typed arrays index into.

use crate::heap::{CellType, Heap};
use crate::value::Value;
use crate::{Runtime, BYTES, VIEW};

/// Payload: `len: usize`, then `len` bytes.
pub(crate) const BYTES_TYPE: CellType = CellType {
    trace: |_, _| {},
    finalize: None,
};

pub(crate) const VIEW_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        let view = &*p.cast::<View>();
        t.value(view.buffer);
        t.value(view.bytes);
    },
    finalize: None,
};

/// Element types, by the number the prelude gives them.
pub(crate) const SIZES: [usize; 9] = [1, 1, 1, 2, 2, 4, 4, 4, 8];
pub(crate) const NAMES: [&str; 9] = [
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
];

/// What a typed array's `internal` holds.
#[repr(C)]
pub(crate) struct View {
    /// The `ArrayBuffer` object the view was made of.
    pub(crate) buffer: Value,
    pub(crate) bytes: Value,
    pub(crate) offset: usize,
    pub(crate) length: usize,
    pub(crate) kind: usize,
}

impl Runtime {
    pub(crate) fn bytes(&mut self, length: usize) -> Value {
        let p = self.heap.alloc(BYTES, 8 + length).as_ptr();
        // SAFETY: a zeroed cell of this size.
        unsafe { p.cast::<usize>().write(length) };
        Value::cell(p)
    }

    pub(crate) fn view(&mut self, view: View) -> Value {
        let bytes = view.bytes;
        let p = self.heap.alloc(VIEW, std::mem::size_of::<View>()).as_ptr();
        // SAFETY: the cell holds a `View`.
        unsafe { p.cast::<View>().write(view) };
        std::hint::black_box(bytes);
        Value::cell(p)
    }
}

/// The contents of the byte cell `v`, if it is one.
///
/// # Safety
/// `v` is a live value of this runtime, and the slice is not used past its life.
pub(crate) unsafe fn contents<'a>(v: Value) -> Option<&'a mut [u8]> {
    let p = v.as_cell()?;
    (Heap::kind(p) == BYTES)
        .then(|| std::slice::from_raw_parts_mut(p.add(8), p.cast::<usize>().read()))
}

/// The view in the cell `v`, if it is one.
///
/// # Safety
/// As for [`contents`].
pub(crate) unsafe fn view<'a>(v: Value) -> Option<&'a View> {
    let p = v.as_cell()?;
    (Heap::kind(p) == VIEW).then(|| &*p.cast::<View>())
}

impl View {
    /// Element `i`, which is below `length`.
    ///
    /// # Safety
    /// The view's bytes are live.
    pub(crate) unsafe fn get(&self, i: usize) -> Value {
        let size = SIZES[self.kind];
        let bytes = &contents(self.bytes).expect("bytes")[self.offset + i * size..][..size];
        macro_rules! read {
            ($t:ty) => {
                <$t>::from_le_bytes(bytes.try_into().expect("one element")) as f64
            };
        }
        Value::number(match self.kind {
            0 => read!(i8),
            1 | 2 => read!(u8),
            3 => read!(i16),
            4 => read!(u16),
            5 => read!(i32),
            6 => read!(u32),
            7 => read!(f32),
            _ => read!(f64),
        })
    }

    /// Store the number `n` in element `i`, which is below `length`.
    ///
    /// # Safety
    /// As for [`View::get`].
    pub(crate) unsafe fn set(&self, i: usize, n: f64) {
        let size = SIZES[self.kind];
        let bytes = &mut contents(self.bytes).expect("bytes")[self.offset + i * size..][..size];
        // integer elements take the number modulo their width
        let int = crate::ops::to_int32(n);
        match self.kind {
            0 | 1 => bytes[0] = int as u8,
            2 => bytes[0] = n.clamp(0.0, 255.0).round_ties_even() as u8,
            3 | 4 => bytes.copy_from_slice(&(int as u16).to_le_bytes()),
            5 | 6 => bytes.copy_from_slice(&int.to_le_bytes()),
            7 => bytes.copy_from_slice(&(n as f32).to_le_bytes()),
            _ => bytes.copy_from_slice(&n.to_le_bytes()),
        }
    }
}
