//! The text of a `Value::String`, with the UTF-16 view of the last one asked about kept, so that reading a long
//! string's `length` and characters in a loop does not scan it each time.
use std::cell::RefCell;
use std::rc::Rc;

/// Shorter texts are cheaper to scan than to remember.
const CACHED_BYTES: usize = 64;

/// The UTF-16 units of a text, or `None` for ASCII, whose units are its bytes.
pub(crate) type Units = Option<Rc<[u16]>>;

thread_local! {
    // (address, length) of one live `Text`; its `Drop` clears this before the address can be reused
    static LAST: RefCell<(usize, usize, Units)> = const { RefCell::new((0, 0, None)) };
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Text(String);

impl Text {
    pub(crate) fn into_string(mut self) -> String {
        self.forget();
        std::mem::take(&mut self.0)
    }

    pub(crate) fn units(&self, decode: impl FnOnce(&[u8]) -> Vec<u16>) -> Units {
        let make = |decode: Box<dyn FnOnce() -> Vec<u16> + '_>| {
            (!self.0.is_ascii()).then(|| Rc::<[u16]>::from(decode()))
        };
        if self.0.len() < CACHED_BYTES {
            return make(Box::new(|| decode(self.0.as_bytes())));
        }
        let key = (self.0.as_ptr() as usize, self.0.len());
        if let Some(units) = LAST.with(|last| {
            let last = last.borrow();
            ((last.0, last.1) == key).then(|| last.2.clone())
        }) {
            return units;
        }
        let units = make(Box::new(|| decode(self.0.as_bytes())));
        LAST.with(|last| *last.borrow_mut() = (key.0, key.1, units.clone()));
        units
    }

    fn forget(&self) {
        if self.0.len() >= CACHED_BYTES {
            let address = self.0.as_ptr() as usize;
            let _ = LAST.try_with(|last| {
                let mut last = last.borrow_mut();
                if last.0 == address {
                    *last = (0, 0, None);
                }
            });
        }
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        self.forget();
    }
}

impl std::ops::Deref for Text {
    type Target = String;
    fn deref(&self) -> &String {
        &self.0
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self(text)
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(text.to_string())
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &Text) -> Vec<u16> {
        let decode = |bytes: &[u8]| std::str::from_utf8(bytes).unwrap().encode_utf16().collect();
        text.units(decode)
            .map_or_else(|| text.bytes().map(u16::from).collect(), |u| u.to_vec())
    }

    // a freed buffer is commonly handed to the next text of the same length
    #[test]
    fn a_dropped_text_is_forgotten() {
        for round in 0..200 {
            let letter = if round % 2 == 0 { "é" } else { "à" };
            let text = Text::from(letter.repeat(100));
            assert_eq!(
                units(&text),
                letter.repeat(100).encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(units(&text), units(&text.clone()));
            let ascii = Text::from("a".repeat(200));
            assert_eq!(units(&ascii).len(), 200);
        }
    }
}
