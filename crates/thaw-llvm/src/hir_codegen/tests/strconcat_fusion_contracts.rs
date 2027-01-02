// Contracts for `a + b + c ...` string chains compiling to one allocation. Expected output recorded from node 22.

#[test]
fn strconcat_fusion_contract_chain_allocates_once_and_keeps_order() {
    let source = r##"function main(): void {
  const log: string[] = [];
  function t(name: string): string { log.push(name); return name; }
  let n = 7;
  const s = t("a") + "-" + n + "|" + t("b") + "" + t("c");
  console.log(s, s.length, log.join(","));
  let acc = "";
  for (let i = 0; i < 4; i++) { acc = "[" + acc + i + "]"; }
  console.log(acc, ("x" + "y" + "z").toUpperCase());
}
"##;
    assert_eq!(
        compile_and_run(source, "strconcat_fusion_order"),
        "a-7|bc 6 a,b,c\n[[[[0]1]2]3] XYZ\n"
    );
}

#[test]
fn strconcat_fusion_contract_a_plus_chain_allocates_no_closures() {
    let source = r##"function join4(a: string, b: string, c: string, d: string): string { return a + b + c + d; }
function main(): void { console.log(join4("a", "b", "c", "d")); }
"##;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "strconcat_fusion_ir");
    compiler.compile_program(&program).unwrap();
    let ir = compiler.print_to_string();
    let body = ir.split("define ").find(|f| f.contains("@join4(")).expect("join4");
    let body = body.split("\n}\n").next().unwrap();
    // one join for the whole chain, no closure or capture cell per `+`
    assert_eq!(body.matches("call ptr @thaw_arena_alloc").count(), 1, "{body}");
    assert!(!body.contains("closure_alloc"), "{body}");
}

// `+=` on `any` is binary `+`: an object operand (a Buffer, an array) concatenates. Expected output from node 22.
#[test]
fn compound_add_on_any_objects_concatenates_like_binary_add() {
    let source = r##"function main(): void {
  let r: any = Buffer.alloc(0); const add = (d: any) => { r += d; }; add(Buffer.from('xy')); console.log(r.toString());
  const o: any = JSON.parse('{"o":{},"l":[1,2],"n":1}'); let q: any = o.o; q += o.l; console.log(q);
  let n: any = o.n; n += o.n; console.log(n);
}
"##;
    assert_eq!(compile_and_run(source, "any_compound_add"), "xy\n[object Object]1,2\n2\n");
}

// The number peeks are declared read-only, so LLVM merges repeats; a write in between must still be seen.
#[test]
fn a_repeated_field_read_sees_the_write_between() {
    let source = r##"function main(): void {
  const o: any = JSON.parse('{"a":1,"s":"ab","l":[{"a":2}]}'); let s: number = 0;
  for (let i = 0; i < 3; i++) { s += o.a + o.s.length + o.l[0].a; o.a = o.a + 10; o.s = o.s + "c"; o.l[0].a = o.l[0].a + 100; }
  console.log(s);
}
"##;
    assert_eq!(compile_and_run(source, "any_repeated_read"), "348\n");
}

// A number widened to `any` keeps its value; expected output from node.
#[test]
fn a_number_boxed_into_any_keeps_its_value() {
    let source = r##"function main(): void {
  const values: number[] = [0, -0, 1.5, NaN, Infinity, -Infinity, 9007199254740993, 1e300];
  let out = "";
  for (let i = 0; i < values.length; i++) { const n: number = values[i]; const v: any = n; out += String(v) + " " + typeof v + " " + Object.is(v, -0) + " " + JSON.stringify([v]) + ";"; }
  console.log(out);
}
"##;
    assert_eq!(compile_and_run(source, "any_boxed_number"), "0 number false [0];0 number true [0];1.5 number false [1.5];NaN number false [null];Infinity number false [null];-Infinity number false [null];9007199254740992 number false [9007199254740992];1e+300 number false [1e+300];\n");
}

// `exec` keeps the decoded subject between calls; a string grown in place must be decoded again. Output from node.
#[test]
fn spread_drains_a_class_iterator_borrowed_from_an_array() {
    let source = r#"
        class B { private a = [1, 2]; [Symbol.iterator]() { return this.a[Symbol.iterator](); } }
        function main(): void {
            const xs: number[] = [0, ...new B()];
            console.log([...new B()], xs, xs[1] + xs[2], Array.from(new B()));
        }
    "#;
    assert_eq!(compile_and_run(source, "spread_class_engine_iterator"), "[ 1, 2 ] [ 0, 1, 2 ] 3 [ 1, 2 ]\n");
}

#[test]
fn exec_sees_a_subject_that_grew() {
    let source = r##"function main(): void {
  let s = "a1 ".repeat(40); let out = "";
  for (let round = 0; round < 3; round++) {
    const re = /[a-z](\d)/g; let n = 0; let m = re.exec(s); let last = "";
    while (m !== null) { n++; last = m[1] + ":" + m.index + ":" + m.input.length; m = re.exec(s); }
    out += n + " " + last + ";";
    s += "b" + round + " é ";
  }
  console.log(out);
}
"##;
    assert_eq!(compile_and_run(source, "exec_grown_subject"), "40 1:117:120;41 0:120:125;42 1:125:130;\n");
}

// One read site sees objects of several layouts, one with its own table, and non-objects; expected output from node.
#[test]
fn a_cached_field_read_follows_the_layout_it_is_given() {
    let source = r##"function main(): void {
const items: any = JSON.parse('[{"a":1,"b":2},{"b":3,"a":4},{"c":0},{"a":5,"a2":1,"a3":1,"a4":1,"a5":1,"a6":1,"a7":1,"a8":1,"a9":1},"str",[1],7]');
let out = "";
for (let round = 0; round < 2; round++) for (let i = 0; i < items.length; i++) { const v = items[i]; const a: any = v.a; out += String(a) + ","; }
const o: any = JSON.parse('{"x":0,"a":1}'); for (let i = 0; i < 3; i++) { const a: any = o.a; out += String(a) + ";"; if (i === 0) delete o.x; else o.a = "n"; }
console.log(out);
}
"##;
    assert_eq!(compile_and_run(source, "any_cached_read"), "1,4,undefined,5,undefined,undefined,undefined,1,4,undefined,5,undefined,undefined,undefined,1;1;n;\n");
}

