// An Error inside an `any[]` that a promise settles with later (`await once(socket, 'error')`) is an
// Error again, not its internal text. Expected output is Node's for the same program.
#[test]
fn an_error_in_a_settled_any_array_is_revived_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-settled-error-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    std::fs::write(
        &entry,
        r#"import net from 'net';
import { once } from 'events';
async function main() {
  const server = net.createServer(() => {});
  await new Promise((r) => server.listen(0, r));
  const ac = new AbortController();
  const socket = net.createConnection({ port: server.address().port, signal: ac.signal });
  process.nextTick(() => ac.abort());
  const [err] = await once(socket, 'error');
  console.log(typeof err, err.name, err.code);
  server.close();
}
main();
"#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&result.stdout), "object AbortError ABORT_ERR\n");
    let _ = std::fs::remove_dir_all(dir);
}
