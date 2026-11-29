// A native byte view inside an `any` object or array is the same memory on the thaw-js side (outputs from node 22).

#[test]
fn bytes_in_any_object_literals_alias_the_native_store() {
    let source = r##"function main(): void {
  const buf = Buffer.from("abc");
  const o: any = { b: buf };
  o.b[1] = 9;
  console.log(buf[1], o.b[1]);
  buf[2] = 7;
  console.log(o.b[2], Buffer.isBuffer(o.b));
  const ab = new ArrayBuffer(4);
  const dv = new DataView(ab, 1, 2);
  const p: any = { dv, ab };
  p.dv.setUint8(0, 5);
  console.log(new Uint8Array(ab)[1], dv.getUint8(0), p.dv.byteOffset, p.dv.byteLength, p.ab.byteLength);
  const arr: any = [buf, buf];
  arr[0][0] = 1;
  console.log(buf[0], arr[1][0]);
}
"##;
    assert_eq!(
        compile_and_run(source, "bytes_in_any_object_literals_alias_the_native_store"),
        "9 9\n7 true\n5 5 1 2 4\n1 1\n"
    );
}
