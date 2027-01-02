//! `class C extends <JS-realm class>` for AOT classes (family 2, option A): the AOT object `A` owns a hidden JS base
//! instance `B` (the object the JS base constructor created), and the pair lives and dies together.
//!
//! # Thunk ABI (what thaw-llvm must generate; nothing here needs the compiler)
//!
//! 1. Once per class evaluation, build the JS-visible class `C'`:
//!    `thaw_tjs_register_aot_class(base, name, layout, count, names, kinds, fns) -> HandleResult` (a handle to `C'`).
//!    - `base`: handle of the JS base constructor (or of the `C'` of an AOT parent class: `D'.__proto__ = T'`).
//!    - `name`, `layout`: C strings; `layout` is the layout text of the MOST DERIVED AOT class `C` (the string
//!      `thaw_tjs_intern_native_object` takes), used as the interning key of `(aot_ptr, layout)`.
//!    - `names[i]` (C string), `kinds[i]` (u8), `fns[i]` (handle of a JS function) for `i < count`. Kinds: 0 method,
//!      1 getter, 2 setter (on `C'.prototype`); 3 static method, 4 static getter, 5 static setter (own on `C'`);
//!      6 / 7 the constructor `new C'(..)` written in JS runs (7: arguments packed into one array).
//!      A getter and a setter of one name merge into one accessor. Each `fns[i]` is a callback made by
//!      `thaw_tjs_register_native_method_callback_graph` (receiver = declared parameter 0); the handles are not
//!      consumed (release them after the call).
//!    - For kinds 0..=2 the host wraps `fns[i]`: it first resolves the receiver to its AOT object (binding it if
//!      it is the instance being constructed, see 3), throws `TypeError: Illegal invocation` when the receiver is not
//!      an instance, then calls `fns[i]` with the unchanged receiver `this` (= the base instance `B`) and arguments.
//!      Inside the callback, `thaw_tjs_aot_self(this_handle)` gives the AOT pointer (never 0 there). A throw
//!      in the AOT code becomes a JS throw at the call site in the base code.
//!    - `C'` is `class C' extends base {}`: `C'.__proto__ = base`, `C'.prototype.__proto__ = base.prototype`.
//!
//! 2. `super(args)` of `C`: `thaw_tjs_construct_derived(base, args_json, new_target, aot_ptr) -> HandleResult`.
//!    - `base`: the JS base constructor handle; `args_json`: graph wire of the argument array, exactly as
//!      `thaw_tjs_construct_handle_graph_args_result`; `new_target`: handle of the `C'` of the MOST DERIVED class
//!      (the hidden ctor parameter); `aot_ptr`: the fresh AOT object (non-null, one call per object).
//!    - Result: the handle of `B`. It carries ONE lease owned by the pair: store it in `__thaw_base` and do NOT
//!      release or retain it. The host releases it when the AOT object is reclaimed by an arena reset.
//!    - Errors (the base ctor threw, `super()` twice, base returned another object) leave nothing behind.
//!
//! 3. Overrides called by the base constructor before `super()` returned: `construct_derived` keeps a PENDING stack;
//!    the first wrapper call on a `this` whose prototype chain contains the pending `new_target.prototype` binds
//!    `B <-> aot_ptr` (interned for `(aot_ptr, layout)`, pin on the arena object, lease held). AOT fields are
//!    uninitialised then: AOT code must test `thaw_tjs_aot_constructed(aot_ptr)` (0 until `construct_derived`
//!    returned, then 1) before reading a field that is not `any`/optional, and raise a clear error when it is 0.
//!
//! 4. Marshal-out: an AOT instance handed to JS (argument, return, capture, `any` alias) must cross as `B`, obtained
//!    with `thaw_tjs_aot_base_handle(aot_ptr)` (a NEW lease the caller releases; 0 when `aot_ptr` has no base).
//!    Do not read the `__thaw_base` slot for that: this call also restores the arena pin the collector may have
//!    released (see the lifetime below). Plain method calls on the slot's handle are fine. `any` aliases made with
//!    `thaw_tjs_intern_native_object(aot_ptr, layout, ...)` resolve to `B` and never adopt NATIVE_EXTRAS.
//!
//! 5. JS-added properties live on `B` itself.
//!
//! # Lifetime (ephemeron)
//!
//! The pair is a cross-heap cycle: `A` holds `B` (the pair's handle lease), `B` pins `A` (the interning
//! `ArenaRoot`). Like `extras_ephemerons`, `B` is reported to the cycle collector (`pair_ephemerons`): the handle
//! table's single clone of `B` counts as an edge from its own wrapper, so `B` is live only if JS reaches it from
//! elsewhere. When the collector finds `B` reachable only through that clone it releases the pin on `A` (`B` stays,
//! `A` may still be referenced by compiled code). The next arena reset reclaims `A` unless compiled code still uses
//! it, and then `reset_hook` drops the pair and `drain_releases` frees the lease, hence `B`. Any use of `B`
//! through a handle (`slot`) or `thaw_tjs_aot_base_handle` restores the pin. Extra leases on `B` held by other
//! code (lease count above one) keep it a plain root.

