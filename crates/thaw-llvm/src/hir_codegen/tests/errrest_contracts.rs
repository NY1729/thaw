// Remaining Error-object gaps (cause printing, constructor options, stack on class instances,
// uncaught reporting, catch bindings). Expected output is real node 22 output
// (`node --experimental-strip-types`); stack frames are faked through `.stack` assignments so the
// expectations do not depend on file paths.

#[test]
fn errrest_cause_error_chain_nests_with_stacks() {
    let source = r#"function main(): void {
  const c1 = new Error("inner") as any;
  c1.stack = "Error: inner\n    at a (x:1:1)\n    at b (x:2:1)";
  const e1 = new Error("outer", { cause: c1 }) as any;
  e1.stack = "Error: outer\n    at c (x:3:1)\n    at b (x:2:1)";
  console.log(e1);
  console.log([e1]);
  console.log({ e: e1 });
  const e5 = new Error("nested", { cause: e1 }) as any;
  e5.stack = "Error: nested\n    at n (x:7:1)";
  console.log(e5);
  const e6 = new Error("withprop", { cause: c1 }) as any;
  e6.stack = "Error: withprop\n    at n (x:7:1)";
  e6.code = "E1";
  console.log(e6);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_cause_error_chain_nests_with_stacks"),
        "Error: outer\n    at c (x:3:1)\n    at b (x:2:1) {\n  [cause]: Error: inner\n      at a (x:1:1)\n      at b (x:2:1)\n}\n[\n  Error: outer\n      at c (x:3:1)\n      at b (x:2:1) {\n    [cause]: Error: inner\n        at a (x:1:1)\n        at b (x:2:1)\n  }\n]\n{\n  e: Error: outer\n      at c (x:3:1)\n      at b (x:2:1) {\n    [cause]: Error: inner\n        at a (x:1:1)\n        at b (x:2:1)\n  }\n}\nError: nested\n    at n (x:7:1) {\n  [cause]: Error: outer\n      at c (x:3:1)\n      at b (x:2:1) {\n    [cause]: Error: inner\n        at a (x:1:1)\n        at b (x:2:1)\n  }\n}\nError: withprop\n    at n (x:7:1) {\n  code: 'E1',\n  [cause]: Error: inner\n      at a (x:1:1)\n      at b (x:2:1)\n}\n"
    );
}

#[test]
fn errrest_cause_primitive_and_object_values_print_in_cause_slot() {
    let source = r#"function main(): void {
  const o: any = { code: 5 };
  const e2 = new Error("o2", { cause: o }) as any;
  e2.stack = "Error: o2\n    at c (x:3:1)";
  console.log(e2);
  const e3 = new Error("o3", { cause: "str" }) as any;
  e3.stack = "Error: o3\n    at c (x:3:1)";
  console.log(e3);
  const e4 = new Error("o4", { cause: 42 }) as any;
  e4.stack = "Error: o4\n    at c (x:3:1)";
  console.log([e4]);
  const e5 = new TypeError("o5", { cause: true }) as any;
  e5.stack = "TypeError: o5\n    at c (x:3:1)";
  console.log(e5);
  const e6 = new Error("o6", { cause: null }) as any;
  e6.stack = "Error: o6\n    at c (x:3:1)";
  console.log(e6);
  const e7 = new Error("o7", { cause: [1, "x"] }) as any;
  e7.stack = "Error: o7\n    at c (x:3:1)";
  console.log(e7);
  const e8 = new Error("o8", { cause: { a: { b: [1, 2] } } as any }) as any;
  e8.stack = "Error: o8\n    at c (x:3:1)";
  console.log(e8);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_cause_primitive_and_object_values_print_in_cause_slot"),
        "Error: o2\n    at c (x:3:1) {\n  [cause]: { code: 5 }\n}\nError: o3\n    at c (x:3:1) {\n  [cause]: 'str'\n}\n[\n  Error: o4\n      at c (x:3:1) {\n    [cause]: 42\n  }\n]\nTypeError: o5\n    at c (x:3:1) {\n  [cause]: true\n}\nError: o6\n    at c (x:3:1) {\n  [cause]: null\n}\nError: o7\n    at c (x:3:1) {\n  [cause]: [ 1, 'x' ]\n}\nError: o8\n    at c (x:3:1) {\n  [cause]: { a: { b: [Array] } }\n}\n"
    );
}

#[test]
fn errrest_cause_stackless_errors_print_bracketed() {
    let source = r#"function main(): void {
  const a = new Error("plain", { cause: "x" }) as any;
  a.stack = "Error: plain";
  console.log(a);
  const inner = new RangeError("deep") as any;
  inner.stack = "RangeError: deep";
  const b = new Error("wrap", { cause: inner }) as any;
  b.stack = "Error: wrap";
  console.log(b);
  console.log([b]);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_cause_stackless_errors_print_bracketed"),
        "[Error: plain] { [cause]: 'x' }\n[Error: wrap] { [cause]: [RangeError: deep] }\n[ [Error: wrap] { [cause]: [RangeError: deep] } ]\n"
    );
}

