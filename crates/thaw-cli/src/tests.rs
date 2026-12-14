use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn compatibility_manifest_detects_expectation_changes() {
    let dir = std::env::temp_dir().join(format!("thaw-compat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("cases.json");
    std::fs::write(
        &manifest,
        r#"{"cases":[{"name":"primitive","expect":"supported","source":"function main(): void {}"}]}"#,
    )
    .unwrap();
    assert!(run_compat(&[manifest.to_string_lossy().into_owned()]).is_ok());
    std::fs::write(
        &manifest,
        r#"{"cases":[{"name":"regression","expect":"unsupported","source":"function main(): void {}"}]}"#,
    )
    .unwrap();
    assert!(run_compat(&[manifest.to_string_lossy().into_owned()]).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn compatibility_commands_are_bounded_by_a_timeout() {
    let output = command_output_with_timeout(
        Command::new("sh").args(["-c", "printf ok"]),
        Duration::from_secs(1),
        None,
    )
    .unwrap();
    assert_eq!(output.stdout, b"ok");
    let output = command_output_with_timeout(
        &mut Command::new("cat"),
        Duration::from_secs(5),
        Some(b"piped"),
    )
    .unwrap();
    assert_eq!(output.stdout, b"piped");
    let output = command_output_with_timeout(
        Command::new("sh").args(["-c", "yes x | head -c 100000; yes y | head -c 100000 >&2"]),
        Duration::from_secs(5),
        None,
    )
    .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), 100000);
    assert_eq!(output.stderr.len(), 100000);
    let start = Instant::now();
    assert!(command_output_with_timeout(
        Command::new("sh").args(["-c", "sleep 5 & exit 0"]),
        Duration::from_millis(50),
        None,
    )
    .unwrap_err()
    .contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(2));
    let partial = command_output_with_timeout(
        Command::new("sh").args([
            "-c",
            "printf 'partial-stdout-marker\\n'; printf 'partial-stderr-marker\\n' >&2; sleep 5",
        ]),
        Duration::from_secs(1),
        None,
    )
    .unwrap_err();
    assert!(partial.contains("timed out"));
    assert!(partial.contains("partial-stdout-marker"));
    assert!(partial.contains("partial-stderr-marker"));

    let large_tail = command_output_with_timeout(
        Command::new("sh").args([
            "-c",
            "head -c 16384 /dev/zero | tr '\\000' x; printf 'stdout-tail-marker\\n'; head -c 16384 /dev/zero | tr '\\000' y >&2; printf 'stderr-tail-marker\\n' >&2; sleep 5",
        ]),
        Duration::from_secs(1),
        None,
    )
    .unwrap_err();
    assert!(large_tail.contains("stdout (truncated to last 8192 bytes)"));
    assert!(large_tail.contains("stderr (truncated to last 8192 bytes)"));
    assert!(large_tail.contains("stdout-tail-marker"));
    assert!(large_tail.contains("stderr-tail-marker"));
    assert!(large_tail.len() < 20_000);
}

/// `thaw completeness`'s composite index must stay consistent with the
/// TypeScript manifest it is derived from: no regressed expectations, a
/// non-empty measured set, and a bounded percentage. Reads the real
/// manifest from the repository root (found by walking up from the crate
/// directory), matching how the command is actually invoked.
#[test]
fn completeness_report_matches_the_typescript_manifest() {
    let report = completeness_report(false).unwrap();
    let typescript = &report["typescript"];
    assert_eq!(typescript["bugs"], 0, "{report}");
    let supported = typescript["supported"].as_u64().unwrap();
    let unsupported = typescript["unsupported"].as_u64().unwrap();
    assert!(supported + unsupported > 0, "{report}");
    let coverage = typescript["coveragePercent"].as_f64().unwrap();
    assert!((0.0..=100.0).contains(&coverage), "{report}");
    assert_eq!(percentage(0, 0), 0.0);
    assert_eq!(percentage(1, 4), 25.0);
    assert!(report["indexPercent"].as_f64().unwrap() > 0.0, "{report}");
}

include!("tests/static_build.rs");

include!("tests/acceptance.rs");

include!("tests/module_graph.rs");

include!("tests/registry_jit_aggregates.rs");
include!("tests/registry_jit_primitives.rs");
include!("tests/registry_runtime.rs");
include!("tests/shadow_fixes.rs");
include!("tests/audit2_async_streams.rs");
include!("tests/string_repeat_fixes.rs");
include!("tests/http_response_bytes.rs");
include!("tests/buffer_holes5_tests.rs");
include!("tests/failure_conformance_builds.rs");
include!("tests/bytes_identity_tests.rs");
include!("tests/bytes_fs_crypto_process.rs");
include!("tests/registry_fallback.rs");
include!("tests/thaw_js_routing.rs");
include!("tests/thaw_js_free_fn_return.rs");
include!("tests/thaw_js_union_promise_return.rs");
include!("tests/thaw_js_routing_callbacks.rs");
include!("tests/thaw_js_union_object_param.rs");
include!("tests/thaw_js_worker_threads.rs");
include!("tests/thaw_js_stream_web.rs");
include!("tests/native_timers_mixed.rs");
include!("tests/xrealm_batch2.rs");
include!("tests/stream_read_size.rs");
include!("tests/symbol_in_any.rs");
include!("tests/symbol_realm.rs");
include!("tests/symbol_map_keys.rs");
include!("tests/buffer_offset_fixes.rs");
include!("tests/js_value_unary_minus.rs");

include!("tests/non_finite_class_call.rs");
include!("tests/json_stringify_fast.rs");
include!("tests/regex_lone_surrogate.rs");
include!("tests/inline_array_slot.rs");
include!("tests/legacy_buffer_dynamic_call.rs");

include!("tests/ffi_metadata.rs");

include!("tests/native_addons.rs");

include!("tests/shared_libs.rs");

#[test]
fn prepared_runtime_variants_have_stable_names() {
    assert_eq!(staticlib_variant(false, &[]), "default");
    assert_eq!(staticlib_variant(true, &[]), "minimal");
    assert_eq!(
        staticlib_variant(true, &["engine-thaw-js", "tls"]),
        "engine-thaw-js-tls"
    );
}

/// `new Intl.Locale(...)`/`new Intl.PluralRules(...)` -- dotted-
/// namespace `new` expressions -- compile via thaw-hir's dotted-
/// constructible allow-list (`crates/thaw-hir/src/lower/expressions/
/// lowering.rs`, extended alongside `Intl.DateTimeFormat`/
/// `NumberFormat`/`ListFormat` for M3/M8/M9/M10/M11 of docs/design/
/// intl-polyfill.md's "Real CLDR data via icu4x" plan), and the
/// resulting binary really links the thaw-intl runtime with the `intl` feature
/// on (`source_uses_intl` detects the literal class names in this
/// program's own source) -- an end-to-end build, not just a
/// compile-time check, since the feature-detection and the actual
/// classes only come together at this level, not in thaw-llvm's simpler
/// `compile_and_run` test harness (which builds with default features only). One build covers all four classes'
/// allow-list entries rather than paying the ~50s build cost each time.
///
/// `Intl.Segmenter`'s check here only calls `resolvedOptions()`, not
/// `segment(text)`'s actual iteration -- iterating a plain custom
/// `[Symbol.iterator]`-protocol object (what `segment()` returns)
/// through native-compiled `for...of` produced zero iterations, and
/// `Array.from(iterable, mapFn)` on the same object rejected it
/// outright ("requires a homogeneous array, string, Map, or Set, got
/// Json") -- two real, general native-compiler gaps in custom-iterable
/// support, unrelated to `Intl.Segmenter`'s own correctness (already
/// proven via the interpreted-thaw-js-level cross-check against real
/// Node in thaw-js's own tests). Not chased
/// further here, out of scope for this milestone.
#[test]
fn compiles_and_runs_a_program_that_constructs_new_intl_classes() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-intl-locale-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "function main(): void {\n\
           const locale = new Intl.Locale('ja', { calendar: 'japanese' });\n\
           console.log(locale.baseName, locale.toString(), locale.language);\n\
           const plurals = new Intl.PluralRules('ar');\n\
           console.log(plurals.select(3));\n\
           const collator = new Intl.Collator('en');\n\
           console.log(collator.compare('a', 'b') < 0);\n\
           const segmenter = new Intl.Segmenter('en', { granularity: 'word' });\n\
           console.log(segmenter.resolvedOptions().granularity);\n\
           const rtf = new Intl.RelativeTimeFormat('en');\n\
           console.log(rtf.format(-1, 'day'));\n\
         }\n",
    )
    .unwrap();
    build(
        &input,
        &output,
        &[],
        &[],
        &[],
        &directory.join("registry"),
        &[],
    )
    .unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "ja ja-u-ca-japanese ja\nfew\ntrue\nword\n1 day ago\n"
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn path_builtin_named_values_compile_with_default_and_subpath_imports() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-path-exports-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "import path, { posix as pathPosix, win32 as pathWin32 } from 'path';\n\
         import nodePath, { posix as nodePosix, win32 as nodeWin32, join as nodeJoin } from 'node:path';\n\
         import posixPath, { posix as barePosixPosix, win32 as barePosixWin32 } from 'path/posix';\n\
         import nodePosixPath, { posix as nodePosixSubpathPosix, win32 as nodePosixSubpathWin32, join as nodePosixJoin } from 'node:path/posix';\n\
         import win32Path, { posix as bareWin32Posix, win32 as bareWin32Win32 } from 'path/win32';\n\
         import nodeWin32Path, { posix as nodeWin32SubpathPosix, win32 as nodeWin32SubpathWin32, join as nodeWin32Join } from 'node:path/win32';\n\
         function main(): void {\n\
           console.log(JSON.stringify([path === pathPosix, path.posix === pathPosix, path.win32 === pathWin32, path === nodePath, pathPosix === nodePosix, pathWin32 === nodeWin32]));\n\
           console.log(JSON.stringify([posixPath === pathPosix, barePosixPosix === pathPosix, barePosixWin32 === pathWin32, nodePosixPath === pathPosix, nodePosixSubpathPosix === pathPosix, nodePosixSubpathWin32 === pathWin32]));\n\
           console.log(JSON.stringify([win32Path === pathWin32, bareWin32Posix === pathPosix, bareWin32Win32 === pathWin32, nodeWin32Path === pathWin32, nodeWin32SubpathPosix === pathPosix, nodeWin32SubpathWin32 === pathWin32]));\n\
           console.log(JSON.stringify([nodePosix.posix === nodePosix, nodePosix.win32 === nodeWin32, nodeWin32.posix === nodePosix, nodeWin32.win32 === nodeWin32]));\n\
           console.log(JSON.stringify([nodeJoin('a', 'b'), nodePosixJoin('a', 'b'), nodeWin32Join('a', 'b'), nodePosix.join('a', 'b'), nodeWin32.join('a', 'b')]));\n\
         }\n",
    )
    .unwrap();
    build(
        &input,
        &output,
        &[],
        &[],
        &[],
        &directory.join("registry"),
        &[],
    )
    .unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "[true,true,true,true,true,true]\n\
         [true,true,true,true,true,true]\n\
         [true,true,true,true,true,true]\n\
         [true,true,true,true]\n\
         [\"a/b\",\"a/b\",\"a\\\\b\",\"a/b\",\"a\\\\b\"]\n"
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn install_uses_the_project_directory() {
    let command = npm_install_command(Path::new("web"));
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["install", "--prefix", "web"]
    );
}

