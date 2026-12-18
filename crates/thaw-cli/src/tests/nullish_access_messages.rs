/// Reading, writing and destructuring through a nullish `any` receiver throws V8's TypeError text
/// (null vs undefined, the property key, the destructured binding), also for computed and numeric keys.
#[test]
fn nullish_any_access_throws_v8_messages() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-nullish-access-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"function t(f: () => any): void {
  try { console.log("OK", String(f())); } catch (e: any) { console.log(e.constructor.name, e.message); }
}
const u: any = undefined;
const n: any = null;
const k = "key";
t(() => n[k]);
t(() => u[0]);
t(() => { u.x = 1; });
t(() => { n.x = 1; });
t(() => { n[k] = 1; });
t(() => { u[2] = 1; });
t(() => { const { a } = u; return a; });
t(() => { const { b } = n; return b; });
t(() => { const [c] = u; return c; });
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "TypeError Cannot read properties of null (reading 'key')\n\
TypeError Cannot read properties of undefined (reading '0')\n\
TypeError Cannot set properties of undefined (setting 'x')\n\
TypeError Cannot set properties of null (setting 'x')\n\
TypeError Cannot set properties of null (setting 'key')\n\
TypeError Cannot set properties of undefined (setting '2')\n\
TypeError Cannot destructure property 'a' of 'u' as it is undefined.\n\
TypeError Cannot destructure property 'b' of 'n' as it is null.\n\
TypeError u is not iterable\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