#[test]
fn errrest_aggregate_error_prints_cause_and_errors() {
    let source = r#"function main(): void {
  console.log(new AggregateError([new Error("a"), new TypeError("b")], "multi"));
  const one = new Error("a") as any;
  one.stack = "Error: a\n    at d (x:4:1)";
  const two = new TypeError("b") as any;
  two.stack = "TypeError: b\n    at e (x:5:1)";
  console.log(new AggregateError([one, two], "multi"));
  const ag2 = new AggregateError([1, "x"], "m2", { cause: "s" });
  console.log(ag2);
  console.log(ag2.cause, ag2.errors, ag2.message, ag2.name);
  const inner = new Error("why") as any;
  inner.stack = "Error: why\n    at w (x:6:1)";
  console.log(new AggregateError([1], "m3", { cause: inner }));
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_aggregate_error_prints_cause_and_errors"),
        "[AggregateError: multi] {\n  [errors]: [\n    Error: a\n        at main (input.ts:1:1),\n    TypeError: b\n        at main (input.ts:1:1)\n  ]\n}\n[AggregateError: multi] {\n  [errors]: [\n    Error: a\n        at d (x:4:1),\n    TypeError: b\n        at e (x:5:1)\n  ]\n}\n[AggregateError: m2] { [cause]: 's', [errors]: [ 1, 'x' ] }\ns [ 1, 'x' ] m2 AggregateError\n[AggregateError: m3] {\n  [cause]: Error: why\n      at w (x:6:1),\n  [errors]: [ 1 ]\n}\n"
    );
}

#[test]
fn errrest_error_options_accept_any_cause_value() {
    let source = r#"function main(): void {
  const e = new Error("m", { cause: "why" });
  console.log(e.cause, "cause" in e, Object.getOwnPropertyNames(e));
  const n = new Error("m", { cause: 42 }) as any;
  console.log(n.cause, typeof n.cause);
  const o = { code: 5 };
  const p = new Error("m", { cause: o }) as any;
  console.log(p.cause, p.cause.code, Object.keys(p));
  const arr = new Error("m", { cause: [1, 2] }) as any;
  console.log(arr.cause);
  const opts: any = { cause: "dyn" };
  const d = new TypeError("m", opts) as any;
  console.log(d.cause, d instanceof TypeError);
  const noCause = new Error("m", {}) as any;
  console.log(noCause.cause, "cause" in noCause, Object.getOwnPropertyNames(noCause));
  const none = new Error("m") as any;
  console.log(none.cause);
  const nested = new Error("m", { cause: new Error("in") }) as any;
  console.log(nested.cause.message, nested.cause instanceof Error);
  const callForm = Error("m", { cause: { k: 1 } }) as any;
  console.log(callForm.cause);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_error_options_accept_any_cause_value"),
        "why true [ 'stack', 'message', 'cause' ]\n42 number\n{ code: 5 } 5 []\n[ 1, 2 ]\ndyn true\nundefined false [ 'stack', 'message' ]\nundefined\nin true\n{ k: 1 }\n"
    );
}

#[test]
fn errrest_error_cause_property_semantics() {
    let source = r#"function main(): void {
  const e = new Error("x", { cause: { code: 5 } }) as any;
  console.log(e.cause, e.cause.code, Object.keys(e), Object.getOwnPropertyNames(e), "cause" in e);
  console.log(JSON.stringify(e), String(e), e.message);
  e.cause = 7;
  console.log(e.cause, Object.keys(e));
  delete e.cause;
  console.log("cause" in e, e.cause);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_error_cause_property_semantics"),
        "{ code: 5 } 5 [] [ 'stack', 'message', 'cause' ] true\n{} Error: x x\n7 []\nfalse undefined\n"
    );
}

#[test]
fn errrest_stack_on_record_with_declared_slot() {
    let source = r#"class M { x = 1; stack?: string; }
class N { name = "Custom"; message = "note"; stack: string = ""; }
function main(): void {
  const m = new M();
  console.log(m.stack);
  Error.captureStackTrace(m);
  console.log(typeof m.stack, (m.stack as string).split("\n")[0]);
  const n = new N();
  Error.captureStackTrace(n);
  console.log(n.stack.split("\n")[0]);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_stack_on_record_with_declared_slot"),
        "undefined\nstring Error\nCustom: note\n"
    );
}

#[test]
fn errrest_stack_on_record_without_slot_reads_undefined_until_captured() {
    let source = r#"class M { x = 1; }
class P { name = "Named"; message = "hello"; }
function main(): void {
  const m = new M();
  console.log(m.stack === undefined, typeof m.stack);
  Error.captureStackTrace(m);
  console.log(typeof m.stack, String(m.stack).split("\n")[0]);
  const p = new P();
  Error.captureStackTrace(p);
  console.log(String(p.stack).split("\n")[0]);
  const q = new M();
  q.stack = "custom";
  console.log(q.stack);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_stack_on_record_without_slot_reads_undefined_until_captured"),
        "true undefined\nstring Error\nNamed: hello\ncustom\n"
    );
}

#[test]
fn errrest_stack_on_error_subclass_instances() {
    let source = r#"class MyErr extends Error {
  constructor(msg: string) {
    super(msg);
    this.name = "MyErr";
    Error.captureStackTrace(this, MyErr);
  }
}
class Quiet extends Error {
  constructor(msg: string) { super(msg); }
}
class Named extends TypeError {
  constructor(msg: string) { super(msg); this.name = "Named"; }
}
function main(): void {
  const e = new MyErr("boom");
  console.log(typeof e.stack, e.stack.split("\n")[0]);
  console.log(String(e), e.message, e.name, e instanceof MyErr, e instanceof Error);
  const q = new Quiet("calm");
  console.log(q.stack.split("\n")[0]);
  q.name = "Renamed";
  console.log(q.stack.split("\n")[0], String(q));
  const n = new Named("lazy");
  console.log(n.stack.split("\n")[0]);
  n.message = "changed";
  console.log(n.stack.split("\n")[0]);
  Error.captureStackTrace(n);
  console.log(n.stack.split("\n")[0]);
  const s = new Quiet("custom");
  s.stack = "replaced";
  console.log(s.stack);
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_stack_on_error_subclass_instances"),
        "string MyErr: boom\nMyErr: boom boom MyErr true true\nError: calm\nError: calm Renamed: calm\nNamed: lazy\nNamed: lazy\nNamed: changed\nreplaced\n"
    );
}

