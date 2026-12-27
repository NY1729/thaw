//! The new execution core of thaw-js, built beside the old one and switched in once it passes the same suites.
//! The value word, the heap, strings with atoms, objects with shapes, a register bytecode compiler and its
//! interpreter. A construct the compiler does not handle yet is a compile error, never a silent difference.

// what only the native compiler reads is unused where there is none
#![cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]

mod builtins;
mod cache;
mod compile;
mod date;
pub mod heap;
mod interp;
#[cfg(target_arch = "x86_64")]
mod jit;
pub mod object;
mod ops;
mod regexp;
pub mod string;
mod table;
mod typed;
pub mod value;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// FxHash: the keys are pointers and short texts from the program itself.
#[derive(Default)]
pub(crate) struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    // a word at a time: the text of every computed property key passes here
    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for w in &mut words {
            self.write_u64(u64::from_ne_bytes(w.try_into().expect("eight bytes")));
        }
        let rest = words.remainder();
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.write_u64(u64::from_ne_bytes(last));
        }
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    fn write_u16(&mut self, n: u16) {
        self.write_u64(n as u64);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

pub(crate) type Map<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

use heap::{CellType, Heap};
use value::Value;

/// Cell kinds: indices into [`TYPES`].
pub(crate) const STRING: u8 = 0;
pub(crate) const SHAPE: u8 = 1;
pub(crate) const OBJECT: u8 = 2;
pub(crate) const SLOTS: u8 = 3;
pub(crate) const ENV: u8 = 4;
pub(crate) const CLOSURE: u8 = 5;
pub(crate) const SYMBOL: u8 = 6;
pub(crate) const TABLE: u8 = 7;
pub(crate) const REGEXP: u8 = 8;
pub(crate) const GENERATOR: u8 = 9;
pub(crate) const BYTES: u8 = 10;
pub(crate) const VIEW: u8 = 11;

pub use interp::{run_script, Outcome};

static TYPES: [CellType; 12] = [
    string::TYPE,
    object::SHAPE_TYPE,
    object::OBJECT_TYPE,
    object::SLOTS_TYPE,
    interp::ENV_TYPE,
    interp::CLOSURE_TYPE,
    string::SYMBOL_TYPE,
    table::TYPE,
    regexp::TYPE,
    interp::GENERATOR_TYPE,
    typed::BYTES_TYPE,
    typed::VIEW_TYPE,
];

/// One realm's heap and the tables rooted in it.
pub struct Runtime {
    pub heap: Heap,
    /// Compiled regular expressions by source and flags.
    patterns: Map<(Vec<u16>, String), std::rc::Rc<regexp::Regexp>>,
    /// The same by the constants of a literal, which are atoms: an evaluation allocates nothing but its object.
    pub(crate) literals: Map<(u64, u64), std::rc::Rc<regexp::Regexp>>,
    atoms: Map<Box<[u16]>, Value>,
    /// The atoms of small integers, or empty.
    indices: Vec<Value>,
    /// Empty shapes, by prototype word.
    roots: Map<u64, Value>,
    /// Counts the changes that can bring a setter to a prototype chain.
    pub(crate) epoch: u32,
}

impl Runtime {
    /// A runtime with nothing in it: what `run`'s caller leaves behind when it takes the runtime.
    pub(crate) fn empty() -> Runtime {
        Runtime {
            heap: Heap::new(&TYPES),
            atoms: Map::default(),
            indices: Vec::new(),
            patterns: Default::default(),
            literals: Map::default(),
            roots: Map::default(),
            epoch: 0,
        }
    }

    /// Run `f` with a new runtime; values on the stack below this call are roots.
    pub fn run<R>(stress: bool, f: impl FnOnce(&mut Runtime) -> R) -> R {
        let mut heap = Heap::new(&TYPES);
        heap.stress = stress;
        let mut rt = Runtime {
            heap,
            atoms: Map::default(),
            indices: Vec::new(),
            patterns: Default::default(),
            literals: Map::default(),
            roots: Map::default(),
            epoch: 0,
        };
        Heap::enter(&mut rt, |rt| &mut rt.heap, f)
    }
}

/// How often the interpreter runs a function before compiling it.
pub const HOT: u32 = 8;
