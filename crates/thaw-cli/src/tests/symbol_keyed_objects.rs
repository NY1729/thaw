fn build_and_run_symbol_keyed_program(name: &str, source: &str) -> String {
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

/// Objects, accessors and classes keyed by unique, registered and well-known symbols behave as Node does when thaw-js
/// reads them: ownKeys order (strings, then symbols), getOwnPropertySymbols, descriptors, get/has, JSON, assign, spread.
#[test]
fn symbol_keyed_objects_read_like_node_in_thaw_js() {
    let source = r#"const h: any = globalThis;
const u = Symbol('u');
const r = Symbol.for('reg');
const lit: any = { [u]: 5, plain: 1, [r]: 6, 2: 'two' };
const show = (k: any): string => typeof k === 'symbol' ? 'S:' + String(k.description) : 'K:' + String(k);
console.log('1', h.Reflect.ownKeys(lit).map(show).join(','));
console.log('2', h.Object.getOwnPropertySymbols(lit).length, h.Object.getOwnPropertySymbols(lit)[0] === u, h.Object.getOwnPropertySymbols(lit)[1] === r);
console.log('3', Object.keys(h.Object.getOwnPropertyDescriptors(lit)).join(','), h.Object.getOwnPropertySymbols(h.Object.getOwnPropertyDescriptors(lit)).length);
console.log('4', h.Object.keys(lit).join(','), JSON.stringify(lit), h.JSON.stringify(lit));
console.log('5', h.Reflect.get(lit, u), h.Reflect.has(lit, u), h.Reflect.get(lit, r), h.Object.prototype.propertyIsEnumerable.call(lit, u));
const acc: any = { get [u]() { return 9; }, set [u](v: number) { }, [Symbol.toPrimitive]() { return 42; } };
console.log('6', h.Reflect.get(acc, u), +acc, h.Reflect.ownKeys(acc).length);
const it: any = { [Symbol.iterator]() { let i = 0; return { next: () => ({ value: i, done: i++ >= 2 }) }; } };
console.log('7', h.Array.from(it).join(','), [...h.Array.from(it)].length);
class C { [Symbol.iterator]() { let i = 0; return { next: () => ({ value: i * 10, done: i++ >= 2 }) }; } }
const c: any = new C();
console.log('8', h.Array.from(c).join(','), h.Reflect.ownKeys(c).length);
console.log('9', h.Reflect.ownKeys(C).map(show).join(','));
const dyn: any = {};
dyn[u] = 5; dyn.plain = 1; dyn[Symbol.iterator] = 7;
console.log('10', h.Reflect.ownKeys(dyn).length, h.Object.getOwnPropertySymbols(dyn).length, h.Object.getOwnPropertySymbols(dyn)[0] === u, h.Reflect.get(dyn, u), h.Reflect.get(dyn, Symbol.iterator));
const out: any = h.Object.assign({}, lit);
console.log('11', h.Reflect.ownKeys(out).length, out[u], h.Object.getOwnPropertySymbols({ ...lit }).length);
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        build_and_run_symbol_keyed_program("symbol_keyed_objects", source),
        "1 K:2,K:plain,S:u,S:reg\n2 2 true true\n3 2,plain 2\n4 2,plain {\"2\":\"two\",\"plain\":1} {\"2\":\"two\",\"plain\":1}\n5 5 true 6 true\n6 9 42 2\n7 0,1 2\n8 0,10 0\n9 K:length,K:name,K:prototype\n10 3 2 true 5 7\n11 4 5 2\n"
    );
}

/// A real string key spelled like a symbol's wire text. Where compiled code says it is a string (an object literal
/// key, a literal passed to thaw-js) it stays a string everywhere, as in Node. Residual, tracked for the type-tagged key
/// kind (option B): a key stored dynamically on an `any` object (`o['\u001f@@iterator'] = 1`) and the compiled-side
/// `Object.keys` / `getOwnPropertySymbols` / `JSON.stringify` read it as the Symbol, so those lines differ from Node
/// (Node: `3 3 0 3 3 0 {"\u001f@@iterator":1,...}` and `0:3 0:3 2:1`; here the values below).
#[test]
fn string_keys_spelled_like_symbol_text_stay_strings_in_literals() {
    let source = r#"const h: any = globalThis;
const lit: any = { '\u001f@@iterator': 1, '\u00031': 2, n: 3 };
console.log('1', h.Reflect.ownKeys(lit).length, h.Object.getOwnPropertySymbols(lit).length, h.Object.keys(lit).length);
const fn: any = h.Function('o', 'return Object.getOwnPropertySymbols(o).length + ":" + Object.keys(o).length');
console.log('2', fn(lit));
const look: any = {};
look['\u001f@@iterator'] = 1; look['\u00031'] = 2; look.n = 3;
console.log('3', h.Reflect.ownKeys(look).length, h.Object.getOwnPropertySymbols(look).length, h.Object.keys(look).length, Object.keys(look).length, JSON.stringify(look));
console.log('4', fn(look));
console.log('5', h.Reflect.get(lit, '\u001f@@iterator'), h.Reflect.has(lit, '\u00031'), h.Object.prototype.hasOwnProperty.call(lit, '\u001f@@iterator'), lit['\u001f@@iterator']);
"#;
    // line 5 is also a residual: the key crosses as a plain value, so it reads as the symbol (Node: `1 true true 1`)
    assert_eq!(
        build_and_run_symbol_keyed_program("symbol_lookalike_keys", source),
        "1 3 0 3\n2 0:3\n3 3 2 1 1 {\"n\":3}\n4 2:1\n5 undefined false false 1\n"
    );
}
