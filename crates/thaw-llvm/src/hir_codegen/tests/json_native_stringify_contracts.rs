// `JSON.stringify` of an `any` (Json): pure data stringifies natively, everything else keeps the engine path.
// The program and its expected output are in `jsonstr/`; the expected text is what Node 22 prints for the same
// program (run as `node --experimental-strip-types` with a trailing `main();`).

#[test]
fn json_native_stringify_contract_matches_node_for_every_shape() {
    let source = include_str!("jsonstr/stringify_cases.ts");
    let expected = include_str!("jsonstr/stringify_expected.txt");
    let got = compile_and_run(source, "json_native_stringify_cases");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), expected.lines().collect());
    let mut bad = Vec::new();
    for index in 0..got.len().max(want.len()) {
        let (a, b) = (got.get(index).copied().unwrap_or("<missing>"), want.get(index).copied().unwrap_or("<missing>"));
        if a != b {
            bad.push(format!("line {index}\n  got:  {a}\n  node: {b}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn json_native_stringify_contract_plain_data_takes_the_native_branch() {
    let source = r##"function main(): void {
  const d: any = JSON.parse('{"a":[1,2,{"b":null}]}');
  console.log(JSON.stringify(d), JSON.stringify(d, null, 1).length, JSON.stringify(d, ["a"]));
}
"##;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").unwrap().body);
    // the runtime check guards both branches: native writer for plain data, the engine otherwise
    assert!(main.contains("__thaw_json_is_plain"), "{main}");
    assert!(main.contains("__thaw_json_stringify_keys"), "{main}");
    assert!(main.contains("__thaw_json_stringify_direct") || main.contains("callDynamicMethod"), "{main}");
    assert_eq!(
        compile_and_run(source, "json_native_stringify_plain"),
        "{\"a\":[1,2,{\"b\":null}]} 45 {\"a\":[1,2,{}]}\n"
    );
}
