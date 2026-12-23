// JavaScript: a parameter typed by its default must not convert an argument of another type
// (`null` became the default, `'z'` NaN, `{}` "[object Object]").

#[test]
fn defaulted_javascript_parameters_keep_the_argument_they_get() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-default_param_widening-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.js");
    // direct calls, a function used as a value, a callback, a spread, an argument from a function
    // only called through a value, and a uniformly typed one.
    let source = r#"function fam(a, f = 'ipv4') { console.log(a, f); }
[1, null, undefined].forEach((i) => fam('direct', i));
function num(n = 5) { console.log(n, typeof n); }
[1, null, 'z', {}].forEach((i) => num(i));
function lit(s = 'd') { console.log(s); }
lit(null); lit(3); lit({ k: 1 }); lit(); lit(undefined); lit('s');
function flag(b = true) { console.log(b); }
flag(0); flag();
function viaValue(x = 'v') { console.log(x); }
const h = viaValue;
h(null); h(7); h();
function passed(x = 2) { console.log(x); }
[null, 'q'].forEach(passed);
function spread(x = 'sp') { console.log(x); }
const args = [null]; spread(...args);
function outer(v) { inner(v); }
function inner(x = 'in') { console.log(x); }
const o = outer; o(null); o(9);
function uniform(n = 1) { return n * 2; }
console.log(uniform(), uniform(21), uniform(undefined));
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "direct 1\ndirect null\ndirect ipv4\n1 number\nnull object\nz string\n{} object\nnull\n3\n{ k: 1 }\nd\nd\ns\n0\ntrue\nnull\n7\nv\nnull\nq\nnull\nnull\n9\n2 42 2\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
