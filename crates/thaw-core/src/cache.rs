//! Inline caches: what a property site saw last time. A shape never changes its keys, attributes or prototype, so
//! the same shape means the same slot. A prototype's property also checks the prototype's shape; adding a property
//! checks that no accessor or prototype change (`Runtime::epoch`) happened since, as either could bring a setter.

use crate::heap::Heap;
use crate::object::{object, Class, ACCESSOR, READONLY};
use crate::string::{is_string, units};
use crate::value::Value;
use crate::Runtime;

// ponytail: one shape per site; a few per site when polymorphic code shows up in profiles
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct Cache {
    /// The receiver's shape; empty for an unused cache.
    shape: Value,
    /// The holder's shape for a prototype's property, the shape after the store for an added one.
    next: Value,
    /// The prototype holding the property, or empty for an own one.
    holder: Value,
    slot: u32,
    epoch: u32,
}

impl Cache {
    /// Field offsets, for native code.
    pub const SHAPE: i32 = std::mem::offset_of!(Cache, shape) as i32;
    pub const NEXT: i32 = std::mem::offset_of!(Cache, next) as i32;
    pub const HOLDER: i32 = std::mem::offset_of!(Cache, holder) as i32;
    pub const SLOT: i32 = std::mem::offset_of!(Cache, slot) as i32;
    pub const EPOCH: i32 = std::mem::offset_of!(Cache, epoch) as i32;

    /// The `shape` of a cache whose receivers are strings; no shape is null.
    pub const STRING_RECEIVER: Value = Value::NULL;

    pub const EMPTY: Cache = Cache {
        shape: Value::EMPTY,
        next: Value::EMPTY,
        holder: Value::EMPTY,
        slot: 0,
        epoch: 0,
    };

    /// Replace what `site` holds, keeping its cells alive: the collector does not scan caches.
    ///
    /// # Safety
    /// The values of `self` and of the old cache are live.
    pub unsafe fn install(self, site: &std::cell::Cell<Cache>) {
        let old = site.replace(self);
        for v in [self.shape, self.next, self.holder] {
            if let Some(p) = v.as_cell() {
                Heap::retain(p);
            }
        }
        for v in [old.shape, old.next, old.holder] {
            if let Some(p) = v.as_cell() {
                Heap::release(p);
            }
        }
    }
}

impl Runtime {
    /// `o.key` as cached. `o` is any live value.
    #[inline]
    pub(crate) unsafe fn cached_get(&self, o: Value, c: Cache) -> Option<Value> {
        if c.shape == Cache::STRING_RECEIVER && is_string(o) {
            return (self.shape_of(c.holder) == c.next)
                .then(|| *self.slot(c.holder, c.slot as usize));
        }
        if !self.is_object(o) || self.shape_of(o) != c.shape {
            return None;
        }
        if c.holder == Value::EMPTY {
            return Some(*self.slot(o, c.slot as usize));
        }
        (self.shape_of(c.holder) == c.next).then(|| *self.slot(c.holder, c.slot as usize))
    }

    /// Store `o.key = v` as cached. `o` is any live value.
    #[inline]
    pub(crate) unsafe fn cached_set(&mut self, o: Value, v: Value, c: Cache) -> bool {
        if !self.is_object(o) || self.shape_of(o) != c.shape {
            return false;
        }
        if c.next != Value::EMPTY {
            if c.epoch != self.epoch {
                return false;
            }
            self.grow(o, c.slot as usize + 1, c.next);
        }
        *self.slot(o, c.slot as usize) = v;
        std::hint::black_box((o, v));
        true
    }

    /// A cache for reading `o.key`, if it is a data property of the object or of its prototype.
    pub(crate) unsafe fn load_cache(&self, o: Value, key: Value) -> Option<Cache> {
        let shape = self.shape_of(o);
        let (holder, slot, attrs) = match self.find(o, key) {
            Some((slot, attrs)) => (Value::EMPTY, slot, attrs),
            None => {
                let proto = object(o).proto();
                proto.as_cell()?;
                // an array's `length` is not a slot, whatever its prototype has
                if object(o).class == Class::Array && units(key) == [108, 101, 110, 103, 116, 104] {
                    return None;
                }
                let (slot, attrs) = self.find(proto, key)?;
                (proto, slot, attrs)
            }
        };
        (attrs & ACCESSOR == 0).then(|| Cache {
            shape,
            next: if holder == Value::EMPTY {
                Value::EMPTY
            } else {
                self.shape_of(holder)
            },
            holder,
            slot: slot as u32,
            epoch: 0,
        })
    }

    /// A cache for reading `key` of a string, whose prototype is `proto`. `length` and indices are the string's own.
    pub(crate) unsafe fn string_cache(&self, proto: Value, key: Value) -> Option<Cache> {
        let name = units(key);
        if name == [108, 101, 110, 103, 116, 104]
            || name.first().is_some_and(|&u| (48..58).contains(&u))
        {
            return None;
        }
        let (slot, attrs) = self.find(proto, key)?;
        (attrs & ACCESSOR == 0).then(|| Cache {
            shape: Cache::STRING_RECEIVER,
            next: self.shape_of(proto),
            holder: proto,
            slot: slot as u32,
            epoch: 0,
        })
    }

    /// A cache for the store of `o.key` just made on an object that had the shape `before`.
    pub(crate) unsafe fn store_cache(&self, o: Value, key: Value, before: Value) -> Option<Cache> {
        let (slot, attrs) = self.find(o, key)?;
        let now = self.shape_of(o);
        let mut cache = Cache {
            shape: before,
            next: Value::EMPTY,
            holder: Value::EMPTY,
            slot: slot as u32,
            epoch: self.epoch,
        };
        if attrs & (ACCESSOR | READONLY) != 0 {
            return None;
        }
        if now != before {
            let proto = object(o).proto();
            let setter = proto.as_cell().is_some()
                && self
                    .lookup(proto, key)
                    .is_some_and(|(_, a)| a & (ACCESSOR | READONLY) != 0);
            if setter || self.is_dictionary(o) || !self.appended(before, now) {
                return None;
            }
            cache.next = now;
        }
        Some(cache)
    }
}
