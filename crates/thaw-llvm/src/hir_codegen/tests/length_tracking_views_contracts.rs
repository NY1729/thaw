// Length-tracking and fixed-length views over a resizable `ArrayBuffer` (S5c): indexing, `length` and the typed-array
// methods read the live length, and a view that falls out of bounds reads as length 0 / `undefined` and its methods
// throw a TypeError (outputs from node 22). `subarray`, `Array.from` and DataView `byteLength` on an out-of-bounds
// view are not covered.

#[test]
fn length_tracking_views_match_node() {
    let source = r##"function main(): void {
  const rab = new ArrayBuffer(8, { maxByteLength: 16 });
  const track = new Uint8Array(rab);
  const fixed = new Uint8Array(rab, 4, 4);
  for (let i = 0; i < 8; i++) track[i] = i + 1;
  // loop that shrinks the buffer while indexing
  let seen = 0;
  for (let i = 0; i < track.length; i++) {
    seen += track[i];
    if (i === 2) rab.resize(4);
  }
  console.log(seen, track.length, fixed.length, fixed.byteOffset, fixed.byteLength);
  console.log(fixed[0], fixed[1]);
  fixed[0] = 9;
  console.log(rab.byteLength, track[4]);
  rab.resize(10);
  console.log(fixed.length, fixed.byteOffset, fixed[0], track.length);
  // grow inside a loop bounded by a cached length
  const n = track.length;
  let sum = 0;
  for (let i = 0; i < n + 2; i++) { sum += track[i] === undefined ? 100 : track[i]; if (i === 1) rab.resize(12); }
  console.log(sum, track.length);
  // out-of-bounds methods
  rab.resize(2);
  console.log(fixed.length, fixed.byteLength, fixed.byteOffset);
  try { console.log(fixed.at(0)); } catch (e: any) { console.log(e.name); }
  try { console.log(fixed.indexOf(1)); } catch (e: any) { console.log(e.name); }
  try { fixed.fill(1); console.log("fill ok"); } catch (e: any) { console.log(e.name); }
  try { fixed.set([1]); console.log("set ok"); } catch (e: any) { console.log(e.name); }
  try { console.log(fixed.slice().length); } catch (e: any) { console.log(e.name); }
  const dv = new DataView(rab, 1, 1);
  rab.resize(1);
  try { console.log(dv.getUint8(0)); } catch (e: any) { console.log(e.name); }
  rab.resize(4);
  console.log(fixed.length, dv.byteLength, track.length);
  let w = 0; for (const x of track) { w += x; if (w > 0) rab.resize(2); }
  console.log(w, track.length);
}
"##;
    assert_eq!(compile_and_run(source, "length_tracking_views_match_node"), "10 4 0 0 0\nundefined undefined\n4 undefined\n4 4 0 10\n10 12\n0 0 0\nTypeError\nTypeError\nTypeError\nTypeError\nTypeError\nTypeError\n0 1 4\n1 2\n");
}
