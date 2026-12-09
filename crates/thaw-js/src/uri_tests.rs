//! encodeURI / decodeURI / escape / unescape work on UTF-16 units: lone surrogates are errors to encode, pairs
//! survive, malformed UTF-8 sequences are errors to decode.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn encode_uri_rejects_lone_surrogates_and_keeps_pairs() {
    let src = "var out = [];\
        for (var s of ['\\ud800', '\\udc00', 'a\\ud800b', '\\udbff\\ud800']) { try { encodeURI(s); out.push('no'); } catch (e) { out.push(e.name); } }\
        out.push(encodeURIComponent('\\ud834\\udf06'), encodeURI('\\u{10401};/'), decodeURIComponent('%F0%9D%8C%86') === '\\ud834\\udf06');\
        out.join()";
    assert_eq!(
        run(src),
        "URIError,URIError,URIError,URIError,%F0%9D%8C%86,%F0%90%90%81;/,true"
    );
}

#[test]
fn decode_uri_rejects_malformed_sequences() {
    let src = "var out = [];\
        for (var s of ['%', '%G0', '%C0%80', '%ED%A0%80', '%F8%80%80%80%80', '%E0%A4', '%80']) { try { decodeURI(s); out.push('no'); } catch (e) { out.push(e.name); } }\
        out.push(decodeURI('%3B%41'), decodeURIComponent('%3B%41'));\
        out.join()";
    assert_eq!(
        run(src),
        "URIError,URIError,URIError,URIError,URIError,URIError,URIError,%3BA,;A"
    );
}

#[test]
fn escape_splits_astral_chars_into_surrogate_units() {
    let src = "[escape('\\u{10401}'), escape('\\ud834\\udf06'), escape('a b\\u00e9\\u0100'), unescape('%uD801%uDC01') === '\\u{10401}', unescape('%u12%zz%41')].join()";
    assert_eq!(
        run(src),
        "%uD801%uDC01,%uD834%uDF06,a%20b%E9%u0100,true,%u12%zzA"
    );
}
