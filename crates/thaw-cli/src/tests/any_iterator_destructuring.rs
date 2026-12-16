fn build_and_run_iterator_destructuring_program(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

/// Array patterns over an `any` iterator (a generator returned through `any`, an object with a generator
/// `[Symbol.iterator]`) read its first values, in declarations and assignments, like they do over arrays, Maps,
/// Sets and strings.
#[test]
fn array_patterns_destructure_any_typed_iterators() {
    let source = r#"function* gen(): Generator<number> { yield 1; yield 2; yield 3; }
function take([u, w]: any): void { console.log(u, w); }
function main(): void {
  const o: any = { *g(): Generator<number> { yield 1; yield 2; yield 3; }, *[Symbol.iterator](): Generator<number> { yield 4; yield 5; } };
  const [a, b] = o.g();
  console.log(a, b);
  const [c, ...rest] = o.g();
  console.log(c, rest.join(','));
  const [d, , f] = o;
  console.log(d, f);
  let x: any, y: any;
  [x, y] = o.g();
  console.log(x, y);
  const m: any = new Map([[1, 'a'], [2, 'b']]);
  const [[k1, v1]] = m;
  console.log(k1, v1);
  const s: any = new Set([7, 8]);
  const [s1, s2] = s;
  console.log(s1, s2);
  const ar: any = [9, 8];
  const [p, q] = ar;
  console.log(p, q);
  const str: any = 'hi';
  const [c1, c2] = str;
  console.log(c1, c2);
  take(o.g());
  const [g1] = gen();
  console.log(g1);
  const bag = new Bag();
  const [bp, bq] = bag;
  console.log(bp, bq, [...bag].join(','));
  const [bh, ...bt] = new Bag();
  console.log(bh, bt.join(','));
}
class Bag {
  items = [1, 2, 3];
  *[Symbol.iterator](): Generator<number> { for (const x of this.items) yield x; }
}
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        build_and_run_iterator_destructuring_program("any_iterator_destructuring", source),
        "1 2\n1 2,3\n4 undefined\n1 2\n1 a\n7 8\n9 8\nh i\n1 2\n1\n1 2 1,2,3\n1 2,3\n"
    );
}
