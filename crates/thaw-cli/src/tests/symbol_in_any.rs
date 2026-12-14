#[test]
fn symbols_held_in_any_behave_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-symbol_in_any-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const f = Symbol.for('reg'); const u = Symbol('u'); const w = Symbol.iterator; const n = Symbol();
const xs: any[] = [f, u, w, n];
for (const x of xs) {
  console.log(typeof x, x.description, x.toString(), String(x), Symbol.keyFor(x));
}
const o: any = { [f]: 1, [u]: 2 };
for (const k of Reflect.ownKeys(o) as any[]) console.log(typeof k, k.description, Symbol.keyFor(k), String(k));
for (const k of Object.getOwnPropertySymbols(o) as any[]) console.log(k.toString());
const a: any = f;
console.log(a === f, a == f, a !== u, Symbol.keyFor(a) === 'reg', a.description === 'reg');
try { console.log(`${a}`); } catch (e: any) { console.log(e.name); }
try { console.log(a + ''); } catch (e: any) { console.log(e.name); }
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "symbol reg Symbol(reg) Symbol(reg) reg\nsymbol u Symbol(u) Symbol(u) undefined\nsymbol Symbol.iterator Symbol(Symbol.iterator) Symbol(Symbol.iterator) undefined\nsymbol undefined Symbol() Symbol() undefined\nsymbol reg reg Symbol(reg)\nsymbol u undefined Symbol(u)\nSymbol(reg)\nSymbol(u)\ntrue true true true true\nTypeError\nTypeError\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
