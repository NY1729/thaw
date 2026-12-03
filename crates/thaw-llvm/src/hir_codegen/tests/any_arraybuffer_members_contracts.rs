// An `ArrayBuffer` held in `any` has its members: `slice`, `transfer`, `transferToFixedLength`, `resizable`,
// `maxByteLength`, `detached` (outputs from node 22).

#[test]
fn any_arraybuffer_members_match_node() {
    let source = r##"function main(): void {
  const a: any = new ArrayBuffer(8);
  console.log(a.byteLength, a.resizable, a.maxByteLength, a.detached);
  const s: any = a.slice(2, 6);
  console.log(s.byteLength, s === a, a.slice(-2).byteLength);
  new Uint8Array(a)[3] = 9;
  console.log(new Uint8Array(a.slice(2))[1]);
  const t: any = a.transfer();
  console.log(a.byteLength, a.detached, t.byteLength, new Uint8Array(t)[3]);
  const u: any = t.transferToFixedLength(4);
  console.log(t.detached, u.byteLength, new Uint8Array(u)[3]);
}
"##;
    assert_eq!(
        compile_and_run(source, "any_arraybuffer_members_match_node"),
        "8 false 8 false\n4 false 2\n9\n0 true 8 9\ntrue 4 9\n"
    );
}