// Indexing a long `any` string, with surrogate pairs; expected output from node.
#[test]
fn indexing_a_long_any_string_reads_its_utf16_units() {
    let source = r##"function main(): void {
  const s: any = JSON.parse(JSON.stringify("ab日本😀".repeat(30)));
  let out = "";
  for (let i = 0; i < s.length; i += 7) out += s[i] + ",";
  const t: any = JSON.parse('"short"'); out += t.length + t[1] + " " + s.length + " " + String(s[1000]);
  console.log(out);
}
"##;
    assert_eq!(compile_and_run(source, "any_long_string_index"), "a,b,日,本,�,�,a,b,日,本,�,�,a,b,日,本,�,�,a,b,日,本,�,�,a,b,5h 180 undefined\n");
}

// Reading a number from a string being appended to keeps its buffer, and copies taken earlier stay as they were.
#[test]
fn a_throw_nested_in_an_async_function_without_await_rejects() {
    let source = r#"
        async function load(s: string): Promise<number> {
            if (s === "x") { throw new Error("bad " + s); }
            for (let i = 0; i < 2; i++) { if (s === "y") throw new Error("loop"); }
            return 1;
        }
        async function main(): Promise<void> {
            const a = load("x"), b = load("y"), c = load("z");
            console.log("made");
            try { await a; } catch (e) { console.log((e as Error).message); }
            try { await b; } catch (e) { console.log((e as Error).message); }
            console.log(await c);
        }
    "#;
    assert_eq!(compile_and_run(source, "async_nested_throw_rejects"), "made\nbad x\nloop\n1\n");
}

#[test]
fn numeric_reads_between_appends_leave_copies_alone() {
    let source = r##"function main(): void {
  let s = ""; let out = ""; const kept: string[] = []; let n = 0;
  for (let i = 0; i < 40; i++) {
    s += "a" + i;
    n += s.length + s.charCodeAt(0) + s.indexOf(s) + s.lastIndexOf("a");
    if (i % 7 === 0) { const t = s; kept.push(t); }
    if (s.includes("a3") && s.startsWith("a0") && s.endsWith("" + i)) n++;
    n += s.length;
  }
  out = n + " " + kept.map((k) => k.length).join(",") + " " + kept[2];
  console.log(out);
}
"##;
    assert_eq!(compile_and_run(source, "append_numeric_reads"), "10122 2,16,35,56,77,98 a0a1a2a3a4a5a6a7a8a9a10a11a12a13a14\n");
}

// length and element reads of a byte view held in `any`; expected output from node.
#[test]
fn reading_a_byte_view_through_any_matches_node() {
    let source = r##"
function main(): void {
  const b: any = Buffer.from([5, 250, 0, 7]);
  let out: string[] = [];
  for (let i = 0; i < b.length; i++) out.push(String(b[i]));
  out.push(String(b.length), String(b["1"]), String(b[9]), String(b[-1]), String(b.nothing), String(b.byteLength));
  const f: any = new Float64Array([1.5, -2]); out.push(String(f.length), String(f[0]), String(f["1"]), String(f[2]));
  const g: any = new BigInt64Array(2); out.push(String(g.length), String(g[1]));
  const e: any = Buffer.alloc(0); out.push(String(e.length), String(e[0]), String(b.subarray(1, 3).length));
  console.log(out.join("|"));
}
"##;
    assert_eq!(compile_and_run(source, "any_byte_view_reads"), "5|250|0|7|4|250|undefined|undefined|undefined|4|2|1.5|-2|undefined|2|0|0|undefined|2\n");
}

// split jumps to the next match instead of trying every position; expected output from node.
#[test]
fn regex_split_matches_node() {
    let source = r##"
function show(a: string[]): void { console.log(JSON.stringify(a)); }
function main(): void {
  const s = "a1b22c\n333d\r\n\nx😀y é";
  for (const re of [/\d+/, /(\d)+/, /\n/, /\r?\n/, /\s*/, /x*/, /$/, /^/, /b|/, /(?=d)/, /z/, /[a-z]/]) show(s.split(re));
  show(s.split(/(?:)/u)); show(s.split(/(?:)/)); show(s.split(/\d/y)); show(s.split(/\d/g, 3)); show("".split(/a*/)); show("".split(/a/));
  show("aaa".split(/a/)); show("abc".split(/$/)); show(s.split(/(😀)/u)); show(s.split(/\ude00/));
}
"##;
    assert_eq!(compile_and_run(source, "regex_split_positions"), "[\"a\",\"b\",\"c\\n\",\"d\\r\\n\\nx😀y é\"]\n[\"a\",\"1\",\"b\",\"2\",\"c\\n\",\"3\",\"d\\r\\n\\nx😀y é\"]\n[\"a1b22c\",\"333d\\r\",\"\",\"x😀y é\"]\n[\"a1b22c\",\"333d\",\"\",\"x😀y é\"]\n[\"a\",\"1\",\"b\",\"2\",\"2\",\"c\",\"3\",\"3\",\"3\",\"d\",\"x\",\"\\ud83d\",\"\\ude00\",\"y\",\"é\"]\n[\"a\",\"1\",\"b\",\"2\",\"2\",\"c\",\"\\n\",\"3\",\"3\",\"3\",\"d\",\"\\r\",\"\\n\",\"\\n\",\"\\ud83d\",\"\\ude00\",\"y\",\" \",\"é\"]\n[\"a1b22c\\n333d\\r\\n\\nx😀y é\"]\n[\"a1b22c\\n333d\\r\\n\\nx😀y é\"]\n[\"a\",\"1\",\"2\",\"2\",\"c\",\"\\n\",\"3\",\"3\",\"3\",\"d\",\"\\r\",\"\\n\",\"\\n\",\"x\",\"\\ud83d\",\"\\ude00\",\"y\",\" \",\"é\"]\n[\"a1b22c\\n333\",\"d\\r\\n\\nx😀y é\"]\n[\"a1b22c\\n333d\\r\\n\\nx😀y é\"]\n[\"\",\"1\",\"22\",\"\\n333\",\"\\r\\n\\n\",\"😀\",\" é\"]\n[\"a\",\"1\",\"b\",\"2\",\"2\",\"c\",\"\\n\",\"3\",\"3\",\"3\",\"d\",\"\\r\",\"\\n\",\"\\n\",\"x\",\"😀\",\"y\",\" \",\"é\"]\n[\"a\",\"1\",\"b\",\"2\",\"2\",\"c\",\"\\n\",\"3\",\"3\",\"3\",\"d\",\"\\r\",\"\\n\",\"\\n\",\"x\",\"\\ud83d\",\"\\ude00\",\"y\",\" \",\"é\"]\n[\"a\",\"b\",\"\",\"c\\n\",\"\",\"\",\"d\\r\\n\\nx😀y é\"]\n[\"a\",\"b\",\"\"]\n[]\n[\"\"]\n[\"\",\"\",\"\",\"\"]\n[\"abc\"]\n[\"a1b22c\\n333d\\r\\n\\nx\",\"😀\",\"y é\"]\n[\"a1b22c\\n333d\\r\\n\\nx\\ud83d\",\"y é\"]\n");
}

