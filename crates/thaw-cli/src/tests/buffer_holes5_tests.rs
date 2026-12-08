#[test]
fn buffer_inspect_parent_alias_and_dynamic_compare_offsets_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_inspect_parent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import assert from "assert";
import { inspect } from "util";
const a = Buffer.from([1, 2, 3]);
const b = Buffer.from([3, 2, 1]);
assert.throws(() => a.compare(b, 0, { valueOf: () => 2 } as unknown as number), { code: "ERR_INVALID_ARG_TYPE" });
assert.throws(() => a.compare(b, 0, null as unknown as number), { code: "ERR_INVALID_ARG_TYPE" });
const ab = new ArrayBuffer(4);
const buf = Buffer.from(ab);
console.log(buf.parent === buf.buffer, buf.buffer === ab);
console.log(inspect(Buffer.alloc(0)), inspect(Buffer.from("hi")));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true true\n<Buffer > <Buffer 68 69>\n");
    let _ = std::fs::remove_dir_all(dir);
}