#[test]
fn errrest_stack_survives_throw_of_subclass() {
    let source = r#"class MyErr extends Error {
  constructor(msg: string) {
    super(msg);
    this.name = "MyErr";
    Error.captureStackTrace(this, this.constructor);
  }
}
function main(): void {
  try { throw new MyErr("boom"); } catch (x: any) {
    console.log(String(x.stack).split("\n")[0], x.name, x instanceof MyErr);
  }
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_stack_survives_throw_of_subclass"),
        "MyErr: boom MyErr true\n"
    );
}

#[test]
fn errrest_catch_binding_writes() {
    let source = r#"function main(): void {
  try { throw new Error("boom"); } catch (e: any) {
    e.code = "E1";
    e.extra = { a: 1 };
    console.log(e.code, e.extra, Object.keys(e), e.message);
    console.log(JSON.stringify(e));
    e.code = "E2";
    console.log(e.code, e instanceof Error, e.message);
    delete e.extra;
    console.log("extra" in e, e.extra, Object.keys(e));
  }
  try { throw new TypeError("t"); } catch (e) {
    (e as any).status = 404;
    console.log((e as any).status, e instanceof TypeError, (e as Error).message);
  }
  try { throw new Error("boom"); } catch (e: any) {
    e.message = "changed";
    e.name = "Custom";
    console.log(String(e), e.message, e.name, Object.keys(e));
    e.stack = "my stack";
    console.log(e.stack);
  }
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_catch_binding_writes"),
        "E1 { a: 1 } [ 'code', 'extra' ] boom\n{\"code\":\"E1\",\"extra\":{\"a\":1}}\nE2 true boom\nfalse undefined [ 'code' ]\n404 true t\nCustom: changed changed Custom [ 'name' ]\nmy stack\n"
    );
}

#[test]
fn errrest_json_stringify_error_subclass_instances() {
    let source = r#"class AppError extends Error {
  constructor(msg: string) { super(msg); this.name = "AppError"; }
}
class Coded extends Error {
  code: number;
  constructor(msg: string, code: number) { super(msg); this.code = code; }
}
class Plain extends Error {
  constructor(msg: string) { super(msg); }
}
function main(): void {
  const a = new AppError("bad");
  console.log(JSON.stringify(a));
  console.log(JSON.stringify({ err: a }));
  console.log(JSON.stringify([a]));
  console.log(Object.keys(a));
  const c = new Coded("bad", 3);
  console.log(JSON.stringify(c), JSON.stringify({ c }));
  const p = new Plain("bad");
  console.log(JSON.stringify(p), JSON.stringify([p, 1]));
  console.log(JSON.stringify(new Error("x")));
  console.log(JSON.stringify({ e: new TypeError("y") }));
  console.log(JSON.stringify([new Error("z"), 1]));
  const w: any = new Error("q");
  w.code = 1;
  console.log(JSON.stringify({ w }), JSON.stringify(w, null, 2));
  console.log(JSON.stringify(new AggregateError([1], "m")));
}
"#;
    assert_eq!(
        compile_and_run(source, "errrest_json_stringify_error_subclass_instances"),
        "{\"name\":\"AppError\"}\n{\"err\":{\"name\":\"AppError\"}}\n[{\"name\":\"AppError\"}]\n[ 'name' ]\n{\"code\":3} {\"c\":{\"code\":3}}\n{} [{},1]\n{}\n{\"e\":{}}\n[{},1]\n{\"w\":{\"code\":1}} {\n  \"code\": 1\n}\n{}\n"
    );
}

/// An uncaught throw exits 1 and reports `<inspected value>` on stderr. Node prints the source line
/// excerpt first (skipped here: a native binary has no source positions) and then the value the
/// way `util.inspect` shows it; an Error with a `cause` or own properties prints in the same
/// nested form as `console.log` (without frames, so the header is bracketed like a stackless
/// Error in Node), and a plain Error stays `Name: message`.
#[test]
fn errrest_uncaught_throw_reports_inspected_value() {
    let cases: [(&str, &str, &str); 8] = [
        ("function main(): void { throw new Error(\"boom\"); }", "Error: boom\n", "error"),
        (
            "class AppError extends Error { constructor(m: string) { super(m); this.name = \"AppError\"; } }\nfunction main(): void { throw new AppError(\"bad\"); }",
            "AppError: bad\n",
            "subclass",
        ),
        ("function main(): void { throw \"plain string\"; }", "plain string\n", "string"),
        (
            "function main(): void { throw { code: 5, msg: \"obj\" }; }",
            "{ code: 5, msg: 'obj' }\n",
            "object",
        ),
        ("function main(): void { throw 42; }", "42\n", "number"),
        ("function main(): void { throw null; }", "null\n", "null"),
        (
            "function main(): void { throw new TypeError(\"tt\", { cause: new Error(\"root\") }); }",
            "TypeError: tt {\n  [cause]: Error: root\n}\n",
            "cause",
        ),
        (
            "function main(): void { const e: any = new Error(\"withprops\"); e.code = \"E_X\"; throw e; }",
            "Error: withprops {\n  code: 'E_X'\n}\n",
            "props",
        ),
    ];
    for (source, expected, label) in cases {
        let (stdout, stderr, code) = compile_and_run_failing(source, &format!("errrest_uncaught_{label}"));
        assert_eq!(stdout, "", "{label}");
        assert_eq!(stderr, expected, "{label}");
        assert_eq!(code, Some(1), "{label}");
    }
}

