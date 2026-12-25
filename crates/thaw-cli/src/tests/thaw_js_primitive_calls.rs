// A thaw-js typed call with primitive arguments and a primitive result crosses without Json
// (`thaw_tjs_call_primitive_result`). Values, coercion of a result that does not match its declaration, and
// thrown errors must be what the Json route gave.

#[test]
fn thaw_js_primitive_calls_keep_values_and_errors() {
    let (dir, registry, entry) = thaw_js_package_fixture(
        "primitive-calls",
        "import { show, str, bool, any, flag, mix, boom, thr, nothing } from 'tjs-prim';\n\
         function main(): void {\n\
           for (const x of [1, -0, NaN, Infinity, -Infinity, 5e-324]) console.log(show(x));\n\
           for (const s of ['', 'h\u{e9}llo \u{1f600}', 'a\\u0000b', '\\ud800x', '\\ud83d\\ude00'.slice(0, 1)]) console.log(str(s));\n\
           console.log(bool(true), bool(false), mix(2, 'ab', true));\n\
           for (let k = 0; k < 5; k++) console.log(any(k), flag(k));\n\
           try { boom(3); } catch (e) { console.log(e instanceof RangeError, (e as Error).message); }\n\
           try { thr(4); } catch (e) { console.log(e); }\n\
           let total = 0;\n\
           for (let i = 0; i < 100000; i++) total += mix(i, '', false);\n\
           nothing(1);\n\
           console.log(total);\n\
         }\n",
        &[(
            "tjs-prim",
            "export declare function show(x: number): string;\n\
             export declare function str(x: string): string;\n\
             export declare function bool(x: boolean): string;\n\
             export declare function any(k: number): number;\n\
             export declare function flag(k: number): boolean;\n\
             export declare function mix(a: number, s: string, b: boolean): number;\n\
             export declare function boom(a: number): number;\n\
             export declare function thr(a: number): number;\n\
             export declare function nothing(a: number): void;\n",
            "function show(x) { return typeof x + ':' + (Object.is(x, -0) ? '-0' : String(x)); }\n\
             exports.show = show;\n\
             exports.str = function (s) { return s.length + ':' + Array.from({ length: s.length }, function (_, i) { return s.charCodeAt(i).toString(16); }).join(','); };\n\
             exports.bool = show;\n\
             exports.any = function (k) { return ['12', true, undefined, -0, 7][k]; };\n\
             exports.flag = function (k) { return [1, '', {}, false, true][k]; };\n\
             exports.mix = function (a, s, b) { return a + s.length + (b ? 1 : 0); };\n\
             exports.boom = function (a) { throw new RangeError('bad ' + a); };\n\
             exports.thr = function (a) { throw { code: a }; };\n\
             exports.nothing = function () { return this; };\n",
        )],
    );
    let output = dir.join("app");
    thaw_js_build(&entry, &output, &registry);
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "number:1\nnumber:-0\nnumber:NaN\nnumber:Infinity\nnumber:-Infinity\nnumber:5e-324\n\
         0:\n8:68,e9,6c,6c,6f,20,d83d,de00\n3:61,0,62\n2:d800,78\n1:d83d\n\
         boolean:true boolean:false 5\n12 true\n1 false\nNaN true\n-0 false\n7 true\ntrue bad 3\n{ code: 4 }\n4999950000\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
