#[test]
fn child_stdio_drain_loop_keeps_rss_bounded() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-child_rss-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { spawn } from 'node:child_process';
function main(): void {
  const p = spawn('cat');
  let got = 0;
  p.stdout.on('data', (d: Buffer) => { got += d.length; });
  p.on('close', () => {
    const rssMb = process.memoryUsage().rss / (1024 * 1024);
    console.log('cat', got, rssMb < 320 ? 'bounded' : 'grew ' + Math.round(rssMb));
  });
  let i = 0;
  const pump = (): void => {
    while (i < 4096) {
      const chunk = Buffer.alloc(65536, i & 255);
      i++;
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
    // Expected output produced by Node 22 running the same program (256 MiB through `cat`).
    let expected = "cat 268435456 bounded\n";
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