#[test]
fn errrest_error_subclass_record_through_any_keeps_identity_and_props() {
    let source = r#"class CodeErr extends Error {
  code: string;
  constructor(m: string) { super(m); this.name = "CodeErr"; this.code = "E_CODE"; }
}
class Plain extends Error {}
function show(tag: string, x: any): void {
  console.log(tag, x.name, x.code, x instanceof Error, x instanceof CodeErr, String(x));
}
function main(): void {
  const r = new CodeErr("hi");
  const a: any = r;
  console.log(a.name, a.message, a.code, a instanceof Error, a instanceof CodeErr, Object.keys(a).join(","));
  const p: any = new Plain("p");
  console.log(p.name, p instanceof Error, p instanceof Plain);
  show("arg", r);
  show("fresh", new CodeErr("n"));
  const arr: any[] = [r];
  console.log("arr", arr[0].name, arr[0].code, arr[0] instanceof CodeErr);
  const grown: any[] = [];
  grown.push(r);
  console.log("push", grown[0].name, grown[0] instanceof CodeErr);
  const o: any = { e: r };
  console.log("obj", o.e.name, o.e instanceof CodeErr);
  const m = new Map<string, any>();
  m.set("k", r);
  console.log("map", m.get("k").name, m.get("k") instanceof CodeErr);
}"#;
    // Real node 22 output.
    assert_eq!(
        compile_and_run(source, "errrest_error_subclass_record_through_any"),
        "CodeErr hi E_CODE true true code,name\nError true true\n\
         arg CodeErr E_CODE true true CodeErr: hi\n\
         fresh CodeErr E_CODE true true CodeErr: n\n\
         arr CodeErr E_CODE true\n\
         push CodeErr true\n\
         obj CodeErr true\n\
         map CodeErr true\n"
    );
}

#[test]
fn json_stringify_direct_fields_match_node() {
    let source = r#"function main(): void {
  const holes = [1, , 3];
  const v = { z: NaN, nz: -0, s: "q\"\n\ud800", t: false, nest: { k: 0.1 }, holes, sa: ["a", ""], flags: [true], big: [1e300 * 1e10] };
  console.log(JSON.stringify(v));
}
"#;
    assert_eq!(
        compile_and_run(source, "json_stringify_direct_fields_match_node"),
        "{\"z\":null,\"nz\":0,\"s\":\"q\\\"\\n\\ud800\",\"t\":false,\"nest\":{\"k\":0.1},\"holes\":[1,null,3],\"sa\":[\"a\",\"\"],\"flags\":[true],\"big\":[null]}\n"
    );
}

#[test]
fn number_plus_any_holding_a_number_or_not_matches_node() {
    let source = r#"function main(): void {
  const o: any = JSON.parse("{\"n\":5,\"s\":\"x\",\"u\":null,\"b\":true,\"f\":0.1}");
  let t = 1; t += o.n; t += o.u; t += o.b; t += o.f; console.log(t);
  console.log(2 + o.n, o.n + 2, 2 + o.s, o.s + 2, 1 + o.missing, o.u + 1, 0.2 + o.f);
}
"#;
    assert_eq!(
        compile_and_run(source, "number_plus_any_holding_a_number_or_not_matches_node"),
        "7.1\n7 7 2x x2 NaN 1 0.30000000000000004\n"
    );
}

#[test]
fn number_plus_equals_any_field_matches_node() {
    let source = r#"function main(): void {
  const o: any = JSON.parse("{\"n\":5,\"u\":null,\"length\":7,\"size\":2}");
  let t = 0; t += o.n; t += o.length; t += o.size; t += o.u; console.log(t);
  let m = 0; m += o.missing; console.log(m);
  const g: any = {}; let calls = 0; Object.defineProperty(g, "v", { get() { calls++; return 9; } });
  let w = 0; w += g.v; w += g.v; console.log(w, calls);
  const nul: any = null; let z = 0; try { z += nul.x; } catch (e) { console.log("threw", z); }
}
"#;
    assert_eq!(
        compile_and_run(source, "number_plus_equals_any_field_matches_node"),
        "14\nNaN\n18 2\nthrew 0\n"
    );
}

#[test]
fn number_of_an_any_field_matches_node() {
    let source = r#"function main(): void {
  const o: any = JSON.parse("{\"n\":5,\"s\":\"8\",\"u\":null,\"length\":7,\"o\":{\"k\":2}}");
  console.log(o.n * 2, o.s * 2, o.u * 2, o.length * 1, o.missing * 1, o.o.k - 1, o.n > 3, -o.n);
  const g: any = {}; let gets = 0; Object.defineProperty(g, "v", { get() { gets++; return 9; } }); console.log(g.v - 1, gets);
  const nul: any = undefined; try { console.log(nul.x * 1); } catch (e) { console.log((e as Error).message); }
}
"#;
    assert_eq!(
        compile_and_run(source, "number_of_an_any_field_matches_node"),
        "10 16 0 7 NaN 1 true -5\n8 1\nCannot read properties of undefined (reading 'x')\n"
    );
}

