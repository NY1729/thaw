//! Object field storage for Json objects: insertion-ordered, byte-string keyed.
//!
//! Most objects have a handful of fields, so up to `SMALL_MAX` fields live in a plain vector searched
//! linearly (no hash table to build, hash or free); a larger object moves to an `IndexMap` and stays there.
use super::Slot;
use indexmap::IndexMap;

type Large = IndexMap<Vec<u8>, Slot>;

const SMALL_MAX: usize = 8;

#[derive(Clone)]
pub(crate) enum Fields {
    Small(Vec<(Vec<u8>, Slot)>),
    Large(Large),
}

impl Default for Fields {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) enum Iter<'a> {
    Small(std::slice::Iter<'a, (Vec<u8>, Slot)>),
    Large(indexmap::map::Iter<'a, Vec<u8>, Slot>),
}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(items) => items.next_back().map(|(key, value)| (key, value)),
            Self::Large(items) => items.next_back(),
        }
    }
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Vec<u8>, &'a Slot);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(items) => items.next().map(|(key, value)| (key, value)),
            Self::Large(items) => items.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Small(items) => items.size_hint(),
            Self::Large(items) => items.size_hint(),
        }
    }
}

pub(crate) enum IterMut<'a> {
    Small(std::slice::IterMut<'a, (Vec<u8>, Slot)>),
    Large(indexmap::map::IterMut<'a, Vec<u8>, Slot>),
}

impl<'a> Iterator for IterMut<'a> {
    type Item = (&'a Vec<u8>, &'a mut Slot);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(items) => items.next().map(|(key, value)| (&*key, value)),
            Self::Large(items) => items.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Small(items) => items.size_hint(),
            Self::Large(items) => items.size_hint(),
        }
    }
}

pub(crate) enum IntoIter {
    Small(std::vec::IntoIter<(Vec<u8>, Slot)>),
    Large(indexmap::map::IntoIter<Vec<u8>, Slot>),
}

impl Iterator for IntoIter {
    type Item = (Vec<u8>, Slot);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Small(items) => items.next(),
            Self::Large(items) => items.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Small(items) => items.size_hint(),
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
        if matches!(fields, Fields::Small(items) if items.len() >= SMALL_MAX && !items.iter().any(|(held, _)| *held == key))
        {
            fields.promote();
        }
        match fields {
            Fields::Small(items) => {
                let index = match items.iter().position(|(held, _)| *held == key) {
                    Some(index) => index,
                    None => {
                        items.push((key, make()));
                        items.len() - 1
                    }
                };
                &mut items[index].1
            }
            Fields::Large(map) => map.entry(key).or_insert_with(make),
        }
    }
}

impl Fields {
    pub(super) fn new() -> Self {
        Self::Small(Vec::new())
    }
    pub(super) fn with_capacity(n: usize) -> Self {
        if n <= SMALL_MAX {
            Self::Small(Vec::with_capacity(n))
        } else {
            Self::Large(Large::with_capacity(n))
        }
    }
    fn promote(&mut self) {
        if let Self::Small(items) = self {
            let mut map = Large::with_capacity(items.len() + 1);
            map.extend(std::mem::take(items));
            *self = Self::Large(map);
        }
    }
    pub(super) fn clear(&mut self) {
        match self {
            Self::Small(items) => items.clear(),
            Self::Large(map) => map.clear(),
        }
    }
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Small(items) => items.len(),
            Self::Large(map) => map.len(),
        }
    }
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub(super) fn reserve(&mut self, n: usize) {
        match self {
            Self::Small(items) if items.len() + n <= SMALL_MAX => items.reserve(n),
            Self::Small(_) => {
                self.promote();
                self.reserve(n);
            }
            Self::Large(map) => map.reserve(n),
        }
    }
    pub(super) fn insert(&mut self, key: Vec<u8>, value: Slot) -> Option<Slot> {
        match self {
            Self::Small(items) => {
                if let Some((_, held)) = items.iter_mut().find(|(held, _)| *held == key) {
                    return Some(std::mem::replace(held, value));
                }
                if items.len() < SMALL_MAX {
                    items.push((key, value));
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
            Self::Small(items) => items
                .iter()
                .find(|(held, _)| held == key)
                .map(|(_, value)| value),
            Self::Large(map) => map.get(key),
        }
    }
    pub(super) fn contains_key(&self, key: &[u8]) -> bool {
        self.get(key).is_some()
    }
    pub(super) fn shift_remove(&mut self, key: &[u8]) -> Option<Slot> {
        match self {
            Self::Small(items) => {
                let index = items.iter().position(|(held, _)| held == key)?;
                Some(items.remove(index).1)
            }
            Self::Large(map) => map.shift_remove(key),
        }
    }
    pub(super) fn iter(&self) -> Iter<'_> {
        match self {
            Self::Small(items) => Iter::Small(items.iter()),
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
        self.into_iter().map(|(_, value)| value)
    }
    pub(super) fn iter_mut(&mut self) -> IterMut<'_> {
        match self {
            Self::Small(items) => IterMut::Small(items.iter_mut()),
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
            Self::Small(items) => IntoIter::Small(items.into_iter()),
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
