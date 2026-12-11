
#[test]
fn buffer_pushed_into_an_untyped_array_stays_a_buffer() {
    // Node prints the same lines: a Buffer pushed into `[]` is still a Buffer element.
    let source = r#"const a = [];
a.push(Buffer.from('zy'));
const e = a[0];
console.log(e.length, e[0], e[1], Buffer.isBuffer(e));
console.log(JSON.stringify(Buffer.concat(a).toString()));
const d = [];
d.push(Buffer.from('xx'), Buffer.from('yy'));
console.log(JSON.stringify(Buffer.concat(d).toString('utf8')), d[1].toString('hex'));
"#;
    assert_eq!(
        build_and_run_js("push_bytes_any", "main.mjs", source, None),
        "2 122 121 true\n\"zy\"\n\"xxyy\" 7979\n"
    );
}
