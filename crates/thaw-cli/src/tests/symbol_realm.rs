#[test]
fn registered_and_well_known_symbols_keep_identity_across_realms() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-symbol_realm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const f = Symbol.for('reg');
const h: any = globalThis;
const x = h.Symbol.for('reg');
console.log(typeof x, x === f, x === h.Symbol.for('reg'), Symbol.keyFor(x), x.description);
const sym2: any = h.Symbol('u');
console.log(typeof sym2, sym2.description, h.Symbol.keyFor(sym2), Symbol.keyFor(h.Symbol.for('k')));
const y: any = h.Symbol.for('reg');
console.log(y === f, f === y, y == f, Symbol.keyFor(y) === 'reg', String(y));
const w: any = h.Symbol.iterator;
console.log(w === Symbol.iterator, Symbol.iterator === w, String(w), w.toString(), w.description);
const o: any = { [y]: 1 };
console.log(o[f], Reflect.ownKeys(o).length, o[y], Object.getOwnPropertySymbols(o)[0] === f);
const ks: any = Reflect.ownKeys({ [f]: 2 });
console.log(ks[0] === h.Symbol.for("reg"), Symbol.keyFor(ks[0]));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "symbol true true reg reg\nsymbol u undefined k\ntrue true true true Symbol(reg)\ntrue true Symbol(Symbol.iterator) Symbol(Symbol.iterator) Symbol.iterator\n1 1 1 true\ntrue reg\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
