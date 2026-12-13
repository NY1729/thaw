//! Guard: every runtime-created Node error built by builtin JS is flagged through `__thaw_node_code`.
//!
//! Builtin runs rewrite the simple form `IDENT.code = 'ERR_X'` (`route_error_codes`). Any other raw
//! `.code = 'ERR_...'` assignment in a thaw-js source must be listed with a reason in `error_code_allowlist.txt`
//! (`path|count|reason`) and converted by hand (`__thaw_node_code(error, 'ERR_X')`) over time.

use std::collections::BTreeMap;
use std::path::Path;

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let source = name.ends_with(".js") || (name.ends_with(".rs") && !name.contains("test"));
        if source {
            out.push(path);
        }
    }
}

/// Raw `.code = 'ERR_...'` / `.code = "ERR_..."` assignments left in `text` (not `==`).
fn raw_assignments(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut count = 0;
    let mut from = 0;
    while let Some(found) = text[from..].find(".code") {
        let mut at = from + found + ".code".len();
        from = at;
        while bytes.get(at).is_some_and(|b| *b == b' ' || *b == b'\t') {
            at += 1;
        }
        if bytes.get(at) != Some(&b'=') || bytes.get(at + 1) == Some(&b'=') {
            continue;
        }
        at += 1;
        while bytes.get(at).is_some_and(|b| *b == b' ' || *b == b'\t') {
            at += 1;
        }
        if matches!(bytes.get(at), Some(b'\'' | b'"')) && text[at + 1..].starts_with("ERR_") {
            count += 1;
        }
    }
    count
}

#[test]
fn raw_error_code_assignments_are_only_the_allowlisted_ones() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let mut actual = BTreeMap::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        let routed =
            thaw_node_builtins::route_error_codes(&text, crate::call_frames::NODE_CODE_HELPER);
        let count = raw_assignments(routed.as_deref().unwrap_or(&text));
        if count > 0 {
            let relative = path
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            actual.insert(relative, count);
        }
    }
    let mut allowed = BTreeMap::new();
    for line in include_str!("error_code_allowlist.txt").lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(3, '|');
        let path = parts.next().unwrap().trim().to_string();
        let count: usize = parts.next().unwrap().trim().parse().unwrap();
        assert!(
            !parts.next().unwrap_or("").trim().is_empty(),
            "{path}: an allowlist entry needs a reason"
        );
        allowed.insert(path, count);
    }
    assert_eq!(
        actual, allowed,
        "raw `.code = 'ERR_...'` sites differ from error_code_allowlist.txt"
    );
}

/// A builtin-created error carries the hidden flag `String(error)` uses on the AOT side; a user error with the same
/// code does not (Node prints `RangeError [ERR_ENCODING_NOT_SUPPORTED]: ...` for the first, `Error: x` for the second).
#[test]
fn builtin_js_errors_are_flagged_and_user_errors_are_not() {
    let mut it = crate::Interp::new();
    let program = r#"
        var flagged = function (e) { return e['\u0000node'] === '1'; };
        var out = [];
        try { new TextDecoder('bogus'); } catch (e) { out.push(e.name + ' ' + e.code + ' ' + flagged(e)); }
        var user = new Error('x'); user.code = 'ERR_FOO';
        out.push(user.code + ' ' + flagged(user));
        console.log(out.join('|'));
    "#;
    it.run(program).ok();
    assert_eq!(
        it.out,
        vec!["RangeError ERR_ENCODING_NOT_SUPPORTED true|ERR_FOO false".to_string()]
    );
}

#[test]
fn simple_error_code_assignments_are_routed_through_the_helper() {
    let routed = thaw_node_builtins::route_error_codes(
        "var e = new Error('x'); e.code = 'ERR_A'; f(e.code=\"ERR_B\", a.b.code = 'ERR_C', e.code == 'ERR_D', e.code = x);",
        crate::call_frames::NODE_CODE_HELPER,
    )
    .unwrap();
    assert!(routed.contains("__thaw_node_code(e, 'ERR_A')"), "{routed}");
    assert!(
        routed.contains("__thaw_node_code(e, \"ERR_B\")"),
        "{routed}"
    );
    assert!(routed.contains("a.b.code = 'ERR_C'"), "{routed}");
    assert!(
        routed.contains("e.code == 'ERR_D'") && routed.contains("e.code = x"),
        "{routed}"
    );
}
