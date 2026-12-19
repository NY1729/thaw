// A compiled app that re-runs itself as `node -e ...` through `process.execPath` evaluates the script without first
// executing its own top-level code. The `DEPTH` guard keeps a regression from forking without bound. Expected output
// was produced by Node 22.

#[test]
fn execpath_eval_child_does_not_run_the_apps_top_level() {
    let source = r#"import { execFile, spawn } from 'node:child_process';
import { promisify } from 'node:util';
if (process.env.DEPTH) { console.log('recursed'); process.exit(0); }
console.log('start');
const { stdout } = await promisify(execFile)(process.execPath, ['-e', 'console.log(2 + 3)'], { env: { ...process.env, DEPTH: '1' } });
console.log('child', JSON.stringify(stdout));
const out = await new Promise((resolve) => {
  const p = spawn(process.execPath, ['-e', 'process.stdin.pipe(process.stdout)'], { stdio: ['pipe', 'pipe', 'inherit'], env: { ...process.env, DEPTH: '1' } });
  let s = '';
  p.stdout.on('data', (d) => (s += d));
  p.on('close', (code) => resolve({ code, s }));
  p.stdin.end('piped through child\n');
});
console.log(out);
"#;
    assert_eq!(
        build_and_run_js("execpath_eval_child", "main.mjs", source, None),
        "start\nchild \"5\\n\"\n{ code: 0, s: 'piped through child\\n' }\n"
    );
}
