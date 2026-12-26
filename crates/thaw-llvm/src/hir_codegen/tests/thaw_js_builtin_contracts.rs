// Node builtin shims on thaw-js (`THAW_JS_RUNTIME=1`): callbacks with rest parameters on class
// operations, plain-data value exports and the routed handle-to-Json conversion.

fn hex(key: &str) -> String {
    key.bytes().map(|b| format!("{b:02x}")).collect()
}

fn compile_routed(source: &str, name: &str) -> (bool, String) {
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, name);
    compiler.compile_program(&program).unwrap();
    (compiler.uses_thaw_js(), compiler.print_to_string())
}

#[test]
fn thaw_js_callback_types_include_rest_parameter_callables() {
    use thaw_hir::HirType::*;
    let rest = CallableFunction(
        vec![],
        Default::default(),
        Some(Box::new(Json)),
        Box::new(Void),
    );
    assert!(thaw_js_callback_type(&rest) && thaw_js_param_type(&rest));
    assert!(thaw_js_callback_type(&Optional(Box::new(rest.clone()))));
    let fixed = CallableFunction(vec![F64], Default::default(), None, Box::new(Void));
    assert!(thaw_js_callback_type(&fixed));
    // a rest of non-plain elements, or a non-plain result, still stays on JS engine
    assert!(!thaw_js_callback_type(&CallableFunction(
        vec![],
        Default::default(),
        Some(Box::new(JsValue)),
        Box::new(Void)
    )));
    assert!(!thaw_js_callback_type(&CallableFunction(
        vec![],
        Default::default(),
        None,
        Box::new(Promise(Box::new(F64)))
    )));
}

#[test]
fn routed_class_method_takes_a_rest_callback_and_registers_a_closure_identity() {
    let new = hex("$new$k::Emitter$arity0");
    let on = hex("$method$k::Emitter$on$overload0$arity2");
    let routed = |closure: &str| {
        let source = format!(
            "declare function __thaw_typed_tjs_{new}(): JsValue;
             declare function __thaw_typed_tjs_{on}(receiver: JsValue, event: Json, listener: (...args: Json[]) => void): JsValue;
             function main(): void {{
               const emitter = __thaw_typed_tjs_{new}();
               __thaw_typed_tjs_{on}(emitter, \"x\", {closure});
             }}"
        );
        let (uses_thaw_js, ir) = compile_routed(&source, "thaw_js_class_rest_callback");
        assert!(uses_thaw_js, "{ir}");
        assert!(ir.contains("@thaw_tjs_class_call("), "{ir}");
        // the same closure registered for `on` and `off` is one callback
        assert!(ir.contains("call void @thaw_tjs_callback_identity("), "{ir}");
        ir
    };
    // an `any` rest may be handed a function: live arguments
    let live = routed("(...args: Json[]): void => { console.log(args.length); }");
    assert!(live.contains("@thaw_tjs_register_native_callback_graph("), "{live}");
    assert!(live.contains("__thaw_tjs_handle__"), "{live}");
    // a typed parameter keeps the JSON-text route
    let text = routed("(x: number): void => { console.log(x); }");
    assert!(text.contains("__thaw_tjs_cb__"), "{text}");
    assert!(text.contains("call i64 @thaw_tjs_register_callback("), "{text}");
}

#[test]
fn routed_plain_value_export_is_a_class_call_returning_plain_data() {
    let eol = hex("$value$k::EOL$arity0");
    let source = format!(
        "declare function __thaw_typed_tjs_{eol}(): string;
         let eol: string = __thaw_typed_tjs_{eol}();
         function main(): void {{ console.log(eol.length); }}"
    );
    let (uses_thaw_js, ir) = compile_routed(&source, "thaw_js_plain_value");
    assert!(uses_thaw_js, "{ir}");
    assert!(ir.contains("@thaw_tjs_class_call("), "{ir}");
}

#[test]
fn routed_live_handle_to_json_conversion_captures_the_graph_instead_of_an_empty_object() {
    let source = "function main(): void {
           const handle: JsValue = retainDynamicJson({ a: 1 });
           const copy: Json = __thaw_json_host_from_dynamic(handle);
           console.log(copy);
         }";
    let (uses_thaw_js, ir) = compile_routed(source, "thaw_js_host_json");
    assert!(uses_thaw_js, "{ir}");
    assert!(
        ir.contains("@thaw_tjs_capture_handle_graph_result("),
        "{ir}"
    );
    assert!(!ir.contains("routed_no_host_json"), "{ir}");
}

