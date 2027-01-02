use std::hash::{Hash, Hasher};
use std::path::Path;

fn hash_tree(path: &Path, hasher: &mut impl Hasher) {
    let mut entries = std::fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    for entry in entries {
        entry.strip_prefix("../..").unwrap_or(&entry).hash(hasher);
        if entry.file_name().is_some_and(|n| n == "target") {
            continue;
        }
        if entry.is_dir() {
            hash_tree(&entry, hasher);
        } else {
            std::fs::read(entry).unwrap().hash(hasher);
        }
    }
}

/// Append-only registries make parallel PRs conflict, so a new test file is picked up by directory scan:
/// writes `$OUT_DIR/test_includes.rs` with one absolute-path `include!` per `src/tests/*.rs` (sorted, so
/// the list is deterministic). `src/tests.rs` includes that list into its one shared module.
fn generate_test_includes() {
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
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("test_includes.rs");
    std::fs::write(out, list).unwrap();
}

fn main() {
    generate_test_includes();
    let root = Path::new("../..");
    let inputs = [
        "Cargo.lock",
        "Cargo.toml",
        "crates/thaw-arena",
        "crates/thaw-icu-data",
        "crates/thaw-intl",
        "crates/thaw-runtime",
        "crates/thaw-std",
        "crates/thaw-jit",
        "crates/thaw-js",
        "crates/thaw-v8",
        "crates/thaw-sqlite",
        "crates/thaw-parser",
        "crates/thaw-rt-dylib",
        "crates/thaw-napi",
    ];
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for input in inputs {
        let path = root.join(input);
        println!("cargo:rerun-if-changed={}", path.display());
        if path.is_dir() {
            hash_tree(&path, &mut hasher);
        } else {
            input.hash(&mut hasher);
            std::fs::read(path).unwrap().hash(&mut hasher);
        }
    }
    for name in ["TARGET", "RUSTC", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"] {
        std::env::var(name).unwrap_or_default().hash(&mut hasher);
    }
    println!(
        "cargo:rustc-env=THAW_RUNTIME_FINGERPRINT={:016x}",
        hasher.finish()
    );
    // Compiler build id: a content hash of every workspace crate (not the runtime subset alone), so the
    // object cache hits across rebuilds of identical sources and never on a path-only or mtime-only key.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let crates = root.join("crates");
    println!("cargo:rerun-if-changed={}", crates.display());
    hash_tree(&crates, &mut hasher);
    for name in ["Cargo.lock", "Cargo.toml"] {
        std::fs::read(root.join(name)).unwrap().hash(&mut hasher);
    }
    for name in [
        "TARGET",
        "RUSTC",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "PROFILE",
    ] {
        std::env::var(name).unwrap_or_default().hash(&mut hasher);
    }
    println!(
        "cargo:rustc-env=THAW_HOST_TARGET={}",
        std::env::var("TARGET").unwrap_or_default()
    );
    println!("cargo:rustc-env=THAW_COMPILER_ID={:016x}", hasher.finish());
}
