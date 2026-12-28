//! Objects with hidden classes. A [`Shape`] names an object's prototype and its keys in order; objects that got the
//! same keys in the same order share one, through each shape's transition table. A property's value sits in the slot
//! of its key's index: inline in the object first, then in an overflow array. Deleting moves an object to a
//! dictionary shape of its own, which no other object shares.
//!
//! Every call here needs live arguments: the caller keeps them on the stack (or retained).

use crate::heap::{CellType, Heap, Tracer};
use crate::string::is_private;
use crate::value::Value;
use crate::{Map, Runtime, OBJECT, SHAPE, SLOTS};

/// Past this many keys an object is a dictionary: shapes would cost more than they save.
const MAX_SHAPED: usize = 128;

/// Not enumerable.
pub(crate) const HIDDEN: u8 = 1;
/// The slot holds a two-element array cell `[getter, setter]`.
pub(crate) const ACCESSOR: u8 = 2;
/// Assignment does not change it.
pub(crate) const READONLY: u8 = 4;
/// Neither deleted nor redefined.
pub(crate) const FIXED: u8 = 8;

/// [`Object::flags`]: no property can be added.
pub(crate) const NOT_EXTENSIBLE: u8 = 1;
/// [`Object::flags`]: an array's elements cannot be written either.
pub(crate) const FROZEN: u8 = 2;
/// Something inherits from this object: a setter or a read-only property that appears on it invalidates the cached
/// additions of properties.
const PROTOTYPE: u8 = 4;

struct Shape {
    proto: Value,
    // ponytail: each shape copies its parent's keys (V8 shares one descriptor array along a chain); at most
    // `MAX_SHAPED` entries, share them if shape memory shows up in a heap profile
    keys: Vec<Value>,
    /// `HIDDEN` and `ACCESSOR` bits, one byte per key.
    attrs: Vec<u8>,
    transitions: Map<(u64, u8), Value>,
    dictionary: bool,
    /// Searches made, then where each key is: a shape's keys never change.
    index: (std::cell::Cell<u8>, std::cell::OnceCell<Map<u64, u32>>),
}

pub(crate) const SHAPE_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        if let Some(shape) = p.cast::<*mut Shape>().read().as_ref() {
            shape.trace(t)
        }
    },
    finalize: Some(|p| unsafe {
        let shape = p.cast::<*mut Shape>().read();
        if !shape.is_null() {
            drop(Box::from_raw(shape));
        }
    }),
};

impl Object {
    pub(crate) unsafe fn proto(&self) -> Value {
        shape(self.shape).proto
    }
}

impl Shape {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.proto);
        self.keys
            .iter()
            .chain(self.transitions.values())
            .for_each(|&v| t.value(v));
    }
}

/// What an object is beyond its properties.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Class {
    Plain,
    /// `internal` holds the elements (a slots cell), `length` their count.
    Array,
    /// `internal` holds the closure cell.
    Function,
    /// `length` is the index of the native.
    Native,
    Error,
    /// A typed array: `internal` holds its view.
    Typed,
}

/// Object payload, then the inline slots.
#[repr(C)]
pub(crate) struct Object {
    shape: Value,
    overflow: Value,
    pub(crate) internal: Value,
    pub(crate) length: u32,
    capacity: u16,
    pub(crate) class: Class,
    pub(crate) flags: u8,
}

const INLINE: usize = std::mem::size_of::<Object>();

/// Offsets native code reads a property by; the shape is the first word.
pub(crate) const INLINE_OFFSET: i32 = INLINE as i32;
pub(crate) const OVERFLOW_OFFSET: i32 = std::mem::offset_of!(Object, overflow) as i32;
pub(crate) const INTERNAL_OFFSET: i32 = std::mem::offset_of!(Object, internal) as i32;
pub(crate) const FLAGS_OFFSET: i32 = std::mem::offset_of!(Object, flags) as i32;
pub(crate) const LENGTH_OFFSET: i32 = std::mem::offset_of!(Object, length) as i32;
pub(crate) const CLASS_OFFSET: i32 = std::mem::offset_of!(Object, class) as i32;
pub(crate) const CAPACITY_OFFSET: i32 = std::mem::offset_of!(Object, capacity) as i32;

