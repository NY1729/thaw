//! The new execution core of thaw-js, built beside the old one and switched in once it passes the same suites.
//! So far: the value word and the heap. Shapes, bytecode and the interpreter build on these two.

pub mod heap;
pub mod value;