use super::*;

struct Pair {
    layout: String,
    handle: i64,
    /// The lease on this evaluation's JS class (`thaw_tjs_aot_eval_class`), released with the pair; 0 for none.
    eval: i64,
    base: usize,
    constructed: bool,
    /// Keys (hashes of field names) of the fields an override wrote while `super()` was still running: a field read
    /// before the field definitions return the written value, as in Node. Dropped when `super()` returns.
    written: Vec<u64>,
}

struct Pending {
    ptr: usize,
    layout: String,
    owner: usize,
    proto: Obj,
    bound: bool,
}

thread_local! {
    /// AOT object address -> its pair.
    static PAIRS: RefCell<HashMap<usize, Pair>> = RefCell::new(HashMap::new());
    /// Base instance address -> AOT object address (live while the pair is: the pair's lease keeps `B` alive).
    static BASES: RefCell<HashMap<usize, usize>> = RefCell::new(HashMap::new());
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
    /// Handles `thaw_tjs_aot_eval_class` handed out whose `construct_derived` has not run yet.
    static EVAL_OWNED: RefCell<std::collections::HashSet<u64>> = RefCell::new(std::collections::HashSet::new());
    /// Handles of reclaimed pairs, released outside the arena reset.
    static RELEASE: RefCell<Vec<i64>> = const { RefCell::new(Vec::new()) };
    /// Set by the first pair: until then `slot` pays one load.
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// The pair tables of one realm, moved between the host thread and a coroutine thread (see `HostTls`).
#[derive(Default)]
pub(super) struct Parked {
    pairs: HashMap<usize, Pair>,
    bases: HashMap<usize, usize>,
}

pub(super) fn take() -> Parked {
    Parked {
        pairs: PAIRS.with(|c| std::mem::take(&mut *c.borrow_mut())),
        bases: BASES.with(|c| std::mem::take(&mut *c.borrow_mut())),
    }
}

pub(super) fn restore(p: Parked) {
    drop(PAIRS.with(|c| c.replace(p.pairs)));
    drop(BASES.with(|c| c.replace(p.bases)));
}

/// Whether the native object at `pointer` is the AOT half of a pair (its extras live on the base, not in NATIVE_EXTRAS).
pub(super) fn is_pair(pointer: usize) -> bool {
    ACTIVE.get() && PAIRS.with(|p| p.borrow().contains_key(&pointer))
}

/// Number of live pairs (tests).
#[cfg(test)]
pub(crate) fn pair_count() -> usize {
    PAIRS.with(|p| p.borrow().len())
}

/// `slot` hands the base instance out: restore the pin the collector released.
pub(super) fn touch(o: &Obj) {
    if !ACTIVE.get() {
        return;
    }
    let pointer = BASES.with(|b| b.borrow().get(&(Rc::as_ptr(o) as usize)).copied());
    if let Some(pointer) = pointer {
        repin(pointer);
    }
}

/// The pairs for the cycle collector: `(aot pointer, [B], B)`. Only a pair whose lease is the sole one qualifies.
pub(super) fn pair_ephemerons(out: &mut Vec<(usize, Vec<usize>, usize)>) {
    if !ACTIVE.get() {
        return;
    }
    let _ = PAIRS.try_with(|pairs| {
        let Ok(pairs) = pairs.try_borrow() else {
            return;
        };
        for (&pointer, pair) in pairs.iter() {
            if !pair.constructed {
                continue;
            }
            let index = handle_index(pair.handle);
            let sole = HANDLE_REFS.with(|r| r.borrow().get(index).copied()) == Some(1);
            let holds_base = HANDLES.with(|h| {
                matches!(h.borrow().get(index), Some((_, Value::Object(o))) if Rc::as_ptr(o) as usize == pair.base)
            });
            if sole && holds_base {
                out.push((pointer, vec![pair.base], pair.base));
            }
        }
    });
}

/// Metadata reset hook: forgets the pairs whose AOT object the reset reclaimed; their leases are released later.
fn reset_hook(tracing: bool) {
    let _ = PAIRS.try_with(|pairs| {
        let Ok(mut pairs) = pairs.try_borrow_mut() else {
            return;
        };
        let dead: Vec<usize> = pairs
            .keys()
            .copied()
            .filter(|&p| !tracing || thaw_arena::was_reclaimed(p))
            .collect();
        for pointer in dead {
            if let Some(pair) = pairs.remove(&pointer) {
                let _ = BASES.try_with(|b| b.borrow_mut().remove(&pair.base));
                let _ = RELEASE.try_with(|q| {
                    let mut q = q.borrow_mut();
                    q.push(pair.handle);
                    if pair.eval != 0 {
                        q.push(pair.eval);
                    }
                });
                let _ = EXTRAS_RECLAIMED.try_with(|q| q.borrow_mut().push(pointer));
            }
        }
    });
}

/// Releases the leases `reset_hook` queued (called from `drain_dropped_extras`, outside any reset).
pub(super) fn drain_releases() {
    if !ACTIVE.get() {
        return;
    }
    let queued = RELEASE.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for handle in queued {
        thaw_tjs_release_handle(handle);
    }
}

/// Interns `b` as the canonical wrapper of `(pointer, layout)` (pinning the arena object) and takes the pair's lease.
fn bind(owner: usize, pointer: usize, layout: &str, b: &Obj) {
    thaw_arena::register_metadata_reset_hook(reset_hook);
    ACTIVE.set(true);
    NATIVE_OBJECTS.with(|m| {
        let mut m = m.borrow_mut();
        let key = (pointer, layout.to_string());
        if m.contains_key(&key) {
            // a stale entry of an object that lived at this address before
            let old = m.remove(&key);
            drop(old);
        } else {
            NATIVE_LAYOUTS.with(|l| {
                l.borrow_mut()
                    .entry(pointer)
                    .or_default()
                    .push(layout.to_string())
            });
        }
        NATIVE_OWNERS.with(|o| {
            o.borrow_mut()
                .entry(Rc::as_ptr(b) as usize)
                .or_default()
                .push(key.clone())
        });
        let value = Value::Object(b.clone());
        m.insert(
            key,
            (
                owner,
                WrapperRef::new(&value),
                thaw_arena::ArenaRoot::new(pointer),
            ),
        );
    });
    let handle = store_handle(owner, Value::Object(b.clone()));
    let base = Rc::as_ptr(b) as usize;
    PAIRS.with(|p| {
        p.borrow_mut().insert(
            pointer,
            Pair {
                layout: layout.to_string(),
                handle,
                eval: 0,
                base,
                constructed: false,
                written: Vec::new(),
            },
        )
    });
    BASES.with(|m| m.borrow_mut().insert(base, pointer));
}

/// Undoes `bind` (a failed construction).
fn teardown(pointer: usize) {
    let Some(pair) = PAIRS.with(|p| p.borrow_mut().remove(&pointer)) else {
        return;
    };
    BASES.with(|b| b.borrow_mut().remove(&pair.base));
    let removed = NATIVE_OBJECTS.with(|m| m.borrow_mut().remove(&(pointer, pair.layout.clone())));
    NATIVE_LAYOUTS.with(|l| {
        let mut l = l.borrow_mut();
        if let Some(v) = l.get_mut(&pointer) {
            v.retain(|x| x != &pair.layout);
            if v.is_empty() {
                l.remove(&pointer);
            }
        }
    });
    NATIVE_OWNERS.with(|o| o.borrow_mut().remove(&pair.base));
    drop(removed);
    thaw_tjs_release_handle(pair.handle);
    if pair.eval != 0 {
        thaw_tjs_release_handle(pair.eval);
    }
}

fn chain_has(o: &Obj, proto: &Obj) -> bool {
    let mut cur = o.proto.borrow().clone();
    for _ in 0..100_000 {
        let Some(p) = cur else { return false };
        if Rc::ptr_eq(&p, proto) {
            return true;
        }
        cur = p.proto.borrow().clone();
    }
    false
}

/// The AOT object of the receiver `this`: a bound base instance, or the instance under construction (bound here).
fn resolve_self(this: &Value) -> Option<usize> {
    let Value::Object(o) = this else { return None };
    if let Some(p) = BASES.with(|b| b.borrow().get(&(Rc::as_ptr(o) as usize)).copied()) {
        return Some(p);
    }
    let hit = PENDING.with(|s| {
        let s = s.borrow();
        let at = s.iter().rposition(|e| !e.bound && chain_has(o, &e.proto))?;
        Some((at, s[at].ptr, s[at].layout.clone(), s[at].owner))
    });
    let (at, pointer, layout, owner) = hit?;
    bind(owner, pointer, &layout, o);
    PENDING.with(|s| s.borrow_mut()[at].bound = true);
    Some(pointer)
}

fn type_error(it: &mut Interp, message: &str) -> HostError {
    match it.throw_error::<()>("TypeError", message) {
        Err(c) => classify(it, c),
        Ok(()) => HostError::Thrown(message.into()),
    }
}

const FACTORY: &str = r#"(function (Base, name, members) {
  const ctor = members.find((member) => member[0] >= 6);
  const C = ctor === undefined ? class extends Base {} : class extends Base {
    constructor(...args) {
      if (new.target !== C) { super(...args); return; }
      return ctor[0] === 7 ? ctor[2](args) : ctor[2](...args);
    }
  };
  Object.defineProperty(C, 'name', { value: name, configurable: true });
  for (const [kind, key, fn] of members) {
    if (kind >= 6) continue;
    const target = kind >= 3 ? C : C.prototype;
    const k = kind % 3;
    if (k === 0) {
      Object.defineProperty(target, key, { value: fn, writable: true, configurable: true, enumerable: false });
    } else {
      const d = Object.getOwnPropertyDescriptor(target, key) || {};
      Object.defineProperty(target, key, {
        get: k === 1 ? fn : d.get, set: k === 2 ? fn : d.set, configurable: true, enumerable: false,
      });
    }
  }
  return C;
})"#;

