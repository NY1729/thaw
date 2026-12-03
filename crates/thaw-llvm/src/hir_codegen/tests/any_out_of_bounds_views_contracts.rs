// Methods on an `any`-held view over a resizable `ArrayBuffer` that fell out of bounds throw a TypeError, as on the
// statically typed path (outputs from node 22).

#[test]
fn any_out_of_bounds_views_match_node() {
    let source = r##"function main(): void {
  const rab = new ArrayBuffer(8, { maxByteLength: 16 });
  const fixedTyped = new Uint8Array(rab, 4, 4);
  const trackTyped = new Uint8Array(rab);
  const fixed: any = fixedTyped;
  const track: any = trackTyped;
  const dv: any = new DataView(rab, 4, 4);
  const buf: any = rab;
  for (let i = 0; i < 8; i++) trackTyped[i] = i + 1;
  console.log(fixed.length, fixed.at(0), fixed.indexOf(5), track.length, buf.byteLength, dv.byteLength, dv.getUint8(0));
  buf.resize(2);
  console.log(fixed.length, fixed.byteLength, fixed.byteOffset, fixed[0], track.length, track.at(1));
  try { console.log(fixed.at(0)); } catch (e: any) { console.log(e.name); }
  try { console.log(fixed.indexOf(1)); } catch (e: any) { console.log(e.name); }
  try { fixed.fill(1); console.log("fill ok"); } catch (e: any) { console.log(e.name); }
  try { fixed.set([1]); console.log("set ok"); } catch (e: any) { console.log(e.name); }
  try { console.log(fixed.slice().length); } catch (e: any) { console.log(e.name); }
  try { console.log(fixed.map((x: number) => x).length); } catch (e: any) { console.log(e.name); }
  try { console.log(dv.getUint8(0)); } catch (e: any) { console.log(e.name); }
  try { dv.setUint8(0, 1); console.log("set ok"); } catch (e: any) { console.log(e.name); }
  console.log(track.at(1), track.indexOf(2), track.slice().length, track.length);
}
"##;
    assert_eq!(compile_and_run(source, "any_out_of_bounds_views_match_node"), "4 5 0 8 8 4 5\n0 0 0 undefined 2 2\nTypeError\nTypeError\nTypeError\nTypeError\nTypeError\nTypeError\nTypeError\nTypeError\n2 1 2 2\n");
}
