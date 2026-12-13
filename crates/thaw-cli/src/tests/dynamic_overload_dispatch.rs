#[test]
fn dynamic_argument_selects_the_dynamic_overload_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-dynamic_overload_dispatch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import fs from 'fs';
import os from 'os';
import path from 'path';
const file = path.join(os.tmpdir(), 'thaw-dyn-overload-' + process.pid + '.txt');
fs.writeFileSync(file, 'hello');
const t = (n: string, f: () => any) => { try { console.log(n, Buffer.isBuffer(f())); } catch (e: any) { console.log(n, 'ERR', e.message); } };
let u: any;
let o: any = { encoding: undefined };
let e8: any = 'utf8';
t('any-undef', () => fs.readFileSync(file, u));
t('obj-any', () => fs.readFileSync(file, o));
t('any-utf8', () => fs.readFileSync(file, e8));
t('lit-undef', () => fs.readFileSync(file, undefined));
console.log(typeof fs.readFileSync(file, 'utf8'), typeof fs.readFileSync(file, e8));
fs.unlinkSync(file);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "any-undef true\nobj-any true\nany-utf8 false\nlit-undef true\nstring string\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
