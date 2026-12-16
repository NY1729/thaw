// Buffer/fs/crypto/TextDecoder/process behaviour fixed against Node 22 (end-to-end builds).

#[test]
fn node_fs_writes_buffer_bytes_and_read_sync_fills_the_buffer() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-node_fs_writes_buffer_bytes_and_read_sync_fills_the_buffer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from "node:fs";
function main(): void {
  const d = "DIR";
  fs.mkdirSync(d, { recursive: true });
  fs.writeFileSync(d + "/a", Buffer.from([1, 2, 3]));
  console.log(fs.readFileSync(d + "/a"));
  fs.writeFileSync(d + "/b", Buffer.from([65, 200, 3, 0, 255]));
  console.log(fs.statSync(d + "/b").size, fs.readFileSync(d + "/b"));
  fs.appendFileSync(d + "/b", Buffer.from([7, 8]));
  console.log(fs.readFileSync(d + "/b"));
  fs.writeFileSync(d + "/c", "hello world");
  const fd = fs.openSync(d + "/c", "r");
  const buf = Buffer.alloc(8);
  const n = fs.readSync(fd, buf, 2, 5, 6);
  console.log(n, buf);
  const first = Buffer.alloc(4);
  const m = fs.readSync(fd, first, 0, 4, 0);
  console.log(m, first.toString());
  fs.closeSync(fd);
  fs.rmSync(d, { recursive: true });
}
"#.replace("DIR", &dir.join("data").display().to_string());
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "<Buffer 01 02 03>\n5 <Buffer 41 c8 03 00 ff>\n<Buffer 41 c8 03 00 ff 07 08>\n5 <Buffer 00 00 77 6f 72 6c 64 00>\n4 hell\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// fs APIs given a file: `URL` object (AOT `new URL`, `import.meta.url` derived) must resolve it like
/// Node's fileURLToPath; the URL used to be stringified into the path (a stray `file:` directory).
#[test]
fn node_fs_accepts_file_url_objects_from_compiled_code() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-node_fs_accepts_file_url_objects-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.txt"), "A\n").unwrap();
    std::fs::write(dir.join("index.html"), "<p>\n").unwrap();
    let entry = dir.join("main.mjs");
    std::fs::write(&entry, r#"import { cp, mkdir, rm, copyFile, readFile, writeFile, stat, readdir, rename, unlink, access } from 'node:fs/promises';
import * as fs from 'node:fs';
const root = new URL('./', import.meta.url);
const out = new URL('dist/', root);
await rm(out, { recursive: true, force: true });
await mkdir(new URL('vendor/', out), { recursive: true });
await cp(new URL('src/', root), new URL('src/', out), { recursive: true });
await copyFile(new URL('index.html', root), new URL('index.html', out));
await writeFile(new URL('w.txt', out), 'hi');
console.log(await readFile(new URL('w.txt', out), 'utf8'));
await rename(new URL('w.txt', out), new URL('v.txt', out));
console.log((await stat(new URL('v.txt', out))).size);
console.log((await readdir(out)).sort().join(','));
await unlink(new URL('v.txt', out));
await access(new URL('index.html', out));
fs.mkdirSync(new URL('sync/', out));
fs.writeFileSync(new URL('sync/a', out), 's');
fs.copyFileSync(new URL('sync/a', out), new URL('sync/b', out));
fs.cpSync(new URL('src/', root), new URL('sync/src/', out), { recursive: true });
console.log(fs.readFileSync(new URL('sync/b', out), 'utf8'), fs.existsSync(new URL('sync/a', out)), fs.statSync(new URL('sync/a', out)).size);
console.log(fs.readdirSync(new URL('sync/', out)).sort().join(','));
fs.renameSync(new URL('sync/a', out), new URL('sync/c', out));
fs.rmSync(new URL('sync/c', out));
try { await readFile(new URL('http://x/y')); } catch (e) { console.log(e.code); }
console.log(fs.readdirSync('.').filter((n) => n.startsWith('file')).length);
fs.readFile(new URL('sync/b', out), 'utf8', (err, data) => {
  console.log(err, data);
  fs.copyFile(new URL('sync/b', out), new URL('sync/d', out), (err) => {
    console.log(err, fs.existsSync(new URL('sync/d', out)));
    fs.mkdir(new URL('cb/', out), (err) => {
      console.log(err, fs.existsSync(new URL('cb/', out)));
      fs.rm(new URL('cb/', out), { recursive: true }, (err) => {
        console.log(err, fs.existsSync(new URL('cb/', out)));
        fs.rmSync(out, { recursive: true });
      });
    });
  });
});
"#).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "hi\n2\nindex.html,src,v.txt,vendor\ns true 1\na,b,src\nERR_INVALID_URL_SCHEME\n0\nnull s\nnull true\nnull true\nnull false\n"
    );
    assert!(!dir.join("file:").exists());
    assert!(!dir.join("dist").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// Invalid argument types for fs/fs.promises/path/url/util/querystring throw Node's ERR_INVALID_ARG_TYPE (code and
/// message) instead of being stringified. The expected text is Node 22 running tests/input_validation/main.ts.
#[test]
fn node_invalid_argument_types_throw_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-node_invalid_argument_types-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, include_str!("input_validation/main.ts")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), include_str!("input_validation/expected.txt"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Wrong-typed arguments to events, os, crypto, url, util, string_decoder and Buffer.byteLength throw Node's
/// ERR_INVALID_ARG_TYPE / ERR_OUT_OF_RANGE (code and message). The expected text is Node 22 running
/// tests/input_validation_modules/main.ts.
#[test]
fn node_module_argument_types_throw_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-node_module_argument_types-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, include_str!("input_validation_modules/main.ts")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), include_str!("input_validation_modules/expected.txt"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Awaited FileHandle methods inside nested async arrows (try/catch/finally, rethrow, union returns,
/// `(await x).m()` receivers) settle, reject and segfault-free like Node 22 (tests/fsp_filehandle_async/main.ts).
#[test]
fn fsp_filehandle_async_arrows_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-fsp_filehandle_async-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, include_str!("fsp_filehandle_async/main.ts")).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), include_str!("fsp_filehandle_async/expected.txt"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A top-level `await` of a Promise nothing can settle ends the program like Node: the warning on stderr and exit
/// code 13, with the output so far kept (and nothing after the await run).
#[test]
fn unsettled_top_level_await_exits_13_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-unsettled-tla-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        "console.log(\"before\");\nawait new Promise<void>(() => {});\nconsole.log(\"after\");\n",
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert_eq!(result.status.code(), Some(13));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before\n");
    assert!(String::from_utf8_lossy(&result.stderr).contains("Detected unsettled top-level await"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn node_crypto_md5_sha3_hash_and_subtle_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-node_crypto_md5_sha3_hash_and_subtle_match_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as crypto from "node:crypto";
import { createHash } from "node:crypto";
function main(): void {
  console.log(createHash("md5").update("a").digest("hex"));
  console.log(crypto.createHash("sha3-256").update("x").digest("hex"));
  console.log(crypto.createHash("sha3-512").update("abc").digest("base64"));
  console.log(crypto.createHmac("md5", Buffer.from("k")).update("a").update("b").digest("base64"));
  console.log(crypto.createHmac("sha3-256", "key").update("hello").digest("hex"));
  console.log(crypto.hash("sha1", "abc"));
  console.log(crypto.hash("sha3-224", "abc", "base64"));
  console.log(typeof crypto.webcrypto.subtle, typeof crypto.subtle);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "0cc175b9c0f1b6a831c399e269772661\n741efa311f97686956946758e0d95f70f11ff2da4f2feb7c54314f44134ac49f\nt1GFCxpXFopWk82SS2sJbgj2IYJ0RPcNiE9dAkDScS4Q4RbpGSrzyRp+xXZH45NAVzQLTPQI1aVlkvgnTuxT8A==\nPAkBUEetz4Opb1/fp1/eWQ==\na59b86b015726e63cb275f18729321e3b59068796945c7c99ddb7438b7539854\na9993e364706816aba3e25717850c26c9cd0d89d\n5kKCTD+M8krQkjTufTx2b8mjpRaNDJStc7Rv3w==\nobject object\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn text_decoder_decodes_utf16le_and_latin1() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-text_decoder_decodes_utf16le_and_latin1-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  console.log(new TextDecoder("utf-16le").decode(new Uint8Array([104, 0, 105, 0])));
  console.log(new TextDecoder("utf-16le").decode(new Uint8Array([0x3d, 0xd8, 0x00, 0xde, 0x41, 0])));
  console.log(new TextDecoder("latin1").decode(new Uint8Array([233, 65, 0x80])));
  console.log(new TextDecoder("latin1").encoding, new TextDecoder("utf-16").encoding);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "hi\n😀A\néA€\nwindows-1252 utf-16le\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn process_hrtime_bigint_ids_release_and_self_kill_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-process_hrtime_bigint_ids_release_and_self_kill_match_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const b = process.hrtime.bigint();
  console.log(typeof b, b > 0n, process.hrtime.bigint() >= b);
  console.log(typeof process.uptime(), typeof process.memoryUsage.rss(), typeof process.getuid(), typeof process.getgid(), typeof process.umask());
  console.log(process.release.name, process.kill(process.pid, 0));
  process.on("SIGUSR2", () => { console.log("got sig"); });
  process.kill(process.pid, "SIGUSR2");
  setTimeout(() => console.log("end"), 20);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "bigint true true\nnumber number number number number\nnode true\ngot sig\nend\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

// A thrown error inside an async host callback no longer aborts the process at exit (a lease held
// in a thread-local dropped after the pin table it needs), `(await readdir()).sort()` as a tail
// `return await` keeps its async frame, and a `Promise<Buffer>` callback result is a Buffer, not
// the byte view read as `f64` slots. Expected output from node 22.
#[test]
fn async_callbacks_nested_await_thrown_error_and_buffer_result() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-async_callbacks_nested_await-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fsp from "node:fs/promises";
import * as path from "node:path";
const Q: any[] = [];
function show(v: any): string {
  if (Array.isArray(v)) { return "array"; }
  if (Buffer.isBuffer(v)) { return "Buffer " + v.length + " " + v.toString("hex"); }
  return String(v);
}
async function main(): Promise<void> {
  Q.push(async (d: any) => { return path.join(d, "b"); });
  Q.push(async (d: string) => { return await (await fsp.readdir(d)).sort(); });
  Q.push(async (d: string) => { return Buffer.from("hello"); });
  Q.push(async (d: string) => { return Buffer.alloc(3); });
  const join: any = Q[0];
  try { await join(5); } catch (e: any) { console.log(e.code); }
  const readdir: any = Q[1];
  console.log(String(await readdir("/proc/self")).length > 0);
  const hello: any = Q[2];
  const zeros: any = Q[3];
  console.log(show(await hello("x")), show(await zeros("x")));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "ERR_INVALID_ARG_TYPE\ntrue\nBuffer 5 68656c6c6f Buffer 3 000000\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

// `buf.write(str, [offset, [length,]] enc)` and `Buffer.alloc(n, fill, enc)` with a dynamic encoding.
// Expected output from node 22.
#[test]
fn buffer_write_string_and_alloc_fill_encodings() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_write_string-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function code(f: () => any): string { try { return "ok " + f(); } catch (e: any) { return e.code + " " + e.message; } }
const b = Buffer.alloc(8);
console.log(b.write("ab"), b.write("cd", 2), b.write("6566", 4, "hex"), b.write("xyz", 5, 2), b.write("zz", 6, 2, "latin1"), b);
const dyn: string = JSON.parse('"nope"');
console.log(code(() => b.write("a", 9)));
console.log(code(() => b.write("a", -1)));
console.log(code(() => b.write("a", 1.5)));
console.log(code(() => b.write("a", 1, 9)));
console.log(code(() => b.write("a", 1, 2.5)));
console.log(code(() => b.write("a", 8)));
console.log(code(() => b.write("a", dyn)));
console.log(code(() => b.write("a", 0, dyn)));
console.log(code(() => Buffer.alloc(4, "ab", dyn)));
console.log(Buffer.alloc(5, "6162", "hex"));
console.log(code(() => Buffer.from("ab").toString("bogus" as any)));
console.log(code(() => Buffer.from("ab").toString(dyn)));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "2 2 2 2 2 <Buffer 61 62 63 64 65 78 7a 7a>\n\
         ERR_OUT_OF_RANGE The value of \"offset\" is out of range. It must be >= 0 && <= 8. Received 9\n\
         ERR_OUT_OF_RANGE The value of \"offset\" is out of range. It must be >= 0 && <= 8. Received -1\n\
         ERR_OUT_OF_RANGE The value of \"offset\" is out of range. It must be an integer. Received 1.5\n\
         ERR_OUT_OF_RANGE The value of \"length\" is out of range. It must be >= 0 && <= 8. Received 9\n\
         ERR_OUT_OF_RANGE The value of \"length\" is out of range. It must be an integer. Received 2.5\n\
         ok 0\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: nope\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: nope\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: nope\n\
         <Buffer 61 62 61 62 61>\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: bogus\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: nope\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

// `[...anyString]` spreads code points and bad encodings throw Node's codes. Expected output from node 22.
#[test]
fn any_string_spread_and_unknown_encodings() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any_spread_void_await-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from "node:fs";
const s: any = JSON.parse('"héllo"');
console.log([...s].join("|"), [...s].length);
fs.writeFileSync(dir + "/f.txt", "x");
function code(f: () => any): string { try { f(); return "ok"; } catch (e: any) { return e.code + " " + e.message; } }
console.log(code(() => Buffer.from("x", "bogus" as any)));
console.log(code(() => Buffer.from("x", "HEX" as any)));
const dyn: string = JSON.parse('"nope"');
const okEnc: string = JSON.parse('"HEX"');
console.log(code(() => Buffer.from("x", dyn)));
console.log(code(() => Buffer.from("x", okEnc)));
console.log(code(() => Buffer.from("ab").toString(dyn)));
console.log(code(() => Buffer.from("ab").toString(okEnc)));
console.log(code(() => fs.readFileSync(dir + "/f.txt", "bogus" as any)));
console.log(code(() => fs.writeFileSync(dir + "/f.txt", "y", "bogus" as any)));
"#
    .replace("dir +", &format!("{:?} +", dir.display().to_string()));
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "h|é|l|l|o 5\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: bogus\n\
         ok\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: nope\n\
         ok\n\
         ERR_UNKNOWN_ENCODING Unknown encoding: nope\n\
         ok\n\
         ERR_INVALID_ARG_VALUE The argument 'encoding' is invalid encoding. Received 'bogus'\n\
         ERR_INVALID_ARG_VALUE The argument 'encoding' is invalid encoding. Received 'bogus'\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Top-level `await` must wait for timers, fs promises and rejections before running later
/// statements. Expected output from node 22.
#[test]
fn top_level_await_waits_for_timers_and_fs() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-top_level_await-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as fs from "node:fs";
import * as fsp from "node:fs/promises";
console.log("start");
setTimeout(() => console.log("timer 5"), 5);
Promise.resolve().then(() => console.log("micro"));
await new Promise<void>((r) => setTimeout(r, 10));
console.log("after sleep");
const v = await new Promise<number>((r) => setTimeout(() => r(42), 5));
console.log("value", v);
fs.writeFileSync("FILE", "hi");
const text = await fsp.readFile("FILE", "utf8");
console.log("read", text);
try {
  await new Promise<void>((_, rej) => setTimeout(() => rej(new Error("boom")), 5));
} catch (e: any) {
  console.log("caught", e.message);
}
console.log("end");
"#
    .replace("FILE", &dir.join("f.txt").display().to_string());
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{:?} out={} err={}", result.status, String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "start\nmicro\ntimer 5\nafter sleep\nvalue 42\nread hi\ncaught boom\nend\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// An unhandled rejection ends the program with exit 1 and the error on stderr even while a timer is pending.
#[test]
fn unhandled_rejection_exits_1_without_waiting_for_timers() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-unhandled-await-timer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        "async function f(): Promise<void> { throw new Error(\"x\"); }\nasync function main(): Promise<void> {\n  f();\n  await new Promise<void>((r) => setTimeout(r, 10));\n  console.log(\"after\");\n}\n",
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let mut child = Command::new(&output).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > std::time::Duration::from_secs(20) {
            child.kill().unwrap();
            panic!("program kept running after an unhandled rejection");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_integer_typed_arrays_convert_and_bound_check_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_integer_typed_arrays-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new Int32Array(4);
  a[0] = 2147483648; a[1] = -1.9; a[2] = 4294967297; a[3] = NaN;
  console.log(a[0], a[1], a[2], a[3], a[4], a[-1], a.length);
  const b = new Uint32Array(3);
  b[0] = -1; b[1] = 4294967296 + 5; b[2] = 1e20;
  console.log(b[0], b[1], b[2], b.length);
  const c = new Int8Array(3);
  c[0] = 200; c[1] = -129; c[2] = 127.9;
  console.log(c[0], c[1], c[2]);
  const d = new Uint8ClampedArray(5);
  d[0] = 300; d[1] = -5; d[2] = 1.5; d[3] = 2.5; d[4] = NaN;
  console.log(d[0], d[1], d[2], d[3], d[4]);
  const e = new Int16Array(2);
  e[0] = 40000; e[1] = -40000;
  const f = new Uint16Array(2);
  f[0] = 70000; f[1] = -1;
  console.log(e[0], e[1], f[0], f[1]);
  let sum = 0;
  const g = new Int32Array(1000);
  for (let i = 0; i < g.length; i++) g[i] = i * 3000000;
  for (let i = 0; i < g.length; i++) sum += g[i];
  console.log(sum);
  const h = new Int32Array(0);
  console.log(h.length, h[0]);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "-2147483648 -1 1 0 undefined undefined 4\n4294967295 5 1661992960 3\n-56 127 127\n255 0 2 2 0\n-25536 25536 4464 65535\n278729287936\n0 undefined\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_views_share_an_array_buffer_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_views-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const ab = new ArrayBuffer(16);
  const a = new Int32Array(ab);
  const b = new Int16Array(ab, 4, 4);
  const c = new Uint8ClampedArray(ab, 8);
  a[0] = -2; a[1] = 0x12345678; a[2] = 1000;
  console.log(a.length, a.byteLength, a.byteOffset, b.length, b.byteLength, b.byteOffset, c.length, c.byteLength, c.byteOffset);
  console.log(b[0], b[1], b[2], b[3], b[4]);
  b[0] = 70000;
  console.log(a[1], c[0], c[1]);
  console.log(a.buffer === ab, a.buffer.byteLength);
  const d = new Uint16Array(ab, 2);
  console.log(d.length, d[0], d[1]);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "4 16 0 4 8 4 8 8 8\n22136 4660 1000 0 undefined\n305402224 232 3\ntrue 16\n7 65535 4464\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_methods_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_methods-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const u = new Int32Array(4);
  const a = new Int16Array(6);
  a.fill(-3);
  console.log(a[0], a[5], a.length);
  a.fill(7, 1, 3);
  console.log(a[0], a[1], a[2], a[3]);
  const s = a.subarray(1, 4);
  s[0] = 100;
  console.log(s.length, s[0], a[1], s.byteOffset, s.byteLength);
  const c = a.slice(-3);
  c[0] = 5;
  console.log(c.length, c[0], a[3]);
  a.set([1, 2, 70000], 2);
  console.log(a[2], a[3], a[4]);
  u.set([a[0], a[1], a[2]]);
  console.log(u[0], u[1], u[2], u[3]);
  const w = new Uint32Array(5);
  w[0] = 9; w[1] = 3; w[2] = 100; w[3] = 1; w[4] = 20;
  w.sort();
  console.log(w[0], w[1], w[2], w[3], w[4]);
  w.reverse();
  console.log(w[0], w[4]);
  const m = w.map((x: number) => x * 2);
  console.log(m.length, m[0], m[4]);
  console.log(w.join("-"), w.at(-1));
  let t = 0;
  w.forEach((x: number) => { t += x; });
  console.log(t, w.reduce((p: number, x: number) => p + x, 0));
  try { a.set([1, 2, 3, 4, 5, 6, 7], 0); } catch (e) { console.log((e as Error).name, (e as Error).message); }
  try { new Int32Array(new ArrayBuffer(8), 2); } catch (e) { console.log((e as Error).name, (e as Error).message); }
  try { new Int32Array(new ArrayBuffer(8), 0, 3); } catch (e) { console.log((e as Error).name, (e as Error).message); }
  try { new Int32Array(new ArrayBuffer(7)); } catch (e) { console.log((e as Error).name, (e as Error).message); }
  try { new Int32Array(new ArrayBuffer(8), 12); } catch (e) { console.log((e as Error).name, (e as Error).message); }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "-3 -3 6\n-3 7 7 -3\n3 100 100 2 6\n3 5 -3\n1 2 4464\n-3 100 1 0\n1 3 9 20 100\n100 1\n5 200 2\n100-20-9-3-1 1\n133 133\nRangeError offset is out of bounds\nRangeError start offset of Int32Array should be a multiple of 4\nRangeError Invalid typed array length: 3\nRangeError byte length of Int32Array should be a multiple of 4\nRangeError Start offset 12 is outside the bounds of the buffer\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_iteration_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_iteration-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new Uint16Array(5);
  for (let i = 0; i < a.length; i++) a[i] = i * 20000;
  let t = 0;
  for (const x of a) t += x;
  console.log(t);
  const b = new Int8Array(3);
  b[0] = 200; b[1] = 5; b[2] = -7;
  for (const x of b) console.log(x);
  const s = b.slice(1);
  for (const x of s) console.log(x * 2);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "134464\n-56\n5\n-7\n10\n-14\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_from_and_of_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_from_and_of-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = Int32Array.from([1, -2, 3.9, 4294967297]);
  console.log(a.length, a[0], a[1], a[2], a[3]);
  const b = Uint8ClampedArray.of(300, -5, 2.5, 3.5);
  console.log(b.length, b[0], b[1], b[2], b[3]);
  let t = 0;
  for (const x of a) t += x;
  console.log(t, a.join(","));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "4 1 -2 3 1\n4 255 0 2 4\n3 1,-2,3,1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_float_typed_arrays_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_float_typed_arrays-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new Float32Array(4);
  a[0] = 1.1; a[1] = -0; a[2] = 16777217; a[3] = NaN;
  console.log(a[0], 1 / a[1], a[2], a[3], a[4], a.length, a.byteLength);
  const b = new Float64Array(3);
  b[0] = Math.PI; b[1] = Infinity; b[2] = -2.5e-300;
  console.log(b[0], b[1], b[2], b.byteLength);
  const c = Float64Array.from([3, NaN, -1, 0.5, -0, 0]);
  c.sort();
  console.log(c.join(","), 1 / c[0], 1 / c[1]);
  const d = Float32Array.of(1.5, 2.25, 1e40);
  const d2 = d.map((x: number) => x * 2);
  console.log(d.join(","), d2.join(","));
  const ab = new ArrayBuffer(16);
  const f = new Float64Array(ab);
  const i = new Int32Array(ab);
  f[0] = 1;
  console.log(i[0], i[1], f.length);
  const s = c.subarray(1, 4);
  console.log(s.length, s[0], s.byteOffset);
  let t = 0;
  for (const x of c) t += x;
  console.log(t);
  const e = new Float32Array(2);
  e.fill(0.1);
  console.log(e[0], e[1], e.slice(1).length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "1.100000023841858 -Infinity 16777216 NaN undefined 4 16\n3.141592653589793 Infinity -2.5e-300 24\n-1,0,0,0.5,3,NaN -1 -Infinity\n1.5,2.25,Infinity 3,4.5,Infinity\n0 1072693248 2\n3 -0 8\nNaN\n0.10000000149011612 0.10000000149011612 1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_views_track_a_resizable_buffer_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_resizable-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const rab = new ArrayBuffer(8, { maxByteLength: 24 });
  const a = new Int32Array(rab);
  const b = new Int32Array(rab, 4, 1);
  const c = new Uint16Array(rab, 2);
  console.log(a.length, b.length, c.length, a.byteLength);
  rab.resize(16);
  a[3] = 77;
  console.log(a.length, b.length, c.length, a.byteLength, a[3]);
  rab.resize(5);
  console.log(a.length, b.length, c.length, a.byteLength, b.byteOffset);
  rab.resize(23);
  console.log(a.length, b.length, c.length, a[4]);
  const s = a.subarray(1);
  rab.resize(24);
  console.log(a.length, s.length, c.length);
  const odd = new ArrayBuffer(7, { maxByteLength: 16 });
  const o = new Int32Array(odd);
  console.log(o.length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "2 1 3 8\n4 1 7 16 77\n1 0 1 4 0\n5 1 10 0\n6 5 11\n1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_bigint_typed_arrays_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_bigint_typed_arrays-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new BigInt64Array(3);
  const u = new BigUint64Array(2);
  a[0] = 5n; a[1] = -9223372036854775808n; a[2] = 9223372036854775808n;
  u[0] = 18446744073709551615n; u[1] = -1n;
  console.log(a[0], a[1], a[2], a[3], a.length, a.byteLength);
  console.log(u[0], u[1], u.byteLength);
  let t = 0n;
  for (let i = 0; i < a.length; i++) t += a[i] % 7n;
  console.log(t);
  a[0] += 10n;
  console.log(a[0] + 1n, a[0] * 2n);
  const ab = new ArrayBuffer(16);
  const big = new BigInt64Array(ab);
  const small = new Int32Array(ab);
  big[1] = 4294967297n;
  console.log(small[2], small[3], big.length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "5n -9223372036854775808n -9223372036854775808n undefined 3 24\n18446744073709551615n 18446744073709551615n 16\n3n\n16n 30n\n1 1 2\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_float16_typed_arrays_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_float16_typed_arrays-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new Float16Array(8);
  a[0] = 1.5; a[1] = 65504; a[2] = 65519.99; a[3] = 65520; a[4] = 1e-8; a[5] = 5.960464477539063e-8; a[6] = 0.1; a[7] = -0;
  console.log(a[0], a[1], a[2], a[3], a[4], a[5], a[6], 1 / a[7], a.length, a.byteLength);
  const b = Float16Array.from([2049, 2051, 0.30000001192092896, NaN, -Infinity, 6.103515625e-5, 6.097555160522461e-5]);
  console.log(b.join(","));
  const c = new Float16Array(new ArrayBuffer(8), 2, 2);
  c[1] = 3.140625;
  console.log(c.byteOffset, c.length, c[1]);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 with --js-float16array running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "1.5 65504 65504 Infinity 0 5.960464477539063e-8 0.0999755859375 -Infinity 8 16\n2048,2052,0.300048828125,NaN,-Infinity,0.00006103515625,0.00006097555160522461\n2 2 3.140625\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_shared_array_buffer_and_atomics_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_sab_atomics-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const sab = new SharedArrayBuffer(16);
  const ia = new Int32Array(sab);
  const u8 = new Int8Array(sab, 8, 4);
  console.log(sab.byteLength, ia.length, u8.length);
  console.log(Atomics.add(ia, 0, 5), Atomics.add(ia, 0, 7), Atomics.load(ia, 0));
  console.log(Atomics.sub(ia, 0, 2), Atomics.and(ia, 0, 6), Atomics.or(ia, 0, 9), Atomics.xor(ia, 0, 3), ia[0]);
  console.log(Atomics.exchange(ia, 1, -4), Atomics.compareExchange(ia, 1, -4, 100), Atomics.compareExchange(ia, 1, 1, 7), Atomics.load(ia, 1));
  console.log(Atomics.store(ia, 2, 3.9), Atomics.store(ia, 3, 4294967297), ia[2], ia[3]);
  console.log(Atomics.add(u8, 0, 130), Atomics.load(u8, 0), Atomics.add(u8, 0, 1));
  ia[2] = 1000;
  console.log(Atomics.load(ia, 2));
  try { Atomics.load(ia, 4); } catch (e) { console.log((e as Error).name, (e as Error).message); }
  try { Atomics.add(ia, -1, 1); } catch (e) { console.log((e as Error).name, (e as Error).message); }
  const plain = new Uint16Array(2);
  console.log(Atomics.add(plain, 1, 70000), plain[1]);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "16 4 4\n0 5 12\n12 10 2 11 8\n0 -4 100 100\n3 4294967297 3 1\n3 -123 -123\n1000\nRangeError Invalid atomic access index\nRangeError Invalid atomic access index\n0 4464\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_shared_array_buffer_grow_slice_and_inspect_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_sab_grow-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const sab = new SharedArrayBuffer(8);
  const i32 = new Int32Array(sab);
  Atomics.add(i32, 0, 5);
  console.log(sab, i32);
  console.log(sab instanceof SharedArrayBuffer, sab instanceof ArrayBuffer);
  const ab = new ArrayBuffer(4);
  console.log(ab instanceof SharedArrayBuffer, ab instanceof ArrayBuffer, ab);
  const g = new SharedArrayBuffer(2, { maxByteLength: 8 });
  console.log(g.growable, g.maxByteLength, g.byteLength);
  g.grow(6);
  console.log(g.byteLength);
  try { g.grow(3); } catch (e) { console.log((e as Error).name); }
  try { g.grow(9); } catch (e) { console.log((e as Error).name); }
  const f = new SharedArrayBuffer(4);
  console.log(f.growable, f.maxByteLength);
  try { f.grow(5); } catch (e) { console.log((e as Error).name); }
  const t = new Uint8Array(g);
  console.log(t.length);
  g.grow(8);
  console.log(t.length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "SharedArrayBuffer {\n  [Uint8Contents]: <05 00 00 00 00 00 00 00>,\n  [byteLength]: 8\n} Int32Array(2) [ 5, 0 ]\ntrue false\nfalse true ArrayBuffer { [Uint8Contents]: <00 00 00 00>, [byteLength]: 4 }\ntrue 8 2\n6\nRangeError\nRangeError\nfalse 4\nTypeError\n6\n8\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_bigint_typed_array_methods_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_bigint_typed_array_methods_match_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = BigInt64Array.from([5n, -3n, 9223372036854775807n, 0n]);
  const b = BigInt64Array.of(1n, 2n, 3n);
  console.log(a.length, a.join(","), b.join(","));
  a.sort();
  console.log(a.join(","));
  a.reverse();
  console.log(a[0], a[3]);
  let t = 0n;
  for (const x of b) t += x * 2n;
  console.log(t);
  const m = b.map((x: bigint) => x * 3n);
  console.log(m.join(","), m.length);
  a.fill(7n, 1, 3);
  console.log(a.join(","));
  const s = a.slice(1, 3);
  const q = a.subarray(2);
  q[0] = 42n;
  console.log(s.join(","), q.join(","), a[2]);
  b.set([10n, 20n], 1);
  console.log(b.join(","), b.reduce((p: bigint, x: bigint) => p + x, 0n));
  const u = new BigUint64Array(2);
  u[0] = 18446744073709551615n;
  u.sort();
  console.log(u.join(","));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "4 5,-3,9223372036854775807,0 1,2,3\n-3,0,5,9223372036854775807\n9223372036854775807n -3n\n12n\n3,6,9 3\n9223372036854775807,7,7,-3\n7,7 42,-3 42n\n1,10,20 31n\n0,18446744073709551615\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_bigint_atomics_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_bigint_atomics_match_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const sab = new SharedArrayBuffer(32);
  const a = new BigInt64Array(sab);
  console.log(Atomics.add(a, 0, 5n), Atomics.add(a, 0, 7n), Atomics.load(a, 0));
  console.log(Atomics.sub(a, 0, 2n), Atomics.and(a, 0, 6n), Atomics.or(a, 0, 9n), Atomics.xor(a, 0, 3n), a[0]);
  console.log(Atomics.exchange(a, 1, -4n), Atomics.compareExchange(a, 1, -4n, 100n), Atomics.compareExchange(a, 1, 1n, 7n), Atomics.load(a, 1));
  console.log(Atomics.store(a, 2, 9223372036854775807n), a[2], Atomics.add(a, 2, 1n), a[2]);
  const u = new BigUint64Array(2);
  console.log(Atomics.store(u, 0, 18446744073709551615n), Atomics.add(u, 0, 2n), u[0]);
  try { Atomics.load(a, 4); } catch (e) { console.log((e as Error).name, (e as Error).message); }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "0n 5n 12n\n12n 10n 2n 11n 8n\n0n -4n 100n 100n\n9223372036854775807n 9223372036854775807n 9223372036854775807n -9223372036854775808n\n18446744073709551615n 18446744073709551615n 1n\nRangeError Invalid atomic access index\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_arrays_escape_to_user_code_without_a_copy() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_arrays_escape_to_user_code_without_a_copy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function fill(a: any, v: number): void {
  for (let i = 0; i < a.length; i++) a[i] = v + i;
}
function total(a: any): number {
  let s = 0;
  for (let i = 0; i < a.length; i++) s += a[i];
  return s;
}
function main(): void {
  const a = new Int32Array(6);
  fill(a, 10);
  console.log(a[0], a[5], total(a), a.length);
  a[1] = 100;
  console.log(total(a));
  const f = new Float64Array(3);
  fill(f, 0.5);
  console.log(f[2], total(f));
  const b = new BigInt64Array(2);
  b[0] = 5n;
  const h = (x: any) => x[0];
  console.log(h(b));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "10 15 75 6\n164\n2.5 4.5\n5n\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_written_by_user_code_stays_native() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_written_by_user_code_stays_native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function touch(a: any): void { a[0] = 7; a[1] = 9; }
function main(): void {
  const n = 1000000;
  const a = new Int32Array(n);
  touch(a);
  for (let i = 2; i < n; i++) a[i] = i;
  let s = 0;
  for (let r = 0; r < 5; r++) for (let i = 0; i < n; i++) s += a[i];
  console.log(s, a[0], a[1]);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "2499997500075 7 9\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_parameters_stay_native() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_parameters_stay_native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function sum(a: Int32Array): number {
  let s = 0;
  for (let i = 0; i < a.length; i++) s += a[i];
  return s;
}
function bump(a: Float64Array, by: number): void {
  for (let i = 0; i < a.length; i++) a[i] += by;
}
function fillBig(a: BigInt64Array): bigint {
  a.fill(3n);
  return a[0] + a[a.length - 1];
}
function main(): void {
  const n = 2000000;
  const a = new Int32Array(n);
  for (let i = 0; i < n; i++) a[i] = i % 7;
  console.log(sum(a), sum(a));
  const f = new Float64Array(4);
  bump(f, 0.5); bump(f, 1);
  console.log(f[0], f[3]);
  const b = new BigInt64Array(3);
  console.log(fillBig(b), b[1]);
  const raw = new Int32Array(3);
  raw[2] = 9;
  const slice = raw.subarray(1);
  console.log(sum(slice), sum(raw));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "5999995 5999995\n1.5 1.5\n6n 3n\n9 9\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_arrays_print_and_spread_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_arrays_print_and_spread_like_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new Int32Array(5);
  for (let i = 0; i < 5; i++) a[i] = i * i - 3;
  console.log(a);
  console.log("typed", a, a.length);
  const f = new Float32Array(3);
  f[0] = 1.5; f[2] = -2;
  console.log(f, [...f, 9]);
  const b = new BigInt64Array(2);
  b[1] = -7n;
  console.log(b);
  const u = new Uint8ClampedArray(2);
  u[0] = 300;
  console.error(u);
  const sp = [...a];
  console.log(sp, Math.max(...sp));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected stdout produced by Node 22 running the same program (the console.error line goes to stderr).
    assert_eq!(String::from_utf8_lossy(&result.stdout), "Int32Array(5) [ -3, -2, 1, 6, 13 ]\ntyped Int32Array(5) [ -3, -2, 1, 6, 13 ] 5\nFloat32Array(3) [ 1.5, 0, -2 ] [ 1.5, 0, -2, 9 ]\nBigInt64Array(2) [ 0n, -7n ]\n[ -3, -2, 1, 6, 13 ] 13\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_arrays_stringify_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_arrays_stringify_like_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const a = new Int32Array(3);
  a[0] = 5; a[2] = -7;
  console.log(JSON.stringify(a));
  const f = new Float64Array(3);
  f[0] = 1.5; f[1] = NaN; f[2] = 1e21;
  console.log(JSON.stringify(f));
  const e = new Uint8ClampedArray(0);
  console.log(JSON.stringify(e), JSON.stringify(a).length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "{\"0\":5,\"1\":0,\"2\":-7}\n{\"0\":1.5,\"1\":null,\"2\":1e+21}\n{} 20\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn thawjs_typed_arrays_keep_kind_across_the_boundary() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-thawjs_typed_arrays_keep_kind-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const C: any = Float64Array;
  const t: any = new C(3);
  t[0] = 1.5; t[2] = -4;
  console.log(t.length, t[0], t[1], t[2], t.byteLength);
  t[1] = 7;
  console.log(t);
  const I: any = Int16Array;
  const u: any = new I(2);
  u[0] = 70000; u[1] = -1;
  console.log(u[0], u[1], u.length, u.byteLength);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "3 1.5 0 -4 24\nFloat64Array(3) [ 1.5, 7, -4 ]\n4464 -1 2 4\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_typed_array_statics_search_and_instanceof_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_typed_array_statics_search-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const f = new Float64Array([3, 1, 2, 1]);
  console.log(f.indexOf(1), f.lastIndexOf(1), f.includes(2), f.includes(9));
  console.log([...f.entries()], [...f.keys()], [...f.values()]);
  console.log(f.toString(), String(f), f.join("-"));
  console.log(Array.from(f), Array.from(f, (x) => x * 2));
  console.log(Object.keys(f), Object.entries(f));
  const a = new Int32Array(3);
  a.set(new Int32Array([1, 2]), 1);
  console.log(a);
  const b = new Float64Array([1.5, 2.5, 3.5]);
  a.set(b);
  console.log(a);
  console.log(Float64Array.from([1, 2, 3], (x) => x + 1), Int32Array.of(4, 5, 6));
  console.log(Int32Array.from({ length: 3 }, (_, i) => i * i));
  const i32 = new Int32Array([5, 6, 7]);
  const o: any = { a: i32 };
  console.log(o.a instanceof Int32Array, o.a instanceof Float64Array, o.a.length, o.a[1]);
  const t = Int16Array.from([1, 2, 3], (x) => x * 2);
  console.log(t, t instanceof Int16Array);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "1 3 true false\n[ [ 0, 3 ], [ 1, 1 ], [ 2, 2 ], [ 3, 1 ] ] [ 0, 1, 2, 3 ] [ 3, 1, 2, 1 ]\n3,1,2,1 3,1,2,1 3-1-2-1\n[ 3, 1, 2, 1 ] [ 6, 2, 4, 2 ]\n[ '0', '1', '2', '3' ] [ [ '0', 3 ], [ '1', 1 ], [ '2', 2 ], [ '3', 1 ] ]\nInt32Array(3) [ 0, 1, 2 ]\nInt32Array(3) [ 1, 2, 3 ]\nFloat64Array(3) [ 2, 3, 4 ] Int32Array(3) [ 4, 5, 6 ]\nInt32Array(3) [ 0, 1, 4 ]\ntrue false 3 6\nInt16Array(3) [ 2, 4, 6 ] true\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn structured_clone_copies_thawjs_typed_arrays_and_from_takes_iterables() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-structured_clone_copies_typed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const C: any = Float64Array;
  const live: any = new C([3, 1, 2]);
  const copy = structuredClone(live);
  copy[0] = 99;
  console.log(live[0], copy[0], copy.length, copy instanceof Float64Array, copy);
  const big: any = new BigInt64Array(2);
  big[1] = -5n;
  const bigCopy = structuredClone(big);
  console.log(bigCopy, bigCopy[1]);
  console.log(Float64Array.from("123"), Int8Array.from(new Set([1, 2, 3])));
  console.log(Uint16Array.from("45", (x) => Number(x) * 2));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "3 99 3 true Float64Array(3) [ 99, 1, 2 ]\nBigInt64Array(2) [ 0n, -5n ] -5n\nFloat64Array(3) [ 1, 2, 3 ] Int8Array(3) [ 1, 2, 3 ]\nUint16Array(2) [ 8, 10 ]\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn patched_node_fs_member_reads_see_the_current_function_but_direct_calls_stay_live() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-patched_fs_member_reads-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import fs from "fs";
let opens = 0;
const orig = fs.openSync; // alias
fs._closeSync = fs.closeSync; // assignment right-hand side
function keep(f: any): any { return f; }
const viaArgument = keep(fs.fstatSync); // argument
function patchedOpen(): number {
  opens++;
  return orig.apply(fs, arguments);
}
function patchedClose(fd: number): void {
  opens--;
  fs._closeSync(fd);
}
fs.openSync = patchedOpen;
fs.closeSync = patchedClose;
function main(): void {
  console.log(orig === fs.openSync, typeof viaArgument);
  const fd = fs.openSync("/etc/hostname", "r");
  console.log(opens, typeof fd);
  fs.closeSync(fd);
  console.log(opens);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "false function\n1 number\n0\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn http_server_called_without_new_is_create_server_and_sees_client_aborts() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_server_without_new-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import http from "http";
function main(): void {
  const server: any = http.Server((req: any, res: any) => {
    res.writeHead(200);
    res.write("working");
    req.on("aborted", () => { console.log("server aborted"); server.close(); });
  });
  server.listen(0, () => {
    const request: any = http.get({ port: server.address().port }, (res: any) => {
      res.resume();
      console.log("client response");
      request.abort();
    });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "client response\nserver aborted\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_response_write_and_end_run_their_callbacks() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_response_callbacks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
function main(): void {
  let served = 0;
  const server: any = http.createServer((req: any, res: any) => {
    served++;
    if (served === 1) {
      res.write("a", () => console.log("write cb"));
      res.write("b", "utf8", () => console.log("write(enc) cb"));
      res.end("c", () => console.log("end cb"));
    } else {
      res.end(() => { console.log("end(cb) cb"); server.close(); });
    }
  });
  server.listen(0, () => {
    const port = server.address().port;
    http.get({ port }, (res: any) => {
      res.resume();
      res.on("end", () => { console.log("client 1"); http.get({ port }, (r: any) => { r.resume(); }); });
    });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "write cb\nwrite(enc) cb\nend cb\nclient 1\nend(cb) cb\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_request_error_listener_sees_the_aborted_connection_reset() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_request_error-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
function main(): void {
  const server: any = http.createServer((req: any, res: any) => {
    req.on("aborted", () => console.log("server: aborted"));
    req.on("error", (err: any) => { console.log("server: error", err.code, err.message); server.close(); });
    res.write("hello");
  });
  server.listen(0, () => {
    const req: any = http.get({ port: server.address().port }, (res: any) => { req.abort(); });
    req.on("error", () => {});
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "server: aborted\nserver: error ECONNRESET aborted\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn jsvalue_number_fast_paths_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-jsvalue_number_fast-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `show(x)` hands each array to a live value, so `+x[i]`, `x[i] = n` and `+x.length` run on JsValue handles.
    let source = r#"function show(x: any): void { console.log(x.length); }
function main(): void {
  const f = new Float64Array(4);
  f[0] = NaN; f[1] = -0; f[2] = Infinity; f[3] = 1.5;
  const u8 = new Uint8Array(3);
  u8[0] = 300; u8[1] = -1; u8[2] = 7;
  const c = new Uint8ClampedArray(2);
  c[0] = 300; c[1] = -5;
  show(f); show(u8); show(c);
  console.log(+f[0], 1 / +f[1], +f[2], +f[3], +f[9]);
  console.log(+u8[0], +u8[1], +u8[2], +u8.length, +c[0], +c[1]);
  u8[5] = 9;
  console.log(+u8[5], +u8.length);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "4\n3\n2\nNaN -Infinity Infinity 1.5 NaN\n44 255 7 3 255 0\nNaN 3\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn buffer_from_a_live_array_buffer_shares_its_memory_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_from_live_ab-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `show(x)` hands the buffers to a live value, so `Buffer.from(sab)` reads an engine-owned store.
    let source = r#"function show(x: any): void { console.log(x.byteLength); }
function main(): void {
  const sab = new SharedArrayBuffer(8);
  const v = new Uint16Array(sab);
  v[0] = 5000;
  const ab = new ArrayBuffer(4);
  const w = new Uint8Array(ab);
  show(sab);
  show(ab);
  const b1 = Buffer.from(sab);
  const b2 = Buffer.from(ab);
  v[1] = 6000;
  w[1] = 9;
  console.log(b1.length, b1[2], b1[3], b2.length, b2[1], b1 instanceof Buffer, w instanceof Buffer, Buffer.byteLength(sab));
  b2[2] = 7;
  console.log(w[2]);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "8\n4\n8 112 23 4 9 true false 8\n7\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_buffer_errors_keep_name_message_and_code_inside_a_js_callback() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_error_in_js_callback-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `assert.throws` is thaw-js code calling the native arrows: the thrown native error must arrive intact.
    let source = r#"import assert from "assert";
function main(): void {
  const a = Buffer.from([1, 2, 3]);
  assert.throws(() => a.readUInt8(10), {
    code: "ERR_OUT_OF_RANGE",
    name: "RangeError",
    message: 'The value of "offset" is out of range. It must be >= 0 and <= 2. Received 10',
  });
  assert.throws(() => a.writeUInt8(300, 0), { code: "ERR_OUT_OF_RANGE", name: "RangeError" });
  console.log("ok");
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Same program under Node 22 prints the same line.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ok\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn buffer_compare_matches_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_compare-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function show(e: unknown): void { console.log((e as { code: string }).code, (e as Error).message); }
function main(): void {
  const a = Buffer.from([1, 2, 3, 4]);
  const b = Buffer.from([1, 2, 4]);
  const c = Buffer.from([1, 2, 3, 4]);
  console.log(a.compare(b), b.compare(a), a.compare(c), Buffer.compare(a, b), Buffer.compare(c, a));
  console.log(a.compare(b, 0, 2, 0, 2), a.compare(b, 2, 3, 2, 3), a.compare(b, 1, 1, 0, 2), a.compare(b, 0, 3, 3, 3), a.compare(b, 0, 3, 2, 2));
  console.log(a.compare(b, 0, 3, 0, 3), a.compare(b, 4), a.compare(b, 0, 3, 4, 4), a.compare(new Uint8Array([1, 2, 3, 4])));
  try { a.compare(b, -1); } catch (e) { show(e); }
  try { a.compare(b, 0, 4); } catch (e) { show(e); }
  try { a.compare(b, 0, 3, 5); } catch (e) { show(e); }
  try { a.compare(b, 0, 3, 0, 9); } catch (e) { show(e); }
  try { a.compare(b, 1.5); } catch (e) { show(e); }
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "-1 1 0 -1 0\n0 -1 1 -1 -1\n-1 1 -1 0\nERR_OUT_OF_RANGE The value of \"targetStart\" is out of range. It must be >= 0 && <= 9007199254740991. Received -1\nERR_OUT_OF_RANGE The value of \"targetEnd\" is out of range. It must be >= 0 && <= 3. Received 4\nERR_OUT_OF_RANGE The value of \"sourceEnd\" is out of range. It must be >= 0 && <= 4. Received 9\nERR_OUT_OF_RANGE The value of \"targetStart\" is out of range. It must be an integer. Received 1.5\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_buffer_number_and_static_compare_errors_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_legacy_compare_errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  try { new Buffer(42, "utf8"); } catch (e) { console.log((e as { code?: string }).code, (e as Error).name, (e as Error).message); }
  try { Buffer.compare(Buffer.alloc(1), "abc" as unknown as Buffer); } catch (e) { console.log((e as { code?: string }).code, (e as Error).message); }
  try { Buffer.compare("abc" as unknown as Buffer, Buffer.alloc(1)); } catch (e) { console.log((e as { code?: string }).code, (e as Error).message); }
  console.log(Buffer.compare(Buffer.from("a"), Buffer.from("b")), Buffer.compare(Buffer.alloc(0), Buffer.alloc(1)));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program (its DEP0005 warning goes to stderr).
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ERR_INVALID_ARG_TYPE TypeError The \"string\" argument must be of type string. Received type number (42)\nERR_INVALID_ARG_TYPE The \"buf2\" argument must be an instance of Buffer or Uint8Array. Received type string ('abc')\nERR_INVALID_ARG_TYPE The \"buf1\" argument must be an instance of Buffer or Uint8Array. Received type string ('abc')\n-1 -1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_run_a_program_that_spawns_itself_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_self-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort, workerData } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  console.log("port is null", parentPort === null);
  const worker = new Worker(fileURLToPath(import.meta.url), { workerData: { base: 100 } });
  worker.on("message", (message: { sum: number; label: string }) => {
    console.log("main got", message.sum, message.label);
    worker.postMessage({ stop: true });
  });
  worker.on("exit", (code: number) => {
    console.log("worker exit", code);
  });
  worker.postMessage({ add: [1, 2, 3] });
} else {
  parentPort!.on("message", (message: { add?: number[]; stop?: boolean }) => {
    if (message.stop) {
      parentPort!.close();
      return;
    }
    let sum = (workerData as { base: number }).base;
    const values: number[] = message.add as number[];
    for (let i = 0; i < values.length; i++) sum += values[i];
    parentPort!.postMessage({ sum, label: "from worker" });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "port is null true\nmain got 106 from worker\nworker exit 0\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_alias_wrapper_sees_state_changes_made_in_the_worker_after_it_synced() {
    // The alias wrapper's epoch-based skip of its native re-sync is per thread: a wrapper used inside a worker must
    // observe a seal/freeze applied in that worker after it already read the object.
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_alias_epoch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

class Dog { name: string = 'd'; age: number = 3; }

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("message", (message: string) => {
    console.log(message);
  });
  worker.on("exit", (code: number) => {
    console.log("worker exit", code);
  });
} else {
  const q = new Dog();
  const p: any = q;
  const lines: string[] = [];
  lines.push(Object.keys(p).join(',') + ' ' + Object.isFrozen(p) + ' ' + p.name);
  Object.seal(q);
  lines.push(Object.isSealed(p) + ' ' + Object.isFrozen(p));
  try { delete p.name; lines.push('deleted'); } catch (e) { lines.push('threw'); }
  Object.freeze(q);
  lines.push(Object.isFrozen(p) + ' ' + p.name);
  try { p.age = 9; lines.push('wrote'); } catch (e) { lines.push('threw'); }
  lines.push(String(p.age));
  parentPort!.postMessage(lines.join('\n'));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "name,age false d\ntrue false\nthrew\ntrue d\nthrew\n3\nworker exit 0\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_forward_an_uncaught_error_then_exit_1() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_forward_an_uncaught_error_then_exit_1-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("error", (error: Error) => {
    console.log("error event", error.message);
  });
  worker.on("exit", (code: number) => {
    console.log("exit event", code);
  });
} else {
  parentPort!.postMessage("unused");
  throw new Error("worker failed");
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "error event worker failed\nexit event 1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_unhandled_worker_error_is_reported_and_exits_1() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_unhandled_error-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, r#"import { Worker, isMainThread } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("exit", (code: number) => {
    console.log("exit event", code);
  });
} else {
  throw new Error("worker failed");
}
"#).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    // Node: the worker's error has no 'error' listener, so it is uncaught in the parent: printed, exit code 1.
    assert_eq!(result.status.code(), Some(1), "{}", String::from_utf8_lossy(&result.stdout));
    assert!(String::from_utf8_lossy(&result.stderr).contains("worker failed"), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_terminate_ends_a_waiting_worker_with_exit_1() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_terminate_ends_a_waiting_worker_with_exit_1-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("exit", (code: number) => {
    console.log("exit event", code);
  });
  worker.on("message", (m: string) => {
    console.log("worker says", m);
    worker.terminate().then((code: number) => {
      console.log("terminated", code);
    });
  });
} else {
  parentPort!.on("message", () => {});
  parentPort!.postMessage("ready");
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "worker says ready\nexit event 1\nterminated 1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_structured_clone_messages_keep_dates_maps_sets_and_bigints() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_structured_clone_messages_keep_dates_maps_sets_and_bigints-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("message", (m: any) => {
    console.log(m.d instanceof Date, m.d.getTime(), m.m instanceof Map, m.m.get(1), m.s instanceof Set, m.s.size);
    console.log(m.b, typeof m.b, m.nested[1].x, m.r.source, m.r.flags);
    console.log(m.u === undefined, m.n === null, m.neg0 === 0 && 1 / m.neg0 < 0);
    worker.terminate();
  });
  worker.postMessage({
    d: new Date(86400000),
    m: new Map([[1, "one"]]),
    s: new Set([1, 2, 3]),
    b: 1234567890123n,
    nested: [1, { x: 2 }],
    r: /ab+/gi,
    u: undefined,
    n: null,
    neg0: -0,
  });
} else {
  parentPort!.on("message", (m: any) => {
    parentPort!.postMessage(m);
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true 86400000 true one true 3\n1234567890123n bigint 2 ab+ gi\ntrue true true\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_byte_stores_are_copied_between_threads() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_byte_stores_are_copied_between_threads-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  const u8 = new Uint8Array([1, 2, 3, 4]);
  
  const buf = new ArrayBuffer(4);
  new Uint8Array(buf).set([9, 8, 7, 6]);
  worker.on("message", (m: any) => {
    console.log(m.u8 instanceof Uint8Array, m.u8.length, m.u8[2], m.buf.byteLength);
    u8[0] = 99;
    console.log("sender unchanged", m.u8[0], u8[0]);
    worker.terminate();
  });
  worker.postMessage({ u8, buf });
} else {
  parentPort!.on("message", (m: any) => {
    m.u8[0] = 42;
    parentPort!.postMessage({ u8: m.u8, buf: m.buf });
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true 4 3 4\nsender unchanged 42 99\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_process_exit_ends_only_the_worker() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_process_exit_ends_only_the_worker-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("message", (m: any) => { console.log("worker says", m); });
  worker.on("exit", (code: number) => { console.log("exit event", code); });
} else {
  parentPort!.postMessage("before exit");
  setTimeout(() => { console.log("never printed"); }, 200);
  process.exit(3);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "worker says before exit\nexit event 3\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_unref_lets_the_main_thread_exit() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_unref_lets_the_main_thread_exit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("exit", () => { console.log("exit event"); });
  worker.unref();
  console.log("main done");
} else {
  parentPort!.on("message", () => {});
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "main done\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_worker_threads_resource_limit_reports_err_worker_out_of_memory() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-native_worker_threads_resource_limit_reports_err_worker_out_of_memory-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Worker, isMainThread } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url), { resourceLimits: { maxOldGenerationSizeMb: 16 } });
  worker.on("error", (error: any) => { console.log("error event", error.code, error.message); });
  worker.on("exit", (code: number) => { console.log("exit event", code); });
} else {
  const keep: number[][] = [];
  const grow = (): void => {
    for (let i = 0; i < 100; i++) keep.push(new Array(10000).fill(i));
    setTimeout(grow, 1);
  };
  grow();
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "error event ERR_WORKER_OUT_OF_MEMORY Worker terminated due to reaching memory limit: JS heap out of memory\nexit event 1\n");
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs a compiled test app to completion like `Command::output`, but a hang fails the test with evidence instead of
/// stalling the job: after `APP_TIMEOUT` it prints the wchan/kernel stack of every thread (and gdb backtraces when gdb
/// exists), kills only that child by pid, and panics with that text plus whatever the app had printed.
fn run_app(command: &mut Command) -> std::process::Output {
    run_app_within(command, std::time::Duration::from_secs(300))
}

fn run_app_within(command: &mut Command, timeout: std::time::Duration) -> std::process::Output {
    use std::io::Read;
    let mut child = command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    }
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let pid = child.id();
            let mut report = format!("compiled app (pid {pid}) still running after {timeout:?}\n");
            if let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) {
                for task in tasks.flatten() {
                    let path = task.path();
                    let read = |name: &str| std::fs::read_to_string(path.join(name)).map(|text| text.trim_end().to_string()).unwrap_or_else(|error| format!("<{error}>"));
                    report += &format!("task {} comm={} wchan={}\nstack:\n{}\n", task.file_name().to_string_lossy(), read("comm"), read("wchan"), read("stack"));
                }
            }
            if let Ok(gdb) = Command::new("gdb").args(["-p", &pid.to_string(), "-batch", "-ex", "thread apply all bt"]).stdin(std::process::Stdio::null()).output() {
                report += &format!("gdb:\n{}{}\n", String::from_utf8_lossy(&gdb.stdout), String::from_utf8_lossy(&gdb.stderr));
            }
            let _ = child.kill();
            let _ = child.wait();
            let stdout = out.join().unwrap_or_default();
            let stderr = err.join().unwrap_or_default();
            panic!("{report}stdout so far:\n{}\nstderr so far:\n{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    std::process::Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() }
}

#[test]
#[should_panic(expected = "still running after")]
fn a_hung_test_app_fails_with_its_thread_diagnostics() {
    run_app_within(Command::new("sleep").arg("30"), std::time::Duration::from_millis(300));
}

/// Builds the `files` of a program (the first is the entry) and returns what the compiled binary prints; the expected
/// strings of the tests below were produced by Node 22 running the same files.
fn native_worker_program_output(name: &str, files: &[(&str, &str)]) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (file, source) in files {
        std::fs::write(dir.join(file), source).unwrap();
    }
    let output = dir.join("app");
    build(&dir.join(files[0].0), &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    // Printed only when the calling test fails (libtest captures it): an assertion on `stdout` alone hides how the app ended.
    // (`ExitStatus` prints the exit code, or the terminating signal on unix.)
    eprintln!(
        "app {name}: {}\nstdout:\n{}\nstderr:\n{}",
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

#[test]
fn native_worker_threads_run_a_separate_worker_file_in_every_static_spec_form() {
    let worker = r#"import { parentPort, workerData } from "node:worker_threads";
parentPort!.postMessage({ doubled: workerData.n * 2 });
"#;
    for (name, spec) in [
        ("file_url", r#"fileURLToPath(new URL("./w.ts", import.meta.url))"#),
        ("url", r#"new URL("./w.ts", import.meta.url)"#),
        ("join", r#"path.join(import.meta.dirname, "w.ts")"#),
    ] {
        let main = format!(
            r#"import {{ Worker }} from "node:worker_threads";
import {{ fileURLToPath }} from "node:url";
import path from "node:path";
const worker = new Worker({spec}, {{ workerData: {{ n: 21 }} }});
worker.on("message", (message: {{ doubled: number }}) => {{ console.log("got", message.doubled); }});
worker.on("exit", (code: number) => {{ console.log("exit", code); }});
"#
        );
        let output = native_worker_program_output(&format!("native_worker_file_{name}"), &[("main.ts", &main), ("w.ts", worker)]);
        assert_eq!(output, "got 42\nexit 0\n", "{name}");
    }
}

#[test]
fn native_worker_threads_process_exit_stops_the_worker_at_once() {
    let main = r#"import { Worker, isMainThread } from "node:worker_threads";
import { fileURLToPath } from "node:url";

function deep(level: number): void {
  try {
    if (level === 3) {
      process.exit(7);
    }
    deep(level + 1);
  } catch (error) {
    console.log("catch must not run");
  } finally {
    console.log("finally must not run");
  }
}

if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  worker.on("exit", (code: number) => { console.log("exit", code); });
} else {
  console.log("before");
  deep(0);
  console.log("after must not run");
}
"#;
    let output = native_worker_program_output("native_worker_exit_stops", &[("main.ts", main)]);
    // Expected output produced by Node 22 running the same program.
    assert_eq!(output, "before\nexit 7\n");
}

#[test]
fn native_worker_threads_resource_limit_and_terminate_interrupt_synchronous_loops() {
    let main = r#"import { Worker, isMainThread } from "node:worker_threads";
import { fileURLToPath } from "node:url";

if (isMainThread) {
  const limited = new Worker(fileURLToPath(import.meta.url), { resourceLimits: { maxOldGenerationSizeMb: 16 } });
  limited.on("error", (error: any) => { console.log("error", error.code); });
  limited.on("exit", (code: number) => {
    console.log("limited exit", code);
    const busy = new Worker(fileURLToPath(import.meta.url), { workerData: "busy" });
    busy.on("online", () => { setTimeout(() => { busy.terminate().then((exit: number) => { console.log("terminated", exit); }); }, 100); });
  });
} else {
  const keep: number[][] = [];
  let spin = 0;
  while (true) {
    if (keep.length < 100000) keep.push(new Array(10000).fill(spin));
    spin++;
  }
}
"#;
    let output = native_worker_program_output("native_worker_sync_interrupt", &[("main.ts", main)]);
    assert_eq!(output, "error ERR_WORKER_OUT_OF_MEMORY\nlimited exit 1\nterminated 1\n");
}

#[test]
fn native_worker_threads_transfer_list_detaches_a_typed_array_buffer() {
    let main = r#"import { Worker, isMainThread, parentPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";
if (isMainThread) {
  const worker = new Worker(fileURLToPath(import.meta.url));
  const view = new Uint8Array([1, 2, 3, 4]);
  const buffer = view.buffer;
  worker.on("message", (message: { sum: number; length: number }) => {
    console.log("sum", message.sum, "length", message.length);
    console.log("sender after", buffer.byteLength, view.length);
  });
  worker.on("exit", (code: number) => { console.log("exit", code); });
  worker.postMessage({ data: view }, [buffer]);
  console.log("sender sync", buffer.byteLength, view.length);
} else {
  parentPort!.on("message", (message: any) => {
    let sum = 0;
    for (let i = 0; i < message.data.length; i++) sum += message.data[i];
    parentPort!.postMessage({ sum, length: message.data.length });
    parentPort!.close();
  });
}
"#;
    let output = native_worker_program_output("native_worker_transfer_detach", &[("main.ts", main)]);
    // Expected output produced by Node 22 running the same program.
    assert_eq!(output, "sender sync 0 0\nsum 10 length 4\nsender after 0 0\nexit 0\n");
}

#[test]
fn native_worker_threads_message_ports_cross_threads_by_transfer() {
    let main = r#"import { Worker, isMainThread, parentPort, MessageChannel, MessagePort, receiveMessageOnPort } from "node:worker_threads";
import { fileURLToPath } from "node:url";
if (isMainThread) {
  const local = new MessageChannel();
  local.port1.postMessage({ hello: "local" });
  const got = receiveMessageOnPort(local.port2);
  console.log("sync", got === undefined ? "none" : got.message.hello, receiveMessageOnPort(local.port2) === undefined);
  const worker = new Worker(fileURLToPath(import.meta.url));
  const channel = new MessageChannel();
  channel.port1.on("message", (message: { n: number }) => {
    console.log("main port got", message.n);
    if (message.n === 3) channel.port1.close();
  });
  channel.port1.on("close", () => { console.log("main port closed"); });
  worker.postMessage({ port: channel.port2 }, [channel.port2]);
  channel.port1.postMessage("ping");
  worker.on("exit", (code: number) => { console.log("exit", code); });
} else {
  parentPort!.once("message", (message: { port: MessagePort }) => {
    const port = message.port;
    port.on("message", (text: string) => {
      console.log("worker got", text);
      for (let n = 1; n <= 3; n++) port.postMessage({ n });
    });
    port.on("close", () => { console.log("worker port closed"); parentPort!.close(); });
  });
}
"#;
    let output = native_worker_program_output("native_worker_message_port", &[("main.ts", main)]);
    // Expected output produced by Node 22 running the same program.
    assert_eq!(output, "sync local true\nworker got ping\nmain port got 1\nmain port got 2\nmain port got 3\nmain port closed\nworker port closed\nexit 0\n");
}

#[test]
fn native_worker_threads_sixteen_workers_post_many_messages() {
    let worker = r#"import { parentPort, workerData } from "node:worker_threads";
function run(): void {
  for (let i = 0; i < 50; i++) parentPort!.postMessage({ id: workerData.id, i });
}
run();
"#;
    let main = r#"import { Worker } from "node:worker_threads";
function main(): void {
  let received = 0;
  let sum = 0;
  let exited = 0;
  for (let t = 0; t < 16; t++) {
    const worker = new Worker(new URL("./w.ts", import.meta.url), { workerData: { id: t } });
    worker.on("message", (message: { id: number; i: number }) => {
      received++;
      sum += message.id + message.i;
    });
    worker.on("exit", () => {
      exited++;
      if (exited === 16) console.log("received", received, "sum", sum);
    });
  }
}
"#;
    let output = native_worker_program_output("native_worker_many_messages", &[("main.ts", main), ("w.ts", worker)]);
    // Expected output produced by Node 22 running the same program.
    assert_eq!(output, "received 800 sum 25600\n");
}

#[test]
fn native_worker_threads_share_a_shared_array_buffer_with_atomics_wait_and_notify() {
    let worker = r#"import { parentPort, workerData } from "node:worker_threads";
function run(): void {
  const view = new Int32Array(workerData.sab as SharedArrayBuffer);
  for (let i = 0; i < 1000; i++) Atomics.add(view, 0, 1);
  Atomics.store(view, 1, 1);
  console.log("woke", Atomics.notify(view, 1, 1));
  parentPort!.postMessage("done");
}
run();
"#;
    let main = r#"import { Worker } from "node:worker_threads";
import { fileURLToPath } from "node:url";
function main(): void {
  const sab = new SharedArrayBuffer(8);
  const view = new Int32Array(sab);
  console.log("not-equal", Atomics.wait(view, 0, 5, 10));
  console.log("timed-out", Atomics.wait(view, 1, 0, 10));
  const worker = new Worker(new URL("./w.ts", import.meta.url), { workerData: { sab } });
  worker.on("message", (message: string) => {
    console.log(message, Atomics.load(view, 0), Atomics.load(view, 1));
  });
  worker.on("exit", (code: number) => { console.log("exit", code); });
}
"#;
    let output = native_worker_program_output("native_worker_sab", &[("main.ts", main), ("w.ts", worker)]);
    // The notify may land before or after the main thread parks; both orders print the same lines.
    assert!(output.ends_with("done 1000 1\nexit 0\n"), "{output}");
    assert!(output.starts_with("not-equal not-equal\ntimed-out timed-out\n"), "{output}");
}

#[test]
fn native_worker_threads_sixty_four_threads_add_to_one_shared_array_buffer() {
    let worker = r#"import { parentPort, workerData } from "node:worker_threads";
function run(): void {
  const view = new Int32Array(workerData.sab as SharedArrayBuffer);
  for (let i = 0; i < 100000; i++) Atomics.add(view, 0, 1);
  parentPort!.postMessage("done");
}
run();
"#;
    let main = r#"import { Worker } from "node:worker_threads";
function main(): void {
  const sab = new SharedArrayBuffer(4);
  const view = new Int32Array(sab);
  let finished = 0;
  for (let t = 0; t < 64; t++) {
    const worker = new Worker(new URL("./w.ts", import.meta.url), { workerData: { sab } });
    worker.on("message", () => {
      finished++;
      if (finished === 64) console.log("total", Atomics.load(view, 0));
    });
  }
}
"#;
    let output = native_worker_program_output("native_worker_sab_stress", &[("main.ts", main), ("w.ts", worker)]);
    // Expected output produced by Node 22 running the same program.
    assert_eq!(output, "total 6400000\n");
}

#[test]
fn native_shared_array_buffer_wait_on_a_bigint64_array_matches_node() {
    let source = r#"function main(): void {
  const sab = new SharedArrayBuffer(16);
  const big = new BigInt64Array(sab);
  console.log(Atomics.wait(big, 0, 5n, 10));
  console.log(Atomics.wait(big, 1, 0n, 10));
  console.log(Atomics.notify(big, 0, 1));
}
"#;
    let output = native_worker_program_output("native_sab_bigint_wait", &[("main.ts", source)]);
    // Expected output produced by Node 22 running the same program.
    assert_eq!(output, "not-equal\ntimed-out\n0\n");
}

#[test]
fn buffer_default_offsets_and_computed_method_on_a_call_receiver_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_default_offsets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const buf = Buffer.from([0xa4, 0xfd, 0x48, 0xea, 0xcf, 0xff, 0xd9, 0x01, 0xde]);
  console.log(buf.readInt8(undefined), buf.readUInt8(1, undefined), buf.writeInt8(23, undefined), buf[0]);
  const names = ["readDoubleBE", "readUInt16LE"];
  names.forEach((name) => {
    try { (Buffer.alloc(1) as unknown as Record<string, (o: number) => number>)[name](1); } catch (e) {
      console.log(name, (e as { code?: string }).code, (e as Error).name, (e as Error).message);
    }
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "-92 253 1 23\nreadDoubleBE ERR_BUFFER_OUT_OF_BOUNDS RangeError Attempt to access memory outside buffer bounds\nreadUInt16LE ERR_BUFFER_OUT_OF_BOUNDS RangeError Attempt to access memory outside buffer bounds\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn for_of_and_for_in_assign_to_module_level_variables_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-for_of_module_targets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `let b;` / `let k = 0;` are module bindings: the loop head assigns to them (it does not declare them).
    let source = r#"import assert from "assert";
const buffer = Buffer.from([1, 2, 3, 4, 5]);
let arr;
let b;
arr = [];
for (b of buffer) arr.push(b);
assert.deepStrictEqual(arr, [1, 2, 3, 4, 5]);
let sum = 0;
let k = 0;
for (k of [1, 2, 3]) sum += k;
let key;
for (key in { x: 1, y: 2 }) arr.push(key);
console.log(arr.join(","), sum, k, b, key);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "1,2,3,4,5,x,y 6 3 5 y\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn set_prototype_of_on_a_function_and_its_prototype_matches_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-set_prototype_of_on_a_function_and_its_prototype_matches_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `function F() {}` whose prototype chain is re-parented runs in the JS realm (native objects have no mutable prototype).
    let source = r#"function FakeBuffer() {}
Object.setPrototypeOf(FakeBuffer, Buffer);
Object.setPrototypeOf(FakeBuffer.prototype, Buffer.prototype);
const fb = new FakeBuffer();
console.log(Object.getPrototypeOf(Object.getPrototypeOf(fb)) === Buffer.prototype, fb instanceof Buffer, Object.getPrototypeOf(FakeBuffer) === Buffer);
function t(name: string, f: () => void): void { try { f(); console.log(name, "no throw"); } catch (e) { console.log(name, (e as Error).name); } }
t("from", () => { Buffer.from(fb); });
t("write", () => { fb.write("foo"); });
t("toString", () => { fb.toString(); });
t("compare", () => { Buffer.compare(fb, Buffer.alloc(0)); });
t("plus", () => { +Buffer.prototype; });
t("equals", () => { fb.equals(Buffer.alloc(0)); });
t("readFloatLE", () => { fb.readFloatLE(0); });
t("fill", () => { fb.fill(0); });
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true true true\nfrom TypeError\nwrite TypeError\ntoString TypeError\ncompare TypeError\nplus TypeError\nequals TypeError\nreadFloatLE TypeError\nfill TypeError\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn set_prototype_of_inside_a_function_and_buffer_concat_of_fakes_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-set_prototype_of_inside_a_function_and_buffer_concat_of_fakes_match_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // `function F() {}` whose prototype chain is re-parented runs in the JS realm (native objects have no mutable prototype).
    let source = r#"function main(): void {
  try {
    function AB() {}
    Object.setPrototypeOf(AB, ArrayBuffer);
    Object.setPrototypeOf(AB.prototype, ArrayBuffer.prototype);
    Buffer.from(new AB());
  } catch (e) {
    console.log((e as { code?: string }).code, (e as Error).name, (e as Error).message);
  }
  function FakeBuffer() {}
  Object.setPrototypeOf(FakeBuffer, Buffer);
  Object.setPrototypeOf(FakeBuffer.prototype, Buffer.prototype);
  const fb = new FakeBuffer();
  try { Buffer.concat([fb, fb]); } catch (e) { console.log("concat", (e as Error).name); }
  try { Buffer.alloc(1).compare("abc" as unknown as Buffer); } catch (e) { console.log("compare", (e as { code?: string }).code, (e as Error).message); }
  console.log(fb instanceof Buffer, Object.getPrototypeOf(FakeBuffer.prototype) === Buffer.prototype);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ERR_INVALID_ARG_TYPE TypeError The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received an instance of AB\nconcat TypeError\ncompare ERR_INVALID_ARG_TYPE The \"target\" argument must be an instance of Buffer or Uint8Array. Received type string ('abc')\ntrue true\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn buffer_module_constants_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_module_constants_match_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as buffer from "buffer";
console.log(buffer.constants.MAX_LENGTH === buffer.kMaxLength, buffer.kStringMaxLength === buffer.constants.MAX_STRING_LENGTH, buffer.kStringMaxLength);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true true 536870888\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_request_error_listener_receives_the_aborted_reset() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-dynamic_request_error-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as http from "node:http";
function wrap(fn: any): any { return function (this: any, ...args: any[]) { return Reflect.apply(fn, this, args); }; }
function main(): void {
  const server: any = http.createServer(wrap((req: any, res: any) => {
    req.on("error", wrap((err: any) => { console.log("server error", err.code, err.message); server.close(); }));
    res.write("hello");
  }));
  server.listen(0, () => {
    const req: any = http.get({ port: server.address().port }, (res: any) => { req.abort(); });
    req.on("error", () => {});
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "server error ECONNRESET aborted\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn native_request_set_encoding_and_chained_listeners() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-request_set_encoding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import http from "http";
const expected = "unicode text: سلام";
let result = "";
const server = http.Server((req: any, res: any) => {
  req.setEncoding("utf8");
  req.on("data", (chunk: any) => {
    result += chunk;
  }).on("end", () => {
    res.writeHead(200);
    res.end("hello world\n");
    console.log(result === expected);
    server.close();
  });
});
function main(): void {
  server.listen(0, () => {
    http.request({ port: (server.address() as any).port, path: "/", method: "POST" }, (res: any) => {
      console.log(res.statusCode);
      res.resume();
    }).end(expected);
  });
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(&mut Command::new(&output));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "true\n200\n");
    let _ = std::fs::remove_dir_all(dir);
}
