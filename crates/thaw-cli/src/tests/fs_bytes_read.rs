#[test]
fn fs_reads_cross_as_bytes_not_hex() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-fs_bytes_read-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
function sum(b: Buffer): number {
  let s = 0;
  for (let i = 0; i < b.length; i++) s = (s * 31 + b[i]) % 1000003;
  return s;
}
async function main(): Promise<void> {
  const file = path.join(os.tmpdir(), 'thaw-fsr-' + process.pid + '.bin');
  const src = Buffer.alloc(100003);
  for (let i = 0; i < src.length; i++) src[i] = (i * 131 + (i >> 8)) & 255;
  fs.writeFileSync(file, src);
  const a = fs.readFileSync(file);
  console.log('sync', a.length, sum(a), a.equals(src));
  const fd = fs.openSync(file, 'r');
  const part = Buffer.alloc(1000);
  const n = fs.readSync(fd, part, 0, 1000, 5000);
  console.log('readSync', n, sum(part), part.equals(src.subarray(5000, 6000)));
  fs.closeSync(fd);
  const b = await fs.promises.readFile(file);
  console.log('promise', b.length, sum(b));
  let total = 0;
  let acc = 0;
  const s = fs.createReadStream(file, { highWaterMark: 30000 });
  s.on('data', (c: any) => { total += c.length; acc = (acc * 7 + sum(c)) % 1000003; });
  await new Promise<void>((resolve) => s.on('end', () => resolve()));
  console.log('stream', total, acc);
  const e = fs.readFileSync(file, 'latin1');
  console.log('latin1', e.length, e.charCodeAt(5000));
  fs.writeFileSync(file, Buffer.alloc(0));
  console.log('empty', fs.readFileSync(file).length);
  fs.unlinkSync(file);
  try { fs.readFileSync(file); } catch (error) { console.log('err', (error as any).code); }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"sync 100003 902603 true
readSync 1000 344179 true
promise 100003 902603
stream 100003 632959
latin1 100003 171
empty 0
err ENOENT
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