pub(crate) const OBJECT_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        let object = &*p.cast::<Object>();
        t.value(object.shape);
        t.value(object.overflow);
        t.value(object.internal);
        let inline = p.add(INLINE).cast::<Value>();
        for i in 0..object.capacity as usize {
            t.value(*inline.add(i));
        }
    },
    finalize: None,
};

/// Slots payload: a count, then the values.
pub(crate) const SLOTS_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        for i in 0..p.cast::<usize>().read() {
            t.value(*p.add(8).cast::<Value>().add(i));
        }
    },
    finalize: None,
};

/// # Safety
/// `v` is a live shape cell.
unsafe fn shape<'a>(v: Value) -> &'a mut Shape {
    &mut **v.as_cell().expect("a shape is a cell").cast::<*mut Shape>()
}

pub(crate) unsafe fn object<'a>(v: Value) -> &'a mut Object {
    &mut *v.as_cell().expect("an object is a cell").cast::<Object>()
}

/// The slot of key index `i`, which the object has room for.
unsafe fn slot(o: Value, i: usize) -> *mut Value {
    let p = o.as_cell().expect("an object is a cell");
    let capacity = object(o).capacity as usize;
    if i < capacity {
        p.add(INLINE).cast::<Value>().add(i)
    } else {
        let overflow = object(o).overflow.as_cell().expect("overflow slots exist");
        overflow.add(8).cast::<Value>().add(i - capacity)
    }
}

/// `o`'s own slot index of the atom `key`.
unsafe fn index(o: Value, key: Value) -> Option<usize> {
    let s = shape(object(o).shape);
    let scan = || s.keys.iter().position(|&k| k == key);
    // a map pays for itself only for many keys searched again and again: one that an object passes through while
    // it is filled is searched once or twice
    let (searches, map) = &s.index;
    if s.keys.len() <= 8 {
        return scan();
    }
    if map.get().is_none() && searches.get() < 8 {
        searches.set(searches.get() + 1);
        return scan();
    }
    let map = map.get_or_init(|| (0..).zip(&s.keys).map(|(i, k)| (k.bits(), i)).collect());
    map.get(&key.bits()).map(|&i| i as usize)
}

impl Runtime {
    fn shape(&mut self, data: Shape) -> Value {
        // the caller keeps what `data` points at alive: the allocation may collect before `data` is in a cell
        if self.is_object(data.proto) {
            // SAFETY: the caller keeps the prototype alive.
            unsafe { object(data.proto).flags |= PROTOTYPE };
        }
        let p = self.heap.alloc(SHAPE, 8).as_ptr();
        // SAFETY: the zeroed cell holds one pointer.
        unsafe { p.cast::<*mut Shape>().write(Box::into_raw(Box::new(data))) };
        Value::cell(p)
    }

    /// A new empty object inheriting from `proto` (an object or null), with room for `capacity` properties inline.
    pub fn object(&mut self, proto: Value, capacity: usize) -> Value {
        let root = match self.roots.get(&proto.bits()) {
            Some(&root) => root,
            None => {
                let root = self.shape(Shape {
                    proto,
                    keys: Vec::new(),
                    attrs: Vec::new(),
                    transitions: Map::default(),
                    dictionary: false,
                    index: Default::default(),
                });
                // SAFETY: a cell just allocated; the table is not scanned.
                // ponytail: a prototype with objects stays alive as long as the runtime; weak roots when GC gets them
                unsafe { crate::heap::Heap::retain(root.as_cell().expect("a cell")) };
                self.roots.insert(proto.bits(), root);
                root
            }
        };
        let p = self.heap.alloc(OBJECT, INLINE + capacity * 8).as_ptr();
        // SAFETY: the cell holds an `Object` and `capacity` slots.
        unsafe {
            p.cast::<Object>().write(Object {
                shape: root,
                overflow: Value::EMPTY,
                internal: Value::EMPTY,
                length: 0,
                capacity: capacity as u16,
                class: Class::Plain,
                flags: 0,
            })
        };
        Value::cell(p)
    }

