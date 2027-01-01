//! `tls` cargo feature off: no TLS natives (the CLI proves the program never reaches them).

use std::io;

pub(crate) fn socket_option(_: u32, _: &str, _: bool, _: u32) -> Option<io::Result<()>> {
    None
}
