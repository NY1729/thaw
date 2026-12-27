//! A compiled regular expression in a heap cell. `RegExp` itself is in the prelude.

use std::rc::Rc;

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
        let regexp = p.cast::<*const Regexp>().read();
        if !regexp.is_null() {
            drop(Rc::from_raw(regexp));
        }
    }),
};

impl Runtime {
    // ponytail: a surrogate alone in a pattern compiles as U+FFFD, and a character beyond U+FFFF in a pattern
    // without `u` as one character, not two; split them when a program matches such text
    pub(crate) fn regexp(&mut self, source: Vec<u16>, flags: String) -> Result<Value, String> {
        // a literal is evaluated again and again: compile each pattern once
        // ponytail: never emptied; bound it if a program builds patterns without end
        let key = (source, flags);
        let data = match self.patterns.get(&key) {
            Some(data) => data.clone(),
            None => {
                let text = String::from_utf16_lossy(&key.0);
                let regex = regress::Regex::with_flags(&text, key.1.as_str());
                let data = Rc::new(Regexp {
                    regex: regex.map_err(|e| e.to_string())?,
                    source: key.0.clone(),
                    flags: key.1.clone(),
                });
                self.patterns.insert(key, data.clone());
                data
            }
        };
        Ok(self.regexp_cell(data))
    }

    /// A cell for one more expression of the pattern `data`.
    pub(crate) fn regexp_cell(&mut self, data: Rc<Regexp>) -> Value {
        let p = self.heap.alloc(REGEXP, 8).as_ptr();
        // SAFETY: the zeroed cell holds one pointer.
        unsafe { p.cast::<*const Regexp>().write(Rc::into_raw(data)) };
        Value::cell(p)
    }
}

/// The shared record behind the expression in the cell `v`.
///
/// # Safety
/// `v` is a live value of this runtime.
pub(crate) unsafe fn data(v: Value) -> Option<Rc<Regexp>> {
    let p = v.as_cell()?;
    (Heap::kind(p) == REGEXP).then(|| {
        let data = p.cast::<*const Regexp>().read();
        Rc::increment_strong_count(data);
        Rc::from_raw(data)
    })
}

/// The expression in the cell `v`, if it is one.
///
/// # Safety
/// `v` is a live value of this runtime, and the reference is not used past its life.
pub(crate) unsafe fn of<'a>(v: Value) -> Option<&'a Regexp> {
    let p = v.as_cell()?;
    (Heap::kind(p) == REGEXP).then(|| &**p.cast::<*const Regexp>())
}
