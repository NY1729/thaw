//! Flat UTF-16 strings and atoms (interned property keys, compared by word).
// ponytail: every string is UTF-16; a one-byte form and ropes come with the string builtins, where memory and
// concatenation are measured.

use crate::heap::{CellType, Tracer};
use crate::value::Value;
use crate::{Runtime, STRING};

pub(crate) const TYPE: CellType = CellType {
    trace: trace_nothing,
    finalize: None,
};

unsafe fn trace_nothing(_: *mut u8, _: &mut Tracer) {}

/// Payload: `len: usize`, then `len` code units.
const UNITS: usize = 8;

impl Runtime {
    pub fn string(&mut self, units: &[u16]) -> Value {
        let p = self.heap.alloc(STRING, UNITS + units.len() * 2).as_ptr();
        // SAFETY: the cell holds the length and `units.len()` code units.
        unsafe {
            p.cast::<usize>().write(units.len());
            p.add(UNITS)
                .cast::<u16>()
                .copy_from_nonoverlapping(units.as_ptr(), units.len());
        }
        Value::cell(p)
    }

    /// The one string cell of this text that property keys use. Atoms live as long as the runtime.
    pub fn atom(&mut self, text: &str) -> Value {
        let units: Box<[u16]> = text.encode_utf16().collect();
        self.atom_units(&units)
    }

    // ponytail: atoms made from computed keys are never freed; weak atoms when dictionaries with churning keys matter
    pub fn atom_units(&mut self, units: &[u16]) -> Value {
        if let Some(&atom) = self.atoms.get(units) {
            return atom;
        }
        let atom = self.string(units);
        // SAFETY: a cell just allocated; the atom table is not scanned, so the table holds a handle.
        unsafe { crate::heap::Heap::retain(atom.as_cell().expect("a string is a cell")) };
        self.atoms.insert(units.into(), atom);
        atom
    }
}

/// Whether `v` is a string cell.
pub fn is_string(v: Value) -> bool {
    // SAFETY: a cell value is a live cell of this heap.
    v.as_cell()
        .is_some_and(|p| unsafe { crate::heap::Heap::kind(p) } == STRING)
}

/// The code units of a string value.
///
/// # Safety
/// `s` is a live string of this runtime, and the slice is not used past its life.
pub unsafe fn units<'a>(s: Value) -> &'a [u16] {
    let p = s.as_cell().expect("a string is a cell");
    std::slice::from_raw_parts(p.add(UNITS).cast::<u16>(), p.cast::<usize>().read())
}
