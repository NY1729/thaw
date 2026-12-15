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

// An AOT class extending a JS class calls the inherited `on` through the untyped dynamic method path: its listener
// literal registers a native callback whose registration lease the call must release once the arguments are encoded.
#[test]
fn aot_subclass_listener_registrations_do_not_leak_handles() {
    assert_cycles_are_flat(
        "  const t = new Echo();\n  t.on('data', () => {});\n  t.on('end', () => { done++; setImmediate(() => round(i + 1)); });\n  t.end('abc');",
        "import { Transform } from 'node:stream';\nclass Echo extends Transform {\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {\n    cb(null, chunk);\n  }\n}",
    );
}

// A call whose arguments fail to encode (a cyclic chunk) after its callback literal registered must still release
// the registration lease.
#[test]
fn aot_subclass_call_with_unencodable_arguments_does_not_leak_registrations() {
    assert_cycles_are_flat(
        "  const t = new Echo();\n  const c: any = {};\n  c.self = c;\n  try { t.write(c, () => {}); } catch (e) {}\n  done++;\n  setImmediate(() => round(i + 1));",
        "import { Transform } from 'node:stream';\nclass Echo extends Transform {\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {\n    cb(null, chunk);\n  }\n}",
    );
}

// The released registration lease must not take the listener with it: an Echo listener registered through the
// untyped path still fires, also with the arena poisoned and swept on every reset.
#[test]
fn aot_subclass_listener_still_fires_after_its_registration_lease_is_released() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-aot_listener_fires-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        "import { Transform } from 'node:stream';\nclass Echo extends Transform {\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void { cb(null, chunk); }\n}\nconst out: string[] = [];\nconst t = new Echo();\nt.on('data', (d: any) => out.push(String(d)));\nt.on('end', () => console.log(out.join(',')));\nt.write('aa');\nt.write('bb');\nt.end('cc');\n",
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_POISON", "1")
        .env("THAW_ARENA_CHECK_SWEEP", "1")
        .env("THAW_ARENA_STRESS", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "aa,bb,cc\n");
    let _ = std::fs::remove_dir_all(dir);
}

// The same loop driven from the stream's own 'end' callback never returns to the event loop between cycles (the
// whole chain is one microtask drain), so nothing is reclaimed by an arena reset: the handles a callback keeps
// (Json parameters the body only reads, the object-literal method's receiver payload) are released at callback exit.
// Only the handle count is asserted: the JS objects of the finished streams stay reachable from the engine's native
// roots for the length of such a drain (about 25 objects per cycle), which shows in the RSS.
fn assert_handles_are_flat(body: &str, imports: &str) {
    let (small_handles, _) = stream_cycle_run(2000, body, imports);
    let (large_handles, _) = stream_cycle_run(8000, body, imports);
    assert!(
        large_handles <= small_handles + 1000,
        "live handles grow with the cycle count: {small_handles} at 2000 cycles, {large_handles} at 8000"
    );
}

#[test]
fn transform_cycles_driven_from_the_end_callback_do_not_leak_handles() {
    assert_handles_are_flat(
        &format!("  const t = new Transform({TRANSFORM_OPTIONS});\n  t.on('data', () => {{}});\n  t.on('end', () => {{ done++; round(i + 1); }});\n  t.end('abc');"),
        "import { Transform } from 'node:stream';",
    );
}

#[test]
#[ignore = "leak: a class method called from JS goes through a generated thunk whose Json parameters (and the captured stream local) are not proven non-escaping; 5 handles per cycle"]
fn transform_subclass_cycles_driven_from_the_end_callback_do_not_leak_handles() {
    assert_handles_are_flat(
        "  const t = new Echo();\n  t.on('data', () => {});\n  t.on('end', () => { done++; sum += t.total; round(i + 1); });\n  t.end('abc');",
        "import { Transform } from 'node:stream';\nclass Echo extends Transform {\n  total: number = 0;\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {\n    this.total += chunk.length;\n    cb(null, chunk);\n  }\n}\nlet sum = 0;",
    );
}
