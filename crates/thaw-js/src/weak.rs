//! Weak collections without a tracing GC. A `WeakMap` is an identity token (`Kind::WeakToken`); its entry for key
//! `k` lives in `k`'s own `weak` table as `(Weak<token>, value)`. The value is therefore owned by the key:
//! it dies with the key, and a value that refers back to its key is an ordinary key -> value -> key cycle that the
//! cycle collector (`gc.rs`, which walks the table as edges of the key) reclaims. Nothing is stored in the key's
//! properties, so no reflection path, Proxy trap, freeze or `preventExtensions` can see or block an entry.
//! `WeakRef` holds a `Weak<ObjData>`; targets it hands out or was made with are kept alive by `KEEP` until the
//! next collection (V8's KeepDuringJob).
use crate::{find_own, new_obj, Interp, Kind, Obj, ObjData, Slot, Value};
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

/// Moves this thread's keep list out / back in at a coroutine hand-off (`host::park_host_tls`).
pub(crate) fn take_kept() -> Vec<Obj> {
    KEEP.with(|k| std::mem::take(&mut *k.borrow_mut()))
}

pub(crate) fn restore_kept(kept: Vec<Obj>) {
    drop(KEEP.with(|k| std::mem::replace(&mut *k.borrow_mut(), kept)));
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

fn wk_set(t: &Rc<WkTok>, k: &Obj, v: Value) {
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
            .find(|(w, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(t)))
        {
            Some(e) => dead.push(std::mem::replace(&mut e.1, v)),
            None => tab.push((Rc::downgrade(t), v)),
        }
    }
    drop(dead);
}

fn wk_del(t: &Rc<WkTok>, k: &Obj) -> bool {
    let Some(cell) = k.weak.get() else {
        return false;
    };
    let old = {
        let mut tab = cell.borrow_mut();
        tab.iter()
            .position(|(w, _)| std::ptr::eq(w.as_ptr(), Rc::as_ptr(t)))
            .map(|i| tab.swap_remove(i).1)
    };
    old.is_some()
}

/// The token of a genuine `WeakMap` (`map`) or `WeakSet` receiver: its hidden `__store` has the collection's kind and
/// its hidden `__wk` is the token. Anything else (a Proxy, a forged object, a primitive) is not the fast path.
fn weak_receiver(this: &Value, map: bool) -> Option<Rc<WkTok>> {
    let Value::Object(o) = this else { return None };
    let Some((Slot::Data(Value::Object(store)), false)) = find_own(o, "__store") else {
        return None;
    };
    let right = match &*store.kind.borrow() {
        Kind::Map(_) => map,
        Kind::Set(_) => !map,
        _ => false,
    };
    if !right {
        return None;
    }
    let Some((Slot::Data(tok), false)) = find_own(o, "__wk") else {
        return None;
    };
    token(&tok)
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
        let (Some(t), Some(Value::Object(k))) = (a.first().and_then(token), a.get(1)) else {
            return Ok(Value::Undefined);
        };
        Ok(k.weak_find(&t).unwrap_or(Value::Undefined))
    });
    it.global.declare("__thaw_wk_get", get, true);
    let has = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k))) = (a.first().and_then(token), a.get(1)) else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(k.weak_find(&t).is_some()))
    });
    it.global.declare("__thaw_wk_has", has, true);
    let set = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k))) = (a.first().and_then(token), a.get(1)) else {
            return Ok(Value::Undefined);
        };
        wk_set(&t, k, a.get(2).cloned().unwrap_or(Value::Undefined));
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_wk_set", set, true);
    let del = it.native(|_, _, a| {
        let (Some(t), Some(Value::Object(k))) = (a.first().and_then(token), a.get(1)) else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(wk_del(&t, k)))
    });
    it.global.declare("__thaw_wk_del", del, true);
    // `__thaw_wk_fast(kind, slow)`: the WeakMap / WeakSet method `kind` as one native call. A genuine receiver and an
    // object key take the fast path; every other case (wrong receiver, symbol or primitive key, Proxy) runs `slow`, the
    // original script method, so its error texts and edge cases are unchanged.
    let fast = it.native(|it, _, a| {
        let kind = it.to_str(a.first().unwrap_or(&Value::Undefined)).to_string();
        let slow = a.get(1).cloned().unwrap_or(Value::Undefined);
        let kind: &'static str = match kind.as_str() {
            "wm_get" => "wm_get",
            "wm_set" => "wm_set",
            "wm_has" => "wm_has",
            "wm_del" => "wm_del",
            "ws_add" => "ws_add",
            "ws_has" => "ws_has",
            "ws_del" => "ws_del",
            _ => return Ok(slow),
        };
        let map = kind.starts_with("wm");
        Ok(it.native(move |it, this, args| {
            // a symbol is an object here but takes the script path (registered symbols cannot be weak keys)
            let key = args.first().filter(|k| matches!(k, Value::Object(o) if !matches!(&*o.kind.borrow(), Kind::Symbol { .. })));
            if let (Some(Value::Object(k)), Some(t)) = (key, weak_receiver(this, map)) {
                return Ok(match kind {
                    "wm_get" => k.weak_find(&t).unwrap_or(Value::Undefined),
                    "wm_has" | "ws_has" => Value::Bool(k.weak_find(&t).is_some()),
                    "wm_del" | "ws_del" => Value::Bool(wk_del(&t, k)),
                    "wm_set" => {
                        wk_set(&t, k, args.get(1).cloned().unwrap_or(Value::Undefined));
                        this.clone()
                    }
                    _ => {
                        wk_set(&t, k, Value::Bool(true));
                        this.clone()
                    }
                });
            }
            it.call(&slow, this, args)
        }))
    });
    it.global.declare("__thaw_wk_fast", fast, true);
    let wr_new = it.native(|_, _, a| {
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
