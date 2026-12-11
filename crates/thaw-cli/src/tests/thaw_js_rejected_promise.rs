
#[test]
fn rejected_thaw_js_promise_reaches_then_and_catch_handlers() {
    // Node prints `ENOENT`, `ENOENT`, `created`, `ENOENT`, `ENOENT`: the call returns a rejected promise
    // (it does not throw), so both handler forms run.
    let source = r#"import { access, readFile } from 'node:fs/promises';
console.log(await access('missing-file').then(() => 'ok', (e) => e.code));
console.log(await access('missing-file').catch((e) => e.code));
const p = access('missing-file');
console.log('created');
console.log(await p.then(() => 'ok', (e) => e.code));
console.log(await readFile('missing-file', 'utf8').then(() => 'ok', (e) => e.code));
try { await access('missing-file'); } catch (e) { console.log(e.code); }
"#;
    assert_eq!(
        build_and_run_js("rejected_promise", "main.mjs", source, None),
        "ENOENT\nENOENT\ncreated\nENOENT\nENOENT\nENOENT\n"
    );
}
