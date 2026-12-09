// `delete` of a declared field through an `any` alias of a class instance removes it from the instance.
// Expected output from node 22 (strict mode).

#[test]
fn deleting_a_declared_field_through_an_any_alias_removes_it_from_the_class_instance() {
    // Node-verified: after `delete p.name` the alias reads undefined and the key is gone from `in`, hasOwnProperty,
    // Object.keys/entries, for-in, JSON and console.log of the instance (typed and alias views); writing it again
    // adds it back last; a frozen instance refuses the delete.
    let source = r##"
class Dog { name: string = 'd'; age: number = 3; bark(): string { return 'w'; } }
function main(): void {
  const q = new Dog();
  const o = new Dog();
  const p: any = q;
  console.log(delete p.name, p.name, 'name' in p, p.hasOwnProperty('name'), Object.keys(p).join(','));
  console.log(Object.keys(q).join(','), JSON.stringify(q), Object.hasOwn(q, 'name'), q.hasOwnProperty('age'));
  console.log(q);
  const ks: string[] = [];
  for (const k in p) ks.push(k);
  console.log(ks.join(','), JSON.stringify(p), JSON.stringify(Object.entries(p)));
  console.log(delete p.name, delete p.nope, delete p.bark);
  p.name = 'again';
  console.log(Object.keys(p).join(','), Object.keys(q).join(','), JSON.stringify(q), q.name, p.name);
  console.log(JSON.stringify(o), Object.keys(o).join(','));
  Object.freeze(q);
  try { console.log(delete p.age); } catch (e) { console.log('threw'); }
  console.log(Object.keys(q).join(','));
}
"##;
    assert_eq!(
        compile_and_run(source, "class_alias_delete_field"),
        r##"true undefined false false age
age {"age":3} false true
Dog { age: 3 }
age {"age":3} [["age",3]]
true true true
age,name age,name {"age":3,"name":"again"} again again
{"name":"d","age":3} name,age
threw
age,name
"##
    );
}
