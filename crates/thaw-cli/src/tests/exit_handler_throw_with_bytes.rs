#[test]
fn throw_in_exit_handler_holding_a_zlib_buffer_exits_with_one_not_abort() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-exit_handler_throw-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import zlib from 'zlib';
const d = zlib.createDeflate();
const bufs: any[] = [];
d.on('readable', () => { let b; while ((b = d.read()) !== null) bufs.push(b); });
d.end('abc');
process.once('exit', function () { const e: any = new Error('in exit'); e.actual = bufs[0]; throw e; });
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    // Node 22 exits with code 1 and prints the error; the process must not abort (SIGABRT, no exit code).
    assert_eq!(result.status.code(), Some(1), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(String::from_utf8_lossy(&result.stderr).contains("in exit"));
    let _ = std::fs::remove_dir_all(dir);
}
