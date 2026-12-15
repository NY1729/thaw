fn build_and_run_symbol_program(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
fn unique_symbols_keep_identity_across_realms() {
    let source = r#"const h: any = globalThis;
const u: any = h.Symbol('uniq');
const v: any = h.Symbol('uniq');
const n: any = h.Symbol();
console.log(u === u, u === v, u.description, String(u), n.description, String(n));
const arr: any[] = [u, v, u];
console.log(arr[0] === arr[2], arr[0] === arr[1], arr.indexOf(v), arr.includes(u));
const m = new Map<any, number>();
m.set(u, 7);
m.set(v, 8);
console.log(m.get(u), m.get(v), m.size, m.has(n));
const o: any = { [u]: 1 };
o[v] = 2;
console.log(o[u], o[v], Reflect.ownKeys(o).length);
const back: any = h.Reflect.ownKeys(o);
console.log(back[0] === u, back[1] === v);
console.log(h.Symbol.keyFor(u), Symbol.keyFor(u));
const a = Symbol('aot');
const dp: any = h.Object.defineProperty({}, a, { value: 3 });
console.log(h.Object.getOwnPropertySymbols(dp)[0] === a, h.Reflect.get(dp, a), h.Symbol.keyFor(a), h.Object.getOwnPropertySymbols(dp)[0].description);
const jsfn: any = h.Function('s', 'return typeof s + String(s.description)');
console.log(jsfn(a), jsfn(u));
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        build_and_run_symbol_program("symbol_crossing", source),
        "true false uniq Symbol(uniq) undefined Symbol()\ntrue false 1 true\n7 8 2 false\n1 2 2\ntrue true\nundefined undefined\ntrue 3 undefined aot\nsymbolaot symboluniq\n"
    );
}

/// What a loop of unique symbols costs, per 200000 symbols (RSS from /proc/self/statm; not recorded from Node, since
/// RSS is machine-specific). Creating symbols in thaw-js, crossing the same one repeatedly, and passing compiled-code
/// symbols to thaw-js once each all stay flat. Only a thaw-js symbol whose native text compiled code asks for
/// (`String(s)`, a property key, `Symbol.keyFor`, an array element compare) is retained: compiled code may keep that
/// text for good, so the engine keeps the symbol (~550 bytes) until native-side finalization exists. That is the
/// remaining bound.
#[test]
fn symbol_crossing_costs_are_bounded() {
    let source = r#"import * as fs from "node:fs";
const h: any = globalThis;
function rssMb(): number {
  const pages = parseInt(fs.readFileSync('/proc/self/statm', 'utf8').split(' ')[1], 10);
  return pages * 4096 / 1048576;
}
const N = 200000;
function phase(name: string, body: (i: number) => number): void {
  const before = rssMb();
  let hits = 0;
  for (let i = 0; i < N; i++) hits += body(i);
  console.log(name, hits, Math.round(rssMb() - before));
}
const keep: any = h.Symbol('keep');
const keep2: any = keep;
phase('create', (i): number => { const s: any = h.Symbol('x'); return typeof s === 'symbol' ? 1 : 0; });
phase('same', (i): number => (keep === keep2 ? 1 : 0));
phase('native2js', (i): number => { const a = Symbol('x'); return h.Symbol.keyFor(a) === undefined ? 1 : 0; });
phase('text', (i): number => { const s: any = h.Symbol('x'); const t: string = String(s); return t.length > 0 ? 1 : 0; });
phase('same2', (i): number => (keep === keep2 ? 1 : 0));
"#;
    let output = build_and_run_symbol_program("symbol_crossing_cost", source);
    let numbers = |name: &str| -> Vec<i64> {
        let line = output.lines().find(|line| line.starts_with(name)).unwrap_or_else(|| panic!("{output}"));
        line.split(' ').skip(1).map(|word| word.parse().unwrap()).collect()
    };
    let flat = |name: &str| {
        let n = numbers(&format!("{name} "));
        assert_eq!(n[0], 200000, "{output}");
        assert!(n[1] <= 15, "{name} grew {} MB: {output}", n[1]);
    };
    for name in ["create", "same", "native2js", "same2"] {
        flat(name);
    }
    // the retained case stays within the old per-symbol cost (~115 MB for 200000), not beyond it
    let text = numbers("text ");
    assert_eq!(text[0], 200000, "{output}");
    assert!(text[1] <= 150, "{output}");
}
