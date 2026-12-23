// A native Error thrown into JavaScript is released once neither side refers to it, and keeps its
// identity (and what JavaScript added to it) while one does. Expected output is Node v22's.
#[test]
fn errors_thrown_into_javascript_are_released() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-thrown_native_error_release-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"const keep: any = new Function("const kept = []; return { add(g) { try { g() } catch (e) { e.fn = e.fn || (() => e.message); kept.push(e) } }, check() { return kept.map(e => e.fn() + ':' + e.code).join() + ' ' + (kept[0] === kept[1]) } }")();
const call: any = new Function('g', "try { g() } catch (e) { return e.code }");
const held: any = new Error('held');
held.code = 'H';
const rethrow = () => { throw held; };
keep.add(rethrow);
let n = 0;
let bad = 0;
const thrower = () => { const e: any = new Error('same'); if (n % 2) e.code = 'odd'; throw e; };
for (let i = 0; i < 20000; i++) {
  n = i;
  if (call(thrower) !== (i % 2 ? 'odd' : undefined)) bad++;
}
keep.add(rethrow);
console.log(bad, keep.check());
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
        "0 held:H,held:H true\n"
    );
    let stats = String::from_utf8_lossy(&result.stderr);
    let live: usize = stats
        .split("live_after_reset=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no arena stats: {stats}"));
    // ~470 KB when every thrown Error was kept
    assert!(live < 100_000, "{stats}");
    let _ = std::fs::remove_dir_all(dir);
}