// spread, Array.from and Array.fromAsync append each yielded value; expected output from node.
#[test]
fn arrows_in_a_typed_function_array_take_their_parameter_types() {
    let source = r#"
        function main(): void {
            const fs: ((n: number) => number)[] = [(n) => n + 1, (n) => n * 10];
            console.log(fs.map((f) => f(2)));
        }
    "#;
    assert_eq!(compile_and_run(source, "typed_function_array_literal"), "[ 3, 20 ]\n");
}

#[test]
fn collecting_generators_into_arrays_matches_node() {
    let source = r##"
function* g(n: number): Generator<number> { for (let i = 0; i < n; i++) yield i; }
async function* ag(n: number): AsyncGenerator<string> { for (let i = 0; i < n; i++) yield "v" + i; }
async function run(): Promise<void> {
  const a = [...g(5), ...g(0), 9, ...g(3)]; console.log(a.join(","), a.length);
  console.log(Array.from(g(4)).join(","), [...g(20000)].length);
  console.log((await Array.fromAsync(ag(4))).join(","));
  console.log((await Array.fromAsync([Promise.resolve(1), Promise.resolve(2)])).join(","));
}
function main(): void { run(); }
"##;
    assert_eq!(compile_and_run(source, "generator_collect"), "0,1,2,3,4,9,0,1,2 9\n0,1,2,3 20000\nv0,v1,v2,v3\n1,2\n");
}

// pop/shift/splice shorten the buffer in place: callbacks that shrink the array they walk, aliases, and a queue
// that lives through many arena resets. Expected output from node.
#[test]
fn removing_from_an_array_in_place_matches_node() {
    let source = r##"
function fresh(): string[] { const a: string[] = []; for (let i = 0; i < 8; i++) a.push("s" + i); return a; }
function show(name: string, seen: string[], a: string[]): void { console.log(name, seen.join(","), "|", a.join(","), a.length); }
function main(): void {
  churn();
  let a = fresh(); let seen: string[] = [];
  a.forEach((x) => { seen.push(x); a.shift(); a.shift(); }); show("forEach-shift", seen, a);
  a = fresh(); seen = []; a.forEach((x) => { seen.push(x); a.pop(); }); show("forEach-pop", seen, a);
  a = fresh(); seen = []; a.map((x) => { seen.push(x); a.shift(); return x; }); show("map-shift", seen, a);
  a = fresh(); seen = []; a.filter((x) => { seen.push(x); a.pop(); return true; }); show("filter-pop", seen, a);
  a = fresh(); seen = []; for (const x of a) { seen.push(x); a.shift(); } show("forof-shift", seen, a);
  a = fresh(); seen = []; for (const x of a) { seen.push(x); a.pop(); } show("forof-pop", seen, a);
  a = fresh(); seen = []; a.some((x) => { seen.push(x); a.shift(); a.push("n" + x); return seen.length > 10; }); show("some-queue", seen, a);
  a = fresh(); console.log(a.reduce((s, x) => { a.pop(); return s + x; }, ""), a.length);
  a = fresh(); a.sort((p, q) => { if (a.length > 3) a.pop(); return p < q ? 1 : -1; }); console.log("sort", a.length > 0);
  a = fresh(); const b = a; a.shift(); a.pop(); a.push("z"); console.log(b.join(","), a === b);
  const c = ["x", "y", "z"]; const d = c.slice(); c.shift(); c.push("w"); console.log(c.join(""), d.join(""));
  a = fresh(); seen = []; a.forEach((x) => { seen.push(x); a.splice(0, 2); }); show("forEach-splice", seen, a);
  a = fresh(); seen = []; for (const x of a) { seen.push(x); a.splice(a.length - 1, 1); } show("forof-splice", seen, a);
  a = fresh(); const e = a; console.log(a.splice(2, 3, "p").join(), a.splice(1, 0, "q", "r", "t").length, a.splice(-2).join(), e.join());
  const n: number[] = [1, 2, 3, 4]; let t = 0; for (const v of n) { t = t * 10 + v; n.shift(); } console.log(t, n.length);
}
class Node2 { constructor(name: string, depth: number) { this.name = name; this.depth = depth; } name: string; depth: number; }
function churn(): void {
  const q: Node2[] = [new Node2("root", 0)]; const stack: string[] = []; let sum = 0; let junk = "";
  while (q.length > 0) {
    const n = q.shift()!;
    sum += n.depth + n.name.length;
    for (let i = 0; i < 40; i++) junk = "junk" + i + n.name;
    if (n.depth < 12) { q.push(new Node2(n.name.slice(0, 6) + "a", n.depth + 1)); q.push(new Node2(n.name.slice(0, 6) + "b", n.depth + 1)); }
    stack.push(n.name + junk.length);
    if (stack.length > 100) { for (let i = 0; i < 50; i++) sum += stack.pop()!.length; }
  }
  while (stack.length > 0) sum += stack.shift()!.length;
  console.log("churn", sum);
}
"##;
    assert_eq!(compile_and_run(source, "array_remove_in_place"), "churn 221148\nforEach-shift s0,s3,s6 | s6,s7 2\nforEach-pop s0,s1,s2,s3 | s0,s1,s2,s3 4\nmap-shift s0,s2,s4,s6 | s4,s5,s6,s7 4\nfilter-pop s0,s1,s2,s3 | s0,s1,s2,s3 4\nforof-shift s0,s2,s4,s6 | s4,s5,s6,s7 4\nforof-pop s0,s1,s2,s3 | s0,s1,s2,s3 4\nsome-queue s0,s2,s4,s6,ns0,ns4,nns0,nnns0 | ns0,ns2,ns4,ns6,nns0,nns4,nnns0,nnnns0 8\ns0s1s2s3 4\nsort true\ns1,s2,s3,s4,s5,s6,z true\nyzw xyz\nforEach-splice s0,s3,s6 | s6,s7 2\nforof-splice s0,s1,s2,s3 | s0,s1,s2,s3 4\ns2,s3,s4 0 s6,s7 s0,q,r,t,s1,p,s5\n13 2\n");
}

