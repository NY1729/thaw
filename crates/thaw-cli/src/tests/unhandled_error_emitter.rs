// An Error emitted on an emitter with no 'error' listener is reported with the emitter named
// (`Emitted 'error' event on Readable instance at:`) and its own properties, as Node's enhanced stack does. Expected
// text is the Node v22 stderr of the same program with the stack frames and the `node:events` source excerpt removed.
fn unhandled_error_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-unhandled_error_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{name}");
    let stderr = String::from_utf8_lossy(&result.stderr);
    // Node opens the property block on its last frame line (`    at ... {`), thaw prints no frames and opens it
    // on the `Emitted` line: compare both without the opening brace.
    let shown: Vec<&str> = stderr
        .lines()
        .filter(|line| !line.starts_with("    at ") && !line.trim().is_empty())
        .map(|line| if line.starts_with(' ') { line } else { line.trim_end_matches(" {") })
        .collect();
    assert_eq!(shown.join("\n"), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unhandled_stream_error_names_the_stream_matches_node() {
    unhandled_error_check(
        "stream",
        r#"import { Readable } from 'node:stream';
const r = new Readable({ read() {} });
r.destroy(new Error('stream err'));
"#,
        "Error: stream err\nEmitted 'error' event on Readable instance at:",
    );
}

#[test]
fn unhandled_stream_read_error_names_the_stream_matches_node() {
    unhandled_error_check(
        "stream_read",
        r#"import { Readable } from 'node:stream';
const r = new Readable({ read() { throw new Error('read threw'); } });
r.on('data', () => {});
"#,
        "Error: read threw\nEmitted 'error' event on Readable instance at:",
    );
}

#[test]
fn unhandled_stream_error_keeps_its_code_matches_node() {
    unhandled_error_check(
        "stream_code",
        r#"import { Readable } from 'node:stream';
const r = new Readable({ read() {} });
const e: any = new Error('stream coded');
e.code = 'E_STREAM';
r.destroy(e);
"#,
        "Error: stream coded\nEmitted 'error' event on Readable instance at:\n  code: 'E_STREAM'\n}",
    );
}

#[test]
fn unhandled_writable_error_names_the_stream_matches_node() {
    unhandled_error_check(
        "writable",
        r#"import { Writable } from 'node:stream';
const w = new Writable({ write(_c, _e, cb) { cb(new Error('write failed')); } });
w.write('x');
"#,
        "Error: write failed\nEmitted 'error' event on Writable instance at:",
    );
}

#[test]
fn unhandled_fs_stream_error_keeps_error_properties_matches_node() {
    unhandled_error_check(
        "fs_stream",
        r#"import * as fs from 'node:fs';
fs.createReadStream('/no/such/file');
"#,
        "Error: ENOENT: no such file or directory, open '/no/such/file'\nEmitted 'error' event on ReadStream instance at:\n  errno: -2,\n  code: 'ENOENT',\n  syscall: 'open',\n  path: '/no/such/file'\n}",
    );
}

const EMITTER_IMPORT: &str = "import { EventEmitter } from 'node:events';\n";

#[test]
fn unhandled_event_emitter_error_omits_the_class_matches_node() {
    unhandled_error_check(
        "ee_error",
        &format!("{EMITTER_IMPORT}new EventEmitter().emit('error', new Error('emitted'));\n"),
        "Error: emitted\nEmitted 'error' event at:",
    );
}

#[test]
fn unhandled_subclass_emitter_error_names_the_class_matches_node() {
    unhandled_error_check(
        "ee_subclass",
        &format!("{EMITTER_IMPORT}class Foo extends EventEmitter {{}}\nnew Foo().emit('error', new Error('sub'));\n"),
        "Error: sub\nEmitted 'error' event on Foo instance at:",
    );
}

#[test]
fn unhandled_event_emitter_non_error_reports_err_unhandled_error_matches_node() {
    for (name, argument, expected) in [
        ("string", "'just text'", "Error [ERR_UNHANDLED_ERROR]: Unhandled error. ('just text')\n  code: 'ERR_UNHANDLED_ERROR',\n  context: 'just text'\n}"),
        ("undefined", "", "Error [ERR_UNHANDLED_ERROR]: Unhandled error. (undefined)\n  code: 'ERR_UNHANDLED_ERROR',\n  context: undefined\n}"),
        ("object", "{ a: 1 }", "Error [ERR_UNHANDLED_ERROR]: Unhandled error. ({ a: 1 })\n  code: 'ERR_UNHANDLED_ERROR',\n  context: { a: 1 }\n}"),
    ] {
        let call = if argument.is_empty() { "emit('error')".to_string() } else { format!("emit('error', {argument})") };
        unhandled_error_check(&format!("ee_{name}"), &format!("{EMITTER_IMPORT}new EventEmitter().{call};\n"), expected);
    }
}