/// The integer form of a loop must give the node results, at and outside its entry conditions.
#[test]
fn integer_loops_match_node_at_their_limits() {
    let source = r#"function a(n: number): number { let h = 0; for (let i = 0; i < n; i++) { h = (h + i * 7) % 1000003; } return h; }
function inclusive(n: number): number { let h = 1; for (let i = 0; i <= n; i += 2) { h = (h * 31 + i) % 1000000007; } return h; }
function two(n: number): number { let x = 1; let y = 2; for (let i = 0; i < n; i++) { x = (x * 48271 + y) % 2147483647; y = (y + x * x) % 65521; } return x * 100000 + y; }
function start(h: number, i0: number, n: number): number { let k = h; let i = i0; while (i < n) { k = (k + i) % 97; i++; } return k; }
function signed(h: number, n: number): number { let k = h; for (let i = 0; i < n; i++) { k = (k + i * 0) % 5; } return 1 / k; }
function after(n: number): number { let h = 0; let i = 0; for (i = 0; i < n; i++) { h = (h + 1) % 10; } return i * 1000 + h; }
function main(): void {
  for (const n of [0, 1, 10, 2.5, -3, NaN, 100000]) console.log(a(n), inclusive(n), two(n), after(n));
  console.log(inclusive(7), a(3000000));
  console.log(start(0, 0, 10), start(-5, 0, 10), start(1.5, 0, 10), start(96, 0.5, 10), start(200, 3, 10), start(5, -4, 3), start(NaN, 0, 3), start(0, 2 ** 53 - 2, 2 ** 53 - 1));
  console.log(signed(-0, 3), signed(0, 3), signed(-0, 0), signed(4, 2));
}
"#;
    assert_eq!(
        compile_and_run(source, "integer_loops_match_node_at_their_limits"),
        "0 31 100002 0\n0 31 4827328166 1001\n315 889475911 113723580402340 10000\n21 963 86874611265488 3003\n0 1 100002 0\n0 1 100002 0\n545003 578286493 201162782556646 100000000\n925573 315\n45 40 46.5 49 48 -2 NaN 30\nInfinity Infinity -Infinity 0.25\n"
    );
}

/// A read out of a native `JSON.parse` result shares it: writes through the local reach the parsed value.
#[test]
fn a_local_read_out_of_a_parse_result_stays_shared() {
    let source = r#"function main(): void {
  const items: any = JSON.parse("[{\"id\":1,\"tags\":[\"a\"],\"o\":{\"n\":2}},{\"id\":2,\"tags\":[],\"o\":{\"n\":3}}]");
  const it = items[0]; const tags: any = it.tags; let o = it.o;
  it.id = 10; tags.push("b"); o.n = 7; console.log(items[0].id, items[0].tags.length, items[0].o.n, it === items[0], tags === it.tags);
  o = items[1].o; o.n += 1; console.log(items[1].o.n, JSON.stringify(items));
  const t = it.toString; console.log(typeof t, it.hasOwnProperty("id"), typeof it.constructor, String(it), Object.keys(it).join(), Array.isArray(tags));
  const miss = items[5]; console.log(miss, typeof miss);
  for (const x of items) { x.id++; } console.log(items[0].id, items[1].id, tags.map((v: any) => v + "!").join(), items);
}
"#;
    assert_eq!(
        compile_and_run(source, "a_local_read_out_of_a_parse_result_stays_shared"),
        "10 2 7 true true\n4 [{\"id\":10,\"tags\":[\"a\",\"b\"],\"o\":{\"n\":7}},{\"id\":2,\"tags\":[],\"o\":{\"n\":4}}]\nfunction true function [object Object] id,tags,o true\nundefined undefined\n11 3 a!,b! [\n  { id: 11, tags: [ 'a', 'b' ], o: { n: 7 } },\n  { id: 3, tags: [], o: { n: 4 } }\n]\n"
    );
}

/// A loop that only reads a `number[]`, also out of range, needs no allocation poll.
#[test]
fn summing_a_number_array_keeps_its_results() {
    let source = r#"function sum(a: number[], n: number): number { let s = 0; for (let i = 0; i < n; i++) s += a[i]; return s; }
function main(): void {
  const a: number[] = []; for (let i = 0; i < 1000; i++) a.push(i);
  let total = 0; for (let k = 0; k < 100; k++) total += sum(a, a.length);
  console.log(total, sum(a, 1001), sum(a, 0));
}
"#;
    assert_eq!(
        compile_and_run(source, "summing_a_number_array_keeps_its_results"),
        "49950000 NaN 0\n"
    );
}

/// The length of a field of an `any` is read from the object, and every other kind of value as before.
#[test]
fn length_of_a_field_of_an_any_matches_node() {
    let source = r####"function main(): void {
  const o: any = JSON.parse("{\"s\":\"ab\",\"u\":\"😀é\",\"e\":\"\",\"a\":[1,2,3],\"o\":{\"length\":9},\"n\":5,\"b\":true,\"z\":null,\"nl\":\"\\n\\n\",\"é\":\"xyz\",\"length\":\"four\",\"size\":\"q\"}");
  let t = 0; t += o.s.length; t += o.u.length; t += o.e.length; t += o.a.length; t += o.o.length; t += o.nl.length; t += o["é"].length; t += o.length.length; t += o.size.length; console.log(t);
  console.log(o.s.length * 1, o.n.length * 1, o.b.length * 1, o.missing?.length * 1, o.a.length - 1, o.u.length * 2);
  const u: any = undefined; for (const f of [() => u.a.length * 1, () => o.z.length * 1, () => o.missing.length * 1]) { try { console.log(f()); } catch (e) { console.log((e as Error).message); } }
  const g: any = {}; let gets = 0; Object.defineProperty(g, "v", { get() { gets++; return "hey"; } }); console.log(g.v.length * 1, gets);
  const x: any = {}; x.s = Symbol("abc"); x.d = new Date(0); x.m = new Map(); x.f = (a: any, b: any) => 1; console.log(x.s.length * 1, x.d.length * 1, x.m.length * 1, x.f.length * 1);
}
"####;
    assert_eq!(
        compile_and_run(source, "length_of_a_field_of_an_any_matches_node"),
        "27\n2 NaN NaN NaN 2 6\nCannot read properties of undefined (reading 'a')\nCannot read properties of null (reading 'length')\nCannot read properties of undefined (reading 'length')\n3 1\nNaN NaN NaN 2\n"
    );
}

