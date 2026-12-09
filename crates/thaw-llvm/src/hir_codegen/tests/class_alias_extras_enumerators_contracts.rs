// Own keys added to a class instance through an `any` alias are listed by the typed enumerators too.
// Expected output from node 22.

#[test]
fn keys_added_through_an_any_alias_are_enumerated_on_the_typed_class_instance() {
    // Node-verified: integer-like keys first, then the declared fields, then the added keys in insertion order,
    // for Object.keys/values/entries, for-in, getOwnPropertyNames and hasOwn on the typed receiver. An instance
    // that was never aliased lists only its declared fields. The any alias (an engine object) is the order oracle.
    let source = r##"
class Dog { name: string = 'd'; age: number = 3; bark(): string { return this.name + '!'; } }
function show(label: string, v: any): void { console.log(label, JSON.stringify(v)); }
function main(): void {
  const q = new Dog();
  const o = new Dog();
  const p: any = q;
  p.z = 5; p.arr = [1, 2]; p.s = 'x'; p[7] = 'seven';
  console.log(Object.keys(q).join(','));
  console.log(Object.keys(o).join(','));
  show('values', Object.values(q));
  show('entries', Object.entries(q));
  const ks: string[] = [];
  for (const k in q) ks.push(k);
  console.log(ks.join(','));
  console.log(Object.getOwnPropertyNames(q).join(','));
  console.log(q.hasOwnProperty('z'), Object.hasOwn(q, 'z'), Object.hasOwn(q, 'name'), Object.hasOwn(q, 'bark'), Object.hasOwn(o, 'z'));
  // Order oracle: the any alias is an engine object and lists the same keys in the same order.
  console.log(Object.keys(p).join(',') === Object.keys(q).join(','), JSON.stringify(Object.entries(p)) === JSON.stringify(Object.entries(q)));
  const viaAlias: string[] = [];
  for (const k in p) viaAlias.push(k);
  console.log(viaAlias.join(',') === ks.join(','));
  show('spread', { ...q });
  console.log(q);
}
"##;
    assert_eq!(
        compile_and_run(source, "class_alias_extras_enumerators"),
        r##"7,name,age,z,arr,s
name,age
values ["seven","d",3,5,[1,2],"x"]
entries [["7","seven"],["name","d"],["age",3],["z",5],["arr",[1,2]],["s","x"]]
7,name,age,z,arr,s
7,name,age,z,arr,s
true true true false false
true true
true
spread {"7":"seven","name":"d","age":3,"z":5,"arr":[1,2],"s":"x"}
Dog { '7': 'seven', name: 'd', age: 3, z: 5, arr: [ 1, 2 ], s: 'x' }
"##
    );
}
