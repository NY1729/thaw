fn run_http_bytes_program(name: &str, source: &str) -> (String, String, Option<i32>) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(output).output().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    (
        String::from_utf8_lossy(&result.stdout).into_owned(),
        String::from_utf8_lossy(&result.stderr).into_owned(),
        result.status.code(),
    )
}

/// `res.end(b)` with an annotated `Uint8Array` local under `(req: any, res: any)` must send the bytes
/// verbatim: `c8 01 ff` arrives as `c801ff`, not as the UTF-8-lossy `efbfbd01efbfbd` of a string write.
#[test]
fn node_http_bytes_chunks_of_every_shape_reach_the_wire() {
    let (stdout, stderr, code) = run_http_bytes_program(
        "http-response-bytes",
        r#"import * as http from 'node:http';
function main(): void {
  const srv = http.createServer((req: any, res: any) => {
    const b: Uint8Array = new Uint8Array([200, 1, 255]);
    res.end(b);
  });
  srv.listen(0, '127.0.0.1', () => {
    http.get({ port: (srv.address() as any).port, host: '127.0.0.1' }, (r: any) => {
      const parts: any[] = [];
      r.on('data', (c: any) => parts.push(c));
      r.on('end', () => { console.log(Buffer.concat(parts).toString('hex')); srv.close(); });
    });
  });
}
"#,
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "c801ff\n");
}

/// `http.request` takes its socket at construction, not at `end()`: `req.socket` is assigned on the next tick, the
/// socket timeout runs before `end()`, and a request aborted before the socket is assigned closes without an error.
#[test]
fn node_http_client_connects_at_construction() {
    let (stdout, stderr, code) = run_http_bytes_program(
        "http-client-connect-early",
        r#"import * as http from 'node:http';
function main(): void {
  const srv = http.createServer((req: any, res: any) => { res.end('ok'); });
  srv.listen(0, '127.0.0.1', () => {
    const port = (srv.address() as any).port;
    const gone: any = http.request({ port, host: '127.0.0.1' });
    gone.on('error', (e: any) => console.log('unexpected', e.code));
    gone.abort();
    gone.on('close', () => {
      const req: any = http.request({ port, host: '127.0.0.1' });
      console.log('socket before tick', req.socket === null);
      req.on('socket', (s: any) => console.log('socket', s.connecting));
      req.setTimeout(20);
      req.on('timeout', () => { console.log('timeout before end'); req.end(); });
      req.on('response', (res: any) => { console.log('status', res.statusCode); res.resume(); srv.close(); });
    });
  });
}
"#,
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "socket before tick true\nsocket true\ntimeout before end\nstatus 200\n");
}

/// The agent pool follows Node's: one socket serves the queued requests (a destroyed one reports 'socket hang up'
/// and hands it on), and a parked socket that receives unsolicited data is destroyed.
#[test]
fn node_http_agent_pool_reuses_and_guards_free_sockets() {
    let (stdout, stderr, code) = run_http_bytes_program(
        "http-agent-pool",
        r#"import * as http from 'node:http';
import * as net from 'node:net';
function main(): void {
  const peers: any[] = [];
  const srv = net.createServer((c: any) => {
    peers.push(c);
    c.on('data', () => c.write('HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n'));
  });
  srv.listen(0, '127.0.0.1', () => {
    const port = (srv.address() as any).port;
    const agent: any = new http.Agent({ keepAlive: true, maxSockets: 1 });
    const name = agent.getName({ port, host: '127.0.0.1' });
    const get = (label: string): any => http.get({ port, host: '127.0.0.1', agent }, (res: any) => {
      res.resume();
      res.on('end', () => console.log(label, 'end'));
    });
    get('first');
    const gone = get('gone');
    gone.on('error', (e: any) => console.log('gone', e.code));
    gone.destroy();
    const last = get('last');
    last.on('close', () => setImmediate(() => {
      console.log('parked', agent.freeSockets[name].length, peers.length);
      peers[0].write('HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n');
      setTimeout(() => {
        console.log('poisoned socket dropped', !agent.freeSockets[name], agent.totalSocketCount);
        peers[0].end();
        srv.close();
      }, 50);
    }));
  });
}
"#,
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "first end\ngone ECONNRESET\nlast end\nparked 1 1\npoisoned socket dropped true 0\n");
}

