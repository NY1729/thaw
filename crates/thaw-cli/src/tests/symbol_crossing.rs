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

/// A symbol that crosses to native code costs nothing beyond its creation: its native text is derived from its id,
/// so crossing the same symbol many times grows nothing, and crossing fresh symbols grows exactly as much as
/// creating them does. (Not recorded from Node: RSS is machine-specific; the creation cost itself is the engine's
/// `symbol_table::BY_ID` retention, which stays the remaining bound.)
#[test]
fn symbol_crossing_adds_no_per_symbol_cost() {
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
phase('create', (i) => { const s: any = h.Symbol('x'); return typeof s === 'symbol' ? 1 : 0; });
phase('same', (i) => (keep === keep2 ? 1 : 0));
phase('fresh', (i) => { const s: any = h.Symbol('x'); return s === keep ? 1 : 0; });
phase('same2', (i) => (keep === keep2 ? 1 : 0));
"#;
    let output = build_and_run_symbol_program("symbol_crossing_cost", source);
    let numbers = |name: &str| -> Vec<i64> {
        let line = output.lines().find(|line| line.starts_with(name)).unwrap_or_else(|| panic!("{output}"));
        line.split(' ').skip(1).map(|word| word.parse().unwrap()).collect()
    };
    let (create, same, fresh, same2) = (numbers("create "), numbers("same "), numbers("fresh "), numbers("same2 "));
    assert_eq!((create[0], same[0], fresh[0], same2[0]), (200000, 200000, 0, 200000), "{output}");
    // crossing the same symbol 200000 times: no growth to speak of
    assert!(same[1] <= 8 && same2[1] <= 8, "{output}");
    // crossing 200000 fresh symbols: no more than creating them cost
    assert!(fresh[1] <= create[1] + create[1] / 10 + 8, "{output}");
}
