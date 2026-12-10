//! One-off spec corners: Function() argument coercion, String substr, String object indices, iterator receivers,
//! toExponential(-0), SuppressedError and WeakRef own keys.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.out.join("|")
}

#[test]
fn function_constructor_propagates_argument_coercion_errors() {
    let s = "try{new Function({toString(){throw 1}},{toString(){throw 'body'}})}catch(e){console.log(e)}\
             try{new Function({toString(){throw 7}})}catch(e){console.log(e)}";
    assert_eq!(run(s), "1|7");
}

#[test]
fn substr_truncates_before_counting_from_the_end() {
    assert_eq!(
        run("console.log('abc'.substr(-1.1),'ab'.substr(-0.5,1),'abc'.substr(1,1.9))"),
        "c a b"
    );
}

#[test]
fn string_object_indices_are_fixed_and_enumerable() {
    let s = "var s=new String('str');var r=[s.propertyIsEnumerable('0')];\
             try{Object.defineProperty(s,'0',{value:'x'})}catch(e){r.push(e.name)}\
             r.push(Reflect.defineProperty(s,'0',{value:'s'}));console.log(r.join())";
    assert_eq!(run(s), "true,TypeError,true");
}

#[test]
fn iterator_next_needs_an_own_slot() {
    let s = "var r=[];for(var it of [[][Symbol.iterator](),''[Symbol.iterator]()]){try{Object.create(it).next();r.push('no')}catch(e){r.push(e.name)}}console.log(r.join())";
    assert_eq!(run(s), "TypeError,TypeError");
}

#[test]
fn iterator_prototype_iterator_returns_primitive_this() {
    let s = "var P=Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));var g=P[Symbol.iterator];console.log(typeof g.call(4),typeof g.call(Symbol()))";
    assert_eq!(run(s), "number symbol");
}

#[test]
fn misc_own_keys_and_exponential() {
    let s = "var k=Object.getOwnPropertyNames(new SuppressedError({},{},'m'));\
             console.log(k.indexOf('error')-k.indexOf('message'),(-0).toExponential(1),Object.getOwnPropertyNames(new WeakRef({})).length)";
    assert_eq!(run(s), "1 0.0e+0 0");
}
