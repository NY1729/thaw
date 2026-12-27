//! Each script in `cases/` prints what Node printed (`.out`, made with `node case.js > case.out`), also when the
//! heap collects at every allocation.

#[test]
fn cases_print_what_node_prints() {
    // the dates case prints local times
    std::env::set_var("TZ", "UTC");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    let mut ran = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "js") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let want = std::fs::read_to_string(path.with_extension("out")).unwrap();
        // interpreted, compiled at once, and compiled once hot
        let (never, eager, hot) = (None, Some(0), Some(thaw_core::HOT));
        for (stress, jit) in [
            (false, never),
            (false, eager),
            (false, hot),
            (true, never),
            (true, eager),
        ] {
            let got = thaw_core::run_script(&source, stress, jit);
            assert_eq!(got.error, None, "{path:?} stress={stress} jit={jit:?}");
            assert_eq!(got.out, want, "{path:?} stress={stress} jit={jit:?}");
        }
        ran += 1;
    }
    assert!(ran >= 5, "no cases found");
}

#[test]
fn what_is_not_compiled_yet_says_so() {
    let source = "async function* f() {}";
    let got = thaw_core::run_script(source, false, Some(thaw_core::HOT));
    assert!(
        got.error
            .as_ref()
            .is_some_and(|e| e.starts_with("unsupported: ")),
        "{source}: {:?}",
        got.error
    );
}
