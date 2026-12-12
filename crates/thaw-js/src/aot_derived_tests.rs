//! Host-side tests of `class C extends <JS class>` (see `host/aot_derived.rs`): a stub thunk table written here,
//! no compiler involved. The stub "AOT object" is a real arena allocation plus a Rust-side record.

use crate::host::aot_derived::{
    pair_count, thaw_tjs_aot_base_handle, thaw_tjs_aot_constructed, thaw_tjs_aot_self,
    thaw_tjs_construct_derived, thaw_tjs_register_aot_class,
};
use crate::host::*;
use crate::{Interp, Value};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CString};
use std::rc::{Rc, Weak};

const WIRE_NO_ARGS: &str = r#"{"root":{"r":0},"nodes":[{"a":[]}]}"#;
const LAYOUT: &str = "1:611:54";

fn q(text: &str) -> CString {
    CString::new(text).unwrap()
}

fn load(source: &str) {
    assert_eq!(thaw_tjs_load_script(q(source).as_ptr()), 1, "{source}");
}

fn realm() -> usize {
    default_realm()
}

fn ok(result: HandleResult) -> u64 {
    assert!(result.error.is_null(), "unexpected error: {}", unsafe {
        std::ffi::CStr::from_ptr(result.error).to_string_lossy()
    });
    result.value
}

fn on_interp<T>(f: impl FnOnce(&mut Interp) -> T) -> T {
    with_package(realm(), |p| Ok(f(&mut p.interp))).unwrap()
}

fn declare(name: &str, v: Value) {
    on_interp(|it| it.global.declare(name, v, false));
}

fn global(name: &str) -> u64 {
    let h = thaw_tjs_get_global(q(name).as_ptr());
    assert!(h > 0, "no global {name}");
    h as u64
}

/// A handle to a stub native function.
fn thunk(f: impl Fn(&mut Interp, &Value, &[Value]) -> crate::R<Value> + 'static) -> u64 {
    let v = on_interp(|it| it.native(f));
    store_handle(realm(), v) as u64
}

fn self_ptr(this: &Value) -> usize {
    let h = store_handle(realm(), this.clone());
    let p = thaw_tjs_aot_self(h as u64);
    thaw_tjs_release_handle(h);
    p as usize
}

/// `register_aot_class` over `(kind, name, thunk)` rows; returns the handle of `C'`.
fn register(base: u64, name: &str, rows: &[(u8, &str, u64)]) -> u64 {
    let names: Vec<CString> = rows.iter().map(|r| q(r.1)).collect();
    let name_ptrs: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
    let kinds: Vec<u8> = rows.iter().map(|r| r.0).collect();
    let fns: Vec<u64> = rows.iter().map(|r| r.2).collect();
    ok(unsafe {
        thaw_tjs_register_aot_class(
            base,
            q(name).as_ptr(),
            q(LAYOUT).as_ptr(),
            rows.len() as u64,
            name_ptrs.as_ptr(),
            kinds.as_ptr(),
            fns.as_ptr(),
        )
    })
}

fn construct(base: u64, class: u64, ptr: usize) -> HandleResult {
    thaw_tjs_construct_derived(base, q(WIRE_NO_ARGS).as_ptr(), class, ptr as *const c_void)
}

fn fresh_aot() -> usize {
    thaw_arena::thaw_arena_alloc(64, 8) as usize
}

const TRANSFORM_LIKE: &str = r#"
globalThis.Base = class Base {
  constructor() { this.out = []; this.init(); this.created = true; }
  init() { this.baseInit = true; }
  push(x) { this.out.push(x); }
  write(chunk) { this._transform(chunk, 'utf8', (e) => { if (e) throw e; }); }
  _transform() { throw new Error('abstract'); }
  static make() { return 'base-static'; }
};
"#;

