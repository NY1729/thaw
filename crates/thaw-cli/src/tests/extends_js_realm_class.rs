// Family 2: an AOT `class C extends <JS-realm class>` (here `node:stream` Transform). Every program
// below ran under Node 22 and the expected text is its stdout. Today each build fails with
// `extends the external JavaScript class ...`; the tests are `#[ignore]`d until slices S2/S3 land
// (the implementation worker only removes the ignore attributes).
fn extends_js_realm_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-extends_js_realm_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn extends_transform_upper_case_pipe_matches_node() {
    extends_js_realm_check("upper_pipe", r##"import { Readable, Transform } from 'node:stream';
class Upper extends Transform {
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    this.push(String(chunk).toUpperCase());
    cb();
  }
}
const t = new Upper();
const out: string[] = [];
t.on('data', (d: any) => { out.push(String(d)); console.log('data', String(d)); });
t.on('end', () => console.log('end', out.join('|')));
t.on('finish', () => console.log('finish'));
Readable.from(['ab', 'cd', 'ef']).pipe(t);
"##, "data AB\ndata CD\ndata EF\nend AB|CD|EF\nfinish\n");
}

#[test]
fn extends_transform_object_mode_high_water_mark_matches_node() {
    extends_js_realm_check("object_mode", r##"import { Transform } from 'node:stream';
class Obj extends Transform {
  constructor() { super({ objectMode: true, highWaterMark: 2 }); }
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    this.push({ n: chunk.n * 2 });
    cb();
  }
}
const t = new Obj();
console.log(t.writableHighWaterMark, t.readableHighWaterMark, t.writableObjectMode, t.readableObjectMode);
t.on('data', (d: any) => console.log('data', JSON.stringify(d)));
t.on('end', () => console.log('end'));
t.write({ n: 1 });
t.write({ n: 2 });
t.end({ n: 3 });
"##, "2 2 true true\ndata {\"n\":2}\ndata {\"n\":4}\ndata {\"n\":6}\nend\n");
}

#[test]
fn extends_transform_flush_and_final_order_matches_node() {
    extends_js_realm_check("flush_final", r##"import { Readable, Transform } from 'node:stream';
class Trail extends Transform {
  count = 0;
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    this.count++;
    console.log('transform', String(chunk));
    cb(null, chunk);
  }
  _flush(cb: (e?: Error | null, d?: any) => void): void {
    console.log('flush', this.count);
    this.push('<trailer ' + this.count + '>');
    cb();
  }
  _final(cb: (e?: Error | null) => void): void {
    console.log('final');
    cb();
  }
}
const t = new Trail();
t.on('data', (d: any) => console.log('data', String(d)));
t.on('prefinish', () => console.log('prefinish'));
t.on('finish', () => console.log('finish'));
t.on('end', () => console.log('end'));
Readable.from(['a', 'b']).pipe(t);
"##, "transform a\ndata a\ntransform b\ndata b\nfinal\nflush 2\ndata <trailer 2>\nprefinish\nend\nfinish\n");
}

#[test]
fn extends_transform_in_pipeline_matches_node() {
    extends_js_realm_check("pipeline", r##"import { Readable, Transform, Writable, pipeline } from 'node:stream';
class Upper extends Transform {
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    cb(null, String(chunk).toUpperCase());
  }
}
const got: string[] = [];
const sink = new Writable({
  write(chunk: any, enc: any, cb: () => void) { got.push(String(chunk)); cb(); },
});
pipeline(Readable.from(['x', 'y', 'z']), new Upper(), sink, (err: any) => {
  console.log('done', err === undefined ? 'undefined' : String(err), got.join(','));
});
"##, "done undefined X,Y,Z\n");
}

