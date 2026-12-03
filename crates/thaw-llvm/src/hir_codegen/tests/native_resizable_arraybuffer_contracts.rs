// A native resizable `ArrayBuffer` (S5a): `new ArrayBuffer(n, { maxByteLength })`, `resize`, length-tracking and fixed-length
// views that follow it, `resizable` / `maxByteLength` (outputs from node 22).

#[test]
fn native_resizable_arraybuffer_matches_node() {
    let source = r##"function main(): void {
  const rab = new ArrayBuffer(4, { maxByteLength: 8 });
  console.log(rab.byteLength, rab.resizable, rab.maxByteLength);
  const fixed = new Uint8Array(rab, 0, 2);
  const track = new Uint8Array(rab);
  const tail = new Uint8Array(rab, 2, 2);
  track[0] = 7;
  rab.resize(8);
  console.log(rab.byteLength, track.length, fixed.length, tail.length, track[0]);
  rab.resize(1);
  console.log(rab.byteLength, track.length, fixed.length, tail.length, track[0]);
  rab.resize(4);
  console.log(track.length, fixed.length, tail.length, track[3]);
  const dv = new DataView(rab);
  rab.resize(2);
  console.log(dv.byteLength);
  try { rab.resize(9); } catch (e: any) { console.log(e.name); }
  const plain = new ArrayBuffer(4);
  console.log(plain.resizable, plain.maxByteLength);
  try { (plain as any).resize(2); } catch (e: any) { console.log(e.name); }
  try { new ArrayBuffer(8, { maxByteLength: 4 }); } catch (e: any) { console.log(e.name); }
  const a: any = rab;
  a.resize(3);
  console.log(a.byteLength, a.resizable, a.maxByteLength);
}
"##;
    assert_eq!(
        compile_and_run(source, "native_resizable_arraybuffer_matches_node"),
        "4 true 8\n8 8 2 2 7\n1 1 0 0 7\n4 2 2 0\n2\nRangeError\nfalse 4\nTypeError\nRangeError\n3 true 8\n"
    );
}
