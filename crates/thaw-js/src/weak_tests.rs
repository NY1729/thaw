//! Weak collections (`weak.rs`): entries live in the key, are invisible to reflection, work on frozen keys,
//! and die with the key (an ephemeron cycle included).
use super::*;
use crate::gc::force_enabled;

fn run(it: &mut Interp, src: &str) -> Value {
    match it.run(src) {
        Ok(v) => v,
        Err(Ctl::Throw(v)) => {
            let m = it.get(&v, "message").unwrap_or(Value::Undefined);
            panic!("script threw {}: {src}", it.to_str(&m))
        }
        Err(_) => panic!("stray completion: {src}"),
    }
}

fn truthy(it: &mut Interp, src: &str) {
    let v = run(it, src);
    assert!(matches!(v, Value::Bool(true)), "{src}");
}

#[test]
fn weak_frozen_and_exotic_keys_and_invisibility() {
    let mut it = Interp::new();
    truthy(
        &mut it,
        "var wm=new WeakMap(), ws=new WeakSet(); var k=Object.freeze({a:1}), f=function(){}, a=[1], d=new Date(0), s=Symbol('s'),
         p=new Proxy({}, {}); var ne=Object.preventExtensions({});
         [k,f,a,d,s,p,ne].forEach(function(x,i){ wm.set(x,i); ws.add(x); });
         var ok=[k,f,a,d,s,p,ne].every(function(x,i){ return wm.get(x)===i && wm.has(x) && ws.has(x); });
         ok && Reflect.ownKeys(k).join()==='a' && Object.getOwnPropertyNames(a).join()==='0,length'
           && JSON.stringify(k)==='{\"a\":1}' && Object.keys(f).length===0 && Object.getOwnPropertySymbols(k).length===0
           && wm.delete(k) && !wm.has(k) && wm.get(k)===undefined && !wm.delete(k)",
    );
    truthy(
        &mut it,
        "var wm2=new WeakMap(); var o={}; wm2.set(o,1); var n=0; for (var x in o) n++; n===0 && Object.getOwnPropertyDescriptors(o) && Object.keys(Object.getOwnPropertyDescriptors(o)).length===0 && Object.entries({...o}).length===0",
    );
    truthy(
        &mut it,
        "var bad=0; try{ new WeakMap().set(1,1) }catch(e){bad++} try{ new WeakSet().add(Symbol.for('x')) }catch(e){bad++} bad===2",
    );
}

#[test]
fn weak_ephemeron_cycle_and_weakref_are_collected() {
    force_enabled();
    // an automatic (stress) collection between the steps would legitimately free the targets early
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(
        &mut it,
        "var wm=new WeakMap(); var refs=[]; (function(){ for(var i=0;i<50;i++){ var k={}; wm.set(k,{back:k}); refs.push(new WeakRef(k)); } })();",
    );
    // a WeakRef keeps its target until the next collection (KeepDuringJob)
    truthy(
        &mut it,
        "refs.every(function(r){ return r.deref()!==undefined })",
    );
    it.collect_cycles();
    truthy(
        &mut it,
        "refs.every(function(r){ return r.deref()===undefined })",
    );
    // a live key keeps its value
    truthy(
        &mut it,
        "var keep={}; wm.set(keep,{v:7}); keep.me=keep; true",
    );
    it.collect_cycles();
    truthy(&mut it, "wm.get(keep).v===7");
}

#[test]
fn weak_entries_of_a_dropped_map_are_pruned() {
    let mut it = Interp::new();
    truthy(
        &mut it,
        "var k={}; for(var i=0;i<100;i++){ var m=new WeakMap(); m.set(k,{}); } var last=new WeakMap(); last.set(k,1); last.get(k)===1",
    );
}

#[test]
fn bound_function_cycles_are_collected() {
    force_enabled();
    crate::gc::no_auto();
    let mut it = Interp::new();
    run(
        &mut it,
        "var refs=[]; (function(){ for(var i=0;i<50;i++){ var o={n:i}; o.f=function(a){ return this.n+a }.bind(o,1); refs.push(new WeakRef(o)); } })();",
    );
    it.collect_cycles();
    truthy(
        &mut it,
        "refs.every(function(r){ return r.deref()===undefined })",
    );
    truthy(
        &mut it,
        "var live={n:2}; live.f=function(a,b){ return this.n+a+b }.bind(live,3); live.f(4)===9 && new (function P(x){this.x=x}.bind(null,5))().x===5",
    );
    it.collect_cycles();
    truthy(&mut it, "live.f(1)===6");
}
