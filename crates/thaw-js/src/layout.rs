//! Native layout matching, shared with thaw-v8 (which includes this file by path).

/// The prefix of a class identity name (the chain of class names follows it).
const CLASS_IDENTITY_MARKER: &[u8] = b"__thaw_class_identity_\x1e";

/// Splits a layout into its fields: each field is two `<bytes>:<hex>` pairs, kept as their source text.
/// `None` for a malformed layout.
fn layout_fields(layout: &str) -> Option<Vec<&str>> {
    let bytes = layout.as_bytes();
    let mut fields = Vec::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let start = cursor;
        for _ in 0..2 {
            let colon = cursor + bytes.get(cursor..)?.iter().position(|&b| b == b':')?;
            let len: usize = layout.get(cursor..colon)?.parse().ok()?;
            cursor = colon.checked_add(1 + len.checked_mul(2)?)?;
            if cursor > bytes.len() {
                return None;
            }
        }
        fields.push(layout.get(start..cursor)?);
    }
    Some(fields)
}

/// The name a field segment carries: the hex bytes of its first pair.
fn segment_name(segment: &str) -> Option<Vec<u8>> {
    let colon = segment.find(':')?;
    let len: usize = segment.get(..colon)?.parse().ok()?;
    (0..len)
        .map(|index| {
            let at = colon + 1 + index * 2;
            u8::from_str_radix(segment.get(at..at + 2)?, 16).ok()
        })
        .collect()
}

/// A field of the actual layout satisfies a wanted one when they are equal, or when both are class
/// identities and the actual chain ends with `\u{1f}` + the wanted chain (a subclass satisfies its base).
fn segment_matches(have: &str, want: &str) -> bool {
    if have == want {
        return true;
    }
    let (Some(want_name), Some(have_name)) = (segment_name(want), segment_name(have)) else {
        return false;
    };
    let (Some(want_chain), Some(have_chain)) = (
        want_name.strip_prefix(CLASS_IDENTITY_MARKER),
        have_name.strip_prefix(CLASS_IDENTITY_MARKER),
    ) else {
        return false;
    };
    let mut suffix = vec![0x1f];
    suffix.extend_from_slice(want_chain);
    have_chain.len() > want_chain.len() && have_chain.ends_with(&suffix)
}

/// Whether an object interned with layout `actual` satisfies a request for layout `expected`: every
/// wanted field matches a distinct actual field. The empty `expected` matches any well-formed layout.
/// Port of retired-engine's `layoutContains`.
pub(crate) fn layout_contains(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    let (Some(have), Some(want)) = (layout_fields(actual), layout_fields(expected)) else {
        return false;
    };
    let mut used = vec![false; have.len()];
    for wanted in want {
        let mut found = false;
        for (index, field) in have.iter().enumerate() {
            if !used[index] && segment_matches(field, wanted) {
                used[index] = true;
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}
