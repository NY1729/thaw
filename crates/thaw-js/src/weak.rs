//! Weak collections without a tracing GC. A `WeakMap` is an identity token (`Kind::WeakToken`); its entry for key
//! `k` lives in `k`'s own `weak` table as `(Weak<token>, value)`. The value is therefore owned by the key:
//! it dies with the key, and a value that refers back to its key is an ordinary key -> value -> key cycle that the
//! cycle collector (`gc.rs`, which walks the table as edges of the key) reclaims. Nothing is stored in the key's
//! properties, so no reflection path, Proxy trap, freeze or `preventExtensions` can see or block an entry.
//! `WeakRef` holds a `Weak<ObjData>`; targets it hands out or was made with are kept alive by `KEEP` until the
//! next collection (V8's KeepDuringJob).
use crate::{new_obj, Interp, Kind, Obj, ObjData, Value};
use std::cell::{OnceCell, RefCell};
use std::rc::{Rc, Weak};

/// The identity of one WeakMap / WeakSet.
pub(crate) struct WkTok;

pub(crate) type WeakTable = OnceCell<Box<RefCell<Vec<(Weak<WkTok>, Value)>>>>;

thread_local! {
    static KEEP: RefCell<Vec<Obj>> = const { RefCell::new(Vec::new()) };
}

/// Drops the objects `WeakRef`s kept alive (called by a collection, before the graph is snapshotted).
pub(crate) fn release_kept() {
    let kept = KEEP.with(|k| std::mem::take(&mut *k.borrow_mut()));
    drop(kept);
}

fn keep(o: &Obj) {
    // with the collector off nothing would ever release them
    if crate::gc::enabled() {
        KEEP.with(|k| k.borrow_mut().push(o.clone()));
    }
}

fn token(v: &Value) -> Option<Rc<WkTok>> {
    match v {
        Value::Object(o) => match &*o.kind.borrow() {
            Kind::WeakToken(t) => Some(t.clone()),
            _ => None,
        },
        _ => None,
    }
}

impl ObjData {
    fn weak_find(&self, tok: &Rc<WkTok>) -> Option<Value> {
        let t = self.weak.get()?.borrow();
        t.iter()
            .find(|(w, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(tok)))
            .map(|(_, v)| v.clone())
    }
}

pub(crate) fn install(it: &mut Interp) {
    let new = it.native(|_, _, _| {
        Ok(Value::Object(new_obj(
            None,
            Kind::WeakToken(Rc::new(WkTok)),
        )))
    });
    it.global.declare("__thaw_wk_new", new, true);
    let get = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k) | Value::Symbol(k))) =
            (a.first().and_then(token), a.get(1))
        else {
            return Ok(Value::Undefined);
        };
        Ok(k.weak_find(&t).unwrap_or(Value::Undefined))
    });
    it.global.declare("__thaw_wk_get", get, true);
    let has = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k) | Value::Symbol(k))) =
            (a.first().and_then(token), a.get(1))
        else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(k.weak_find(&t).is_some()))
    });
    it.global.declare("__thaw_wk_has", has, true);
    let set = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k) | Value::Symbol(k))) =
            (a.first().and_then(token), a.get(1))
        else {
            return Ok(Value::Undefined);
        };
        let v = a.get(2).cloned().unwrap_or(Value::Undefined);
        let cell = k.weak.get_or_init(Default::default);
        let mut dead = Vec::new();
        {
            let mut tab = cell.borrow_mut();
            // entries of maps that no longer exist go now (a key outliving its map would hold them forever)
            let mut i = 0;
            while i < tab.len() {
                if tab[i].0.strong_count() == 0 {
                    dead.push(tab.swap_remove(i).1);
                } else {
                    i += 1;
                }
            }
            match tab
                .iter_mut()
                .find(|(w, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(&t)))
            {
                Some(e) => dead.push(std::mem::replace(&mut e.1, v)),
                None => tab.push((Rc::downgrade(&t), v)),
            }
        }
        drop(dead);
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_wk_set", set, true);
    let del = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k) | Value::Symbol(k))) =
            (a.first().and_then(token), a.get(1))
        else {
            return Ok(Value::Bool(false));
        };
        let Some(cell) = k.weak.get() else {
            return Ok(Value::Bool(false));
        };
        let old = {
            let mut tab = cell.borrow_mut();
            tab.iter()
                .position(|(w, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(&t)))
                .map(|i| tab.swap_remove(i).1)
        };
        Ok(Value::Bool(old.is_some()))
    });
    it.global.declare("__thaw_wk_del", del, true);
    let wr_new = it.native(|_, _, a| {
        // a symbol is never collected (symbol_table.rs): its WeakRef just holds it
        if let Some(sym @ Value::Symbol(_)) = a.first() {
            return Ok(Value::Object(new_obj(None, Kind::Wrapper(sym.clone()))));
        }
        let Some(Value::Object(t)) = a.first() else {
            return Ok(Value::Undefined);
        };
        keep(t);
        Ok(Value::Object(new_obj(
            None,
            Kind::WeakTarget(Rc::downgrade(t)),
        )))
    });
    it.global.declare("__thaw_wr_new", wr_new, true);
    let wr_deref = it.native(|_, _, a| {
        let Some(Value::Object(r)) = a.first() else {
            return Ok(Value::Undefined);
        };
        if let Kind::Wrapper(sym @ Value::Symbol(_)) = &*r.kind.borrow() {
            return Ok(sym.clone());
        }
        let t = match &*r.kind.borrow() {
            Kind::WeakTarget(w) => w.upgrade(),
            _ => None,
        };
        Ok(match t {
            Some(t) => {
                keep(&t);
                Value::Object(t)
            }
            None => Value::Undefined,
        })
    });
    it.global.declare("__thaw_wr_deref", wr_deref, true);
}

/// Stores a bound function's `[target, this, ...args]` in its own `weak` table under `tok` (the closure keeps the
/// token, so the table owns the values and the collector sees them as edges of the bound function).
pub(crate) fn bound_put(f: &Obj, tok: &Rc<WkTok>, parts: Vec<Value>, it: &Interp) {
    let data = it.array(parts);
    f.weak
        .get_or_init(Default::default)
        .borrow_mut()
        .push((Rc::downgrade(tok), data));
}

/// The `[target, this, ...args]` stored by `bound_put`.
pub(crate) fn bound_parts(f: &ObjData, tok: &Rc<WkTok>) -> Option<Vec<Value>> {
    match f.weak_find(tok)? {
        Value::Object(a) => match &*a.kind.borrow() {
            Kind::Array(items) => Some(items.clone()),
            _ => None,
        },
        _ => None,
    }
}
