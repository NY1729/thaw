//! A compiled regular expression in a heap cell. `RegExp` itself is in the prelude.

use crate::heap::{CellType, Heap};
use crate::value::Value;
use crate::{Runtime, REGEXP};

pub(crate) struct Regexp {
    pub(crate) regex: regress::Regex,
    pub(crate) source: Vec<u16>,
    pub(crate) flags: String,
}

pub(crate) const TYPE: CellType = CellType {
    trace: |_, _| {},
    finalize: Some(|p| unsafe {
        let regexp = p.cast::<*mut Regexp>().read();
        if !regexp.is_null() {
            drop(Box::from_raw(regexp));
        }
    }),
};

impl Runtime {
    // ponytail: a surrogate alone in a pattern compiles as U+FFFD, and a character beyond U+FFFF in a pattern
    // without `u` as one character, not two; split them when a program matches such text
    pub(crate) fn regexp(&mut self, source: Vec<u16>, flags: String) -> Result<Value, String> {
        let regex = regress::Regex::with_flags(&String::from_utf16_lossy(&source), flags.as_str())
            .map_err(|e| e.to_string())?;
        let p = self.heap.alloc(REGEXP, 8).as_ptr();
        let data = Box::new(Regexp {
            regex,
            source,
            flags,
        });
        // SAFETY: the zeroed cell holds one pointer.
        unsafe { p.cast::<*mut Regexp>().write(Box::into_raw(data)) };
        Ok(Value::cell(p))
    }
}

/// The expression in the cell `v`, if it is one.
///
/// # Safety
/// `v` is a live value of this runtime, and the reference is not used past its life.
pub(crate) unsafe fn of<'a>(v: Value) -> Option<&'a Regexp> {
    let p = v.as_cell()?;
    (Heap::kind(p) == REGEXP).then(|| &**p.cast::<*mut Regexp>())
}
