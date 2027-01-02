//! `process.stdin` reads a pipe to its end, keeps characters split between reads whole, and then lets the program exit.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn piped_and_empty_stdin_are_read_to_the_end() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-process-stdin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.ts"),
        r#"async function main(): Promise<void> {
  process.stdin.setEncoding("utf8");
  let text = "";
  for await (const chunk of process.stdin) { text += chunk as string; }
  console.log(process.stdin.isTTY, text.length, text.includes("\ufffd"));
}
"#,
    )
    .unwrap();
    let app = dir.join("app");
    let build = Command::new(env!("CARGO_BIN_EXE_thaw"))
        .args(["build", "main.ts", "-o"])
        .arg(&app)
        .current_dir(&dir)
        .env_remove("THAW_ENGINE")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    // six bytes a repeat, so a 64 KiB read ends inside a character
    for (input, length) in [("é😀".repeat(30_000), 90_000), (String::new(), 0)] {
        let mut child = Command::new(&app)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let run = child.wait_with_output().unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            format!("undefined {length} false\n")
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}
