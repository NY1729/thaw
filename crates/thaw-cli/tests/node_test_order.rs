//! `test`, `describe` and `it` return before their bodies settle: the calls after them must still register.

use std::process::Command;

#[test]
fn describe_can_follow_a_test_without_await() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-node-test-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.ts"),
        r#"import { test, describe, it } from "node:test";
function main(): void {
  test("a", () => { console.log("ran a"); });
  describe("s", () => { it("b", () => { console.log("ran b"); }); });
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
    assert_eq!(String::from_utf8_lossy(&run.stdout), "ran a\nran b\n");
    let _ = std::fs::remove_dir_all(dir);
}
