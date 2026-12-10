/// HTTP/1.0 clients that send `Connection: keep-alive` keep the connection (Node: `Connection: keep-alive` plus
/// `Keep-Alive: timeout=5`); a 1.0 response without a Content-Length is delimited by closing the connection and is
/// never chunked; `Connection` tokens are matched one by one. Expected bytes and open/closed state are real Node 22
/// output (`sendDate = false`).
#[test]
fn http_server_honors_http10_keep_alive_like_node() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    let reservation = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    // (request head, Node's exact response bytes, whether Node keeps the connection open afterwards)
    let cases: [(&str, &str, bool); 6] = [
        (
            "GET /len HTTP/1.0\r\nHost: x\r\nConnection: keep-alive\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\nok",
            true,
        ),
        (
            "GET /stream HTTP/1.0\r\nHost: x\r\nConnection: keep-alive\r\n\r\n",
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nok",
            false,
        ),
        (
            "GET /len HTTP/1.1\r\nHost: x\r\nConnection: foo, close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            false,
        ),
        (
            "GET /len HTTP/1.0\r\nHost: x\r\nConnection: Keep-Alive, Upgrade\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\nok",
            true,
        ),
        (
            "GET /headers HTTP/1.0\r\nHost: x\r\nConnection: Keep-Alive\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-a: 1\r\nContent-Length: 2\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\nok",
            true,
        ),
        (
            "GET /auto HTTP/1.0\r\nHost: x\r\nConnection: keep-alive\r\n\r\n",
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nok",
            false,
        ),
    ];
    let client = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for (request, expected, _) in cases {
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            let mut stream = loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(stream) => break stream,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("JS server on port {port} never accepted a connection within 30s: {error}"),
                }
            };
            stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            let mut response = Vec::new();
            let mut chunk = [0u8; 1024];
            let mut closed = false;
            while response.len() < expected.len() {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    closed = true;
                    break;
                }
                response.extend_from_slice(&chunk[..read]);
            }
            if !closed {
                // the response is complete: is the connection still open? (a read times out instead of seeing EOF)
                stream.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
                closed = matches!(stream.read(&mut chunk), Ok(0));
            }
            seen.push((String::from_utf8_lossy(&response).into_owned(), !closed));
        }
        seen
    });

    let dir = temp_registry("builtin_http_http10_keep_alive");
    fs::write(
        dir.join("index.js"),
        r#"var http = require('node:http'); module.exports = async function(port) {
            var served = 0, sockets = [], server = http.createServer(function(request, response) {
                response.sendDate = false;
                if (request.url === '/len') { response.setHeader('Content-Length', '2'); response.end('ok'); }
                else if (request.url === '/stream') { response.write('o'); setTimeout(function() { response.end('k'); }, 10); }
                else if (request.url === '/headers') { response.writeHead(200, { 'content-type': 'application/json', 'x-a': '1', 'Content-Length': 2 }); response.end('ok'); }
                else response.end('ok');
                served++;
            });
            server.on('connection', function(socket) { sockets.push(socket); });
            return await new Promise(function(resolve, reject) {
                server.on('error', reject);
                server.listen(port, '127.0.0.1', function() {
                    var inspect = setInterval(function() {
                        if (served === 6) {
                            clearInterval(inspect);
                            setTimeout(function() { sockets.forEach(function(socket) { socket.destroy(); }); server.close(function() { resolve(served); }); }, 600);
                        }
                    }, 10);
                    setTimeout(function() { clearInterval(inspect); sockets.forEach(function(socket) { socket.destroy(); }); server.close(function() { resolve(served); }); }, 20000);
                });
            });
        };"#,
    )
    .unwrap();
    let empty_node_modules = temp_registry("builtin_http_http10_keep_alive_node_modules");
    let (bundle, _, _, _) =
        bundle_commonjs_package(&empty_node_modules, "pkg", &dir, "index.js").unwrap();
    let served = run_js_with_args(&bundle, vec![thaw_js::host::Native::Number(port as f64)]);
    let seen = client.join().unwrap();
    for ((request, expected, open), (response, still_open)) in cases.iter().zip(&seen) {
        assert_eq!(response, expected, "{request:?}");
        assert_eq!(still_open, open, "{request:?}: connection open afterwards");
    }
    assert_eq!(served, "6");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&empty_node_modules);
}