/// `any + any` of two stored numbers is added directly, in the same observable order as before.
#[test]
fn adding_two_stored_numbers_matches_node() {
    let source = r####"function main(): void {
  const o: any = JSON.parse("{\"a\":1,\"b\":2.5,\"s\":\"x\",\"n\":null,\"t\":true,\"arr\":[1,2],\"o\":{\"k\":1},\"name\":\"ab\",\"inf\":1e999,\"z\":-0}");
  console.log(o.a + o.b, o.a + o.s, o.s + o.a, o.a + o.n, o.a + o.t, o.a + o.arr, o.a + o.o.k, o.a + o.missing, o.a + o.name.length, o.a + o.b + o.arr.length);
  console.log(o.inf + -o.inf, o.inf + o.a, o.z + o.z, 1 / (o.z + o.z), typeof (o.a + o.b), typeof (o.a + o.s));
  let it: any = o; const f = (): any => { it = { a: 100 }; return 1; }; console.log(f() + it.a);
  it = o; const g: any = {}; let gets = 0; Object.defineProperty(g, "v", { get() { gets++; it = { a: 7 }; return 1; } }); console.log(g.v + it.a, gets);
  it = o; console.log(g.v + o.a, it.a + g.v, gets, o.a + g.v);
  const u: any = undefined; for (const h of [() => u.a + o.a, () => o.a + u.a, () => o.n.x + o.a]) { try { console.log(h()); } catch (e) { console.log((e as Error).message); } }
}
// 25665
// 4510
"####;
    assert_eq!(
        compile_and_run(source, "adding_two_stored_numbers_matches_node"),
        "3.5 1x x1 1 2 11,2 2 NaN 3 5.5\nNaN Infinity -0 -Infinity number string\n101\n8 1\n2 8 3 2\nCannot read properties of undefined (reading 'a')\nCannot read properties of undefined (reading 'a')\nCannot read properties of null (reading 'x')\n"
    );
}

/// The general `+` behind the stored-number fast path takes its operands as arguments and reads the same values.
#[test]
fn adding_beyond_two_stored_numbers_matches_node() {
    let source = r####"function main(): void {
  const o: any = JSON.parse("{\"a\":1,\"s\":\"x\",\"n\":null,\"name\":\"ab\",\"d\":{\"id\":\"7\"}}");
  const rows: any = JSON.parse("[{\"id\":1},{\"id\":\"2\"},{\"id\":null},{}]");
  let any: any = o.a;
  for (let i = 0; i < rows.length; i++) any = any + rows[i].id;
  console.log(any, o.s + o.d.id, o.s + o.name.length, o.a + o.s, o.s + o.n, o.a + o.missing);
  const v: any = o.s; const w: any = o.d;
  console.log(o.a + v, v + v, o.a + w, w + o.a);
  let n = 0; for (let i = 0; i < 3; i++) n += rows[i].id === "2" ? 0 : o.name.length; console.log(n);
  let m = 10; m += o.a; m += o.n; const k: any = o.a; m += k; console.log(m);
  const u: any = undefined; try { console.log(o.s + u.id); } catch (e) { console.log((e as Error).message); }
}
"####;
    assert_eq!(
        compile_and_run(source, "adding_beyond_two_stored_numbers_matches_node"),
        "22nullundefined x7 x2 1x xnull NaN\n1x xx 1[object Object] [object Object]1\n4\n12\nCannot read properties of undefined (reading 'id')\n"
    );
}

/// `value.length` of an array or a string in an `any` is read without a box, and every other kind as before.
#[test]
fn length_of_an_any_array_or_string_matches_node() {
    let source = r####"function main(): void {
  const a: any = JSON.parse("[1,2,3]"); const s: any = JSON.parse("\"😀é\""); const e: any = JSON.parse("[\"\",[],{\"length\":7},{},5,true,null]");
  let n = 0; for (let i = 0; i < a.length; i++) n += a.length; console.log(n, a.length < 4, s.length * 2, a.length - a.length);
  for (let i = 0; i < 6; i++) { const v: any = e[i]; console.log(v.length * 1, v.length === 0); }
  a.push(4); a[9] = 1; console.log(a.length * 1); a.length = 2; console.log(a.length * 1, a.length + 1);
  const u: any = e[6]; try { console.log(u.length * 1); } catch (x) { console.log((x as Error).message); }
  const y: any = {}; y.s = Symbol("abc"); console.log(y.s.length * 1);
}
"####;
    assert_eq!(
        compile_and_run(source, "length_of_an_any_array_or_string_matches_node"),
        "9 true 6 0\n0 true\n0 true\n7 false\nNaN false\nNaN false\nNaN false\n10\n2 3\nCannot read properties of null (reading 'length')\nNaN\n"
    );
}

/// `number += array[index].field` peeks in the array, and reads everything else as before.
#[test]
fn adding_a_field_of_an_array_element_matches_node() {
    let source = r####"function main(): void {
  const items: any = JSON.parse("[{\"id\":1},{\"id\":2.5,\"length\":4},{\"name\":\"x\"},{\"id\":false},{\"id\":true},{\"id\":null},[7],\"abc\"]");
  for (let i = 0; i < items.length; i++) { let n = 10; try { n += items[i].id; console.log(i, n); } catch (e) { console.log(i, "threw"); } }
  let m = 0; m += items[0].id; m += items[1].length; m += items[6].length; m += items[7].length; console.log(m);
  const o: any = JSON.parse("{\"0\":{\"id\":3}}"); let k = 0; k += o[0].id; console.log(k);
  let gets = 0; const g: any = [{}]; Object.defineProperty(g[0], "v", { get() { gets++; return 5; } }); let s = 0; s += g[0].v; console.log(s, gets);
  for (const at of [1.5, -1, 100, NaN]) { let z = 0; try { z += items[at].id; console.log(z); } catch (e) { console.log((e as Error).message); } }
  const u: any = undefined; try { let z = 0; z += u[0].id; console.log(z); } catch (e) { console.log((e as Error).message); }
}
"####;
    assert_eq!(
        compile_and_run(source, "adding_a_field_of_an_array_element_matches_node"),
        "0 11\n1 12.5\n2 NaN\n3 10\n4 11\n5 10\n6 NaN\n7 NaN\n9\n3\n5 1\nCannot read properties of undefined (reading 'id')\nCannot read properties of undefined (reading 'id')\nCannot read properties of undefined (reading 'id')\nCannot read properties of undefined (reading 'id')\nCannot read properties of undefined (reading '0')\n"
    );
}

