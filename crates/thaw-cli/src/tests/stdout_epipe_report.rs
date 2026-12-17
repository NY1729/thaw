// A write to a stdout whose reader has gone away is reported like Node: `Error: write EPIPE`, the emitter
// (`Emitted 'error' event on Socket instance at:`) and the errno/code/syscall block. Expected text is Node v22
// (stderr with the stack frames removed), the reader closing its end after one byte.
fn stdout_epipe_stderr(name: &str, source: &str) -> (Option<i32>, Vec<String>) {
    use std::io::Read;
    let dir = std::env::temp_dir().join(format!("thaw-cli-stdout_epipe_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let mut child = Command::new(&output)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut first = [0u8; 1];
    stdout.read_exact(&mut first).unwrap();
    drop(stdout);
    let result = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
    let lines = stderr
        .lines()
        .filter(|line| !line.starts_with("    at ") && !line.trim().is_empty())
        .map(|line| if line.starts_with(' ') { line } else { line.trim_end_matches(" {") })
        .map(str::to_string)
        .collect();
    let _ = std::fs::remove_dir_all(dir);
    (result.status.code(), lines)
}

const EPIPE_BLOCK: [&str; 6] = [
    "Error: write EPIPE",
    "Emitted 'error' event on Socket instance at:",
    "  errno: -32,",
    "  code: 'EPIPE',",
    "  syscall: 'write'",
    "}",
];

#[test]
fn stdout_epipe_without_a_listener_is_reported_matches_node() {
    let (code, lines) = stdout_epipe_stderr(
        "plain",
        r#"const line = "x".repeat(99) + "\n";
for (let i = 0; i < 400000; i++) process.stdout.write(line);
"#,
    );
    assert_eq!(code, Some(1));
    assert_eq!(lines, EPIPE_BLOCK);
}

#[test]
fn stdout_epipe_runs_exit_listeners_before_the_report_matches_node() {
    let (code, lines) = stdout_epipe_stderr(
        "exit",
        r#"const line = "x".repeat(99) + "\n";
process.on("exit", (c) => console.error("exit", c));
for (let i = 0; i < 400000; i++) process.stdout.write(line);
"#,
    );
    assert_eq!(code, Some(1));
    let mut expected = vec!["exit 1".to_string()];
    expected.extend(EPIPE_BLOCK.iter().map(|line| line.to_string()));
    assert_eq!(lines, expected);
}
