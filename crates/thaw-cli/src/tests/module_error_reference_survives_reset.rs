// An Error is referenced from memory the arena mark cannot scan: a Json string holds its address as text (`any`,
// an `any` cause, Set members), an Error's stored props name other Errors, and a typed copy of an `any` Error is an
// alias of it. Those references must keep the Error (and its props) alive across resets. Expected output recorded
// from Node.
fn module_error_reference_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-module_error_ref_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_POISON", "1")
        .env("THAW_ARENA_CHECK_SWEEP", "1")
        .env("THAW_ARENA_STRESS", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn module_level_references_to_an_error_keep_its_props_across_resets() {
    module_error_reference_check(
        "bindings",
        "function churn(i: number): number { const s = { a: 'x' + i, b: [i, i + 1], c: new Error('m' + i).message }; return s.a.length + s.b.length + s.c.length; }
const direct: any = new Error(); direct.code = 'S';
const assigned: any = new Error(); assigned.message = 'M' + 1;
const set = new Set<any>(); { const f: any = new Error('b' + 1); f.code = 'S'; set.add(f); }
class Holder { v: any; constructor() { const f: any = new Error('c' + 1); f.code = 'S'; this.v = f; } }
const holder = new Holder();
class Sub extends Error { x = 'X'; }
const sub: any = new Sub('q' + 1); sub.code = 'S';
function withCause(): any { const f: any = new Error('d' + 1); f.code = 'S'; const options: any = { cause: f }; return new Error('a', options); }
const caused: any = withCause();
const other = new Error('a'); { const f = new Error('e' + 1); (f as any).code = 'S'; (other as any).other = f; }
function typed(): Error { const f: any = new Error('g' + 1); f.code = 'S'; return f; }
const copy = typed();
class Field { err: Error; constructor(e: any) { this.err = e; } }
function field(): Field { const f: any = new Error('h' + 1); f.code = 'S'; return new Field(f); }
const held = field();
function read(): string {
  return [direct.code, assigned.message, Array.from(set)[0].code, holder.v.code, holder.v.message, sub.code, sub.message,
    caused.cause.code, (other as any).other.code, (copy as any).code, copy.message, (held.err as any).code, held.err.message].join();
}
let sum = 0;
for (let i = 0; i < 600; i++) {
  sum += churn(i);
  if (i % 100 === 0) console.log(read());
}
console.log(sum > 0);
",
        &format!("{}true\n", "S,M1,S,S,c1,S,q1,S,S,S,g1,S,h1\n".repeat(6)),
    );
}

// The arena reuses reclaimed memory, so a new Error can sit where the last reset freed something.
#[test]
fn an_error_allocated_in_reclaimed_memory_is_not_taken_for_dead() {
    module_error_reference_check(
        "reused_address",
        "let e: any = null;
let t: any = null;
let bad = 0;
for (let i = 0; i < 300; i++) {
  e = new Error('m' + i); e.code = 'S' + i;
  if (i % 7 === 0) t = e;
  if (e.code !== 'S' + i || e.message !== 'm' + i || t.code !== 'S' + (i - (i % 7))) bad++;
}
console.log(bad);
",
        "0\n",
    );
}

#[test]
fn a_server_turn_reset_keeps_module_level_errors() {
    module_error_reference_check(
        "server",
        "import { createServer, get } from 'node:http';
const e: any = new Error('b' + 1); e.code = 'S';
const t: Error = e;
const server = createServer((req, res) => { const s = { a: 'x' + 1 }; res.end([e.code, (t as any).code, e.message, s.a].join()); });
server.listen(0, () => {
  const port = (server.address() as any).port;
  const go = (k: number) => {
    get('http://127.0.0.1:' + port + '/', (res) => {
      let body = '';
      res.on('data', (c) => { body += c; });
      res.on('end', () => {
        if (body !== 'S,S,b1,x1' || k === 20) { console.log(k, body); server.close(); return; }
        go(k + 1);
      });
    });
  };
  go(0);
});
",
        "20 S,S,b1,x1\n",
    );
}
