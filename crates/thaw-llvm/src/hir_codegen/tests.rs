use super::*;
use thaw_hir::HirOptionalMask;

#[test]
fn to_int32_matches_node_at_the_edges() {
    let output = compile_and_run(
        r#"
        function main(): void {
            const values: number[] = [NaN, Infinity, -Infinity, 0, -0, 0.5, -0.5, 1.9, -1.9,
                2147483647, 2147483648, -2147483649, 4294967295, 4294967296, 4294967297.5,
                -4294967297.5, 9007199254740992, 9223372036854774784, 9223372036854775808,
                9223372036854777856, -9223372036854774784, -9223372036854775808,
                -9223372036854777856, 1e20, -1e20, 1e300];
            for (const v of values) console.log(v | 0, v >>> 0, 1 / (v | 0));
        }
        "#,
        "to_int32_matches_node_at_the_edges",
    );
    // Node 22 output for the same program
    let expected = "0 0 Infinity\n".repeat(7)
        + "1 1 1\n-1 4294967295 -1\n\
           2147483647 2147483647 4.656612875245797e-10\n\
           -2147483648 2147483648 -4.656612873077393e-10\n\
           2147483647 2147483647 4.656612875245797e-10\n\
           -1 4294967295 -1\n0 0 Infinity\n1 1 1\n-1 4294967295 -1\n0 0 Infinity\n\
           -1024 4294966272 -0.0009765625\n0 0 Infinity\n2048 2048 0.00048828125\n\
           1024 1024 0.0009765625\n0 0 Infinity\n-2048 4294965248 -0.00048828125\n\
           1661992960 1661992960 6.016872658714511e-10\n\
           -1661992960 2632974336 -6.016872658714511e-10\n0 0 Infinity\n";
    assert_eq!(output, expected);
}

#[test]
fn remainder_of_large_and_special_values_matches_node() {
    let output = compile_and_run(
        r#"
        function main(): void {
            const lhs: number[] = [1702500000000000000, 9007199254740994, 9223372036854774784,
                -9223372036854774784, 9223372036854774784, 9223372036854775808,
                -9223372036854775808, 1e19, 7, -10, -0, 5.5, 5, 5, 5, Infinity];
            const rhs: number[] = [2147483648, 3, 7, 7, -1, 3, -1, 3, 9223372036854774784, 5, 5, 2,
                Infinity, 0, NaN, 2];
            for (let i = 0; i < lhs.length; i++) console.log(lhs[i] % rhs[i], 1 / (lhs[i] % rhs[i]));
        }
        "#,
        "remainder_of_large_and_special_values_matches_node",
    );
    // Node 22 output for the same program
    assert_eq!(
        output,
        "1377452032 7.259780934426035e-10\n1 1\n6 0.16666666666666666\n\
         -6 -0.16666666666666666\n0 Infinity\n2 0.5\n-0 -Infinity\n1 1\n\
         7 0.14285714285714285\n-0 -Infinity\n-0 -Infinity\n1.5 0.6666666666666666\n\
         5 0.2\nNaN NaN\nNaN NaN\nNaN NaN\n"
    );
}

#[test]
fn overloaded_callable_uses_its_physical_layout() {
    let physical = HirType::CallableFunction(
        vec![HirType::F64],
        HirOptionalMask::default(),
        Some(Box::new(HirType::Str)),
        Box::new(HirType::Bool),
    );
    let metadata = HirType::OverloadedFunction(
        vec![HirType::Function(
            vec![HirType::Str],
            Box::new(HirType::Str),
        )],
        Box::new(physical.clone()),
    );
    assert_eq!(raw_value_layout(&metadata), raw_value_layout(&physical));
}

