// Array methods whose callback is a call expression returning a function (`names.map(makeHeader("foo"))`).

#[test]
fn array_methods_accept_a_callback_that_is_a_call_expression() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-array_callable_expression-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const order: string[] = [];
function pick(label: string, fn: any): any {
  order.push(label);
  return fn;
}
function main(): void {
  const names: string[] = ["A", "B", "C"];
  const mapped: any[] = names.map(pick("map", (s: string, i: number) => s + i));
  console.log(JSON.stringify(mapped), order.join());
  const filtered: string[] = names.filter(pick("filter", (s: string, i: number) => i !== 1));
  console.log(JSON.stringify(filtered));
  let seen = "";
  names.forEach(pick("forEach", (s: string, i: number, all: string[]) => { seen += s + i + all.length; }));
  console.log(seen);
  console.log(names.some(pick("some", (s: string) => s === "B")), names.every(pick("every", (s: string) => s !== "B")));
  console.log(names.find(pick("find", (s: string) => s > "A")), names.findIndex(pick("findIndex", (s: string) => s === "C")));
  const sum: any = names.reduce(pick("reduce", (acc: string, s: string, i: number) => acc + s + i), "");
  console.log(sum);
  console.log(JSON.stringify(names.slice().sort(pick("sort", (a: string, b: string) => (a < b ? 1 : -1)))));
  console.log(JSON.stringify(names.flatMap(pick("flatMap", (s: string) => [s, s]))));
  const context = { prefix: ">" };
  const withThis: any[] = names.map(pick("this", function (this: any, s: string) { return this.prefix + s; }), context);
  console.log(JSON.stringify(withThis));
  try {
    names.map(pick("bad", 5));
    console.log("no error");
  } catch (error: any) {
    console.log(error instanceof TypeError, order.join());
  }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"["A0","B1","C2"] map
["A","C"]
A03B13C23
true false
B 2
A0B1C2
["C","B","A"]
["A","A","B","B","C","C"]
[">A",">B",">C"]
true map,filter,forEach,some,every,find,findIndex,reduce,sort,flatMap,this,bad
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn concat_on_an_empty_array_literal_takes_the_argument_element_type() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-empty_literal_concat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const rows: any[] = [[1, 2], [3]];
  const flat: any[] = [].concat(rows);
  console.log(flat.length, JSON.stringify(flat));
  const numbers: number[] = [].concat([1, 2], [3]);
  console.log(numbers.length, JSON.stringify(numbers));
  const words: any[] = [].concat(["a"], ["b", "c"]);
  console.log(words.length, JSON.stringify(words));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "2 [[1,2],[3]]\n3 [1,2,3]\n3 [\"a\",\"b\",\"c\"]\n");
    let _ = std::fs::remove_dir_all(dir);
}
