// `transfer()` detaches every view of the store, and `buf.buffer` is the same object each time (outputs from node 22).

#[test]
fn transfer_detaches_every_view_and_buffer_identity_is_stable() {
    let source = r##"function main(): void {
  const buf = Buffer.alloc(4);
  console.log(buf.buffer === buf.buffer, buf.buffer.byteLength);
  const ab = new ArrayBuffer(4);
  const u = new Uint8Array(ab);
  const dv = new DataView(ab);
  u[0] = 5;
  console.log(ab === ab, new Uint8Array(ab).buffer === ab, dv.buffer === ab);
  const t = ab.transfer();
  console.log(ab.byteLength, u.length, u.byteLength, t.byteLength, new Uint8Array(t)[0]);
  console.log(u[0], u[1]);
}
"##;
    assert_eq!(
        compile_and_run(source, "transfer_detaches_every_view_and_buffer_identity_is_stable"),
        "true 4\ntrue true true\n0 0 0 4 5\nundefined undefined\n"
    );
}