    /// The value of `key` (an atom) on `o` or its prototypes, or `None`.
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub unsafe fn get(&self, mut o: Value, key: Value) -> Option<Value> {
        while o.as_cell().is_some() {
            if let Some(i) = index(o, key) {
                return Some(*slot(o, i));
            }
            o = shape(object(o).shape).proto;
        }
        None
    }

    /// Set the own property `key` of `o`, adding it (as an enumerable data property) if it is new.
    ///
    /// # Safety
    /// `o`, `key` and `value` are live values of this runtime.
    pub unsafe fn set(&mut self, o: Value, key: Value, value: Value) {
        match index(o, key) {
            Some(i) => *slot(o, i) = value,
            None => self.append(o, key, value, 0),
        }
    }

    /// Set the own property `key` of `o` with exactly these attributes.
    ///
    /// # Safety
    /// As for [`Runtime::set`].
    pub(crate) unsafe fn define(&mut self, o: Value, key: Value, value: Value, attrs: u8) {
        if attrs & (ACCESSOR | READONLY) != 0 {
            self.invalidate(o);
        }
        match index(o, key) {
            Some(i) if shape(object(o).shape).attrs[i] == attrs => *slot(o, i) = value,
            Some(i) => {
                let old = shape(object(o).shape);
                let (proto, keys, mut all) = (old.proto, old.keys.clone(), old.attrs.clone());
                all[i] = attrs;
                object(o).shape = self.dictionary(proto, keys, all);
                *slot(o, i) = value;
            }
            None => self.append(o, key, value, attrs),
        }
        std::hint::black_box((o, value));
    }

    unsafe fn append(&mut self, o: Value, key: Value, value: Value, attrs: u8) {
        let from = object(o).shape;
        let count = shape(from).keys.len();
        let edge = (key.bits(), attrs);
        let to = match shape(from).transitions.get(&edge) {
            Some(&to) => to,
            None => {
                let parent = shape(from);
                let mut keys = parent.keys.clone();
                keys.push(key);
                let mut all = parent.attrs.clone();
                all.push(attrs);
                let dictionary = parent.dictionary || keys.len() > MAX_SHAPED;
                let proto = parent.proto;
                let to = self.shape(Shape {
                    proto,
                    keys,
                    attrs: all,
                    transitions: Map::default(),
                    dictionary,
                    index: Default::default(),
                });
                if !dictionary {
                    shape(from).transitions.insert(edge, to);
                }
                std::hint::black_box(from);
                to
            }
        };
        self.reserve(o, count + 1);
        object(o).shape = to;
        *slot(o, count) = value;
        std::hint::black_box((o, value));
    }

    /// A shape no other object shares.
    fn dictionary(&mut self, proto: Value, keys: Vec<Value>, attrs: Vec<u8>) -> Value {
        self.shape(Shape {
            proto,
            keys,
            attrs,
            transitions: Map::default(),
            dictionary: true,
            index: Default::default(),
        })
    }

    /// The first holder of `key` along the prototype chain: its slot value and attributes.
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub(crate) unsafe fn lookup(&self, mut o: Value, key: Value) -> Option<(Value, u8)> {
        while o.as_cell().is_some() {
            if let Some(i) = index(o, key) {
                return Some((*slot(o, i), shape(object(o).shape).attrs[i]));
            }
            o = shape(object(o).shape).proto;
        }
        None
    }

    /// `o`'s own property `key`: its slot value and attributes.
    ///
    /// # Safety
    /// As for [`Runtime::lookup`].
    pub(crate) unsafe fn own(&self, o: Value, key: Value) -> Option<(Value, u8)> {
        index(o, key).map(|i| (*slot(o, i), shape(object(o).shape).attrs[i]))
    }

    /// The enumerable own keys, in insertion order (atoms).
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub(crate) unsafe fn enumerable(&self, o: Value) -> Vec<Value> {
        let s = shape(object(o).shape);
        let keys = s.keys.iter().zip(&s.attrs);
        // atoms live as long as the runtime, so a `Vec` may hold them
        keys.filter(|(_, &a)| a & HIDDEN == 0)
            .map(|(&k, _)| k)
            .collect()
    }

