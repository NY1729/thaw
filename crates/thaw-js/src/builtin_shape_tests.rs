//! Own-property shape of a few builtins: iterator `next` functions, %ThrowTypeError%, `disposed` getters, the base64
//! methods' lengths and %AsyncIteratorPrototype%[Symbol.asyncDispose].
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn map_and_set_iterator_next_and_tag_shape() {
    let src = "var out = [];\
        for (var c of [new Map(), new Set()]) { var P = Object.getPrototypeOf(c[Symbol.iterator]()); var n = P.next;\
          var t = Object.getOwnPropertyDescriptor(P, Symbol.toStringTag);\
          out.push(n.length, n.name, t.writable, t.configurable, Object.keys(Object.getOwnPropertyDescriptors(n)).join('/')); }\
        out.join()";
    assert_eq!(
        run(src),
        "0,next,false,true,length/name,0,next,false,true,length/name"
    );
}

#[test]
fn throw_type_error_is_frozen_and_shared_by_unmapped_arguments() {
    let src = "var T = Object.getOwnPropertyDescriptor(function () { 'use strict'; return arguments; }(), 'callee');\
        function ns(a = 0) { return arguments; }\
        var d = Object.getOwnPropertyDescriptor(ns(), 'callee');\
        var l = Object.getOwnPropertyDescriptor(T.get, 'length'), n = Object.getOwnPropertyDescriptor(T.get, 'name');\
        [Object.isFrozen(T.get), Object.isExtensible(T.get), T.get === T.set, d.get === T.get, d.set === T.get,\
         l.value, l.configurable, n.value === '', n.configurable, Object.getOwnPropertyNames(T.get).join('/')].join()";
    assert_eq!(
        run(src),
        "true,false,true,true,true,0,false,true,false,length/name"
    );
}

#[test]
fn disposed_getters_base64_lengths_and_async_dispose() {
    let src = "var out = [];\
        out.push(Object.getOwnPropertyDescriptor(DisposableStack.prototype, 'disposed').get.name);\
        out.push(Object.getOwnPropertyDescriptor(AsyncDisposableStack.prototype, 'disposed').get.name);\
        out.push(Uint8Array.fromBase64.length, Uint8Array.prototype.setFromBase64.length, Uint8Array.prototype.toBase64.length);\
        var AIP = Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}.prototype));\
        var f = AIP[Symbol.asyncDispose]; var args = -1; var o = Object.create(AIP); o.return = function () { args = arguments.length; return {}; };\
        out.push(f.name, f.length, f.call(o) instanceof Promise, args);\
        out.join()";
    assert_eq!(
        run(src),
        "get disposed,get disposed,1,1,0,[Symbol.asyncDispose],0,true,0"
    );
}
