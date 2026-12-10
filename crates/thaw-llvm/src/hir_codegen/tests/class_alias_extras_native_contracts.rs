// Extras gained through an `any` alias live with the native object, not with the alias wrapper: they survive the
// wrapper being released and rebuilt, and instances that gained extras are not pinned. Expected output from node 22.

#[test]
fn extras_survive_their_alias_wrapper_being_released_and_rebuilt() {
    // 1500 instances each gain an extra through a short-lived alias (the wrappers are released, the extras are kept
    // by the native object); `held` gains extras before the churn and is aliased again afterwards, by a new wrapper
    // that takes them over.
    let source = r##"
class Dog { name: string = 'd'; legs: number = 4; }
function tag(t: Dog, i: number): void { const a: any = t; a.tag = i; }
function churn(): number {
  let total = 0;
  for (let i = 0; i < 1500; i++) {
    const t = new Dog();
    tag(t, i);
    total += JSON.stringify(t).length;
  }
  return total;
}
function main(): void {
  const held = new Dog();
  tag(held, 7);
  console.log("total", churn());
  const c: any = held;
  console.log("held", c.tag, JSON.stringify(held), Object.keys(c).join(","));
  c.more = 'x';
  const d: any = held;
  console.log("more", d.more, JSON.stringify(held), Object.keys(held).join(","));
}
"##;
    assert_eq!(
        compile_and_run(source, "class_alias_extras_native"),
        r##"total 46890
held 7 {"name":"d","legs":4,"tag":7} name,legs,tag
more x {"name":"d","legs":4,"tag":7,"more":"x"} name,legs,tag,more
"##
    );
}
