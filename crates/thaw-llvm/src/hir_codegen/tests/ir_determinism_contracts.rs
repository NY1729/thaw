/// The object cache key hashes the IR text, so compiling the same program twice must print the same IR.
/// Every `HashMap` gets its own random seed, so compiling several times in one process exposes any
/// emission that follows hash order.
#[test]
fn compiling_the_same_program_twice_prints_identical_ir() {
    let source = r#"
declare function ext_a(x: number): number;
declare function ext_b(x: number): number;
declare function ext_c(x: number): number;
declare function ext_d(x: number): number;
let g1 = 1;
let g2 = "two";
let g3: number[] = [3];
let g4 = { four: 4 };
let g5 = ["five"];
let g6 = { six: "6" };

async function step(n: number): Promise<number> {
  return n + 1;
}

async function run(items: number[]): Promise<number> {
  let total = 0;
  for (const item of items) {
    try {
      total += await step(item);
    } catch (error) {
      total -= 1;
    }
  }
  try {
    for (const item of items) {
      total += await step(item);
    }
  } catch (other) {
    total = 0;
  }
  return total + g1 + g3.length + g5.length;
}

async function main(): Promise<void> {
  console.log(await run([1, 2, 3]), g2, g4.four, g6.six, ext_a(1) + ext_b(2) + ext_c(3) + ext_d(4));
}
"#;
    let compile = || {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let program = thaw_hir::lower_module(&module).unwrap();
        let context = Context::create();
        let mut compiler = HirCompiler::new(&context, "ir_determinism");
        compiler.compile_program(&program).unwrap();
        compiler.print_to_string()
    };
    let first = compile();
    for _ in 0..8 {
        assert!(compile() == first, "the IR text differs between two compilations of one program");
    }
}
