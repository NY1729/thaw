//! `Function.prototype.arguments`/`caller` accessors are the one %ThrowTypeError% of the realm.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn legacy_accessors_share_the_arguments_callee_thrower() {
    let src = "var T = Object.getOwnPropertyDescriptor(function () { 'use strict'; return arguments; }(), 'callee').get;\
        var a = Object.getOwnPropertyDescriptor(Function.prototype, 'arguments'), c = Object.getOwnPropertyDescriptor(Function.prototype, 'caller');\
        var thrown; try { T(); } catch (e) { thrown = e instanceof TypeError; }\
        [a.get === T, a.set === T, c.get === T, c.set === T, thrown, Object.isFrozen(T), T.length, T.name === ''].join()";
    assert_eq!(run(src), "true,true,true,true,true,true,0,true");
}
