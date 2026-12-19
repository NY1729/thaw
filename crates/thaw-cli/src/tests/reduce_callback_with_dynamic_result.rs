// A reducer whose result is lowered dynamic (the promises' `resolve` went to an `any` parameter) must still leave a
// number accumulator a number. Expected output was produced by Node 22.

#[test]
fn reduce_over_promise_all_results_with_a_typed_any_feeder() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-reduce-dynamic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("feed.ts"),
        "export function feed(cb: any): void { setTimeout((): void => { cb(JSON.parse('{\"count\":3}')); }, 1); }\n",
    )
    .unwrap();
    let entry = dir.join("main.mjs");
    std::fs::write(
        &entry,
        r#"import { feed } from "./feed.ts";
const results = await Promise.all([1, 2].map(() => new Promise((resolve) => { feed(resolve); })));
console.log(results.reduce((s, r) => s + r.count, 0), results.reduce((s, r) => s + 1, 10), results.reduce((s, r) => "x" + r.count, ""));
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).current_dir(&dir).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(String::from_utf8_lossy(&result.stdout), "6 12 x3\n");
}
