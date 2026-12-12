
#[test]
fn stream_argument_validation_matches_node() {
    // Node prints the same: invalid encodings and highWaterMark values throw coded errors, missing _write/_transform
    // throw synchronously, and a Transform with its own `final` still runs `flush`.
    let source = r#"import { Readable, Writable, Transform } from 'node:stream';
const show = (label, f) => { try { f(); console.log(label, 'no throw'); } catch (e) { console.log(label, e.name, e.code, e.message); } };
show('readable encoding', () => new Readable({ read() {}, defaultEncoding: 'my invalid encoding' }));
show('writable encoding', () => new Writable({ write() {}, defaultEncoding: 'nope' }));
for (const bad of [true, '5', -5, 1.5]) show('hwm ' + String(bad), () => new Readable({ highWaterMark: bad }));
show('writable hwm', () => new Writable({ highWaterMark: 'x' }));
const hex = new Readable({ read() {}, defaultEncoding: 'hex' });
hex.push('ab');
hex.on('data', (chunk) => console.log('hex', chunk.toString('hex')));
show('write unknown encoding', () => new Writable({ decodeStrings: false, write() {} }).write('asd', 'noencoding'));
show('writable _write missing', () => new Writable().end(Buffer.from('x')));
show('transform _transform missing', () => new Transform().end(Buffer.from('x')));
let calls = [];
const t = new Transform({ transform(c, e, n) { n(); }, flush(n) { calls.push('flush'); n(); }, final(n) { calls.push('final'); n(); } });
t.end(Buffer.from('x')); t.resume();
t.on('finish', () => console.log('final+flush', calls.slice().sort().join()));
"#;
    assert_eq!(
        build_and_run_js("stream_argument_validation", "main.mjs", source, None),
        r#"readable encoding TypeError ERR_UNKNOWN_ENCODING Unknown encoding: my invalid encoding
writable encoding TypeError ERR_UNKNOWN_ENCODING Unknown encoding: nope
hwm true TypeError ERR_INVALID_ARG_VALUE The property 'options.highWaterMark' is invalid. Received true
hwm 5 TypeError ERR_INVALID_ARG_VALUE The property 'options.highWaterMark' is invalid. Received '5'
hwm -5 TypeError ERR_INVALID_ARG_VALUE The property 'options.highWaterMark' is invalid. Received -5
hwm 1.5 TypeError ERR_INVALID_ARG_VALUE The property 'options.highWaterMark' is invalid. Received 1.5
writable hwm TypeError ERR_INVALID_ARG_VALUE The property 'options.highWaterMark' is invalid. Received 'x'
write unknown encoding TypeError ERR_UNKNOWN_ENCODING Unknown encoding: noencoding
writable _write missing Error ERR_METHOD_NOT_IMPLEMENTED The _write() method is not implemented
transform _transform missing Error ERR_METHOD_NOT_IMPLEMENTED The _transform() method is not implemented
hex ab
final+flush final,flush
"#
    );
}
