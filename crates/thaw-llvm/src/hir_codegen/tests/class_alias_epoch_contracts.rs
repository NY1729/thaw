// Native integrity/descriptor changes made through the typed instance must reach an `any` alias that already read
// (and so synced) the object: the wrapper skips its re-sync only while the native state epoch is unchanged.
// Expected output from node 22 (strict mode).

#[test]
fn native_state_changes_reach_an_alias_wrapper_that_already_synced_clean() {
    let source = r##"
class Dog { name: string = 'd'; age: number = 3; bark(): string { return 'w'; } }
function main(): void {
  const q = new Dog();
  const p: any = q;
  console.log(Object.keys(p).join(','), Object.isFrozen(p), Object.isSealed(p), Object.isExtensible(p), p.name, p.age);
  Object.preventExtensions(q);
  console.log(Object.isExtensible(p));
  try { p.extra = 1; console.log('no throw'); } catch (e) { console.log('threw'); }
  Object.seal(q);
  console.log(Object.isSealed(p), Object.isFrozen(p));
  try { console.log(delete p.name); } catch (e) { console.log('threw'); }
  console.log(Object.keys(p).join(','));
  Object.defineProperty(q, 'age', { value: 4, writable: false });
  console.log(p.age, Object.getOwnPropertyDescriptor(p, 'age')!.writable);
  try { p.age = 5; console.log('no throw'); } catch (e) { console.log('threw'); }
  console.log(p.age);
  Object.freeze(q);
  console.log(Object.isFrozen(p));
  try { p.name = 'z'; console.log('no throw'); } catch (e) { console.log('threw'); }
  console.log(p.name, JSON.stringify(p));
}
"##;
    assert_eq!(
        compile_and_run(source, "class_alias_epoch_resync"),
        r##"name,age false false true d 3
false
threw
true false
threw
name,age
4 false
threw
4
true
threw
d {"name":"d","age":4}
"##
    );
}
