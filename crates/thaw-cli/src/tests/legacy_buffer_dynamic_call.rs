#[test]
fn legacy_buffer_call_with_a_dynamic_number_and_tilde_on_any() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-legacy_buffer_dynamic_call-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as buffer from 'node:buffer';
const b: any = buffer;
const tryIt = (f: () => any) => { try { const r = f(); console.log('ok', r.length); } catch (e: any) { console.log(e.name, e.code); } };
tryIt(() => Buffer(-b.Buffer.poolSize));
tryIt(() => Buffer(b.kMaxLength + 1));
tryIt(() => Buffer(NaN));
tryIt(() => Buffer(4 + b.constants.MAX_LENGTH * 0));
const s: any = JSON.parse('"abc"');
tryIt(() => Buffer(s));
const x: any = JSON.parse('-5');
console.log(~x, ~b.Buffer.poolSize);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "RangeError ERR_OUT_OF_RANGE\nRangeError ERR_OUT_OF_RANGE\nRangeError ERR_OUT_OF_RANGE\nok 4\nok 3\n4 -8193\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
