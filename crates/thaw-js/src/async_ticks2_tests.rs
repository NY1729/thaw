//! Tick counts of `return expr` in async generators, `yield*` past a `return`-less iterator, `for await` over a
//! sync iterable, AsyncIteratorClose errors, and `await using null`.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).unwrap_or_else(|e| match e {
        Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
        _ => panic!("stray"),
    });
    if let Err(Ctl::Throw(v)) = it.run_jobs() {
        panic!("job threw {} / out {:?}", it.to_str(&v), it.out);
    }
    it.out.join("|")
}

#[test]
fn async_generator_return_expression_takes_one_more_tick_than_bare_return() {
    let src = "async function* a() { return; } async function* b() { return undefined; }\
        Promise.resolve().then(() => console.log('t1')).then(() => console.log('t2'));\
        a().next().then(() => console.log('bare')); b().next().then(() => console.log('expr'));";
    assert_eq!(run(src), "t1|bare|t2|expr");
}

#[test]
fn for_await_over_a_sync_iterable_takes_two_ticks_per_step() {
    let src = "async function f() { for await (var x of [1]) console.log('loop'); console.log('post'); }\
        Promise.resolve().then(() => console.log('t1')).then(() => console.log('t2')).then(() => console.log('t3')).then(() => console.log('t4'));\
        f();";
    assert_eq!(run(src), "t1|t2|loop|t3|t4|post");
}

#[test]
fn async_iterator_close_errors_replace_a_break() {
    let src = "var it = { [Symbol.asyncIterator]() { return { next() { return { done: false }; }, get return() { throw 'inner'; } }; } };\
        (async () => { for await (var x of it) break; })().then(() => console.log('bad'), e => console.log('rejects', e));";
    assert_eq!(run(src), "rejects inner");
}
