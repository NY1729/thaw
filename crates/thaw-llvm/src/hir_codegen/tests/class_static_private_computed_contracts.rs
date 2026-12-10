// Statics of a class that captures locals: private and computed static members, and classes of the same name in
// different functions. Expected output from node 22.

#[test]
fn private_and_computed_statics_of_a_lifted_class_are_per_evaluation() {
    // Node-verified: static private field and method, computed static field and method keys, `this` in a static, per evaluation.
    let source = r##"
function make(label: string, key: string): any {
  class Box {
    static #made = 0;
    static #bump(): number { return ++Box.#made; }
    static [key]: string = label + '-static';
    static ['m' + key](): string { return label + Box.#made; }
    static seen(): number { return this.#made; }
    id: number;
    constructor() { this.id = Box.#bump(); }
    peek(): number { return Box.#made; }
  }
  return Box;
}
function main(): void {
  const A = make('a', 'k1'), B = make('b', 'k2');
  const a1 = new A(), a2 = new A(), b1 = new B();
  console.log(a1.id, a2.id, b1.id, a1.peek(), b1.peek(), A.seen(), B.seen());
  console.log(A.k1, B.k2, A.k2, A.mk1(), B.mk2(), Object.keys(A).join(), Object.keys(B).join());
}
"##;
    assert_eq!(
        compile_and_run(source, "class_static_private_computed"),
        r##"1 2 1 2 1 2 1
a-static b-static undefined a2 b1 k1 k2
"##
    );
}

#[test]
fn same_named_derived_and_base_classes_in_different_functions_keep_their_own_statics() {
    // Node-verified: two functions declare an `Item`, one derived from a base that names itself in its constructor.
    let source = r##"
function f1(label: string): string {
  class Base {
    static n = 0;
    constructor() { Base.n++; }
    who(): string { return label + Base.n; }
  }
  class Item extends Base {
    static kind = 'one';
    tag(): string { return label + this.who() + Item.kind; }
  }
  const a = new Item();
  const b = new Item();
  return a.tag() + ' ' + b.tag() + ' ' + Base.n + ' ' + Item.kind;
}
function f2(label: string): string {
  class Item {
    static kind = 'two';
    static count = 0;
    constructor() { Item.count++; }
    tag(): string { return label + Item.count + Item.kind; }
  }
  const a = new Item();
  return a.tag() + ' ' + Item.count + ' ' + Item.kind;
}
function main(): void {
  console.log(f1('x'));
  console.log(f2('y'));
  console.log(f1('z'));
}
"##;
    assert_eq!(
        compile_and_run(source, "class_static_same_name"),
        r##"xx2one xx2one 2 one
y1two 1 two
zz2one zz2one 2 one
"##
    );
}