/// `number += a + b + c` of an `any` adds stored numbers without boxing a sum, and evaluates everything else.
#[test]
fn adding_a_chain_of_fields_into_a_number_matches_node() {
    let source = r####"function main(): void {
  const rows: any = JSON.parse("[{\"id\":1,\"name\":\"ab\",\"tags\":[1]},{\"id\":true,\"name\":\"c\",\"tags\":[]},{\"id\":2,\"tags\":[]},{\"id\":null,\"name\":[1,2,3],\"tags\":\"zz\"},{\"name\":\"\",\"tags\":[0]}]");
  for (let i = 0; i < rows.length; i++) {
    const it = rows[i]; let n = 100;
    try { n += it.id + it.name.length + it.tags.length; console.log(i, n); } catch (e) { console.log(i, (e as Error).name); }
  }
  let it: any = rows[0]; let m = 0; const bump = (): number => { m = 1000; return 1; };
  m += it.id + it.id; console.log(m);
  const g: any = {}; let gets = 0; Object.defineProperty(g, "v", { get() { gets++; it = { id: 50 }; return 5; } });
  let k = 0; k += g.v + it.id + it.id; console.log(k, gets);
  const o: any = JSON.parse("{\"a\":1,\"b\":2}"); let t = bump(); t += o.a + o.b + o.a + o.b; console.log(t, m);
}
"####;
    assert_eq!(
        compile_and_run(source, "adding_a_chain_of_fields_into_a_number_matches_node"),
        "0 104\n1 102\n2 TypeError\n3 105\n4 NaN\n2\n105 1\n7 1000\n"
    );
}

#[test]
fn adding_fields_of_a_const_any_passes_it_to_the_sum() {
    let source = r#"
        const top: any = JSON.parse('{"a":10,"b":20}');
        function main(): void {
            let t = 0; t += top.a + top.b; console.log(t);
            const items: any = JSON.parse('[{"a":1,"n":"xy"},{"a":null,"n":"x"},{"n":[]}]');
            let s = 0;
            for (let i = 0; i < 3; i++) { const it = items[i]; s += it.a + it.n.length; console.log(s, it.a); }
        }
    "#;
    assert_eq!(compile_and_run(source, "adding_fields_of_a_const_any_passes_it_to_the_sum"), "30\n3 1\n4 null\nNaN undefined\n");
}

#[test]
fn a_number_index_of_an_any_object_finds_its_js_key() {
    let source = r#"
        function main(): void {
            const o: any = JSON.parse('{"0":"a","1.5":"b","-1":"c","1e+21":"d"}');
            const keys = [0, -0, 1.5, -1, 1e21, 2];
            for (let i = 0; i < keys.length; i++) console.log(o[keys[i]]);
            const none: any = undefined;
            try { console.log(none[1.5]); } catch (e) { console.log((e as Error).message); }
        }
    "#;
    assert_eq!(
        compile_and_run(source, "a_number_index_of_an_any_object_finds_its_js_key"),
        "a\na\nb\nc\nd\nundefined\nCannot read properties of undefined (reading '1.5')\n"
    );
}

/// `const x = any[i]` only read from is released at the end of its block; whatever it gave out stays valid.
#[test]
fn values_read_from_a_released_element_stay_valid() {
    let source = r#"
        let kept: any = null;
        let self_: any = null;
        function main(): void {
            const items: any = JSON.parse('[{"a":1,"o":{"b":"x"}},{"a":2,"o":{"b":"y"}},{"a":3,"o":{"b":"z"}}]');
            const names: any[] = [];
            let s = 0;
            for (let i = 0; i < items.length; i++) {
                const it = items[i];
                it.a = it.a + 10;
                s += it.a;
                names.push(it.o);
                kept = it.o.b;
                if (i === 1) continue;
                console.log(it.a, it.o.b);
            }
            for (let i = 0; i < items.length; i++) { const it = items[i]; self_ = it; }
            for (let i = 0; i < items.length; i++) { const it = items[i]; names.push(() => it.a); }
            for (let i = 0; i < 2000; i++) { const it = items[i % 3]; s += it.a; }
            for (let i = 1; i < 2; i++) { function read() { return it.a; } const it = items[i]; names.push(read); }
            console.log(names[names.length - 1]());
            console.log(s, kept, self_.a, names[0].b, names[5](), JSON.stringify(items[0]));
        }
    "#;
    assert_eq!(
        compile_and_run(source, "values_read_from_a_released_element_stay_valid"),
        "11 x\n13 z\n12\n24035 z 13 x 13 {\"a\":11,\"o\":{\"b\":\"x\"}}\n"
    );
}

#[test]
fn the_length_of_an_any_string_counts_utf16_units() {
    let source = r#"
        function main(): void {
            const items: any = JSON.parse('[{"n":""},{"n":"abc"},{"n":"é€"},{"n":"😀a"}]');
            let s = 0;
            for (let i = 0; i < items.length; i++) { const it = items[i]; s += it.n.length; console.log(it.n.length, items[i].n["length"], s); }
        }
    "#;
    assert_eq!(
        compile_and_run(source, "the_length_of_an_any_string_counts_utf16_units"),
        "0 0 0\n3 3 3\n2 2 5\n3 3 8\n"
    );
}

