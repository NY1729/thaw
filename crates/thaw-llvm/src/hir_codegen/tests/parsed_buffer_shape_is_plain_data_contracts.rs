// A parsed `{"type":"Buffer","data":[..]}` object is plain data (Node); only a real byte view is a Buffer / Uint8Array in `any`
// (outputs from node 22).

#[test]
fn parsed_buffer_shape_is_plain_data_and_real_buffers_alias_in_any() {
    let source = r##"function main(): void {
  const parsed: any = JSON.parse('{"type":"Buffer","data":[104,105]}');
  console.log(parsed instanceof Uint8Array, Buffer.isBuffer(parsed), ArrayBuffer.isView(parsed), parsed.data.length);
  const buf = Buffer.from("abc");
  const a: any = buf;
  a.fill(1);
  a.reverse();
  a[0] = 7;
  console.log(buf[0], buf[1], a instanceof Uint8Array, Buffer.isBuffer(a), ArrayBuffer.isView(a));
  const rt: any = JSON.parse(JSON.stringify(buf));
  console.log(rt.type, rt.data.length, rt instanceof Uint8Array);
  const ab: any = new ArrayBuffer(2);
  console.log(ab instanceof Uint8Array, Buffer.isBuffer(ab), ArrayBuffer.isView(ab));
}
"##;
    assert_eq!(
        compile_and_run(source, "parsed_buffer_shape_is_plain_data_and_real_buffers_alias_in_any"),
        "false false false 2\n7 1 true true true\nBuffer 3 false\nfalse false false\n"
    );
}
