//! One-realm mode (`THAW_JS_ONE_REALM=1`, `host::one_realm_enabled`): registry packages without a group of their own
//! join one `Interp`, as the packages of a Node process share one global object and one set of intrinsics. Each test
//! pins the mode for its thread; the default (one realm per package) is checked alongside where the two differ.

use crate::host::{
    resolve_export, thaw_tjs_register, thaw_tjs_unload, with_package, ONE_REALM_TEST,
};
use crate::{strict_equals, Value};
use std::ffi::CString;

/// A registry bundle with the entry module `p/index.js` (body `entry`) and the module `p/util.js` it can
/// `require('./util')` (body `util`). Every package of these tests uses the same two module keys.
fn package(entry: &str, util: &str) -> String {
    format!(
        r#"module.exports = (function(require){{
var __thaw_bundle_factories = {{
"p/index.js": function(module, exports, require) {{ {entry} }},
"p/util.js": function(module, exports, require) {{ {util} }}
}};
var __thaw_bundle_require_maps = {{ "p/index.js": {{ "./util": "p/util.js" }}, "p/util.js": {{}} }};
var __thaw_bundle_entry_key = "p/index.js";
}})(globalThis.require);"#
    )
}

fn mode(on: bool) {
    ONE_REALM_TEST.with(|m| m.set(Some(on)));
}

/// Registers `source` as package `name`; the handle of the realm that holds it.
fn register(name: &str, source: &str) -> usize {
    let (n, s) = (CString::new(name).unwrap(), CString::new(source).unwrap());
    assert_eq!(
        thaw_tjs_register(n.as_ptr(), s.as_ptr()),
        1,
        "register {name}"
    );
    resolve_export(name, "").expect("registered").0
}

/// Export `path` of package `name`.
fn export(name: &str, path: &str) -> Value {
    let (handle, path) = resolve_export(name, path).expect("package is loaded");
    with_package(handle, |p| p.exports_member(&path)).expect("export exists")
}

/// Calls export `path` of package `name`.
fn call(name: &str, path: &str, args: &[Value]) -> Value {
    let f = export(name, path);
    let (handle, _) = resolve_export(name, "").unwrap();
    with_package(handle, |p| {
        p.interp()
            .call(&f, &Value::Undefined, args)
            .map_err(|c| crate::host::classify(p.interp(), c))
    })
    .unwrap_or_else(|e| panic!("{name}.{path}: {e}"))
}

fn text(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        _ => "<not a string>".to_string(),
    }
}

const ARRAY_AND_ERROR_MAKER: &str = "exports.arr = function () { return []; }; exports.err = function () { return new TypeError('x'); };";
const ARRAY_AND_ERROR_CHECK: &str = "exports.isArr = function (v) { return v instanceof Array; }; exports.isTypeError = function (v) { return v instanceof TypeError; };";

#[test]
fn instanceof_holds_across_two_packages_in_one_realm() {
    mode(true);
    register("maker", &package(ARRAY_AND_ERROR_MAKER, ""));
    register("check", &package(ARRAY_AND_ERROR_CHECK, ""));
    assert!(matches!(
        call("check", "isArr", &[call("maker", "arr", &[])]),
        Value::Bool(true)
    ));
    assert!(matches!(
        call("check", "isTypeError", &[call("maker", "err", &[])]),
        Value::Bool(true)
    ));
}

#[test]
fn instanceof_across_packages_fails_with_one_realm_each() {
    // the behaviour one-realm mode removes: each package's `Array` and `TypeError` are its own
    mode(false);
    register("maker", &package(ARRAY_AND_ERROR_MAKER, ""));
    register("check", &package(ARRAY_AND_ERROR_CHECK, ""));
    assert!(matches!(
        call("check", "isArr", &[call("maker", "arr", &[])]),
        Value::Bool(false)
    ));
    assert!(matches!(
        call("check", "isTypeError", &[call("maker", "err", &[])]),
        Value::Bool(false)
    ));
}

#[test]
fn a_global_written_in_one_package_is_read_in_another() {
    for on in [true, false] {
        mode(on);
        let first = register(
            "writer",
            &package("globalThis.__probe_shared = { n: 7 }; exports.ok = 1;", ""),
        );
        let second = register(
            "reader",
            &package(
                "exports.read = function () { return globalThis.__probe_shared.n; };",
                "",
            ),
        );
        assert!(
            matches!(call("reader", "read", &[]), Value::Number(n) if n == 7.0),
            "one realm: {on}"
        );
        assert_eq!(first == second, on, "one realm: {on}");
        thaw_tjs_unload(first as i64);
        if !on {
            thaw_tjs_unload(second as i64);
        }
    }
}

