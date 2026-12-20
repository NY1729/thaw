// A plain Uint8Array stays a Uint8Array through map / filter / toSorted / toReversed / with / slice / subarray,
// while a Buffer receiver keeps giving Buffers. Expected output was produced by Node 22 running the same program.
#[test]
fn derived_views_keep_the_receiver_kind() {
    let source = r#"const u = new Uint8Array([1, 2, 3]);
console.log(u.map((x) => x * 100));
console.log(u.filter((x) => x > 1), u.slice(1), u.subarray(1));
console.log(u.toSorted(), u.toReversed(), u.with(0, 9));
const b = Buffer.from([1, 2, 3]);
console.log(b.map((x) => x * 2), b.filter((x) => x > 1), b.slice(1), b.subarray(1));
console.log(Uint8Array.from([5, 6]).map((x) => x + 1));
"#;
    assert_eq!(
        build_and_run_js("u8_derived_kind", "main.mjs", source, None),
        "Uint8Array(3) [ 100, 200, 44 ]\n\
Uint8Array(2) [ 2, 3 ] Uint8Array(2) [ 2, 3 ] Uint8Array(2) [ 2, 3 ]\n\
Uint8Array(3) [ 1, 2, 3 ] Uint8Array(3) [ 3, 2, 1 ] Uint8Array(3) [ 9, 2, 3 ]\n\
<Buffer 02 04 06> <Buffer 02 03> <Buffer 02 03> <Buffer 02 03>\n\
Uint8Array(2) [ 6, 7 ]\n"
    );
}
