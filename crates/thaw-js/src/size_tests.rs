//! Pins `size_of` of the hot types, so a later layout change (item 4 of the perf plan) is deliberate:
//! a shrink makes the matching assertion fail and the new size is written here in the same PR.
//! Run: `cargo test -p thaw-js --lib size_tests -- --nocapture` prints the table.
use super::*;
use std::mem::size_of;

#[test]
fn hot_type_sizes_are_pinned() {
    let table: [(&str, usize, usize); 8] = [
        ("Value", size_of::<Value>(), VALUE),
        ("Slot", size_of::<Slot>(), SLOT),
        ("Prop", size_of::<Prop>(), PROP),
        ("Kind", size_of::<Kind>(), KIND),
        ("ObjData", size_of::<ObjData>(), OBJDATA),
        ("Scope", size_of::<Scope>(), SCOPE),
        ("Binding", size_of::<Binding>(), BINDING),
        ("FuncDef", size_of::<FuncDef>(), FUNCDEF),
    ];
    let mut bad = Vec::new();
    for (n, got, want) in table {
        println!("size_of::<{n}>() = {got}");
        if got != want {
            bad.push(format!("{n}: {got} (pinned {want})"));
        }
    }
    assert!(bad.is_empty(), "layout changed, update the pins: {bad:?}");
}

// Value 24 -> 16 (thin `JsStr`), Scope 128 -> 120, Binding 32 -> 24, FuncDef 232 -> 224. Slot stays 24 (its
// `Accessor` and `LazyProto` variants carry 16 bytes), so Prop, Kind and ObjData did not move.
const VALUE: usize = 16;
const SLOT: usize = 24;
const PROP: usize = 48;
const KIND: usize = 32; // was 80: Map, Set, Promise, Typed and ArgMap payloads are boxed
const OBJDATA: usize = 144; // was 216: the Kind above, and the boxed property key index
const SCOPE: usize = 120;
const BINDING: usize = 24;
// 224 on main, plus the 8 bytes of `BodyCell`'s boxed lazy part
const FUNCDEF: usize = 232;
