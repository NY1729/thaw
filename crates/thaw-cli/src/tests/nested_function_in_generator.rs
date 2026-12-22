// A function nested in a generator is its own function: its `return` returns from itself (not into the generator's
// value channel), and polymorphic call sites of an untyped generator widen its parameters without losing the
// generator shape. A callback parameter with a default value receives the value the caller passed when the callback's
// parameter is a live `any`. Expected output from Node 22.

#[test]
fn nested_returns_polymorphic_generator_params_and_callback_defaults_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-nested_in_generator-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.mjs");
    let source = r#"import { setTimeout as sleep } from 'node:timers/promises';
async function* g() { await sleep(1); yield 1; }
for await (const x of g()) console.log(x);
function* map(src, fn) { for (const x of src) yield fn(x); }
console.log([...map([1, 2], (x) => x + 1)], [...map([1, 2], (x) => String(x))]);
const re = /(a)(b)?/g;
const v = JSON.parse('"ab"');
console.log(v.replace(re, (_, a, b = 'D') => b), 'a'.replace(re, (_, a, b = 'D') => b));
function render(tpl, c) { return tpl.replace(/\{\{#if (\w+)\}\}([\s\S]*?)(?:\{\{else\}\}([\s\S]*?))?\{\{\/if\}\}/g, (_, key, a, b = '') => c ? render(a, c) : b); }
console.log(render('{{#if x}}A{{else}}B{{/if}}!', false));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "1\n[ 2, 3 ] [ '1', '2' ]\nb D\nB!\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
