// Static members of a class that captures locals belong to one evaluation of the class. Expected output from node 22.

#[test]
fn static_members_of_a_lifted_class_are_per_evaluation() {
    // Node-verified: static fields, methods, an accessor and a block per evaluation (a returned factory class and
    // a class declaration), a constructor and a static reading the class by name, instances of the two evaluations.
    let source = r##"
function makeRegistry(label: string): any {
  class Reg {
    static items: string[] = [];
    static made = 0;
    static add(x: string): number { this.items.push(label + x); return Reg.items.length; }
    static get size(): number { return this.items.length; }
    static { this.items.push('init-' + label); }
    id: number;
    constructor() { Reg.made++; this.id = Reg.made; }
    who(): string { return label; }
  }
  return Reg;
}
function counterDecl(step: number): string {
  class Counter {
    static count = 0;
    static bump(): number { Counter.count += step; return Counter.count; }
    n: number = step;
  }
  Counter.bump();
  Counter.bump();
  const c = new Counter();
  return Counter.count + ':' + c.n;
}
function main(): void {
  const A = makeRegistry('a'), B = makeRegistry('b');
  console.log(A.add('1'), A.add('2'), B.add('9'), A.size, B.size, A.items.join(), B.items.join());
  const a1 = new A(), a2 = new A(), b1 = new B();
  console.log(a1.id, a2.id, b1.id, A.made, B.made, a1 instanceof A, a1 instanceof B, a1.who());
  console.log(counterDecl(2), counterDecl(5));
}
"##;
    assert_eq!(
        compile_and_run(source, "class_static_per_eval"),
        r##"2 3 2 3 2 init-a,a1,a2 init-b,b9
1 2 1 2 1 true false a
4:2 10:5
"##
    );
}
