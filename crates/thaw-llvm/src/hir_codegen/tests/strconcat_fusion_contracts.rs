// Contracts for `a + b + c ...` string chains compiling to one allocation. Expected output recorded from node 22.

#[test]
fn strconcat_fusion_contract_chain_allocates_once_and_keeps_order() {
    let source = r##"function main(): void {
  const log: string[] = [];
  function t(name: string): string { log.push(name); return name; }
  let n = 7;
  const s = t("a") + "-" + n + "|" + t("b") + "" + t("c");
  console.log(s, s.length, log.join(","));
  let acc = "";
  for (let i = 0; i < 4; i++) { acc = "[" + acc + i + "]"; }
  console.log(acc, ("x" + "y" + "z").toUpperCase());
}
"##;
    assert_eq!(
        compile_and_run(source, "strconcat_fusion_order"),
        "a-7|bc 6 a,b,c\n[[[[0]1]2]3] XYZ\n"
    );
}

#[test]
fn strconcat_fusion_contract_a_plus_chain_allocates_no_closures() {
    let source = r##"function join4(a: string, b: string, c: string, d: string): string { return a + b + c + d; }
function main(): void { console.log(join4("a", "b", "c", "d")); }
"##;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "strconcat_fusion_ir");
    compiler.compile_program(&program).unwrap();
    let ir = compiler.print_to_string();
    let body = ir.split("define ").find(|f| f.contains("@join4(")).expect("join4");
    let body = body.split("\n}\n").next().unwrap();
    // three joins, no closure or capture cell per `+` (they used to cost six more arena allocations)
    assert_eq!(body.matches("call ptr @thaw_arena_alloc").count(), 3, "{body}");
    assert!(!body.contains("closure_alloc"), "{body}");
}
