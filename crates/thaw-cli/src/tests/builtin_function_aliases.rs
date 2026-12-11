
#[test]
fn builtin_function_aliases_resolve_overloads_per_call() {
    // Node prints the same: an alias of an overloaded builtin (`readFileSync`) works with and without an encoding.
    let source = r#"import * as fs from 'node:fs';
const f = fs.readFileSync;
const { readFileSync: g } = fs;
const h = await import('node:fs');
const { readFileSync } = await import('node:fs');
fs.writeFileSync('alias.txt', 'abc');
console.log(f('alias.txt', 'utf8'), f('alias.txt').length);
console.log(g('alias.txt', 'utf8'), g('alias.txt').length);
console.log(readFileSync('alias.txt', 'utf8'), readFileSync('alias.txt').length);
console.log(h.readFileSync('alias.txt', 'utf8'));
"#;
    assert_eq!(
        build_and_run_js("builtin_aliases", "main.mjs", source, None),
        "abc 3\nabc 3\nabc 3\nabc\n"
    );
}
