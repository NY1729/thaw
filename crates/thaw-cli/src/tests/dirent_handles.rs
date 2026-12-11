
#[test]
fn readdir_with_file_types_keeps_dirent_methods() {
    // Node prints `a.txt:false:true,sub:true:false` and the per-entry lines: each entry is a live
    // `Dirent`, so its methods survive indexing, iteration and callbacks.
    let source = r#"import { readdirSync, mkdirSync, writeFileSync } from 'node:fs';
import { readdir } from 'node:fs/promises';
mkdirSync('dd/sub', { recursive: true });
writeFileSync('dd/a.txt', 'x');
const d = readdirSync('dd', { withFileTypes: true });
d.sort((a, b) => a.name.localeCompare(b.name));
console.log(d.map((e) => e.name + ':' + e.isDirectory() + ':' + e.isFile()).join(','));
for (const e of d) console.log(e.name, e.isDirectory(), typeof e.parentPath);
console.log(d[0].isFile());
const p = await readdir('dd', { withFileTypes: true });
console.log(p.filter((e) => e.isDirectory()).length);
"#;
    assert_eq!(
        build_and_run_js("dirent_handles", "main.mjs", source, None),
        "a.txt:false:true,sub:true:false\na.txt false string\nsub true string\ntrue\n1\n"
    );
}
