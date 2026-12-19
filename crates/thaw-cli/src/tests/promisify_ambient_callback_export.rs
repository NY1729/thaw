// `promisify(gzip)` receives the real thaw-js function (the callback `promisify` appends reaches it), also when the
// function is never called directly. Expected output was produced by Node 22.

#[test]
fn promisify_of_zlib_callback_functions() {
    let source = r#"import { gzip, gunzip, deflate, inflate } from 'node:zlib';
import { promisify } from 'node:util';
const text = Buffer.from('hello hello hello hello');
const gz = await promisify(gzip)(text);
const back = await promisify(gunzip)(gz);
console.log(back.toString(), gz[0], gz[1]);
const d = await promisify(deflate)(text);
console.log((await promisify(inflate)(d)).equals(text));
"#;
    assert_eq!(
        build_and_run_js("promisify_zlib", "main.mjs", source, None),
        "hello hello hello hello 31 139\ntrue\n"
    );
}
