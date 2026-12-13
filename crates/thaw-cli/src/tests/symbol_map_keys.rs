#[test]
fn map_and_set_accept_symbol_keys_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-symbol_map_keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const a = Symbol('a');
const b = Symbol('a');
const f = Symbol.for('f');
const m = new Map<symbol, number>();
m.set(a, 1);
m.set(b, 2);
m.set(f, 3);
m.set(Symbol.for('f'), 4);
m.set(Symbol.iterator, 5);
console.log(m.size, m.get(a), m.get(b), m.get(f), m.get(Symbol.iterator), m.has(Symbol('a')));
console.log(m.delete(a), m.size, m.has(a));
let n = 0;
for (const [k, v] of m) { n += v; console.log(typeof k, k.description, v); }
console.log(n);
for (const k of m.keys()) console.log(k === b, k === f);
const s = new Set<symbol>();
s.add(a); s.add(a); s.add(b); s.add(Symbol.for('f')); s.add(Symbol.for('f'));
console.log(s.size, s.has(a), s.has(Symbol('a')), s.has(Symbol.for('f')));
for (const x of s) console.log(typeof x, x.description);
const t = new Map<symbol, string>([[a, 'x'], [Symbol.for('g'), 'y']]);
console.log(t.get(a), t.get(Symbol.for('g')), t.size);
m.forEach((v, k) => console.log('fe', k.toString(), v));
console.log(Array.from(m.keys()).length, [...s].length);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "4 1 2 4 5 false\ntrue 3 false\nsymbol a 2\nsymbol f 4\nsymbol Symbol.iterator 5\n11\ntrue false\nfalse true\nfalse false\n3 true false true\nsymbol a\nsymbol a\nsymbol f\nx y 2\nfe Symbol(a) 2\nfe Symbol(f) 4\nfe Symbol(Symbol.iterator) 5\n3 3\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