#[test]
fn symbol_length_and_a_very_deep_any_value_behave_like_node() {
    let source = r####"function main(): void {
  const y: any = JSON.parse("{}"); y.s = Symbol("abc"); console.log(y.s.length, y.s.length * 1, "\n\n".length);
  let o: any = JSON.parse("{}"); const root = o;
  for (let i = 0; i < 100000; i++) { o.a = JSON.parse("{}"); o = o.a; }
  try { JSON.stringify(root); console.log("ok"); } catch (e: any) { console.log(e.constructor.name); }
}
"####;
    assert_eq!(
        compile_and_run(source, "symbol_length_and_a_very_deep_any_value_behave_like_node"),
        "undefined NaN 2\nRangeError\n"
    );
}

#[test]
fn includes_on_an_any_array_searches_it_like_node() {
    let source = r####"function main(): void {
  const a: any = JSON.parse("[1,\"2\",null,true]"); const n: any = NaN; a.push(n);
  console.log(a.includes(1), a.includes(2), a.includes("2"), a.includes(null), a.includes(undefined), a.includes(n), a.includes(3));
  console.log(a.includes(1, 1), a.includes(true, -2), a.includes(1, -99), a.includes(n, 4));
  const own: any = { includes: (x: any) => x === "mine" }; const s: any = JSON.parse("\"hello\"");
  console.log(own.includes("mine"), s.includes("ell"), s.includes("z"));
}
"####;
    assert_eq!(
        compile_and_run(source, "includes_on_an_any_array_searches_it_like_node"),
        "true false true true false true false\nfalse true true true\ntrue true false\n"
    );
}

#[test]
fn at_and_slice_on_an_any_array_read_it_like_node() {
    let source = r####"function main(): void {
  const a: any = JSON.parse("[0,1,2,{\"n\":3},4]");
  console.log(a.at(0), a.at(-1), a.at(1.9), a.at(-1.5), a.at(5), a.at(-6), a.at(NaN));
  console.log(a.slice(), a.slice(1, 3), a.slice(-2), a.slice(3, 1), a.slice(1, -1).length, a.slice(9), a.slice(NaN, 1.9));
  a.slice(3)[0].n = 30; console.log(a[3].n, a.length, a.slice(3).length);
  a[7] = 7; console.log(a.slice(4), a.slice(4).length, a.at(6));
  const s: any = JSON.parse("\"hello\""); console.log(s.at(-1), s.slice(1, 3));
}
"####;
    assert_eq!(compile_and_run(source, "at_and_slice_on_an_any_array_read_it_like_node"), "0 4 1 4 undefined undefined 0\n[ 0, 1, 2, { n: 3 }, 4 ] [ 1, 2 ] [ { n: 3 }, 4 ] [] 3 [] [ 0 ]\n30 5 2\n[ 4, <2 empty items>, 7 ] 4 undefined\no el\n");
}

#[test]
fn predicate_methods_on_an_any_array_read_it_like_node() {
    let source = r####"function main(): void {
  const a: any = JSON.parse("[1,2,3,4,5]");
  console.log(a.find((x: any) => x > 2), a.find((x: any) => x > 9), a.findIndex((x: any) => x === 4), a.findLast((x: any) => x < 4), a.findLastIndex((x: any) => x > 9));
  console.log(a.some((x: any) => x === 5), a.every((x: any) => x > 0), a.every((x: any, i: number) => i < 2), a.find((x: any, i: number) => i === 3));
  let k = 100; console.log(a.some((x: any) => x === k), a.find((x: any) => { a.push(x); return x === 5; }), a.length);
  a[12] = 1; let n = 0; a.some((x: any) => { n++; return false; }); let m = 0; a.every((x: any) => { m++; return true; }); let f = 0; a.findIndex((x: any) => { f++; return false; }); console.log(n, m, f);
  const o: any = JSON.parse("{\"d\":[{\"id\":7}]}"); console.log(o.d.find((u: any) => u.id === 7).id);
  const own: any = { find: (p: any) => "own" }; console.log(own.find((x: any) => true));
}
"####;
    assert_eq!(compile_and_run(source, "predicate_methods_on_an_any_array_read_it_like_node"), "3 undefined 3 3 -1\ntrue true false 4\nfalse 5 10\n11 11 13\n7\nown\n");
}

#[test]
fn includes_as_an_argument_is_the_boolean_like_node() {
    let source = r####"function show(v: any): void { console.log(v); }
function main(): void {
  const s: any = JSON.parse("\"a%25b\""); show(s.includes("%25")); show(!s.includes("%25"));
  const a: any = JSON.parse("[1]"); show(a.includes(1)); show(a.includes(2)); console.log([s.includes("a")], { ok: a.includes(1) });
}
"####;
    assert_eq!(
        compile_and_run(source, "includes_as_an_argument_is_the_boolean_like_node"),
        "true\nfalse\ntrue\nfalse\n[ true ] { ok: true }\n"
    );
}

#[test]
fn a_then_callback_writes_to_its_any_parameter_like_node() {
    let source = r####"function main(): void {
  const o: any = { n: 1 };
  Promise.resolve(o).then((v: any) => { v.n = 2; console.log(o.n); });
  Promise.resolve(o).then(function (v: any) { v["m"] = 3; console.log(o.m); });
}
"####;
    assert_eq!(compile_and_run(source, "a_then_callback_writes_to_its_any_parameter_like_node"), "2\n3\n");
}

#[test]
fn push_on_a_logical_assignment_of_an_any_member_like_node() {
    let source = r####"function main(): void {
  const g: any = {};
  (g.a ||= []).push(1);
  (g["a"] ??= []).push(2);
  console.log(g);
}
"####;
    assert_eq!(compile_and_run(source, "push_on_a_logical_assignment_of_an_any_member_like_node"), "{ a: [ 1, 2 ] }\n");
}

#[test]
fn a_for_of_item_of_an_array_parameter_fills_a_number_slot() {
    let source = r#"
        function* each(xs: number[]): Generator<number> {
            for (const x of xs) { yield x; }
        }
        function f(xs: number[]): number[] {
            const out: number[] = [];
            for (const x of xs) {
                const y: number = x;
                const o: { v: number } = { v: x };
                let z = 0;
                z = x;
                out.push(y, o.v, z);
            }
            return out;
        }
        function main(): void {
            console.log(f([5]), [...each([6, 7])]);
        }
    "#;
    assert_eq!(compile_and_run(source, "for_of_param_item_into_number"), "[ 5, 5, 5 ] [ 6, 7 ]\n");
}