/// Builds `C'` (see the module doc). `names`, `kinds`, `fns` are arrays of `count` entries.
///
/// # Safety
/// The three arrays are live and hold `count` entries each (`names` valid C strings).
#[no_mangle]
pub unsafe extern "C" fn thaw_tjs_register_aot_class(
    base_handle: u64,
    name: *const c_char,
    layout: *const c_char,
    count: u64,
    names: *const *const c_char,
    kinds: *const u8,
    fns: *const u64,
) -> HandleResult {
    let count = count as usize;
    let members: Vec<(u8, String, u64)> = (0..count)
        .map(|i| unsafe {
            (
                *kinds.add(i),
                cstr(*names.add(i)).unwrap_or_default(),
                *fns.add(i),
            )
        })
        .collect();
    handle_result((|| {
        let name = cstr(name).ok_or("register_aot_class requires a name")?;
        let layout = cstr(layout).ok_or("register_aot_class requires a layout")?;
        let mut callables = Vec::new();
        for (kind, key, handle) in members {
            if kind > 7 {
                return Err(format!("register_aot_class: bad member kind {kind}"));
            }
            let (_, f) = slot(handle).ok_or_else(|| stale_handle(handle))?;
            if !f.is_callable() {
                return Err(format!(
                    "register_aot_class: member `{key}` is not callable"
                ));
            }
            callables.push((kind, key, f));
        }
        on_handle(base_handle, |p, owner, ctor| {
            let it = &mut p.interp;
            let factory = it.run(FACTORY).map_err(|c| classify(it, c))?;
            let mut rows = Vec::new();
            for (kind, key, f) in callables {
                let wrapper = if kind < 3 {
                    it.native(move |it, this, args| {
                        if resolve_self(this).is_none() {
                            return it.throw_error("TypeError", "Illegal invocation");
                        }
                        it.call(&f, this, args)
                    })
                } else {
                    it.native(move |it, this, args| it.call(&f, this, args))
                };
                if let Value::Object(w) = &wrapper {
                    crate::put_hidden(w, "name", Value::str(&key));
                }
                rows.push(it.array(vec![
                    Value::Number(f64::from(kind)),
                    Value::str(&key),
                    wrapper,
                ]));
            }
            let rows = it.array(rows);
            let class = it
                .call(
                    &factory,
                    &Value::Undefined,
                    &[ctor, Value::str(&name), rows],
                )
                .map_err(|c| classify(it, c))?;
            if let Value::Object(c) = &class {
                crate::put_hidden(c, "@@aot_layout", Value::str(&layout));
            }
            Ok(store_handle(owner, class))
        })
    })())
}

