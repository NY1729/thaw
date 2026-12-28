// Family 2: AOT classes extending a JS-realm class (IR shape: `lower/module/js_base.rs`).

fn js_base_ctor(key: &str) -> String {
    let hex: String = format!("$new${key}").bytes().map(|byte| format!("{byte:02x}")).collect();
    format!("__thaw_class_ctor_{hex}")
}

fn js_base_functions<'a>(program: &'a HirProgram, name: &str) -> &'a HirFunction {
    program.functions.iter().find(|function| function.name == name).unwrap_or_else(|| panic!("no function {name}"))
}

fn js_base_layout(program: &HirProgram, class: &str) -> Vec<(String, HirType)> {
    match &js_base_functions(program, &class_constructor_symbol(class)).ret {
        HirType::Object(fields) => fields.clone(),
        other => panic!("class `{class}` is not an object layout: {other:?}"),
    }
}

fn js_base_dump(program: &HirProgram, name: &str) -> String {
    format!("{:?}", js_base_functions(program, name).body)
}

#[test]
fn js_base_single_level_layout_and_construct() {
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class T extends {base} {{ n: number = 1; }}
        function main(): void {{ new T(); }}"#
    ));
    let layout = js_base_layout(&program, "T");
    assert_eq!(layout[0].0, "__thaw_class_identity_\u{1e}T\u{1f}stream::Transform");
    assert_eq!(layout[1], ("__thaw_base".to_string(), HirType::JsValue));
    assert_eq!(layout[2], ("__thaw_new_target".to_string(), HirType::JsValue));
    assert_eq!(layout[3].0, "n");
    let ctor = js_base_dump(&program, &class_constructor_symbol("T"));
    assert!(ctor.contains("__thaw_aot_class_handle") && ctor.contains("__thaw_new_target"), "{ctor}");
    let init = js_base_dump(&program, &class_initializer_symbol("T"));
    let construct = init.find("__thaw_construct_derived").unwrap_or_else(|| panic!("{init}"));
    assert!(init.contains("Str(\"stream::Transform\")"), "{init}");
    // The base is constructed before the field initialiser runs.
    assert!(construct < init.find("\"n\", Lit(F64(1.0))").expect("field init"), "{init}");
}

#[test]
fn js_base_chain_inherits_hidden_slots_and_forwards_new_target() {
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class C extends {base} {{ a: number = 1; }}
        class D extends C {{ b: number = 2; constructor() {{ super(); }} }}
        function main(): void {{ new D(); }}"#
    ));
    let layout = js_base_layout(&program, "D");
    assert_eq!(layout[0].0, "__thaw_class_identity_\u{1e}D\u{1f}C\u{1f}stream::Transform");
    assert_eq!(layout[1].0, "__thaw_base");
    assert_eq!(layout[2].0, "__thaw_new_target");
    assert_eq!(layout[3].0, "a");
    assert_eq!(layout[4].0, "b");
    // D's constructor stamps D; D's initializer only calls C's initializer, never the JS base itself.
    let ctor = js_base_dump(&program, &class_constructor_symbol("D"));
    assert!(ctor.contains("Str(\"D\")") && ctor.contains("__thaw_aot_class_handle"), "{ctor}");
    let init = js_base_dump(&program, &class_initializer_symbol("D"));
    assert!(!init.contains("__thaw_construct_derived"), "{init}");
    assert!(init.contains(&class_initializer_symbol("C")), "{init}");
}

#[test]
fn js_base_super_passes_options_through() {
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class T extends {base} {{ constructor(opts: any) {{ super(opts); }} }}
        function main(): void {{ new T({{ objectMode: true }}); }}"#
    ));
    let init = js_base_dump(&program, &class_initializer_symbol("T"));
    assert!(init.contains("__thaw_construct_derived") && init.contains("getDynamicValue"), "{init}");
    assert!(init.contains("opts"), "{init}");
}