#[test]
fn overloaded_calls_use_selected_returns_and_evaluate_once() {
    let output = compile_and_run(
        r#"
        let targetReads = 0;
        let argumentReads = 0;
        let implementations = 0;
        function pick(value: number): number;
        function pick(value: string): string;
        function pick(value: number | string | boolean): number | string | boolean {
            implementations++;
            return value;
        }
        function target() { targetReads++; return pick; }
        function argument(): number { argumentReads++; return 7; }
        function main(): void {
            const numberResult: number = target().call(undefined, argument());
            const stringResult: string = pick.apply(undefined, ["ok"]);
            console.log(numberResult, stringResult, targetReads, argumentReads, implementations);
        }
        "#,
        "overloaded_calls_use_selected_returns_and_evaluate_once",
    );
    assert_eq!(output, "7 ok 1 1 2\n");
}

#[test]
fn overloaded_rest_skips_implementation_fallback_slot() {
    let output = compile_and_run(
        r#"
        function choose(value: number): number;
        function choose(value: string, ...tail: number[]): string;
        function choose(value: number | string, fallback?: string | number[], ...tail: number[]): number | string {
            return typeof value === "number" ? value : value + tail[0];
        }
        function main(): void {
            const result: string = choose("x", 7);
            console.log(result);
        }
        "#,
        "overloaded_rest_skips_implementation_fallback_slot",
    );
    assert_eq!(output, "x7\n");
}

#[test]
fn overloaded_object_member_rest_skips_implementation_fallback_slot() {
    let output = compile_and_run(
        r#"
        function choose(value: number): number;
        function choose(value: string, ...tail: number[]): string;
        function choose(value: number | string, fallback?: string | number[], ...tail: number[]): number | string {
            return typeof value === "number" ? value : value + tail[0];
        }
        function main(): void {
            const object = { choose };
            const result: string = object.choose("x", 7);
            console.log(result);
        }
        "#,
        "overloaded_object_member_rest_skips_implementation_fallback_slot",
    );
    assert_eq!(output, "x7\n");
}

#[test]
fn overloaded_callback_uses_selected_context_and_adapts_physical_abi() {
    let output = compile_and_run(
        r#"
        function transform(kind: number, callback: (value: number) => number): number;
        function transform(kind: string, callback: (value: string) => string): string;
        function transform(kind: number | string, callback: (value: number | string) => number | string): number | string {
            if (typeof kind === "number") return callback(kind);
            return callback(kind);
        }
        function main(): void {
            const numberResult: number = transform(4, value => value + 1);
            const stringResult: string = transform("selected", value => value.toUpperCase());
            console.log(numberResult, stringResult);
        }
        "#,
        "overloaded_callback_uses_selected_context_and_adapts_physical_abi",
    );
    assert_eq!(output, "5 SELECTED\n");
}

fn cc_command() -> Command {
    let mut command = Command::new("cc");
    if cfg!(target_os = "linux") {
        command.arg("-no-pie");
        // thaw-runtime's num-bigint pulls in libm (log/exp/log2); the real `thaw build` link adds -lm too.
        // Listed first with --no-as-needed so the DSO is kept even though the archives come later.
        command.args(["-Wl,--no-as-needed", "-lm"]);
    }
    command
}
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The terminating signal of a finished child (always `None` on Windows).
#[cfg(unix)]
fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}
#[cfg(windows)]
fn exit_signal(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}

#[test]
fn napi_constructor_arity_symbols_share_the_same_export() {
    assert_eq!(
        napi_constructor_export_name("$new$Database$arity0"),
        Some("Database")
    );
    assert_eq!(
        napi_constructor_export_name("$new$Database$arity2"),
        Some("Database")
    );
    assert_eq!(
        napi_constructor_export_name("$new$Database$arity1$overload0"),
        Some("Database")
    );
    assert_eq!(napi_constructor_export_name("ordinary"), None);
}