#[test]
fn install_requires_a_package_manifest() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-install-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let error = run_install(&[directory.display().to_string()]).unwrap_err();
    assert!(error.contains("does not contain package.json"));
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn add_installs_named_packages_into_the_project() {
    let packages = ["zod".into(), "nanoid@5".into()];
    let command = npm_add_command(&packages, Path::new("api"));
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["install", "--prefix", "api", "zod", "nanoid@5"]
    );
}

#[test]
fn external_native_sidecars_replace_stale_contents() {
    let root = std::env::temp_dir().join(format!("thaw-sidecar-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let output = root.join("app");
    let scratch = BuildScratch::new(&output).unwrap();
    let (staging, destination) = external_native_directories(&output, &scratch).unwrap();
    std::fs::create_dir_all(staging.join("pkg")).unwrap();
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(&output, "old program").unwrap();
    std::fs::write(scratch.path.join("program"), "new program").unwrap();
    std::fs::write(staging.join("pkg/native.node"), "new").unwrap();
    std::fs::write(destination.join("obsolete.node"), "old").unwrap();
    publish_build_artifacts(&scratch, &output, Some(&(staging, destination.clone()))).unwrap();
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "new program");
    assert!(destination.join("pkg/native.node").is_file());
    assert!(!destination.join("obsolete.node").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn build_publication_rolls_back_executable_and_sidecar_together() {
    let root = std::env::temp_dir().join(format!("thaw-publish-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let output = root.join("app");
    std::fs::write(&output, "old program").unwrap();
    std::fs::write(root.join("app.o"), "user object").unwrap();
    let scratch = BuildScratch::new(&output).unwrap();
    assert_ne!(scratch.path.join("input.o"), root.join("app.o"));
    let (staging, destination) = external_native_directories(&output, &scratch).unwrap();
    std::fs::write(staging.join("new.node"), "new addon").unwrap();
    std::fs::create_dir_all(&destination).unwrap();
    std::fs::write(destination.join("old.node"), "old addon").unwrap();
    // With no staged program, its final rename fails after native promotion.
    assert!(
        publish_build_artifacts(&scratch, &output, Some(&(staging, destination.clone()))).is_err()
    );
    assert_eq!(std::fs::read_to_string(&output).unwrap(), "old program");
    assert!(destination.join("old.node").is_file());
    assert!(!destination.join("new.node").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("app.o")).unwrap(),
        "user object"
    );
    drop(scratch);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn object_extension_output_is_published_from_a_distinct_intermediate() {
    let root = std::env::temp_dir().join(format!("thaw-output-o-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let output = root.join("app.o");
    let scratch = BuildScratch::new(&output).unwrap();
    std::fs::write(scratch.path.join("input.o"), "object bytes").unwrap();
    std::fs::write(scratch.path.join("program"), "final executable").unwrap();
    publish_build_artifacts(&scratch, &output, None).unwrap();
    assert_eq!(
        std::fs::read_to_string(&output).unwrap(),
        "final executable"
    );
    drop(scratch);
    assert_eq!(
        std::fs::read_to_string(&output).unwrap(),
        "final executable"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_rollback_keeps_saved_executable_in_scratch() {
    let root = std::env::temp_dir().join(format!("thaw-rollback-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let output = root.join("app");
    let scratch = BuildScratch::new(&output).unwrap();
    let backup = scratch.path.join("old-program");
    std::fs::write(&backup, "old program").unwrap();
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(
        output.join("blocker"),
        "cannot replace a nonempty directory",
    )
    .unwrap();
    let error = rollback_publish_failure(
        &scratch,
        "install failed".into(),
        &output,
        &backup,
        true,
        None,
        &scratch.path.join("old-native"),
        false,
        false,
    );
    assert!(error.contains("rollback failed"));
    assert!(error.contains(&scratch.path.display().to_string()));
    drop(scratch);
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old program");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn run_uses_the_named_script_and_project_directory() {
    let command = npm_run_command("build", Path::new("web"), &[]);
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["run", "build", "--prefix", "web"]
    );
    // Extra arguments are forwarded to the script after `--`.
    let command = npm_run_command("build", Path::new("web"), &["--port".into(), "3000".into()]);
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        ["run", "build", "--prefix", "web", "--", "--port", "3000"]
    );
}

#[test]
fn run_requires_a_script_name() {
    assert_eq!(
        run_script(&[]).unwrap_err(),
        "usage: thaw run <file.ts> [arguments...] | thaw run <package-script> [--prefix <directory>] [--] [arguments...]"
    );
}

#[test]
fn run_script_tail_parses_prefix_and_forwards_arguments() {
    assert_eq!(
        parse_script_tail(&[]).unwrap(),
        (PathBuf::from("."), vec![])
    );
    assert_eq!(
        parse_script_tail(&["--prefix".into(), "web".into()]).unwrap(),
        (PathBuf::from("web"), vec![])
    );
    assert_eq!(
        parse_script_tail(&["--port".into(), "3000".into()]).unwrap(),
        (PathBuf::from("."), vec!["--port".into(), "3000".into()])
    );
    assert_eq!(
        parse_script_tail(&["--prefix".into(), "web".into(), "a".into()]).unwrap(),
        (PathBuf::from("web"), vec!["a".into()])
    );
    assert_eq!(
        parse_script_tail(&["--".into(), "--flag".into()]).unwrap(),
        (PathBuf::from("."), vec!["--flag".into()])
    );
    assert!(parse_script_tail(&["--prefix".into()]).is_err());
}

#[test]
fn run_executes_a_file_and_forwards_arguments() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-run-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let arguments = directory.join("arguments.json");
    std::fs::write(
        &input,
        format!(
            "import {{ writeFileSync }} from 'node:fs'; import {{ argv }} from 'node:process'; function main(): void {{ writeFileSync({}, JSON.stringify(argv)); }}",
            serde_json::to_string(arguments.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    assert_eq!(
        run_script(&[input.display().to_string(), "forwarded".into()]).unwrap(),
        0
    );
    let recorded: Vec<String> = serde_json::from_slice(&std::fs::read(arguments).unwrap()).unwrap();
    assert_eq!(recorded.last().map(String::as_str), Some("forwarded"));
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn run_propagates_process_exit_and_stops_execution() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-process-exit-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let marker = directory.join("continued");
    let input = directory.join("main.ts");
    std::fs::write(
        &input,
        format!(
            "import {{ writeFileSync }} from 'node:fs'; import {{ exit }} from 'node:process'; function main(): void {{ process.exitCode = 9; exit(); writeFileSync({}, 'bad'); }}",
            serde_json::to_string(marker.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    assert_eq!(run_script(&[input.display().to_string()]).unwrap(), 9);
    assert!(!marker.exists());
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn run_reads_piped_stdin() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-run-stdin-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "function main(): void { let chunks: number = 0; process.stdin.setEncoding('utf8'); process.stdin.on('data', (chunk: string): void => { chunks += 1; process.stdout.write('[' + chunk + ']'); if (chunks === 1) { process.stdin.pause(); setTimeout((): void => { process.stdin.resume(); }, 10); } }); process.stdin.on('end', (): void => { process.stdout.write('end'); }); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let mut child = Command::new(&output)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    stdin.write_all(b"first").unwrap();
    stdin.flush().unwrap();
    let mut first = [0; 7];
    stdout.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"[first]");
    stdin.write_all(b"second").unwrap();
    drop(stdin);
    let mut remainder = Vec::new();
    stdout.read_to_end(&mut remainder).unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(remainder, b"[second]end");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn run_answers_a_readline_prompt() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-readline-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "import { createInterface } from 'node:readline'; function main(): void { const rl = createInterface({ input: process.stdin, output: process.stdout }); rl.question('name? ', (answer: string): void => { process.stdout.write('hello ' + answer); rl.close(); }); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let mut child = Command::new(&output)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"Ada\n").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, b"name? hello Ada");
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn run_reads_ctrl_c_as_input_in_raw_mode() {
    use std::fs::File;
    use std::os::fd::FromRawFd;

    unsafe extern "C" {
        fn openpty(
            master: *mut i32,
            slave: *mut i32,
            name: *mut std::ffi::c_char,
            termios: *const std::ffi::c_void,
            window_size: *const std::ffi::c_void,
        ) -> i32;
    }

    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-raw-mode-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "import { exit } from 'node:process'; function main(): void { process.stdin.setEncoding('utf8'); process.stdin.setRawMode(true); process.stdout.write('ready'); process.stdin.on('data', (chunk: string): void => { process.stdout.write('code:' + String(chunk.charCodeAt(0))); process.stdin.setRawMode(false); exit(0); }); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();

    let (mut master_fd, mut slave_fd) = (-1, -1);
    assert_eq!(
        unsafe {
            openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0
    );
    let mut master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    let mut child = Command::new(&output)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut ready = [0; 5];
    master.read_exact(&mut ready).unwrap();
    assert_eq!(&ready, b"ready");
    master.write_all(&[3]).unwrap();
    let mut code = [0; 6];
    master.read_exact(&mut code).unwrap();
    assert_eq!(&code, b"code:3");
    assert!(child.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn arena_stats_summary_is_printed_at_exit() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-arena-stats-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "async function step(i: number): Promise<number> { return i + 1; } async function main(): Promise<void> { let s = 0; for (let i = 0; i < 100; i++) s += await step(i); console.log(s); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let quiet = Command::new(&output).output().unwrap();
    assert!(!String::from_utf8_lossy(&quiet.stderr).contains("thaw-arena"));
    let result = Command::new(&output)
        .env("THAW_ARENA_STATS", "1")
        .output()
        .unwrap();
    assert_eq!(result.stdout, b"5050\n");
    let stderr = String::from_utf8_lossy(&result.stderr);
    for category in ["arena", "heap", "promises"] {
        assert!(
            stderr.contains(&format!("thaw-arena {category}: ")),
            "{stderr}"
        );
    }
    assert!(stderr.contains("poll_one_resumes="), "{stderr}");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn native_loop_reclaims_arena_between_turns() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-arena-reset-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "async function step(i: number): Promise<number> { return i + 1; } async function main(): Promise<void> { let s = 0; for (let i = 0; i < 200000; i++) s += await step(i); console.log(s); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let field = |stderr: &str, key: &str| -> u64 {
        let at = stderr
            .find(&format!("{key}="))
            .unwrap_or_else(|| panic!("{key} in {stderr}"));
        stderr[at + key.len() + 1..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    for stress in ["0", "1"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STATS", "1")
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        assert_eq!(result.stdout, b"20000100000\n");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(field(&stderr, "resets") > 0, "{stderr}");
        assert!(field(&stderr, "peak") < 64 << 20, "{stderr}");
        assert!(field(&stderr, "active") < 1000, "{stderr}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn out_of_arena_byte_stores_stay_bounded_under_churn() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-arena-bytes-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    // 256 x 4 MiB = 1 GiB of stores; each page is touched so the memory is real.
    std::fs::write(
        &input,
        "async function tick(i: number): Promise<number> { return i + 1; } async function main(): Promise<void> { let s = 0; for (let i = 0; i < 256; i++) { const b = new Uint8Array(4 * 1024 * 1024); for (let j = 0; j < b.length; j += 4096) b[j] = 1; s += b[0] + b.length; s += await tick(i); } console.log(s); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    // The address space is capped well below 1 GiB, so unreleased stores would fail the run.
    let result = Command::new("sh")
        .arg("-c")
        .arg(format!("ulimit -v 900000; exec {}", output.display()))
        .env("THAW_ARENA_STATS", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.stdout, b"1073774976\n", "{stderr}");
    let field = |key: &str| -> u64 {
        let at = stderr
            .find(&format!("{key}="))
            .unwrap_or_else(|| panic!("{key} in {stderr}"));
        stderr[at + key.len() + 1..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    assert_eq!(field("external_allocs"), 256, "{stderr}");
    assert!(field("external_frees") >= 200, "{stderr}");
    assert!(field("external_peak") < 256 << 20, "{stderr}");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dynamic_add_alone_keeps_turn_resets() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-arena-add-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "interface It { id: number; name: string }\nconst txt = JSON.stringify([{ id: 1, name: \"a\" }]);\nfunction work(): number { const t = JSON.stringify([1]); const back = JSON.parse(txt) as It[]; return back.length + t.length; }\nasync function tick(i: number): Promise<number> { return i + 1; }\nasync function main(): Promise<void> { let n = 0; for (let r = 0; r < 20000; r++) { n += work(); n += await tick(r); } console.log(n); }\n",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_STATS", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.stdout, b"200090000\n");
    let at = stderr
        .find("resets=")
        .unwrap_or_else(|| panic!("resets in {stderr}"));
    let resets: u64 = stderr[at + 7..]
        .split(|c: char| !c.is_ascii_digit())
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(resets > 0, "{stderr}");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn sync_loops_reclaim_arena_at_safepoints() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-arena-safepoint-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    // `work` is only called directly, so its loops poll; the `map` callback's loop sits below a
    // runtime frame and must not. `keep` lives across every reset.
    std::fs::write(
        &input,
        "interface It { id: number; name: string }\nconst keep: It[] = [];\nfor (let i = 0; i < 50; i++) keep.push({ id: i, name: \"n\" + i });\nlet total = 0;\nfunction work(r: number): number {\n  const m = new Map<number, string>();\n  for (let i = 0; i < 2000; i++) m.set(i, \"v\" + i);\n  const back = JSON.parse(JSON.stringify(keep)) as It[];\n  const mapped = back.map((x) => { let s = \"\"; for (let k = 0; k < 3; k++) s += x.name; return s.length; });\n  let t = mapped.length + m.size;\n  for (let i = 0; i < 2000; i++) t += (m.get(i) as string).length;\n  return t + r;\n}\nfor (let r = 0; r < 300; r++) total += work(r);\nconsole.log(total + keep.length);\n",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    for stress in ["0", "997"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STATS", "1")
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        assert_eq!(result.stdout, b"3326900\n");
        let stderr = String::from_utf8_lossy(&result.stderr);
        let at = stderr.find("peak=").expect(&stderr);
        let peak: u64 = stderr[at + 5..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap();
        // 372 MB are allocated in total.
        assert!(peak < 32 << 20, "{stderr}");
        assert!(!stderr.contains("resets=0 "), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dynamic_any_objects_survive_safepoint_resets_in_maps_and_arrays() {
    // `any` property access goes through thaw-js; objects kept across resets must stay readable.
    let directory = std::env::temp_dir().join(format!("thaw-cli-arena-js1-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(&input, "const txt = JSON.stringify(Array.from({ length: 500 }, (_, i) => ({ id: i, name: \"n\" + i, o: { a: i } })));\nconst held: any[] = [];\nconst cache = new Map<string, any>();\nlet sum = 0;\nfor (let r = 0; r < 150; r++) {\n  const d: any = JSON.parse('{\"id\":' + r + ',\"o\":{\"a\":' + r + '},\"t\":[1,2,3]}');\n  if (r % 15 === 0) { held.push(d); cache.set(\"k\" + r, d); }\n  sum += d.o.a + d.id + d.t.length;\n  const junk: any = JSON.parse(txt);\n  for (let i = 0; i < junk.length; i += 50) sum += junk[i].o.a;\n}\nlet after = 0;\nfor (let i = 0; i < held.length; i++) { held[i].extra = i; after += held[i].o.a + held[i].t[2] + held[i].extra; }\nfor (const [k, v] of cache) after += k.length + (v as any).id;\nconsole.log(sum, after);\n").unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    for stress in ["0", "7"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STATS", "1")
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "360300 1457\n",
            "{stderr}"
        );
        assert!(!stderr.contains("resets=0 "), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dynamic_any_objects_survive_safepoint_resets_in_class_fields() {
    // `any` property access goes through thaw-js; objects kept across resets must stay readable.
    let directory = std::env::temp_dir().join(format!("thaw-cli-arena-js2-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(&input, "class Box { v: any; constructor(v: any) { this.v = v; } }\nconst boxes: Box[] = [];\nconst txt = JSON.stringify(Array.from({ length: 400 }, (_, i) => ({ id: i, s: \"x\" + i })));\nlet acc = 0;\nfunction step(r: number): number {\n  const cur: any = JSON.parse(txt);\n  if (r % 10 === 0) boxes.push(new Box(cur[r % 400]));\n  let t = 0;\n  for (let i = 0; i < cur.length; i += 40) t += cur[i].id + cur[i].s.length;\n  return t;\n}\nfor (let r = 0; r < 200; r++) acc += step(r);\nlet out = 0;\nfor (const b of boxes) out += b.v.id * 2 + b.v.s.length;\nconsole.log(acc, out, boxes.length);\n").unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    for stress in ["0", "7"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STATS", "1")
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "367200 3869 20\n",
            "{stderr}"
        );
        assert!(!stderr.contains("resets=0 "), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dynamic_any_object_survives_safepoint_resets_in_a_global() {
    // `any` property access goes through thaw-js; objects kept across resets must stay readable.
    let directory = std::env::temp_dir().join(format!("thaw-cli-arena-js3-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(&input, "const txt = JSON.stringify({ rows: Array.from({ length: 600 }, (_, i) => ({ id: i, tags: [\"a\", \"b\" + i] })) });\nlet keep: any = null;\nlet total = 0;\nfor (let r = 0; r < 120; r++) {\n  const doc: any = JSON.parse(txt);\n  if (r === 5) keep = doc.rows[7];\n  total += doc.rows.length + doc.rows[r].tags.length;\n  const copy: any = JSON.parse(JSON.stringify(doc.rows[r % 600]));\n  total += copy.id;\n}\nconsole.log(total, keep.id, keep.tags[1]);\n").unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    for stress in ["0", "7"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STATS", "1")
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            "79380 7 b7\n",
            "{stderr}"
        );
        assert!(!stderr.contains("resets=0 "), "{stderr}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn json_roundtrip_in_async_loop_is_bounded() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-arena-json-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "interface It { id: number; name: string }\nconst items: It[] = [];\nfor (let i = 0; i < 200; i++) items.push({ id: i, name: \"n\" + i });\nconst txt = JSON.stringify(items);\nfunction work(): number { const back = JSON.parse(txt) as It[]; return back.length; }\nasync function tick(i: number): Promise<number> { return i + 1; }\nasync function main(): Promise<void> { let n = 0; for (let r = 0; r < 3000; r++) { n += work(); n += await tick(r); } console.log(n); }\n",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    for stress in ["0", "1"] {
        let result = Command::new(&output)
            .env("THAW_ARENA_STATS", "1")
            .env("THAW_ARENA_STRESS", stress)
            .env("THAW_ARENA_POISON", "1")
            .output()
            .unwrap();
        assert_eq!(result.stdout, b"5101500\n");
        let stderr = String::from_utf8_lossy(&result.stderr);
        let at = stderr.find("malloc_in_use=").expect(&stderr);
        let malloc: u64 = stderr[at + 14..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap();
        // 3000 unreclaimed parses held ~600 MB of Json trees before stage 2.
        assert!(malloc < 64 << 20, "{stderr}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn run_flushes_process_output_and_reports_non_tty_pipes() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-run-stdio-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "import { exit } from 'node:process'; function main(): void { process.stdout.write('out:' + String(process.stdout.isTTY)); process.stderr.write('err:' + String(process.stderr.isTTY)); exit(4); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(4));
    assert_eq!(result.stdout, b"out:undefined");
    assert_eq!(result.stderr, b"err:undefined");
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn compiled_app_exec_path_supports_node_eval() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-exec-path-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        "import { spawnSync } from 'node:child_process'; function main(): void { const child: any = spawnSync(process.execPath, ['-e', \"process.stdout.write(JSON.stringify({ argv: process.argv, execArgv: process.execArgv }))\", 'tail']); process.stdout.write(child.stdout); }",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["argv"], serde_json::json!([output, "tail"]));
    assert_eq!(
        value["execArgv"],
        serde_json::json!([
            "-e",
            "process.stdout.write(JSON.stringify({ argv: process.argv, execArgv: process.execArgv }))"
        ])
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn compiled_app_exec_path_runs_a_commonjs_file() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-child-file-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let child = directory.join("child.cjs");
    let helper = directory.join("helper.js");
    let output = directory.join("app");
    std::fs::write(
        &input,
        format!(
            "import {{ spawnSync }} from 'node:child_process'; function main(): void {{ const child: any = spawnSync(process.execPath, [{}, 'tail']); process.stdout.write(child.stdout); }}",
            serde_json::to_string(child.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    std::fs::write(&helper, "module.exports = 42;").unwrap();
    std::fs::write(
        &child,
        "process.stdout.write(JSON.stringify({ value: require('./helper'), argv: process.argv, execArgv: process.execArgv }));",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["value"], 42);
    assert_eq!(value["argv"], serde_json::json!([output, child, "tail"]));
    assert_eq!(value["execArgv"], serde_json::json!([]));
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn compiled_app_exec_path_accepts_exec_argv_before_a_commonjs_file() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-exec-argv-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let child = directory.join("child.cjs");
    let output = directory.join("app");
    std::fs::write(
        &input,
        format!(
            "import {{ spawnSync }} from 'node:child_process'; function main(): void {{ const child: any = spawnSync(process.execPath, ['--no-warnings', {}, 'tail']); process.stdout.write(child.stdout); }}",
            serde_json::to_string(child.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    std::fs::write(
        &child,
        "process.stdout.write(JSON.stringify({ argv: process.argv, execArgv: process.execArgv }));",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["argv"], serde_json::json!([output, child, "tail"]));
    assert_eq!(value["execArgv"], serde_json::json!(["--no-warnings"]));
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn compiled_app_runs_a_worker_file_with_process_identity() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-worker-file-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let worker = directory.join("worker.js");
    let helper = directory.join("helper.js");
    let output = directory.join("app");
    std::fs::write(
        &input,
        format!(
            "import {{ Worker }} from 'node:worker_threads'; function main(): Promise<void> {{ return new Promise((resolve, reject): void => {{ const worker = new Worker({}, {{ argv: ['tail'], workerData: {{ execPath: process.execPath }} }}); worker.on('message', (value: any): void => {{ process.stdout.write(JSON.stringify(value)); }}); worker.on('error', reject); worker.on('exit', (code: number): void => {{ if (code === 0) resolve(); else reject(new Error('worker exited ' + code)); }}); }}); }}",
            serde_json::to_string(worker.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    std::fs::write(&helper, "module.exports = 42;").unwrap();
    std::fs::write(
        &worker,
        "const { parentPort, workerData } = require('node:worker_threads'); parentPort.postMessage({ value: require('./helper'), sameExecPath: process.execPath === workerData.execPath, argv: process.argv.slice(-1), execArgv: process.execArgv }); parentPort.close();",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
        serde_json::json!({ "value": 42, "sameExecPath": true, "argv": ["tail"], "execArgv": [] })
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn compiled_app_forks_itself_for_child_process_ipc() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-run-fork-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let child = directory.join("child.cjs");
    let output = directory.join("app");
    std::fs::write(
        &input,
        format!(
            "import {{ fork }} from 'node:child_process'; function main(): Promise<void> {{ return new Promise((resolve, reject): void => {{ const child = fork({}, ['tail'], {{ execArgv: ['--no-warnings'] }}); child.on('error', reject); child.on('message', (value: any): void => {{ if (value.ready) child.send({{ base: 40, execPath: process.execPath }}); else process.stdout.write(JSON.stringify(value)); }}); child.on('close', (code: number): void => {{ if (code === 0) resolve(); else reject(new Error('child exited ' + code)); }}); }}); }}",
            serde_json::to_string(child.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    std::fs::write(
        &child,
        "process.on('message', function(value) { process.send({ answer: value.base + 2, argument: process.argv[2], sameExecPath: process.execPath === value.execPath, execArgv: process.execArgv.slice(0, 2) }, function() { process.disconnect(); }); }); process.send({ ready: true });",
    )
    .unwrap();
    run_build(&run_build_args(input.to_str().unwrap(), &output, None)).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
        serde_json::json!({ "answer": 42, "argument": "tail", "sameExecPath": true, "execArgv": ["--no-warnings", "-e"] })
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn run_lists_project_scripts() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-run-list-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("package.json"),
        r#"{"scripts":{"start":"server.ts","build":"vite build"}}"#,
    )
    .unwrap();
    assert_eq!(
        package_script_listing(&directory).unwrap(),
        vec![
            ("build".to_string(), "vite build".to_string()),
            ("start".to_string(), "server.ts".to_string()),
        ]
    );
    std::fs::write(directory.join("package.json"), r#"{"name":"x"}"#).unwrap();
    assert!(package_script_listing(&directory).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn a_source_file_script_is_detected_for_thaw_execution() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-run-file-script-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("package.json"),
        r#"{"scripts":{
            "start":"server.ts --port 3000",
            "quoted":"server.ts \"hello world\"",
            "piped":"server.ts | tee out.txt",
            "subst":"server.ts $(pwd)",
            "build":"vite build"
        }}"#,
    )
    .unwrap();
    assert_eq!(
        package_script_file(&directory, "start"),
        Some((
            "server.ts".to_string(),
            vec!["--port".into(), "3000".into()]
        ))
    );
    // Shell syntax (quoting, pipes, substitution) must fall through to
    // `npm run`, which is what would interpret it -- a whitespace split
    // would pass `"hello`/`world"` verbatim instead.
    assert_eq!(package_script_file(&directory, "quoted"), None);
    assert_eq!(package_script_file(&directory, "piped"), None);
    assert_eq!(package_script_file(&directory, "subst"), None);
    assert_eq!(package_script_file(&directory, "build"), None);
    assert_eq!(package_script_file(&directory, "missing"), None);
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn run_executes_thaw_and_npm_project_scripts_with_prefix_and_arguments() {
    let directory = std::env::temp_dir().join(format!(
        "thaw-cli-run-project-scripts-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("package.json"),
        r#"{"scripts":{"native":"main.ts declared","shell":"node shell.js declared"}}"#,
    )
    .unwrap();
    std::fs::write(
        directory.join("main.ts"),
        "import { writeFileSync } from 'node:fs'; import { argv, cwd } from 'node:process'; function main(): void { writeFileSync('native.json', JSON.stringify({ cwd: cwd(), args: argv.slice(2) })); }",
    )
    .unwrap();
    std::fs::write(
        directory.join("shell.js"),
        "require('node:fs').writeFileSync('shell.json', JSON.stringify({ cwd: process.cwd(), args: process.argv.slice(2) }));",
    )
    .unwrap();

    for script in ["native", "shell"] {
        assert_eq!(
            run_script(&[
                script.into(),
                "--prefix".into(),
                directory.display().to_string(),
                "--".into(),
                "forwarded".into(),
            ])
            .unwrap(),
            0
        );
    }

    for output in ["native.json", "shell.json"] {
        let result: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.join(output)).unwrap()).unwrap();
        assert_eq!(result["cwd"], directory.display().to_string());
        assert_eq!(result["args"], serde_json::json!(["declared", "forwarded"]));
    }
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn a_project_script_builds_against_the_project_registry() {
    assert_eq!(
        run_build_args(
            "/proj/server.ts",
            Path::new("/tmp/app"),
            Some(Path::new("/proj/thaw_modules"))
        ),
        [
            "/proj/server.ts",
            "-o",
            "/tmp/app",
            "--registry",
            "/proj/thaw_modules"
        ]
    );
    // A plain `thaw <file>` keeps the default (cwd-relative) registry.
    assert_eq!(
        run_build_args("main.ts", Path::new("app"), None),
        ["main.ts", "-o", "app"]
    );
}

#[test]
fn only_a_genuinely_absent_registry_package_is_missing() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-registry-missing-{}", std::process::id()));
    let registry = directory.join("registry");
    std::fs::create_dir_all(registry.join("present-kit")).unwrap();
    std::fs::write(
        registry.join("present-kit/package.d.ts"),
        "export declare function f(): void;\n",
    )
    .unwrap();
    assert!(!missing_from_registry(&registry, "present-kit"));
    // A directory that exists but is broken (no package.d.ts) is not
    // "missing" either -- no npm fetch is attempted for it.
    std::fs::create_dir_all(registry.join("broken-kit")).unwrap();
    assert!(!missing_from_registry(&registry, "broken-kit"));
    assert!(missing_from_registry(&registry, "absent-kit"));
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dev_fingerprint_tracks_sources_but_ignores_dependencies() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-dev-{}", std::process::id()));
    std::fs::create_dir_all(directory.join("node_modules/package")).unwrap();
    let source = directory.join("main.ts");
    std::fs::write(&source, "const value = 1;\n").unwrap();
    let roots = [directory.clone()];
    let initial = source_fingerprint(&roots).unwrap();
    std::fs::write(&source, "const value = 200;\n").unwrap();
    assert_ne!(source_fingerprint(&roots).unwrap(), initial);
    let changed = source_fingerprint(&roots).unwrap();
    std::fs::write(directory.join("node_modules/package/index.js"), "changed").unwrap();
    assert_eq!(source_fingerprint(&roots).unwrap(), changed);
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dev_watch_tracks_module_graph_outside_entry_directory_and_missing_imports() {
    let root = std::env::temp_dir().join(format!("thaw-dev-graph-{}", std::process::id()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("shared")).unwrap();
    let entry = root.join("src/server.ts");
    let shared = root.join("shared/util.ts");
    std::fs::write(
        &entry,
        "import { value } from '../shared/util'; console.log(value);",
    )
    .unwrap();
    let roots = dev_watch_roots(&entry, Some(&root), &[]);
    assert!(roots.contains(&shared));
    let initial = source_fingerprint(&roots).unwrap();
    std::fs::write(&shared, "export const value = 1;").unwrap();
    assert_ne!(source_fingerprint(&roots).unwrap(), initial);
    let roots = dev_watch_roots(&entry, Some(&root), &roots);
    assert!(roots.contains(&shared.canonicalize().unwrap()));
    std::fs::write(
        &entry,
        "import { next } from '../shared/next'; console.log(next);",
    )
    .unwrap();
    let roots = dev_watch_roots(&entry, Some(&root), &roots);
    assert!(roots.contains(&root.join("shared/next.ts")));
    let missing = source_fingerprint(&roots).unwrap();
    std::fs::write(root.join("shared/next.ts"), "export const next = 2;").unwrap();
    assert_ne!(source_fingerprint(&roots).unwrap(), missing);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn dev_watch_tracks_mjs_cjs_vite_assets_and_project_manifest() {
    let root = std::env::temp_dir().join(format!("thaw-dev-inputs-{}", std::process::id()));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("web")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"thaw":{"entry":"src/server.mjs","vite":"web"}}"#,
    )
    .unwrap();
    std::fs::write(root.join("src/server.mjs"), "console.log(1)").unwrap();
    std::fs::write(root.join("src/helper.cjs"), "module.exports = 1").unwrap();
    let roots = dev_watch_roots(&root.join("src/server.mjs"), Some(&root), &[]);
    let before = source_fingerprint(&roots).unwrap();
    std::fs::write(root.join("src/helper.cjs"), "module.exports = 100").unwrap();
    assert_ne!(source_fingerprint(&roots).unwrap(), before);
    let vite_before = vite_source_fingerprint(&root.join("web")).unwrap();
    std::fs::write(root.join("web/image.png"), [1, 2, 3]).unwrap();
    assert_ne!(
        vite_source_fingerprint(&root.join("web")).unwrap(),
        vite_before
    );
    let after_vite_input = vite_source_fingerprint(&root.join("web")).unwrap();
    std::fs::create_dir_all(root.join("web/dist")).unwrap();
    let assets_before = explicit_assets_fingerprint(&root.join("web/dist")).unwrap();
    let vite_dist_before = vite_source_fingerprint(&root.join("web/dist")).unwrap();
    std::fs::write(root.join("web/dist/font.woff2"), [1, 2, 3]).unwrap();
    assert_ne!(
        explicit_assets_fingerprint(&root.join("web/dist")).unwrap(),
        assets_before
    );
    assert_ne!(
        vite_source_fingerprint(&root.join("web/dist")).unwrap(),
        vite_dist_before
    );
    assert_eq!(
        vite_source_fingerprint(&root.join("web")).unwrap(),
        after_vite_input
    );
    let nested_before = explicit_assets_fingerprint(&root.join("web/dist")).unwrap();
    let vite_dist_after = vite_source_fingerprint(&root.join("web/dist")).unwrap();
    std::fs::create_dir_all(root.join("web/dist/nested/dist")).unwrap();
    std::fs::write(root.join("web/dist/nested/dist/image.png"), [4, 5, 6]).unwrap();
    assert_ne!(
        explicit_assets_fingerprint(&root.join("web/dist")).unwrap(),
        nested_before
    );
    assert_eq!(
        vite_source_fingerprint(&root.join("web/dist")).unwrap(),
        vite_dist_after
    );
    #[cfg(unix)]
    {
        let without_link = explicit_assets_fingerprint(&root.join("web/dist")).unwrap();
        std::os::unix::fs::symlink(root.join("web/dist"), root.join("web/dist/link")).unwrap();
        assert_eq!(
            explicit_assets_fingerprint(&root.join("web/dist")).unwrap(),
            without_link
        );
    }
    std::fs::write(
        root.join("package.json"),
        r#"{"thaw":{"entry":"src/helper.cjs","vite":"web"}}"#,
    )
    .unwrap();
    assert_eq!(
        dev_project_paths(&[root.display().to_string()], Path::new("."))
            .unwrap()
            .0,
        root.join("src/helper.cjs")
    );
    std::fs::write(
        root.join("package.json"),
        r#"{"thaw":{"entry":"new/server.ts"}}"#,
    )
    .unwrap();
    let waiting = dev_watch_roots(&root.join("src/server.mjs"), Some(&root), &roots);
    assert!(waiting.contains(&root.join("new/server.ts")));
    let before_entry = source_fingerprint(&waiting).unwrap();
    std::fs::create_dir_all(root.join("new")).unwrap();
    std::fs::write(root.join("new/server.ts"), "console.log(2)").unwrap();
    assert_ne!(source_fingerprint(&waiting).unwrap(), before_entry);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn dev_launch_resolves_bare_output_outside_path_search() {
    let output = dev_executable_path(Path::new("app")).unwrap();
    assert!(output.is_absolute());
    assert_eq!(output, std::env::current_dir().unwrap().join("app"));
}

#[test]
fn dev_entry_resolution_accepts_build_options_before_the_input() {
    let args = ["-o".to_string(), "app".to_string(), "server.ts".to_string()];
    assert_eq!(dev_input_arg(&args).unwrap(), Some("server.ts"));
    assert_eq!(
        dev_project_paths(&args, Path::new(".")).unwrap().0,
        PathBuf::from("server.ts")
    );
}

#[test]
fn dev_reuses_built_vite_assets_for_backend_only_changes() {
    assert_eq!(
        reuse_vite_assets(
            &["server.ts".into(), "--vite".into(), "web".into()],
            Path::new("web"),
        ),
        ["server.ts", "--assets", "web/dist"]
    );
}

#[test]
fn dev_reads_entry_and_vite_defaults_from_the_project() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-dev-project-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("package.json"),
        r#"{"thaw":{"entry":"server.ts","vite":"web"}}"#,
    )
    .unwrap();
    std::fs::write(directory.join("server.ts"), "function main(): void {}\n").unwrap();
    assert_eq!(
        dev_project_paths(&[], &directory).unwrap(),
        (PathBuf::from("server.ts"), Some(PathBuf::from("web")))
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn dev_accepts_an_npm_project_directory() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-dev-npm-{}", std::process::id()));
    std::fs::create_dir_all(directory.join("src")).unwrap();
    std::fs::write(
        directory.join("package.json"),
        r#"{"scripts":{"build":"vite build","dev":"tsx watch src/server.ts"}}"#,
    )
    .unwrap();
    std::fs::write(
        directory.join("src/server.ts"),
        "function main(): void {}\n",
    )
    .unwrap();
    assert_eq!(
        dev_project_paths(&[directory.display().to_string()], Path::new(".")).unwrap(),
        (directory.join("src/server.ts"), Some(directory.clone()))
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn project_build_rejects_non_string_thaw_paths() {
    assert_eq!(
        project_build_defaults(r#"{"thaw":{"entry":[1]}}"#).unwrap_err(),
        "`thaw.entry` in package.json must be a string"
    );
    assert_eq!(
        project_build_defaults(r#"{"thaw":{"output":{}}}"#).unwrap_err(),
        "`thaw.output` in package.json must be a string"
    );
    assert_eq!(
        project_build_defaults(r#"{"thaw":{"entry":null},"main":"index.ts"}"#)
            .unwrap()
            .0,
        Some(PathBuf::from("index.ts"))
    );
}

#[test]
fn tsconfig_check_accepts_jsonc_and_reports_invalid_json() {
    let directory = std::env::temp_dir().join(format!("thaw_tsconfig_{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let check = |text: &str| {
        std::fs::write(directory.join("tsconfig.json"), text).unwrap();
        check_tsconfig(&directory)
    };
    assert!(check(r#"{"compilerOptions":{"target":"es2022"}}"#).is_ok());
    assert!(check("// comment\n{ \"a\": \"x//y,}\", /* block */ \"b\": [1, 2,], }").is_ok());
    assert!(check(r#"{ "compilerOptions": "#)
        .unwrap_err()
        .starts_with("invalid tsconfig.json at `"));
    assert!(check("[1,2]")
        .unwrap_err()
        .ends_with("expected a JSON object"));
    std::fs::remove_file(directory.join("tsconfig.json")).unwrap();
    assert!(check_tsconfig(&directory).is_ok());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn run_output_lives_in_thaw_cache_not_temp_dir() {
    let output = run_output_path().unwrap();
    let dir = output.parent().unwrap();
    assert!(dir.starts_with(thaw_cache_root().unwrap().join("run")));
    assert!(output.starts_with(thaw_cache_root().unwrap()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn project_build_reads_package_defaults() {
    assert_eq!(
        project_build_defaults(r#"{"thaw":{"entry":"server.ts","vite":"web","output":"app"}}"#)
            .unwrap(),
        (
            Some(PathBuf::from("server.ts")),
            Some(PathBuf::from("web")),
            Some(PathBuf::from("app"))
        )
    );
}

#[test]
fn project_build_uses_standard_npm_entry_and_vite_fields() {
    assert_eq!(
        project_build_defaults(r#"{"source":"src/server.ts","scripts":{"build":"vite build"}}"#)
            .unwrap(),
        (
            Some(PathBuf::from("src/server.ts")),
            Some(PathBuf::from(".")),
            None
        )
    );
    assert_eq!(
        project_build_defaults(r#"{"main":"index.ts"}"#).unwrap().0,
        Some(PathBuf::from("index.ts"))
    );
    assert_eq!(
        project_build_defaults(r#"{"module":"server.mjs","main":"index.cjs"}"#)
            .unwrap()
            .0,
        Some(PathBuf::from("server.mjs"))
    );
    assert_eq!(
        project_build_defaults(r#"{"scripts":{"start":"tsx watch src/api.ts"}}"#)
            .unwrap()
            .0,
        Some(PathBuf::from("src/api.ts"))
    );
}

#[test]
fn project_output_must_stay_inside_the_project() {
    for output in [r#""/tmp/app""#, r#""../app""#, r#""dist/../../app""#] {
        let manifest = format!(r#"{{"thaw":{{"output":{output}}}}}"#);
        assert!(
            project_build_defaults(&manifest)
                .unwrap_err()
                .contains("`thaw.output` in package.json must be a relative path"),
            "{manifest}"
        );
    }
    assert_eq!(
        project_build_defaults(r#"{"thaw":{"output":"./dist/app"}}"#)
            .unwrap()
            .2,
        Some(PathBuf::from("./dist/app"))
    );
}

#[test]
fn project_entry_that_is_missing_is_an_error_not_a_guess() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-missing-entry-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("server.ts"), "function main(): void {}\n").unwrap();
    let manifest = r#"{"thaw":{"entry":"missing.ts"}}"#;
    let configured = project_build_defaults(manifest).unwrap().0;
    let error =
        project_input_path(&directory, configured, manifest_sets_thaw_entry(manifest)).unwrap_err();
    assert!(error.contains("missing.ts"), "{error}");
    assert!(error.contains("thaw.entry"), "{error}");
    assert_eq!(
        project_input_path(&directory, Some(PathBuf::from("server.ts")), true).unwrap(),
        Some(directory.join("server.ts"))
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn project_npm_entry_that_is_missing_falls_back_to_default_server() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-missing-npm-entry-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("server.ts"), "function main(): void {}\n").unwrap();
    let manifest = r#"{"main":"dist/index.js"}"#;
    let configured = project_build_defaults(manifest).unwrap().0;
    assert!(!manifest_sets_thaw_entry(manifest));
    assert_eq!(
        project_input_path(&directory, configured, false).unwrap(),
        Some(directory.join("server.ts"))
    );
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn build_accepts_an_npm_project_directory() {
    let directory = std::env::temp_dir().join(format!("thaw-npm-project-{}", std::process::id()));
    std::fs::create_dir_all(directory.join("src")).unwrap();
    std::fs::write(
        directory.join("package.json"),
        r#"{"main":"dist/index.js"}"#,
    )
    .unwrap();
    std::fs::write(
        directory.join("src/index.ts"),
        "function main(): void { console.log('npm project'); }\n",
    )
    .unwrap();
    run_build(&[directory.display().to_string()]).unwrap();
    run_inspect(&[directory.join("app").display().to_string()]).unwrap();
    let result = Command::new(directory.join("app")).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "npm project\n");
    let _ = std::fs::remove_dir_all(directory);
}

#[cfg(unix)]
#[test]
fn build_accepts_a_hoisted_npm_workspace_package() {
    let root = std::env::temp_dir().join(format!("thaw-npm-workspace-{}", std::process::id()));
    let app = root.join("packages/app");
    let shared = root.join("packages/shared");
    std::fs::create_dir_all(app.join("src")).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(root.join("node_modules/@example")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"private":true,"workspaces":["packages/*"]}"#,
    )
    .unwrap();
    std::fs::write(app.join("package.json"), r#"{"main":"src/index.ts"}"#).unwrap();
    std::fs::write(
        app.join("src/index.ts"),
        "import { double } from '@example/shared'; function main(): void { console.log(double(21)); }\n",
    )
    .unwrap();
    std::fs::write(
        shared.join("package.json"),
        r#"{"name":"@example/shared","main":"index.js","types":"index.d.ts"}"#,
    )
    .unwrap();
    std::fs::write(
        shared.join("index.d.ts"),
        "export declare function double(value: number): number;\n",
    )
    .unwrap();
    std::fs::write(
        shared.join("index.js"),
        "exports.double = value => value * 2;\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&shared, root.join("node_modules/@example/shared")).unwrap();

    run_build(&[app.display().to_string()]).unwrap();
    let result = Command::new(app.join("app")).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "42\n");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn frontend_only_vite_projects_get_a_static_server_entry() {
    let entry = write_static_asset_server_entry().unwrap();
    let source = std::fs::read_to_string(&entry).unwrap();
    assert!(source.contains("createServer"));
    assert!(source.contains("thawServeAsset(response, request.url)"));
    std::fs::remove_file(entry).unwrap();
}

#[test]
fn vite_assets_are_embedded_with_routes_and_content_types() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-assets-{}", std::process::id()));
    std::fs::create_dir_all(directory.join("assets")).unwrap();
    std::fs::write(directory.join("index.html"), "<main>hello</main>").unwrap();
    std::fs::write(directory.join("assets/app.js"), "console.log('hello')").unwrap();
    std::fs::write(
        directory.join("assets/image.png"),
        [0x89, 0x50, 0x4e, 0x47, 0xff],
    )
    .unwrap();

    let shim = generate_asset_shim(&directory).unwrap();
    assert!(shim.contains("decodeURIComponent(raw)"));
    assert!(shim.contains("thawAssetRouteDecoded(thawAssetPath(path))"));
    assert!(shim.contains("if (path === \"/\") { return \"text/html; charset=utf-8\"; }"));
    assert!(shim.contains("if (path === \"/assets/app.js\") { return \"console.log('hello')\"; }"));
    assert!(shim.contains("if (path === \"/assets/image.png\") { return \"89504e47ff\"; }"));
    assert!(shim.contains("if (path === \"/assets/image.png\") { return \"hex\"; }"));
    assert!(shim.contains("function thawAssetRoute(path: string): string"));
    assert!(shim.contains("function thawServeAsset(response:"));

    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn asset_paths_decode_once_before_lookup_and_reject_bad_escapes() {
    let directory = std::env::temp_dir().join(format!("thaw-cli-asset-url-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("my image.png"), [1, 2]).unwrap();
    std::fs::write(directory.join("literal%20#.txt"), "percent").unwrap();
    let shim = generate_asset_shim(&directory).unwrap();
    assert!(shim.contains("if (path === \"/my image.png\")"));
    assert!(shim.contains("if (path === \"/literal%20#.txt\")"));
    assert!(shim.contains("catch { return \"\"; }"));
    assert!(shim.contains("thawHasAssetDecoded(path)"));
    assert!(!shim.contains("path = thawAssetPath(path);"));
    let _ = std::fs::remove_dir_all(directory);
}

#[test]
fn encoded_asset_urls_match_literal_filenames_without_double_decoding() {
    let root = std::env::temp_dir().join(format!("thaw-cli-asset-exec-{}", std::process::id()));
    let assets = root.join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    std::fs::write(assets.join("my image.png"), [1, 2]).unwrap();
    std::fs::write(assets.join("literal%20#.txt"), "percent").unwrap();
    let input = root.join("server.ts");
    let output = root.join("app");
    std::fs::write(&input, "function main(): void { console.log(thawHasAsset('/my%20image.png')); console.log(thawAsset('/literal%2520%23.txt')); console.log(thawHasAsset('/bad%ZZ')); }").unwrap();
    build_with_assets(
        &input,
        &output,
        &[],
        &[],
        &[],
        &root.join("registry"),
        &[],
        false,
        Some(&assets),
    )
    .unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "true\npercent\nfalse\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cargo_artifact_json_unescapes_staticlib_path() {
    let filename = "/tmp/quoted\" target/libthaw_std.a";
    let message = serde_json::json!({
        "reason": "compiler-artifact",
        "target": { "name": "thaw_std" },
        "filenames": ["/tmp/other.rlib", filename],
    });
    assert_eq!(
        staticlib_artifact_path(&message.to_string(), "thaw-std"),
        Some(PathBuf::from(filename))
    );
}

#[test]
fn malformed_elf_program_offsets_return_error_without_overflow() {
    let path = std::env::temp_dir().join(format!("thaw-cli-bad-elf-{}", std::process::id()));
    let mut bytes = vec![0_u8; 64];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[4] = 2;
    bytes[5] = 1;
    bytes[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
    bytes[54..56].copy_from_slice(&56_u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&2_u16.to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    assert!(elf_has_program_interpreter(&path).is_err());
    let mut short_header = vec![0_u8; 68];
    short_header[..4].copy_from_slice(b"\x7fELF");
    short_header[4] = 2;
    short_header[5] = 1;
    short_header[32..40].copy_from_slice(&64_u64.to_le_bytes());
    short_header[54..56].copy_from_slice(&4_u16.to_le_bytes());
    short_header[56..58].copy_from_slice(&1_u16.to_le_bytes());
    std::fs::write(&path, short_header).unwrap();
    assert!(elf_has_program_interpreter(&path).is_err());
    let _ = std::fs::remove_file(path);
}

#[test]
fn http_listen_callback_runs_before_timers_and_accepts_a_host() {
    // Expected output recorded from node 22 for the same programs.
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-listen-order-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let programs = [
        (
            "order",
            r#"import * as http from "node:http";
function main(): void {
  const server = http.createServer((req, res) => { res.end("ok"); });
  server.listen(0, () => { console.log("cb"); });
  setTimeout(() => { console.log("t0"); }, 0);
  setImmediate(() => { console.log("imm"); });
  Promise.resolve().then(() => console.log("micro"));
  setTimeout(() => { console.log("t200"); server.close(); }, 200);
}
"#,
            "micro\ncb\nt0\nimm\nt200\n",
        ),
        (
            "host",
            r#"import * as http from "node:http";
function main(): void {
  const server = http.createServer((req, res) => { res.end("ok"); });
  server.listen(0, "127.0.0.1", () => { console.log("listening"); server.close(); });
}
"#,
            "listening\n",
        ),
    ];
    for (name, source, expected) in programs {
        let entry = directory.join(format!("{name}.ts"));
        std::fs::write(&entry, source).unwrap();
        let executable = directory.join(name);
        build_with_assets(
            &entry,
            &executable,
            &[],
            &[],
            &[],
            &directory.join("registry"),
            &[],
            false,
            None,
        )
        .unwrap();
        let output = Command::new(&executable).output().unwrap();
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{name}");
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn http_server_address_and_response_typed_fetch_match_node() {
    // Expected output recorded from node 22 for the same programs (explicit host: node's default
    // host for `listen(0)` is the IPv6 wildcard).
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-server-address-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let programs = [
        (
            "address",
            r#"import * as http from "node:http";
function main(): void {
  const srv = http.createServer(() => {});
  console.log(srv.address());
  srv.listen(0, "127.0.0.1", () => {
    const a = (srv as any).address();
    console.log(typeof a.port, a.family, a.address);
    srv.close(() => console.log(srv.address()));
  });
}
"#,
            "null\nnumber IPv4 127.0.0.1\nnull\n",
        ),
        (
            "get_in_callback",
            r#"import * as http from "node:http";
function main(): void {
  const srv = http.createServer((req, res) => { res.statusCode = 201; res.end("body"); });
  srv.listen(0, "127.0.0.1", () => {
    const port = (srv.address() as any).port;
    http.get("http://127.0.0.1:" + port + "/", (res: any) => {
      let data = "";
      res.on("data", (c: any) => { data += c; });
      res.on("end", () => { console.log("got", res.statusCode, data); srv.close(); });
    });
  });
}
"#,
            "got 201 body\n",
        ),
        (
            "response",
            r#"import * as http from "node:http";
async function main(): Promise<void> {
  const srv = http.createServer((req, res) => { res.statusCode = 201; res.setHeader("x-a", "b"); res.end('{"k":1}'); });
  await new Promise<void>((r) => srv.listen(0, "127.0.0.1", () => r()));
  const port = (srv.address() as any).port;
  const r: Response = await fetch("http://127.0.0.1:" + port + "/");
  console.log(r.status, r.ok, r.headers.get("x-a"), r.statusText);
  console.log(await r.json());
  const r2: Response = await fetch("http://127.0.0.1:" + port + "/");
  console.log(await r2.text());
  srv.close();
}
"#,
            "201 true b Created\n{ k: 1 }\n{\"k\":1}\n",
        ),
    ];
    for (name, source, expected) in programs {
        let entry = directory.join(format!("{name}.ts"));
        std::fs::write(&entry, source).unwrap();
        let executable = directory.join(name);
        build_with_assets(
            &entry,
            &executable,
            &[],
            &[],
            &[],
            &directory.join("registry"),
            &[],
            false,
            None,
        )
        .unwrap();
        let output = Command::new(&executable).output().unwrap();
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{name}");
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn embedded_frontend_and_api_run_without_the_asset_directory() {
    let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-fullstack-{}-{port}", std::process::id()));
    let assets = directory.join("dist");
    std::fs::create_dir_all(assets.join("assets")).unwrap();
    std::fs::write(
        assets.join("index.html"),
        "<main>Thaw SPA</main><script src=/assets/app.js></script>",
    )
    .unwrap();
    std::fs::write(assets.join("assets/app.js"), "console.log('vite')").unwrap();
    std::fs::write(
        assets.join("assets/app.css"),
        "@font-face{src:url('/assets/font.woff2')}",
    )
    .unwrap();
    std::fs::write(assets.join("assets/font.woff2"), [0, 1, 2, 0xff]).unwrap();
    let entry = directory.join("server.ts");
    std::fs::write(
        &entry,
        format!(
            r#"import {{ createServer }} from "node:http";
function main(): void {{
  const server = createServer((request: {{ method: string; url: string; statusCode: number; __thaw_body: () => string }}, response: {{ statusCode: number; setHeader: (name: string, value: any) => boolean; end: (body: string) => boolean; write: (body: string) => boolean; __thaw_endEncoded: (content: string, encoding: string) => boolean }}): boolean => {{
    if (request.url === "/api/message") {{
      response.setHeader("Content-Type", "application/json; charset=utf-8");
      return response.end(request.method === "POST" ? "{{\"saved\":true}}" : "{{\"message\":\"hello\"}}");
    }}
    if (request.method === "GET" && thawServeAsset(response, request.url)) {{ return true; }}
    response.statusCode = 404;
    return response.end("Not Found");
  }});
  server.__thaw_listenMany({}, 6);
}}
"#,
            port
        ),
    )
    .unwrap();
    let executable = directory.join("app");
    build_with_assets(
        &entry,
        &executable,
        &[],
        &[],
        &[],
        &directory.join("registry"),
        &[],
        false,
        Some(&assets),
    )
    .unwrap();
    std::fs::remove_dir_all(&assets).unwrap();

    let child = Command::new(&executable)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    fn request(port: u16, method: &str, target: &str) -> Vec<u8> {
        let mut stream = (0..200)
            .find_map(|_| match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => Some(stream),
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(5));
                    None
                }
            })
            .expect("compiled full-stack server did not start listening");
        stream
            .write_all(
                format!(
                    "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        response
    }
    let responses = [
        request(port, "GET", "/"),
        request(port, "GET", "/assets/app.js?hash=1"),
        request(port, "GET", "/assets/app.css"),
        request(port, "GET", "/assets/font.woff2"),
        request(port, "GET", "/orders/42"),
        request(port, "POST", "/api/message"),
    ];
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(responses[0].ends_with(b"<main>Thaw SPA</main><script src=/assets/app.js></script>"));
    assert!(responses[1].ends_with(b"console.log('vite')"));
    assert!(responses[2].windows(8).any(|value| value == b"text/css"));
    assert!(responses[3].ends_with(&[0, 1, 2, 0xff]));
    assert!(responses[4].ends_with(b"<main>Thaw SPA</main><script src=/assets/app.js></script>"));
    assert!(responses[5].ends_with(b"{\"saved\":true}"));
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn adapts_typed_dynamic_callable_results_to_natural_calls() {
    let function = thaw_bridge::DtsFunction {
        param_field_constraints: Vec::new(),
        name: "customAlphabet".into(),
        generic: None,
        params: vec![
            (
                "alphabet".into(),
                thaw_bridge::DtsType::Native(thaw_hir::HirType::Str),
            ),
            (
                "defaultSize".into(),
                thaw_bridge::DtsType::Native(thaw_hir::HirType::Optional(Box::new(
                    thaw_hir::HirType::F64,
                ))),
            ),
        ],
        required_params: 1,
        rest_param: None,
        ret: thaw_bridge::DtsType::Native(thaw_hir::HirType::CallableFunction(
            vec![thaw_hir::HirType::Optional(Box::new(
                thaw_hir::HirType::F64,
            ))],
            thaw_hir::HirOptionalMask::from_bools(&[true]),
            None,
            Box::new(thaw_hir::HirType::Str),
        )),
    };
    let no_observed_arities = std::collections::BTreeSet::new();
    let (target, shim) =
        typed_dynamic_declaration("nanoid", &function, false, &no_observed_arities, None).unwrap();
    assert!(target.starts_with("__thaw_typed_callable_"));
    assert!(shim.contains("defaultSize?: number | undefined"));
    assert!(shim.contains("const invoke: (arg0?: number | undefined) => string"));
    assert!(shim.contains("callDynamicValue(callable"));

    let (_, napi_shim) =
        typed_dynamic_declaration("native", &function, true, &no_observed_arities, None).unwrap();
    assert!(napi_shim.contains("callNativeAddonValue(callable"));
}

#[test]
fn keeps_a_promise_of_an_opaque_payload_as_a_promise_on_thaw_js() {
    let function = thaw_bridge::DtsFunction {
        param_field_constraints: Vec::new(),
        name: "once".into(),
        generic: None,
        params: vec![
            (
                "emitter".into(),
                thaw_bridge::DtsType::Native(thaw_hir::HirType::Json),
            ),
            (
                "event".into(),
                thaw_bridge::DtsType::Native(thaw_hir::HirType::Json),
            ),
            (
                "options".into(),
                thaw_bridge::DtsType::Native(thaw_hir::HirType::Optional(Box::new(
                    thaw_hir::HirType::Json,
                ))),
            ),
        ],
        required_params: 2,
        rest_param: None,
        ret: thaw_bridge::DtsType::Unsupported(format!(
            "{}: array element has no native collection layout",
            thaw_bridge::PROMISE_PAYLOAD_UNSUPPORTED
        )),
    };
    let arities = std::collections::BTreeSet::from([3usize]);
    let (_, thaw_js) =
        typed_dynamic_declaration("tjs!node:events", &function, false, &arities, None).unwrap();
    assert!(
        thaw_js.contains(
            "__arity_3(emitter: Json, event: Json, options: Json | undefined): Promise<Json>;"
        ),
        "{thaw_js}"
    );
    assert!(thaw_js.contains("): Promise<Json> {"), "{thaw_js}");
    assert!(!thaw_js.contains(": Json;"), "{thaw_js}");

    // thaw-js keeps its own opaque-handle return.
    let (_, legacy) =
        typed_dynamic_declaration("node:events", &function, false, &arities, None).unwrap();
    assert!(legacy.contains("): JsValue;"), "{legacy}");
    assert!(!legacy.contains("Promise<"), "{legacy}");

    // A `Promise<any>` payload is still erased to a plain Json result on thaw-js.
    let erased = thaw_bridge::DtsFunction {
        ret: thaw_bridge::DtsType::Unsupported("`any` is not supported".into()),
        ..function.clone()
    };
    let (_, erased_thaw_js) =
        typed_dynamic_declaration("tjs!node:events", &erased, false, &arities, None).unwrap();
    assert!(!erased_thaw_js.contains("Promise<"), "{erased_thaw_js}");
}

#[test]
fn widens_callable_union_parameters_at_the_legacy_engine_boundary() {
    let function = thaw_bridge::DtsFunction {
        param_field_constraints: Vec::new(),
        name: "replace".into(),
        generic: None,
        params: vec![(
            "replacement".into(),
            thaw_bridge::DtsType::Native(thaw_hir::HirType::Union(vec![
                thaw_hir::HirType::CallableFunction(
                    vec![thaw_hir::HirType::Str],
                    thaw_hir::HirOptionalMask::from_bools(&[false]),
                    Some(Box::new(thaw_hir::HirType::Json)),
                    Box::new(thaw_hir::HirType::Str),
                ),
                thaw_hir::HirType::Str,
            ])),
        )],
        required_params: 1,
        rest_param: None,
        ret: thaw_bridge::DtsType::Native(thaw_hir::HirType::Str),
    };
    let (_, declaration) = typed_dynamic_declaration(
        "text-kit",
        &function,
        false,
        &std::collections::BTreeSet::new(),
        None,
    )
    .unwrap();
    assert!(declaration.contains("replacement: Json"));
}

#[test]
fn renders_namespace_scoped_options_for_legacy_engine_arity_dispatch() {
    let functions = thaw_bridge::parse_dts(
        r#"declare namespace ParcelWatcher {
            export type BackendType = "fs-events" | "watchman" | "inotify" | "windows";
            export interface Options { backend?: BackendType; }
            export type SubscribeCallback = (err: Error | null, events: Event[]) => unknown;
            export interface Event { type: "create" | "update" | "delete"; path: string; }
            export function subscribe(dir: string, fn: SubscribeCallback, opts?: Options): Promise<void>;
        }
        export = ParcelWatcher;"#,
    )
    .unwrap();
    let function = functions
        .iter()
        .find(|function| function.name == "subscribe")
        .unwrap();
    let (_, declaration) = typed_dynamic_declaration(
        "@parcel/watcher",
        function,
        false,
        &std::collections::BTreeSet::new(),
        None,
    )
    .unwrap();
    assert!(
        declaration.contains("fn: Json, opts: { backend: string | undefined }"),
        "{declaration}"
    );
}

#[test]
fn thaw_js_declares_an_object_bearing_union_parameter_as_json() {
    // validator's `isIP(str, versionOrOptions?: string | number | { version: ... })`: on thaw-js the
    // arity-2 declaration and its wrapper must both take `Json` for that parameter. A `Json` argument
    // cannot coerce into the `Object` member of a declared union, so the call would fall back.
    let functions = thaw_bridge::parse_dts(
        "export declare function isIP(str: string, versionOrOptions?: string | number | { version: string | number | undefined }): boolean;",
    )
    .unwrap();
    let function = functions
        .iter()
        .find(|function| function.name == "isIP")
        .unwrap();
    let (_, declaration) = typed_dynamic_declaration(
        "tjs!validator",
        function,
        false,
        &std::collections::BTreeSet::from([2usize]),
        Some(37),
    )
    .unwrap();
    assert!(!declaration.contains("{ version"), "{declaration}");
    assert!(
        declaration.contains("__arity_2(str: string, versionOrOptions: Json)"),
        "{declaration}"
    );
}

#[test]
fn jit_rejection_reasons_distinguish_signature_from_body() {
    let mut function = thaw_bridge::DtsFunction {
        param_field_constraints: Vec::new(),
        name: "parse".into(),
        generic: None,
        params: vec![(
            "value".into(),
            thaw_bridge::DtsType::Native(thaw_hir::HirType::Json),
        )],
        required_params: 1,
        rest_param: None,
        ret: thaw_bridge::DtsType::Native(thaw_hir::HirType::F64),
    };
    let reason = jit_rejection_reason("exports.parse = value => value", &function);
    assert!(reason.contains("parameter `value` has unsupported JIT type"));
    assert!(reason.contains("Json"));

    function.params[0].1 = thaw_bridge::DtsType::Native(thaw_hir::HirType::F64);
    assert!(
        jit_rejection_reason("exports.parse = value => Date.now()", &function)
            .contains("function body uses an expression")
    );
}

#[test]
fn wasm_host_detection_only_enables_wasm_users() {
    assert!(!source_uses_wasm("module.exports = value => value + 1"));
    assert!(source_uses_wasm("new WebAssembly.Module(bytes)"));
    assert!(source_uses_wasm("require('wasi')"));
}

#[test]
fn wasm_feature_scan_reads_bundle_text_textually() {
    // The build scans the bundles' text (shim_generation: `required_runtime_features` over each bundle).
    // The scan is a plain substring match, so it is conservative: a mention in a comment or a string also
    // selects the `wasm` feature. A false positive only costs the feature's link size.
    assert!(source_uses_wasm(
        "const m = new WebAssembly.Instance(new WebAssembly.Module(bytes));"
    ));
    assert!(source_uses_wasm("WebAssembly.validate(bytes)"));
    assert!(source_uses_wasm("// WebAssembly is not used here"));
    assert!(source_uses_wasm("const s = 'WebAssembly';"));
    assert!(source_uses_wasm("require('node:wasi')"));
    assert!(!source_uses_wasm("module.exports = value => value + 1"));
}

#[test]
fn tls_host_detection_only_enables_tls_bundles() {
    assert!(!source_uses_tls("module.exports = value => value + 1"));
    assert!(source_uses_tls("__thaw_tls_connect(host, port)"));
}

#[test]
fn brotli_host_detection_only_enables_brotli_users() {
    assert!(!source_uses_brotli("new CompressionStream('gzip')"));
    assert!(source_uses_brotli("brotliCompressSync(input)"));
    assert!(source_uses_brotli("new BrotliCompress()"));
}

#[test]
fn intl_host_detection_only_enables_intl_users() {
    assert!(!source_uses_intl("module.exports = value => value + 1"));
    assert!(!source_uses_intl("value.localeCompare(other)"));
    // Every Intl constructor is backed by the icu4x data now (see
    // `required_runtime_features` and thaw-js `intl_list.rs`), so each one
    // enables the feature.
    assert!(source_uses_intl("new Intl.DateTimeFormat('ja-JP')"));
    assert!(source_uses_intl("new Intl.NumberFormat('de-DE')"));
    assert!(source_uses_intl("new Intl.ListFormat('fr')"));
    assert!(source_uses_intl("new Intl.Locale('ja-JP')"));
    assert!(source_uses_intl(
        "Intl.PluralRules.supportedLocalesOf(['en'])"
    ));
    assert!(source_uses_intl("new Intl.Collator('de')"));
    assert!(source_uses_intl("new Intl.Segmenter('th')"));
    assert!(source_uses_intl("new Intl.RelativeTimeFormat('en')"));
}

#[test]
fn node_compat_manifest_directory_loads_sorted_and_rejects_duplicates() {
    let dir = std::env::temp_dir().join(format!("thaw-nc-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("b.json"),
        r#"{"name":"b","expect":"matched","source":"1"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("a.json"),
        r#"{"name":"a","expect":"matched","source":"2"}"#,
    )
    .unwrap();
    std::fs::write(dir.join("note.txt"), "ignored").unwrap();
    let loaded = load_node_compat_manifest(&dir).unwrap();
    let names: Vec<_> = loaded["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["a", "b"]);
    // a missing `X.json` falls back to the directory `X/`
    let sibling = dir.with_extension("json");
    assert_eq!(load_node_compat_manifest(&sibling).unwrap(), loaded);
    std::fs::write(
        dir.join("c.json"),
        r#"{"name":"a","expect":"matched","source":"3"}"#,
    )
    .unwrap();
    assert!(load_node_compat_manifest(&dir)
        .unwrap_err()
        .contains("duplicate"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn node_compat_manifest_covers_each_public_builtin_family() {
    let manifest = load_node_compat_manifest(std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/node-compat"
    )))
    .unwrap()
    .to_string();
    for builtin in [
        "assert",
        "async_hooks",
        "buffer",
        "child_process",
        "cluster",
        "console",
        "constants",
        "crypto",
        "dgram",
        "diagnostics_channel",
        "dns",
        "dns/promises",
        "domain",
        "events",
        "fs",
        "fs/promises",
        "http",
        "http2",
        "https",
        "inspector",
        "inspector/promises",
        "module",
        "net",
        "os",
        "path",
        "path/posix",
        "path/win32",
        "perf_hooks",
        "process",
        "punycode",
        "querystring",
        "readline",
        "readline/promises",
        "repl",
        "stream",
        "stream/consumers",
        "stream/promises",
        "stream/web",
        "string_decoder",
        "test",
        "test/reporters",
        "timers",
        "timers/promises",
        "tls",
        "trace_events",
        "tty",
        "url",
        "util",
        "util/types",
        "v8",
        "vm",
        "wasi",
        "worker_threads",
        "zlib",
    ] {
        assert!(
            manifest.contains(&format!("node:{builtin}")),
            "Node compatibility manifest does not cover node:{builtin}"
        );
    }
}

include!("tests/jit_exports.rs");
include!("tests/jit_analysis.rs");
include!("tests/external_classes.rs");
include!("tests/builtin_function_aliases.rs");
include!("tests/callback_object_with_live_field.rs");
include!("tests/dirent_handles.rs");
include!("tests/thaw_js_rejected_promise.rs");
include!("tests/push_bytes_into_any_array.rs");
include!("tests/dynamic_value_lowering.rs");
include!("tests/top_level_fetch_response.rs");
include!("tests/app_corpus_family_fixes.rs");
include!("tests/overload_inference.rs");
include!("tests/http_server_options_dynamic.rs");
include!("tests/http_connection_event.rs");
include!("tests/self_reference_forward_bindings.rs");
include!("tests/node_builtin_argument_validation.rs");
include!("tests/fs_argument_validation.rs");
include!("tests/net_argument_validation.rs");
include!("tests/native_closure_json_arguments.rs");
include!("tests/http_strict_content_length.rs");
include!("tests/http_any_response_fields.rs");
include!("tests/extends_js_realm_class.rs");
include!("tests/http_server_response_errors.rs");
include!("tests/stream_argument_validation.rs");
include!("tests/shim_pruning.rs");
include!("tests/x.rs");
include!("tests/native_request_pause.rs");
include!("tests/http_pipelined_garbage.rs");

include!("tests/array_callable_expression.rs");
include!("tests/intl_unit_matrix.rs");

include!("tests/native_http_arena.rs");

include!("tests/async_callback_nested_drain.rs");

include!("tests/stream_destroy_util.rs");

include!("tests/zlib_option_validation.rs");
include!("tests/buffer_callback_bulk.rs");

include!("tests/exit_handler_throw_with_bytes.rs");

include!("tests/zlib_stream_lifecycle.rs");

include!("tests/process_active_resources.rs");

include!("tests/dynamic_overload_dispatch.rs");
include!("tests/json_parse_fast.rs");

#[test]
fn embedded_compat_and_package_bundle_names_are_logical_sources() {
    use thaw_parser::common::{FileName, Spanned};

    let compat = compat_case_source_name("nested parse");
    assert_eq!(compat, FileName::Custom("compat case nested parse".into()));
    let source = "function main(): void {}";
    let (module, map) =
        thaw_parser::parse_typescript_with_source_map_named(source, compat.clone()).unwrap();
    assert_eq!(
        map.lookup_char_pos(module.body[0].span().lo)
            .file
            .name
            .as_ref(),
        &compat
    );

    let bundle = registry_bundle_js_source_name("pkg", true);
    assert_eq!(bundle, FileName::Custom("pkg bundle JavaScript".into()));
    let (module, map) = thaw_parser::parse_javascript_with_source_map_named(
        "exports.make = () => 1;",
        bundle.clone(),
    )
    .unwrap();
    assert_eq!(
        map.lookup_char_pos(module.body[0].span().lo)
            .file
            .name
            .as_ref(),
        &bundle
    );
    assert_eq!(
        registry_bundle_js_source_name("pkg", false),
        FileName::Custom("pkg missing bundle JavaScript".into())
    );

    let function = thaw_bridge::parse_dts("export declare function make(): number;")
        .unwrap()
        .remove(0);
    assert_eq!(
        jit_export_named("exports.make = () => 1;", &bundle, "make", true, &function).is_some(),
        jit_export("exports.make = () => 1;", "make", true, &function).is_some()
    );
    assert!(jit_export_named("exports.make = ;", &bundle, "make", true, &function).is_none());
    assert_eq!(
        jit_rejection_reason_named("exports.make = ;", &bundle, &function),
        "package JavaScript could not be parsed for specialization"
    );
}

#[test]
fn text_encoding_named_util_and_globals_compile_and_run() {
    let directory =
        std::env::temp_dir().join(format!("thaw-cli-text-encoding-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let input = directory.join("main.ts");
    let output = directory.join("app");
    std::fs::write(
        &input,
        r#"import { TextEncoder, TextDecoder } from 'node:util';

function main(): void {
  const encoder = new TextEncoder();
  const destination = new Uint8Array(5);
  destination.set = (): void => {};
  const into = encoder.encodeInto('A😀B', destination);
  const written = Array.from(new Uint8Array(destination.buffer));

  let invalidInput = '';
  try {
    new TextDecoder().decode({ buffer: new ArrayBuffer(1), byteOffset: 0, byteLength: 1 } as any);
  } catch (error: any) {
    invalidInput = error.name;
  }

  const decoder = new TextDecoder('utf-8', { fatal: true });
  const first = decoder.decode(new Uint8Array([65]), { stream: true });
  let fatal = false;
  try {
    decoder.decode(new Uint8Array([255]));
  } catch (error: any) {
    fatal = error.name === 'TypeError';
  }
  const fresh = decoder.decode(new Uint8Array([239, 187, 191, 66]));

  const globalEncoder = new globalThis.TextEncoder();
  const globalDecoder = new globalThis.TextDecoder();
  console.log(JSON.stringify([
    TextEncoder === globalThis.TextEncoder,
    TextDecoder === globalThis.TextDecoder,
    into,
    written,
    invalidInput,
    [first, fatal, fresh],
    globalDecoder.decode(globalEncoder.encode('web'))
  ]));
}

// Expected stdout:
// [true,true,{"read":3,"written":5},[65,240,159,152,128],"TypeError",["A",true,"B"],"web"]
"#,
    )
    .unwrap();
    build(
        &input,
        &output,
        &[],
        &[],
        &[],
        &directory.join("registry"),
        &[],
    )
    .unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "[true,true,{\"read\":3,\"written\":5},[65,240,159,152,128],\"TypeError\",[\"A\",true,\"B\"],\"web\"]\n"
    );
    let _ = std::fs::remove_dir_all(directory);
}

include!("tests/util_error_codes.rs");
