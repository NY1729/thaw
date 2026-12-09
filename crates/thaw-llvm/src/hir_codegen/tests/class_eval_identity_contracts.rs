// Each evaluation of a class that captures locals has its own constructor and prototype.
// Expected output from node 22.

#[test]
fn lifted_classes_have_a_constructor_and_prototype_per_evaluation() {
    // Node-verified: `a.constructor !== b.constructor` between two evaluations of a declaration (function calls and a
    // loop) and of a class-expression factory, `x.constructor === Made` within one evaluation, prototypes per
    // evaluation, `instanceof` through `.constructor`, on typed and `any` instances.
    let source = r##"
function mk(label: string): any {
  class Made { tag(): string { return label; } }
  const M = Made;
  return [new Made(), M];
}
function mk2(label: string): any {
  return class Made2 { tag(): string { return label; } };
}
function typed(label: string): string {
  class K { v: string = label; }
  const a = new K();
  const b = new K();
  return [a.constructor === b.constructor, a.constructor === K, a instanceof K, (a.constructor as any).name].join(' ');
}
function loop(): string {
  const ctors: any[] = [];
  const objs: any[] = [];
  for (let i = 0; i < 3; i++) {
    class Cell { n: number = i; }
    ctors.push(Cell);
    objs.push(new Cell());
  }
  return [ctors[0] === ctors[1], objs[1].constructor === ctors[1], objs[1].constructor === ctors[2], objs[2] instanceof ctors[2], objs[2] instanceof ctors[0], ctors[1].name].join(' ');
}
function main(): void {
  const [a, Ma] = mk('a'), [b, Mb] = mk('b');
  console.log(a.constructor === b.constructor, a.constructor.name, a instanceof b.constructor, a.constructor === Ma, Ma === Mb);
  const A = mk2('a'), B = mk2('b');
  const x = new A(), y = new B();
  console.log(A === B, x.constructor === A, y.constructor === B, x.constructor === y.constructor, x instanceof B, x.tag(), y.tag());
  console.log(Object.getPrototypeOf(x) === A.prototype, Object.getPrototypeOf(x) === Object.getPrototypeOf(y));
  console.log(typed('p'));
  console.log(loop());
}
"##;
    assert_eq!(
        compile_and_run(source, "class_eval_identity"),
        r##"false Made false true false
false true true false false a b
true false
true true true K
false true false true false Cell
"##
    );
}

#[test]
fn an_instance_built_through_an_any_constructor_is_linked_to_its_evaluation() {
    // Node-verified: no `Object.getPrototypeOf` has linked the instance before the first `.constructor` read or
    // `instanceof`; the constructor values are `any` locals (a class expression and a returned class declaration).
    let source = r##"
function mkE(label: string): any {
  return class Reg { name2: string = label; tag(): string { return label; } };
}
function mkS(label: string): any {
  class Reg2 { tag(): string { return label; } }
  return Reg2;
}
function main(): void {
  const E = mkE('e'), E2 = mkE('f'), S = mkS('s');
  const e = new E(), e2 = new E2(), s = new S();
  // constructor first, instanceof first, neither preceded by getPrototypeOf
  console.log(e.constructor === E, e instanceof E, e instanceof E2, e2.constructor === E);
  console.log(s instanceof S, s.constructor === S, s.constructor.name, e.tag(), e2.tag(), s.tag());
}
"##;
    assert_eq!(
        compile_and_run(source, "class_eval_identity_any_ctor"),
        r##"true true false false
true true Reg2 e f s
"##
    );
}