#[test]
fn transform_like_subclass_end_to_end() {
    load(TRANSFORM_LIKE);
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    let aot = fresh_aot();
    let l = log.clone();
    let init = thunk(move |_, this, _| {
        // the base constructor is still running: the pair is bound, but `super()` has not returned
        let p = self_ptr(this);
        l.borrow_mut().push(format!(
            "init bound={} constructed={}",
            p == aot,
            thaw_tjs_aot_constructed(p as *const c_void)
        ));
        Ok(Value::Undefined)
    });
    let transform = thunk(|it, this, args| {
        assert_ne!(self_ptr(this), 0);
        let text = it.to_str(&args[0]).to_string().to_uppercase();
        let push = it.get(this, "push")?;
        it.call(&push, this, &[Value::str(&text)])?;
        it.call(&args[2], &Value::Undefined, &[])
    });
    let boom = thunk(|it, _, _| it.throw_error("Error", "thunk boom"));
    let size = thunk(|_, this, _| Ok(Value::Number(self_ptr(this) as f64 % 7.0)));
    let make = thunk(|_, _, _| Ok(Value::str("c-static")));
    let base = global("Base");
    let class = register(
        base,
        "T",
        &[
            (0, "init", init),
            (0, "_transform", transform),
            (0, "boom", boom),
            (1, "size", size),
            (3, "make2", make),
        ],
    );
    let b = ok(construct(base, class, aot));
    // the base handle carries the pair's lease; the marshal-out call gives a new one for the same object
    let out = thaw_tjs_aot_base_handle(aot as *const c_void);
    assert_eq!(out as u64, b);
    assert_eq!(thaw_tjs_aot_self(b) as usize, aot);
    assert_eq!(thaw_tjs_aot_constructed(aot as *const c_void), 1);
    thaw_tjs_release_handle(out);
    assert_eq!(
        log.borrow().as_slice(),
        ["init bound=true constructed=0".to_string()]
    );
    declare("__b", slot(b).unwrap().1);
    declare("__C", slot(class).unwrap().1);
    load(
        r#"
if (!__b.created) throw new Error('base ctor did not finish');
if (__b.baseInit) throw new Error('override must replace Base.prototype.init');
if (!(__b instanceof Base)) throw new Error('instanceof base');
if (!(__b instanceof __C)) throw new Error('instanceof C');
if (Object.getPrototypeOf(__C) !== Base) throw new Error('static chain');
if (Object.getPrototypeOf(__C.prototype) !== Base.prototype) throw new Error('proto chain');
if (__C.make() !== 'base-static') throw new Error('inherited static');
if (__C.make2() !== 'c-static') throw new Error('own static');
if (__C.name !== 'T') throw new Error('name');
__b.write('ab'); __b.write('c');
if (__b.out.join() !== 'AB,C') throw new Error('override ran: ' + __b.out);
__b.extra = 5;
if (__b.extra !== 5 || !Object.keys(__b).includes('extra')) throw new Error('js-added property');
if (typeof __b.size !== 'number') throw new Error('getter thunk');
try { __b.boom(); throw new Error('no throw'); } catch (e) { if (e.message !== 'thunk boom') throw e; }
try { __C.prototype._transform.call({}, 'x', 'utf8', () => {}); throw new Error('no throw'); }
catch (e) { if (!(e instanceof TypeError)) throw e; }
"#,
    );
    // JS-added properties are not NATIVE_EXTRAS of the AOT object
    assert!(thaw_tjs_native_extras_json(aot as *const c_void).is_null());
    // the canonical wrapper of (aot, layout) is the base instance, found by the usual lookup
    let found = ok(thaw_tjs_lookup_native_object(
        aot as *const c_void,
        q(LAYOUT).as_ptr(),
    ));
    assert_eq!(found, b);
    thaw_tjs_release_handle(found as i64);
}

