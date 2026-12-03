// A Buffer returned by thaw-js reaches compiled code as a view of the engine's store (no copy), and writes
// through either side are seen by the other (outputs from node 22; `THAW_JS_TRACE_WIRE` shows the `xj` node).

#[test]
fn js_buffer_result_is_a_view_of_the_engine_store() {
    let source = r##"function main(): void {
    const g: any = globalThis;
    const b: any = g.Buffer.from("abc");
    b[0] = 65;
    console.log(b.toString(), b.length, Buffer.isBuffer(b));
    const c: any = g.Buffer.concat([b, g.Buffer.from("d")]);
    console.log(c.toString("hex"));
}
"##;
    let (stdout, stderr) =
        compile_and_run_output_with_env(source, "js_buffer_result_is_a_view_of_the_engine_store", &[("THAW_JS_TRACE_WIRE", "1")]);
    assert_eq!(stdout, "Abc 3 true\n41626364\n");
    assert!(stderr.contains("\"xj\""), "the result crossed as a store reference: {stderr}");
}
