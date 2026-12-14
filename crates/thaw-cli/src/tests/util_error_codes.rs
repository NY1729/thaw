#[test]
fn util_system_error_name_and_argument_errors_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-util_error_codes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import util from 'util';
const u: any = util;
const show = (label: string, f: () => any) => { try { const r = f(); console.log(label, typeof r === 'object' && r !== null ? JSON.stringify(r) : r); } catch (e: any) { console.log(label, 'THROW', e.name, e.code, e.message); } };
show('getSystemErrorName(5)', () => u.getSystemErrorName(5));
show('getSystemErrorName(-2)', () => u.getSystemErrorName(-2));
show('getSystemErrorName(a)', () => u.getSystemErrorName('a'));
show('getSystemErrorName()', () => u.getSystemErrorName());
show('getSystemErrorName(NaN)', () => u.getSystemErrorName(NaN));
show('getSystemErrorName(1.5)', () => u.getSystemErrorName(-1.5));
show('getSystemErrorMap', () => u.getSystemErrorMap().get(-2));
show('getSystemErrorMessage(-2)', () => u.getSystemErrorMessage(-2));
show('getSystemErrorMessage(5)', () => u.getSystemErrorMessage(5));
show('callbackify(1)', () => u.callbackify(1));
show('inherits(1,2)', () => u.inherits(1, 2));
show('inherits(f,null)', () => u.inherits(function () {}, null));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
getSystemErrorName(5) THROW RangeError ERR_OUT_OF_RANGE The value of "err" is out of range. It must be a negative integer. Received 5
getSystemErrorName(-2) ENOENT
getSystemErrorName(a) THROW TypeError ERR_INVALID_ARG_TYPE The "err" argument must be of type number. Received type string ('a')
getSystemErrorName() THROW TypeError ERR_INVALID_ARG_TYPE The "err" argument must be of type number. Received undefined
getSystemErrorName(NaN) THROW RangeError ERR_OUT_OF_RANGE The value of "err" is out of range. It must be a negative integer. Received NaN
getSystemErrorName(1.5) THROW RangeError ERR_OUT_OF_RANGE The value of "err" is out of range. It must be a negative integer. Received -1.5
getSystemErrorMap ["ENOENT","no such file or directory"]
getSystemErrorMessage(-2) no such file or directory
getSystemErrorMessage(5) THROW RangeError ERR_OUT_OF_RANGE The value of "err" is out of range. It must be a negative integer. Received 5
callbackify(1) THROW TypeError ERR_INVALID_ARG_TYPE The "original" argument must be of type function. Received type number (1)
inherits(1,2) THROW TypeError ERR_INVALID_ARG_TYPE The "superCtor.prototype" property must be of type object. Received undefined
inherits(f,null) THROW TypeError ERR_INVALID_ARG_TYPE The "superCtor" argument must be of type function. Received null
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}
