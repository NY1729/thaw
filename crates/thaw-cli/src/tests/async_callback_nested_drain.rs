// A compiled callback that thaw-js runs from its event loop and that synchronously awaits JS work (a package method
// returning `T | Promise<T>`) drains the loop from inside the callback. That nested drain used to reset the arena
// under the Json boxes the compiled frame still held (its argument): a later destroy freed them a second time
// ("double free or corruption"). THAW_ARENA_STRESS=1 resets at every drain, so a few iterations are enough.

fn nested_drain_package() -> [(&'static str, &'static str, &'static str); 1] {
    [(
        "tjs-nd",
        "export declare class Res { n: number; }\n\
         export declare class Svc { run(p: string): Res | Promise<Res>; }\n\
         export declare function each(items: number[], f: (item: any) => void): void;\n",
        "class Res { constructor(n) { this.n = n; } }\n\
         class Svc { run(p) { return new Promise(function (resolve) { setTimeout(function () { resolve(new Res(p.length)); }, 0); }); } }\n\
         exports.Res = Res;\n\
         exports.Svc = Svc;\n\
         exports.each = function (items, f) { var i = 0; function tick() { if (i >= items.length) return; var k = items[i++]; setTimeout(function () { f({ k: k, name: 'n' + k }); tick(); }, 0); } tick(); };\n",
    )]
}

#[test]
fn thaw_js_callback_awaiting_js_work_keeps_its_json_argument_alive() {
    let (dir, registry, entry) = thaw_js_package_fixture(
        "nested-drain",
        "import { Svc, each } from 'tjs-nd';\n\
         function main(): void {\n\
           const svc = new Svc();\n\
           let total = 0;\n\
           each([1, 2, 3, 4, 5, 6, 7, 8], (item: any): void => {\n\
             const p = Promise.resolve(svc.run('r' + item.k));\n\
             total += item.k;\n\
             console.log(item.k, item.name, total);\n\
           });\n\
         }\n",
        &nested_drain_package(),
    );
    let output = dir.join("app");
    thaw_js_build(&entry, &output, &registry);
    let result = Command::new(&output).env("THAW_ARENA_STRESS", "1").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Same text real Node prints for the equivalent JavaScript (`svc.run` returning a promise).
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "1 n1 1\n2 n2 3\n3 n3 6\n4 n4 10\n5 n5 15\n6 n6 21\n7 n7 28\n8 n8 36\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
