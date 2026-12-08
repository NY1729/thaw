//! Lazy builtin function bodies (`lazy_body.rs`): every body a prelude could keep as text parses again to the
//! AST the whole run holds, and a realm built with them behaves like one built without.
use super::*;
use crate::lazy_body::{lazy_body_in, set_verify, verify_lazy_body};
use swc_ecma_visit::{Visit, VisitWith};

struct Collect<'t> {
    text: &'t Rc<str>,
    lazy: usize,
    eager: usize,
}

impl Collect<'_> {
    fn check(&mut self, b: &a::FunctionBody, is_async: bool, is_gen: bool, arrow: bool) {
        match lazy_body_in(self.text, b, is_async, is_gen, arrow) {
            Some(l) => {
                verify_lazy_body(&l, &b.stmts);
                self.lazy += 1;
            }
            None => self.eager += 1,
        }
    }
}

impl Visit for Collect<'_> {
    fn visit_function(&mut self, f: &a::Function) {
        if let Some(b) = &f.body {
            self.check(b, f.is_async, f.is_generator, false);
        }
        f.visit_children_with(self);
    }

    fn visit_arrow_expr(&mut self, f: &a::ArrowExpr) {
        if let a::ArrowFunctionBody::FunctionBody(b) = &*f.body {
            self.check(b, f.is_async, false, true);
        }
        f.visit_children_with(self);
    }
}

fn wrapped(src: &str) -> String {
    format!("(function () {{\n{src}\n}})();")
}

/// Every function of every prelude text whose body would be kept lazy parses again to the identical AST (spans
/// included), nested ones too: a body that fails here would throw on its first call.
#[test]
fn every_lazy_prelude_body_parses_again_to_its_eager_ast() {
    let sources: Vec<(&str, String)> = vec![
        ("builtins", builtins::PRELUDE.to_string()),
        ("extras", extras::EXTRAS.to_string()),
        ("extras-late", extras::EXTRAS_LATE.to_string()),
        ("typed", typed::TYPED_PRELUDE.to_string()),
        ("buffer", buffer::BUFFER_PRELUDE.to_string()),
        ("abort", wrapped(include_str!("web/abort.js"))),
        ("async_hooks", wrapped(include_str!("web/async_hooks.js"))),
        ("blob", wrapped(include_str!("web/blob.js"))),
        ("console", wrapped(include_str!("web/console.js"))),
        ("crypto", wrapped(include_str!("web/crypto.js"))),
        (
            "dom_exception",
            wrapped(include_str!("web/dom_exception.js")),
        ),
        ("event_target", wrapped(include_str!("web/event_target.js"))),
        ("fetch", wrapped(include_str!("web/fetch.js"))),
        ("messaging", wrapped(include_str!("web/messaging.js"))),
        ("napi_proxy", wrapped(include_str!("web/napi_proxy.js"))),
        ("navigator", wrapped(include_str!("web/navigator.js"))),
        ("node_crypto", wrapped(include_str!("web/node_crypto.js"))),
        ("performance", wrapped(include_str!("web/performance.js"))),
        (
            "process_members",
            include_str!("web/process_members.js").to_string(),
        ),
        ("streams", wrapped(include_str!("web/streams.js"))),
        ("temporal", include_str!("web/temporal.js").to_string()),
        (
            "test_mock_timers",
            wrapped(include_str!("web/test_mock_timers.js")),
        ),
        ("text_codec", wrapped(include_str!("web/text_codec.js"))),
        ("wasm", wrapped(include_str!("web/wasm.js"))),
        ("websocket", wrapped(include_str!("web/websocket.js"))),
        (
            "worker_stream",
            wrapped(include_str!("web/worker_stream.js")),
        ),
        (
            "worker_threads",
            wrapped(include_str!("web/worker_threads.js")),
        ),
        ("worker_wire", wrapped(include_str!("web/worker_wire.js"))),
        (
            "webassembly",
            include_str!("web/webassembly.js").to_string(),
        ),
    ];
    let (mut lazy, mut eager) = (0, 0);
    for (name, text) in sources {
        let module = thaw_parser::parse_javascript(&text)
            .unwrap_or_else(|e| panic!("prelude {name} must parse: {e}"));
        let text: Rc<str> = Rc::from(text);
        let mut c = Collect {
            text: &text,
            lazy: 0,
            eager: 0,
        };
        module.visit_with(&mut c);
        lazy += c.lazy;
        eager += c.eager;
    }
    eprintln!("lazy bodies: {lazy}, bodies kept as ASTs: {eager}");
    assert!(lazy > 500, "only {lazy} bodies are lazy");
}

