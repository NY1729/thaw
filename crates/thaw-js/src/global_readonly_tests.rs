//! `undefined`/`NaN`/`Infinity` are read-only global properties, and a NativeError prototype is an ordinary object.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn sloppy_writes_to_read_only_globals_are_dropped_strict_ones_throw() {
    let src = "undefined = 5; NaN = 'x'; var Infinity = 1; var out = [typeof undefined, NaN !== NaN, Infinity];\
        try { (function () { 'use strict'; undefined = 1; })(); out.push('no'); } catch (e) { out.push(e.name); }\
        const k = 1; try { k = 2; } catch (e) { out.push(e.message); }\
        out.join()";
    assert_eq!(
        run(src),
        "undefined,true,Infinity,TypeError,Assignment to constant variable."
    );
}

#[test]
fn native_error_prototypes_are_ordinary_objects() {
    let src = "var t = Object.prototype.toString;\
        [t.call(TypeError.prototype), t.call(RangeError.prototype), t.call(Error.prototype), t.call(new TypeError()), t.call(Object.create(TypeError.prototype))].join()";
    assert_eq!(
        run(src),
        "[object Object],[object Object],[object Object],[object Error],[object Error]"
    );
}
