// Local classes and class factories that capture locals of their function are lifted with per-evaluation identity.
// Expected output from node 22.

#[test]
fn classes_capturing_locals_of_their_function_are_lifted_with_per_evaluation_identity() {
    // Node-verified. A class declared in a function (or loop) that reads parameters and locals of that function, a
    // reassigned counter shared with its instances, a derived local class, and instanceof between evaluations.
    let source = r##"
class Plain { v: number = 1; }
function describe(label: string, n: number): string {
  class Made {
    tag: string = label + '!';
    count: number;
    constructor(count: number) { this.count = count + n; }
    show(): string { return label + ':' + this.tag + ':' + this.count; }
  }
  const a = new Made(1);
  const b = new Made(2);
  return a.show() + ' ' + b.show() + ' ' + (a instanceof Made) + ' ' + a.constructor.name + ' ' + JSON.stringify(a) + ' ' + Object.keys(a).join();
}
function loops(): string {
  const out: string[] = [];
  const first: any[] = [];
  for (let i = 0; i < 3; i++) {
    class Cell { get(): number { return i * 10; } }
    first.push(new Cell());
    out.push(String(new Cell().get()));
  }
  return out.join(',') + ' ' + first.map((c) => c.get()).join('/');
}
function chain(prefix: string): string {
  class Base { who(): string { return prefix + 'base'; } }
  class Derived extends Base { who(): string { return super.who() + '+derived:' + prefix; } }
  const d = new Derived();
  return d.who() + ' ' + (d instanceof Base) + ' ' + (d instanceof Derived);
}
function counterDemo(start: number): string {
  let count = start;
  class Counter {
    inc(): number { count += 1; return count; }
    peek(): number { return count; }
  }
  const a = new Counter();
  const b = new Counter();
  a.inc(); b.inc(); count = count + 10;
  return a.peek() + ',' + b.peek() + ',' + count + ',' + a.inc();
}
function identities(): string {
  const objs: any[] = [];
  const rows: string[] = [];
  for (let i = 0; i < 3; i++) {
    class K { n: number = i; get(): number { return this.n * 2; } }
    objs.push(new K());
    let row = '';
    for (let j = 0; j < objs.length; j++) row += (objs[j] instanceof K) ? 'T' : 'F';
    rows.push(row);
  }
  return rows.join(' ') + ' ' + objs.length + ' ' + objs[2].get();
}
function main(): void {
  console.log(describe('x', 5));
  console.log(describe('y', 7));
  console.log(loops());
  console.log(chain('p-'));
  console.log(counterDemo(1));
  console.log(counterDemo(100));
  console.log(identities());
  console.log(new Plain().v);
}
"##;
    assert_eq!(
        compile_and_run(source, "class_capture_lifting"),
        r##"x:x!:6 x:x!:7 true Made {"tag":"x!","count":6} tag,count
y:y!:8 y:y!:9 true Made {"tag":"y!","count":8} tag,count
0,10,20 0/10/20
p-base+derived:p- true true
13,13,13,14
112,112,112,113
T FT FFT 3 4
1
"##
    );
}

#[test]
fn a_class_factory_capturing_locals_returns_constructors_with_their_own_captures() {
    // Node-verified. `return class { ... }` that reads the factory parameters becomes a constructor function binding them
    // (and a fresh class token); two evaluations keep their own captured values.
    let source = r##"
function makeCounter(label: string, step: number): any {
  return class Counter {
    n: number = 0;
    constructor(start: number) { this.n = start; }
    next(): string { this.n += step; return label + this.n; }
  };
}
function main(): void {
  const A = makeCounter('a', 2);
  const B = makeCounter('b', 10);
  const a = new A(1);
  const b = new B(5);
  console.log(a.next(), a.next(), b.next(), Object.keys(a).join(), JSON.stringify(b));
  console.log(typeof A, a instanceof A === a instanceof A);
  const a2 = new A(100);
  console.log(a2.next(), a.n);
}
"##;
    assert_eq!(
        compile_and_run(source, "class_factory_capture"),
        "a3 a5 b15 n {\"n\":15}
function true
a102 5
"
    );
}
