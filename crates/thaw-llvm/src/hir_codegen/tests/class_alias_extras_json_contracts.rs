// Keys added to a class instance through an `any` alias reach the typed JSON encoding of the instance.
// Expected output from node 22.

#[test]
fn keys_added_through_an_any_alias_reach_the_json_encoding_of_the_class_instance() {
    // Node-verified: `p.z = 5` on an `any` alias of a class instance is an own property of that instance, so the
    // typed JSON.stringify of the instance (and of containers holding it) lists it, integer-like keys first.
    let source = r##"
class Dog { name: string = 'd'; age: number = 3; bark(): string { return this.name + '!'; } }
function main(): void {
  const q = new Dog();
  const p: any = q;
  p.z = 5; p.arr = [1, 2]; p.s = 'x'; p[7] = 'seven';
  console.log(JSON.stringify(q));
  console.log(JSON.stringify([q, { k: q }]));
  const other = new Dog();
  console.log(JSON.stringify(other));
  console.log(JSON.stringify(p), p.bark());
}
"##;
    assert_eq!(
        compile_and_run(source, "class_alias_extras_json"),
        r##"{"7":"seven","name":"d","age":3,"z":5,"arr":[1,2],"s":"x"}
[{"7":"seven","name":"d","age":3,"z":5,"arr":[1,2],"s":"x"},{"k":{"7":"seven","name":"d","age":3,"z":5,"arr":[1,2],"s":"x"}}]
{"name":"d","age":3}
{"7":"seven","name":"d","age":3,"z":5,"arr":[1,2],"s":"x"} d!
"##
    );
}
