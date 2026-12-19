// A dynamic (`any`) read returned as `T | undefined`: a missing value is `undefined`, not a NaN conversion of it.
// Expected output was produced by Node 22 running the same program.

#[test]
fn any_read_returned_as_optional_keeps_undefined_for_generic_and_plain_classes() {
    let source = r#"class R<T> {
  d: any = {};
  get(k: string): T | undefined { return this.d[k]; }
}
class S {
  d: any = {};
  get(k: string): number | undefined { return this.d[k]; }
}
const r = new R<number>();
console.log(r.get("zz"));
r.d["a"] = 5;
console.log(r.get("a"));
const s = new S();
console.log(s.get("zz"));
s.d["a"] = 5;
console.log(s.get("a"));
const rs = new R<string>();
console.log(rs.get("zz"));
"#;
    assert_eq!(
        build_and_run_js("any_to_optional", "main.ts", source, None),
        "undefined\n5\nundefined\n5\nundefined\n"
    );
}
