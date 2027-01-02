//! Callbacks the host delivers from its poll (zlib jobs, child processes, workers) keep the
//! `AsyncLocalStorage` store of the call that started them.

use std::process::Command;

#[test]
fn zlib_child_process_and_worker_callbacks_keep_the_store() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-als-callbacks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.ts"),
        r#"import { AsyncLocalStorage } from "node:async_hooks";
import { gzip, zstdCompress } from "node:zlib";
import { exec } from "node:child_process";
import { Worker } from "node:worker_threads";
const als = new AsyncLocalStorage();
function main(): void {
  als.run("gzip", () => { gzip("x", () => {
    console.log(als.getStore());
    als.run("zstd", () => { zstdCompress("x", () => {
      console.log(als.getStore());
      als.run("exec", () => { exec("echo hi", () => {
        console.log(als.getStore());
        als.run("worker", () => {
          new Worker("0", { eval: true }).on("exit", () => console.log(als.getStore()));
        });
      }); });
    }); });
  }); });
}
"#,
    )
    .unwrap();
    for engine in ["--engine=v8", "--engine=thaw-js"] {
        let app = dir.join("app");
        let build = Command::new(env!("CARGO_BIN_EXE_thaw"))
            .args(["build", "main.ts", engine, "-o"])
            .arg(&app)
            .current_dir(&dir)
            .env_remove("THAW_ENGINE")
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{engine}: {}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = Command::new(&app).current_dir(&dir).output().unwrap();
        assert!(
            run.status.success(),
            "{engine}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "gzip\nzstd\nexec\nworker\n",
            "{engine}"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}