#[test]
fn for_of_over_an_any_array_sees_the_body_changes_like_node() {
    let source = r####"function main(): void {
  const a: any = [1, 2, 3]; let r = ""; for (const x of a) { r += x; if (a.length < 5) a.push(x); } console.log(r);
  const b: any = [1, 2, 3]; let s = ""; for (const x of b) { b.pop(); s += x; } console.log(s, b);
  const c: any = [1, , 3]; for (const x of c) console.log(x);
}
"####;
    assert_eq!(
        compile_and_run(source, "for_of_over_an_any_array_sees_the_body_changes_like_node"),
        "12312\n12 [ 1 ]\n1\nundefined\n3\n"
    );
}

#[test]
fn math_extreme_apply_spreads_its_array_like_node() {
    let source = r####"function main(): void {
  const a: any = [3, 1, 2]; const b: number[] = [4, 9];
  console.log(Math.max.apply(null, a), Math.min.apply(Math, a), Math.max.apply(null, b), Math.min.apply(null, [7, 5]));
}
"####;
    assert_eq!(compile_and_run(source, "math_extreme_apply_spreads_its_array_like_node"), "3 1 9 5\n");
}

#[test]
fn labeled_exits_leave_a_for_of_over_a_generator_or_any_like_node() {
    let source = r####"function* g() { try { yield 1; yield 2; } finally { console.log("closed"); } }
function find(a: any): string {
  let out = "";
  outer: for (let i = 0; i < 2; i++) { for (const y of a) { if (y > i) continue outer; } out += i; }
  rows: for (const x of a) { for (const y of g()) { if (x === 2) break rows; out += x + "" + y; continue rows; } }
  top: while (true) { for (const y of a) { for (const z of g()) { if (y + z > 3) break top; } } }
  return out + "!";
}
function main(): void { console.log(find([1, 2, 3])); }
"####;
    assert_eq!(
        compile_and_run(source, "labeled_exits_leave_a_for_of_over_a_generator_or_any_like_node"),
        "closed\nclosed\nclosed\nclosed\n11!\n"
    );
}

#[test]
fn an_any_catch_parameter_holds_the_rejected_value_like_node() {
    let source = r####"async function main(): Promise<void> {
  const o: any = { n: 1 };
  await Promise.reject(o).catch((e: any) => { e.n = 2; console.log(e.n, o.n); });
  await Promise.reject({ m: 3 }).catch((e: any) => console.log(typeof e, e.m, e));
  await Promise.reject(new Error("x")).catch(function (e: any) { console.log(e.message, e instanceof Error); });
  await Promise.reject("s").catch((e: any) => console.log(typeof e, e));
  await Promise.reject(5).catch((e: any) => console.log(typeof e, e + 1));
  await Promise.any([Promise.reject(new Error("a"))]).catch((e: any) => console.log(e.name, e.errors[0].message));
  await Promise.reject([1, 2]).catch((e: any) => console.log(e, e.length));
  await Promise.reject(o).catch((e: any) => { throw e; }).catch((f: any) => console.log(f.n));
}
"####;
    assert_eq!(
        compile_and_run(source, "an_any_catch_parameter_holds_the_rejected_value_like_node"),
        "2 2\nobject 3 { m: 3 }\nx true\nstring s\nnumber 6\nAggregateError a\n[ 1, 2 ] 2\n2\n"
    );
}

#[test]
fn promise_all_takes_any_elements_like_node() {
    let source = r####"async function main(): Promise<void> {
  const o: any = { n: 1 }; const p: any = Promise.resolve(7); const q: Promise<number> = Promise.resolve(3);
  const r: any = await Promise.all([o, 2, Promise.resolve(o)]); console.log(r, r[0] === r[2], r[0] === o);
  console.log(await Promise.all([p, q, o.n]), await Promise.all([o.n, o]));
  console.log(await Promise.allSettled([o, p]));
  await Promise.all([o, Promise.reject(new Error("x"))]).catch((e: any) => console.log(e.message));
}
"####;
    assert_eq!(
        compile_and_run(source, "promise_all_takes_any_elements_like_node"),
        "[ { n: 1 }, 2, { n: 1 } ] true true\n[ 7, 3, 1 ] [ 1, { n: 1 } ]\n[\n  { status: 'fulfilled', value: { n: 1 } },\n  { status: 'fulfilled', value: 7 }\n]\nx\n"
    );
}

#[test]
fn nested_functions_returning_any_closures_build_like_node() {
    let source = r####"function main(): void {
  function memo(f: (n: number) => any): (n: number) => any { const c: any = {}; return (n: number): any => { if (!(n in c)) c[n] = f(n); return c[n]; }; }
  const sq = memo((n) => n * n); console.log(sq(3), sq(3));
  function make(): () => any { return (): any => ({ a: 1 }); }
  console.log(make()());
  function pick(x: any): (y: any) => any { return (y: any): any => [x, y]; }
  console.log(pick(1)("b"));
}
"####;
    assert_eq!(compile_and_run(source, "nested_functions_returning_any_closures_build_like_node"), "9 9\n{ a: 1 }\n[ 1, 'b' ]\n");
}

#[test]
fn group_by_takes_any_items_and_keys_like_node() {
    let source = r####"function main(): void {
  const a: any = [{ t: "x", n: 1 }, { t: "y", n: 2 }, { t: "x", n: 3 }];
  console.log(Object.groupBy(a, (v: any) => v.t));
  console.log(Object.groupBy([1, 2, 3], (v) => v % 2));
  console.log(Map.groupBy(a, (v: any) => v.t).size);
}
"####;
    assert_eq!(
        compile_and_run(source, "group_by_takes_any_items_and_keys_like_node"),
        "[Object: null prototype] {\n  x: [ { t: 'x', n: 1 }, { t: 'x', n: 3 } ],\n  y: [ { t: 'y', n: 2 } ]\n}\n[Object: null prototype] { '0': [ 2 ], '1': [ 1, 3 ] }\n2\n"
    );
}

#[test]
fn a_record_constraint_accepts_a_plain_object() {
    let source = r#"
        function size<E extends Record<string, unknown>>(e: E): number { return Object.keys(e).length; }
        function sum<N extends Record<string, number>>(n: N): number { return Object.values(n).length; }
        function main(): void { console.log(size({ a: 1, b: "x" }), sum({ c: 2 })); }
    "#;
    assert_eq!(compile_and_run(source, "record_constraint_object"), "2 1\n");
}

