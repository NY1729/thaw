//! `process.finalization` callbacks run once, at `beforeExit` or `exit`.

use std::process::Command;

#[test]
fn finalization_callbacks_run_at_exit() {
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
