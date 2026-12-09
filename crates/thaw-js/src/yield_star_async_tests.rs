//! `yield*` of a sync iterator inside an async generator (AsyncFromSyncIterator): the values are awaited, and a
//! rejected one closes the sync iterator and throws into the generator.
use super::*;

#[test]
fn async_generator_yield_star_of_a_sync_iterator_awaits_values_and_closes_on_rejection() {
    let mut it = Interp::new();
    it.run(
        "var err = new Error('boom'), closed = 0;\
         var rejecting = { [Symbol.iterator]() { return { next() { return { done: false, value: Promise.reject(err) }; }, return() { closed++; return {}; } }; } };\
         async function* g() { yield* rejecting; }\
         var i = g();\
         i.next().then(() => console.log('resolved'), e => { console.log('rejected', e === err, closed); return i.next(); }).then(r => console.log('after', r.done, r.value));\
         async function* h() { var r = yield* [Promise.resolve(1), 2]; return r; }\
         (async () => { var out = []; for await (var v of h()) out.push(v); console.log('values', out.join()); })();",
    )
    .unwrap_or_else(|e| match e {
        Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
        _ => panic!("stray"),
    });
    if let Err(Ctl::Throw(v)) = it.run_jobs() {
        panic!("job threw {} / out {:?}", it.to_str(&v), it.out);
    }
    let mut out = it.out.clone();
    out.sort();
    assert_eq!(
        out.join("|"),
        "after true undefined|rejected true 1|values 1,2"
    );
}
