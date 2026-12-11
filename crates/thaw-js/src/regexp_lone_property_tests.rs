//! `\p{..}` property escapes see a lone surrogate as itself, and still see real code points.
use super::*;

#[test]
fn property_escapes_distinguish_lone_surrogates_from_plane_16() {
    let src = "[\
        /^\\p{Cs}$/u.test('\\uDC00'), /^\\P{Cs}$/u.test('\\uDC00'),\
        /^\\p{Co}$/u.test('\\uDC00'), /^\\p{Co}$/u.test('\\u{10FFFD}'),\
        /^\\p{Cs}$/u.test('\\u{10FFFD}'), /^\\P{Co}$/u.test('\\uD800'),\
        /^\\p{Cn}$/u.test('\\u{10FFFE}'), /x\\p{Cs}/u.exec('ax\\uDC00').index\
    ].join()";
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    assert_eq!(
        it.to_str(&v).to_string(),
        "true,false,false,true,false,true,true,1"
    );
}
