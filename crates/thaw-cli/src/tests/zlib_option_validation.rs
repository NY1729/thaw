#[test]
fn zlib_option_validation_and_read_only_exports_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-zlib_option_validation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import zlib from 'zlib';
const z: any = zlib;
const show = (label: string, f: () => any) => {
  try { const r = f(); console.log(label, 'ok', typeof r === 'object' || typeof r === 'function' ? '' : r); } catch (e: any) { console.log(label, e.name, e.code); if (e.code) console.log(e.message); }
};
show('gzip chunkSize 0', () => z.createGzip({ chunkSize: 0 }));
show('gzip chunkSize Infinity', () => z.createGzip({ chunkSize: Infinity }));
show('gzip chunkSize string', () => z.createGzip({ chunkSize: '64' }));
show('gzip windowBits 0', () => z.createGzip({ windowBits: 0 }));
show('gzip windowBits 8', () => z.createGzip({ windowBits: 8 }));
show('deflate windowBits 0', () => z.createDeflate({ windowBits: 0 }));
show('deflate windowBits 8', () => z.createDeflate({ windowBits: 8 }));
show('gunzip windowBits 0', () => z.createGunzip({ windowBits: 0 }));
show('inflateRaw windowBits 0', () => z.createInflateRaw({ windowBits: 0 }));
show('inflate windowBits 16', () => z.createInflate({ windowBits: 16 }));
show('gzip memLevel 0', () => z.createGzip({ memLevel: 0 }));
show('gzip memLevel 10', () => z.createGzip({ memLevel: 10 }));
show('gzip strategy 5', () => z.createGzip({ strategy: 5 }));
show('gzip level NaN', () => z.createGzip({ level: NaN })._level);
show('gzip strategy NaN', () => z.createGzip({ strategy: NaN })._strategy);
show('gzipSync chunkSize 0', () => z.gzipSync('x', { chunkSize: 0 }));
show('brotli bad key', () => z.createBrotliCompress({ params: { 9: 1 } }));
show('brotli bad value', () => z.BrotliCompress({ params: { 0: 'lol' } }));
show('brotli boolean value', () => z.createBrotliCompress({ params: { 0: true } }));
const strictWrite = (f: () => void) => { try { f(); console.log('no throw'); } catch (e: any) { console.log(e.name); } };
strictWrite(() => { z.constants.Z_OK = 1; });
strictWrite(() => { z.codes.Z_OK = 1; });
strictWrite(() => { z.codes = { Z_OK: 1 }; });
console.log(z.constants.Z_OK, z.codes.Z_OK);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = "gzip chunkSize 0 RangeError ERR_OUT_OF_RANGE
The value of \"options.chunkSize\" is out of range. It must be >= 64. Received 0
gzip chunkSize Infinity RangeError ERR_OUT_OF_RANGE
The value of \"options.chunkSize\" is out of range. It must be a finite number. Received Infinity
gzip chunkSize string TypeError ERR_INVALID_ARG_TYPE
The \"options.chunkSize\" property must be of type number. Received type string ('64')
gzip windowBits 0 RangeError ERR_OUT_OF_RANGE
The value of \"options.windowBits\" is out of range. It must be >= 9 and <= 15. Received 0
gzip windowBits 8 RangeError ERR_OUT_OF_RANGE
The value of \"options.windowBits\" is out of range. It must be >= 9 and <= 15. Received 8
deflate windowBits 0 RangeError ERR_OUT_OF_RANGE
The value of \"options.windowBits\" is out of range. It must be >= 8 and <= 15. Received 0
deflate windowBits 8 ok\x20
gunzip windowBits 0 ok\x20
inflateRaw windowBits 0 RangeError ERR_OUT_OF_RANGE
The value of \"options.windowBits\" is out of range. It must be >= 8 and <= 15. Received 0
inflate windowBits 16 RangeError ERR_OUT_OF_RANGE
The value of \"options.windowBits\" is out of range. It must be >= 8 and <= 15. Received 16
gzip memLevel 0 RangeError ERR_OUT_OF_RANGE
The value of \"options.memLevel\" is out of range. It must be >= 1 and <= 9. Received 0
gzip memLevel 10 RangeError ERR_OUT_OF_RANGE
The value of \"options.memLevel\" is out of range. It must be >= 1 and <= 9. Received 10
gzip strategy 5 RangeError ERR_OUT_OF_RANGE
The value of \"options.strategy\" is out of range. It must be >= 0 and <= 4. Received 5
gzip level NaN ok -1
gzip strategy NaN ok 0
gzipSync chunkSize 0 RangeError ERR_OUT_OF_RANGE
The value of \"options.chunkSize\" is out of range. It must be >= 64. Received 0
brotli bad key RangeError ERR_BROTLI_INVALID_PARAM
9 is not a valid Brotli parameter
brotli bad value TypeError ERR_INVALID_ARG_TYPE
The \"options.params[key]\" property must be of type number. Received type string ('lol')
brotli boolean value ok\x20
TypeError
TypeError
TypeError
0 0
";
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
