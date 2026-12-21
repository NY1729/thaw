// A program with a native http server reclaims arena memory between event-loop turns: sustained traffic keeps the
// resident set flat, and the request shapes that keep server state alive across turns (parked async handlers,
// pipelined requests, requests aborted mid-flight) still behave.

use std::io::{BufRead, BufReader};

struct ServerProcess {
    child: std::process::Child,
    port: u16,
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_server(name: &str, source: &str) -> (ServerProcess, std::path::PathBuf) {
    start_server_with_env(name, source, &[])
}

fn start_server_with_env(name: &str, source: &str, env: &[(&str, &str)]) -> (ServerProcess, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let mut child = Command::new(&output)
        .envs(env.iter().copied())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    let port = line.trim().strip_prefix("port ").unwrap_or_else(|| panic!("no port line: {line:?}")).parse().unwrap();
    (ServerProcess { child, port }, dir)
}

fn resident_kib(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status.lines().find(|line| line.starts_with("VmRSS:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Reads one `Content-Length`-framed response and returns its body.
fn read_response(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map_or(0, |value| value.trim().parse().unwrap());
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).unwrap();
    String::from_utf8(body).unwrap()
}

const ECHO_SERVER: &str = r#"import * as http from "node:http";
const server = http.createServer(async (req, res) => {
  res.writeHead(200, { "content-type": "text/plain", "content-length": "2" });
  res.end("hi");
});
function main(): void {
  server.listen(0, "127.0.0.1", () => { console.log("port " + (server.address() as any).port); });
}
"#;

#[test]
fn server_memory_stays_flat_across_many_requests() {
    let (server, dir) = start_server("http_turn_reset_rss", ECHO_SERVER);
    let mut stream = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    let mut roundtrips = |count: usize| {
        for _ in 0..count {
            stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            assert_eq!(read_response(&mut stream), "hi");
        }
    };
    roundtrips(3000);
    let before = resident_kib(server.child.id());
    roundtrips(30000);
    let after = resident_kib(server.child.id());
    // Without arena reclamation this grows by ~3 KiB per request (about 90 MiB here).
    assert!(after < before + 24 * 1024, "resident set grew from {before} KiB to {after} KiB");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn parked_async_handlers_pipelined_and_aborted_requests_survive_reclamation() {
    let source = r#"import * as http from "node:http";
const server = http.createServer(async (req, res) => {
  if (req.url === "/slow") {
    await new Promise<void>((resolve) => setTimeout(() => resolve(), 5));
  }
  const body: string = req.url + "!";
  res.writeHead(200, { "content-type": "text/plain", "content-length": String(body.length) });
  res.end(body);
});
function main(): void {
  server.listen(0, "127.0.0.1", () => { console.log("port " + (server.address() as any).port); });
}
"#;
    let (server, dir) = start_server("http_turn_reset_shapes", source);
    // parked handlers on several connections at once, while traffic churns the arena
    let mut parked: Vec<TcpStream> = (0..8)
        .map(|_| TcpStream::connect(("127.0.0.1", server.port)).unwrap())
        .collect();
    for stream in &mut parked {
        stream.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    }
    let mut busy = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    for i in 0..400 {
        busy.write_all(format!("GET /{i} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(read_response(&mut busy), format!("/{i}!"));
    }
    for stream in &mut parked {
        assert_eq!(read_response(stream), "/slow!");
    }
    // pipelined: two requests in one write are answered in order
    let mut piped = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    piped
        .write_all(b"GET /a HTTP/1.1\r\nHost: x\r\n\r\nGET /slow HTTP/1.1\r\nHost: x\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    assert_eq!(read_response(&mut piped), "/a!");
    assert_eq!(read_response(&mut piped), "/slow!");
    assert_eq!(read_response(&mut piped), "/b!");
    // aborted mid-request and mid-handler: the server keeps serving
    for _ in 0..20 {
        let mut half = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
        half.write_all(b"GET /slow HTTP/1.1\r\nHo").unwrap();
        drop(half);
        let mut gone = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
        gone.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        drop(gone);
    }
    for i in 0..200 {
        busy.write_all(format!("GET /after{i} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
        assert_eq!(read_response(&mut busy), format!("/after{i}!"));
    }
    let _ = std::fs::remove_dir_all(dir);
}

// Forced resets at every turn with freed memory poisoned: an `any`-typed handler's request record (its `socket.encrypted`
// Json was a cached pointer that a reset freed) must not read reclaimed memory.
#[test]
fn any_typed_handler_survives_forced_resets_with_poisoned_memory() {
    let source = r#"import * as http from "node:http";
function wrap(f: any): any { return f; }
const server = http.createServer(wrap((req: any, res: any) => {
  res.writeHead(200, { "content-type": "text/plain", "content-length": "2" });
  res.end("hi");
}));
function main(): void {
  server.listen(0, "127.0.0.1", () => { console.log("port " + (server.address() as any).port); });
}
"#;
    let (server, dir) = start_server_with_env(
        "http_turn_reset_any",
        source,
        &[("THAW_ARENA_STRESS", "1"), ("THAW_ARENA_POISON", "1")],
    );
    for _ in 0..16 {
        let mut stream = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
        for _ in 0..4 {
            stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            assert_eq!(read_response(&mut stream), "hi");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
