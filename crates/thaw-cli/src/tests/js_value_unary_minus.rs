#[test]
fn unary_minus_on_a_live_value_follows_its_runtime_type() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-js_value_unary_minus-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as buffer from 'node:buffer';
import { SlowBuffer } from 'node:buffer';
const b: any = buffer;
console.log(-b.Buffer.poolSize, typeof -b.Buffer.poolSize);
console.log(-b.kStringMaxLength, -b.constants.MAX_LENGTH);
const m: any = new Map<string, any>([['k', 7n]]);
console.log(-m.get('k'), typeof -m.get('k'));
const o: any = new Map<string, any>([['s', '9'], ['z', 0]]);
console.log(-o.get('s'), typeof -o.get('s'));
console.log(Object.is(-o.get('z'), -0));
console.log(+o.get('s'));
try { SlowBuffer(-b.Buffer.poolSize); } catch (e: any) { console.log(e.code, e.message); }
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "-8192 number\n-536870888 -9007199254740991\n-7n bigint\n-9 number\ntrue\n9\nERR_OUT_OF_RANGE The value of \"size\" is out of range. It must be >= 0 && <= 9007199254740991. Received -8192\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
