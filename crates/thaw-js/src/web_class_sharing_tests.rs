//! The fetch / streams / URL classes are one set per process, as in Node: an instance made by one package realm is
//! an instance of the class every other package realm sees (shared_globals.rs `WEB_CLASSES`). Before, each realm
//! built its own `Headers`, so `headers instanceof Headers` failed across packages (`@hono/node-server` dropped every
//! header of a Hono response). Realms are made with `load_named`, as the registry does.

use crate::host::{register_test_package, with_package, Package};

fn bundle(body: &str) -> String {
    format!(
        r#"module.exports = (function(require){{ var __thaw_bundle_factories = {{"a/index.js": function(module, exports, require) {{ {body} }}}}; var __thaw_bundle_require_maps = {{"a/index.js": {{}}}}; var __thaw_bundle_entry_key = "a/index.js"; }})(globalThis.require);"#
    )
}

fn load(body: &str) -> usize {
    register_test_package(Package::load_named("a", &bundle(body), 0).expect("bundle loads"))
}

fn js(handle: usize, src: &str) -> String {
    with_package(handle, |p| {
        let it = p.interp();
        let v = it
            .run(src)
            .unwrap_or_else(|e| panic!("script failed: {src}: {e:?}"));
        Ok(it.to_str(&v).to_string())
    })
    .expect("package call")
}

#[test]
fn headers_made_in_one_package_realm_are_instances_in_another() {
    let a = load("globalThis.made = new Headers({ 'x-a': '1' }); globalThis.url = new URL('http://h/p?q=1');");
    let b = load("");
    assert_eq!(js(b, "String(made instanceof Headers)"), "true");
    assert_eq!(js(b, "String(Headers === made.constructor)"), "true");
    assert_eq!(js(b, "String(url instanceof URL)"), "true");
    // what a consumer in the other realm does with it: iterate, copy, hand it to Response
    assert_eq!(js(b, "JSON.stringify([...made])"), r#"[["x-a","1"]]"#);
    assert_eq!(
        js(b, "new Response('t', { headers: made }).headers.get('x-a')"),
        "1"
    );
    assert_eq!(js(a, "String(globalThis.Headers === Headers)"), "true");
}

#[test]
fn response_request_and_streams_are_shared_by_every_package_realm() {
    let _a = load(
        "globalThis.res = new Response('body', { status: 201 }); globalThis.req = new Request('http://h/'); globalThis.rs = new ReadableStream({ start(c) { c.enqueue(1); c.close(); } });",
    );
    let b = load("");
    assert_eq!(js(b, "String(res instanceof Response) + String(req instanceof Request) + String(rs instanceof ReadableStream)"), "truetruetrue");
    assert_eq!(js(b, "String(res.status)"), "201");
    assert_eq!(js(b, "String(fetch === globalThis.fetch)"), "true");
}
