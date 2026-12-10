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
