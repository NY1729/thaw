//! A natively compiled worker must not be built on thaw-v8 by default: there its `SharedArrayBuffer` is not shared.

use std::process::Command;

#[test]
fn default_engine_build_of_a_native_worker_shares_its_array_buffer() {
    // the default engine is V8 only where this build can have it
    if !cfg!(all(target_os = "linux", target_arch = "x86_64"))
        || std::env::var_os("RUSTY_V8_ARCHIVE").is_none()
    {
        return;
    }
    let dir =
        std::env::temp_dir().join(format!("thaw-cli-v8-native-workers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("w.ts"),
        r#"import { parentPort, workerData } from "node:worker_threads";
function run(): void {
  Atomics.add(new Int32Array(workerData.sab as SharedArrayBuffer), 0, 5);
  parentPort!.postMessage("done");
}
run();
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("main.ts"),
        r#"import { Worker } from "node:worker_threads";
function main(): void {
  const sab = new SharedArrayBuffer(4);
  const view = new Int32Array(sab);
  const worker = new Worker(new URL("./w.ts", import.meta.url), { workerData: { sab } });
  worker.on("message", (message: string) => { console.log(message, Atomics.load(view, 0)); });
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
    assert_eq!(String::from_utf8_lossy(&run.stdout), "done 5\n");
    let _ = std::fs::remove_dir_all(dir);
}
