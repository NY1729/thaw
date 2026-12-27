//! The new execution core of thaw-js, built beside the old one and switched in once it passes the same suites.
//! So far: the value word, the heap, strings with atoms, and objects with shapes. Bytecode and the interpreter
//! build on these.

pub mod heap;
pub mod object;
pub mod string;
pub mod value;

use std::collections::HashMap;

use heap::{CellType, Heap};
use value::Value;

/// Cell kinds: indices into [`TYPES`].
pub(crate) const STRING: u8 = 0;
pub(crate) const SHAPE: u8 = 1;
pub(crate) const OBJECT: u8 = 2;
pub(crate) const SLOTS: u8 = 3;

static TYPES: [CellType; 4] = [
    string::TYPE,
    object::SHAPE_TYPE,
    object::OBJECT_TYPE,
    object::SLOTS_TYPE,
];

/// One realm's heap and the tables rooted in it.
pub struct Runtime {
    pub heap: Heap,
    atoms: HashMap<Box<[u16]>, Value>,
    /// Empty shapes, by prototype word.
    roots: HashMap<u64, Value>,
}

impl Runtime {
    /// Run `f` with a new runtime; values on the stack below this call are roots.
    pub fn run<R>(stress: bool, f: impl FnOnce(&mut Runtime) -> R) -> R {
        let mut heap = Heap::new(&TYPES);
        heap.stress = stress;
        let mut rt = Runtime {
            heap,
            atoms: HashMap::new(),
            roots: HashMap::new(),
        };
        Heap::enter(&mut rt, |rt| &mut rt.heap, f)
    }
}
