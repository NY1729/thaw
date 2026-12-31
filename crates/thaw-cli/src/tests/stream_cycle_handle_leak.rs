// A construct/use/drop loop over a thaw-js stream must not grow the realm handle table or the process RSS with the
// cycle count: 2000 and 8000 cycles must end with (about) the same number of live handles. The loops hop through
// `setImmediate` (an event-loop turn per cycle), so the arena can reset between cycles.
// How much dead-but-not-yet-reclaimed memory a trace line counts depends on where the last threshold-driven arena reset
// and collection happened to fall, and on what stale stack words kept at a mid-drain reset. `settle` moves the reading
// to a fixed point: each turn allocates past the reset threshold, so the turn boundary (no compiled frame on the stack)
// runs an exact reset, and `__thaw_gc` then unpins dead wrappers and releases what that reset reclaimed.
const SETTLE: &str = "let settlePad = '';\nfunction settle(turns: number): void {\n  if (turns === 0) return;\n  for (let k = 0; k < 500000; k++) settlePad = 'pad' + k;\n  setTimeout(() => { (globalThis as any).__thaw_gc(); settle(turns - 1); }, 1);\n}\n";

/// `settled`: read the count after `SETTLE` has reclaimed what is dead, not wherever the last reset happened to fall.
fn stream_cycle_run(cycles: usize, body: &str, imports: &str, after: &str, settled: bool) -> (usize, usize) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("thaw-cli-stream_cycle-{}-{unique}-{cycles}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let (settle, at_end) = if settled { (SETTLE, "settle(4); ") } else { ("", "") };
    let source = format!(
        "{imports}\n{settle}let done = 0;\nfunction round(i: number): void {{\n  if (i === {cycles}) {{ console.log('cycles', done); {at_end}return; }}\n{body}\n}}\nround(0);\n{after}"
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
    let (small_handles, small_rss) = stream_cycle_run(2000, body, imports, "", true);
    let (large_handles, large_rss) = stream_cycle_run(8000, body, imports, "", true);
    assert!(
        // a leak is tens of thousands at 8000 cycles
        large_handles <= small_handles + 1000,
        "live handles grow with the cycle count: {small_handles} at 2000 cycles, {large_handles} at 8000"
    );
    assert!(
        large_rss <= small_rss + 40 * 1024,
        "RSS grows with the cycle count: {small_rss} KB at 2000 cycles, {large_rss} KB at 8000"
    );
}

const TRANSFORM_OPTIONS: &str = "{ transform(chunk: any, enc: any, cb: any) { cb(null, chunk); } }";

// A callback literal passed to a method of a `JsValue` receiver (the `_raw` selected-call path) registers a native
// callback whose registration lease the call releases.
#[test]
fn jsvalue_receiver_listener_registrations_do_not_leak_handles() {
    assert_cycles_are_flat(
        "  e.on('x', () => {});\n  e.on('y', () => {});\n  done++;\n  setImmediate(() => round(i + 1));",
        "loadScript(\"globalThis.target = { on(n, f) { return 1; } };\");\nconst e: JsValue = getDynamicValue(\"target\");",
    );
}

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
fn assert_handles_are_flat(body: &str, imports: &str, after: &str) {
    let (small_handles, _) = stream_cycle_run(2000, body, imports, after, false);
    let (large_handles, _) = stream_cycle_run(8000, body, imports, after, false);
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
        "",
    );
}

// Every evaluation of a capturing local JS-base class owns a JS class (its class value); a loop that builds one per
// cycle and drops it must stay flat: the evaluation's class, its instance and the memo table entry all collect.
#[test]
fn local_js_base_class_per_evaluation_does_not_leak() {
    assert_cycles_are_flat(
        "  const A: any = make('x' + i);\n  const t = new A();\n  t.on('data', () => {});\n  if (t instanceof A) done++;\n  setImmediate(() => round(i + 1));",
        "import { Transform } from 'node:stream';\nfunction make(s: string): any {\n  class L extends Transform {\n    _transform(c: any, e: any, cb: any) { this.push(String(c) + s); cb(); }\n  }\n  return L;\n}",
    );
}

// ---- evaluation classes of a capturing local JS-base class: what is dropped is collected, what is held stays usable
const LOCAL_CLASS_HEAD: &str = "import { Transform } from 'node:stream';\nfunction make(s: string): any {\n  class L extends Transform {\n    _transform(c: any, e: any, cb: any) { this.push(String(c) + s); cb(); }\n  }\n  return L;\n}\nfunction makeInstance(s: string): any {\n  class L extends Transform {\n    _transform(c: any, e: any, cb: any) { this.push(String(c) + s); cb(); }\n  }\n  return new L();\n}\nlet bad = 0;\nconst kept: any[] = [];\n";

/// The number after `name` (`handles=`, `rss_kb=`, ..) in a memory trace line.
fn trace_field(line: &str, name: &str) -> usize {
    let start = line.find(name).unwrap() + name.len();
    line[start..].split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap()
}

/// Runs `body` after the head and returns the last memory trace line's (handles, RSS in KB); the program must print
/// `ok 0 <kept>`.
fn local_class_run(body: &str, expected_kept: usize) -> (usize, usize) {
    let line = local_class_trace(body, expected_kept);
    (trace_field(&line, "handles="), trace_field(&line, "rss_kb="))
}

