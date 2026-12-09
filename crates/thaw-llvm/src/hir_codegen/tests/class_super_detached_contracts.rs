// A method that calls `super.m()` and reads `this` compiles (its detached variant has no receiver for the super
// call). Expected output from node 22.

#[test]
fn a_method_using_super_and_this_compiles_and_a_detached_call_throws() {
    // Node-verified. The detached (unbound `this`) variant of such a method used to fail to compile with
    // `unknown variable `this``, which broke every derived method that called `super.m()` and read `this`.
    let source = r##"
class Animal {
  name: string;
  constructor(name: string) { this.name = name; }
  speak(): string { return this.name + ' makes a sound'; }
}
class Dog extends Animal {
  speak(): string { return super.speak() + ' / ' + this.name + ' barks'; }
}
function main(): void {
  const d = new Dog('d');
  console.log(d.speak());
  const detached = d.speak;
  try { console.log(detached()); } catch (e) { console.log(e instanceof TypeError); }
}
"##;
    assert_eq!(
        compile_and_run(source, "super_and_this"),
        "d makes a sound / d barks\ntrue\n"
    );
}
