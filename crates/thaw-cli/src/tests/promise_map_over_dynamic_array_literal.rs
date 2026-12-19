// `[..].map(cb)` where cb returns a promise stays a native Promise array even when the literal's elements flow into an
// `any` slot (which gives the literal dynamic storage). Expected output was produced by Node 22.

#[test]
fn map_to_promises_over_an_array_literal_with_dynamic_storage() {
    let source = r#"class W {
  constructor(a, o) { this.o = o; }
  once(e, l) { setTimeout(() => l(this.o.d.n * 10), 1); return this; }
}
const ps = [1, 2].map((n) => new Promise((resolve) => {
  const w = new W(0, { d: { n } });
  w.once("m", resolve);
}));
console.log(await Promise.all(ps));
"#;
    assert_eq!(
        build_and_run_js("promise_map_dynamic_literal", "main.mjs", source, None),
        "[ 10, 20 ]\n"
    );
}

#[test]
fn map_to_promises_over_a_variable_with_destructured_parameters() {
    let source = r#"class W {
  constructor(a, o) { this.o = o; }
  once(e, l) { setTimeout(() => l({ idx: this.o.d.idx, sum: this.o.d.lo + this.o.d.hi }), 1); return this; }
}
const ranges = [[0, 5], [5, 10]];
const results = await Promise.all(ranges.map(([lo, hi], idx) => new Promise((resolve) => {
  new W(0, { d: { lo, hi, idx } }).once("m", resolve);
})));
results.sort((a, b) => a.idx - b.idx);
for (const r of results) console.log(r);
"#;
    assert_eq!(
        build_and_run_js("promise_map_dynamic_variable", "main.mjs", source, None),
        "{ idx: 0, sum: 5 }\n{ idx: 1, sum: 15 }\n"
    );
}
