//! Async generator receivers and `return` settling, PromiseResolve reading `constructor`, `Promise()` without `new`,
//! an own `Symbol.iterator` on an array, and for-await closing a sync iterator whose value rejects.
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
    let mut out = it.out.clone();
    out.sort();
    out.join("|")
}

#[test]
fn async_generator_methods_reject_a_bad_receiver_and_await_return_values() {
    let src = "async function* ag() { yield 1; } function* sg() {}\
        var AGP = Object.getPrototypeOf(ag).prototype;\
        for (var r of [undefined, 1, sg(), {}]) AGP.next.call(r).then(() => console.log('bad'), e => console.log('rejects', e.name));\
        var broken = Promise.resolve(42); Object.defineProperty(broken, 'constructor', { get() { throw new RangeError('broken'); } });\
        ag().return(broken).then(() => console.log('bad2'), e => console.log('broken', e.name));\
        var g = ag(); var resolve; var p = new Promise(r => { resolve = r; });\
        g.return(p).then(r => console.log('unwrapped', r.value, r.done)); resolve('v');";
    assert_eq!(
        run(src),
        "broken RangeError|rejects TypeError|rejects TypeError|rejects TypeError|rejects TypeError|unwrapped v true"
    );
}

#[test]
fn promise_needs_new_and_a_non_symbol_receiver() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var out = [];\
             try { Promise(function () {}); out.push('no'); } catch (e) { out.push(e.name); }\
             try { Promise.resolve.call(Symbol(), 1); out.push('no'); } catch (e) { out.push(e.name); }\
             out.push(new Promise(function () {}) instanceof Promise); out.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "TypeError,TypeError,true");
}

#[test]
fn own_symbol_iterator_on_an_array_is_honoured() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "var out = []; var poison = []; Object.defineProperty(poison, Symbol.iterator, { get() { throw new RangeError('p'); } });\
             try { for (var x of poison); out.push('no'); } catch (e) { out.push(e.name); }\
             try { [...poison]; out.push('no'); } catch (e) { out.push(e.name); }\
             var a = [1, 2]; a[Symbol.iterator] = function* () { yield 9; };\
             for (var y of a) out.push(y); out.push([...a].join()); out.join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "RangeError,RangeError,9,9");
}

#[test]
fn for_await_closes_a_sync_iterator_whose_value_rejects() {
    let src = "var closed = 0; var it = { [Symbol.iterator]() { return { next() { return { value: Promise.reject('r'), done: false }; }, return() { closed++; return {}; } }; } };\
        (async () => { try { for await (var x of it); } catch (e) { console.log('caught', e, closed); } })();";
    assert_eq!(run(src), "caught r 1");
}
