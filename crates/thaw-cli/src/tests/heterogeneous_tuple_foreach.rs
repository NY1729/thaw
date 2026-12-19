// `forEach` over an array literal of mixed native values (a URL, a Date, a Map, an iterator) iterates it as an `any`
// array. Expected output was produced by Node 22.
#[test]
fn for_each_over_a_tuple_of_mixed_native_values() {
    let source = r#"const url = new URL('http://example.org');
const it = url.searchParams.entries();
const t = [new Date(0), new Map<string, number>(), url, it, 'x', 3];
t.forEach((p) => console.log(typeof p, p instanceof Date));
const pairs = [[url, 'URL'], [it, 'IT']];
pairs.forEach(([obj, e]) => console.log(typeof obj, e));
"#;
    assert_eq!(
        build_and_run_js("tuple_foreach_mixed", "main.ts", source, None),
        "object true\nobject false\nobject false\nobject false\nstring false\nnumber false\nobject URL\nobject IT\n"
    );
}
