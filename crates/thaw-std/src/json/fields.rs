//! Object field storage for Json objects: insertion-ordered, byte-string keyed.
//!
//! Most objects have a handful of fields. Up to `SMALL_MAX` of them are a *shape* (the keys, shared by every object
//! built with the same keys in the same order) plus the values; a shape's id names a layout. An object that is larger,
//! has a long key, lost a field, or arrives after `MAX_SHAPES` moves to an `IndexMap` of its own and stays there.
use super::Slot;
use indexmap::IndexMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

type Large = IndexMap<Vec<u8>, Slot>;

const SMALL_MAX: usize = 8;
// keys are retained for the life of the thread, so arbitrary data must not mint shapes without bound
const MAX_SHAPES: u32 = 4096;
const MAX_SHAPE_KEY: usize = 64;
const MAX_NEXT: usize = 16;

// never reused, so a remembered (id, index) pair cannot name another layout; 0 is no shape
static NEXT_SHAPE_ID: AtomicU64 = AtomicU64::new(1);

fn new_shape(keys: Vec<Vec<u8>>) -> Rc<Shape> {
    Rc::new(Shape {
        id: NEXT_SHAPE_ID.fetch_add(1, Ordering::Relaxed),
        keys,
        next: RefCell::default(),
    })
}

pub(crate) struct Shape {
    id: u64,
    keys: Vec<Vec<u8>>,
    // searched linearly, so bounded: an object past `MAX_NEXT` distinct next keys keeps its own table
    next: RefCell<Vec<Rc<Shape>>>,
}

thread_local! {
    static EMPTY_SHAPE: Rc<Shape> = new_shape(Vec::new());
    static SHAPES: Cell<u32> = const { Cell::new(0) };
}

fn empty_shape() -> Rc<Shape> {
    EMPTY_SHAPE.with(Rc::clone)
}

impl Shape {
    fn position(&self, key: &[u8]) -> Option<usize> {
        self.keys.iter().position(|held| held == key)
    }

    /// The shape with `key` appended, or `None` when this object should keep its own table.
    fn with(&self, key: &[u8]) -> Option<Rc<Shape>> {
        if self.keys.len() >= SMALL_MAX || key.len() > MAX_SHAPE_KEY {
            return None;
        }
        let mut next = self.next.borrow_mut();
        if let Some(shape) = next
            .iter()
            .find(|shape| shape.keys.last().is_some_and(|held| held == key))
        {
            return Some(shape.clone());
        }
        let count = SHAPES.with(Cell::get);
        if next.len() >= MAX_NEXT || count >= MAX_SHAPES {
            return None;
        }
        SHAPES.with(|shapes| shapes.set(count + 1));
        let mut keys = self.keys.clone();
        keys.push(key.to_vec());
        let shape = new_shape(keys);
        next.push(shape.clone());
        Some(shape)
    }
}

#[derive(Clone)]
pub(crate) enum Fields {
    Shaped { shape: Rc<Shape>, slots: Vec<Slot> },
    Large(Large),
}

impl Default for Fields {
    fn default() -> Self {
        Self::new()
    }
}

type ShapedIter<'a> = std::iter::Zip<std::slice::Iter<'a, Vec<u8>>, std::slice::Iter<'a, Slot>>;
type ShapedIterMut<'a> =
    std::iter::Zip<std::slice::Iter<'a, Vec<u8>>, std::slice::IterMut<'a, Slot>>;

pub(crate) enum Iter<'a> {
    Shaped(ShapedIter<'a>),
    Large(indexmap::map::Iter<'a, Vec<u8>, Slot>),
}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Shaped(items) => items.next_back(),
            Self::Large(items) => items.next_back(),
        }
    }
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Vec<u8>, &'a Slot);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Shaped(items) => items.next(),
            Self::Large(items) => items.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Shaped(items) => items.size_hint(),
            Self::Large(items) => items.size_hint(),
        }
    }
}

