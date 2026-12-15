// A construct/use/drop loop over a thaw-js stream must not grow the realm handle table or the process RSS with the
// cycle count: 2000 and 8000 cycles must end with (about) the same number of live handles. The loops hop through
// `setImmediate` (an event-loop turn per cycle), so the arena can reset between cycles.
fn stream_cycle_run(cycles: usize, body: &str, imports: &str) -> (usize, usize) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("thaw-cli-stream_cycle-{}-{unique}-{cycles}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = format!(
        "{imports}\nlet done = 0;\nfunction round(i: number): void {{\n  if (i === {cycles}) {{ console.log('cycles', done); return; }}\n{body}\n}}\nround(0);\n"
    );
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).env("THAW_JS_MEM_TRACE", "1").output().unwrap();
    assert!(
        String::from_utf8_lossy(&result.stdout).contains(&format!("cycles {cycles}")),
        "stdout {:?} stderr tail {:?}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr).lines().rev().take(3).collect::<Vec<_>>()
    );
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    let line = stderr.lines().rev().find(|line| line.contains("mem-trace collect")).expect("a collect trace line").to_string();
    let field = |name: &str| -> usize {
        let start = line.find(name).unwrap() + name.len();
        line[start..].split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap()
    };
    let _ = std::fs::remove_dir_all(dir);
    (field("handles="), field("rss_kb="))
}

fn assert_cycles_are_flat(body: &str, imports: &str) {
    let (small_handles, small_rss) = stream_cycle_run(2000, body, imports);
    let (large_handles, large_rss) = stream_cycle_run(8000, body, imports);
    assert!(
        // a Json callback argument (the chunk) is reclaimed by the next arena reset, so the count saw-tooths by a few
        // hundred; a leak is tens of thousands at 8000 cycles
        large_handles <= small_handles + 1000,
        "live handles grow with the cycle count: {small_handles} at 2000 cycles, {large_handles} at 8000"
    );
    assert!(
        large_rss <= small_rss + 40 * 1024,
        "RSS grows with the cycle count: {small_rss} KB at 2000 cycles, {large_rss} KB at 8000"
    );
}

const TRANSFORM_OPTIONS: &str = "{ transform(chunk: any, enc: any, cb: any) { cb(null, chunk); } }";

#[test]
fn stream_listener_closures_do_not_leak_handles() {
    assert_cycles_are_flat(
        "  const t = new Transform();\n  t.on('data', () => {});\n  done++;\n  setImmediate(() => round(i + 1));",
        "import { Transform } from 'node:stream';",
    );
}

#[test]
fn transform_callback_arguments_do_not_leak_handles() {
    assert_cycles_are_flat(
        &format!("  const t = new Transform({TRANSFORM_OPTIONS});\n  t.on('data', () => {{}});\n  t.write('abc');\n  done++;\n  setImmediate(() => round(i + 1));"),
        "import { Transform } from 'node:stream';",
    );
}

#[test]
fn transform_with_end_event_cycles_do_not_leak_handles() {
    assert_cycles_are_flat(
        &format!("  const t = new Transform({TRANSFORM_OPTIONS});\n  t.on('data', () => {{}});\n  t.on('end', () => {{ done++; setImmediate(() => round(i + 1)); }});\n  t.end('abc');"),
        "import { Transform } from 'node:stream';",
    );
}

// The same loop driven from the stream's own 'end' callback never returns to the event loop between cycles (the
// whole chain is one microtask drain), so the Json callback arguments that are only reclaimed by an arena reset
// pile up.
#[test]
#[ignore = "leak: Json callback parameters are reclaimed only by an arena reset, which a microtask-only chain never reaches"]
fn transform_cycles_driven_from_the_end_callback_do_not_leak_handles() {
    assert_cycles_are_flat(
        &format!("  const t = new Transform({TRANSFORM_OPTIONS});\n  t.on('data', () => {{}});\n  t.on('end', () => {{ done++; round(i + 1); }});\n  t.end('abc');"),
        "import { Transform } from 'node:stream';",
    );
}

// Every evaluation of a capturing local JS-base class owns a JS class (its class value); a loop that builds one per
// cycle and drops it must stay flat: the evaluation's class, its instance and the memo table entry all collect.
#[test]
#[ignore = "leak: the stream instance of each evaluation keeps 4 realm handles (the same family as the Echo/thunk leak), so the evaluation's class stays reachable; 8000 cycles end at about 32000 handles and 250 MB"]
fn local_js_base_class_per_evaluation_does_not_leak() {
    assert_cycles_are_flat(
        "  const A: any = make('x' + i);\n  const t = new A();\n  t.on('data', () => {});\n  if (t instanceof A) done++;\n  setImmediate(() => round(i + 1));",
        "import { Transform } from 'node:stream';\nfunction make(s: string): any {\n  class L extends Transform {\n    _transform(c: any, e: any, cb: any) { this.push(String(c) + s); cb(); }\n  }\n  return L;\n}",
    );
}
