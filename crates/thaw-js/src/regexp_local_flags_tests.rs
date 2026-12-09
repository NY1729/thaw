//! `(?i:)` / `(?-i:)` modifiers reach `\b`, backreferences and `\p{..}`; `\p{..}` honours `i`; `Script=Unknown`.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn modifiers_change_backreferences_and_word_boundaries() {
    let src = "[/(a)(?i:\\1)/.test('aA'), /(a)(?-i:\\1)/i.test('aA'), /(a)\\1/i.test('aA'),\
        /(?i:\\b)/u.test('\\u017f'), /\\b(?-i:)/iu.test('\\u017f'), /(?-i:\\B)/iu.test('\\u017f')].join()";
    assert_eq!(run(src), "true,false,true,true,true,true");
}

#[test]
fn property_escapes_canonicalize_under_ignore_case() {
    let src = "[/\\p{Lu}/iu.test('a'), /\\P{Lu}/iu.test('A'), /(?i:\\p{Lu})/u.test('a'), /(?i:\\P{Lu})/u.test('A'),\
        /\\p{Lu}/u.test('a'), /\\P{Lu}/u.test('A')].join()";
    assert_eq!(run(src), "true,true,true,true,false,false");
}

#[test]
fn script_unknown_is_the_complement_of_every_script() {
    let src = "[/\\p{Script=Unknown}/u.test('\\u0378'), /\\p{sc=Zzzz}/u.test('a'), /\\p{Script_Extensions=Unknown}/u.test('\\u0378'),\
        /\\p{scx=Zzzz}/u.test('a')].join()";
    assert_eq!(run(src), "true,false,true,false");
}
