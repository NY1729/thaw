// The native server's `req`/`res` records are Rust memory: the program may hold them after the request finished
// (`res.end()` returns `res`), and may store strings in them while it is still pending.

fn run_under_arena_stress(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    for stress in ["0", "1"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "stress {stress}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_response_held_after_its_request_finished_stays_alive() {
    run_under_arena_stress(
        "held_response",
        r#"import * as http from "node:http";

let late: any;
let served = 0;
const total = 300;
let port = 0;
const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });

const server = http.createServer((req, res) => {
  res.statusCode = 201;
  if (served === 0) {
    const socket = req.socket;
    late = () => console.log(res.statusCode, res.writableEnded, req.url, socket.remotePort! > 0);
  }
  served += 1;
  // even requests finish after the handler returned, odd ones inside it
  if (served % 2 === 1) setTimeout(() => { res.end("ok"); }, 0);
  else res.end("ok");
});

function next(n: number) {
  if (n === total) {
    late();
    server.close();
    agent.destroy();
    return;
  }
  http.get({ port, path: "/r" + n, agent }, (response) => {
    response.on("data", () => {});
    response.on("end", () => next(n + 1));
  });
}

server.listen(0, () => {
  port = (server.address() as any).port;
  next(0);
});
"#,
        "201 true /r0 true\n",
    );
}

#[test]
fn a_string_stored_in_a_pending_response_stays_alive() {
    run_under_arena_stress(
        "pending_response_string",
        r#"import * as http from "node:http";

let n = 0;
const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
let port = 0;
const server = http.createServer((req, res) => {
  res.statusMessage = "Custom" + n;
  setTimeout(() => {
    let noise = "";
    for (let i = 0; i < 50; i++) noise += "z" + i;
    setTimeout(() => res.end(noise.length > 0 ? "ok" : ""), 1);
  }, 1);
});

function next() {
  if (n === 5) {
    server.close();
    agent.destroy();
    return;
  }
  http.get({ port, path: "/", agent }, (response) => {
    console.log(response.statusMessage);
    response.on("data", () => {});
    response.on("end", () => { n += 1; next(); });
  });
}

server.listen(0, () => {
  port = (server.address() as any).port;
  next();
});
"#,
        "Custom0\nCustom1\nCustom2\nCustom3\nCustom4\n",
    );
}
