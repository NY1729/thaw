#[test]
fn thaw_js_buffer_results_are_viewed_in_place() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_return_view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import * as zlib from 'node:zlib';
import * as crypto from 'node:crypto';
function main(): void {
  const file = path.join(os.tmpdir(), 'thaw-rr-' + process.pid + '.bin');
  const src = Buffer.alloc(100000);
  for (let i = 0; i < src.length; i++) src[i] = (i * 31 + 7) & 255;
  fs.writeFileSync(file, src);
  const read = fs.readFileSync(file);
  console.log('read', read.length, read[0], read[99999], read.equals(src));
  read[0] = 200;
  console.log('mutated', read[0], read.subarray(0, 3).join(','), fs.readFileSync(file)[0]);
  const z = zlib.gzipSync(src);
  const out = zlib.gunzipSync(z);
  console.log('gunzip', out.length, out.equals(src), out[500], out.slice(10, 14).join(','));
  const digest = crypto.createHash('sha256').update(src).digest();
  console.log('digest', digest.length, digest.toString('hex'), digest[0]);
  const rnd = crypto.randomBytes(64);
  console.log('random', rnd.length, rnd instanceof Uint8Array);
  const joined = Buffer.concat([read, out, digest]);
  console.log('joined', joined.length, joined[100000], joined[200032 - 1]);
  const empty = zlib.gunzipSync(zlib.gzipSync(Buffer.alloc(0)));
  console.log('empty', empty.length);
  const many: number[] = [];
  for (let i = 0; i < 300; i++) {
    const chunk = zlib.deflateSync(Buffer.from('chunk-' + i));
    many.push(zlib.inflateSync(chunk).length);
  }
  console.log('many', many.length, many[0], many[299]);
  fs.unlinkSync(file);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).env("THAW_ARENA_CHECK_SWEEP", "1").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"read 100000 7 72 true
mutated 200 200,38,69 7
gunzip 100000 true 147 61,92,123,154
digest 32 731620161155f68e1209f22bc34a726bf5a583f40acf23ae55684b674fdbebf2 115
random 64 true
joined 200032 7 242
empty 0
many 300 7 9
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
