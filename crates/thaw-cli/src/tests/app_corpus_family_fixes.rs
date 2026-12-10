// Fixes found by the app corpus: builtin `import()`, a worker started from `new URL(import.meta.url)`, and a
// nested async lambda inside a generator. Expected outputs come from Node 22 running the same program.

#[test]
fn dynamic_import_of_node_builtins() {
    let source = r#"const ns = await import('node:fs');
const path = await import('node:path');
console.log(typeof ns.readFileSync, path.join('a', 'b'), ns.existsSync('main.mjs'));
const os = await import('os');
console.log(typeof os.platform());
"#;
    assert_eq!(
        build_and_run_js("dyn_import_builtin", "main.mjs", source, None),
        "function a/b true\nstring\n"
    );
}

#[test]
fn worker_started_from_a_url_of_the_current_module() {
    let source = r#"import { Worker, isMainThread, parentPort } from 'node:worker_threads';
if (isMainThread) {
  const w = new Worker(new URL(import.meta.url));
  w.once('message', (m) => console.log('got', m));
} else {
  parentPort.postMessage(42);
}
"#;
    assert_eq!(
        build_and_run_js("worker_url", "main.mjs", source, None),
        "got 42\n"
    );
}

#[test]
fn async_generator_with_delegation_after_a_dynamic_await_builds() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-gen_nested_lambda-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.mjs");
    std::fs::write(
        &entry,
        r#"import { readdir } from 'node:fs/promises';
async function* walk(dir) {
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) yield* walk(dir + '/' + entry.name);
    else yield entry.name;
  }
}
for await (const v of walk('.')) console.log(v);
"#,
    )
    .unwrap();
    // Used to fail to build with "unknown variable `__thaw_generator_control`".
    build(&entry, &dir.join("app"), &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn date_time_format_uses_a_combined_weekday_and_time_skeleton() {
    let source = r#"const d = new Date(Date.UTC(2026, 0, 1, 13, 5));
const opts = { weekday: 'short', minute: '2-digit', timeZone: 'America/New_York' };
console.log(new Intl.DateTimeFormat('en-US', { ...opts, hour: 'numeric', hour12: false }).format(d));
console.log(new Intl.DateTimeFormat('en-US', { ...opts, hour: 'numeric', hour12: true }).format(d));
console.log(new Intl.DateTimeFormat('en-US', { weekday: 'long', month: 'long', day: 'numeric', hour: 'numeric', timeZone: 'UTC' }).format(d));
"#;
    assert_eq!(
        build_and_run_js("intl_combined_skeleton", "main.mjs", source, None),
        "Thu 08:05\nThu 8:05 AM\nThursday, January 1 at 1 PM\n"
    );
}

#[test]
fn dynamic_import_of_a_builtin_resolves_overloads_per_call() {
    // Node prints `string string object true`: the namespace of `await import('node:fs')` must pick the
    // `(path, encoding)` overload per call, not the first declared one.
    let source = r#"const ns = await import('node:fs');
const a = ns.readFileSync('main.mjs', 'utf8');
const b = ns.readFileSync('main.mjs', { encoding: 'utf8' });
const c = ns.readFileSync('main.mjs');
console.log(typeof a, typeof b, typeof c, a.length > 100);
"#;
    assert_eq!(
        build_and_run_js("dyn_import_overload", "main.mjs", source, None),
        "string string object true\n"
    );
}
