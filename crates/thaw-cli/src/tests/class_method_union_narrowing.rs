// A union-typed parameter of a class method narrows through `switch (e.kind)` and `if (e.kind === ...)` like a function's
// parameter does. Expected output was produced by Node 22 (type stripping) running the same program.
#[test]
fn class_method_narrows_a_discriminated_union_parameter() {
    let source = r#"type Ev = { kind: 'add'; item: number } | { kind: 'remove'; sku: string };
class Box { look(sku: string): string { return sku + '?'; } }
const box = new Box();
class Inv {
  viaSwitch(e: Ev): void {
    switch (e.kind) {
      case 'remove': { console.log(box.look(e.sku)); break; }
      case 'add': { console.log(e.item + 1); break; }
    }
  }
  viaIf(e: Ev): void {
    if (e.kind === 'remove') { console.log(box.look(e.sku)); }
  }
}
const inv = new Inv();
inv.viaSwitch({ kind: 'remove', sku: 'x' });
inv.viaSwitch({ kind: 'add', item: 4 });
inv.viaIf({ kind: 'remove', sku: 'y' });
"#;
    assert_eq!(
        build_and_run_js("class_method_union_narrowing", "main.ts", source, None),
        "x?\n5\ny?\n"
    );
}
