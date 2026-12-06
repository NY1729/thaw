// Process entry hands the compiled stack-limit slot to the host, so compiled code that later runs
// on a coroutine thread can have its limit swapped for that thread's stack (thaw-arena stack_guard).

#[test]
fn entry_registers_the_stack_limit_slot_after_storing_the_limit() {
    let (_, ir) = thaw_js_routed_ir("function main(): void { console.log(1); }");
    let limit = ir.find("call i64 @thaw_stack_guard_limit()").expect("limit read at entry");
    let register = ir
        .find("call void @thaw_stack_guard_register(ptr @__thaw_stack_limit)")
        .unwrap_or_else(|| panic!("slot not registered: {ir}"));
    assert!(limit < register, "register must follow the limit store: {ir}");
}

#[test]
fn thread_local_globals_make_every_mutable_global_per_thread() {
    let source = "let counter = 1; function bump(): void { counter += 1; } function main(): void { bump(); console.log(counter); }";
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let ir_for = |thread_local: bool| {
        let mut compiler = HirCompiler::new(&context, "thread_local_globals");
        compiler.set_thread_local_globals(thread_local);
        compiler.compile_program(&program).unwrap();
        compiler.print_to_string()
    };
    let shared = ir_for(false);
    assert!(shared.contains("@__thaw_pending_exception = internal global ptr"), "{shared}");
    let per_thread = ir_for(true);
    for global in ["__thaw_pending_exception", "__thaw_stack_limit", "__thaw_global_counter"] {
        assert!(
            per_thread.contains(&format!("@{global} = internal thread_local(localexec) global")),
            "{global} must be thread-local: {per_thread}"
        );
    }
}
