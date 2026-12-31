// Scheduling order of stream events against process.nextTick. Each expected line is the output of the same program
// run by Node (as a CommonJS script). Promise jobs are left out: an AOT main drains its native promise queue ahead of
// the tick queue, which is independent of the streams.
fn stream_order_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-stream_order_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout).trim_end(), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn writable_write_callback_end_finish_close_and_ticks_matches_node() {
    stream_order_check(
        "t1",
        r#"import { Writable } from 'node:stream';
const log: string[] = [];
const w = new Writable({ highWaterMark: 1, write(chunk: any, enc: any, cb: any) { log.push('write'); cb(); } });
w.on('drain', () => log.push('drain'));
w.on('finish', () => log.push('finish'));
w.on('close', () => log.push('close'));
const ok = w.write('ab', () => log.push('write-cb'));
log.push('ok=' + ok);
w.end(() => log.push('end-cb'));
process.nextTick(() => log.push('tick'));
setImmediate(() => console.log(log.join(' ')));
"#,
        "write ok=true write-cb tick end-cb finish close",
    );
}

#[test]
fn readable_push_end_resume_and_ticks_matches_node() {
    stream_order_check(
        "t2",
        r#"import { Readable } from 'node:stream';
const log: string[] = [];
const r = new Readable({ read() {} });
r.on('data', (d: any) => log.push('data:' + String(d)));
r.on('end', () => log.push('end'));
r.on('close', () => log.push('close'));
r.on('resume', () => log.push('resume'));
r.push('a');
r.push(null);
log.push('sync-flowing=' + r.readableFlowing);
process.nextTick(() => log.push('tick'));
setImmediate(() => console.log(log.join(' ')));
"#,
        "sync-flowing=true resume data:a tick end close",
    );
}

#[test]
fn readable_destroy_with_error_emits_error_then_close_matches_node() {
    stream_order_check(
        "t3",
        r#"import { Readable } from 'node:stream';
const log: string[] = [];
const r = new Readable({ read() {} });
r.on('error', (e: any) => log.push('error:' + e.message));
r.on('close', () => log.push('close'));
r.destroy(new Error('boom'));
log.push('sync');
process.nextTick(() => log.push('tick'));
setImmediate(() => console.log(log.join(' ')));
"#,
        "sync error:boom close tick",
    );
}

#[test]
fn passthrough_write_end_callbacks_and_events_matches_node() {
    stream_order_check(
        "t4",
        r#"import { PassThrough } from 'node:stream';
const log: string[] = [];
const t = new PassThrough();
t.on('data', (d: any) => log.push('data:' + String(d)));
t.on('end', () => log.push('end'));
t.on('finish', () => log.push('finish'));
t.on('close', () => log.push('close'));
t.write('x', () => log.push('write-cb'));
t.end('y', () => log.push('end-cb'));
log.push('sync');
process.nextTick(() => log.push('tick'));
setImmediate(() => console.log(log.join(' ')));
"#,
        "data:x data:y sync write-cb end end-cb finish tick close",
    );
}

#[test]
fn writable_write_after_end_reports_through_callback_then_error_matches_node() {
    stream_order_check(
        "t5",
        r#"import { Writable } from 'node:stream';
const log: string[] = [];
const w = new Writable({ write(c: any, e: any, cb: any) { cb(); } });
w.on('error', (e: any) => log.push('error:' + e.code));
w.end();
w.write('late', (e: any) => log.push('late-cb:' + (e && e.code)));
log.push('sync');
process.nextTick(() => log.push('tick'));
setImmediate(() => console.log(log.join(' ')));
"#,
        "sync late-cb:ERR_STREAM_WRITE_AFTER_END error:ERR_STREAM_WRITE_AFTER_END tick",
    );
}