#[test]
fn compiles_typed_napi_collection_arguments_and_results() {
    let module = thaw_parser::parse_typescript(
        r#"declare function __thaw_typed_napi_737761705475706c65(value: [number, string]): [string, number];
           declare function __thaw_typed_napi_737472696e6773(value: string[]): string[];
           declare function __thaw_typed_napi_626f6f6c73(value: boolean[]): boolean[];
           declare function __thaw_typed_napi_6e6573746564(value: string[][]): string[][];
           declare function __thaw_typed_napi_6f626a65637473(value: { name: string }[]): { name: string }[];
           declare function __thaw_typed_napi_6e756c6c61626c65(value: string | null): string | null;
           declare function __thaw_typed_napi_6e756c6c61626c656172726179(value: (string | null)[]): (string | null)[];
           declare function __thaw_typed_napi_6f7074696f6e616c(value: string | undefined): string | undefined;
           declare function __thaw_typed_napi_6e756c6c697368(value: string | null | undefined): string | null | undefined;
           declare function __thaw_typed_napi_6f7074696f6e616c6172726179(value: (string | undefined)[]): (string | undefined)[];
           function main(): void {
               const value: [number, string] = [7, "value"];
               const swapped: [string, number] = __thaw_typed_napi_737761705475706c65(value);
               const strings: string[] = __thaw_typed_napi_737472696e6773(["a", "b"]);
               const bools: boolean[] = __thaw_typed_napi_626f6f6c73([true, false]);
               const nested: string[][] = __thaw_typed_napi_6e6573746564([["a"]]);
               const objects: { name: string }[] = __thaw_typed_napi_6f626a65637473([{ name: "a" }]);
               const nullable: string | null = __thaw_typed_napi_6e756c6c61626c65(null);
               const nullableArray: (string | null)[] = __thaw_typed_napi_6e756c6c61626c656172726179(["a", null]);
               const optional: string | undefined = __thaw_typed_napi_6f7074696f6e616c(undefined);
               const nullish: string | null | undefined = __thaw_typed_napi_6e756c6c697368(undefined);
               const optionalArray: (string | undefined)[] = __thaw_typed_napi_6f7074696f6e616c6172726179(["a", undefined]);
               console.log(swapped[0]);
               console.log(strings[0]);
               console.log(bools[0]);
               console.log(nested[0][0]);
               console.log(objects[0].name);
               console.log(nullable);
               console.log(nullableArray[1]);
               console.log(optional);
               console.log(nullish);
               console.log(optionalArray[1]);
           }"#,
    )
    .unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "typed_napi_tuple");
    compiler.compile_program(&program).unwrap();
}

/// Builds the given TS source into a standalone native binary (linking
/// thaw-arena's staticlib too, since array-using programs call into
/// it), runs it with the given extra environment variables, and
/// returns its captured stdout. This is the same pipeline thaw-cli
/// drives, just inlined for testing.
fn compile_and_run(source: &str, test_name: &str) -> String {
    compile_and_run_with_env(source, test_name, &[])
}

fn compile_and_run_with_env(source: &str, test_name: &str, envs: &[(&str, &str)]) -> String {
    compile_and_run_output_with_env(source, test_name, envs).0
}

fn compile_and_run_output(source: &str, test_name: &str) -> (String, String) {
    compile_and_run_output_with_env(source, test_name, &[])
}

