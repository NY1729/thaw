#[test]
fn child_stdio_streams_binary_bytes_with_backpressure() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-child_stdio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { spawn } from 'node:child_process';
import * as crypto from 'node:crypto';
function main(): void {
  const p = spawn('sh', ['-c', 'cat; echo done-err >&2']);
  const outs: Buffer[] = [];
  let errs = '';
  p.stdout.on('data', (d: Buffer) => { outs.push(d); });
  p.stderr.on('data', (d: Buffer) => { errs += d.toString(); });
  p.on('close', (code: number) => {
    const all = Buffer.concat(outs);
    console.log('close', code, all.length, errs.trim(), crypto.createHash('sha256').update(all).digest('hex'));
  });
  const bin = Buffer.alloc(256);
  for (let i = 0; i < 256; i++) bin[i] = i;
  let sent = 0;
  const total = 48;
  const pump = (): void => {
    while (sent < total) {
      const chunk = Buffer.alloc(65536 + sent, sent);
      chunk.set(bin, 0);
      sent++;
      if (!p.stdin.write(chunk)) { p.stdin.once('drain', pump); return; }
    }
    p.stdin.end();
  };
  pump();
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"close 0 3146856 done-err a27b281ecb18cb7b4f100a94a29a03fd631ab0da62c7560c23e60cf685e054fe
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
