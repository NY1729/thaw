//! `RegExp.prototype.compile` and `@@split` against a matcher recompiled mid-call (Annex B).
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn split_fixes_the_splitter_before_the_limit_is_coerced() {
    let src = "var re = /a/; var lim = { valueOf() { re.compile('b'); return -1; } };\
        JSON.stringify(re[Symbol.split]('abba', lim))";
    assert_eq!(run(src), "[\"\",\"bb\",\"\"]");
}

#[test]
fn split_constructs_the_splitter_after_the_match_getter_ran() {
    let src =
        "var re = /a/; Object.defineProperty(re, Symbol.match, { get() { re.compile('b'); } });\
        JSON.stringify(re[Symbol.split]('abba'))";
    assert_eq!(run(src), "[\"a\",\"\",\"a\"]");
}

#[test]
fn compile_updates_then_throws_on_read_only_last_index() {
    let src = "var re = /initial/; Object.defineProperty(re, 'lastIndex', { value: 45, writable: false });\
        var t; try { re.compile(/updated/gi); } catch (e) { t = e instanceof TypeError; }\
        [t, re.toString(), re.lastIndex].join()";
    assert_eq!(run(src), "true,/updated/gi,45");
}
