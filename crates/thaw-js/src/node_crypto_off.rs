//! `node-crypto` cargo feature off: no node:crypto natives (the CLI proves the program never reaches them).

use crate::Interp;

pub(crate) fn install(_: &mut Interp) {}

impl Interp {
    /// Nothing to load: the scanner's method census (scan.rs) calls this on every build.
    pub(crate) fn force_node_crypto(&mut self) {}
}