#[test]
fn an_array_index_kept_as_an_integer_behaves_like_the_number() {
    let out = compile_and_run(
        r#"
        function main(): void {
            const a: number[] = [1, 2, 3, 4];
            let s = 0;
            for (let i = 0; i < a.length; i++) { s = s * 10 + a[i] + i / 4; }
            console.log(s);
            for (let i = 0; i < a.length; i++) { if (i === 1) { continue; } s += i; }
            console.log(s);
            let n = 0;
            for (let i = 0; i < a.length; i++) { i += 1; n = n * 10 + i; }
            console.log(n);
            for (let i = 0; i < a.length; i++) { if (a.length < 7) { a.push(i); } n = i; }
            console.log(n, a.length);
            let j = 0;
            for (; j < a.length; j++) { if (j === 2) { break; } }
            console.log(j);
        }
        "#,
        "integer_array_index",
    );
    assert_eq!(out, "1264.75\n1269.75\n13\n6 7\n2\n");
}

/// A `const` field read is released like an element; what was taken from it, and its source, stay valid.
#[test]
fn values_read_from_a_released_field_stay_valid() {
    let source = r#"
        let kept: any = null;
        function main(): void {
            const data: any = JSON.parse('{"user":{"name":"n","tags":["a","b"],"pet":{"age":3}},"list":[1,2]}');
            const out: any[] = [];
            let s = 0;
            for (let i = 0; i < 2000; i++) {
                const user = data.user;
                const tags = user.tags;
                const pet = user.pet;
                pet.age = pet.age + 1;
                s += tags.length + pet.age + user.name.length;
                if (i === 1999) { out.push(tags[1]); out.push(user.pet); kept = pet.age; }
            }
            for (let i = 0; i < 3; i++) { const list = data.list; const same = list; out.push(same); }
            const user = data.user;
            console.log(s, kept, out[0], out[1].age, out[2].length, user.tags.length, JSON.stringify(data.list));
        }
    "#;
    assert_eq!(
        compile_and_run(source, "values_read_from_a_released_field_stay_valid"),
        "2013000 2003 b 2003 2 2 [1,2]\n"
    );
}

/// A read that is only tested is released too; one whose value is taken by `&&`/`||` or `?:` is not.
#[test]
fn values_read_and_only_tested_are_released_safely() {
    let source = r#"
        function main(): void {
            const items: any = JSON.parse('[{"name":"n","tags":["a"],"o":{"v":1}},{"name":"","o":null}]');
            const kept: any[] = [];
            let s = "";
            for (let k = 0; k < 300; k++) for (let i = 0; i < items.length; i++) {
                const it = items[i];
                const n: any = it.name;
                const t: any = it.tags;
                const o: any = it.o;
                const p: any = it.o;
                const q: any = it.name;
                if (n && t) kept.push(1);
                if (!n || typeof t === "undefined" || o === null) kept.push(2);
                const z: any = p || "none";
                const w: any = q ? q : t;
                if (k === 299) s += JSON.stringify(z) + JSON.stringify(w) + ";";
            }
            console.log(s, kept.length);
        }
    "#;
    assert_eq!(
        compile_and_run(source, "values_read_and_only_tested_are_released_safely"),
        "{\"v\":1}\"n\";\"none\"undefined; 600\n"
    );
}

/// Without an accessor anywhere in the program the lookups are dropped and a fresh object can disappear.
#[test]
fn fields_of_objects_that_do_not_escape_read_as_written() {
    let source = r#"
        interface P { x: number; y: number }
        function make(i: number): P { return { x: i, y: i + 1 }; }
        function main(): void {
            let s = 0;
            const kept: P[] = [];
            for (let i = 0; i < 100000; i++) { const p = make(i); s += p.x + p.y; if (i % 40000 === 0) kept.push(p); }
            const q = make(1);
            q.x = 5;
            Object.freeze(q);
            console.log(s, kept.length, kept[2].y, q.x + q.y);
        }
    "#;
    assert_eq!(
        compile_and_run(source, "fields_of_objects_that_do_not_escape_read_as_written"),
        "10000000000 3 80001 7\n"
    );
}

/// A lookup remembers where its key was; deleting, clearing and another map must not be answered from that.
#[test]
fn a_map_key_looked_up_again_follows_later_changes() {
    let source = r#"
        function main(): void {
            const a = new Map<string, number>();
            const b = new Map<string, number>();
            const key = "k";
            a.set(key, 1);
            console.log(a.has(key), a.get(key), b.has(key), b.get(key) ?? -1);
            a.delete(key);
            console.log(a.has(key), a.get(key) ?? -1);
            a.set("other", 2);
            a.set(key, 3);
            console.log(a.get(key), a.get("other"), a.size);
            a.clear();
            console.log(a.has(key), a.size);
            a.set(key, 4);
            console.log(a.get(key), a.size);
        }
    "#;
    assert_eq!(
        compile_and_run(source, "a_map_key_looked_up_again_follows_later_changes"),
        "true 1 false -1\nfalse -1\n3 2 2\nfalse 0\n4 1\n"
    );
}

#[test]
fn a_chain_of_string_and_number_additions_joins_like_javascript() {
    let source = r#"
        function main(): void {
            const n: number = -0;
            let message: string = "";
            try { throw new RangeError("low"); } catch (e) { message = "caught " + e + "!"; }
            const i: number = 1.5;
            console.log("user-" + i + "@x.com" + n + (1 / 0) + i);
            console.log(i + i + "a" + i + i, message);
        }
    "#;
    assert_eq!(
        compile_and_run(source, "string_number_add_chain"),
        "user-1.5@x.com0Infinity1.5\n3a1.51.5 caught RangeError: low!\n"
    );
}
