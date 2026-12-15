fn build_and_run_generator_method_program(name: &str, source: &str) -> String {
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

/// A generator a literal method or a callback returns, seen through `any`, is an iterator: spread, for-of,
/// manual `next()`, `Array.from` and destructuring all consume it.
#[test]
fn generators_returned_through_any_are_iterators() {
    let source = r#"function* gen(): Generator<number> { yield 7; yield 8; }
const o: any = {
  *g(): Generator<number> { yield 1; yield 2; },
  *[Symbol.iterator](): Generator<number> { yield 3; yield 4; },
  m(): Generator<number> { return gen(); },
};
console.log([...o.g()].join(','), [...o].join(','), [...o.m()].join(','));
for (const x of o.g()) console.log('for', x);
const it = o.g();
console.log(JSON.stringify(it.next()), JSON.stringify(it.next()), JSON.stringify(it.next()));
console.log(Array.from(o.g()).join(','), Array.from(o).join(','));
const f: any = (): Generator<number> => gen();
console.log([...f()].join(','));
class K {
  *g(): Generator<number> { yield 5; yield 6; }
}
const k: any = new K();
console.log([...k.g()].join(','));
const [a, b] = o.g();
console.log(a, b);
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        build_and_run_generator_method_program("generator_methods_as_any", source),
        "1,2 3,4 7,8\nfor 1\nfor 2\n{\"value\":1,\"done\":false} {\"value\":2,\"done\":false} {\"done\":true}\n1,2 3,4\n7,8\n5,6\n1 2\n"
    );
}
