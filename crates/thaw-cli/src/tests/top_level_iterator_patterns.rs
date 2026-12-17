/// Top-level array patterns over generators, `any` iterators, class instances with `[Symbol.iterator]` and Maps read
/// their prefix like they do inside functions, and a class instance spreads into call arguments.
#[test]
fn top_level_array_patterns_and_call_spread_over_iterables() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-top-level-iter-pattern-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"function* gen(): Generator<number> { yield 1; yield 2; yield 3; }
class Bag {
  items: number[] = [4, 5, 6];
  *[Symbol.iterator](): Generator<number> { for (const i of this.items) yield i; }
}
const o: any = { *g(): Generator<number> { yield 7; yield 8; yield 9; }, *[Symbol.iterator](): Generator<number> { yield 10; yield 11; } };
const [a, b] = gen();
console.log(a, b);
const [c, ...rest] = gen();
console.log(c, rest.join(","));
const [d, e] = o.g();
console.log(d, e);
const [f, g] = o;
console.log(f, g);
const [h, i] = new Bag();
console.log(h, i);
const [j, k] = new Map([["x", 1], ["y", 2]]);
console.log(j.join(), k.join());
const [l, m] = [1, 2];
console.log(l, m);
const bag = new Bag();
console.log(Math.max(...bag));
console.log(Math.max(0, ...bag, 9));
function sum(...xs: number[]): number { let t = 0; for (const x of xs) t += x; return t; }
console.log(sum(...bag));
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "1 2\n1 2,3\n7 8\n10 11\n4 5\nx,1 y,2\n1 2\n6\n9\n15\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
