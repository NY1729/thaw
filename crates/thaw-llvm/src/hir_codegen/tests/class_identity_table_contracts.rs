// Plain class instances live in the compact class table; copies, spreads, JSON and accessors read it.
// Expected output from node 22.

#[test]
fn class_identity_table_split_keeps_instanceof_names_copies_and_accessors_like_node() {
    // Node-verified. Plain instances live in the compact class table; copies, spreads, JSON and accessors read it.
    let source = r##"
class C0 { v0: number = 0; get tag(): string { return 'C0'; } }
class C1 extends C0 { v1: number = 1; get tag(): string { return 'C1'; } }
class C2 extends C1 { v2: number = 2; get tag(): string { return 'C2'; } }
class C3 extends C2 { v3: number = 3; get tag(): string { return 'C3'; } }
class C4 { v4: number = 4; get tag(): string { return 'C4'; } }
class C5 extends C4 { v5: number = 5; get tag(): string { return 'C5'; } }
class C6 extends C5 { v6: number = 6; get tag(): string { return 'C6'; } }
class C7 extends C6 { v7: number = 7; get tag(): string { return 'C7'; } }
class C8 { v8: number = 8; get tag(): string { return 'C8'; } }
class C9 extends C8 { v9: number = 9; get tag(): string { return 'C9'; } }
class C10 extends C9 { v10: number = 10; get tag(): string { return 'C10'; } }
class C11 extends C10 { v11: number = 11; get tag(): string { return 'C11'; } }
class Animal { name: string; constructor(name: string) { this.name = name; } speak(): string { return this.name + ' makes a sound'; } get kind(): string { return 'animal'; } }
class Dog extends Animal { speak(): string { return this.name + ' barks'; } get kind(): string { return 'dog'; } }
class Puppy extends Dog { age: number = 1; }
function main(): void {
  const all: any[] = [];
  for (let i = 0; i < 200; i++) all.push(new C11());
  const last: any = all[199];
  console.log(last instanceof C11, last instanceof C10, last instanceof C0, last.constructor.name, last.tag, last.v11);
  const lows: any[] = [new C0(), new C5(), new C6(), new C7(), new C11()];
  console.log(lows.map((x: any) => x.constructor.name).join(), lows.map((x: any) => x instanceof C5).join(), lows.map((x: any) => x instanceof C6).join());
  const p: any = new Puppy('rex');
  console.log(p instanceof Animal, p instanceof Dog, p instanceof Puppy, p.speak(), p.kind, p.constructor.name, JSON.stringify(p), Object.keys(p).join());
  const a: any = new Animal('cat');
  console.log(a instanceof Dog, a.speak(), JSON.stringify(a), Object.keys(a).join());
  const copy: any = { ...p };
  console.log(copy instanceof Puppy, copy.constructor.name, JSON.stringify(copy), Object.keys(copy).join());
  const cloned: any = structuredClone({ inner: 1 });
  console.log(cloned.inner);
  const speak = Dog.prototype.speak;
  try { console.log(speak.call({ name: 'fake' })); } catch (e: any) { console.log('call', e.constructor.name); }
  const kindGetter: any = Object.getOwnPropertyDescriptor(Dog.prototype, 'kind')!.get;
  try { console.log(kindGetter.call(new Dog('x')), kindGetter.call(new Animal('y'))); } catch (e: any) { console.log('getter', e.constructor.name); }
  try { console.log(kindGetter.call({})); } catch (e: any) { console.log('getter-wrong', e.constructor.name); }
  const locals: any[] = [];
  for (let i = 0; i < 3; i++) { class Loc { n: number = 7; tag(): string { return "loc"; } } locals.push(new Loc()); }
  console.log(locals.map((x: any) => x.tag() + x.n + x.constructor.name).join());
  const proto: any = Object.create(Dog.prototype);
  console.log(proto instanceof Dog, proto instanceof Animal, proto.constructor.name);
}
"##;
    assert_eq!(
        compile_and_run(source, "class_identity_table_split"),
        r##"true true false C11 C11 11
C0,C5,C6,C7,C11 false,true,true,true,false false,false,true,true,false
true true true rex barks dog Puppy {"name":"rex","age":1} name,age
false cat makes a sound {"name":"cat"} name
false Object {"name":"rex","age":1} name,age
1
fake barks
dog dog
dog
loc7Loc,loc7Loc,loc7Loc
true true Dog
"##
    );
}
