//! `process.finalization` callbacks run once, at `beforeExit` or `exit`.
//! Needs the V8 archive (`RUSTY_V8_ARCHIVE`), which CI's thaw-v8 job has; elsewhere this does nothing.

use std::process::Command;

#[test]
fn finalization_callbacks_run_at_exit() {
    // thaw-js, the fallback, does not run them in a compiled program
    if !cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || std::env::var_os("RUSTY_V8_ARCHIVE").is_none()
    {
        return;
    }
    let dir = std::env::temp_dir().join(format!("thaw-cli-finalization-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.ts"),
        r#"function main(): void {
  const first = { n: 1 };
  const second = { n: 2 };
  process.finalization.register(first, (_ref: any, event: string) => console.log("ran", event));
  process.finalization.registerBeforeExit(second, (_ref: any, event: string) => console.log("ran", event));
  console.log("main done");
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
    let run = Command::new(&app).current_dir(&dir).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        "main done\nran beforeExit\nran exit\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