/// `super(args)` of an AOT class with a JS base (see the module doc).
#[no_mangle]
pub extern "C" fn thaw_tjs_construct_derived(
    base_handle: u64,
    args_json: *const c_char,
    new_target_handle: u64,
    aot_ptr: *const c_void,
) -> HandleResult {
    let (base, new_target) = (base_handle, new_target_handle);
    // a lease `thaw_tjs_aot_eval_class` made for this call: the pair owns it once `super()` succeeded
    let owned = EVAL_OWNED.with(|s| s.borrow_mut().remove(&new_target));
    let result: Result<i64, String> = (|| {
        let args_json = cstr(args_json).ok_or("invalid arguments")?;
        let pointer = aot_ptr as usize;
        if pointer == 0 {
            return Err("construct_derived requires the AOT object".into());
        }
        drain_dropped_extras();
        let (_, args) = decode_wire_for(&args_json, base)?;
        let (_, nt) = slot(new_target).ok_or_else(|| stale_handle(new_target))?;
        on_handle(base, |p, owner, ctor| {
            let it = &mut p.interp;
            if PAIRS.with(|m| m.borrow().contains_key(&pointer)) {
                let e = it.throw_error::<()>(
                    "ReferenceError",
                    "Super constructor may only be called once",
                );
                return Err(match e {
                    Err(c) => classify(it, c),
                    Ok(()) => HostError::Thrown("super called twice".into()),
                });
            }
            let layout = match it.get(&nt, "@@aot_layout").map_err(|c| classify(it, c))? {
                Value::Undefined => {
                    return Err(type_error(it, "new.target is not a registered AOT class"));
                }
                v => it.to_str(&v).to_string(),
            };
            let Value::Object(proto) = it.get(&nt, "prototype").map_err(|c| classify(it, c))?
            else {
                return Err(type_error(it, "new.target has no prototype"));
            };
            let args = it.array_items(&args);
            PENDING.with(|s| {
                s.borrow_mut().push(Pending {
                    ptr: pointer,
                    layout: layout.clone(),
                    owner,
                    proto,
                    bound: false,
                })
            });
            let built = it.construct_with(&ctor, &args, &nt);
            let entry = PENDING
                .with(|s| s.borrow_mut().pop())
                .expect("pending entry");
            let b = match built {
                Ok(Value::Object(b)) => b,
                Ok(_) => {
                    if entry.bound {
                        teardown(pointer);
                    }
                    return Err(type_error(it, "base constructor did not return an object"));
                }
                Err(c) => {
                    if entry.bound {
                        teardown(pointer);
                    }
                    return Err(classify(it, c));
                }
            };
            if entry.bound {
                let same =
                    BASES.with(|m| m.borrow().get(&(Rc::as_ptr(&b) as usize)) == Some(&pointer));
                if !same {
                    teardown(pointer);
                    return Err(type_error(
                        it,
                        "base constructor returned a different object",
                    ));
                }
            } else {
                bind(owner, pointer, &layout, &b);
            }
            let handle = PAIRS.with(|m| {
                let mut m = m.borrow_mut();
                let pair = m.get_mut(&pointer).expect("pair");
                pair.constructed = true;
                pair.eval = if owned { new_target as i64 } else { 0 };
                pair.written = Vec::new();
                pair.handle
            });
            Ok(handle)
        })
    })();
    if owned && result.is_err() {
        thaw_tjs_release_handle(new_target as i64);
    }
    handle_result(result)
}

