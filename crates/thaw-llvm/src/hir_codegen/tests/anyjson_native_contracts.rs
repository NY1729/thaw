// `const d: any = JSON.parse(..)` stays a native Json (no realm object): aliasing, mutation and stringify keep
// their identity semantics. Expected output recorded from node 22.

#[test]
fn anyjson_native_contract_alias_mutation_and_identity() {
    let source = r##"function main(): void {
  const a: any = JSON.parse('{"x":1,"l":[1],"n":{"k":"v"}}');
  const b = a;
  b.x = 2;
  a.l.push(2);
  a.n.k = "w";
  const inner = a.n;
  inner.k = "z";
  console.log(a.x, b.l.length, a === b, a.n === inner, b.n.k);
  const c: any = JSON.parse(JSON.stringify(a));
  console.log(c === a, c.x, JSON.stringify(c) === JSON.stringify(a), JSON.stringify(a));
  const arr: any = JSON.parse("[1,2,3]");
  const view = arr;
  view[1] = 20;
  console.log(arr[1], arr.length, JSON.stringify(view));
}
"##;
    assert_eq!(
        compile_and_run(source, "anyjson_native_alias"),
        "2 2 true true z\nfalse 2 true {\"x\":2,\"l\":[1,2],\"n\":{\"k\":\"z\"}}\n20 3 [1,20,3]\n"
    );
}

#[test]
fn anyjson_native_contract_local_parse_links_no_thaw_js() {
    let source = r##"function main(): void {
  const d: any = JSON.parse('{"a":[1,2,3]}');
  console.log(d.a.length, JSON.stringify(d));
}
"##;
    let uses_js = |source: &str, name: &str| {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let program = thaw_hir::lower_module(&module).unwrap();
        let context = Context::create();
        let mut compiler = HirCompiler::new(&context, name);
        compiler.compile_program(&program).unwrap();
        compiler.uses_thaw_js()
    };
    // the unannotated parse is the baseline: the annotation alone must not change what the program links
    let plain = source.replace("const d: any", "const d");
    assert_eq!(
        uses_js(source, "anyjson_native_ir"),
        uses_js(&plain, "anyjson_plain_ir"),
        "an `any` annotation on a local JSON.parse must not pull in the JS engine"
    );
    assert_eq!(compile_and_run(source, "anyjson_native_run"), "3 {\"a\":[1,2,3]}\n");
}
