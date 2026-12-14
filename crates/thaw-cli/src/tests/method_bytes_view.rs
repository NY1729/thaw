#[test]
fn live_handle_method_bytes_results_are_viewed_in_place() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-method_bytes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as crypto from 'node:crypto';
function main(): void {
  const data = Buffer.alloc(100003);
  for (let i = 0; i < data.length; i++) data[i] = (i * 7 + 3) & 255;
  console.log('sha256', crypto.createHash('sha256').update(data).digest('hex'));
  console.log('sha1-chunks', crypto.createHash('sha1').update(data.subarray(0, 50000)).update(data.subarray(50000)).digest('hex'));
  console.log('hmac', crypto.createHmac('sha512', Buffer.from('key')).update(data).digest('base64').slice(0, 24));
  const key = Buffer.alloc(32, 5), iv = Buffer.alloc(16, 9);
  const c = crypto.createCipheriv('aes-256-cbc', key, iv);
  const enc = Buffer.concat([c.update(data), c.final()]);
  console.log('cbc', enc.length, enc.subarray(0, 8).toString('hex'), enc[enc.length - 1]);
  const d = crypto.createDecipheriv('aes-256-cbc', key, iv);
  const dec = Buffer.concat([d.update(enc), d.final()]);
  console.log('cbc-dec', dec.length, dec.equals(data));
  const ctr = crypto.createCipheriv('aes-128-ctr', Buffer.alloc(16, 1), Buffer.alloc(16, 2));
  const ce = Buffer.concat([ctr.update(data.subarray(0, 1000)), ctr.update(data.subarray(1000, 3000)), ctr.final()]);
  console.log('ctr', ce.length, ce.subarray(0, 8).toString('hex'));
  const gcm = crypto.createCipheriv('aes-256-gcm', key, Buffer.alloc(12, 4));
  gcm.setAAD(Buffer.from('aad'));
  const ge = Buffer.concat([gcm.update(data.subarray(0, 5000)), gcm.final()]);
  const tag = gcm.getAuthTag();
  console.log('gcm', ge.length, tag.toString('hex'));
  const gd = crypto.createDecipheriv('aes-256-gcm', key, Buffer.alloc(12, 4));
  gd.setAAD(Buffer.from('aad')); gd.setAuthTag(tag);
  console.log('gcm-dec', Buffer.concat([gd.update(ge), gd.final()]).equals(data.subarray(0, 5000)));
  try {
    const bad = crypto.createDecipheriv('aes-256-cbc', key, iv);
    bad.update(Buffer.alloc(32, 1)); bad.final();
  } catch (e: any) { console.log('bad', e.code, e.reason); }
  const c2 = crypto.createCipheriv('aes-128-cbc', Buffer.alloc(16, 3), Buffer.alloc(16, 4));
  const part = c2.update(data.subarray(0, 4096));
  part[0] = part[0] ^ 255;
  const tail = c2.final();
  const joined = Buffer.concat([part, tail]);
  console.log('live', part.length, tail.length, joined.length, joined.subarray(0, 4).toString('hex'), part.equals(joined.subarray(0, 4096)));
  const keep: Buffer[] = [];
  for (let i = 0; i < 200; i++) { const h = crypto.createHash('md5').update(Buffer.from('n' + i)).digest(); keep.push(h); }
  console.log('kept', keep.length, keep[0].toString('hex'), Buffer.concat(keep).length, keep[199][0]);
  const r = crypto.randomBytes(100000);
  console.log('random', r.length, r instanceof Uint8Array, r.equals(Buffer.alloc(100000)), crypto.randomBytes(0).length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).env("THAW_ARENA_CHECK_SWEEP", "1").output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"sha256 b4bec991fc613fcb4d2a26eb529e493ed4e3152cc00f0a49bd39b3e48b34824e
sha1-chunks 529915eedeec54d44b84269deff6be2bf0c17649
hmac n0nezZCduWA5fpoujGQAPtjd
cbc 100016 e8f6f668fed414b9 209
cbc-dec 100003 true
ctr 3000 14dc05eb668f18a4
gcm 5000 851336397b4faa5d2a69bbe7e3a2ab31
gcm-dec true
bad ERR_OSSL_BAD_DECRYPT bad decrypt
live 4096 16 4112 9daa9236 true
kept 200 c16e571b9f71e740fda5018a37c10f17 3200 88
random 100000 true false 0
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
