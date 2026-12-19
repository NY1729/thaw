// A class field initialised with `new Generic<Arg>()` and no annotation takes the specialized class as its type.
// Expected output was produced by Node 22 (type stripping) running the same program.
#[test]
fn field_initialised_with_a_generic_class_instance() {
    let source = r#"interface Item { sku: string; qty: number; }
class Repo<T extends { sku: string }> {
  private items = new Map<string, T>();
  upsert(t: T): void { this.items.set(t.sku, t); }
  get(sku: string): T | undefined { return this.items.get(sku); }
}
class Inventory {
  readonly repo = new Repo<Item>();
  add(item: Item): void { this.repo.upsert(item); }
}
const inv = new Inventory();
inv.add({ sku: 'a', qty: 1 });
console.log(inv.repo.get('a'), inv.repo.get('b'));
"#;
    assert_eq!(
        build_and_run_js("generic_class_field", "main.ts", source, None),
        "{ sku: 'a', qty: 1 } undefined\n"
    );
}
