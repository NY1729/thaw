/// `process.exitCode`, `process.exit`, `process.hrtime` and `process.emitWarning` validate their arguments like Node 22
/// (ERR_INVALID_ARG_TYPE / ERR_OUT_OF_RANGE) instead of accepting anything.
#[test]
fn process_members_validate_their_arguments() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-process-validation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"function t(f: () => any): void {
  try { f(); console.log("OK"); } catch (e: any) { console.log(e.constructor.name, e.code, e.message); }
}
const p: any = process;
t(() => { p.exitCode = "x"; });
t(() => { p.exitCode = 1.5; });
t(() => p.exit("x"));
t(() => p.exit(1.5));
t(() => p.hrtime(1));
t(() => p.hrtime([1]));
t(() => p.hrtime([1, 2, 3]));
t(() => p.emitWarning(5));
t(() => { p.exitCode = "3"; });
t(() => { p.exitCode = null; });
console.log(p.exitCode);
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "TypeError ERR_INVALID_ARG_TYPE The \"code\" argument must be of type number. Received type string ('x')\n\
RangeError ERR_OUT_OF_RANGE The value of \"code\" is out of range. It must be an integer. Received 1.5\n\
TypeError ERR_INVALID_ARG_TYPE The \"code\" argument must be of type number. Received type string ('x')\n\
RangeError ERR_OUT_OF_RANGE The value of \"code\" is out of range. It must be an integer. Received 1.5\n\
TypeError ERR_INVALID_ARG_TYPE The \"time\" argument must be an instance of Array. Received type number (1)\n\
RangeError ERR_OUT_OF_RANGE The value of \"time\" is out of range. It must be 2. Received 1\n\
RangeError ERR_OUT_OF_RANGE The value of \"time\" is out of range. It must be 2. Received 3\n\
TypeError ERR_INVALID_ARG_TYPE The \"warning\" argument must be of type string or an instance of Error. Received type number (5)\n\
OK\n\
OK\n\
undefined\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
