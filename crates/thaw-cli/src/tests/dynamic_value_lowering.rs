// Dynamic (`any`/Json) values in JS programs: `++`/`--` on a dynamic variable, Array methods and `for...of`
// on `dynamic ?? []`, a `{}` filled through computed keys, and `.match()` on a dynamic string.
// Each expected output was produced by Node 22 running the same program.

fn build_and_run_js(name: &str, file: &str, source: &str, data: Option<&str>) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join(file);
    std::fs::write(&entry, source).unwrap();
    if let Some(data) = data {
        std::fs::write(dir.join("data.txt"), data).unwrap();
    }
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).current_dir(&dir).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
fn update_operators_on_a_dynamic_variable() {
    let source = r#"const a = JSON.parse('{"lo":3,"hi":6}');
let n = a.lo;
const before = n++;
const after = ++n;
let c = 0;
for (let i = a.lo; i < a.hi; i++) c += i;
let m = a.hi;
m--;
console.log(before, after, n, c, m);
"#;
    assert_eq!(build_and_run_js("dyn_update", "main.mjs", source, None), "3 5 5 12 5\n");
}

#[test]
fn array_methods_and_for_of_on_a_dynamic_value_with_an_empty_default() {
    let source = r#"const a = JSON.parse('{"count":["3","4"],"items":[1,2]}');
console.log((a.count ?? []).map(Number).reduce((x, y) => x + y, 0));
console.log((a.nope ?? []).map((v, i) => String(v) + i).join('|') === '');
console.log((a.items || []).map((v, i) => v * 10 + i).join(','));
for (const x of a.count) console.log(x);
"#;
    assert_eq!(
        build_and_run_js("dyn_map", "main.mjs", source, None),
        "7\ntrue\n10,21\n3\n4\n"
    );
}

#[test]
fn empty_object_filled_through_computed_keys() {
    let source = r#"function load(text) {
  const out = {};
  for (const line of text.split('\n')) {
    const eq = line.indexOf('=');
    out[line.slice(0, eq)] = line.slice(eq + 1);
  }
  return out;
}
console.log(load('A=1\nB=2'));
const files = {};
for (const k of ['x', 'y']) files[k + '1'] = { size: k.length };
console.log(JSON.stringify(files));
"#;
    assert_eq!(
        build_and_run_js("dyn_ckey", "main.mjs", source, None),
        "{ A: '1', B: '2' }\n{\"x1\":{\"size\":1},\"y1\":{\"size\":1}}\n"
    );
}

#[test]
fn string_match_then_map_on_a_dynamic_string() {
    let source = r#"const text = JSON.parse('{"log":"a 12ms b 5ms"}').log;
console.log(text.match(/\d+(?=ms)/g).map(Number));
"#;
    assert_eq!(
        build_and_run_js("dyn_match", "main.mjs", source, Some("")),
        "[ 12, 5 ]\n"
    );
}

#[test]
fn return_of_a_void_call_next_to_an_implicit_return() {
    let source = r#"const send = (s) => { console.log(s); };
function f(a) {
  if (a === 1) return send('one');
  if (a === 2) return a > 1 ? send('two') : send('x');
  send('other');
}
f(1); f(2); f(3);
"#;
    assert_eq!(
        build_and_run_js("void_return", "main.mjs", source, None),
        "one\ntwo\nother\n"
    );
}

#[test]
fn for_of_over_records_holding_a_process_property() {
    let source = r#"const tasks = [
  { name: 'echo', cmd: 'echo', args: ['hello'] },
  { name: 'node-eval', cmd: process.execPath, args: ['-e', 'x'] },
  { name: 'missing', cmd: 'nope', args: [] },
];
for (const t of tasks) console.log(t.name, typeof t.cmd, t.args.length);
"#;
    assert_eq!(
        build_and_run_js("tuple_for_of", "main.mjs", source, None),
        "echo string 1\nnode-eval string 2\nmissing string 0\n"
    );
}

#[test]
fn promise_resolver_passed_as_a_zero_argument_callback() {
    let source = r#"import http from 'node:http';
const server = http.createServer((q, s) => s.end('x'));
await new Promise((r) => server.listen(0, '127.0.0.1', r));
console.log(typeof server.address().port);
server.close();
"#;
    assert_eq!(
        build_and_run_js("resolver_callback", "main.mjs", source, None),
        "number\n"
    );
}