/// An exception thrown inside a request handler is uncaught: stderr names it, the process exits 1 (it used to be
/// swallowed and the server kept the process alive forever), through a typed handler and an `any` wrapper alike.
#[test]
fn node_http_handler_exception_is_uncaught_and_exits_one() {
    for (name, handler) in [
        ("http-handler-throw-typed", "(req: any, res: any) => { console.log('handled'); throw new Error('boom'); }"),
        (
            "http-handler-throw-wrapped",
            "wrap((req: any, res: any) => { console.log('handled'); (res as any).noSuchMethod(); })",
        ),
    ] {
        let source = format!(
            r#"import * as http from 'node:http';
import * as net from 'node:net';
function wrap(fn: any): any {{ return fn; }}
function main(): void {{
  const server = http.createServer({handler});
  server.listen(0, () => {{
    const c = net.connect((server.address() as any).port);
    c.write('GET / HTTP/1.1\r\nHost: x\r\n\r\n');
  }});
}}
"#
        );
        let (stdout, stderr, code) = run_http_bytes_program(name, &source);
        assert_eq!(code, Some(1), "{name}: stderr: {stderr}");
        assert_eq!(stdout, "handled\n", "{name}");
        assert!(stderr.contains("boom") || stderr.contains("not a function"), "{name}: {stderr}");
    }
}

/// An `any`-typed Buffer given to `res.write` / `res.end` must go out byte for byte, not as its UTF-8-lossy string
/// (which also outgrew `Content-Length`).
#[test]
fn node_http_any_typed_buffer_chunks_are_not_stringified() {
    let (stdout, stderr, code) = run_http_bytes_program(
        "http-response-any-bytes",
        r#"import * as http from 'node:http';
function load(): any { return Buffer.from([200, 1, 255]); }
function main(): void {
  const srv = http.createServer((req: any, res: any) => { res.write(load()); res.end(load()); });
  srv.listen(0, '127.0.0.1', () => {
    http.get({ port: (srv.address() as any).port, host: '127.0.0.1' }, (r: any) => {
      const parts: any[] = [];
      r.on('data', (c: any) => parts.push(c));
      r.on('end', () => { console.log(Buffer.concat(parts).toString('hex')); srv.close(); });
    });
  });
}
"#,
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "c801ffc801ff\n");
}

/// The native server: a unix socket path, `listen(callback)` on an `any`-held server, and `CONNECT` with only
/// `node:http` imported.
#[cfg(unix)]
#[test]
fn node_http_listens_on_a_socket_path_and_answers_connect() {
    let socket = std::env::temp_dir().join(format!("thaw-cli-http-{}.sock", std::process::id()));
    let source = r#"import * as http from 'node:http';
function main(): void {
  const path: string = 'SOCKET';
  const server = http.createServer((req: any, res: any) => { res.end('unix ' + req.url); });
  server.on('connect', (req: any, socket: any, head: any) => { socket.end('HTTP/1.1 200 OK\r\n\r\nTunnel'); });
  server.listen(path, () => {
    http.get({ socketPath: path, path: '/x' }, (res: any) => {
      res.on('data', (d: any) => console.log(String(d)));
      res.on('end', () => {
        const request: any = http.request({ socketPath: path, method: 'CONNECT', path: 'example.com:443' });
        request.on('connect', (response: any, socket: any, head: any) => {
          console.log(response.statusCode, String(head));
          socket.destroy();
          server.close();
          let other: any;
          other = http.createServer((req: any, res: any) => {});
          other.listen(() => { console.log('listening'); other.close(); });
        });
        request.end();
      });
    });
  });
}
"#
    .replace("SOCKET", socket.to_str().unwrap());
    let (stdout, stderr, code) = run_http_bytes_program("http-socket-path-connect", &source);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "unix /x\n200 Tunnel\nlistening\n");
    assert!(!socket.exists(), "close() removes the socket file");
}