#[test]
fn borrowed_array_mutators_and_rest_apply_match_node() {
    let source = r####"function all(...xs: any[]) { return xs.length + ":" + xs.join("|"); }
function first(a: number, ...rest: number[]) { return a * 100 + rest.length; }
function main(): void {
  const v: any = [1, 2];
  const n: number[] = [3, 4];
  console.log(all.apply(null, v), all.apply(null, n), first.apply(null, n));
  const a: number[] = [0];
  console.log(Array.prototype.push.apply(a, v), a);
  console.log(a.push.apply(a, n), a);
  console.log([].push.call(a, 5, 6), a);
  Array.prototype.unshift.call(a, -1);
  console.log(Array.prototype.splice.call(a, 0, 2), a);
  Array.prototype.sort.call(a, (x: number, y: number) => y - x);
  console.log(a, Array.prototype.pop.call(a), a.pop.call(a), a);
  console.log(Array.prototype.reverse.apply(a), a);
  const s: string[] = ["a"]; s.push.apply(s, ["b"]); console.log(s);
}
"####;
    assert_eq!(
        compile_and_run(source, "borrowed_array_mutators_and_rest_apply_match_node"),
        "2:1|2 2:3|4 301\n3 [ 0, 1, 2 ]\n5 [ 0, 1, 2, 3, 4 ]\n7 [\n  0, 1, 2, 3,\n  4, 5, 6\n]\n[ -1, 0 ] [ 1, 2, 3, 4, 5, 6 ]\n[ 6, 5, 4, 3 ] 1 2 [ 6, 5, 4, 3 ]\n[ 3, 4, 5, 6 ] [ 3, 4, 5, 6 ]\n[ 'a', 'b' ]\n"
    );
}

#[test]
fn a_rejected_error_keeps_its_identity_and_properties_like_node() {
    let source = r####"async function main(): Promise<void> {
  const e: any = new Error("m"); e.status = 5;
  try { await Promise.reject(e); } catch (x: any) { console.log(x === e, x.status, x.message); }
  await Promise.reject(e).catch((x) => console.log(x === e, (x as any).status));
  await new Promise<void>((_, r) => r(e)).catch((x: any) => console.log(x.status));
  async function g(): Promise<void> { const inner = new Error("o", { cause: 7 }); (inner as any).code = "E1"; throw inner; }
  try { await g(); } catch (x: any) { console.log(x.cause, x.code); }
}
"####;
    assert_eq!(
        compile_and_run(source, "a_rejected_error_keeps_its_identity_and_properties_like_node"),
        "true 5 m\ntrue 5\n5\n7 E1\n"
    );
}

#[test]
fn an_unannotated_catch_parameter_keeps_the_thrown_class_like_node() {
    let source = r####"class NotFound extends Error { code = 404; }
class Other extends Error { other = 1; }
async function h(): Promise<void> { throw new NotFound("n"); }
async function main(): Promise<void> {
  await h().catch((x) => console.log(x instanceof NotFound, x instanceof Other, x instanceof Error));
  await Promise.reject(new TypeError("t")).catch((x) => console.log(x instanceof NotFound, x instanceof TypeError));
  await h().then(() => {}, (x) => console.log(x instanceof NotFound));
  await Promise.reject("text").catch((x) => console.log(x instanceof Error));
}
"####;
    assert_eq!(
        compile_and_run(source, "an_unannotated_catch_parameter_keeps_the_thrown_class_like_node"),
        "true false true\nfalse true\ntrue\nfalse\n"
    );
}

#[test]
fn arrows_in_typed_map_entries_take_their_parameter_types() {
    let source = r#"
        function main(): void {
            const m = new Map<string, (n: number) => number>([["d", (n) => n * 2], ["s", (n) => n * n]]);
            console.log(m.get("d")!(3), m.get("s")!(3));
        }
    "#;
    assert_eq!(compile_and_run(source, "typed_map_entry_arrows"), "6 9\n");
}

#[test]
fn a_caught_error_passed_as_any_keeps_its_class_like_node() {
    let source = r####"class NotFound extends Error { code = 404; }
class Other extends Error { other = 1; }
function show(e: any): void { console.log(e instanceof NotFound, e instanceof Other, e instanceof Error, e.code, e.message); }
async function f(): Promise<void> { throw new NotFound("a"); }
function g(): void { throw new NotFound("s"); }
async function main(): Promise<void> {
  await f().catch((e: any) => show(e));
  try { await f(); } catch (e: any) { show(e); }
  try { g(); } catch (e) { show(e); }
}
"####;
    assert_eq!(
        compile_and_run(source, "a_caught_error_passed_as_any_keeps_its_class_like_node"),
        "true false true 404 a\ntrue false true 404 a\ntrue false true 404 s\n"
    );
}

#[test]
fn json_stringify_of_an_error_held_in_any_prints_its_own_properties_like_node() {
    let source = r####"class NotFound extends Error { code = 404; }
function show(e: any): void { console.log(JSON.stringify(e), JSON.stringify([e]), JSON.stringify(e, null, 1)); }
function main(): void {
  show(new NotFound("n"));
  show(new Error("q"));
}
"####;
    assert_eq!(
        compile_and_run(source, "json_stringify_of_an_error_held_in_any_prints_its_own_properties_like_node"),
        "{\"code\":404} [{\"code\":404}] {\n \"code\": 404\n}\n{} [{}] {}\n"
    );
}

#[test]
fn a_promise_of_any_array_resolves_with_an_array_like_node() {
    let source = r####"async function main(): Promise<void> {
  const a: any[] = await new Promise<any[]>((resolve) => { resolve(["a", "b"]); });
  console.log(a.length, a[0]);
  const c = await new Promise<any[]>((resolve) => { const x: any = 7; resolve([x]); });
  console.log(c);
  const d = await new Promise<any[]>((resolve) => { const list: any[] = []; list.push(1); resolve(list); });
  console.log(await new Promise<any[]>((resolve) => { resolve([{ k: 1 }, [true]]); }));
  console.log(d);
}
"####;
    assert_eq!(
        compile_and_run(source, "a_promise_of_any_array_resolves_with_an_array_like_node"),
        "2 a\n[ 7 ]\n[ { k: 1 }, [ true ] ]\n[ 1 ]\n"
    );
}

