//! `node-crypto` cargo feature off: no node:crypto natives (the CLI proves the program never reaches them).

use crate::Interp;

pub(crate) fn install(_: &mut Interp) {}
