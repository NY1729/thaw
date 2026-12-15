// Soundness edges of the runtime deferred-release stack that releases the registration lease of a listener literal
// passed to an untyped dynamic method call (`t.on('data', fn)` on an AOT class extending a JS class). Every program
// runs with the arena poisoned and swept on every reset; expected output recorded from Node.
const DEFER_PRELUDE: &str = "import { Transform } from 'node:stream';\nclass Echo extends Transform {\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void { cb(null, chunk); }\n}\nconst out: string[] = [];\n";

fn defer_stack_check(name: &str, body: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-defer_stack_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, format!("{DEFER_PRELUDE}{body}")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_POISON", "1")
        .env("THAW_ARENA_CHECK_SWEEP", "1")
        .env("THAW_ARENA_STRESS", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn defer_stack_unwinds_when_the_call_throws() {
    defer_stack_check(
        "throws",
        "const t = new Echo();\ntry { (t as any).write('x', 'badenc', () => out.push('cbfired')); } catch (e: any) { out.push('threw'); }\nt.on('data', (d: any) => out.push('d' + String(d)));\nt.write('aa');\nt.end();\nsetTimeout(() => console.log(out.join(',')), 50);\n",
        "threw,daa\n",
    );
}

#[test]
fn defer_stack_marks_nest_across_dynamic_calls_in_argument_evaluation() {
    defer_stack_check(
        "nested",
        "const a = new Echo(); const b = new Echo();\na.on('x', (b.on('y', () => out.push('by')) ? () => out.push('ax') : () => out.push('no')));\nb.emit('y'); a.emit('x');\nconsole.log(out.join(','));\n",
        "by,ax\n",
    );
}

#[test]
fn defer_stack_listener_shapes_still_fire_after_the_drain() {
    // one literal registered on three emitters, a listener removing itself, a once listener, a listener registered
    // from inside another listener
    defer_stack_check(
        "shapes",
        "const es = [new Echo(), new Echo(), new Echo()];\nlet n = 0;\nfor (const e of es) { const k = n++; e.on('x', () => out.push('e' + k)); }\nfor (const e of es) e.emit('x');\nconst self = new Echo();\nconst h = () => { out.push('h'); self.off('x', h); };\nself.on('x', h); self.emit('x'); self.emit('x');\nconst o = new Echo(); o.once('x', () => out.push('once')); o.emit('x'); o.emit('x');\nconst nest = new Echo(); nest.on('x', () => { nest.on('y', () => out.push('inner')); nest.emit('y'); }); nest.emit('x'); nest.emit('x');\nconsole.log(out.join(','));\n",
        "e0,e1,e2,h,once,inner,inner,inner\n",
    );
}

#[test]
fn defer_stack_registration_across_await_in_an_async_function() {
    defer_stack_check(
        "async",
        "async function f() {\n  const t = new Echo();\n  t.on('x', () => out.push('x1'));\n  await Promise.resolve();\n  t.on('x', () => out.push('x2'));\n  await new Promise((r) => setTimeout(r, 5));\n  t.on('x', () => out.push('x3'));\n  t.emit('x');\n}\nf().then(() => console.log(out.join(',')));\n",
        "x1,x2,x3\n",
    );
}

#[test]
fn defer_stack_is_per_thread_with_a_worker_running() {
    defer_stack_check(
        "worker",
        "import { Worker } from 'node:worker_threads';\nconst w = new Worker('const { parentPort } = require(\"node:worker_threads\"); const { Transform } = require(\"node:stream\"); const t = new Transform({ transform(c, e, cb) { cb(null, c); } }); t.on(\"data\", (d) => parentPort.postMessage(\"w\" + String(d))); t.end(\"zz\");', { eval: true });\nconst t = new Echo();\nt.on('data', (d: any) => out.push('m' + String(d)));\nt.end('aa');\nw.on('message', (m: any) => { out.push(String(m)); });\nw.on('exit', () => console.log(out.slice().sort().join(',')));\n",
        "maa,wzz\n",
    );
}
