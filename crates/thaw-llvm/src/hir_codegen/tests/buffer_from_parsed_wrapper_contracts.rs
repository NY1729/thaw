// `Buffer.from` of a `{"type":"Buffer","data":[..]}` object (Node's `toJSON` output) copies `data` (outputs from node 22).

#[test]
fn buffer_from_a_parsed_buffer_wrapper_copies_its_data() {
    let source = r##"function main(): void {
  const parsed: any = JSON.parse('{"type":"Buffer","data":[104,105,33]}');
  console.log(Buffer.from(parsed).toString(), Buffer.from(parsed).length);
  const buf = Buffer.from("abc");
  const rt: any = JSON.parse(JSON.stringify(buf));
  console.log(Buffer.from(rt).equals(buf), Buffer.from(rt)[1]);
  const other: any = JSON.parse('{"type":"Other","data":[1]}');
  try { Buffer.from(other); console.log("no throw"); } catch (e: any) { console.log(e.code); }
}
"##;
    assert_eq!(
        compile_and_run(source, "buffer_from_a_parsed_buffer_wrapper_copies_its_data"),
        "hi! 3\ntrue 98\nERR_INVALID_ARG_TYPE\n"
    );
}