pub(crate) enum IterMut<'a> {
    Shaped(ShapedIterMut<'a>),
    Large(indexmap::map::IterMut<'a, Vec<u8>, Slot>),
}

impl<'a> Iterator for IterMut<'a> {
    type Item = (&'a Vec<u8>, &'a mut Slot);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Shaped(items) => items.next(),
            Self::Large(items) => items.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Shaped(items) => items.size_hint(),
            Self::Large(items) => items.size_hint(),
        }
    }
}

pub(crate) enum IntoIter {
    Shaped {
        shape: Rc<Shape>,
        slots: std::iter::Enumerate<std::vec::IntoIter<Slot>>,
    },
    Large(indexmap::map::IntoIter<Vec<u8>, Slot>),
}

impl Iterator for IntoIter {
    type Item = (Vec<u8>, Slot);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Shaped { shape, slots } => slots
                .next()
                .map(|(index, value)| (shape.keys[index].clone(), value)),
            Self::Large(items) => items.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Shaped { slots, .. } => slots.size_hint(),
            Self::Large(items) => items.size_hint(),
        }
    }
}

/// `Fields::entry`: only the insert-if-absent forms the callers use.
pub(crate) struct Entry<'a> {
    fields: &'a mut Fields,
    key: Vec<u8>,
}

impl<'a> Entry<'a> {
    pub(super) fn or_insert(self, value: Slot) -> &'a mut Slot {
        self.or_insert_with(|| value)
    }
    pub(super) fn or_insert_with(self, make: impl FnOnce() -> Slot) -> &'a mut Slot {
        let Self { fields, key } = self;
        if !fields.contains_key(&key) {
            fields.insert(key.clone(), make());
        }
        match fields {
            Fields::Shaped { shape, slots } => {
                &mut slots[shape.position(&key).expect("just inserted")]
            }
            Fields::Large(map) => &mut map[&key],
        }
    }
}