#[test]
fn a_caught_error_passed_as_any_has_the_shape_of_an_error_like_node() {
    let source = r####"class NotFound extends Error { code = 404; }
function show(e: any): void {
  console.log(`${e}`, "x " + e, String(e), e.toString(), e.message);
  console.log(Object.keys(e).join(), JSON.stringify(e), e.stack.split("\n")[0]);
}
function main(): void {
  try { throw new NotFound("n"); } catch (e) { show(e); }
}
"####;
    assert_eq!(
        compile_and_run(source, "a_caught_error_passed_as_any_has_the_shape_of_an_error_like_node"),
        "Error: n x Error: n Error: n Error: n n\ncode {\"code\":404} Error: n\n"
    );
}

#[test]
fn an_unannotated_setter_parameter_takes_the_getter_type_like_node() {
    let source = r####"class A { #x = 1; get x() { return this.#x; } set x(v) { this.#x = v; } }
class B { private label = "a"; get name(): string { return this.label; } set name(v) { this.label = v.toUpperCase(); } }
class C { total = 0; set add(v) { this.total += v; } }
function main(): void {
  const a = new A(); a.x += 4; console.log(a.x);
  const b = new B(); b.name = "zed"; console.log(b.name);
  const c = new C(); c.add = 5; console.log(c.total);
}
"####;
    assert_eq!(
        compile_and_run(source, "an_unannotated_setter_parameter_takes_the_getter_type_like_node"),
        "5\nZED\n5\n"
    );
}

#[test]
fn an_async_arrow_takes_an_any_result_from_its_context_like_node() {
    let source = r####"function f(): () => Promise<any> { return async () => 1; }
async function main(): Promise<void> {
  const g: () => Promise<any> = async () => "a";
  const h = (): (() => Promise<any>) => async () => { await 0; return true; };
  console.log(await f()(), await g(), await h()());
}
"####;
    assert_eq!(
        compile_and_run(source, "an_async_arrow_takes_an_any_result_from_its_context_like_node"),
        "1 a true\n"
    );
}

#[test]
fn math_min_max_accept_a_spread_iterator_like_node() {
    let source = r####"function* g(): Generator<number> { yield 4; yield 9; }
function main(): void {
  const m = new Map([["a", 1], ["b", 2]]);
  const s = new Set([3, 1]);
  console.log(Math.max(...m.values()), Math.min(...s.values()), Math.max(...g()), Math.max(...m.values(), 7));
}
"####;
    assert_eq!(
        compile_and_run(source, "math_min_max_accept_a_spread_iterator_like_node"),
        "2 1 9 7\n"
    );
}

#[test]
fn optional_chains_walk_recursive_types_like_node() {
    let source = r#"
        interface Tree { v: number; left?: Tree }
        class L { constructor(public v: number, public next: L | null = null) {} }
        function main(): void {
            const t: Tree = { v: 1, left: { v: 2, left: { v: 4 } } };
            console.log(t.left?.left?.v, t.left?.left?.left?.v ?? -1);
            const l = new L(1, new L(2, new L(3)));
            console.log(l.next?.next?.v, l.next?.next?.next?.v ?? 0, l.next?.next?.next === null);
        }
    "#;
    assert_eq!(compile_and_run(source, "recursive_optional_chains"), "4 -1\n3 0 true\n");
}

#[test]
fn reduce_with_a_type_argument_types_its_initial_value_like_node() {
    let source = r####"function main(): void {
  const names = ["ann", "bob", "al"];
  console.log(names.reduce<Record<string, string[]>>((acc, n) => { (acc[n[0]] ||= []).push(n); return acc; }, {}));
  console.log(names.reduce<Record<string, number>>((acc, n) => { acc[n[0]] = (acc[n[0]] ?? 0) + 1; return acc; }, {}));
  console.log(names.reduceRight<string[]>((acc, n) => { acc.push(n); return acc; }, []));
}
"####;
    assert_eq!(
        compile_and_run(source, "reduce_with_a_type_argument_types_its_initial_value_like_node"),
        "{ a: [ 'ann', 'al' ], b: [ 'bob' ] }\n{ a: 2, b: 1 }\n[ 'al', 'bob', 'ann' ]\n"
    );
}

#[test]
fn top_level_annotated_generic_arrows_work_like_node() {
    let source = r####"const id = <T,>(x: T): T => x;
const pick = <T, K extends keyof T>(o: T, k: K): T[K] => o[k];
function use(): number { return pick({ a: 5 }, "a"); }
function main(): void {
  console.log(id(1), id("a"), use());
}
"####;
    assert_eq!(compile_and_run(source, "top_level_annotated_generic_arrows_work_like_node"), "1 a 5\n");
}

// A full `fill` makes a holey array dense again (compiled code then keeps its inline element access).
#[test]
fn a_full_fill_of_a_holey_array_behaves_like_node() {
    let source = r####"function main(): void {
  const a = new Array<number>(4);
  a.fill(0, 2);
  console.log(a, 0 in a);
  a.fill(7);
  console.log(a, 0 in a, a.length);
  const b = new Array<boolean>(3).fill(true);
  b[1] = false;
  b[4] = true;
  console.log(b);
}
"####;
    assert_eq!(
        compile_and_run(source, "a_full_fill_of_a_holey_array_behaves_like_node"),
        "[ <2 empty items>, 0, 0 ] false\n[ 7, 7, 7, 7 ] true 4\n[ true, false, true, <1 empty item>, true ]\n"
    );
}

#[test]
fn strict_equality_against_an_element_read_behaves_like_node() {
    let source = r####"function main(): void {
  const xs = [1, 2, 3];
  const log: string[] = [];
  const at = (i: number): number => { log.push("i" + i); return i; };
  console.log(xs[0] === 1, xs[at(5)] === 1, xs[1] !== 2, xs[9] !== 2, xs[at(1)] === xs[at(2)], xs[7] === xs[8]);
  console.log(log);
}
"####;
    assert_eq!(
        compile_and_run(source, "strict_equality_against_an_element_read_behaves_like_node"),
        "true false false true false true\n[ 'i5', 'i1', 'i2' ]\n"
    );
}

#[test]
fn one_character_reads_behave_like_node() {
    let source = r####"function main(): void {
  const s = "ab\u0000é";
  let t = s[0];
  t += "z";
  console.log(t, s[0], s.charAt(1) === "b", s[0] + s[1], String.fromCharCode(97, 98));
  console.log(s[2].length, String.fromCharCode(0).length, s[3], s.at(-1));
}
"####;
    assert_eq!(
        compile_and_run(source, "one_character_reads_behave_like_node"),
        "az a true ab ab\n1 1 é é\n"
    );
}