/// 1 once `construct_derived` returned for `aot_ptr`, else 0 (`super()` still running, or no JS base).
#[no_mangle]
pub extern "C" fn thaw_tjs_aot_constructed(aot_ptr: *const c_void) -> u8 {
    u8::from(PAIRS.with(|p| {
        p.borrow()
            .get(&(aot_ptr as usize))
            .is_some_and(|x| x.constructed)
    }))
}

/// `mark != 0`: records that the field `key` was written while `super()` is still running (returns 1; a no-op once
/// constructed). `mark == 0`: whether it was (1/0). `key` is a 52-bit hash of the field name, exact in an f64.
#[no_mangle]
pub extern "C" fn thaw_tjs_aot_written(aot_ptr: *const c_void, key: f64, mark: u8) -> u8 {
    let key = key as u64;
    PAIRS.with(|p| {
        let mut p = p.borrow_mut();
        let Some(pair) = p.get_mut(&(aot_ptr as usize)) else {
            return 0;
        };
        if mark == 0 {
            return u8::from(pair.written.contains(&key));
        }
        if !pair.constructed && !pair.written.contains(&key) {
            pair.written.push(key);
        }
        1
    })
}

/// A new lease on the base instance of `aot_ptr` (0 when it has none), restoring the arena pin.
#[no_mangle]
pub extern "C" fn thaw_tjs_aot_base_handle(aot_ptr: *const c_void) -> i64 {
    let pointer = aot_ptr as usize;
    let Some(handle) = PAIRS.with(|p| p.borrow().get(&pointer).map(|x| x.handle)) else {
        return 0;
    };
    repin(pointer);
    thaw_tjs_retain_handle(handle);
    handle
}

