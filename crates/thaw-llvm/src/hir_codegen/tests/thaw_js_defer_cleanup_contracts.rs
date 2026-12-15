// The error-cleanup block of a selected dynamic method call drains the runtime deferred-release stack exactly when
// the arguments carry a registered-callback wrapper (`__thaw_js_defer_release_rt`).

fn defer_cleanup_ir(arguments: &str) -> String {
    defer_cleanup_ir_of(&format!(
        "declare function mk(): JsValue;
         function main(): void {{
           const target = mk();
           const result = target.invoke({arguments});
           console.log(result);
         }}"
    ))
}

fn defer_cleanup_ir_of(source: &str) -> String {
    let module = thaw_parser::parse_typescript(source).unwrap();
    let mut program = thaw_hir::lower_module(&module).unwrap();
    // the CLI runs this pass after lowering; it adds the deferred-release wrapper
    thaw_hir::release_jsvalue_locals(&mut program);
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "thaw_js_defer_cleanup");
    compiler.compile_program(&program).unwrap();
    compiler.print_to_string()
}

// Drain calls (`thaw_tjs_defer_drain`) inside `selected_method_arg_cleanup` blocks, and in the whole module.
fn cleanup_drains(ir: &str) -> (usize, usize) {
    let mut in_cleanup = false;
    let (mut cleanup, mut total) = (0, 0);
    for line in ir.lines() {
        // block labels may carry a trailing `; preds = ...` comment
        if !line.starts_with(' ') && line.split(';').next().is_some_and(|label| label.trim_end().ends_with(':')) {
            in_cleanup = line.starts_with("selected_method_arg_cleanup");
        }
        if line.contains("call ") && line.contains("@thaw_tjs_defer_drain(") {
            total += 1;
            if in_cleanup {
                cleanup += 1;
            }
        }
    }
    (cleanup, total)
}

#[test]
fn selected_method_cleanup_drains_the_defer_stack_once_when_arguments_carry_a_listener_wrapper() {
    let ir = defer_cleanup_ir("() => {}");
    let (cleanup, total) = cleanup_drains(&ir);
    assert_eq!(cleanup, 1, "{ir}");
    // the normal exit drains too
    assert_eq!(total, 2, "{ir}");
}

// A `JsValue`/`any` receiver in a plain function lowers to the `_raw` selected-call callee, which shares the compile
// path (and the drain point) of the `_handle` callee.
#[test]
fn raw_selected_method_cleanup_drains_the_defer_stack_once_when_arguments_carry_a_listener_wrapper() {
    let ir = defer_cleanup_ir_of(
        "function main(): void {
           loadScript(\"globalThis.target = { invoke() {} };\");
           const target: JsValue = getDynamicValue(\"target\");
           target.invoke(() => {});
         }",
    );
    let (cleanup, total) = cleanup_drains(&ir);
    assert_eq!(cleanup, 1, "{ir}");
    assert_eq!(total, 2, "{ir}");
}

#[test]
fn selected_method_cleanup_has_no_drain_without_a_listener_wrapper() {
    let ir = defer_cleanup_ir("1");
    assert_eq!(cleanup_drains(&ir), (0, 0), "{ir}");
}
