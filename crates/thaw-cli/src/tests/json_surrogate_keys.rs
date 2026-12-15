#[test]
fn json_stringify_keeps_lone_surrogate_object_keys_as_escapes() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-json_surrogate_keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"class C { [k: string]: any; }
function main(): void {
  const lone = String.fromCharCode(0xd83d);
  const nested = { a: { [lone]: 1 }, b: [{ [lone + 'x']: 2 }] };
  console.log(JSON.stringify(nested));
  console.log(JSON.stringify(nested, null, 2));
  const e = Object.fromEntries([[lone, 1], ['z', 2]]);
  console.log(JSON.stringify(e));
  console.log(JSON.stringify({ k: lone }), JSON.stringify(lone));
  const m = new Map<string, number>([[lone, 1]]);
  console.log(JSON.stringify(Object.fromEntries(m)));
  console.log(JSON.stringify(JSON.parse(JSON.stringify({ [lone]: 1 }))));
  const keys = Object.keys({ [lone]: 1 });
  console.log(keys[0].length, keys[0].charCodeAt(0));
  const r: Record<string, number> = {}; r[lone + lone] = 1;
  console.log(JSON.stringify(r), JSON.stringify(r, (k, v) => v));
  console.log(JSON.stringify({ [lone]: 1 }, ['x']), JSON.stringify({ [lone]: 1, x: 1 }, [lone]));
  console.log(JSON.stringify({ toJSON() { return { [lone]: 9 }; } }));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"{"a":{"\ud83d":1},"b":[{"\ud83dx":2}]}
{
  "a": {
    "\ud83d": 1
  },
  "b": [
    {
      "\ud83dx": 2
    }
  ]
}
{"\ud83d":1,"z":2}
{"k":"\ud83d"} "\ud83d"
{"\ud83d":1}
{"\ud83d":1}
1 55357
{"\ud83d\ud83d":1} {"\ud83d\ud83d":1}
{} {"\ud83d":1}
{"\ud83d":9}
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
