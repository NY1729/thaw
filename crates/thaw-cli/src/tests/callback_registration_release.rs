// A closure passed into JavaScript as an `any` argument is released once JavaScript drops it, and stays
// callable while JavaScript keeps it. Expected output is Node v22's.
#[test]
fn closures_passed_into_javascript_are_released() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-callback_registration_release-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"const reg: any = new Function("const kept = []; return { add(f) { kept.push(f) }, run() { return kept.map(f => f()).join() } }")();
const call: any = new Function("g", "return g()");
const stored: any = () => 'stored';
reg.add(stored);
for (let i = 0; i < 3; i++) { const k = i; reg.add(() => 'k' + k); }
let sum = 0;
for (let i = 0; i < 20000; i++) { const k = i; sum += call(() => k); }
console.log(sum, reg.run(), call(stored));
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_STATS", "1")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "199990000 stored,k0,k1,k2 stored\n"
    );
    let stats = String::from_utf8_lossy(&result.stderr);
    let live: usize = stats
        .split("live_after_reset=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no arena stats: {stats}"));
    // ~310 KB when every registration was kept
    assert!(live < 100_000, "{stats}");
    let _ = std::fs::remove_dir_all(dir);
}
