// Properties of function values live on the function's JS wrapper.

#[test]
fn a_declared_function_prototype_read_defines_it_first() {
    let program = lower(
        r#"function g(): void {}
        function main(): void { console.log(g.prototype.constructor === g); }"#,
    );
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").expect("main").body);
    assert!(main.contains("defineProperty") && main.contains("Str(\"prototype\")"), "{main}");
}

#[test]
fn function_value_properties_lower_to_dynamic_property_access() {
    let program = lower(
        r#"function g(a: number): number { return a + 1; }
        function main(): void {
          const f = () => 1;
          f.count = 0;
          f.count += 2;
          f.count++;
          console.log(f.count, f.count + 1, typeof f.count);
          g.label = 'x';
          console.log(g.label, g(1), g.name, g.length);
          g.hello = (n: number) => 'hi ' + n;
          console.log(g.hello(2));
          g['k' + 'ey'] = [1, 2];
          g['n'] = 1;
          g['n']++;
          console.log(g['key'], g.missing, g.n);
          const then: any = (a: number) => console.log('then', a);
          f.then = then;
          f.then(5);
          f.catch = () => {};
          f.add = (a: number, b: number) => a + b;
          console.log(f.add(1, 2), f.call(null), g.apply(null, [2]), g.bind(null, 3)());
          console.log(typeof f.then, typeof f.catch);
          const d = Object.getOwnPropertyDescriptor(f, 'count');
          console.log(d.value, d.writable, d.enumerable);
          Object.defineProperty(f, 'ro', { value: 7 });
          console.log(f.ro);
          const h = () => {};
          const i = Object.assign(h, { a: 1, m() { return 2; } });
          console.log(i.a, i.m(), i === h);
          console.log(Object.keys(f), 'count' in f, f.hasOwnProperty('count'));
          delete f.count;
          console.log(f.count, 'count' in f);
          console.log(f.prototype, typeof g.prototype, g.prototype.constructor === g);
          const F = () => {};
          F.prototype = {};
          console.log({ __proto__: F.prototype } instanceof F);
          async function af() {}
          console.log(af.prototype);
        }"#,
    );
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").expect("main").body);
    assert!(main.contains("setDynamicProperty") && main.contains("getDynamicProperty"), "{main}");
    // calls of stored properties go through the wrapper, not to a function named `g.hello`
    assert!(!main.contains("Var(\"g.hello\")") && !main.contains("Var(\"f.add\")"), "{main}");
}

#[test]
fn new_on_a_function_value_or_object_constructs_in_the_realm() {
    let program = lower(
        r#"function main(): void {
          const F = function () {};
          const made: any = new F();
          function G() {}
          const other: any = new G();
          const boxed: any = new Object(1);
        }"#,
    );
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").expect("main").body);
    assert_eq!(main.matches("constructDynamicValue").count(), 3, "{main}");
    let arrow = thaw_parser::parse_typescript("function main(): void { const f = () => {}; const made: any = new f(); }")
        .expect("parse");
    assert!(lower_module(&arrow).is_err(), "an arrow function is not a constructor");
}

#[test]
fn a_block_level_function_declaration_has_a_prototype() {
    let program = lower(
        r#"function main(): void {
          {
            function MyClass() {}
            MyClass.prototype.lastModified = 10;
          }
        }"#,
    );
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").expect("main").body);
    assert!(main.contains("defineProperty"), "{main}");
}