impl Fields {
    pub(super) fn new() -> Self {
        Self::Shaped {
            shape: empty_shape(),
            slots: Vec::new(),
        }
    }
    pub(super) fn with_capacity(n: usize) -> Self {
        if n <= SMALL_MAX {
            Self::Shaped {
                shape: empty_shape(),
                slots: Vec::with_capacity(n),
            }
        } else {
            Self::Large(Large::with_capacity(n))
        }
    }
    fn promote(&mut self) {
        if matches!(self, Self::Shaped { .. }) {
            let taken = std::mem::replace(self, Self::Large(Large::new()));
            if let Self::Large(map) = self {
                map.extend(taken);
            }
        }
    }
    pub(super) fn clear(&mut self) {
        match self {
            Self::Shaped { shape, slots } => {
                *shape = empty_shape();
                slots.clear();
            }
            Self::Large(map) => map.clear(),
        }
    }
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Shaped { slots, .. } => slots.len(),
            Self::Large(map) => map.len(),
        }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(super) fn reserve(&mut self, n: usize) {
        match self {
            Self::Shaped { slots, .. } if slots.len() + n <= SMALL_MAX => slots.reserve(n),
            Self::Shaped { .. } => {
                self.promote();
                self.reserve(n);
            }
            Self::Large(map) => map.reserve(n),
        }
    }
    pub(super) fn insert(&mut self, key: Vec<u8>, value: Slot) -> Option<Slot> {
        match self {
            Self::Shaped { shape, slots } => {
                if let Some(index) = shape.position(&key) {
                    return Some(std::mem::replace(&mut slots[index], value));
                }
                if let Some(next) = shape.with(&key) {
                    *shape = next;
                    slots.push(value);
                    return None;
                }
                self.promote();
                self.insert(key, value)
            }
            Self::Large(map) => map.insert(key, value),
        }
    }
    pub(super) fn get(&self, key: &[u8]) -> Option<&Slot> {
        match self {
            Self::Shaped { shape, slots } => shape.position(key).map(|index| &slots[index]),
            Self::Large(map) => map.get(key),
        }
    }
    /// `get` for a call site that always asks for the same key: `cache` remembers where the last layout had it, so
    /// objects of that layout are read without comparing any key. `None` also for an object with its own table.
    pub(super) fn get_cached(
        &self,
        key: *const std::ffi::c_char,
        cache: &AtomicU64,
    ) -> Option<&Slot> {
        let Self::Shaped { shape, slots } = self else {
            return None;
        };
        let seen = cache.load(Ordering::Relaxed);
        if seen >> 8 == shape.id {
            return slots.get((seen & 0xff) as usize);
        }
        // SAFETY: the caller passes the site's NUL-terminated literal
        let index = shape.position(unsafe { std::ffi::CStr::from_ptr(key) }.to_bytes())?;
        cache.store(shape.id << 8 | index as u64, Ordering::Relaxed);
        slots.get(index)
    }
    pub(super) fn contains_key(&self, key: &[u8]) -> bool {
        self.get(key).is_some()
    }
    pub(super) fn shift_remove(&mut self, key: &[u8]) -> Option<Slot> {
        if let Self::Shaped { shape, slots } = self {
            let index = shape.position(key)?;
            // move to the shape of the remaining keys, if there is room for one
            let rest = shape
                .keys
                .iter()
                .enumerate()
                .filter(|(held, _)| *held != index)
                .try_fold(empty_shape(), |shape, (_, key)| shape.with(key));
            if let Some(rest) = rest {
                *shape = rest;
                return Some(slots.remove(index));
            }
            self.promote();
        }
        match self {
            Self::Shaped { .. } => None,
            Self::Large(map) => map.shift_remove(key),
        }
    }
    pub(super) fn iter(&self) -> Iter<'_> {
        match self {
            Self::Shaped { shape, slots } => Iter::Shaped(shape.keys.iter().zip(slots.iter())),
            Self::Large(map) => Iter::Large(map.iter()),
        }
    }
    pub(super) fn keys(&self) -> impl DoubleEndedIterator<Item = &Vec<u8>> {
        self.iter().map(|(key, _)| key)
    }
    pub(super) fn values(&self) -> impl DoubleEndedIterator<Item = &Slot> {
        self.iter().map(|(_, value)| value)
    }
    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut Slot> {
        self.iter_mut().map(|(_, value)| value)
    }
    pub(super) fn into_values(self) -> impl Iterator<Item = Slot> {
        // not through `into_iter`, which has to copy each shared key
        let (slots, map) = match self {
            Self::Shaped { slots, .. } => (slots, None),
            Self::Large(map) => (Vec::new(), Some(map)),
        };
        slots
            .into_iter()
            .chain(map.into_iter().flat_map(|map| map.into_values()))
    }
    pub(super) fn iter_mut(&mut self) -> IterMut<'_> {
        match self {
            Self::Shaped { shape, slots } => {
                IterMut::Shaped(shape.keys.iter().zip(slots.iter_mut()))
            }
            Self::Large(map) => IterMut::Large(map.iter_mut()),
        }
    }
    pub(super) fn entry(&mut self, key: Vec<u8>) -> Entry<'_> {
        Entry { fields: self, key }
    }
}
impl<const N: usize> From<[(Vec<u8>, Slot); N]> for Fields {
    fn from(items: [(Vec<u8>, Slot); N]) -> Self {
        items.into_iter().collect()
    }
}
impl<const N: usize> From<[(Vec<u8>, super::Value); N]> for Fields {
    fn from(items: [(Vec<u8>, super::Value); N]) -> Self {
        items
            .into_iter()
            .map(|(key, value)| (key, Slot::from(value)))
            .collect()
    }
}
impl FromIterator<(Vec<u8>, super::Value)> for Fields {
    fn from_iter<I: IntoIterator<Item = (Vec<u8>, super::Value)>>(iter: I) -> Self {
        iter.into_iter()
            .map(|(key, value)| (key, Slot::from(value)))
            .collect()
    }
}
impl FromIterator<(Vec<u8>, Slot)> for Fields {
    fn from_iter<I: IntoIterator<Item = (Vec<u8>, Slot)>>(iter: I) -> Self {
        let mut fields = Self::new();
        fields.extend(iter);
        fields
    }
}
impl IntoIterator for Fields {
    type Item = (Vec<u8>, Slot);
    type IntoIter = IntoIter;
    fn into_iter(self) -> IntoIter {
        match self {
            Self::Shaped { shape, slots } => IntoIter::Shaped {
                shape,
                slots: slots.into_iter().enumerate(),
            },
            Self::Large(map) => IntoIter::Large(map.into_iter()),
        }
    }
}
impl<'a> IntoIterator for &'a Fields {
    type Item = (&'a Vec<u8>, &'a Slot);
    type IntoIter = Iter<'a>;
    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}