    /// Change the prototype of `o`; its shape becomes a dictionary of its own.
    ///
    /// # Safety
    /// `o` is a live object and `proto` a live object or null.
    pub(crate) unsafe fn set_proto(&mut self, o: Value, proto: Value) {
        self.invalidate(o);
        let old = shape(object(o).shape);
        let (keys, attrs) = (old.keys.clone(), old.attrs.clone());
        object(o).shape = self.dictionary(proto, keys, attrs);
        std::hint::black_box((o, proto));
    }

    /// `o` changes in a way that its heirs' caches cannot see from their own shapes.
    unsafe fn invalidate(&mut self, o: Value) {
        if object(o).flags & PROTOTYPE != 0 {
            self.epoch += 1;
        }
    }

    pub(crate) fn is_object(&self, v: Value) -> bool {
        // SAFETY: a live cell.
        v.as_cell()
            .is_some_and(|p| unsafe { Heap::kind(p) } == OBJECT)
    }

    /// `o`'s own slot of `key` and its attributes.
    pub(crate) unsafe fn find(&self, o: Value, key: Value) -> Option<(usize, u8)> {
        index(o, key).map(|i| (i, shape(object(o).shape).attrs[i]))
    }

    pub(crate) unsafe fn slot(&self, o: Value, i: usize) -> *mut Value {
        slot(o, i)
    }

    /// Give `o` the shape `to`, which has `count` properties.
    pub(crate) unsafe fn grow(&mut self, o: Value, count: usize, to: Value) {
        self.reserve(o, count);
        object(o).shape = to;
    }

    pub(crate) unsafe fn is_dictionary(&self, o: Value) -> bool {
        shape(object(o).shape).dictionary
    }

    /// Whether the shape `to` is `from` with one property added.
    pub(crate) unsafe fn appended(&self, from: Value, to: Value) -> bool {
        let (from, to) = (shape(from), shape(to));
        from.proto == to.proto
            && to.keys.len() == from.keys.len() + 1
            && to.keys.starts_with(&from.keys)
    }

    /// Make room for `count` properties.
    unsafe fn reserve(&mut self, o: Value, count: usize) {
        let capacity = object(o).capacity as usize;
        let old = object(o).overflow.as_cell();
        let have = old.map_or(0, |p| p.cast::<usize>().read());
        if count <= capacity + have {
            return;
        }
        let want = (have * 2).max(4).max(count - capacity);
        let new = self.heap.alloc(SLOTS, 8 + want * 8).as_ptr();
        new.cast::<usize>().write(want);
        if let Some(old) = old {
            new.add(8).copy_from_nonoverlapping(old.add(8), have * 8);
        }
        object(o).overflow = Value::cell(new);
    }

    /// Remove the own property `key`; the object's shape becomes a dictionary of its own.
    ///
    /// # Safety
    /// `o` is a live object of this runtime and `key` an atom.
    pub unsafe fn delete(&mut self, o: Value, key: Value) {
        let Some(at) = index(o, key) else { return };
        let old = shape(object(o).shape);
        let mut keys = old.keys.clone();
        keys.remove(at);
        let mut attrs = old.attrs.clone();
        attrs.remove(at);
        let proto = old.proto;
        // a new cell each time, so a cache keyed by the shape never sees it change
        // ponytail: O(keys) per delete; mutate in place once caches can be told
        let new = self.dictionary(proto, keys, attrs);
        let count = shape(object(o).shape).keys.len();
        for i in at..count - 1 {
            *slot(o, i) = *slot(o, i + 1);
        }
        *slot(o, count - 1) = Value::EMPTY;
        object(o).shape = new;
        std::hint::black_box(o);
    }

    /// Every own key, hidden ones too, in insertion order.
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub(crate) unsafe fn keys(&self, o: Value) -> Vec<Value> {
        shape(object(o).shape).keys.clone()
    }