#[test]
fn thaw_js_graph_callback_types_accept_live_parameters_and_nested_callables() {
    use thaw_hir::HirType::*;
    let json_callable = CallableFunction(
        vec![Optional(Box::new(Json)), Optional(Box::new(Json))],
        Default::default(),
        None,
        Box::new(Void),
    );
    assert!(thaw_js_graph_callback_type(&Function(vec![JsValue], Box::new(Void))));
    // an `any`-typed return (`(...args: any[]) => any`) crosses as a handle, like the graph adapter's JsValue arm
    assert!(thaw_js_graph_callback_type(&Function(vec![JsValue], Box::new(JsValue))));
    assert!(thaw_js_graph_callback_type(&Function(
        vec![JsValue, Array(Box::new(Json))],
        Box::new(Void)
    )));
    assert!(thaw_js_graph_callback_type(&Optional(Box::new(Function(
        vec![JsValue],
        Box::new(Void)
    )))));
    assert!(thaw_js_graph_callback_type(&Function(
        vec![JsValue, json_callable.clone()],
        Box::new(Void)
    )));
    // the plain-data predicate is unchanged: a JsValue listener still stays off the text route
    assert!(!thaw_js_callback_type(&Function(vec![JsValue], Box::new(Void))));
    // rejected: a non-plain leaf, a Promise result, bytes, a rest callable parameter
    assert!(!thaw_js_graph_callback_type(&Function(
        vec![Map(Box::new(Str), Box::new(F64))],
        Box::new(Void)
    )));
    assert!(!thaw_js_graph_callback_type(&Function(
        vec![JsValue],
        Box::new(Promise(Box::new(F64)))
    )));
    assert!(!thaw_js_graph_callback_type(&Function(vec![Bytes], Box::new(Void))));
    assert!(!thaw_js_graph_callback_type(&Function(
        vec![CallableFunction(vec![], Default::default(), Some(Box::new(Json)), Box::new(Void))],
        Box::new(Void)
    )));
}

// `Date()` without `new` and the bare `Date` value read the realm's Date. Expected output recorded
// from node v22.23: `typeof Date()` is "string", a bare `Date` is identical to itself, and `Date(0)`
// ignores its argument and returns the current date string.
#[test]
fn date_call_and_bare_date_value_read_the_realm_date() {
    let source = r#"function main(): void {
  const realDate: any = Date;
  console.log(typeof Date(), Date().length > 20, Date === realDate);
  console.log(typeof (Date as any)(0), (Date as any)(0).length > 20);
}"#;
    assert_eq!(
        compile_and_run(source, "date_call_realm"),
        "string true true\nstring true\n"
    );
    // The routed thaw-js lane compiles the same realm reads (run-level thaw-js is covered by thaw-cli).
    let module = thaw_parser::parse_typescript(source).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    let context = Context::create();
    let mut compiler = HirCompiler::new(&context, "date_call_realm_routed");
    compiler.compile_program(&program).unwrap();
    assert!(compiler.uses_thaw_js());
}

#[test]
fn thaw_js_callback_parameters_accept_promise_union_members() {
    use HirType::*;
    let union = Union(vec![Str, Promise(Box::new(F64))]);
    assert!(thaw_js_callback_type(&Function(vec![union.clone()], Box::new(F64))));
    assert!(thaw_js_param_type(&Function(vec![union], Box::new(F64))));
    // a promise of non-plain data still cannot cross
    let opaque = Union(vec![Str, Promise(Box::new(Function(vec![], Box::new(Void))))]);
    assert!(!thaw_js_callback_type(&Function(vec![opaque], Box::new(F64))));
}
