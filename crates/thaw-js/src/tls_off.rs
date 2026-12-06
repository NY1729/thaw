//! `tls` cargo feature off: no TLS natives (the CLI proves the program never reaches them).

use crate::Interp;
use std::io;

pub(crate) fn install(_: &mut Interp) {}

pub(crate) fn socket_option(_: u32, _: &str, _: bool, _: u32) -> Option<io::Result<()>> {
    None
}
