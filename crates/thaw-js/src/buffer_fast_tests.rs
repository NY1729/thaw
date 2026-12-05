//! The native fast paths of `Buffer` (`buffer.rs`) answer only the plain case and leave every error and odd argument to
//! the JS beside them. This runs one battery (24k calls: every read/write width and endianness over edge values and
//! offsets, fill, compare, copy, concat, search, the string codecs) with the fast paths on and with them off (each
//! native answers `undefined`) and requires the same text, so a fast path can never change an answer or an error.
use super::*;

const BATTERY: &str = include_str!("fixtures/buffer_fast_battery.js");

fn run_battery(fast: bool) -> Vec<String> {
    buffer::FAST_OFF.with(|f| f.set(!fast));
    let mut it = Interp::new();
    let r = it.run(BATTERY);
    buffer::FAST_OFF.with(|f| f.set(false));
    assert!(r.is_ok(), "battery failed (fast = {fast})");
    std::mem::take(&mut it.out)
}

#[test]
fn buffer_fast_paths_answer_exactly_as_the_js_paths() {
    let fast = run_battery(true);
    let slow = run_battery(false);
    assert_eq!(fast.len(), slow.len());
    let cases = fast.last().cloned().unwrap_or_default();
    assert!(cases.starts_with("cases 2"), "battery ran short: {cases}");
    let lines = |v: &[String]| v.join("\n").lines().map(str::to_owned).collect::<Vec<_>>();
    let (f, s) = (lines(&fast), lines(&slow));
    let diff: Vec<_> = f.iter().zip(&s).filter(|(a, b)| a != b).take(5).collect();
    assert!(diff.is_empty(), "fast and JS answers differ, e.g. {diff:?}");
    assert_eq!(f.len(), s.len());
}
