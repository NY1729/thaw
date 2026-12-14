#[test]
fn zlib_decoders_bound_output_for_decompression_bombs_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-zlib_decoder_bombs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import zlib from 'zlib';
const z: any = zlib;
const input = Buffer.alloc(64 * 1024 * 1024);
const kinds: string[][] = [
  ['gzip', 'gzipSync', 'createGunzip', 'gunzipSync'],
  ['gzip-unzip', 'gzipSync', 'createUnzip', 'unzipSync'],
  ['deflate', 'deflateSync', 'createInflate', 'inflateSync'],
  ['deflateRaw', 'deflateRawSync', 'createInflateRaw', 'inflateRawSync'],
  ['brotli', 'brotliCompressSync', 'createBrotliDecompress', 'brotliDecompressSync'],
  ['zstd', 'zstdCompressSync', 'createZstdDecompress', 'zstdDecompressSync'],
];
async function main() {
  for (const [name, comp, stream, sync] of kinds) {
    const bomb = z[comp](input);
    try { z[sync](bomb, { maxOutputLength: 1024 }); console.log(name, 'sync ok'); } catch (e: any) { console.log(name, 'sync', e.code); }
    console.log(name, 'sync exact', z[sync](bomb, { maxOutputLength: input.length }).length);
    const d = z[stream]();
    d.end(bomb);
    await new Promise((r) => setTimeout(r, 500));
    console.log(name, 'buffered', d._readableState.buffer.length, d.readableLength, d.readableLength <= d.readableHighWaterMark + 16384);
    let total = 0;
    await new Promise((r) => { d.on('data', (c: any) => { total += c.length; }); d.on('end', r); });
    console.log(name, 'total', total);
  }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let mut expected = String::new();
    for name in ["gzip", "gzip-unzip", "deflate", "deflateRaw", "brotli", "zstd"] {
        expected.push_str(&format!(
            "{name} sync ERR_BUFFER_TOO_LARGE\n{name} sync exact 67108864\n{name} buffered 4 65536 true\n{name} total 67108864\n"
        ));
    }
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
