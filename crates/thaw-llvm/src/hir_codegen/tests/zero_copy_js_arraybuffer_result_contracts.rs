// An ArrayBuffer returned by thaw-js reaches compiled code as a native view of the engine's store (no copy);
// `THAW_JS_TRACE_WIRE` shows the `xj` node of kind 1 (outputs from node 22).

#[test]
fn js_arraybuffer_result_is_a_view_of_the_engine_store() {
    let source = r##"function main(): void {
  const g: any = globalThis;
  const ab: any = g.eval("new ArrayBuffer(4)");
  console.log(ab.byteLength, ab.slice(1).byteLength, ab.resizable);
  new Uint8Array(ab)[0] = 7;
  console.log(new Uint8Array(ab)[0], new Uint8Array(ab.slice(0, 2))[0]);
  const b = Buffer.from(ab);
  b[1] = 9;
  console.log(b.length, b.toString("hex"));
  const t: any = ab.transfer();
  console.log(ab.byteLength, t.byteLength, new Uint8Array(t)[0]);
}
"##;
    let (stdout, stderr) = compile_and_run_output_with_env(
        source,
        "js_arraybuffer_result_is_a_view_of_the_engine_store",
        &[("THAW_JS_TRACE_WIRE", "1")],
    );
    assert_eq!(stdout, "4 3 false\n7 7\n4 07090000\n0 4 7\n");
    assert!(stderr.contains("\"k\":1"), "the result crossed as a store reference: {stderr}");
}