#[test]
fn failed_base_constructor_leaves_nothing_and_super_twice_fails() {
    load("globalThis.Thrower = class Thrower { constructor() { this.init(); throw new Error('ctor failed'); } init() {} };");
    let init = thunk(|_, _, _| Ok(Value::Undefined));
    let base = global("Thrower");
    let class = register(base, "T", &[(0, "init", init)]);
    let aot = fresh_aot();
    let r = construct(base, class, aot);
    assert!(!r.error.is_null());
    assert_eq!(pair_count(), 0, "the pair bound by init() is torn down");
    assert_eq!(thaw_tjs_aot_base_handle(aot as *const c_void), 0);

    load("globalThis.Ok = class Ok { constructor() {} };");
    let base = global("Ok");
    let class = register(base, "U", &[]);
    ok(construct(base, class, aot));
    let again = construct(base, class, aot);
    assert!(!again.error.is_null(), "super() twice");
    assert_eq!(pair_count(), 1);
}

#[test]
fn derived_aot_chain_and_new_target_prototype() {
    load("globalThis.Root = class Root { constructor() { this.tag = this.who(); } who() { return 'root'; } };");
    let who_t = thunk(|_, _, _| Ok(Value::str("T")));
    let who_d = thunk(|_, _, _| Ok(Value::str("D")));
    let root = global("Root");
    let t = register(root, "T", &[(0, "who", who_t)]);
    // D extends T: its C' extends T', its own thunk wins; new.target is D'
    let d = register(t, "D", &[(0, "who", who_d)]);
    let aot = fresh_aot();
    let b = ok(construct(root, d, aot));
    declare("__b", slot(b).unwrap().1);
    declare("__T", slot(t).unwrap().1);
    declare("__D", slot(d).unwrap().1);
    load("if (__b.tag !== 'D') throw new Error('most derived override: ' + __b.tag); if (!(__b instanceof __T) || !(__b instanceof __D)) throw new Error('chain');");
}

fn weak_of(h: u64) -> Weak<crate::ObjData> {
    match slot(h).unwrap().1 {
        Value::Object(o) => Rc::downgrade(&o),
        _ => panic!("not an object"),
    }
}

/// Probe the drain that runs at host entry points.
fn drain() {
    let _ = thaw_tjs_lookup_native_object(0x8 as *const c_void, q(LAYOUT).as_ptr());
}

fn collect_and_reset() {
    on_interp(|it| it.collect_cycles());
    thaw_arena::thaw_arena_reset();
    drain();
    // the released bases are ordinary garbage now (the test base refers to itself: a plain cycle)
    on_interp(|it| it.collect_cycles());
}

/// 2000 construct/discard cycles: nothing is retained after the collector and an arena reset, a base JS still
/// references stays alive (and so does its AOT object), and it goes too once JS lets go.
#[test]
fn ephemeron_pairs_are_reclaimed_and_held_bases_survive() {
    thaw_arena::thaw_arena_enable_tracing();
    load("globalThis.Plain = class Plain { constructor() { this.data = [1, 2, 3]; this.self = this; } hello() { return 1; } };");
    let hello = thunk(|_, this, _| Ok(Value::Number(self_ptr(this) as f64)));
    let base = global("Plain");
    let class = register(base, "T", &[(0, "hello", hello)]);
    let mut weaks = Vec::new();
    let mut kept = None;
    for i in 0..2000 {
        let aot = fresh_aot();
        let b = ok(construct(base, class, aot));
        if i == 0 {
            kept = Some((aot, weak_of(b)));
            declare("__keep", slot(b).unwrap().1);
        } else {
            weaks.push(weak_of(b));
        }
    }
    assert_eq!(pair_count(), 2000);
    collect_and_reset();
    assert_eq!(
        pair_count(),
        1,
        "every pair JS did not reference was reclaimed"
    );
    assert!(
        weaks.iter().all(|w| w.upgrade().is_none()),
        "no base survives"
    );
    let (aot, first) = kept.unwrap();
    assert!(first.upgrade().is_some(), "JS still holds the first base");
    assert!(!thaw_arena::was_reclaimed(aot), "and so its AOT object");
    load(
        "if (__keep.hello() === 0 || __keep.data.length !== 3) throw new Error('held pair works');",
    );
    // JS lets go: the pair is an ordinary cycle now
    load("delete globalThis.__keep;");
    collect_and_reset();
    collect_and_reset();
    assert_eq!(pair_count(), 0);
    assert!(first.upgrade().is_none(), "the last base is gone");
}

