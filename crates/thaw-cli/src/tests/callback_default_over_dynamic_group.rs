// A callback parameter with a string default over a dynamic (any) value, such as an optional regex group, unboxes the
// value instead of failing the build. Expected output was produced by Node 22 running the same program.
#[test]
fn replace_callback_default_parameter_over_an_optional_group() {
    let source = r#"console.log('ab'.replace(/(a)(x)?/g, (_, k, b = '') => k + b + '|'));
console.log('a-x'.replace(/(\w)-(\w)?/g, (_, first, second = '?') => first + second));
"#;
    assert_eq!(
        build_and_run_js("callback_default_group", "main.mjs", source, None),
        "a|b\nax\n"
    );
}