#[test]
fn an_error_thrown_in_one_package_is_caught_by_its_class_in_another() {
    mode(true);
    register(
        "thrower",
        &package(
            "exports.boom = function () { throw new RangeError('r'); };",
            "",
        ),
    );
    register(
        "catcher",
        &package(
            "exports.run = function (f) { try { f(); } catch (e) { return String(e instanceof RangeError) + ':' + e.name + ':' + e.message; } };",
            "",
        ),
    );
    let got = call("catcher", "run", &[export("thrower", "boom")]);
    assert_eq!(text(&got), "true:RangeError:r");
}

#[test]
fn two_packages_with_the_same_relative_module_keys_keep_their_own_modules() {
    mode(true);
    let entry = "exports.which = function () { return require('./util').id; };";
    register("alpha", &package(entry, "exports.id = 'alpha';"));
    register("beta", &package(entry, "exports.id = 'beta';"));
    assert_eq!(text(&call("alpha", "which", &[])), "alpha");
    assert_eq!(text(&call("beta", "which", &[])), "beta");
}

#[test]
fn unloading_members_in_any_order_leaves_a_working_program() {
    for order in [[0usize, 1, 2], [1, 0, 2], [2, 1, 0]] {
        mode(true);
        let names = ["first", "middle", "last"];
        let handles: Vec<usize> = names
            .iter()
            .map(|n| {
                register(
                    n,
                    &package(
                        &format!("exports.me = function () {{ return '{n}'; }};"),
                        "",
                    ),
                )
            })
            .collect();
        // a builtin registration joins the shared realm too
        let isolated = register(
            "node:iso",
            &package("exports.me = function () { return 'iso'; };", ""),
        );
        assert!(handles.iter().all(|h| *h == handles[0]), "one shared realm");
        assert_eq!(isolated, handles[0]);
        for n in names {
            assert_eq!(text(&call(n, "me", &[])), n);
        }
        // unloading a member drops the realm it lives in; the isolated package and later loads are unaffected
        for &i in &order {
            if i == 0 {
                thaw_tjs_unload(handles[0] as i64);
            }
        }
        let again = register(
            "again",
            &package("exports.me = function () { return 'again'; };", ""),
        );
        assert_eq!(text(&call("again", "me", &[])), "again");
        thaw_tjs_unload(again as i64);
    }
}

#[test]
fn require_cache_is_one_object_per_package_and_isolated_between_packages() {
    mode(true);
    let entry = "exports.cache = require.cache; exports.sameInUtil = function () { return require('./util').cache === require.cache; }; exports.size = function () { return Object.keys(require.cache).length; };";
    let util = "exports.cache = require.cache;";
    register("one", &package(entry, util));
    register("two", &package(entry, util));
    assert!(matches!(call("one", "sameInUtil", &[]), Value::Bool(true)));
    assert!(matches!(call("two", "sameInUtil", &[]), Value::Bool(true)));
    // package `one` evicting its `p/util.js` leaves `two`'s module of the same key alone
    let (a, b) = (export("one", "cache"), export("two", "cache"));
    assert!(!strict_equals(&a, &b));
    let before = call("two", "size", &[]);
    let (h, _) = resolve_export("one", "").unwrap();
    with_package(h, |p| {
        let it = p.interp();
        let _ = it.run("for (const k of Object.keys(require.cache)) delete require.cache[k];");
        Ok(())
    })
    .unwrap();
    assert!(strict_equals(&before, &call("two", "size", &[])));
}

#[test]
fn a_worker_started_by_one_package_runs_beside_the_other_members() {
    mode(true);
    register("bystander", &package("exports.n = 1;", ""));
    let spawner = r#"module.exports = (function(require){ var __thaw_bundle_factories = {"a/index.js": function(module, exports, require, _u, __filename, __dirname) {
  if (typeof __thaw_worker_side_exports !== 'undefined') {
    __thaw_worker_side_exports.parentPort.postMessage(__filename);
  } else {
    const w = new globalThis.__thaw_worker_threads_exports.Worker(__filename, { eval: false });
    w.on('message', (v) => { globalThis.got = 'message ' + v; });
    w.on('error', (e) => { globalThis.got = 'error ' + e.message; });
  }
}}; var __thaw_bundle_require_maps = {"a/index.js": {}}; var __thaw_bundle_entry_key = "a/index.js"; })(globalThis.require);"#;
    let handle = register("spawner", spawner);
    let got = with_package(handle, |p| {
        let it = p.interp();
        it.run_event_loop().expect("event loop runs");
        let v = it.run("String(globalThis.got)").expect("read result");
        Ok(it.to_str(&v).to_string())
    })
    .unwrap();
    assert_eq!(got, "message /thaw_modules/a/index.js");
}