// The base constructor reads `this._construct` (a getter declared by the AOT subclass), so an AOT
// member runs inside the JS base constructor before `super()` returned. Node reads every field as
// `undefined` there; the decided target (family 2 decisions) is `undefined` only for `any`/optional
// fields and a clear runtime error for typed ones, so only the `any` field `opt` is read.
#[test]
fn extends_transform_override_runs_inside_base_constructor_like_node() {
    extends_js_realm_check("ctor_override", r##"import { Transform } from 'node:stream';
const log: string[] = [];
class Mine extends Transform {
  tag: string = 'tag-set';
  opt: any = 'opt-set';
  n: number = 7;
  get _construct(): any {
    log.push('getter opt=' + String(this.opt));
    log.push('getter this-is-Mine=' + (this instanceof Mine));
    return undefined;
  }
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    log.push('transform tag=' + this.tag);
    cb(null, chunk);
  }
}
log.push('before new');
const m = new Mine();
log.push('after new tag=' + m.tag + ' n=' + m.n);
m.on('data', () => {});
m.on('end', () => { console.log(log.join('\n')); });
m.end('z');
"##, "before new\ngetter opt=undefined\ngetter this-is-Mine=true\nafter new tag=tag-set n=7\ntransform tag=tag-set\n");
}

#[test]
fn extends_transform_instanceof_matrix_matches_node() {
    extends_js_realm_check("instanceof", r##"import { Transform, Readable } from 'node:stream';
import { EventEmitter } from 'node:events';
class Mine extends Transform {}
class Sub extends Mine {}
const m = new Mine();
const s = new Sub();
console.log(m instanceof Mine, m instanceof Transform, m instanceof Readable, m instanceof EventEmitter, m instanceof Sub);
console.log(s instanceof Sub, s instanceof Mine, s instanceof Transform);
console.log(m.constructor === Mine, s.constructor === Sub, s.constructor === Mine);
console.log(Object.getPrototypeOf(m) === Mine.prototype, Object.getPrototypeOf(Mine.prototype) === Transform.prototype);
console.log(Object.getPrototypeOf(Mine) === Transform, Object.getPrototypeOf(Sub) === Mine);
console.log(Transform.prototype.isPrototypeOf(m), Mine.prototype.isPrototypeOf(s));
console.log(new Transform() instanceof Mine, Mine.name, Sub.name);
"##, "true true true true false\ntrue true true\ntrue true false\ntrue true\ntrue true\ntrue true\nfalse Mine Sub\n");
}

#[test]
fn extends_transform_inherits_statics_like_node() {
    extends_js_realm_check("statics", r##"import { Readable, Transform } from 'node:stream';
class T extends Transform {
  static tag: string = 'T-static';
  static make(): T { return new T(); }
}
console.log(T.name, T.tag);
console.log(typeof T.from, T.from === Transform.from, T.from === Readable.from);
const r = T.from(['a', 'b']);
console.log(r instanceof Readable, r instanceof T);
r.on('data', (d: any) => console.log('data', String(d)));
r.on('end', () => console.log('end'));
console.log(T.make() instanceof T, Transform.defaultMaxListeners === (T as any).defaultMaxListeners);
"##, "T T-static\nfunction true false\ntrue false\ntrue true\ndata a\ndata b\nend\n");
}

#[test]
fn extends_transform_errors_in_transform_match_node() {
    extends_js_realm_check("errors", r##"import { Transform } from 'node:stream';
class Boom extends Transform {
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    const s = String(chunk);
    if (s === 'throw') throw new Error('thrown ' + s);
    if (s === 'cb') { cb(new Error('cb ' + s)); return; }
    cb(null, s);
  }
}
function run(label: string, input: string): void {
  const t = new Boom();
  t.on('data', (d: any) => console.log(label, 'data', String(d)));
  t.on('error', (e: Error) => console.log(label, 'error', e.message));
  t.on('close', () => console.log(label, 'close', t.destroyed));
  try { t.write(input); } catch (e: any) { console.log(label, 'sync catch', e.message); }
}
run('A', 'ok');
run('B', 'cb');
run('C', 'throw');
"##, "A data ok\nC sync catch thrown throw\nB error cb cb\nB close true\n");
}

#[test]
fn extends_transform_aot_field_and_this_identity_match_node() {
    extends_js_realm_check("field_identity", r##"import { Readable, Transform } from 'node:stream';
class Counter extends Transform {
  seen: number = 0;
  names: string[] = [];
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    this.seen += 1;
    this.names.push(String(chunk));
    cb(null, chunk);
  }
}
const t = new Counter();
let sameThis = 0;
t.on('data', function (this: any) { if (this === t) sameThis++; });
t.on('end', () => {
  console.log('seen', t.seen, t.names.join(','), 'sameThis', sameThis);
});
t.on('finish', function (this: any) { console.log('finish this===t', this === t); });
Readable.from(['p', 'q', 'r']).pipe(t);
"##, "seen 3 p,q,r sameThis 3\nfinish this===t true\n");
}

// The program also prints RSS-independent output only; the leak/RSS flatness (no leak_audit
// allowlist, ephemeron pair) is checked by the implementation's leak_audit scenario.
#[test]
fn extends_transform_many_construct_end_cycles_match_node() {
    extends_js_realm_check("cycles", r##"import { Transform } from 'node:stream';
class Echo extends Transform {
  total: number = 0;
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    this.total += chunk.length;
    cb(null, chunk);
  }
}
let done = 0;
let sum = 0;
function round(i: number): void {
  if (i === 2000) { console.log('cycles', done, 'sum', sum); return; }
  const t = new Echo();
  t.on('data', () => {});
  t.on('end', () => { done++; sum += t.total; round(i + 1); });
  t.end('abc');
}
round(0);
"##, "cycles 2000 sum 6000\n");
}

#[test]
fn extends_transform_aot_subclass_chain_matches_node() {
    extends_js_realm_check("aot_chain", r##"import { Readable, Transform } from 'node:stream';
class T extends Transform {
  prefix: string = 'T';
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    cb(null, this.prefix + ':' + String(chunk));
  }
}
class D extends T {
  constructor() { super({ highWaterMark: 5 }); this.prefix = 'D'; }
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {
    super._transform(String(chunk) + '!', enc, cb);
  }
}
const d = new D();
console.log(d instanceof D, d instanceof T, d instanceof Transform, d.writableHighWaterMark, d.constructor === D);
d.on('data', (x: any) => console.log('data', String(x)));
d.on('end', () => console.log('end'));
Readable.from(['u', 'v']).pipe(d);
"##, "true true true 5 true\ndata D:u!\ndata D:v!\nend\n");
}

#[test]
fn extends_transform_js_added_property_visible_through_any_alias_like_node() {
    extends_js_realm_check("any_alias", r##"import { Transform } from 'node:stream';
class T extends Transform {
  mine: number = 5;
}
const t = new T();
const alias: any = t;
(t as any).x = 1;
console.log(alias.x, (t as any).x, 'x' in alias, Object.keys(alias).includes('x'));
alias.y = 'why';
console.log((t as any).y, alias.mine, alias === t);
alias.mine = 9;
console.log(t.mine);
"##, "1 1 true true\nwhy 5 true\n9\n");
}

// Decided divergence (KNOWN_NODE_DIVERGENCES.md): Node reads `undefined` for every field in an override
// called by the base constructor; a typed AOT field is a clear runtime error instead.
#[test]
fn extends_transform_typed_field_read_before_super_is_an_error() {
    extends_js_realm_check("typed_pre_super", r##"import { Transform } from 'node:stream';
class Mine extends Transform {
  tag: string = 'tag-set';
  get _construct(): any {
    return this.tag === 'x' ? undefined : undefined;
  }
}
try {
  new Mine();
  console.log('no error');
} catch (e: any) {
  console.log(e.name, e.message);
}
"##, "ReferenceError Cannot read field `tag` before super() returned: only `any` or optional fields can be read from an override called by the base constructor\n");
}

#[test]
fn extends_transform_static_accessors_reach_js_like_node() {
    extends_js_realm_check("static_accessors", r##"import { Transform } from 'node:stream';
class T extends Transform {
  static _n: number = 5;
  static get n(): number { return T._n; }
  static set n(v: number) { T._n = v; }
}
const a: any = T;
console.log(a.n);
a.n = 9;
console.log(a.n, T.n);
"##, "5\n9 9\n");
}

// Node (recorded): a field an override wrote while the base constructor ran reads back the written value (typed or
// not); the field definitions after `super()` then overwrite it. A never-written typed field stays a documented
// ReferenceError (`extends_transform_typed_field_read_before_super_is_an_error`).
#[test]
fn extends_transform_field_written_before_super_reads_back_like_node() {
    extends_js_realm_check("pre_super_read_back", r##"import { Transform } from 'node:stream';
const seen: any[] = [];
class Mine extends Transform {
  loose: any;
  num: number = 1;
  get _construct(): any {
    this.loose = 'w';
    seen.push(this.loose);
    this.loose = this.loose + '2';
    seen.push(this.loose);
    this.num = 7;
    seen.push(this.num);
    return undefined;
  }
}
const m = new Mine();
console.log(JSON.stringify(seen), m.loose, m.num);
"##, "[\"w\",\"w2\",7] undefined 1\n");
}

#[test]
fn extends_transform_derived_class_field_writes_read_back_like_node() {
    extends_js_realm_check("pre_super_derived", r##"import { Transform } from 'node:stream';
const seen: any[] = [];
class Base extends Transform {
  a: any;
  n: number = 1;
}
class Derived extends Base {
  b: any;
  s: string = 'init';
  get _construct(): any {
    this.a = 'A';
    this.b = 'B';
    this.s = 'S';
    seen.push(this.a, this.b, this.s);
    return undefined;
  }
}
const d = new Derived();
console.log(JSON.stringify(seen), d.a, d.b, d.s, d.n);
"##, "[\"A\",\"B\",\"S\"] undefined undefined init 1\n");
}

// More than 64 fields: the written set is not a fixed-width mask.
#[test]
fn extends_transform_class_with_many_fields_reads_back_pre_super_writes_like_node() {
    let mut source = String::from("import { Transform } from 'node:stream';\nconst seen: any[] = [];\nclass Big extends Transform {\n");
    for index in 0..70 {
        source.push_str(&format!("  f{index}: any;\n"));
    }
    source.push_str("  get _construct(): any {\n    this.f69 = \"last\";\n    this.f3 = \"three\";\n    seen.push(this.f69, this.f3, this.f4, this.f68);\n    return undefined;\n  }\n}\nconst b = new Big();\nconsole.log(JSON.stringify(seen), b.f69, b.f3);\n");
    extends_js_realm_check("pre_super_many_fields", &source, "[\"last\",\"three\",null,null] undefined undefined\n");
}

// A class declared inside a function that captures a local and extends a JS-realm class (Node-recorded output).
#[test]
fn extends_transform_local_class_capturing_locals_matches_node() {
    extends_js_realm_check("local_capture", r##"import { Readable, Transform } from 'node:stream';
function make(suffix: string, times: number) {
  class Local extends Transform {
    _transform(chunk: any, enc: any, cb: any) { this.push(String(chunk).repeat(times) + suffix); cb(); }
  }
  return new Local();
}
const a = make('-a', 1), b = make('-b', 2);
a.on('data', (d: any) => console.log('a', String(d)));
b.on('data', (d: any) => console.log('b', String(d)));
console.log(a instanceof Transform, b instanceof Transform, a.constructor.name);
Readable.from(['x']).pipe(a);
Readable.from(['y']).pipe(b);
"##, "true true Local\na x-a\nb yy-b\n");
}

// Classes in bare module-level blocks (the layout of Node's own tests): the same name in several blocks, a capture of
// a block-local const, and JS-realm bases (Node-recorded output).
#[test]
fn classes_declared_in_module_level_blocks_match_node() {
    extends_js_realm_check("module_blocks", r##"import { Transform } from 'node:stream';
const base = 5;
{
  class Foo { toString(): string { return 'Bar'; } }
  console.log(String(new Foo()), new Foo() instanceof Foo, new Foo().constructor.name);
}
{
  class Foo { x: number = 1; }
  class Sub extends Foo { y: number = 2; }
  console.log(new Sub().x, new Sub().y, new Foo().constructor.name);
}
{
  const n: number = 3;
  class Cap { v: number = n + base; }
  console.log(new Cap().v);
}
const out: string[] = [];
{
  class Up extends Transform {
    _transform(c: any, e: any, cb: any) { this.push(String(c).toUpperCase()); cb(); }
  }
  const t = new Up();
  t.on('data', (d: any) => out.push(String(d)));
  t.end('ab');
}
{
  class Up extends Transform {
    _transform(c: any, e: any, cb: any) { this.push(String(c) + '!'); cb(); }
  }
  const t = new Up();
  t.on('data', (d: any) => out.push(String(d)));
  t.end('cd');
}
setTimeout(() => console.log(out.sort().join(',')), 20);
"##, "Bar true Foo\n1 2 Foo\n8\nAB,cd!\n");
}

// PR B: every evaluation owns its JS class, so the class value of a local JS-base class is `A`, `a.constructor === A`,
// `a instanceof A` and `a instanceof B` is false. The shared lifted class cannot tell evaluations apart yet.
#[test]
fn extends_transform_local_class_value_identity_matches_node() {
    extends_js_realm_check("local_identity", r##"import { Transform } from 'node:stream';
import { EventEmitter } from 'node:events';
function make(suffix: string) {
  class Local extends Transform {
    static tag = 'T';
    _transform(chunk: any, enc: any, cb: any) { this.push(String(chunk) + suffix); cb(); }
  }
  return Local;
}
const A = make('-a'), B = make('-b');
const a = new A(), b = new B();
console.log(a.constructor === A, b.constructor === B, a instanceof A, b instanceof B, a instanceof Transform, A.name, a.constructor === b.constructor, a instanceof B);
console.log(A !== B, Object.getPrototypeOf(A) === Transform, Object.getPrototypeOf(a) === A.prototype, A.prototype.isPrototypeOf(a), A.prototype.isPrototypeOf(b), a instanceof EventEmitter, (A as any).tag);
const out: string[] = [];
a.on('data', (d: any) => out.push(String(d)));
b.on('data', (d: any) => out.push(String(d)));
a.end('x');
b.end('y');
setTimeout(() => console.log(out.join(',')), 20);
"##, "true true true true true Local false false\ntrue true true true false true T\nx-a,y-b\n");
}

// A local class derived from another capturing local JS-base class: its class value extends the base's value, so
// `getPrototypeOf(Derived) === Base`; the derived constructor forwards its rest arguments to the base.
#[test]
fn extends_transform_local_class_derived_from_a_local_class_matches_node() {
    extends_js_realm_check("local_derived", r##"import { Transform } from 'node:stream';
function make(s: string): any {
  class Base extends Transform {
    _transform(c: any, e: any, cb: any) { this.push(String(c) + s); cb(); }
  }
  class Derived extends Base {
    tag(): string { return 'd' + s; }
  }
  return { Base, Derived };
}
const m1 = make('-1'), m2 = make('-2');
const d1 = new m1.Derived(), d2 = new m2.Derived();
console.log(d1 instanceof m1.Derived, d1 instanceof m1.Base, d1 instanceof m2.Base, Object.getPrototypeOf(m1.Derived) === m1.Base, d1.tag(), d2.tag(), d1.constructor === m1.Derived);
const out: string[] = [];
d1.on('data', (d: any) => out.push(String(d)));
d2.on('data', (d: any) => out.push(String(d)));
d1.end('x');
d2.end('y');
setTimeout(() => console.log(out.join(',')), 20);
"##, "true true false true d-1 d-2 true\nx-1,y-2\n");
}

#[test]
fn extends_transform_local_class_in_a_loop_with_constructor_matches_node() {
    extends_js_realm_check("local_loop", r##"import { Transform } from 'node:stream';
const out: string[] = [];
function run(values: string[]) {
  for (const s of values) {
    class L extends Transform {
      tag: string;
      constructor(tag: string) { super(); this.tag = tag; }
      _transform(chunk: any, enc: any, cb: any) { this.push(String(chunk) + s + this.tag); cb(); }
    }
    const t = new L('!');
    t.on('data', (d: any) => out.push(String(d)));
    t.on('end', () => console.log(out.join(',')));
    t.end('c');
  }
}
run(['p', 'q']);
"##, "cp!,cq!\ncp!,cq!\n");
}
