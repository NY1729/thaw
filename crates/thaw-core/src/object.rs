//! Objects with hidden classes. A [`Shape`] names an object's prototype and its keys in order; objects that got the
//! same keys in the same order share one, through each shape's transition table. A property's value sits in the slot
//! of its key's index: inline in the object first, then in an overflow array. Deleting moves an object to a
//! dictionary shape of its own, which no other object shares.
//!
//! Every call here needs live arguments: the caller keeps them on the stack (or retained).

use crate::heap::{CellType, Tracer};
use crate::value::Value;
use crate::{Map, Runtime, OBJECT, SHAPE, SLOTS};

/// Past this many keys an object is a dictionary: shapes would cost more than they save.
const MAX_SHAPED: usize = 128;

struct Shape {
    proto: Value,
    // ponytail: each shape copies its parent's keys (V8 shares one descriptor array along a chain); at most
    // `MAX_SHAPED` entries, share them if shape memory shows up in a heap profile
    keys: Vec<Value>,
    transitions: Map<u64, Value>,
    dictionary: bool,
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
}

const INLINE: usize = std::mem::size_of::<Object>();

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
    shape(object(o).shape).keys.iter().position(|&k| k == key)
}

impl Runtime {
    fn shape(&mut self, data: Shape) -> Value {
        // the caller keeps what `data` points at alive: the allocation may collect before `data` is in a cell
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
                    transitions: Map::default(),
                    dictionary: false,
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

    /// Set the own property `key` of `o`, adding it if it is new.
    ///
    /// # Safety
    /// `o`, `key` and `value` are live values of this runtime.
    pub unsafe fn set(&mut self, o: Value, key: Value, value: Value) {
        if let Some(i) = index(o, key) {
            *slot(o, i) = value;
            return;
        }
        let from = object(o).shape;
        let count = shape(from).keys.len();
        let to = match shape(from).transitions.get(&key.bits()) {
            Some(&to) => to,
            None => {
                let parent = shape(from);
                let mut keys = parent.keys.clone();
                keys.push(key);
                let dictionary = parent.dictionary || keys.len() > MAX_SHAPED;
                let proto = parent.proto;
                let to = self.shape(Shape {
                    proto,
                    keys,
                    transitions: Map::default(),
                    dictionary,
                });
                if !dictionary {
                    shape(from).transitions.insert(key.bits(), to);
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
        let proto = old.proto;
        // a new cell each time, so a cache keyed by the shape never sees it change
        // ponytail: O(keys) per delete; mutate in place once caches can be told
        let new = self.shape(Shape {
            proto,
            keys,
            transitions: Map::default(),
            dictionary: true,
        });
        let count = shape(object(o).shape).keys.len();
        for i in at..count - 1 {
            *slot(o, i) = *slot(o, i + 1);
        }
        *slot(o, count - 1) = Value::EMPTY;
        object(o).shape = new;
        std::hint::black_box(o);
    }

    /// The own keys of `o`, in insertion order (atoms).
    ///
    /// # Safety
    /// `o` is a live object of this runtime; the slice is used before its shape can die.
    pub(crate) unsafe fn keys<'a>(&self, o: Value) -> &'a [Value] {
        &shape(object(o).shape).keys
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