#[test]
fn an_unannotated_generator_method_may_read_this() {
    let source = r#"
        class B {
            a = [1, 2];
            *items() { for (const x of this.a) yield x; }
            *[Symbol.iterator]() { yield this.a[1]; }
        }
        function main(): void { console.log([...new B().items()], [...new B()]); }
    "#;
    assert_eq!(compile_and_run(source, "unannotated_generator_method_this"), "[ 1, 2 ] [ 2 ]\n");
}

#[test]
fn class_instances_push_into_an_interface_array_like_node() {
    let source = r####"interface Shape { name: string; area(): number }
class Sq implements Shape { name = "sq"; constructor(public s: number) {} area(): number { return this.s * this.s; } }
class Ci implements Shape { name = "ci"; constructor(private r: number) {} area(): number { return 3 * this.r; } grow(): void { this.r++; } }
function main(): void {
  const xs: Shape[] = [];
  const c = new Ci(1);
  xs.push(new Sq(2));
  xs.push(c);
  xs.unshift(new Sq(3));
  c.grow();
  console.log(xs.map(x => x.area()), xs.map(x => x.name));
  const n = xs.push(new Sq(4), new Ci(5));
  console.log(n, xs[n - 1].area());
}
"####;
    assert_eq!(
        compile_and_run(source, "class_instances_push_into_an_interface_array_like_node"),
        "[ 9, 4, 6 ] [ 'sq', 'sq', 'ci' ]\n5 15\n"
    );
}

// `text[i]` reads the unit directly, and is still `undefined` outside the string or at a fractional index.
#[test]
fn string_indexing_behaves_like_node() {
    let source = r####"function main(): void {
  const t = "héllo"; const out: string[] = [];
  for (let i = -1; i <= t.length; i++) out.push(String(t[i]));
  console.log(out.join("|"));
  console.log(t[1.5], t[NaN], t[-0], t[100] ?? "none", t[2] === "l");
}
"####;
    assert_eq!(
        compile_and_run(source, "string_indexing_behaves_like_node"),
        "undefined|h|é|l|l|o|undefined\nundefined undefined h none true\n"
    );
}

// `length` and `charCodeAt` are declared read-only: a string that grows inside the loop is still read afresh.
#[test]
fn string_length_is_reread_after_the_string_grows() {
    let source = r####"function main(): void {
  let s = "";
  let i = 0;
  while (s.length < 100) { s += "ab"; i++; }
  let t = "x";
  for (let k = 0; k < t.length && k < 70; k++) t += String.fromCharCode(97 + (t.charCodeAt(k) % 26));
  console.log(s.length, i, t.length, t.charCodeAt(70), t.slice(0, 6));
}
"####;
    assert_eq!(
        compile_and_run(source, "string_length_is_reread_after_the_string_grows"),
        "100 50 71 98 xqjcvo\n"
    );
}

// `text[i] === "e"` compares code units, and is still false outside the string or at a fractional index.
#[test]
fn comparing_one_character_behaves_like_node() {
    let source = r####"function probe(t: string, i: number): string { return [t[i] === "e", t[i] !== "e", "é" === t[i], t[i] === "ee"].join(","); }
function main(): void {
  const t = "héllo🎉e";
  for (const i of [-1, 1, 1.5, 7, 8, NaN]) console.log(probe(t, i));
}
"####;
    assert_eq!(
        compile_and_run(source, "comparing_one_character_behaves_like_node"),
        "false,true,false,false\nfalse,true,true,false\nfalse,true,false,false\ntrue,false,false,false\nfalse,true,false,false\nfalse,true,false,false\n"
    );
}

#[test]
fn a_ternary_of_two_classes_fills_an_interface_slot() {
    let source = r#"
        interface Shape { area(): number }
        class Sq implements Shape { constructor(public s: number) {} area(): number { return this.s * this.s; } }
        class Ci implements Shape { constructor(public r: number) {} area(): number { return 3 * this.r * this.r; } }
        function one(i: number): Shape { return i % 2 === 0 ? new Sq(i) : new Ci(i); }
        function read(s: Shape): number { return s.area(); }
        function main(): void {
            const a: Shape[] = [];
            for (let i = 0; i < 4; i++) a.push(i % 2 === 0 ? new Sq(i) : new Ci(i));
            const s: Shape = a.length > 0 ? new Ci(2) : new Sq(2);
            console.log(a.map(x => x.area()).join(","), s.area(), one(3).area(), read(a.length === 0 ? new Ci(1) : new Sq(5)));
        }
    "#;
    assert_eq!(compile_and_run(source, "ternary_interface"), "0,3,4,27 12 27 25\n");
}

#[test]
fn a_generic_function_declared_inside_a_function_is_specialized() {
    let source = r#"
        function main(): void {
            console.log(id(5), id("b"));
            function id<T>(x: T): T { return x; }
            function count<T>(xs: T[], i: number): number { return i < xs.length ? 1 + count(xs, i + 1) : 0; }
            const k = 3;
            function plus<T>(x: T) { return [x, x].length + k; }
            console.log(count([1, 2, 3], 0), count(["q"], 0), plus(true));
        }
    "#;
    assert_eq!(compile_and_run(source, "nested_generic_function"), "5 b\n3 1 5\n");
}

#[test]
fn an_enum_declared_inside_a_function_works() {
    let source = r#"
        function pick(n: number): string {
            enum Color { Red, Green = 5, Blue }
            const c: Color = n === 0 ? Color.Red : Color.Blue;
            return Color[c] + ":" + c;
        }
        function main(): void {
            enum Mode { On = "on", Off = "off" }
            const m: Mode = Mode.Off;
            console.log(pick(0), pick(1), m, m === Mode.Off);
        }
    "#;
    assert_eq!(compile_and_run(source, "local_enum"), "Red:0 Blue:6 off true\n");
}

#[test]
fn a_top_level_generic_without_a_return_annotation_is_inferred_per_use() {
    let source = r#"
        const base = 10;
        function pair<T>(x: T) { return [x, x]; }
        const wrap = <T>(x: T) => ({ v: x });
        const plus = function <T>(x: T) { return [x, base]; };
        function twice<T>(x: T) { return pair(wrap(x).v); }
        function unused<T>(x: T) { return x; }
        function helper(): number { return twice(4)[1] + pair(1)[0]; }
        function main(): void {
            console.log(pair(1)[1] + 1, pair("a")[0].length, wrap(2).v * 3, wrap("bb").v.length);
            console.log(plus("q")[1], helper(), twice("zz")[0].length);
        }
    "#;
    assert_eq!(compile_and_run(source, "top_level_unannotated_generic"), "2 1 6 2\n10 5 2\n");
}
