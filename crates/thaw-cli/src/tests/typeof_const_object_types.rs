// `typeof Name` over a top-level const object, and the enum-like `(typeof Name)[keyof typeof Name]` union.
// Expected output was produced by Node 22 (type stripping) running the same program.
#[test]
fn typeof_const_object_and_value_union_annotations() {
    let source = r#"const Category = { Tool: 'tool', Food: 'food' } as const;
type Category = (typeof Category)[keyof typeof Category];
const Limits = { max: 10, min: 1 };
interface Item { sku: string; category: Category; }
function label(category: Category): string {
  return category === Category.Tool ? 'tools' : 'food';
}
function span(limits: typeof Limits): number {
  return limits.max - limits.min;
}
const items: Item[] = [{ sku: 'H1', category: Category.Tool }, { sku: 'A1', category: Category.Food }];
console.log(items.map((item) => label(item.category)).join(','), span(Limits), Object.values(Category));
"#;
    assert_eq!(
        build_and_run_js("typeof_const_object", "main.ts", source, None),
        "tools,food 9 [ 'tool', 'food' ]\n"
    );
}
