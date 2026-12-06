//! `zlib` cargo feature off: no node:zlib / CompressionStream natives (the CLI proves the program never reaches them).

pub(crate) use crate::hexcodec::{hex_decode, hex_encode};
use crate::Interp;

pub(crate) fn install(_: &mut Interp) {}

pub(crate) fn active_for(_: usize) -> bool {
    false
}