#[test]
fn js_base_inherited_members_go_through_the_base_handle() {
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class T extends {base} {{
            go(x: string): void {{ this.push(x); this.pushed = true; }}
        }}
        function main(): void {{ new T().go("a"); }}"#
    ));
    let method = js_base_dump(&program, &class_method_symbol("T", "go"));
    assert!(method.contains("__thaw_base"), "{method}");
    assert!(method.contains("push"), "{method}");
    // the write `this.pushed = true` is a dynamic property set on the base handle
    assert!(method.contains("pushed"), "{method}");
}

#[test]
fn js_base_statics_read_through_the_class_value() {
    // The class value is the JS-visible `C'` (class token), whose `__proto__` is the base
    // constructor, so a plain dynamic property read on it inherits the base statics.
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class T extends {base} {{}}
        function main(): void {{ console.log(T.defaultHighWaterMark); }}"#
    ));
    let main = js_base_dump(&program, "main");
    assert!(main.contains("getDynamicProperty") && main.contains("defaultHighWaterMark"), "{main}");
    assert!(main.contains("__thaw_aot_class_handle"), "{main}");
}

#[test]
fn js_base_this_field_reads_are_guarded_until_super_returns() {
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class T extends {base} {{
            tag: string = 'a';
            opt: any = 1;
            get typed(): string {{ return this.tag; }}
            loose(): any {{ return this.opt; }}
        }}
        function main(): void {{ const t = new T(); console.log(t.tag); }}"#
    ));
    let typed = js_base_dump(&program, &class_getter_symbol("T", "typed", false));
    assert!(typed.contains("__thaw_aot_constructed") && typed.contains("ReferenceError"), "{typed}");
    let loose = js_base_dump(&program, &class_method_symbol("T", "loose"));
    assert!(loose.contains("__thaw_aot_constructed") && !loose.contains("ReferenceError"), "{loose}");
    // Reads from outside the class (after construction) stay unguarded.
    let main = js_base_dump(&program, "main");
    assert!(!main.contains("__thaw_aot_constructed"), "{main}");
}

#[test]
fn js_base_heritage_values_are_evaluated_into_a_module_constant() {
    // A realm global, a variable holding a class and any other expression are all base values.
    for heritage in ["DOMException", "Base", "pick()"] {
        let program = lower(&format!(
            r#"const Base: any = DOMException;
            function pick(): any {{ return DOMException; }}
            class T extends {heritage} {{}}
            function main(): void {{ new T(); }}"#
        ));
        assert_eq!(
            js_base_layout(&program, "T")[0].0,
            "__thaw_class_identity_\u{1e}T\u{1f}value::__thaw_class_base_T",
            "{heritage}"
        );
        let init = js_base_dump(&program, &class_initializer_symbol("T"));
        assert!(init.contains("__thaw_construct_derived") && init.contains("__thaw_class_base_T"), "{init}");
    }
}

#[test]
fn js_base_instanceof_an_imported_ancestor_asks_the_realm() {
    let base = js_base_ctor("stream::Transform");
    // an imported class keeps its ambient name on the right of `instanceof`
    let program = lower(&format!(
        r#"class T extends {base} {{}}
        function main(): void {{ const t = new T(); console.log(t instanceof Readable, t instanceof Transform); }}"#
    ));
    let main = js_base_dump(&program, "main");
    assert!(main.contains("__thaw_instanceof_dynamic_value_by_name") && main.contains("Readable"), "{main}");
}

#[test]
fn js_base_super_method_call_runs_the_base_prototype_method() {
    // Not `this.__thaw_base.push(..)`: that dispatches back to the override and recurses.
    let base = js_base_ctor("stream::Transform");
    let program = lower(&format!(
        r#"class T extends {base} {{ push(x: any): boolean {{ return super.push(x); }} }}
        function main(): void {{ new T(); }}"#
    ));
    let method = js_base_dump(&program, &class_method_symbol("T", "push"));
    assert!(method.contains("prototype"), "{method}");
}
