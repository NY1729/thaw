//! `for-in` over a proxy (and so over a module namespace, which is one): a throwing trap propagates.
use super::*;

#[test]
fn for_in_over_a_proxy_propagates_a_throwing_descriptor_trap() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var p = new Proxy({ a: 1 }, { getOwnPropertyDescriptor() { throw new RangeError('gopd'); } });\
             var r; try { for (var k in p) { } r = 'no'; } catch (e) { r = e.name; }\
             var q = new Proxy({ a: 1, b: 2 }, {}); var ks = []; for (var k in q) ks.push(k); r + ',' + ks.join('')",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "RangeError,ab");
}
