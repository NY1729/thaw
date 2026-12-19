// `.buffer` of a native Buffer / Uint8Array held in an untyped value is its ArrayBuffer (a `DataView` over it aliases
// the store). Expected output was produced by Node 22.

#[test]
fn dynamic_buffer_property_feeds_a_dataview() {
    let source = r#"function show(buf) {
  console.log(typeof buf.buffer, buf.buffer instanceof ArrayBuffer, buf.byteOffset, buf.byteLength);
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  console.log(dv.getUint8(0), dv.getUint16(0, true));
}
const b = Buffer.from([9, 8, 7]);
show(b.subarray(1));
show(new Uint8Array([5, 6]));
"#;
    let output = build_and_run_js("dynamic_bytes_buffer_property", "main.mjs", source, None);
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines[1], "8 1800");
    assert_eq!(lines[3], "5 1541");
    assert!(lines[0].starts_with("object true "), "{}", lines[0]);
    assert!(lines[2].starts_with("object true 0 2"), "{}", lines[2]);
}
