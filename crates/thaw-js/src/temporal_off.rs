//! `temporal` cargo feature off: no `Temporal` global (the CLI proves the program never names it).

use crate::Interp;

impl Interp {
    pub(crate) fn install_temporal(&mut self) {}
}
