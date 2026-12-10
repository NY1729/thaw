// Chains of lifted classes: prototypes and static inheritance per evaluation. Expected output from node 22.

#[test]
fn derived_chains_of_lifted_classes_are_linked_per_evaluation() {
    // Node-verified: Base <- Mid <- Leaf declared in one function, called twice; instanceof, super calls, inherited statics.
    let source = r##"
function make(tag: string): any[] {
  class Base {
    static made = 0;
    static describe(): string { return 'base-' + tag; }
    constructor() { Base.made++; }
    who(): string { return 'B' + tag; }
  }
  class Mid extends Base {
    who(): string { return 'M' + tag + super.who(); }
  }
  class Leaf extends Mid {
    static leaves = 0;
    constructor() { super(); Leaf.leaves++; }
    who(): string { return 'L' + tag + super.who(); }
  }
  return [Base, Mid, Leaf];
}
function main(): void {
  const [B1, M1, L1] = make('1');
  const [B2, M2, L2] = make('2');
  const l1: any = new L1(), l2: any = new L2(), m2: any = new M2();
  console.log(l1.who(), l2.who(), m2.who());
  console.log(l1 instanceof L1, l1 instanceof M1, l1 instanceof B1, l1 instanceof L2, l1 instanceof B2, l2 instanceof B2, m2 instanceof L2);
  console.log(L1.describe(), L2.describe(), M2.describe(), L1.made, L2.made, B1.made, B2.made, L1.leaves, L2.leaves);
  console.log(Object.getPrototypeOf(L1) === M1, Object.getPrototypeOf(M2) === B2, Object.getPrototypeOf(M2) === B1);
  console.log(l1.constructor === L1, l2.constructor === L2, Object.getPrototypeOf(Object.getPrototypeOf(l2)) === M2.prototype);
}
"##;
    assert_eq!(
        compile_and_run(source, "class_derived_chain"),
        r##"L1M1B1 L2M2B2 M2B2
true true true false false true false
base-1 base-2 base-2 1 2 1 2 1 1
true true false
true true true
"##
    );
}
