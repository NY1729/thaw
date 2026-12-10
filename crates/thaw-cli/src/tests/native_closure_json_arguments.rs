#[test]
fn request_options_holding_an_agent_survive_the_call() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-request_options_agent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"import http from 'http';
const server = http.createServer((req, res) => {
  res.end(String(req.socket.remotePort));
});
function makeRequest(url, agent, callback) {
  http.request(url, { agent }, (res) => {
    let data = '';
    res.setEncoding('ascii');
    res.on('data', (c) => { data += c; });
    res.on('end', () => { process.nextTick(callback, data); });
  }).end();
}
server.listen(0, () => {
  const url = `http://localhost:${server.address().port}`;
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  makeRequest(url, agent, (first) => {
    makeRequest(url, agent, (second) => {
      console.log('same port', first === second);
      server.close();
      agent.destroy();
    });
  });
});
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(String::from_utf8_lossy(&result.stdout), "same port true\n");
    let _ = std::fs::remove_dir_all(dir);
}
