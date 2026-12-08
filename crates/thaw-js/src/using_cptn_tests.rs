//! Completion values of blocks holding `using` declarations: the lowering's try/finally adds no value of its own.
use super::*;

#[test]
fn using_declaration_leaves_the_completion_value_alone() {
    let mut it = Interp::new();
    let v = it
        .run_sloppy(
            "[eval('{using a = null;}'), eval('4; {using b = null;}'), eval('6; {using c = null, d = null;}'), \
             eval('{using e = null; 7}'), eval('1; {using f = null; try { 2 } finally { }}')].join()",
        )
        .expect("runs");
    assert_eq!(it.to_str(&v).to_string(), ",4,6,7,2");
}