impl<'a> IntoIterator for &'a mut Fields {
    type Item = (&'a Vec<u8>, &'a mut Slot);
    type IntoIter = IterMut<'a>;
    fn into_iter(self) -> IterMut<'a> {
        self.iter_mut()
    }
}
impl Extend<(Vec<u8>, Slot)> for Fields {
    fn extend<I: IntoIterator<Item = (Vec<u8>, Slot)>>(&mut self, iter: I) {
        for (key, value) in iter {
            self.insert(key, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Value;
    use indexmap::IndexMap;

    fn key(rng: &mut u64) -> Vec<u8> {
        *rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let r = *rng >> 33;
        // few distinct keys so overwrites/removes hit; lengths straddle 22; WTF-8 surrogate bytes
        let len = [1usize, 7, 8, 21, 22, 23, 40][(r % 7) as usize];
        let mut k = vec![b'a' + (r / 7 % 5) as u8; len];
        if r.is_multiple_of(11) {
            k.extend_from_slice(&[0xED, 0xA0, 0x80]);
        }
        k
    }

    fn num(i: u64) -> Value {
        Value::Number(serde_json::Number::from(i))
    }

    fn show(v: &Value) -> String {
        match v {
            Value::Number(n) => n.to_string(),
            _ => "?".into(),
        }
    }
    fn show_opt(v: Option<&Value>) -> String {
        v.map_or("none".into(), show)
    }

    fn same(f: &Fields, m: &IndexMap<Vec<u8>, Value>) {
        assert_eq!(f.len(), m.len());
        assert_eq!(f.is_empty(), m.is_empty());
        let a: Vec<_> = f.iter().map(|(k, v)| (k.clone(), show(v))).collect();
        let b: Vec<_> = m.iter().map(|(k, v)| (k.clone(), show(v))).collect();
        assert_eq!(a, b);
        assert_eq!(
            f.keys().cloned().collect::<Vec<_>>(),
            m.keys().cloned().collect::<Vec<_>>()
        );
        for (k, v) in m {
            assert_eq!(show(f.get(k).unwrap()), show(v));
            assert!(f.contains_key(k));
        }
    }

    #[test]
    fn fields_match_indexmap_under_random_operations() {
        for seed in 1..40u64 {
            let mut rng = seed;
            let mut f = Fields::new();
            let mut m: IndexMap<Vec<u8>, Value> = IndexMap::new();
            for step in 0..400u64 {
                let k = key(&mut rng);
                match rng >> 40 & 7 {
                    0..=2 => {
                        let a = f.insert(k.clone(), num(step).into());
                        let b = m.insert(k, num(step));
                        assert_eq!(show_opt(a.as_deref()), show_opt(b.as_ref()));
                    }
                    3 => {
                        let a = f.shift_remove(&k);
                        let b = m.shift_remove(&k);
                        assert_eq!(show_opt(a.as_deref()), show_opt(b.as_ref()));
                    }
                    4 => {
                        f.entry(k.clone()).or_insert_with(|| num(step).into());
                        m.entry(k).or_insert_with(|| num(step));
                    }
                    5 => {
                        assert_eq!(f.contains_key(&k), m.contains_key(&k));
                        assert_eq!(f.get(&k).is_some(), m.get(&k).is_some());
                    }
                    6 => {
                        f.reserve(3);
                        m.reserve(3);
                    }
                    _ => {
                        if step % 97 == 0 {
                            f.clear();
                            m.clear();
                        }
                    }
                }
                same(&f, &m);
            }
            let a: Vec<_> = f.into_values().map(|v| show(&v)).collect();
            let b: Vec<_> = m.into_values().map(|v| show(&v)).collect();
            assert_eq!(a, b);
        }
    }
}
