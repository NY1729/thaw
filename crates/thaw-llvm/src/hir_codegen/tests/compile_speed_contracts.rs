fn compile_speed_ir(source: &str) -> String {
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "compile_speed");
    compiler.compile_program(&program).unwrap();
    compiler.module.verify().unwrap();
    compiler.print_to_string()
}

#[test]
fn identical_string_constants_are_emitted_once() {
    let ir = compile_speed_ir(
        r#"
        function main(): void {
            const a: Record<string, number> = {};
            console.log("shared literal text");
            console.log("shared literal text");
            console.log("shared literal text");
        }
    "#,
    );
    let copies = ir
        .lines()
        .filter(|line| line.starts_with('@') && line.contains("c\"shared literal text\\00\""))
        .count();
    assert_eq!(copies, 1, "{ir}");
}

#[test]
fn synthetic_error_stores_live_in_one_shared_function() {
    let ir = compile_speed_ir(
        r#"
        function call(f: (x: number) => number, g: (x: number) => number): number {
            return f(1) + g(2);
        }
        function main(): void {
            console.log(call((x) => x + 1, (x) => x * 2));
        }
    "#,
    );
    assert_eq!(ir.matches("define internal ptr @thaw_set_synthetic_error").count(), 1, "{ir}");
    // The stores into the pending-exception globals are no longer repeated per throw site.
    let setter_calls = ir.matches("call ptr @thaw_set_synthetic_error").count();
    let direct_frames = ir.matches("call ptr @thaw_error_frame").count();
    assert!(setter_calls >= 1, "{ir}");
    assert_eq!(direct_frames, 1, "only the shared setter calls thaw_error_frame:\n{ir}");
}

#[test]
fn call_free_leaf_functions_drop_the_stack_guard_and_may_inline() {
    let context = Context::create();
    let module = thaw_parser::parse_typescript(
        r#"
        function sq(x: number): number { return x * x + 1; }
        function fib(n: number): number { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
        function main(): void { console.log(sq(3) + fib(5)); }
    "#,
    )
    .unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let mut compiler = HirCompiler::new(&context, "leaf_guard");
    compiler.compile_program(&program).unwrap();
    let noinline = inkwell::attributes::Attribute::get_named_enum_kind_id("noinline");
    let find = |suffix: &str| {
        compiler
            .module
            .get_functions()
            .find(|f| f.get_name().to_string_lossy().ends_with(suffix) && f.count_basic_blocks() > 0)
            .unwrap_or_else(|| panic!("no function ending in {suffix}"))
    };
    use inkwell::values::AnyValue;
    let (leaf, recursive) = (find("sq"), find("fib"));
    let attr = |f: inkwell::values::FunctionValue| {
        f.get_enum_attribute(inkwell::attributes::AttributeLoc::Function, noinline).is_some()
    };
    // Stack traces need the frame of a function that can run user code; a leaf has none to show.
    assert!(!attr(leaf), "leaf kept noinline:\n{}", leaf.print_to_string());
    assert!(attr(recursive), "recursive lost noinline:\n{}", recursive.print_to_string());
    assert!(leaf.print_to_string().to_string().contains("br i1 false"), "{}", leaf.print_to_string());
    assert!(!recursive.print_to_string().to_string().contains("br i1 false"));
}

#[test]
fn error_inspector_is_linked_only_for_programs_that_can_throw() {
    let plain = compile_speed_ir("function main(): void { console.log(\"hi\"); }");
    assert!(!plain.contains("call void @thaw_runtime_set_error_inspector"), "{plain}");
    let throwing = compile_speed_ir("function main(): void { throw new Error(\"boom\"); }");
    assert!(throwing.contains("call void @thaw_runtime_set_error_inspector"), "{throwing}");
    for source in [
        "function main(): void { console.log(new Error(\"q\")); }",
        "async function main(): Promise<void> { await Promise.resolve(1); }",
    ] {
        let ir = compile_speed_ir(source);
        assert!(ir.contains("call void @thaw_runtime_set_error_inspector"), "{source}\n{ir}");
    }
}

// A plain numeric class initializer is split: the hot half is one `__thaw_object_meta_slot` check that calls the cold
// half (the full original body, with every accessor and descriptor-flag lookup) when metadata is in use, and then
// plain stores with no lookup of its own. Dropping the check, or leaving a lookup in the hot half, must fail here.
#[test]
fn split_initializer_hot_half_checks_metadata_once_and_the_cold_half_keeps_the_lookups() {
    let ir = compile_speed_ir(
        r#"
        class P { x: number; y: number; constructor(x: number, y: number) { this.x = x; this.y = y; } }
        class S { name: string; constructor(name: string) { this.name = name; } }
        class D extends P { z: number; constructor(x: number, y: number, z: number) { super(x, y); this.z = z; } }
        function main(): void { console.log(new P(1, 2).x, new S("a").name, new D(1, 2, 3).z); }
    "#,
    );
    let body = |name: &str| -> String {
        let start = ir.find(&format!("define internal ptr @{name}(")).unwrap_or_else(|| panic!("no {name}:\n{ir}"));
        let rest = &ir[start..];
        rest[..rest.find("\n}\n").expect("function end")].to_string()
    };
    let (hot, cold) = (body("__thaw_class_P_initialize"), body("__thaw_class_P_initialize_cold"));
    assert!(hot.contains("load atomic i8, ptr @__thaw_object_meta_slot acquire"), "hot half lost its metadata check:\n{hot}");
    assert!(hot.contains("call ptr @__thaw_class_P_initialize_cold("), "hot half does not reach the cold half:\n{hot}");
    assert!(
        hot.contains("br i1 %object_meta_set, label %initializer_cold, label %initializer_hot"),
        "the cold half must be chosen by the loaded metadata flag, not a constant:\n{hot}"
    );
    for lookup in ["thaw_object_property_flags", "thaw_object_accessor"] {
        assert!(!hot.contains(lookup), "hot half does its own `{lookup}`:\n{hot}");
        assert!(cold.contains(lookup), "cold half lost `{lookup}`:\n{cold}");
    }
    assert!(!ir.contains("__thaw_class_S_initialize_cold"), "a string-field initializer must stay whole");
    assert!(!ir.contains("__thaw_class_D_initialize_cold"), "an initializer with a base call must stay whole");
    assert!(body("__thaw_class_S_initialize").contains("thaw_object_property_flags"), "the whole initializer keeps its lookups");
}
