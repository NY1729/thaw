//! Array.prototype corner cases: holes from shift/pop, concat order and fake typed-array length, join separator
//! errors, includes/indexOf over a Proxy, toString called as a function.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.out.join("|")
}

#[test]
fn shift_and_pop_of_a_hole_give_undefined() {
    let s = "var z=[];z[3]=3;z.length=1;var q=z.shift();var w=[];w.length=1;var p=w.pop();console.log(q,p)";
    assert_eq!(run(s), "undefined undefined");
}

#[test]
fn concat_reads_the_spreadable_flag_once_and_honours_typed_array_length() {
    let s = "var calls=[];var a=[];Object.defineProperty(a,'constructor',{get(){calls.push('c');return Array}});\
             Object.defineProperty(a,Symbol.isConcatSpreadable,{get(){calls.push('s')}});a.concat(1);\
             var t=new Uint8Array(1);Object.defineProperty(t,'length',{value:50});t[Symbol.isConcatSpreadable]=true;\
             console.log(calls.join(),[].concat(t).length)";
    assert_eq!(run(s), "c,s 50");
}

#[test]
fn join_propagates_separator_errors() {
    let s = "try{[1,2].join({toString(){throw 'e'}})}catch(e){console.log(e)}\
             console.log([0,1].join({valueOf(){return '+'},toString(){return {}}}))";
    assert_eq!(run(s), "e|0+1");
}

#[test]
fn includes_over_a_proxy_goes_through_its_traps() {
    let s =
        "var calls=[];var p=new Proxy({},{get(_,k){calls.push(k);return k==='length'?2:k*10}});\
             console.log([].includes.call(p,10),calls.join())";
    assert_eq!(run(s), "true length,0,1");
}

#[test]
fn array_to_string_needs_an_object_this() {
    assert_eq!(
        run("var f=Array.prototype.toString;try{f()}catch(e){console.log(e.name)}"),
        "TypeError"
    );
}
