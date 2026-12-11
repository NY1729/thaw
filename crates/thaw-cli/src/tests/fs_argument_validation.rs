// Node's own validation errors (code, name and message) for fs arguments. Expected output from node 22.
#[test]
fn fs_argument_errors_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-fs_argument_errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"import fs from 'fs';
const show = (f) => { try { f(); console.log('no throw'); } catch (e) { console.log(e.name, e.code, e.message); } };
show(() => fs.fchmodSync(false, 0o666));
show(() => fs.fchmodSync(-1, 0o666));
show(() => fs.fchmodSync(1, '123x'));
show(() => fs.fchownSync(1, 2 ** 32, 1));
show(() => fs.chownSync('x', NaN, 1));
show(() => fs.ftruncateSync(1, 'a'));
show(() => fs.writeSync(1, Buffer.alloc(2), 3));
show(() => fs.createReadStream('x', { start: 5, end: 1 }));
show(() => fs.createWriteStream('x', 5));
show(() => fs.readFileSync('x', { encoding: 'foo-8' }));
show(() => fs.exists('x'));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"TypeError ERR_INVALID_ARG_TYPE The "fd" argument must be of type number. Received type boolean (false)
RangeError ERR_OUT_OF_RANGE The value of "fd" is out of range. It must be >= 0 && <= 2147483647. Received -1
TypeError ERR_INVALID_ARG_VALUE The argument 'mode' must be a 32-bit unsigned integer or an octal string. Received '123x'
RangeError ERR_OUT_OF_RANGE The value of "uid" is out of range. It must be >= -1 && <= 4294967295. Received 4294967296
RangeError ERR_OUT_OF_RANGE The value of "uid" is out of range. It must be an integer. Received NaN
TypeError ERR_INVALID_ARG_TYPE The "len" argument must be of type number. Received type string ('a')
RangeError ERR_OUT_OF_RANGE The value of "offset" is out of range. It must be <= 2. Received 3
RangeError ERR_OUT_OF_RANGE The value of "start" is out of range. It must be <= "end" (here: 1). Received 5
TypeError ERR_INVALID_ARG_TYPE The "options" argument must be one of type string or object. Received type number (5)
TypeError ERR_INVALID_ARG_VALUE The argument 'encoding' is invalid encoding. Received 'foo-8'
TypeError ERR_INVALID_ARG_TYPE The "cb" argument must be of type function. Received undefined
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}
