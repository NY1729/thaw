//! The one rewrite that marks runtime-created Node errors, shared by the registry's builtin assembly and thaw-js's
//! builtin runs.

/// Rewrites the strictly simple form `IDENT.code = 'ERR_X'` (also `"ERR_X"`, spaces optional) into
/// `callee(IDENT, 'ERR_X')`, so every runtime-created Node error is flagged (`String(error)` then prints Node's
/// `Name [ERR_X]: message`). A computed or member-chain target (`a.b.code = ...`, `a[0].code = ...`) and a non-literal
/// code are left alone: they are the hand-converted sites listed in the callers' allowlists. `None` when nothing
/// matched.
pub fn route_error_codes(source: &str, callee: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let is_ident = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$';
    let mut out = String::new();
    let (mut last, mut from) = (0, 0);
    while let Some(found) = source[from..].find(".code") {
        let dot = from + found;
        from = dot + ".code".len();
        let mut start = dot;
        while start > 0 && is_ident(bytes[start - 1]) {
            start -= 1;
        }
        if start == dot || bytes[start].is_ascii_digit() || (start > 0 && bytes[start - 1] == b'.')
        {
            continue;
        }
        let skip_blanks = |mut at: usize| {
            while at < bytes.len() && (bytes[at] == b' ' || bytes[at] == b'\t') {
                at += 1;
            }
            at
        };
        let mut cursor = skip_blanks(from);
        if bytes.get(cursor) != Some(&b'=') || bytes.get(cursor + 1) == Some(&b'=') {
            continue;
        }
        cursor = skip_blanks(cursor + 1);
        let Some(&quote) = bytes
            .get(cursor)
            .filter(|quote| matches!(**quote, b'\'' | b'"'))
        else {
            continue;
        };
        let literal_start = cursor;
        cursor += 1;
        if !source[cursor..].starts_with("ERR_") {
            continue;
        }
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_uppercase()
                || bytes[cursor].is_ascii_digit()
                || bytes[cursor] == b'_')
        {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&quote) {
            continue;
        }
        cursor += 1;
        out.push_str(&source[last..start]);
        out.push_str(&format!(
            "{callee}({}, {})",
            &source[start..dot],
            &source[literal_start..cursor]
        ));
        last = cursor;
        from = cursor;
    }
    if last == 0 {
        return None;
    }
    out.push_str(&source[last..]);
    Some(out)
}
