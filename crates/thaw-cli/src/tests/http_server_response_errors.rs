// Node's own errors (code, name and message) from a native http server response, caught in untyped code. Expected output from node 22.
#[test]
fn http_server_response_errors_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_server_response_errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"import http from 'http';
const show = (label, f) => { try { f(); console.log(label, 'no throw'); } catch (e) { console.log(label, e.name, e.code, e.message); } };
const server = http.createServer((req, res) => {
  show('hints-type', () => res.writeEarlyHints('bad argument type'));
  show('hints-link', () => res.writeEarlyHints({ link: '</>; ' }));
  show('hints-array', () => res.writeEarlyHints({ link: ['</a>; rel=x', 'bad'] }));
  show('head-char', () => res.writeHead(200, { foo: 'a\r\nb' }));
  show('head-wide', () => res.writeHead(200, { foo: 'ač' }));
  show('head-reason', () => res.writeHead(200, 'OK\r\nX: y'));
  res.statusMessage = 'bad\nmsg';
  show('head-implicit-reason', () => res.writeHead(200));
  res.statusMessage = 'OK';
  res.setHeader('Trailer', 'baz');
  show('head-trailer', () => res.writeHead(200, { 'Content-Length': '2' }));
  res.removeHeader('Trailer'); res.removeHeader('Content-Length');
  show('set-char', () => res.setHeader('x', 'a\r\nb'));
  res.write('abc');
  show('remove-after-sent', () => res.removeHeader('x'));
  res.end();
});
server.listen(0, () => {
  http.get({ port: server.address().port }, (r) => {
    r.resume();
    r.on('end', () => {
      server.close();
      const strict = http.createServer({ rejectNonStandardBodyWrites: true }, (req2, res2) => {
        res2.writeHead(204);
        show('body-not-allowed', () => res2.write('content'));
        res2.end();
      });
      strict.listen(0, () => {
        http.get({ port: strict.address().port }, (r2) => { r2.resume(); r2.on('end', () => strict.close()); });
      });
    });
  });
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"hints-type TypeError ERR_INVALID_ARG_TYPE The "hints" argument must be of type object. Received type string ('bad argument type')
hints-link TypeError ERR_INVALID_ARG_VALUE The argument 'hints' must be an array or string of format "</styles.css>; rel=preload; as=style". Received '</>; '
hints-array TypeError ERR_INVALID_ARG_VALUE The argument 'hints' must be an array or string of format "</styles.css>; rel=preload; as=style". Received 'bad'
head-char TypeError ERR_INVALID_CHAR Invalid character in header content ["foo"]
head-wide TypeError ERR_INVALID_CHAR Invalid character in header content ["foo"]
head-reason TypeError ERR_INVALID_CHAR Invalid character in statusMessage
head-implicit-reason TypeError ERR_INVALID_CHAR Invalid character in statusMessage
head-trailer Error ERR_HTTP_TRAILER_INVALID Trailers are invalid with this transfer encoding
set-char TypeError ERR_INVALID_CHAR Invalid character in header content ["x"]
remove-after-sent Error ERR_HTTP_HEADERS_SENT Cannot remove headers after they are sent to the client
body-not-allowed Error ERR_HTTP_BODY_NOT_ALLOWED Adding content for this request method or response status is not allowed.
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}
