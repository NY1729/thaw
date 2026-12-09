//! Lone surrogates in `eval`ed source: identity escapes, regexp literal `source`, template `raw`.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn lone_surrogates_survive_eval_in_strings_regexps_and_templates() {
    let src = "var L = String.fromCharCode(0xD800), out = [];\
        out.push(eval('\"\\\\' + L + '\"') === L, eval('\"x' + L + '\"') === 'x' + L);\
        out.push(eval('/\\\\' + L + '/').source === '\\\\' + L, eval('/a' + L + '/').source === 'a' + L, eval('/\\\\uD800/').source === '\\\\uD800');\
        out.push(eval('/\\\\' + L + '/').test(L), eval('/\\\\\\\\' + L + '/').source === '\\\\\\\\' + L);\
        out.push(eval('(s => s.raw[0])`\\\\' + L + '`') === '\\\\' + L);\
        out.join()";
    assert_eq!(run(src), "true,true,true,true,true,true,true,true");
}
