// Per-evaluation class prototypes follow their instances: the registry entry of an evaluation whose constructor
// value is gone is kept by the instance's native record, and the table is swept (bounded). Node-verified output.

#[test]
fn evaluation_prototypes_follow_instances_through_wrapper_release_and_rebuild() {
    // 1500 evaluations (past the registry sweep threshold) each keep one instance alive in a closure whose
    // constructor value is unreachable; every round re-aliases each instance, building wrappers that were
    // released in between. The aliases keep `.constructor` per evaluation and the class name.
    let source = r##"
function make(tag: string): () => any {
  class Item { label: string = tag; hello(): string { return 'hi ' + this.label; } }
  const t = new Item();
  return () => { const a: any = t; return a; };
}
function main(): void {
  const getters: Array<() => any> = [];
  for (let i = 0; i < 1500; i++) getters.push(make('e' + i));
  let badName = 0, badSame = 0, badDistinct = 0, badLabel = 0;
  for (let round = 0; round < 3; round++) {
    for (let i = 0; i < 1500; i++) {
      const b = getters[i]();
      const c = getters[i]();
      const d = getters[(i + 1) % 1500]();
      if (b.constructor.name !== 'Item') badName++;
      if (b.constructor !== c.constructor) badSame++;
      if (b.constructor === d.constructor) badDistinct++;
      if (b.label !== 'e' + i || b.hello() !== 'hi e' + i) badLabel++;
    }
  }
  console.log(badName, badSame, badDistinct, badLabel);
}
"##;
    assert_eq!(compile_and_run(source, "class_registry_release"), "0 0 0 0\n");
}

// Nothing but the native objects holds the instances: no getter ever crosses into JavaScript, so no reference left
// there can keep an evaluation's prototype alive until the first view.
#[test]
fn evaluation_prototypes_last_until_the_first_view_of_a_natively_held_instance() {
    let source = r##"
function make(tag: string): () => any {
  class Item { label: string = tag; hello(): string { return 'hi ' + this.label; } }
  const t = new Item();
  return () => { const a: any = t; return a; };
}
class Cell { get: () => any; constructor(get: () => any) { this.get = get; } }
function main(): void {
  const cells: Cell[] = [];
  for (let i = 0; i < 30; i++) cells.push(new Cell(make('e' + i)));
  let badName = 0, badDistinct = 0, badLabel = 0;
  for (let i = 0; i < 30; i++) {
    const b = cells[i].get();
    const d = cells[(i + 1) % 30].get();
    if (b.constructor.name !== 'Item') badName++;
    if (b.constructor === d.constructor) badDistinct++;
    if (b.label !== 'e' + i || b.hello() !== 'hi e' + i) badLabel++;
  }
  console.log(badName, badDistinct, badLabel);
}
"##;
    assert_eq!(
        compile_and_run_with_env(source, "class_registry_first_view", &[("THAW_JS_GC_STRESS", "1")]),
        "0 0 0\n"
    );
}

#[test]
fn evaluation_prototypes_survive_gc_stress() {
    let source = r##"
function make(tag: string): () => any {
  class Item { label: string = tag; hello(): string { return 'hi ' + this.label; } }
  const t = new Item();
  return () => { const a: any = t; return a; };
}
function main(): void {
  const getters: Array<() => any> = [];
  for (let i = 0; i < 30; i++) getters.push(make('e' + i));
  let badName = 0, badSame = 0, badDistinct = 0, badLabel = 0;
  for (let round = 0; round < 3; round++) {
    for (let i = 0; i < 30; i++) {
      const b = getters[i]();
      const c = getters[i]();
      const d = getters[(i + 1) % 30]();
      if (b.constructor.name !== 'Item') badName++;
      if (b.constructor !== c.constructor) badSame++;
      if (b.constructor === d.constructor) badDistinct++;
      if (b.label !== 'e' + i || b.hello() !== 'hi e' + i) badLabel++;
    }
  }
  console.log(badName, badSame, badDistinct, badLabel);
}
"##;
    assert_eq!(
        compile_and_run_with_env(source, "class_registry_release_stress", &[("THAW_JS_GC_STRESS", "1")]),
        "0 0 0 0\n"
    );
}