/// `local_class_run`, returning the whole trace line.
fn local_class_trace(body: &str, expected_kept: usize) -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("thaw-cli-local_class_run-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, format!("{LOCAL_CLASS_HEAD}{body}\nsetTimeout(() => console.log('ok', bad, kept.length), 100);\n")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).env("THAW_JS_MEM_TRACE", "1").output().unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
    assert!(stdout.contains(&format!("ok 0 {expected_kept}")), "stdout {stdout:?}");
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    let line = stderr.lines().rev().find(|line| line.contains("mem-trace")).expect("a memory trace line").to_string();
    let _ = std::fs::remove_dir_all(dir);
    line
}

const LOCAL_CLASS_DROPPED: &str = "for (let i = 0; i < 2000; i++) { const A = make('x' + i); const t = new A(); if (!(t instanceof A)) bad++; }";
const LOCAL_CLASS_BASELINE: &str = "for (let i = 0; i < 2000; i++) { const t = makeInstance('x' + i); if (!t) bad++; }";

// 2000 evaluations whose class and instance are dropped end with no live handle and the memory of the shared-class loop.
#[test]
fn local_js_base_class_evaluations_dropped_end_with_no_handles() {
    let (handles, rss) = local_class_run(LOCAL_CLASS_DROPPED, 0);
    let (_, baseline) = local_class_run(LOCAL_CLASS_BASELINE, 0);
    assert_eq!(handles, 0, "live handles after 2000 dropped evaluations");
    assert!(rss <= baseline + 5 * 1024, "RSS {rss} KB against {baseline} KB for the shared-class loop");
}

// The evaluation class is dropped but its 2000 instances are kept: each instance keeps its own class alive and usable.
#[test]
fn local_js_base_class_dropped_with_instances_kept_stays_usable() {
    let (_, rss) = local_class_run(
        "for (let i = 0; i < 2000; i++) { const A = make('x' + i); const t = new A(); if (!(t instanceof A)) bad++; kept.push(t); }\nif (!(kept[0].constructor !== kept[1999].constructor) || kept[5].constructor.name !== 'L' || !(kept[7] instanceof kept[7].constructor) || kept[7] instanceof kept[8].constructor) bad++;",
        2000,
    );
    let (_, baseline) = local_class_run("for (let i = 0; i < 2000; i++) { const t = makeInstance('x' + i); if (!t) bad++; kept.push(t); }", 2000);
    assert!(rss <= baseline + 10 * 1024, "RSS {rss} KB against {baseline} KB for kept shared-class instances");
}

// The classes are kept but the instances are dropped: every class still builds instances of its own identity, and
// building twice as many instances per class leaves no more live JavaScript objects.
#[test]
fn local_js_base_class_kept_with_instances_dropped_stays_usable() {
    let live_objects = |per_class: usize| {
        let body = format!(
            "{SETTLE}for (let i = 0; i < 2000; i++) {{ const A = make('x' + i); kept.push(A); for (let j = 0; j < {per_class}; j++) {{ const t = new A(); if (!(t instanceof A)) bad++; }} }}\nconst first = new kept[0](), last = new kept[1999](); if (!(last instanceof kept[1999]) || last instanceof kept[0] || !(first instanceof kept[0])) bad++;\n// full resets and collections while the classes are still held: what they keep is retained, not merely not yet collected\nsetTimeout(() => settle(4), 50);"
        );
        trace_field(&local_class_trace(&body, 2000), "obj live=")
    };
    let (five, ten) = (live_objects(5), live_objects(10));
    // 10000 more instances; a retained one is at least 7 objects
    assert!(ten < five + 10_000, "{ten} live objects with 10 instances per class against {five} with 5");
}

// Instances an arena reset reclaimed queue their handle releases; a collection must run them even when nothing is
// constructed afterwards (the top-level allocation loops make the resets happen). Read the last collection's own
// trace line: the teardown line has no handles left either way.
#[test]
fn collection_releases_handles_of_instances_the_arena_reclaimed() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-reclaimed_handles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, format!("{LOCAL_CLASS_HEAD}for (let i = 0; i < 200; i++) {{ const A = make('x' + i); kept.push(A); for (let j = 0; j < 10; j++) {{ const t = new A(); if (!(t instanceof A)) bad++; }} }}\nlet pad = '';\nfor (let k = 0; k < 500000; k++) pad = 'pad' + k;\n(globalThis as any).__thaw_gc();\nfor (let k = 0; k < 500000; k++) pad = 'pad' + k;\n(globalThis as any).__thaw_gc();\nconsole.log('ok', bad, kept.length, pad);\n")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).env("THAW_JS_MEM_TRACE", "1").output().unwrap();
    let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
    assert!(stdout.contains("ok 0 200 pad499999"), "stdout {stdout:?}");
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    let line = stderr.lines().rev().find(|line| line.contains("mem-trace collect")).expect("a collect trace line");
    let handles = trace_field(line, "handles=");
    assert!(handles < 100, "{handles} handles still held after 2000 instances were dropped: {line}");
    let _ = std::fs::remove_dir_all(dir);
}

// Each instance's JS base object is held until an arena reset reclaims the instance, so a count read in mid-drain
// depends on where the last reset fell: it is read after the drain has settled (see `SETTLE`), when only what is held
// for good is left.
#[test]
fn transform_subclass_cycles_driven_from_the_end_callback_do_not_leak_handles() {
    assert_handles_are_flat(
        "  const t = new Echo();\n  t.on('data', () => {});\n  t.on('end', () => { done++; sum += t.total; round(i + 1); });\n  t.end('abc');",
        "import { Transform } from 'node:stream';\nclass Echo extends Transform {\n  total: number = 0;\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {\n    this.total += chunk.length;\n    cb(null, chunk);\n  }\n}\nlet sum = 0;",
        &format!("{SETTLE}setTimeout(() => settle(4), 1);\n"),
    );
}
