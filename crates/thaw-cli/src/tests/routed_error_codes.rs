#[test]
fn registry_builtin_errors_print_their_code_but_user_errors_do_not() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-routed_error_codes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import util from 'node:util';
const u: any = util;
try { new u.MIMEType('bad'); } catch (e: any) { console.log(String(e)); }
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
        "TypeError [ERR_INVALID_MIME_SYNTAX]: The MIME syntax for a type in \"bad\" is invalid\nError: x\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
