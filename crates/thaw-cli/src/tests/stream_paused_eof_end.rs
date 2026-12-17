// A stream that reached EOF while paused must hold 'end' until it is resumed (Node emits it from flow()).
#[test]
fn readable_paused_at_eof_emits_end_only_after_resume_matches_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-stream_paused_eof_end-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import { Readable } from 'node:stream';
const s: any = new Readable();
s._read = function () { console.log('_read'); this.push(null); };
s.on('data', () => { throw new Error('no data'); });
s.pause();
setTimeout(() => {
  console.log('ended before resume', s.readableEnded);
  s.on('end', () => console.log('end'));
  s.resume();
}, 1);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "_read\nended before resume false\nend\n");
    let _ = std::fs::remove_dir_all(dir);
}
