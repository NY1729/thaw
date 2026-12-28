//! Flat UTF-16 strings and atoms (interned property keys, compared by word).
// ponytail: every string is UTF-16; a one-byte form and ropes come with the string builtins, where memory and
// concatenation are measured.

use crate::heap::{CellType, Tracer};
use crate::value::Value;
use crate::{Runtime, STRING, SYMBOL};

pub(crate) const TYPE: CellType = CellType {
    trace: trace_nothing,
    finalize: None,
};

unsafe fn trace_nothing(_: *mut u8, _: &mut Tracer) {}

/// A symbol: the payload is its description, a string or undefined. Its address is its identity, and it is a property
/// key as it is.
pub(crate) const SYMBOL_TYPE: CellType = CellType {
    trace: |p, t| unsafe { t.value(p.cast::<Value>().read()) },
    finalize: None,
};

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

    /// `a` followed by `b`, or nothing if that is longer than a string may be.
    ///
    /// # Safety
    /// `a` and `b` are live strings of this runtime.
    pub(crate) unsafe fn concat(&mut self, a: Value, b: Value) -> Option<Value> {
        let (x, y) = (units(a), units(b));
        let len = x.len() + y.len();
        if len > 1 << 28 {
            return None;
        }
        // ponytail: concatenation copies; ropes when the string benches say so
        let p = self.heap.alloc(STRING, UNITS + len * 2).as_ptr();
        p.cast::<usize>().write(len);
        let to = p.add(UNITS).cast::<u16>();
        to.copy_from_nonoverlapping(x.as_ptr(), x.len());
        to.add(x.len())
            .copy_from_nonoverlapping(y.as_ptr(), y.len());
        std::hint::black_box((a, b));
        Some(Value::cell(p))
    }

    pub(crate) fn symbol(&mut self, description: Value) -> Value {
        // the second word, zero unless set, marks a private name
        let p = self.heap.alloc(SYMBOL, 16).as_ptr();
        // SAFETY: the cell holds two words.
        unsafe { p.cast::<Value>().write(description) };
        std::hint::black_box(description);
        Value::cell(p)
    }

    /// The key of a class's `#name`: a symbol that reflection does not show.
    pub(crate) fn private_name(&mut self, description: Value) -> Value {
        let v = self.symbol(description);
        // SAFETY: the symbol cell just made.
        unsafe { v.as_cell().expect("a cell").add(8).write(1) };
        v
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
        unsafe {
            let p = atom.as_cell().expect("a string is a cell");
            crate::heap::Heap::retain(p);
            crate::heap::Heap::set_flag(p);
        }
        self.atoms.insert(units.into(), atom);
        atom
    }
}

impl Runtime {
    /// The atom of a string's text.
    ///
    /// # Safety
    /// `s` is a live string of this runtime.
    pub(crate) unsafe fn atom_of(&mut self, s: Value) -> Value {
        if crate::heap::Heap::flag(s.as_cell().expect("a string is a cell")) {
            return s;
        }
        let atom = self.atom_units(units(s));
        std::hint::black_box(s);
        atom
    }

    /// The atom of a non-negative integer, as a property key.
    pub(crate) fn index_atom(&mut self, n: u32) -> Value {
        match self.indices.get(n as usize) {
            Some(&atom) if atom != Value::EMPTY => atom,
            _ => {
                let atom = self.atom(&n.to_string());
                if n < 1024 {
                    let len = self.indices.len().max(n as usize + 1);
                    self.indices.resize(len, Value::EMPTY);
                    self.indices[n as usize] = atom;
                }
                atom
            }
        }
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

pub(crate) fn is_symbol(v: Value) -> bool {
    // SAFETY: a cell value is a live cell of this heap.
    v.as_cell()
        .is_some_and(|p| unsafe { crate::heap::Heap::kind(p) } == SYMBOL)
}

/// The text of a property key; a symbol has none, so it is never an index or a special name.
///
/// # Safety
/// `key` is a live property key of this runtime.
pub(crate) unsafe fn key_units<'a>(key: Value) -> &'a [u16] {
    if is_symbol(key) {
        &[]
    } else {
        units(key)
    }
}

/// # Safety
/// `v` is a live symbol.
pub(crate) unsafe fn description(v: Value) -> Value {
    v.as_cell()
        .expect("a symbol is a cell")
        .cast::<Value>()
        .read()
}

pub(crate) fn is_private(v: Value) -> bool {
    // SAFETY: a symbol has two words.
    is_symbol(v) && unsafe { v.as_cell().expect("a cell").add(8).read() != 0 }
}
