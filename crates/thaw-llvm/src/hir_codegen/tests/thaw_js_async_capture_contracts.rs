// An `async` arrow lowers to `new Promise(executor)`; the JsValue its executor closure captured (one retained
// reference) is released once the executor finished or, when it suspended, when the Promise settles.

#[test]
fn async_arrow_releases_the_jsvalue_its_executor_captured() {
    let new = "$new$k::Emitter$arity0".bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let source = format!(
        "declare function __thaw_typed_tjs_{new}(): JsValue;
         function main(): void {{
           const c = __thaw_typed_tjs_{new}();
           const f = async (x: JsValue) => x;
           f(c);
         }}"
    );
    let module = thaw_parser::parse_typescript(&source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "thaw_js_async_capture");
    compiler.compile_program(&program).unwrap();
    let ir = compiler.print_to_string();
    assert!(ir.contains("release_executor_captured_js_handle"), "{ir}");
    assert!(ir.contains("@thaw_promise_on_settle("), "{ir}");
}
