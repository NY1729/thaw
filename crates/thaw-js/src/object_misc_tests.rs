//! Object.* corner cases: key order, proxy-observable operations, immutable Object.prototype, accessor-to-data
//! conversion, descriptors of `undefined` elements.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.out.join("|")
}

#[test]
fn key_order_puts_indices_first() {
    let s = "var f=function(){};f.a=1;Object.defineProperty(f,'length',{enumerable:true});\
             var w=new String('abc');w[5]='x';class C{static a(){}static [1](){}}\
             console.log(Object.keys(f).join()+';'+Object.getOwnPropertyNames(w).join()+';'+Object.getOwnPropertyNames(C).join());";
    assert_eq!(run(s), "length,a;0,1,2,5,length;1,length,name,prototype,a");
}

#[test]
fn object_prototype_prototype_is_immutable() {
    let s = "var r=[];try{Object.setPrototypeOf(Object.prototype,Object.create(null))}catch(e){r.push(e.name)}\
             r.push(Reflect.setPrototypeOf(Object.prototype,Object.create(null)));\
             r.push(Reflect.setPrototypeOf(Object.prototype,null));console.log(r.join());";
    assert_eq!(run(s), "TypeError,false,true");
}

#[test]
fn object_constructor_ignores_args_for_other_new_target() {
    let s = "class O extends Object{};var a=new O({a:1}),b=Reflect.construct(Object,[{b:2}],O);\
             var o={x:1};console.log(a.a+','+b.b+','+(Object.getPrototypeOf(b)===O.prototype)+','+(new Object(o)===o));";
    assert_eq!(run(s), "undefined,undefined,true,true");
}

#[test]
fn writable_only_descriptor_converts_accessor_to_data() {
    let s = "var o={};Object.defineProperty(o,'b',{get(){return 1},configurable:true});\
             console.log(Reflect.defineProperty(o,'b',{writable:false}),JSON.stringify(Object.getOwnPropertyDescriptor(o,'b')));";
    assert_eq!(
        run(s),
        "true {\"writable\":false,\"enumerable\":false,\"configurable\":true}"
    );
}

#[test]
fn undefined_array_element_has_a_descriptor() {
    let s = "var a=[12];Object.defineProperty(a,'0',{value:undefined});var d=Object.getOwnPropertyDescriptor(a,'0');\
             console.log(d.writable+','+d.enumerable+','+d.configurable+','+('value' in d));";
    assert_eq!(run(s), "true,true,true,true");
}

#[test]
fn descriptor_key_is_coerced_after_to_object_and_object_key_throws() {
    let s = "try{Object.getOwnPropertyDescriptor({1:1},{toString(){return [1]},valueOf(){return [1]}});console.log('no')}\
             catch(e){console.log(e.name)}";
    assert_eq!(run(s), "TypeError");
}

#[test]
fn proxy_observable_orders() {
    let s = "var log='';var t={a:1,b:2};var p=new Proxy(t,{ownKeys(x){log+='|ownKeys';return Object.getOwnPropertyNames(x)},\
             getOwnPropertyDescriptor(x,k){log+='|gopd:'+k;return Object.getOwnPropertyDescriptor(x,k)},get(x,k){log+='|get:'+k;return x[k]}});\
             Object.entries(p);var q=Object.create(Array.prototype);\
             var pp=new Proxy({}, {getPrototypeOf(){return Array.prototype}});\
             console.log(log+'/'+Array.prototype.isPrototypeOf(pp));";
    assert_eq!(run(s), "|ownKeys|gopd:a|get:a|gopd:b|get:b/true");
}
