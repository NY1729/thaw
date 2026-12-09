//! Builtins coerce their arguments with the full ToNumber / ToString: an abrupt ToPrimitive or a Symbol throws.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn global_number_and_uri_functions_propagate_coercion_errors() {
    let src = "var out = []; var S = Symbol('s'); var T = { valueOf() { throw new RangeError('v'); }, toString() { throw new RangeError('t'); } };\
        for (var f of [isNaN, isFinite, escape, unescape, encodeURI, decodeURIComponent, parseInt]) {\
          for (var a of [S, T]) { try { f(a); out.push('no'); } catch (e) { out.push(e.name); } }\
        }\
        out.join()";
    assert_eq!(
        run(src),
        "TypeError,RangeError,TypeError,RangeError,TypeError,RangeError,TypeError,RangeError,\
         TypeError,RangeError,TypeError,RangeError,TypeError,RangeError"
    );
}

#[test]
fn radix_and_symbol_arguments_coerce_strictly() {
    let src = "var out = []; \
        try { 1n.toString(Symbol()); out.push('no'); } catch (e) { out.push(e.name); }\
        try { 1n.toString(1n); out.push('no'); } catch (e) { out.push(e.name); }\
        out.push(parseInt('11', 4294967298), parseInt('11', Infinity)); \
        try { Symbol.keyFor({}); out.push('no'); } catch (e) { out.push(e.name); }\
        try { Symbol.for(Symbol('s')); out.push('no'); } catch (e) { out.push(e.name); }\
        try { Symbol({ toString() { throw new RangeError('x'); } }); } catch (e) { out.push(e.name); }\
        out.join()";
    assert_eq!(
        run(src),
        "TypeError,TypeError,3,11,TypeError,TypeError,RangeError"
    );
}

#[test]
fn error_constructors_stringify_the_message_once() {
    let src = "var out = []; var S = Symbol('s'); var n = 0; var m = { toString() { n++; return 'm'; } };\
        for (var C of [Error, TypeError, AggregateError]) {\
          try { C === AggregateError ? new C([], S) : new C(S); out.push('no'); } catch (e) { out.push(e.name); }\
        }\
        new Error(m); out.push(n);\
        var a = new AggregateError(new Set([1, 2]), 'x', { cause: 7 });\
        out.push(Object.getPrototypeOf(AggregateError) === Error, a.errors.join('+'), a.cause, a.message);\
        out.join()";
    assert_eq!(run(src), "TypeError,TypeError,TypeError,1,true,1+2,7,x");
}
