#[test]
fn buffer_callback_parameter_aliases_the_emitter_store() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_callback_alias-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
function main(): void {
  const file = path.join(os.tmpdir(), 'thaw-zc-' + process.pid + '.bin');
  const src = Buffer.alloc(64);
  for (let i = 0; i < 64; i++) src[i] = (i * 11 + 5) & 255;
  fs.writeFileSync(file, src);
  const kept: Buffer[] = [];
  const seen: number[] = [];
  const s = fs.createReadStream(file, { highWaterMark: 16 });
  s.on('data', (c: Buffer) => {
    kept.push(c);
    c[0] = 7;
  });
  s.on('data', (c: Buffer) => {
    seen.push(c[0]);
  });
  const u8: number[] = [];
  s.on('data', (c: Uint8Array) => {
    u8.push(c[0], c[1], c.length);
  });
  s.on('end', () => {
    // churn allocations so a stale view would show up
    let junk = 0;
    for (let i = 0; i < 2000; i++) {
      const t = Buffer.alloc(256, i & 255);
      junk += t[3];
    }
    const total = Buffer.concat(kept);
    let sum = 0;
    for (let i = 0; i < total.length; i++) sum += total[i];
    console.log(u8.join('.'), kept.length, seen.join(','), total.length, sum, junk > 0, total[16], total[17]);
    fs.unlinkSync(file);
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).env("THAW_ARENA_CHECK_SWEEP", "1").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program: a write in the first listener is seen by the
    // second (one shared chunk), retained chunks stay valid and unchanged across allocation churn.
    let expected = r#"7.16.16.7.192.16.7.112.16.7.32.16 4 7,7,7,7 64 7368 true 7 192
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
