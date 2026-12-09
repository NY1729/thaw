//! Array.prototype search/join methods on typed arrays that resize mid-call; freeze on resizable-backed views.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    it.run(src).expect("script runs");
    it.out.join("|")
}

#[test]
fn search_follows_live_length() {
    let s = "var rab=new ArrayBuffer(16,{maxByteLength:32});var fl=new Uint32Array(rab,0,4),lt=new Uint32Array(rab);\
             for(var i=0;i<4;i++)lt[i]=i>>1;var ix=Array.prototype.indexOf;var a=ix.call(fl,1);rab.resize(12);\
             console.log(a+','+ix.call(fl,1)+','+ix.call(lt,1)+','+Array.prototype.includes.call(lt,1));";
    assert_eq!(run(s), "2,-1,2,true");
}

#[test]
fn join_reads_length_before_separator() {
    let s = "var rab=new ArrayBuffer(16,{maxByteLength:32});var lt=new Uint32Array(rab);\
             console.log(Array.prototype.join.call(lt,{toString(){rab.resize(24);return '.'}}));";
    assert_eq!(run(s), "0.0.0.0");
}

#[test]
fn freeze_resizable_view_throws() {
    let s = "var rab=new ArrayBuffer(0,{maxByteLength:8});\
             try{Object.freeze(new Uint8Array(rab));console.log('no')}catch(e){console.log(e.constructor.name)}";
    assert_eq!(run(s), "TypeError");
}
