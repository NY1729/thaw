// Round-3 diff contracts; expected output recorded from Node 22.

#[test]
fn array_from_length_source_with_any_mapper_param_stays_native() {
    let source = r#"function main(): void {
  const a = Array.from({ length: 9 }, (_: any, i: number) => i * 1000);
  console.log(a.length, a);
}"#;
    assert_eq!(
        compile_and_run(source, "r3_array_from_any_mapper"),
        "9 [\n     0, 1000, 2000,\n  3000, 4000, 5000,\n  6000, 7000, 8000\n]\n"
    );
}

#[test]
fn get_prototype_of_builtin_containers_is_the_shared_prototype() {
    let source = r#"function main(): void {
  console.log(Object.getPrototypeOf([]) === Array.prototype, Reflect.getPrototypeOf({}) === Object.prototype);
  console.log(Object.getPrototypeOf(new Map()) === Map.prototype);
}"#;
    assert_eq!(compile_and_run(source, "r3_get_prototype_of"), "true true\ntrue\n");
}

/// `groups` is built on the first read: a read before and after an arena reset (a long allocation loop) must see a
/// live object with the null prototype, never the Json an earlier reset destroyed.
#[test]
fn regex_groups_survive_an_arena_reset_and_keep_their_null_prototype() {
    let source = r#"function main(): void {
  const re = /(?<y>\d{4})-(?<m>\d{2})/;
  const early = re.exec("on 2026-12 ok")!;
  console.log(early.groups === early.groups, early.groups!.y);
  const late = re.exec("2001-02")!;
  for (let i = 0; i < 300000; i++) { const t = "pad" + i + "-" + i; if (t.length < 0) console.log(t); }
  /(?<z>q)/.exec("q");
  console.log(early.groups!.y, early.groups!.m, late.groups!.y, early.groups === early.groups);
  console.log(late.groups);
  console.log(early);
}"#;
    assert_eq!(
        compile_and_run(source, "r3_regex_groups_reset"),
        "true 2026\n2026 12 2001 true\n[Object: null prototype] { y: '2001', m: '02' }\n[\n  '2026-12',\n  '2026',\n  '12',\n  index: 3,\n  input: 'on 2026-12 ok',\n  groups: [Object: null prototype] { y: '2026', m: '12' }\n]\n"
    );
}

#[test]
fn group_by_and_regex_groups_have_null_prototypes() {
    let source = r#"function main(): void {
  console.log(Object.groupBy([1, 2, 3], (x: number) => (x % 2 ? "a" : "b")));
  console.log("x".match(/(?<n>x)/)!.groups);
}"#;
    assert_eq!(
        compile_and_run(source, "r3_null_proto"),
        "[Object: null prototype] { a: [ 1, 3 ], b: [ 2 ] }\n[Object: null prototype] { n: 'x' }\n"
    );
}

#[test]
fn r3_class_identity_survives_arena_resets_for_instanceof_and_method_calls() {
    let source = r##"class Base { constructor(public n: number) {} get(): number { return this.n; } }
class Leaf extends Base { tag(): string { return "leaf" + this.n; } }
async function main(): Promise<void> {
  const keep = new Leaf(7);
  const plain: any = { n: 1 };
  let ok = 0;
  for (let i = 0; i < 30; i++) {
    const churn: Leaf[] = [];
    for (let j = 0; j < 200; j++) churn.push(new Leaf(j));
    await new Promise<void>((resolve) => setTimeout(resolve, 1));
    if (keep instanceof Leaf && keep instanceof Base && !(plain instanceof Base) && keep.get() === 7 && keep.tag() === "leaf7" && churn[199].tag() === "leaf199") ok++;
  }
  console.log(ok, keep instanceof Leaf, keep.tag(), new Leaf(3).get());
}"##;
    assert_eq!(
        compile_and_run(source, "r3_class_identity_survives_arena_resets"),
        "30 true leaf7 3\n"
    );
}
