/// Append-only registries make parallel PRs conflict, so a new test file is picked up by directory scan:
/// writes `$OUT_DIR/test_includes.rs` with one absolute-path `include!` per `src/tests/*.rs` (sorted
/// bytewise, so the list is deterministic). `src/tests.rs` includes that list into its one shared module.
fn main() {
    let dir = std::env::current_dir().unwrap().join("src/tests");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect::<Vec<_>>();
    files.sort();
    let list: String = files
        .iter()
        .map(|path| format!("include!({:?});\n", path.display().to_string()))
        .collect();
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("test_includes.rs");
    std::fs::write(out, list).unwrap();
}
