//! Append-only registries make parallel PRs conflict, so the unit-test modules are found by directory scan:
//! writes `$OUT_DIR/test_mods.rs` with a `#[path] mod <name>;` per `src/*_tests.rs` (sorted, deterministic),
//! except names `src/lib.rs` already declares by hand (those need a special cfg or path).
use std::path::Path;

fn main() {
    let src = std::env::current_dir().unwrap().join("src");
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed=build.rs");
    let lib = std::fs::read_to_string(src.join("lib.rs")).unwrap();
    let mut names = std::fs::read_dir(&src)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            let stem = path.file_stem()?.to_str()?.to_string();
            (path.extension()? == "rs" && stem.ends_with("_tests")).then_some(stem)
        })
        .filter(|name| !lib.contains(&format!("\nmod {name};")))
        .collect::<Vec<_>>();
    names.sort();
    let list: String = names
        .iter()
        .map(|name| {
            let path = src.join(format!("{name}.rs"));
            format!("#[path = {:?}]\nmod {name};\n", path.display().to_string())
        })
        .collect();
    std::fs::write(
        Path::new(&std::env::var("OUT_DIR").unwrap()).join("test_mods.rs"),
        list,
    )
    .unwrap();
}