    /// Stop additions to `o`, and give each own property the attributes `add` (`READONLY` not to accessors).
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub(crate) unsafe fn restrict(&mut self, o: Value, add: u8) {
        self.invalidate(o);
        let old = shape(object(o).shape);
        let (proto, keys, mut attrs) = (old.proto, old.keys.clone(), old.attrs.clone());
        for (a, &k) in attrs.iter_mut().zip(&keys) {
            // a private field stays as it is in a frozen object
            if is_private(k) {
                continue;
            }
            *a |= if *a & ACCESSOR != 0 {
                add & !READONLY
            } else {
                add
            };
        }
        // a shape of its own: no cache can hold a way to add to it
        object(o).shape = self.dictionary(proto, keys, attrs);
        object(o).flags |= NOT_EXTENSIBLE;
        std::hint::black_box(o);
    }

    /// The prototype of `o` (an object or null).
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub(crate) unsafe fn proto(&self, o: Value) -> Value {
        shape(object(o).shape).proto
    }

    /// The shape word of `o`: equal words mean the same prototype and the same keys in the same slots.
    ///
    /// # Safety
    /// `o` is a live object of this runtime.
    pub unsafe fn shape_of(&self, o: Value) -> Value {
        object(o).shape
    }
}

#[cfg(test)]
mod tests {
    use crate::value::Value;
    use crate::Runtime;

    fn objects(stress: bool) {
        Runtime::run(stress, |rt| unsafe {
            let (x, y, z) = (rt.atom("x"), rt.atom("y"), rt.atom("z"));
            assert_eq!(rt.atom("x"), x);
            let proto = rt.object(Value::NULL, 1);
            rt.set(proto, z, Value::int(3));
            // the same keys in the same order share a shape; another order does not
            let a = rt.object(proto, 1);
            let b = rt.object(proto, 4);
            let c = rt.object(proto, 0);
            for o in [a, b] {
                rt.set(o, x, Value::int(1));
                rt.set(o, y, Value::int(2));
            }
            rt.set(c, y, Value::int(2));
            rt.set(c, x, Value::int(1));
            assert_eq!(rt.shape_of(a), rt.shape_of(b));
            assert_ne!(rt.shape_of(a), rt.shape_of(c));
            for o in [a, b, c] {
                assert_eq!(rt.get(o, x), Some(Value::int(1)));
                assert_eq!(rt.get(o, y), Some(Value::int(2)));
                assert_eq!(rt.get(o, z), Some(Value::int(3)));
            }
            rt.set(a, x, Value::int(9));
            assert_eq!(rt.get(a, x), Some(Value::int(9)));
            assert_eq!(rt.get(b, x), Some(Value::int(1)));
            // delete leaves the sharers alone
            rt.delete(a, x);
            assert_eq!(rt.get(a, x), None);
            assert_eq!(rt.get(a, y), Some(Value::int(2)));
            assert_eq!(rt.get(b, x), Some(Value::int(1)));
            assert_ne!(rt.shape_of(a), rt.shape_of(b));
        });
    }

    /// Past the inline slots and past the shaped limit, holding objects that only the object holds.
    fn many_keys(stress: bool) {
        Runtime::run(stress, |rt| unsafe {
            let o = rt.object(Value::NULL, 2);
            let value = rt.atom("value");
            let count = 200;
            for i in 0..count {
                let key = rt.atom(&format!("k{i}"));
                let child = rt.object(Value::NULL, 1);
                rt.set(child, value, Value::int(i));
                rt.set(o, key, child);
            }
            for i in (0..count).step_by(3) {
                let key = rt.atom(&format!("k{i}"));
                rt.delete(o, key);
            }
            rt.heap.collect();
            for i in 0..count {
                let key = rt.atom(&format!("k{i}"));
                let child = rt.get(o, key);
                assert_eq!(child.is_some(), i % 3 != 0, "{i}");
                if let Some(child) = child {
                    assert_eq!(rt.get(child, value), Some(Value::int(i)));
                }
            }
        });
    }

    #[test]
    fn shapes_slots_prototypes_and_delete() {
        objects(false);
        objects(true);
    }

    #[test]
    fn many_keys_survive_collection() {
        many_keys(false);
        many_keys(true);
    }
}