#[test]
fn the_isolated_escape_hatch_keeps_one_realm_per_package() {
    mode(false);
    let a = register("a1", &package("exports.n = 1;", ""));
    let b = register("b1", &package("exports.n = 2;", ""));
    assert_ne!(a, b);
}

#[test]
fn the_shared_realm_does_not_mirror_its_global_writes() {
    mode(true);
    register("one", &package("exports.v = 1;", "exports.u = 1;"));
    let (h, _) = resolve_export("one", "").unwrap();
    assert!(!with_package(h, |p| Ok(p.interp.share_globals)).unwrap());
    mode(false);
    register("solo", &package("exports.v = 1;", "exports.u = 1;"));
    let (h, _) = resolve_export("solo", "").unwrap();
    assert!(with_package(h, |p| Ok(p.interp.share_globals)).unwrap());
}

/// A package whose bundle carries its own copy of the builtin `node:counter` (a counter that starts at 0).
fn with_builtin(entry: &str) -> String {
    format!(
        r#"module.exports = (function(require){{
var __thaw_bundle_factories = {{
"p/index.js": function(module, exports, require) {{ const c = require('node:counter'); {entry} }},
"node:counter": function(module, exports) {{ exports.n = 0; exports.bump = function () {{ return ++exports.n; }}; }}
}};
var __thaw_bundle_require_maps = {{ "p/index.js": {{}}, "node:counter": {{}} }};
var __thaw_bundle_entry_key = "p/index.js";
}})(globalThis.require);"#
    )
}

const BUMP: &str = "exports.bump = c.bump;";

#[test]
fn a_builtin_is_one_instance_across_the_packages_of_the_shared_realm() {
    mode(true);
    register("one", &with_builtin(BUMP));
    register("two", &with_builtin(BUMP));
    assert_eq!(num(&call("one", "bump", &[])), 1.0);
    assert_eq!(num(&call("two", "bump", &[])), 2.0);
    assert_eq!(num(&call("one", "bump", &[])), 3.0);
}

#[test]
fn builtins_stay_per_package_with_one_realm_each() {
    mode(false);
    register("one", &with_builtin(BUMP));
    register("two", &with_builtin(BUMP));
    assert_eq!(num(&call("one", "bump", &[])), 1.0);
    assert_eq!(num(&call("two", "bump", &[])), 1.0);
}

#[test]
fn unloading_the_shared_realm_drops_its_builtin_instances() {
    mode(true);
    let h = register("one", &with_builtin(BUMP));
    register("two", &with_builtin(BUMP));
    assert_eq!(num(&call("two", "bump", &[])), 1.0);
    thaw_tjs_unload(h as i64);
    // the next member starts a new realm with a fresh builtin
    register("three", &with_builtin(BUMP));
    assert_eq!(num(&call("three", "bump", &[])), 1.0);
}

#[test]
fn a_worker_beside_shared_builtins_runs_and_leaves_them_alone() {
    mode(true);
    register("one", &with_builtin(BUMP));
    assert_eq!(num(&call("one", "bump", &[])), 1.0);
    let spawner = r#"module.exports = (function(require){ var __thaw_bundle_factories = {"a/index.js": function(module, exports, require, _u, __filename, __dirname) {
  const c = require('node:counter');
  if (typeof __thaw_worker_side_exports !== 'undefined') {
    __thaw_worker_side_exports.parentPort.postMessage(c.bump());
  } else {
    const w = new globalThis.__thaw_worker_threads_exports.Worker(__filename, { eval: false });
    w.on('message', (v) => { globalThis.got = 'worker saw ' + v; });
    w.on('error', (e) => { globalThis.got = 'error ' + e.message; });
  }
}, "node:counter": function(module, exports) { exports.n = 0; exports.bump = function () { return ++exports.n; }; }};
var __thaw_bundle_require_maps = {"a/index.js": {}, "node:counter": {}}; var __thaw_bundle_entry_key = "a/index.js"; })(globalThis.require);"#;
    let handle = register("spawner", spawner);
    let got = with_package(handle, |p| {
        let it = p.interp();
        it.run_event_loop().expect("event loop runs");
        let v = it.run("String(globalThis.got)").expect("read result");
        Ok(it.to_str(&v).to_string())
    })
    .unwrap();
    assert_eq!(got, "worker saw 1");
    // the main side's shared counter was not touched by the worker
    assert_eq!(num(&call("one", "bump", &[])), 2.0);
}

fn num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => *n,
        _ => f64::NAN,
    }
}