fn compile_and_run_output_with_env(
    source: &str,
    test_name: &str,
    envs: &[(&str, &str)],
) -> (String, String) {
    let output = compile_and_run_raw(source, test_name, envs);
    assert!(
        output.status.success(),
        "binary exited {:?} (terminated by signal {:?}): stdout: {} stderr: {}",
        output.status.code(),
        exit_signal(&output.status),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// For programs that must end unsuccessfully (an unhandled rejection of
/// `main` exits 1 in Node as well): `(stdout, stderr, exit code)`.
fn compile_and_run_failing(source: &str, test_name: &str) -> (String, String, Option<i32>) {
    let output = compile_and_run_raw(source, test_name, &[]);
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

fn compile_and_run_raw(
    source: &str,
    test_name: &str,
    envs: &[(&str, &str)],
) -> std::process::Output {
    compile_and_run_raw_as(source, test_name, envs, false)
}

/// `commonjs` selects the entry's module kind (what thaw-cli derives from the source): a
/// CommonJS entry drains `process.nextTick` right after the main script, an ES module's does not.
fn compile_and_run_raw_as(
    source: &str,
    test_name: &str,
    envs: &[(&str, &str)],
    commonjs: bool,
) -> std::process::Output {
    compile_and_run_raw_with_opt(
        source,
        test_name,
        envs,
        commonjs,
        inkwell::OptimizationLevel::Default,
    )
}

/// `compile_and_run_raw_as` with the backend optimisation level chosen by the caller.
fn compile_and_run_raw_with_opt(
    source: &str,
    test_name: &str,
    envs: &[(&str, &str)],
    commonjs: bool,
    codegen_opt: inkwell::OptimizationLevel,
) -> std::process::Output {
    let output = compile_and_run_raw_once(source, test_name, envs, commonjs, codegen_opt);
    // THAW_TEST_DIFF_MIDEND=1: also build with the mid-end off (`OptimizationLevel::None` selects the
    // coroutine-only pipeline, the same as `THAW_CODEGEN_MIDEND=off`, plus an -O0 backend) and require
    // identical stdout and exit code. THAW_TEST_DIFF_LOG=<file> gets one line per compared program.
    if std::env::var_os("THAW_TEST_DIFF_MIDEND").is_some()
        && matches!(codegen_opt, inkwell::OptimizationLevel::Default)
    {
        let off_name = format!("{test_name}_midend_off");
        let off = compile_and_run_raw_once(
            source,
            &off_name,
            envs,
            commonjs,
            inkwell::OptimizationLevel::None,
        );
        if let Some(log) = std::env::var_os("THAW_TEST_DIFF_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
            {
                let _ = writeln!(f, "{test_name}");
            }
        }
        assert_eq!(
            (String::from_utf8_lossy(&off.stdout), off.status.code()),
            (
                String::from_utf8_lossy(&output.stdout),
                output.status.code()
            ),
            "MIDEND DIVERGENCE (off vs O2) in {test_name}"
        );
    }
    output
}

fn compile_and_run_raw_once(
    source: &str,
    test_name: &str,
    envs: &[(&str, &str)],
    commonjs: bool,
    codegen_opt: inkwell::OptimizationLevel,
) -> std::process::Output {
    // A routed build's shim declares typed calls into script globals as `__thaw_typed_tjs_*`.
    let source = source.replace("__thaw_typed_js_", "__thaw_typed_tjs_");
    let source = source.as_str();
    // The shared source map keeps the spans resolvable, so `Error.stack` frames get `file:line:col`.
    let (module, _) = thaw_parser::parse_typescript_with_shared_source_map_named(
        source,
        thaw_parser::common::FileName::Custom("input.ts".into()),
    )
    .unwrap();
    // Routed mode, as thaw-cli sets it (HIR lowering reads a thread-local, the compiler a field).
    let mut program = thaw_hir::lower_module(&module).unwrap();
    // `("THAW_TEST_RELEASE_LOCALS", "1")` in `envs` runs the pass thaw-cli applies after lowering (it drops the
    // handle lease of a `JsValue` local), for the lease-leak tests.
    if envs
        .iter()
        .any(|(key, _)| *key == "THAW_TEST_RELEASE_LOCALS")
    {
        thaw_hir::release_jsvalue_locals(&mut program);
    }
    // THAW_TEST_HIR=<file> writes the lowered HIR (debug aid next to THAW_TEST_IR)
    if let Some(path) = std::env::var_os("THAW_TEST_HIR") {
        std::fs::write(path, format!("{program:#?}")).unwrap();
    }

    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, test_name);
    compiler.set_commonjs_entry(commonjs);
    compiler.set_codegen_opt(codegen_opt);
    compiler.compile_program(&program).unwrap();
    if let Some(path) = std::env::var_os("THAW_TEST_IR") {
        std::fs::write(path, compiler.print_to_string()).unwrap();
    }

    let dir = std::env::temp_dir().join(format!(
        "thaw-hir-codegen-test-{test_name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let obj_path = dir.join("out.o");
    let exe_path = dir.join("out");

    compiler.write_object_file(&obj_path).unwrap();

    // Match thaw-cli and always link every runtime archive -- an
    // unreferenced static archive member is
    // simply never pulled in, same reasoning as thaw-cli's build().
    let arena_lib = build_staticlib("thaw-arena");
    let runtime_lib = build_staticlib("thaw-runtime");
    let std_lib = build_staticlib("thaw-std");
    // thaw-js carries its own thaw-intl copy (feature `intl`), like thaw-cli.
    // (thaw-cli also enables it when the source names the `Intl` global: `required_runtime_features`.)
    let wants_intl = compiler.uses_intl() || source.contains("Intl");
    let mut linker = cc_command();
    linker.arg(&obj_path).arg(&arena_lib);
    linker
        // `std_lib`/`runtime_lib` have a genuine two-way symbol
        // dependency now (see the sibling `compile_and_invoke_lambda`'s
        // own comment on this same pattern) -- listed twice each so a
        // single left-to-right archive scan resolves both directions.
        .arg(&std_lib)
        .arg(&runtime_lib)
        .arg(&std_lib)
        .arg(&runtime_lib)
        .args(thaw_js_link_args(&std_lib, &runtime_lib, wants_intl));
    let link_status = linker
        .arg("-o")
        .arg(&exe_path)
        .status()
        .expect("failed to invoke system `cc` linker");
    assert!(link_status.success(), "linking failed");

    let output = Command::new(&exe_path)
        .envs(envs.iter().copied())
        .output()
        .expect("failed to execute compiled binary");
    if exit_signal(&output.status).is_some() {
        diagnose_crashed_binary(&exe_path, envs);
    }
    // THAW_TEST_KEEP=1 keeps the built binary for debugging.
    if std::env::var_os("THAW_TEST_KEEP").is_some() {
        eprintln!("kept test binary: {}", exe_path.display());
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
    output
}

/// A compiled test program killed by a signal (heap corruption showed up this
/// way intermittently in CI and never locally): collect evidence for the
/// failure report instead of just the exit status. Re-runs the same binary a
/// bounded number of times with glibc's checking allocator, which names the
/// corruption kind, and, when `gdb` is installed, once under it for a
/// backtrace. Only runs on the failure path; the test still fails.
fn diagnose_crashed_binary(exe_path: &std::path::Path, envs: &[(&str, &str)]) {
    eprintln!("--- crash diagnostics for {} ---", exe_path.display());
    for command in [("uname", &["-srm"][..]), ("ldd", &["--version"][..])] {
        if let Ok(out) = Command::new(command.0).args(command.1).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            eprintln!("{}: {}", command.0, text.lines().next().unwrap_or(""));
        }
    }
    let mut crashes = 0;
    for attempt in 0..40 {
        let out = Command::new(exe_path)
            .envs(envs.iter().copied())
            .env("MALLOC_CHECK_", "3")
            .env("MALLOC_PERTURB_", ((attempt % 254) + 1).to_string())
            .output();
        let Ok(out) = out else { continue };
        if exit_signal(&out.status).is_some() {
            crashes += 1;
            if crashes <= 3 {
                eprintln!(
                    "checked rerun {attempt}: signal {:?}: stderr: {}",
                    exit_signal(&out.status),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
    }
    eprintln!("checked reruns that crashed: {crashes}/40");
    // Valgrind sees out-of-bounds writes and use-after-free in the compiled code itself (glibc's checks and ASAN's
    // malloc interposition only see what goes through libc): the first reports are printed when the tool is installed.
    if Command::new("valgrind").arg("--version").output().is_ok() {
        for attempt in 0..3 {
            let Ok(out) = Command::new("valgrind")
                .args([
                    "-q",
                    "--error-exitcode=99",
                    "--num-callers=20",
                    "--track-origins=yes",
                ])
                .arg(exe_path)
                .envs(envs.iter().copied())
                .output()
            else {
                break;
            };
            let text = String::from_utf8_lossy(&out.stderr);
            if out.status.code() == Some(99) || exit_signal(&out.status).is_some() {
                eprintln!(
                    "valgrind attempt {attempt}:\n{}",
                    text.chars().take(6000).collect::<String>()
                );
                break;
            }
        }
    } else {
        eprintln!("valgrind available: false");
    }
    let gdb = Command::new("gdb").arg("--version").output().is_ok();
    eprintln!("gdb available: {gdb}");
    if gdb {
        for attempt in 0..20 {
            let Ok(out) = Command::new("gdb")
                .args([
                    "-batch",
                    "-ex",
                    "run",
                    "-ex",
                    "bt 25",
                    "-ex",
                    "info registers rip",
                ])
                .arg(exe_path)
                .output()
            else {
                break;
            };
            let text = String::from_utf8_lossy(&out.stdout);
            if text.contains("SIGABRT")
                || text.contains("SIGSEGV")
                || text.contains("received signal")
            {
                eprintln!("gdb attempt {attempt}:\n{text}");
                break;
            }
        }
    }
}

/// The link tail of a routed (thaw-js) build, as thaw-cli's: the thaw-js archive, a trailing std/runtime pass
/// (thaw-js reaches them through `extern "C"` only), and every symbol thaw-js finds with
/// `dlsym(RTLD_DEFAULT, ...)` (thaw-cli's `js_callback_export_args` / `thaw_js_extra_export_args` /
/// `thaw_js_ready_export_args`: without them a bare, unawaited top-level async call never drains its native
/// continuation queue). thaw-js carries its own thaw-intl copy (feature `intl`) when `intl` is set.
fn thaw_js_link_args(
    std_lib: &std::path::Path,
    runtime_lib: &std::path::Path,
    intl: bool,
) -> Vec<std::ffi::OsString> {
    let thaw_js_lib = if intl {
        build_staticlib_with_features("thaw-js", &["intl"])
    } else {
        build_staticlib("thaw-js")
    };
    let mut args: Vec<std::ffi::OsString> =
        vec![thaw_js_lib.into(), std_lib.into(), runtime_lib.into()];
    for sym in [
        "thaw_runtime_poll_one",
        "thaw_runtime_set_js_job_hooks",
        "thaw_runtime_queue_js_job",
        "thaw_runtime_cancel_js_job",
        "thaw_runtime_set_js_turn_hook",
        "thaw_runtime_microtask_checkpoint",
        "thaw_promise_state",
        "thaw_promise_mark_handled",
        "thaw_promise_subscribe",
        "thaw_runtime_run_in_slot",
        "thaw_runtime_async_work_pending",
        "thaw_runtime_run_until_idle",
        "thaw_http_poll_servers",
        "thaw_error_set_prop",
        "thaw_error_delete_prop",
        "thaw_json_borrowed_tracked_handle_id",
        "thaw_json_borrowed_tracked_error_text",
        "thaw_function_label_for",
        "thaw_mock_clock_set",
        "thaw_mock_clock_clear",
        "thaw_runtime_async_hooks_set",
        "thaw_runtime_async_frames_set",
        "thaw_runtime_abort_pending_work",
        "thaw_runtime_park_ready",
        "thaw_runtime_adopt_ready",
    ] {
        args.push(format!("-Wl,--export-dynamic-symbol={sym}").into());
    }
    args.extend(["-ldl", "-lm"].map(std::ffi::OsString::from));
    args
}

/// Builds `pkg` as a staticlib (if not already built) and returns the
/// path to the resulting `.a` file, by parsing `cargo build`'s JSON
/// artifact output -- robust to `CARGO_TARGET_DIR` overrides, unlike
/// guessing a relative path.
fn build_staticlib(pkg: &str) -> std::path::PathBuf {
    build_staticlib_with_features(pkg, &[])
}

/// `build_staticlib` with explicit cargo features (default features stay on, as for plain
/// `build_staticlib`; thaw-js has none by default).
///
/// Builds of one package with different feature sets rewrite the same `lib<pkg>.a`, so the build and
/// the pinning of its result to a per-feature-set path happen under an exclusive file lock (it holds
/// across test threads and across shard processes); a concurrent test asking for another feature set
/// cannot swap the archive between the build and the link.
fn build_staticlib_with_features(pkg: &str, features: &[&str]) -> std::path::PathBuf {
    let lock = std::fs::File::create(std::env::temp_dir().join("thaw-llvm-test-staticlib.lock"))
        .expect("cannot create the staticlib build lock");
    lock.lock().expect("cannot take the staticlib build lock");
    let mut build = Command::new("cargo");
    build.args(["build", "--release", "-p", pkg, "--message-format=json"]);
    let joined = features.join(",");
    if !features.is_empty() {
        build.args(["--features", &joined]);
    }
    let output = build
        .output()
        .unwrap_or_else(|e| panic!("failed to invoke `cargo build -p {pkg}`: {e}"));
    assert!(output.status.success(), "building {pkg} failed");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let target_name = pkg.replace('-', "_");
    for line in stdout.lines() {
        if !line.contains(&format!("\"name\":\"{target_name}\"")) {
            continue;
        }
        if let Some(idx) = line.find("\"filenames\":[\"") {
            let rest = &line[idx + "\"filenames\":[\"".len()..];
            if let Some(end) = rest.find(".a\"") {
                let path = &rest[..end + 2];
                if path.ends_with(".a") {
                    let built = std::path::PathBuf::from(path);
                    let pinned = built.with_file_name(format!(
                        "thaw-test-{pkg}-{}.a",
                        if features.is_empty() {
                            "default".into()
                        } else {
                            features.join("+")
                        }
                    ));
                    // Link under a private name, then rename over the pinned path: a test that got
                    // this path earlier and is linking against it never sees it missing.
                    let scratch = pinned.with_extension(format!("{}.tmp", std::process::id()));
                    let _ = std::fs::remove_file(&scratch);
                    std::fs::hard_link(&built, &scratch).expect("cannot pin the built staticlib");
                    std::fs::rename(&scratch, &pinned).expect("cannot pin the built staticlib");
                    return pinned;
                }
            }
        }
    }
    panic!("could not find a staticlib for `{pkg}` in `cargo build` output:\n{stdout}");
}

fn compile_and_invoke_lambda(source: &str, test_name: &str, event_body: &str) -> (String, String) {
    let (mut requests, stdout) = compile_and_invoke_lambda_events(source, test_name, &[event_body]);
    (requests.remove(0), stdout)
}

fn compile_and_invoke_lambda_events(
    source: &str,
    test_name: &str,
    events: &[&str],
) -> (Vec<String>, String) {
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, test_name);
    compiler.compile_program(&program).unwrap();

    let dir = std::env::temp_dir().join(format!(
        "thaw-hir-codegen-test-{test_name}-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let obj_path = dir.join("out.o");
    let exe_path = dir.join("out");
    compiler.write_object_file(&obj_path).unwrap();

    let std_lib = build_staticlib("thaw-std");
    let runtime_lib = build_staticlib("thaw-runtime");
    let link_status = cc_command()
        .arg(&obj_path)
        .arg(build_staticlib("thaw-arena"))
        // `std_lib`/`runtime_lib` now have a genuine two-way symbol
        // dependency (thaw-std's `json.rs` calls a couple of
        // thaw-runtime date/string helpers; thaw-runtime's `AnyKey`/
        // any-array search call thaw-std's `Json` comparison helpers,
        // see thaw-std's own doc comment on `thaw_json_strict_equal`) --
        // a single left-to-right archive scan only resolves the
        // *forward* direction, so each is listed twice (a portable fix
        // that needs no `--start-group`/`--end-group` linker-specific
        // support): the second `std_lib` pass picks up what the first
        // `runtime_lib` pass left outstanding.
        .arg(&std_lib)
        .arg(&runtime_lib)
        .arg(&std_lib)
        .arg(&runtime_lib)
        .arg("-o")
        .arg(&exe_path)
        .status()
        .expect("failed to invoke system `cc` linker");
    assert!(link_status.success(), "linking failed");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let events = events
        .iter()
        .map(|event| event.to_string())
        .collect::<Vec<_>>();
    let invocation_count = events.len();
    let (tx, rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for event_body in events {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf).unwrap();
            let response = format!(
            "HTTP/1.1 200 OK\r\nLambda-Runtime-Aws-Request-Id: test-req-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            event_body.len(),
            event_body
        );
            conn.write_all(response.as_bytes()).unwrap();
            drop(conn);

            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            conn.read_to_end(&mut buf).unwrap();
            tx.send(String::from_utf8_lossy(&buf).into_owned()).unwrap();
            conn.write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        }
    });

    let mut child = Command::new(&exe_path)
        .env("AWS_LAMBDA_RUNTIME_API", &addr)
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to spawn compiled Lambda handler binary");
    let post_requests = (0..invocation_count)
        .map(|_| {
            rx.recv_timeout(Duration::from_secs(10))
                .expect("handler never posted to the mock runtime API")
        })
        .collect();
    server.join().unwrap();
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    (
        post_requests,
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

include!("tests/async.rs");
include!("tests/classes.rs");
include!("tests/control_flow.rs");
include!("tests/core.rs");
include!("tests/collections.rs");
include!("tests/native_builtins.rs");
include!("tests/ffi.rs");
include!("tests/types.rs");
include!("tests/values.rs");
// Every `tests/*_contracts.rs` file is included by `build.rs` (a new test file needs no line here).
include!(concat!(env!("OUT_DIR"), "/contract_tests.rs"));

#[test]
fn immediate_jsvalue_identity_lambda_reads_capture_without_retaining_environment() {
    let value = HirParam {
        name: "value".into(),
        ty: HirType::JsValue,
    };
    let program = HirProgram {
        functions: vec![HirFunction {
            name: "immediate_capture".into(),
            params: vec![value.clone()],
            ret: HirType::JsValue,
            is_async: false,
            body: vec![HirStmt::Return(Some(HirExpr::Call(
                Box::new(HirExpr::Lambda(
                    vec![value.clone()],
                    Vec::new(),
                    HirType::JsValue,
                    Box::new(HirExpr::Var("value".into())),
                )),
                Vec::new(),
            )))],
        }],
        ..HirProgram::default()
    };
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "immediate_capture");
    compiler.compile_program(&program).unwrap();
    let ir = compiler.print_to_string();
    let symbol = ir.find("@immediate_capture(").unwrap();
    let start = ir[..symbol].rfind("define ").unwrap();
    let end = ir[symbol..]
        .find("\n}")
        .map(|offset| symbol + offset)
        .unwrap();
    let function_ir = &ir[start..end];
    assert!(
        function_ir.contains("load i64"),
        "expected the original JsValue parameter to be read: {function_ir}"
    );
    assert!(
        !function_ir.contains("thaw_js_retain_handle"),
        "identity capture must not retain an environment: {function_ir}"
    );
    assert!(
        !function_ir.contains("__thaw_lambda_"),
        "identity capture must not construct a closure: {function_ir}"
    );
}

include!("tests/library_mode.rs");

include!("tests/forof_tuple_round8.rs");
include!("tests/unary_plus_array_round9.rs");
include!("tests/invalid_date_inspect_round9.rs");
include!("tests/undefined_json_array_round9.rs");
include!("tests/iterator_inspect_round10.rs");
include!("tests/typed_array_inspect_round10.rs");

/// Debug aid: `THAW_TEST_SRC=<file.ts> cargo test ... scratch_run_file -- --ignored --nocapture`
/// compiles and runs the file on the thaw-js lane and prints stdout/stderr.
#[test]
#[ignore]
fn scratch_run_file() {
    let Ok(path) = std::env::var("THAW_TEST_SRC") else {
        return;
    };
    let source = std::fs::read_to_string(path).unwrap();
    let output = compile_and_run_raw(&source, "scratch", &[]);
    println!("STDOUT:\n{}", String::from_utf8_lossy(&output.stdout));
    println!("STDERR:\n{}", String::from_utf8_lossy(&output.stderr));
    println!("STATUS: {:?}", output.status.code());
}
