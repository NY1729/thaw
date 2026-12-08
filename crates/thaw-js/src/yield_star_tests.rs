//! `yield*` in a sync generator hands the inner iterator's result object out as it is and does not read its
//! `value`; a delegate without `throw` is closed, and an error from its `return` replaces the TypeError.
use super::*;

#[test]
fn sync_yield_star_passes_the_inner_result_object_through() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var reads = 0; var res = { done: false, extra: 'x' };\
             Object.defineProperty(res, 'value', { get() { reads++; return 1; } });\
             var inner = { [Symbol.iterator]() { return { next() { return res; } }; } };\
             function* g() { yield* inner; }\
             var i = g(); var first = i.next(); var second = i.next();\
             [first === res, second === res, reads, first.extra].join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "true,true,0,x");
}

#[test]
fn yield_star_without_a_throw_method_closes_the_delegate() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var log = [];\
             var plain = { [Symbol.iterator]() { return { next() { return { done: false, value: 1 }; }, return() { log.push('closed'); return {}; } }; } };\
             function* g(src) { yield* src; }\
             var i = g(plain); i.next(); var r1; try { i.throw(new Error('x')); } catch (e) { r1 = e.name; }\
             var bad = { [Symbol.iterator]() { return { next() { return { done: false }; }, return() { throw new RangeError('from return'); } }; } };\
             var j = g(bad); j.next(); var r2; try { j.throw(new Error('y')); } catch (e) { r2 = e.name; }\
             [r1, log.join(), r2].join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "TypeError,closed,RangeError");
}
