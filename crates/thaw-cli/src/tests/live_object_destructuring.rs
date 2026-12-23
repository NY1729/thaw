// Object patterns destructure a live (host) object by reading its properties, in bindings, callback
// parameters and assignments. Expected output was produced by Node 22 running the same program.
#[test]
fn object_patterns_destructure_live_objects() {
    let source = r#"import events from 'events';
const emitter = new events.EventEmitter();
emitter.on('x', ({ n, m = 7 }, extra) => console.log(n, m, extra));
emitter.emit('x', { n: 1 }, 'z');
const source = new URL('http://h.example:8/path?x=1');
const { hostname, port, pathname: path = 'none' } = source;
console.log(hostname, port, path);
let host, at;
({ hostname: host, port: at } = source);
console.log(host, at);
const channel = new MessageChannel();
channel.port1.onmessage = ({ data }) => {
  const { a, b: renamed, c = 'dflt', ...rest } = data;
  console.log(a, renamed, c, rest);
  channel.port1.close();
};
channel.port2.postMessage({ a: 1, b: 'two', d: 4, e: [5] });
"#;
    assert_eq!(
        build_and_run_js("live_object_destructuring", "main.mjs", source, None),
        "1 7 z\nh.example 8 /path\nh.example 8\n1 two dflt { d: 4, e: [ 5 ] }\n"
    );
}
