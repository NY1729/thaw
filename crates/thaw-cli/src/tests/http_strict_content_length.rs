// `response.strictContentLength`: a body that disagrees with the `Content-Length` header throws, and a failed
// `write`/`end` leaves the response as it was. Expected output from node 22.
#[test]
fn http_strict_content_length_matches_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-http_strict_content_length-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"import http from 'http';
const show = (label, f) => { try { f(); console.log(label, 'no throw'); } catch (e) { console.log(label, e.name, e.code, e.message); } };
let n = 0;
const server = http.createServer((req, res) => {
  const which = n++;
  res.strictContentLength = true;
  if (which === 0) {
    res.setHeader('Content-Length', 5);
    res.write('hello');
    show('more', () => res.write('a'));
    res.end();
  } else if (which === 1) {
    res.setHeader('Content-Length', 5);
    res.write('a');
    show('fewer', () => res.end('aaa'));
    res.end('aaaa');
  } else if (which === 2) {
    res.write('helloaa');
    res.end('ending');
  } else if (which === 3) {
    res.setHeader('content-length', '5');
    res.end('12345');
  } else if (which === 4) {
    res.setHeader('Content-Length', 5);
    res.write('ab');
    show('end-none', () => res.end());
    res.end('cde');
  } else {
    res.end('done');
  }
});
server.listen(0, () => {
  const get = (i) => new Promise((resolve) => http.get({ port: server.address().port }, (r) => { let b = ''; r.on('data', (c) => b += c); r.on('end', () => { console.log('body', i, JSON.stringify(b)); resolve(); }); }));
  (async () => { for (let i = 0; i < 6; i++) await get(i); server.close(); })();
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"more Error ERR_HTTP_CONTENT_LENGTH_MISMATCH Response body's content-length of 6 byte(s) does not match the content-length of 5 byte(s) set in header
body 0 "hello"
fewer Error ERR_HTTP_CONTENT_LENGTH_MISMATCH Response body's content-length of 4 byte(s) does not match the content-length of 5 byte(s) set in header
body 1 "aaaaa"
body 2 "helloaaending"
body 3 "12345"
end-none Error ERR_HTTP_CONTENT_LENGTH_MISMATCH Response body's content-length of 2 byte(s) does not match the content-length of 5 byte(s) set in header
body 4 "abcde"
body 5 "done"
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}