#[test]
fn pipeline_and_finished_callbacks_run_in_the_tick_queue_matches_node() {
    stream_order_check(
        "t6",
        r#"import { PassThrough, Writable, Readable, pipeline, finished } from 'node:stream';
const log: string[] = [];
const src = Readable.from(['a', 'b']);
const sink = new Writable({ write(c: any, e: any, cb: any) { log.push('w:' + String(c)); cb(); } });
pipeline(src, sink, (err: any) => log.push('pipeline-done:' + (err ? err.message : 'ok')));
const p = new PassThrough();
finished(p, (err: any) => log.push('finished:' + (err ? err.message : 'ok')));
p.resume();
p.end();
process.nextTick(() => log.push('tick'));
setImmediate(() => setImmediate(() => console.log(log.join(' '))));
"#,
        "w:a w:b tick finished:ok pipeline-done:ok",
    );
}

#[test]
fn transform_flush_end_finish_close_matches_node() {
    stream_order_check(
        "t7",
        r#"import { Transform } from 'node:stream';
const log: string[] = [];
const t = new Transform({ transform(chunk: any, enc: any, cb: any) { log.push('transform'); cb(null, chunk); }, flush(cb: any) { log.push('flush'); cb(); } });
t.on('data', () => log.push('data'));
t.on('end', () => log.push('end'));
t.on('finish', () => log.push('finish'));
t.on('close', () => log.push('close'));
t.end('abc');
log.push('sync');
process.nextTick(() => log.push('tick'));
setImmediate(() => console.log(log.join(' ')));
"#,
        "transform data flush sync end finish tick close",
    );
}

// A chain that schedules the next cycle from `process.nextTick` never lets the tick queue empty, and Node runs the
// whole tick queue before any promise job: stream internals scheduled as promise jobs would pile up (with everything
// they capture) for the length of the chain. They are tick-queue work in Node, so here too.
fn assert_rss_is_flat(body: &str, imports: &str) {
    let (_, small_rss) = stream_cycle_run(2000, body, imports, "", false);
    let (_, large_rss) = stream_cycle_run(8000, body, imports, "", false);
    assert!(
        large_rss <= small_rss + 40 * 1024,
        "RSS grows with the cycle count: {small_rss} KB at 2000 cycles, {large_rss} KB at 8000"
    );
}

// (the callback handed to `process.nextTick` itself keeps one realm handle per call: only memory is asserted here)
#[test]
fn passthrough_cycles_chained_through_next_tick_keep_memory_flat() {
    assert_rss_is_flat(
        "  const t = new PassThrough();\n  t.resume();\n  t.end('abc');\n  process.nextTick(() => { done++; round(i + 1); });",
        "import { PassThrough } from 'node:stream';",
    );
}

// Node (ES module): an `await` chain whose promises settle synchronously keeps running ahead of the pending ticks, so a
// highWaterMark-1 Readable that pushes inside `_read` delivers one chunk per iteration (4,4,4), not 4 then 8.
#[test]
fn sync_push_readable_for_await_delivers_one_chunk_per_iteration_matches_node() {
    stream_order_check(
        "sync_for_await",
        r#"import { Readable } from 'node:stream';
async function main(): Promise<void> {
  let i = 0;
  const r: any = new Readable({ highWaterMark: 1, read() { const self: any = this; self.push(i < 3 ? Buffer.alloc(4, 97 + i) : null); i++; } });
  const got: number[] = [];
  for await (const c of r) got.push((c as any).length);
  console.log(got.join(','), i);
}
"#,
        "4,4,4 4",
    );
}

#[test]
fn async_while_loop_iterations_do_not_yield_to_pending_ticks_matches_node() {
    stream_order_check(
        "while_ticks",
        r#"export {};
const log: string[] = [];
async function main(): Promise<void> {
  process.nextTick(() => log.push('tick'));
  let n = 0;
  while (n < 3) { await null; log.push('iter' + n); n++; }
  setTimeout(() => console.log(log.join(' ')), 5);
}
"#,
        "iter0 iter1 iter2 tick",
    );
}

#[test]
fn passthrough_cycles_chained_through_the_end_event_keep_memory_flat() {
    assert_cycles_are_flat(
        "  const t = new PassThrough();\n  t.on('data', () => {});\n  t.on('end', () => { done++; round(i + 1); });\n  t.end('abc');",
        "import { PassThrough } from 'node:stream';",
    );
}
