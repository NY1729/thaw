#[test]
fn json_stringify_fast_string_and_key_paths_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-json_stringify_fast-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // escapes, control characters, non-ASCII and astral text, lone and paired surrogates, array-index key order
    let source = r#"function main(): void {
  const rows: any[] = [];
  for (let i = 0; i < 40; i++) rows.push({ id: i, name: "n" + i, tags: ["a", "b"], v: i / 3, flag: i % 2 === 0, none: null });
  console.log(JSON.stringify(rows).length, JSON.stringify(rows.slice(0, 3)));
  const text: any = { quote: "he said \"hi\"", slash: "a\\b", ctl: "x\u0001y\u001fz\u0008\u000c\n\r\t", del: "\u007f", uni: "café 中文", astral: "\u{1F600} ok", empty: "" };
  console.log(JSON.stringify(text));
  const keys: any = { b: 1, 10: "ten", 2: "two", a: 2, 1: "one", "01": "lead", "4294967295": "max", "4294967294": "maxless", "-1": "neg" };
  console.log(JSON.stringify(keys));
  const lone: any = { s: "a\uD800b", t: "\uDC00", pair: "😀" };
  console.log(JSON.stringify(lone));
  const nested: any = { a: [1, [2, [3, { b: [] }]], {}], "q\"k": { "\n": 1 } };
  console.log(JSON.stringify(nested), JSON.stringify([]), JSON.stringify({}), JSON.stringify([[], {}]));
  console.log(JSON.stringify({ n: [1.5, -0, 1e21, 1e-7, 123456789012345680000, 0.1 + 0.2] }));
  const back: any = JSON.parse(JSON.stringify(rows));
  console.log(back.length, back[7].name, JSON.stringify(back[7]) === JSON.stringify(rows[7]));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"3235 [{"id":0,"name":"n0","tags":["a","b"],"v":0,"flag":true,"none":null},{"id":1,"name":"n1","tags":["a","b"],"v":0.3333333333333333,"flag":false,"none":null},{"id":2,"name":"n2","tags":["a","b"],"v":0.6666666666666666,"flag":true,"none":null}]
{"quote":"he said \"hi\"","slash":"a\\b","ctl":"x\u0001y\u001fz\b\f\n\r\t","del":"","uni":"café 中文","astral":"😀 ok","empty":""}
{"1":"one","2":"two","10":"ten","4294967294":"maxless","b":1,"a":2,"01":"lead","4294967295":"max","-1":"neg"}
{"s":"a\ud800b","t":"\udc00","pair":"😀"}
{"a":[1,[2,[3,{"b":[]}]],{}],"q\"k":{"\n":1}} [] {} [[],{}]
{"n":[1.5,0,1e+21,1e-7,123456789012345680000,0.30000000000000004]}
40 n7 true
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
