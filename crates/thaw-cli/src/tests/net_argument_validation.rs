// Node's own validation errors (code, name and message) for net arguments. Expected output from node 22.
#[test]
fn net_argument_errors_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-net_argument_errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    let source = r#"import net from 'net';
const show = (f) => { try { f(); console.log('no throw'); } catch (e) { console.log(e.name, e.code, e.message); } };
show(() => net.connect());
show(() => net.connect({}));
show(() => net.connect({ port: 8080, objectMode: true }));
show(() => net.connect({ port: 8080, host: ['x'] }));
show(() => net.connect({ port: 8080, host: 'a\u0000b' }));
show(() => net.connect({ port: 0, localAddress: 'foobar' }));
show(() => net.connect({ port: 0, lookup: 1 }));
show(() => net.connect({ port: 8080, autoSelectFamilyAttemptTimeout: 0 }));
show(() => net.createServer(0));
show(() => net.createServer().listen(2 ** 32 - 1));
show(() => net.createServer().listen({ port: 0, signal: 'x' }));
show(() => new net.Socket().setTimeout(-1));
show(() => new net.Socket().setTimeout(1, 'f'));
show(() => new net.Socket().write(null));
show(() => new net.Socket().write(1));
show(() => net.setDefaultAutoSelectFamilyAttemptTimeout(0));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        r#"TypeError ERR_MISSING_ARGS The "options" or "port" or "path" argument must be specified
TypeError ERR_MISSING_ARGS The "options" or "port" or "path" argument must be specified
TypeError ERR_INVALID_ARG_VALUE The property 'options.objectMode' is not supported. Received true
TypeError ERR_INVALID_ARG_TYPE The "options.host" property must be of type string. Received an instance of Array
TypeError ERR_INVALID_ARG_VALUE The property 'options.host' must be a string without null bytes. Received 'a\x00b'
TypeError ERR_INVALID_IP_ADDRESS Invalid IP address: foobar
TypeError ERR_INVALID_ARG_TYPE The "options.lookup" property must be of type function. Received type number (1)
RangeError ERR_OUT_OF_RANGE The value of "options.autoSelectFamilyAttemptTimeout" is out of range. It must be >= 1 && <= 2147483647. Received 0
TypeError ERR_INVALID_ARG_TYPE The "options" argument must be of type object. Received type number (0)
RangeError ERR_SOCKET_BAD_PORT options.port should be >= 0 and < 65536. Received type number (4294967295).
TypeError ERR_INVALID_ARG_TYPE The "options.signal" property must be an instance of AbortSignal. Received type string ('x')
RangeError ERR_OUT_OF_RANGE The value of "msecs" is out of range. It must be a non-negative finite number. Received -1
TypeError ERR_INVALID_ARG_TYPE The "callback" argument must be of type function. Received type string ('f')
TypeError ERR_STREAM_NULL_VALUES May not write null values to stream
TypeError ERR_INVALID_ARG_TYPE The "chunk" argument must be of type string or an instance of Buffer, TypedArray, or DataView. Received type number (1)
RangeError ERR_OUT_OF_RANGE The value of "value" is out of range. It must be >= 1 && <= 2147483647. Received 0
"#
    );
    let _ = std::fs::remove_dir_all(dir);
}
