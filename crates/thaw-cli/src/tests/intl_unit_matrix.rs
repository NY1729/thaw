// Differential matrix for `style: "unit"` number formatting: every sanctioned unit plus compound units, in
// six locales, three unitDisplay widths and nine values. The expected text was recorded once from Node 22
// (`tests/fixtures/intl_units/gen.mjs`), so CI needs no Node. A row that still differs from Node is listed in
// `<locale>.mismatches.txt`; the test fails when the set of differing rows changes in either direction, so a fix
// shrinks the list and a regression grows it. `THAW_INTL_UNIT_MATRIX_UPDATE=1` rewrites the list.

fn intl_unit_matrix(locale: &str, kind: &str) {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/intl_units");
    let directory = std::env::temp_dir().join(format!("thaw-cli-intl-unit-{locale}{kind}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let output = directory.join("app");
    let built = build(
        &fixtures.join(format!("{locale}{kind}.ts")),
        &output,
        &[],
        &[],
        &[],
        &directory.join("registry"),
        &[],
    )
    ;
    // A program that does not build counts as every row differing, recorded as one `BUILD FAILED` line.
    let got = match built {
        Ok(_) => {
            let result = Command::new(&output).output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            String::from_utf8_lossy(&result.stdout).into_owned()
        }
        Err(error) => {
            eprintln!("{locale}{kind}: build failed: {error}");
            "BUILD FAILED\n".to_string()
        }
    };
    let want = std::fs::read_to_string(fixtures.join(format!("{locale}.node.txt"))).unwrap();
    let (got_lines, want_lines): (Vec<_>, Vec<_>) = (got.lines().collect(), want.lines().collect());
    let mut differing = String::new();
    if got_lines != ["BUILD FAILED"] {
        assert_eq!(got_lines.len(), want_lines.len(), "row count differs:\n{got}");
    } else {
        differing.push_str("BUILD FAILED\n");
    }
    for (g, w) in got_lines.iter().zip(&want_lines) {
        if g != w && got_lines.len() == want_lines.len() {
            let key = w.split(": ").next().unwrap();
            differing.push_str(&format!("{key}\n"));
            eprintln!("{locale} {key}\n  node: {w}\n  thaw: {g}");
        }
    }
    let list = fixtures.join(format!("{locale}{kind}.mismatches.txt"));
    if std::env::var_os("THAW_INTL_UNIT_MATRIX_UPDATE").is_some() {
        std::fs::write(&list, &differing).unwrap();
    }
    let recorded = std::fs::read_to_string(&list).unwrap_or_default();
    let _ = std::fs::remove_dir_all(directory);
    assert_eq!(
        differing, recorded,
        "the rows that differ from Node changed for {locale}; if this is a fix, rerun with THAW_INTL_UNIT_MATRIX_UPDATE=1"
    );
}

#[test]
fn intl_unit_matrix_en_us() {
    intl_unit_matrix("en-US", "");
}

#[test]
fn intl_unit_matrix_en_us_number_format() {
    intl_unit_matrix("en-US", ".nf");
}

#[test]
fn intl_unit_matrix_en_us_engine() {
    intl_unit_matrix("en-US", ".dyn");
}

#[test]
fn intl_unit_matrix_de_de() {
    intl_unit_matrix("de-DE", "");
}

#[test]
fn intl_unit_matrix_de_de_number_format() {
    intl_unit_matrix("de-DE", ".nf");
}

#[test]
fn intl_unit_matrix_de_de_engine() {
    intl_unit_matrix("de-DE", ".dyn");
}

#[test]
fn intl_unit_matrix_ja() {
    intl_unit_matrix("ja", "");
}

#[test]
fn intl_unit_matrix_ja_number_format() {
    intl_unit_matrix("ja", ".nf");
}

#[test]
fn intl_unit_matrix_ja_engine() {
    intl_unit_matrix("ja", ".dyn");
}

#[test]
fn intl_unit_matrix_ar() {
    intl_unit_matrix("ar", "");
}

#[test]
fn intl_unit_matrix_ar_number_format() {
    intl_unit_matrix("ar", ".nf");
}

#[test]
fn intl_unit_matrix_ar_engine() {
    intl_unit_matrix("ar", ".dyn");
}

#[test]
fn intl_unit_matrix_hi() {
    intl_unit_matrix("hi", "");
}

#[test]
fn intl_unit_matrix_hi_number_format() {
    intl_unit_matrix("hi", ".nf");
}

#[test]
fn intl_unit_matrix_hi_engine() {
    intl_unit_matrix("hi", ".dyn");
}

#[test]
fn intl_unit_matrix_pt_br() {
    intl_unit_matrix("pt-BR", "");
}

#[test]
fn intl_unit_matrix_pt_br_number_format() {
    intl_unit_matrix("pt-BR", ".nf");
}

#[test]
fn intl_unit_matrix_pt_br_engine() {
    intl_unit_matrix("pt-BR", ".dyn");
}
