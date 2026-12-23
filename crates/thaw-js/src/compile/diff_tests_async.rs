//! Differential tests of compiled async functions: the body runs on the call's coroutine, so `await` is an
//! ordinary call from compiled code. `off` is the reference.

use super::*;
use crate::Interp;

fn run_mode(src: &str, mode: CompileMode) -> (Vec<String>, bool, Interp) {
    let mut it = Interp::with_compile_mode(mode);
    it.compile_after = 1;
    let ok = it.run_sloppy(src).is_ok() && it.run_event_loop().is_ok();
    (it.out.clone(), ok, it)
}

fn same(src: &str, min_compiled: u64) -> Vec<String> {
    let (want, ok_want, _) = run_mode(src, CompileMode::Off);
    for mode in [CompileMode::On, CompileMode::Check] {
        let (got, ok, it) = run_mode(src, mode);
        assert_eq!(ok, ok_want, "{mode:?}: {src}");
        assert_eq!(got, want, "{mode:?}: {src}");
        if mode == CompileMode::On {
            assert!(
                it.cstats.compiled() >= min_compiled,
                "compiled {}: {src}",
                it.cstats.compiled()
            );
        }
    }
    want
}

#[test]
fn awaits_in_loops_and_interleaved_calls() {
    let out = same(
        r#"
        const sleep = (v) => new Promise((r) => r(v));
        async function work(tag, n) {
          let s = 0;
          for (let i = 0; i < n; i++) { s += await sleep(i); if (i % 2) await null; }
          console.log(tag, s, arguments.length);
          return s * 2;
        }
        async function main() {
          const r = await Promise.all([work('a', 4, 1), work('b', 3), work('c', 5)]);
          console.log(r.join());
        }
        main();
        "#,
        2,
    );
    assert!(out.len() >= 4, "{out:?}");
}

#[test]
fn rejections_try_catch_finally() {
    same(
        r#"
        async function bad(x) { if (x) throw new Error('boom' + x); return await Promise.reject(new Error('rej')); }
        async function f(x) {
          try { return await bad(x); } catch (e) { console.log('caught', e.message); return 'c' + x; } finally { console.log('fin', x); }
        }
        async function g(a = (() => { throw new Error('param'); })()) { return a; }
        async function main() {
          console.log(await f(0), await f(1));
          await g().catch((e) => console.log('g', e.message));
          const o = { async m(y) { return (await y) + this.k; }, k: 10 };
          console.log(await o.m(Promise.resolve(5)));
          console.log(await (async () => 7)());
        }
        main().then(() => console.log('done'));
        "#,
        2,
    );
}

#[test]
fn sloppy_this_is_boxed_for_every_primitive_including_symbols() {
    same(
        r#"
        function who() { return typeof this + ':' + (this === globalThis); }
        function sym() { return typeof this + ':' + this.constructor.name; }
        for (var i = 0; i < 3; i++) {
          console.log(who.call('s'), who.call(1), who.call(true), who.call(1n), who.call(undefined), who.call(null));
          console.log(sym.call(Symbol('q')));
        }
        (async function () { console.log(sym.call(Symbol('a')), await 1); }).call(Symbol('b'));
        "#,
        1,
    );
}

#[test]
fn captured_block_bindings_across_await() {
    let src = r#"
        async function f() {
            var fs = [];
            for (let i = 0; i < 3; i++) { await null; fs.push(() => i) }
            for (const x of [3, 4]) { const y = await x; fs.push(async () => y + x) }
            return Promise.all(fs.map(g => g()));
        }
        f().then(v => console.log('' + v));
        f().then(v => console.log('' + v));
    "#;
    assert_eq!(same(src, 1), ["0,1,2,6,8", "0,1,2,6,8"]);
    let (_, _, it) = run_mode(src, CompileMode::On);
    assert_eq!(it.cstats.rejected(FallbackReason::InnerFunction), 0);
}
