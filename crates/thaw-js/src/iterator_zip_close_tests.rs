//! Iterator.zip closes the iterables iterator last when flattening an element fails.
use super::*;

#[test]
fn zip_flatten_failure_closes_inner_iterators_before_the_iterables_iterator() {
    let src = "var log=[];var mk=n=>({next(){},return(){log.push(n);throw 1}});\
        var els=[mk('a'),mk('b'),'bad'].values();\
        var its={[Symbol.iterator](){return this},next(){return els.next()},return(){log.push('it');return {}}};\
        try{Iterator.zip(its)}catch(e){}\
        log.join()";
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    assert_eq!(it.to_str(&v).to_string(), "b,a,it");
}
