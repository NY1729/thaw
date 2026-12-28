//! The hash table behind `Map` and `Set`: entries in the order they were added, each with a number of its own, so an
//! iterator that remembers the last number it saw stays right while entries come and go.

use std::hash::{Hash, Hasher};

use crate::heap::{CellType, Heap};
use crate::string::{is_string, units};
use crate::value::Value;
use crate::{Map, Runtime, TABLE};

/// A key as SameValueZero sees it: strings by their text, numbers by value, everything else by identity.
enum Key {
    Word(u64),
    // the string itself, which the entry keeps alive
    Text(Value),
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        match (self, other) {
            (Key::Word(a), Key::Word(b)) => a == b,
            // SAFETY: strings held by live entries, or by the caller looking one up.
            (Key::Text(a), Key::Text(b)) => unsafe { units(*a) == units(*b) },
            _ => false,
        }
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Key::Word(w) => w.hash(state),
            // SAFETY: as in `eq`.
            Key::Text(s) => unsafe { units(*s).hash(state) },
        }
    }
}

/// `-0` is `0`, and one number has one word.
fn canonical(v: Value) -> Value {
    match v.as_number() {
        Some(0.0) => Value::int(0),
        Some(n) => Value::number(n),
        None => v,
    }
}

fn key(v: Value) -> Key {
    if is_string(v) {
        Key::Text(v)
    } else {
        Key::Word(canonical(v).bits())
    }
}

#[derive(Default)]
pub(crate) struct Table {
    /// Key -> the number of its entry.
    index: Map<Key, u64>,
    /// `(number, key, value)` by number; a deleted one has an empty key.
    entries: Vec<(u64, Value, Value)>,
    next: u64,
}

impl Table {
    /// Where the first entry numbered `from` or later is.
    fn position(&self, from: u64) -> usize {
        self.entries.partition_point(|e| e.0 < from)
    }

    pub(crate) fn len(&self) -> usize {
        self.index.len()
    }

    pub(crate) fn get(&self, k: Value) -> Option<Value> {
        let &number = self.index.get(&key(k))?;
        Some(self.entries[self.position(number)].2)
    }

    pub(crate) fn set(&mut self, k: Value, value: Value) {
        let k = canonical(k);
        match self.index.get(&key(k)) {
            Some(&number) => {
                let at = self.position(number);
                self.entries[at].2 = value;
            }
            None => {
                self.index.insert(key(k), self.next);
                self.entries.push((self.next, k, value));
                self.next += 1;
            }
        }
    }

    pub(crate) fn delete(&mut self, k: Value) -> bool {
        let Some(number) = self.index.remove(&key(k)) else {
            return false;
        };
        let at = self.position(number);
        self.entries[at] = (number, Value::EMPTY, Value::EMPTY);
        if self.entries.len() > 2 * self.index.len() + 8 {
            self.entries.retain(|e| e.1 != Value::EMPTY);
        }
        true
    }

    pub(crate) fn clear(&mut self) {
        self.index.clear();
        self.entries.clear();
    }

    /// The first entry numbered `from` or later.
    pub(crate) fn entry(&self, from: u64) -> Option<(u64, Value, Value)> {
        let rest = &self.entries[self.position(from)..];
        rest.iter().find(|e| e.1 != Value::EMPTY).copied()
    }
}

pub(crate) const TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        if let Some(table) = p.cast::<*mut Table>().read().as_ref() {
            for &(_, k, v) in &table.entries {
                t.value(k);
                t.value(v);
            }
        }
    },
    finalize: Some(|p| unsafe {
        let table = p.cast::<*mut Table>().read();
        if !table.is_null() {
            drop(Box::from_raw(table));
        }
    }),
};

impl Runtime {
    pub(crate) fn table(&mut self) -> Value {
        let p = self.heap.alloc(TABLE, 8).as_ptr();
        // SAFETY: the zeroed cell holds one pointer.
        unsafe { p.cast::<*mut Table>().write(Box::into_raw(Box::default())) };
        Value::cell(p)
    }
}

/// The table in the cell `v`, if it is one.
///
/// # Safety
/// `v` is a live value of this runtime, and the table is not used past its life.
pub(crate) unsafe fn of<'a>(v: Value) -> Option<&'a mut Table> {
    let p = v.as_cell()?;
    (Heap::kind(p) == TABLE).then(|| &mut **p.cast::<*mut Table>())
}
