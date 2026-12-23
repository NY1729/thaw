// An Error held as `any` keeps the own properties assigned to it natively when it crosses into a thaw-js builtin
// (stream, events). Expected output is Node v22 running the same program.
fn error_props_cross_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-error_props_cross_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn any_error_props_reach_a_stream_destroy_matches_node() {
    error_props_cross_check(
        "stream",
        r#"import { Readable } from 'node:stream';
const e: any = new Error('c');
e.code = 'E1';
const r = new Readable({ read() {}, destroy(err: any, cb: any) { console.log('destroy sees', Object.keys(err), err && err.code); cb(err); } });
r.on('error', () => {});
r.destroy(e);
"#,
        "destroy sees [ 'code' ] E1\n",
    );
}

#[test]
fn any_error_props_reach_an_event_emitter_listener_matches_node() {
    error_props_cross_check(
        "emitter",
        r#"import { EventEmitter } from 'node:events';
const e: any = new Error('c');
e.code = 'E2';
const ee = new EventEmitter();
ee.on('error', (x: any) => console.log('ee sees', Object.keys(x), x.code));
ee.emit('error', e);
"#,
        "ee sees [ 'code' ] E2\n",
    );
}

#[test]
fn any_error_keeps_props_and_identity_through_javascript_calls_and_throws_matches_node() {
    error_props_cross_check(
        "calls_and_throws",
        r#"import assert from 'node:assert';
const f: any = new Error('boom'); f.code = 'E';
const look: any = new Function('e', 'return e.code');
const make: any = new Function('e', 'throw e');
const call: any = new Function('g', "try { g() } catch (e) { return e.code + '|' + e.message }");
async function run() {
  console.log(look(f));
  try { make(f); } catch (e: any) { console.log(e.code, e === f); }
  console.log(call(() => { throw f; }));
  assert.throws(() => { throw f; }, { code: 'E' });
  assert.throws(() => { throw f; }, (e: any) => { console.log(e.code, e === f); return true; });
  await assert.rejects(Promise.reject(f), { code: 'E' });
  await assert.rejects(async () => { throw f; }, { code: 'E', message: 'boom' });
  const p: any = Promise.reject(f);
  try { await p; } catch (e: any) { console.log('await', e.code, e === f); }
  console.log('done');
}
run();
"#,
        "E\nE true\nE|boom\nE true\nawait E true\ndone\n",
    );
}