/// The class `new.target` of one evaluation of an AOT class with a JS base (family 2, per-evaluation identity): the
/// evaluation's own JS class when its class value was registered, else `shared` itself. A new lease; 0 on a stale
/// `shared` handle.
#[no_mangle]
pub extern "C" fn thaw_tjs_aot_eval_class(shared: u64, token: f64) -> i64 {
    let Ok((owner, cprime)) = on_handle(shared, |_, owner, cprime| Ok((owner, cprime))) else {
        return 0;
    };
    let class = with_package(owner, |p| {
        let it = &mut p.interp;
        default_realm_prelude_check(it)?;
        let fill = it
            .lookup(&it.global.clone(), "__thaw_eval_class_fill")
            .unwrap_or(Value::Undefined);
        it.call(
            &fill,
            &Value::Undefined,
            &[cprime.clone(), Value::Number(token)],
        )
        .map_err(|c| classify(it, c))
    })
    .unwrap_or(cprime);
    let handle = store_handle(owner, class);
    EVAL_OWNED.with(|s| s.borrow_mut().insert(handle as u64));
    handle
}

/// The AOT pointer of the base instance behind `this_handle` (0 when it is not a bound base instance).
#[no_mangle]
pub extern "C" fn thaw_tjs_aot_self(this_handle: u64) -> i64 {
    match slot(this_handle) {
        Some((_, Value::Object(o))) => BASES
            .with(|b| b.borrow().get(&(Rc::as_ptr(&o) as usize)).copied())
            .unwrap_or(0) as i64,
        _ => 0,
    }
}
