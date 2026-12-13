#[test]
fn process_active_resources_and_node_error_strings_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-process_active_resources-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const info = () => '[' + process.getActiveResourcesInfo().filter((t: string) => t === 'Timeout' || t === 'Immediate').join() + ']';
console.log(info());
const t = setTimeout(() => {}, 1000);
const i = setInterval(() => {}, 1000);
const u = setTimeout(() => {}, 1000);
u.unref();
console.log(info());
const im = setImmediate(() => {});
console.log(info());
clearImmediate(im);
clearTimeout(t);
clearInterval(i);
console.log(info());
try { process.setSourceMapsEnabled(1 as any); } catch (e: any) { console.log(String(e)); }
try { throw Object.assign(new Error('x'), { code: 'ERR_FOO' }); } catch (e: any) { console.log(String(e)); }
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "[]\n[Timeout,Timeout]\n[Timeout,Timeout,Immediate]\n[]\nTypeError [ERR_INVALID_ARG_TYPE]: The \"enabled\" argument must be of type boolean. Received type number (1)\nError: x\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
