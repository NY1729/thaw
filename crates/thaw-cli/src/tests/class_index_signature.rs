/// A class with an index signature (`[k: string]: V`) keeps its undeclared string keys in a hidden per-instance
/// dictionary: dynamic and literal reads/writes, key order, JSON/console output, enumeration, spread, delete, `in`,
/// freeze and inheritance behave like Node. The expected text is Node 22 running the same program.
fn run_index_signature_program(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = run_app(Command::new(&output).current_dir(&dir));
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn class_index_signature_access_and_enumeration_match_node() {
    run_index_signature_program(
        "class_index_signature_access",
        include_str!("class_index_signature/access.ts"),
        include_str!("class_index_signature/access.expected.txt"),
    );
}

#[test]
fn class_index_signature_generics_methods_and_nesting_match_node() {
    run_index_signature_program(
        "class_index_signature_usage",
        include_str!("class_index_signature/usage.ts"),
        include_str!("class_index_signature/usage.expected.txt"),
    );
}

#[test]
fn class_index_signature_inheritance_equality_and_integrity_match_node() {
    run_index_signature_program(
        "class_index_signature_shapes",
        include_str!("class_index_signature/shapes.ts"),
        include_str!("class_index_signature/shapes.expected.txt"),
    );
}
