// An async JS callback invoked from compiled code (Hono's middleware chain) is awaited synchronously through a nested
// event-loop drain. That drain used to reset the arena under the Json boxes a compiled timer callback held on its own
// stack: a later destroy of such a box freed it a second time ("double free or corruption", an abort after a few
// hundred requests). Node-verified output; needs the real package, so gated like the other registry programs.

#[test]
fn registry_add_hono_async_middleware_in_a_timer_loop_does_not_double_free_when_enabled() {
    if std::env::var("THAW_RUN_NPM_INTEGRATION").as_deref() != Ok("1") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("thaw-cli-hono-nested-drain-{}", std::process::id()));
    let registry = dir.join("modules");
    thaw_registry::add(&registry, "hono@4.13.7").unwrap();
    let source = dir.join("main.mjs");
    let output = dir.join("app");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        &source,
        r#"import { Hono } from "hono";
const app = new Hono();
app.use("*", async (c, next) => { await next(); });
app.get("/users/:id", (c) => c.text("hi"));
let n = 0;
function tick() {
  Promise.resolve(app.fetch(new Request("http://x/users/7", { method: "GET" }))).then((res) => res.text().then((body) => {
    n += body.length;
    if (n < 40000) setTimeout(tick, 0); else console.log("done", n);
  }));
}
tick();
"#,
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &registry, &["hono".into()]).unwrap();
    std::fs::remove_dir_all(&registry).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "done 40000\n");
    let _ = std::fs::remove_dir_all(dir);
}
