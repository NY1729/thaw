// `JSON.parse` of a decimal gives the nearest f64 (serde_json `float_roundtrip`), so a large integer-valued float or a
// number at the 1e21 exponent boundary prints back as Number::toString prints it. The program is in `jsonnum/`; its
// expected text is what Node 22 prints for the same program (`node --experimental-strip-types`, trailing `main();`).

#[test]
fn json_number_roundtrip_contract_large_floats_and_the_1e21_boundary_match_node() {
    let source = include_str!("jsonnum/number_cases.ts");
    let expected = include_str!("jsonnum/number_expected.txt");
    let got = compile_and_run(source, "json_number_roundtrip_cases");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), expected.lines().collect());
    let mut bad = Vec::new();
    for index in 0..got.len().max(want.len()) {
        let (a, b) = (got.get(index).copied().unwrap_or("<missing>"), want.get(index).copied().unwrap_or("<missing>"));
        if a != b {
            bad.push(format!("line {index}\n  got:  {a}\n  node: {b}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
