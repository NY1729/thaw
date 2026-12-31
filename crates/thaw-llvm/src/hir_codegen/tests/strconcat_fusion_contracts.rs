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

// data literals typed `any` stay native, and still work as typed values; expected output from node.
#[test]
fn a_data_literal_held_in_any_behaves_like_node() {
    let source = r##"
function sizeOf(m: Map<string, number>): number { return m.size; }
function total(xs: number[]): number { let s = 0; for (const x of xs) s += x; return s; }
function name(p: { name: string }): string { return p.name; }
function main(): void {
  const n: any = [1, 2]; console.log(total(n));
  const p: any = { name: "a" }; console.log(name(p)); const typed: { name: string } = p; typed.name = "b"; console.log(p.name);
  const xs: number[] = n; xs.push(3); console.log(n.length, JSON.stringify(n));
}
"##;
    assert_eq!(compile_and_run(source, "any_data_literal"), "3\na\nb\n3 [1,2,3]\n");
}

// an `any` literal or `JSON.parse` value assigned to a `Map`/`Set` slot builds and fails only when used;
// expected output from node.
#[test]
fn native_any_data_assigned_to_a_collection_slot_fails_at_use() {
    let source = r##"
function size(m: Map<string, number>): void { console.log("param", m.size); try { m.set("a", 1); } catch (e: any) { console.log(e.name); } }
function give(): Set<number> { const u: any = [1]; return u; }
function main(): void {
  const u: any = {}; const m: Map<string, number> = u; console.log("decl", m.size); try { m.get("a"); } catch (e: any) { console.log(e.name); }
  const v: any = [1, 2]; const s: Set<number> = v; try { s.has(1); } catch (e: any) { console.log(e.name); }
  const j: any = JSON.parse("{}"); const jm: Map<string, number> = j; console.log("json", jm.size);
  const p: any = {}; size(p);
  let late: Set<number> = new Set<number>(); const w: any = []; late = w; console.log("late", late.size);
  const r = give(); console.log("ret", r.size);
  const real: any = new Map<string, number>(); const rm: Map<string, number> = real; rm.set("k", 2); console.log(rm.get("k"), real.size);
  const plain: Map<string, number> = new Map(); plain.set("x", 1); const holder: any = []; holder.push(1); console.log(plain.size, holder.length);
}
"##;
    assert_eq!(compile_and_run(source, "any_data_collection_slot"), "decl undefined\nTypeError\nTypeError\njson undefined\nparam undefined\nTypeError\nlate undefined\nret undefined\n2 1\n1 1\n");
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
