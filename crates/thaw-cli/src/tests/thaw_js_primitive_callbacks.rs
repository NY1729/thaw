// A callback thaw-js calls with primitive arguments decodes its wire in one scan, and a primitive result is
// read back without a graph. The values on both sides must be the ones the general graph route gives.

#[test]
fn thaw_js_callback_primitives_keep_their_values() {
    let (dir, registry, entry) = thaw_js_package_fixture(
        "primitive-callbacks",
        "import { nums, bools } from 'tjs-primcb';\n\
         function main(): void {\n\
           console.log(nums((x: number): number => { console.log(x); return x; }));\n\
           console.log(bools((b: boolean): boolean => !b));\n\
           let calls = 0;\n\
           for (let i = 0; i < 2000; i++) nums((x: number): number => { calls++; return x; });\n\
           console.log(calls);\n\
         }\n",
        &[(
            "tjs-primcb",
            "export declare function nums(f: (x: number) => number): string;\n\
             export declare function bools(f: (b: boolean) => boolean): string;\n",
            "function show(v) { return Object.is(v, -0) ? '-0' : String(v); }\n\
             exports.nums = function (f) { return [0, -0, 1.5, -7, 1e300, 5e-324, NaN, Infinity].map(function (x) { return show(f(x)); }).join(' '); };\n\
             exports.bools = function (f) { return [true, false].map(function (b) { return show(f(b)); }).join(' '); };\n",
        )],
    );
    let output = dir.join("app");
    thaw_js_build(&entry, &output, &registry);
    let result = Command::new(&output).env("THAW_ARENA_STRESS", "1").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "0\n-0\n1.5\n-7\n1e+300\n5e-324\nNaN\nInfinity\n\
         0 -0 1.5 -7 1e+300 5e-324 NaN Infinity\nfalse true\n16000\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
