// A computed key that is a live JavaScript value follows ToPropertyKey: a symbol stays a symbol (read
// back, not listed by `Object.keys`), anything else is its string. Expected output was produced by Node 22.
#[test]
fn live_symbols_stay_symbols_as_computed_keys() {
    let source = r#"import events from 'events';
const unique = events.errorMonitor, registered = events.captureRejectionSymbol;
const o = JSON.parse('{"a":1}');
o[unique] = 'u'; o[registered] = 'r';
console.log(o[unique], o[registered], Object.keys(o), JSON.stringify(o));
const emitter = new events.EventEmitter();
emitter[unique] = 2; emitter[registered] = 3;
console.log(emitter[unique], emitter[registered]);
console.log(Object.keys(emitter).includes(String(unique)), Object.keys(emitter).includes(String(registered)));
const box = JSON.parse('[]'); box.push(Symbol('n'), 'plain');
o[box[0]] = 5; o[box[1]] = 4;
console.log(o[box[0]], o.plain, Object.keys(o));
"#;
    assert_eq!(
        build_and_run_js("live_symbol_property_keys", "main.mjs", source, None),
        "u r [ 'a' ] {\"a\":1}\n2 3\nfalse false\n5 4 [ 'a', 'plain' ]\n"
    );
}
