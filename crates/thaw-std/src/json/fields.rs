//! Object field storage for Json objects: insertion-ordered, byte-string keyed.
use super::Value;
use indexmap::IndexMap;

type Inner = IndexMap<Vec<u8>, Value>;

#[derive(Default, Clone)]
pub(crate) struct Fields(Inner);

impl Fields {
    pub(super) fn new() -> Self {
        Self(Inner::new())
    }
    pub(super) fn with_capacity(n: usize) -> Self {
        Self(Inner::with_capacity(n))
    }
    pub(super) fn clear(&mut self) {
        self.0.clear()
    }
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn reserve(&mut self, n: usize) {
        self.0.reserve(n)
    }
    pub(super) fn insert(&mut self, key: Vec<u8>, value: Value) -> Option<Value> {
        self.0.insert(key, value)
    }
    pub(super) fn get(&self, key: &[u8]) -> Option<&Value> {
        self.0.get(key)
    }
    pub(super) fn contains_key(&self, key: &[u8]) -> bool {
        self.0.contains_key(key)
    }
    pub(super) fn shift_remove(&mut self, key: &[u8]) -> Option<Value> {
        self.0.shift_remove(key)
    }
    pub(super) fn iter(&self) -> indexmap::map::Iter<'_, Vec<u8>, Value> {
        self.0.iter()
    }
    pub(super) fn keys(&self) -> indexmap::map::Keys<'_, Vec<u8>, Value> {
        self.0.keys()
    }
    pub(super) fn values(&self) -> indexmap::map::Values<'_, Vec<u8>, Value> {
        self.0.values()
    }
    pub(super) fn values_mut(&mut self) -> indexmap::map::ValuesMut<'_, Vec<u8>, Value> {
        self.0.values_mut()
    }
    pub(super) fn into_values(self) -> indexmap::map::IntoValues<Vec<u8>, Value> {
        self.0.into_values()
    }
    pub(super) fn entry(&mut self, key: Vec<u8>) -> indexmap::map::Entry<'_, Vec<u8>, Value> {
        self.0.entry(key)
    }
}
impl<const N: usize> From<[(Vec<u8>, Value); N]> for Fields {
    fn from(items: [(Vec<u8>, Value); N]) -> Self {
        Self(Inner::from(items))
    }
}
impl FromIterator<(Vec<u8>, Value)> for Fields {
    fn from_iter<I: IntoIterator<Item = (Vec<u8>, Value)>>(iter: I) -> Self {
        Self(Inner::from_iter(iter))
    }
}
impl IntoIterator for Fields {
    type Item = (Vec<u8>, Value);
    type IntoIter = indexmap::map::IntoIter<Vec<u8>, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
impl<'a> IntoIterator for &'a Fields {
    type Item = (&'a Vec<u8>, &'a Value);
    type IntoIter = indexmap::map::Iter<'a, Vec<u8>, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}
impl<'a> IntoIterator for &'a mut Fields {
    type Item = (&'a Vec<u8>, &'a mut Value);
    type IntoIter = indexmap::map::IterMut<'a, Vec<u8>, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}
impl Extend<(Vec<u8>, Value)> for Fields {
    fn extend<I: IntoIterator<Item = (Vec<u8>, Value)>>(&mut self, iter: I) {
        self.0.extend(iter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn show_opt(v: &Option<Value>) -> String {
        v.as_ref().map_or("none".into(), show)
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
                        let a = f.insert(k.clone(), num(step));
                        let b = m.insert(k, num(step));
                        assert_eq!(show_opt(&a), show_opt(&b));
                    }
                    3 => {
                        let a = f.shift_remove(&k);
                        let b = m.shift_remove(&k);
                        assert_eq!(show_opt(&a), show_opt(&b));
                    }
                    4 => {
                        f.entry(k.clone()).or_insert_with(|| num(step));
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
