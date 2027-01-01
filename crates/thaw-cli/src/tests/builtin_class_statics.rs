// A static method of a builtin module's class (`AsyncLocalStorage.bind`) is callable from compiled code.
// Expected output is Node's for the same program. `node:async_hooks` does not load on `--engine=v8` yet.
#[test]
fn builtin_module_class_statics_are_callable() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-class-statics-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"import { AsyncLocalStorage, AsyncResource } from "node:async_hooks";
const als = new AsyncLocalStorage<number>();
const bound = als.run(1, () => AsyncLocalStorage.bind((x: number) => (als.getStore() ?? 0) + x));
console.log(bound(10), als.getStore());
const snap = als.run(2, () => AsyncLocalStorage.snapshot());
console.log(snap(() => als.getStore()), AsyncResource.bind((x: number) => x + 1)(1));
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&result.stdout), "11 undefined\n2 2\n");
    let _ = std::fs::remove_dir_all(dir);
}