/// A realm built with the verification on compares every lazy body it instantiates with the AST the run holds.
#[test]
fn a_realm_built_with_verification_on_instantiates_every_body_alike() {
    set_verify(true);
    let mut it = Interp::new();
    set_verify(false);
    // running code reaches bodies parsed lazily, nested functions included
    let v = it
        .run(
            "var parts = [new URL('http://a.example/p?q=1').searchParams.get('q'),
                 new TextDecoder().decode(new TextEncoder().encode('é')),
                 Buffer.from('abc').toString('base64'),
                 String(new Headers({ a: 'b' }).get('a')),
                 typeof structuredClone({ a: [1, 2] }).a.length,
                 [3, 1, 2].toSorted().join('')];
             parts.join('|')",
        )
        .unwrap_or_else(|_| panic!("script must run"));
    assert_eq!(it.to_str(&v).to_string(), "1|é|YWJj|b|number|123");
}

#[test]
fn lazy_functions_keep_name_length_source_and_call_behaviour() {
    let mut it = Interp::new();
    let lazy_defs = it
        .fn_cache
        .values()
        .filter(|d| d.body.lazy.is_some() && d.body.ast.get().is_none())
        .count();
    assert!(
        lazy_defs > 500,
        "only {lazy_defs} builtin functions are lazy after the build"
    );
    let v = it
        .run(
            "var f = Promise.prototype.finally, g = Array.prototype.flatMap;
             [f.name, f.length, g.name, g.length, typeof f.toString(),
              [1, 2].flatMap(function (x) { return [x, x]; }).join(),
              Promise.resolve(1).finally(function () {}) instanceof Promise].join('|')",
        )
        .unwrap_or_else(|_| panic!("script must run"));
    assert_eq!(
        it.to_str(&v).to_string(),
        "finally|1|flatMap|1|string|1,1,2,2|true"
    );
}

fn realm(all_ast: bool) -> Interp {
    crate::lazy_body::set_off(all_ast);
    let it = Interp::new();
    crate::lazy_body::set_off(false);
    it
}

fn text(it: &mut Interp, src: &str) -> String {
    let v = it
        .run(src)
        .unwrap_or_else(|_| panic!("script must run: {src}"));
    it.to_str(&v).to_string()
}

/// `Function.prototype.toString`, `name`, `length` and the own function properties of every global and of its
/// prototype read the same whether the realm's builtin bodies are lazy or ASTs.
#[test]
fn to_string_name_and_length_are_the_same_lazy_or_not() {
    let probe = "var out = [];
        function describe(path, f) {
          out.push(path + ':' + f.name + '/' + f.length + '/' + Function.prototype.toString.call(f).length);
        }
        Object.getOwnPropertyNames(globalThis).sort().forEach(function (k) {
          var v; try { v = globalThis[k]; } catch (e) { return; }
          if (typeof v !== 'function') return;
          describe(k, v);
          [v, v.prototype].forEach(function (o) {
            if (!o) return;
            Object.getOwnPropertyNames(o).sort().forEach(function (p) {
              var d = Object.getOwnPropertyDescriptor(o, p);
              if (d && typeof d.value === 'function') describe(k + '.' + p, d.value);
              if (d && typeof d.get === 'function') describe(k + '.get ' + p, d.get);
            });
          });
        });
        out.push(String(function userFn(a, b) { return a + b; }));
        out.join('\\n')";
    let lazy = text(&mut realm(false), probe);
    let ast = text(&mut realm(true), probe);
    eprintln!("functions probed: {}", lazy.lines().count());
    assert!(
        lazy.lines().count() > 300,
        "{} functions probed",
        lazy.lines().count()
    );
    let first = lazy.lines().zip(ast.lines()).find(|(l, a)| l != a);
    assert!(first.is_none(), "first difference (lazy, ast): {first:?}");
    assert_eq!(lazy, ast);
}

/// The stack of an error thrown inside a builtin function (line and column of its frames) is the same.
#[test]
fn error_stacks_from_builtin_functions_are_the_same_lazy_or_not() {
    let probe = "var out = [];
        function trap(f) { try { f(); out.push('no throw'); } catch (e) { out.push(e.name + ': ' + e.message + '\\n' + e.stack); } }
        trap(function () { new URL('not a url'); });
        trap(function () { structuredClone(function () {}); });
        trap(function () { new TextDecoder('no-such-label'); });
        trap(function () { Buffer.alloc(-1); });
        trap(function () { new Headers([['a']]); });
        trap(function () { new Request('http://x', { method: 'nope nope' }); });
        trap(function () { [].reduce(function () {}); });
        trap(function () { new Intl.NumberFormat('en', { style: 'currency' }); });
        trap(function () { Reflect.construct(1); });
        trap(function () { atob('***'); });
        trap(function () { new AbortController().signal.throwIfAborted(); new AbortController().abort(); AbortSignal.abort().throwIfAborted(); });
        out.join('\\n----\\n')";
    let lazy = text(&mut realm(false), probe);
    let ast = text(&mut realm(true), probe);
    assert!(lazy.contains("----"), "{lazy}");
    assert_eq!(lazy, ast);
}
