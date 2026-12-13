#[test]
fn gunzip_handles_concatenated_members_and_trailing_garbage_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-gunzip_members-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as zlib from 'node:zlib';

const abc = zlib.gzipSync('abc');
const def = zlib.gzipSync('def');
const pair = Buffer.concat([abc, def]);
const padded = Buffer.concat([abc, def, Buffer.alloc(10)]);
const garbage = Buffer.concat([abc, def, Buffer.from([0x1f, 0x8b, 0xff, 0xff]), Buffer.alloc(10)]);
const garbageEnd = Buffer.concat([abc, def, Buffer.from([0x1f, 0x8b, 0xff, 0xff])]);
const wrongMagic = Buffer.concat([abc, Buffer.from([0x1f, 0x00, 0x08, 0x00])]);
const flags = Buffer.concat([abc, Buffer.from([0x1f, 0x8b, 0x08, 0xe0])]);

const attempt = (label: string, f: () => any): void => {
  try {
    console.log(label, 'ok', String(f()));
  } catch (e: any) {
    console.log(label, 'throws', e.code, e.message);
  }
};
attempt('pair', () => zlib.gunzipSync(pair).toString());
attempt('padded', () => zlib.gunzipSync(padded).toString());
attempt('garbage', () => zlib.gunzipSync(garbage));
attempt('garbageEnd', () => zlib.gunzipSync(garbageEnd));
attempt('wrongMagic', () => zlib.gunzipSync(wrongMagic));
attempt('flags', () => zlib.gunzipSync(flags));
attempt('unzip pair', () => zlib.unzipSync(pair).toString());
attempt('inflate pair', () => zlib.unzipSync(Buffer.concat([zlib.deflateSync('abc'), zlib.deflateSync('def')])).toString());

const lines: string[] = [];
process.on('exit', () => console.log(lines.sort().join('\n')));
zlib.gunzip(padded, (err: any, result: any) => lines.push(['cb padded', err, String(result)].join(' ')));
zlib.gunzip(garbage, (err: any, result: any) => lines.push(['cb garbage', err.code, err.message, result].join(' ')));

const offsets = [0, 1, 2, 3, 4, def.length];
let index = 0;
const next = (): void => {
  if (index === offsets.length) return;
  const offset = offsets[index++];
  const chunks: string[] = [];
  const gunzip = zlib.createGunzip();
  gunzip.on('data', (c: any) => chunks.push(String(c)));
  gunzip.on('error', (e: any) => lines.push(['stream error', offset, e.code, e.message].join(' ')));
  gunzip.on('end', () => {
    lines.push(['stream', offset, chunks.join('')].join(' '));
    next();
  });
  gunzip.write(Buffer.concat([abc, def.subarray(0, offset)]));
  gunzip.end(def.subarray(offset));
};
next();

const bad = zlib.createGunzip();
bad.on('error', (e: any) => lines.push(['bad stream', e.code, e.message].join(' ')));
bad.end(garbage);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
pair ok abcdef
padded ok abcdef
garbage throws Z_DATA_ERROR unknown compression method
garbageEnd throws Z_DATA_ERROR unknown compression method
wrongMagic throws Z_DATA_ERROR incorrect header check
flags throws Z_DATA_ERROR unknown header flags set
unzip pair ok abcdef
inflate pair ok abc
bad stream Z_DATA_ERROR unknown compression method
cb garbage Z_DATA_ERROR unknown compression method 
cb padded  abcdef
stream 0 abcdef
stream 1 abcdef
stream 2 abcdef
stream 23 abcdef
stream 3 abcdef
stream 4 abcdef
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}