/// A pair whose AOT object compiled code still references keeps its base through the collector, and a later
/// marshal-out (`aot_base_handle`) restores the pin.
#[test]
fn unpinned_pair_is_repinned_by_marshal_out() {
    thaw_arena::thaw_arena_enable_tracing();
    load("globalThis.Plain2 = class Plain2 { constructor() { this.n = 1; } m() { return 2; } };");
    let m = thunk(|_, _, _| Ok(Value::Number(2.0)));
    let base = global("Plain2");
    let class = register(base, "T", &[(0, "m", m)]);
    let aot = fresh_aot();
    // compiled code keeps the object alive through a registered root slot
    let slot_cell: &'static Cell<usize> = Box::leak(Box::new(Cell::new(aot)));
    unsafe { thaw_arena::thaw_arena_register_root(slot_cell.as_ptr()) };
    ok(construct(base, class, aot));
    collect_and_reset();
    assert_eq!(
        pair_count(),
        1,
        "A is referenced by compiled code: the pair stays"
    );
    // marshal out: JS now holds the base through a new lease and must keep the AOT object alive
    let h = thaw_tjs_aot_base_handle(aot as *const c_void);
    assert_ne!(h, 0);
    declare("__out", slot(h as u64).unwrap().1);
    thaw_tjs_release_handle(h);
    slot_cell.set(0);
    collect_and_reset();
    assert_eq!(
        pair_count(),
        1,
        "JS references the base: the AOT object is pinned again"
    );
    load("if (__out.m() !== 2) throw new Error('thunk on a pinned pair');");
    load("delete globalThis.__out;");
    collect_and_reset();
    assert_eq!(pair_count(), 0);
}

/// A base constructor that constructs another instance of the same class before its own `init()` runs: the
/// innermost pending entry must bind first (an inner override call never binds the outer object), and the
/// outer `init()` after the inner `super()` returned binds the outer pair.
#[test]
fn nested_construction_binds_the_innermost_pending_entry() {
    load(
        "globalThis.__n = 0; globalThis.Nest = class Nest { constructor() { this.tag = ++__n; \
         if (this.tag === 1) this.child = __makeChild(); this.init(); } init() {} };",
    );
    let seen: Rc<RefCell<Vec<(u64, usize)>>> = Rc::default();
    let s = seen.clone();
    let init = thunk(move |it, this, _| {
        let tag = it.get(this, "tag")?;
        s.borrow_mut()
            .push((it.to_str(&tag).to_string().parse().unwrap(), self_ptr(this)));
        Ok(Value::Undefined)
    });
    let base = global("Nest");
    let class = register(base, "T", &[(0, "init", init)]);
    let inner = fresh_aot();
    let outer = fresh_aot();
    let make = thunk(move |_, _, _| {
        let b = ok(construct(base, class, inner));
        Ok(slot(b).unwrap().1)
    });
    declare("__makeChild", slot(make).unwrap().1);
    let b = ok(construct(base, class, outer));
    declare("__outer", slot(b).unwrap().1);
    // inner (tag 2) ran init first and saw the inner pointer; the outer init then saw the outer pointer
    assert_eq!(seen.borrow().as_slice(), [(2, inner), (1, outer)]);
    assert_eq!(thaw_tjs_aot_self(b) as usize, outer);
    assert_eq!(pair_count(), 2);
    load("if (__outer.child.tag !== 2 || __outer.child === __outer) throw new Error('child identity');");
    let child = thaw_tjs_aot_base_handle(inner as *const c_void);
    assert_eq!(thaw_tjs_aot_self(child as u64) as usize, inner);
    thaw_tjs_release_handle(child);
}
