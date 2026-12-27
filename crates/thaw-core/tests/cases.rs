//! Each script in `cases/` prints what Node printed (`.out`, made with `node case.js > case.out`), also when the
//! heap collects at every allocation.

#[test]
fn cases_print_what_node_prints() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    let mut ran = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "js") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let want = std::fs::read_to_string(path.with_extension("out")).unwrap();
        for (stress, jit) in [(false, false), (false, true), (true, false), (true, true)] {
            let got = thaw_core::run_script(&source, stress, jit);
            assert_eq!(got.error, None, "{path:?} stress={stress} jit={jit}");
            assert_eq!(got.out, want, "{path:?} stress={stress} jit={jit}");
        }
        ran += 1;
    }
    assert!(ran >= 5, "no cases found");
}

#[test]
fn what_is_not_compiled_yet_says_so() {
    for source in [
        "class A { #x = 1 }",
        "async function f() {}",
        "function* g() {}",
        "[1, , 2];",
        "let re = /a/;",
    ] {
        let got = thaw_core::run_script(source, false, true);
        assert!(
            got.error
                .as_ref()
                .is_some_and(|e| e.starts_with("unsupported: ")),
            "{source}: {:?}",
            got.error
        );
    }
}
