// Strings that a runtime call converts for the program (`JSON.stringify`, `join`, a `string` read out of `any`)
// are arena strings: a kept one survives resets, a dropped one is reclaimed instead of leaking its own allocation.

fn converted_strings_run(name: &str, source: &str, env: &[(&str, &str)]) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-converted_strings_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).envs(env.iter().copied()).output().unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
fn kept_converted_strings_survive_resets() {
    let source = r#"const src: any = JSON.parse('{"s":"hello","list":[1,2,3]}');
let text: string = "";
let joined: string = "";
const parts: string[] = [];
const byName = new Map<string, string>();
const first: string = src.s as string;
for (let i = 0; i < 40; i++) {
  text = JSON.stringify({ i, src });
  joined = (src.list as any).join("-");
  const s: string = src.s as string;
  if (i % 10 === 0) { parts.push(s + i); parts.push(JSON.stringify([i], null, 2)); byName.set(s + i, JSON.stringify(src, ["s"])); }
}
console.log(first, text, joined);
console.log(parts.join("|"));
console.log(byName.get("hello30"), byName.size);
"#;
    let expected = "hello {\"i\":39,\"src\":{\"s\":\"hello\",\"list\":[1,2,3]}} 1-2-3\n\
hello0|[\n  0\n]|hello10|[\n  10\n]|hello20|[\n  20\n]|hello30|[\n  30\n]\n\
{\"s\":\"hello\"} 4\n";
    let env = [("THAW_ARENA_STRESS", "1"), ("THAW_ARENA_POISON", "1"), ("THAW_ARENA_CHECK_SWEEP", "1")];
    assert_eq!(converted_strings_run("kept", source, &env), expected);
}

#[cfg(target_os = "linux")]
#[test]
fn dropped_converted_strings_do_not_accumulate() {
    let source = r#"import { readFileSync } from "node:fs";
function rssKiB(): number { return Number(readFileSync("/proc/self/status", "utf8").split("VmRSS:")[1].split("kB")[0]); }
const src: any = JSON.parse('{"s":"hello","list":[1,2,3]}');
let total = 0;
let before = 0;
for (let i = 0; i < 600000; i++) {
  if (i === 100000) before = rssKiB();
  const s: string = src.s as string;
  total += s.length + JSON.stringify(src).length + ((src.list as any).join(",") as string).length;
}
console.log(total, rssKiB() - before < 12 * 1024);
"#;
    // Three leaked strings per iteration would add more than 20 MB over the last 500k iterations.
    assert_eq!(converted_strings_run("dropped", source, &[]), "22800000 true\n");
}
