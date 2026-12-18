#[test]
fn lowers_json_member_updates_with_the_dynamic_property_helper() {
    let program = lower(
        r#"function pick(): any { return {}; }
           function key(): string { return "value"; }
           class Holder { value: any = 4; bump(): any { return this.value++; } }
           function main(): void {
               pick().value++;
               ++pick()[key()];
               const live: any = getDynamicValue("updateHost");
               live.value++;
               new Holder().bump();
           }"#,
    );
    let body = format!(
        "{:?}",
        program.functions.iter().map(|function| &function.body).collect::<Vec<_>>()
    );
    assert_eq!(body.matches("__thaw_update_dynamic_value").count(), 4, "{body}");
    assert!(body.contains("getDynamicProperty"), "{body}");
    assert!(body.contains("__thaw_json_from_consumed_dynamic"), "{body}");
}

#[test]
fn rejects_unreadable_or_non_numeric_instance_accessor_updates() {
    for (source, fragment) in [
        ("class Box { get value(): number { return 1; } } function main(): void { ++new Box().value; }", "readonly instance accessor"),
        ("class Box { get value(): string { return 'x'; } set value(next: string) {} } function main(): void { ++new Box().value; }", "non-number instance accessor"),
        ("class Box { set value(next: number) {} } function main(): void { ++new Box().value; }", "write-only instance accessor"),
        ("class Base { get value(): number { return 1; } set value(next: number) {} } class Derived extends Base { get value(): number { return 2; } } function main(): void { ++new Derived().value; }", "readonly instance accessor"),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(fragment), "{error}");
    }
}

#[test]
fn keeps_top_level_default_temporaries_private_when_exporting() {
    let module = thaw_parser::parse_typescript(
        "export const { value = 42 }: { value: number | undefined } = { value: undefined };",
    )
    .unwrap();
    let normalized = normalize_top_level_destructuring(&module).unwrap();
    let mut exported = Vec::new();
    let mut private_temporaries = Vec::new();
    for item in normalized.body {
        match item {
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                if let Decl::Var(declaration) = export.decl {
                    for declarator in declaration.decls {
                        if let Pat::Ident(binding) = declarator.name {
                            exported.push(binding.id.sym.to_string());
                        }
                    }
                }
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => {
                for declarator in declaration.decls {
                    if let Pat::Ident(binding) = declarator.name {
                        if binding.id.sym.starts_with("__thaw_top_") {
                            private_temporaries.push(binding.id.sym.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    assert_eq!(exported, ["value"]);
    assert!(private_temporaries
        .iter()
        .any(|name| name.starts_with("__thaw_top_default_")));
    assert!(private_temporaries
        .iter()
        .any(|name| name.starts_with("__thaw_top_destructure_")));
}

#[test]
fn keeps_computed_destructuring_key_temporaries_private_when_exporting() {
    let module = thaw_parser::parse_typescript(
        r#"const key: string = "selected";
           export const { [key]: selected, ...rest }: Record<string, number> =
               { selected: 1, kept: 2 };"#,
    )
    .unwrap();
    let normalized = normalize_top_level_destructuring(&module).unwrap();
    let mut exported = Vec::new();
    let mut private_keys = Vec::new();
    for item in normalized.body {
        match item {
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                if let Decl::Var(declaration) = export.decl {
                    for declarator in declaration.decls {
                        if let Pat::Ident(binding) = declarator.name {
                            exported.push(binding.id.sym.to_string());
                        }
                    }
                }
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => {
                for declarator in declaration.decls {
                    if let Pat::Ident(binding) = declarator.name {
                        if binding.id.sym.starts_with("__thaw_top_key_") {
                            private_keys.push(binding.id.sym.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    assert_eq!(exported, ["selected", "rest"]);
    assert_eq!(private_keys.len(), 1);
}

#[test]
fn lowers_static_computed_object_reads_and_targets() {
    let program = lower(
        r#"function main(): void {
            let point = { value: 1 };
            console.log(point["value"]);
            point["value"] = 2;
            point["value"] += 3;
            point["value"]++;
        }"#,
    );
    let body = &program.functions[0].body;
    assert!(matches!(
        &body[1],
        HirStmt::Expr(HirExpr::Call(_, args))
            if matches!(&args[0], HirExpr::PropAccess(_, _, field) if field == "value")
    ));
    assert!(matches!(
        &body[2],
        HirStmt::Expr(HirExpr::PropAssign(_, _, field, _)) if field == "value"
    ));
    assert!(matches!(&body[3], HirStmt::Expr(HirExpr::Call(_, _))));
    assert!(matches!(&body[4], HirStmt::Expr(HirExpr::Call(_, _))));
}

#[test]
fn lowers_optional_chains_on_statically_non_null_values() {
    let program = lower(
        r#"function invoke(callback: (value: number) => number): number {
            return callback?.(2);
        }
        function main(): void {
            const box = { value: 1 };
            console.log(box?.value);
            console.log(box?.["value"]);
        }"#,
    );
    let invoke = program
        .functions
        .iter()
        .find(|function| function.name == "invoke")
        .unwrap();
    assert!(matches!(
        &invoke.body[0],
        HirStmt::Return(Some(HirExpr::Call(_, _)))
    ));
}

#[test]
fn lowers_static_and_tuple_call_argument_spreads() {
    let program = lower(
        r#"function emit(first: number, second: string, third: number): void {}
        function makeArgs(): [string, number] { return ["two", 3]; }
        function main(): void {
            emit(...[1, "two", 3]);
            emit(1, ...makeArgs());
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    assert!(matches!(
        &main.body[0],
        HirStmt::Expr(HirExpr::Call(lambda, _))
            if matches!(lambda.as_ref(), HirExpr::Lambda(_, _, HirType::Void, _))
    ));
    let HirStmt::Expr(HirExpr::Call(_, first_arguments)) = &main.body[1] else {
        panic!("expected bound leading argument");
    };
    assert!(matches!(
        first_arguments.as_slice(),
        [HirExpr::Lit(HirLit::F64(1.0))]
    ));
}

#[test]
fn desugars_classic_for_loop_into_let_and_while() {
    let program = lower(
        "function main(): void { for (let i = 0; i < 10; i = i + 1) { console.log(i); } }",
    );
    let f = &program.functions[0];
    assert_eq!(f.body.len(), 2);
    assert!(matches!(f.body[0], HirStmt::Let(ref n, HirType::F64, _) if n == "i"));
    let HirStmt::While(ref cond, ref body) = f.body[1] else {
        panic!("expected desugared while loop, got {:?}", f.body[1]);
    };
    assert_eq!(
        *cond,
        HirExpr::BinOp(
            BinOp::Lt,
            Box::new(HirExpr::Var("i".into())),
            Box::new(HirExpr::Lit(HirLit::F64(10.0))),
        )
    );
    // console.log(i) + the `i = i + 1` update appended to the body.
    assert_eq!(body.len(), 2);
    assert!(matches!(body[1], HirStmt::Expr(HirExpr::Assign(ref n, _)) if n == "i"));
}

#[test]
fn classic_for_continue_runs_the_update_but_nested_loop_continue_does_not() {
    let program = lower(
        r#"function main(): void {
            for (let i = 0; i < 3; i++) {
                while (i < 1) { continue; }
                if (i === 1) { continue; }
                console.log(i);
            }
        }"#,
    );
    let HirStmt::While(_, body) = &program.functions[0].body[1] else {
        panic!("expected desugared for loop");
    };
    let HirStmt::While(_, nested_body) = &body[0] else {
        panic!("expected nested while loop");
    };
    assert_eq!(nested_body, &[HirStmt::Continue]);
    let HirStmt::If(_, then_body, _) = &body[1] else {
        panic!("expected conditional continue");
    };
    assert!(matches!(
        then_body.as_slice(),
        [HirStmt::Expr(HirExpr::PostfixUpdate(_, BinOp::Add)), HirStmt::Continue]
    ));
    assert!(matches!(
        body.last(),
        Some(HirStmt::Expr(HirExpr::PostfixUpdate(_, BinOp::Add)))
    ));
}

#[test]
fn lowers_static_computed_object_literal_properties() {
    let program = lower(
        r#"function main(): void {
            const point: { x: number; label: string } = {
                ["x"]: 1,
                ["label"]: "point"
            };
            console.log(point.label);
        }"#,
    );

    assert_eq!(
        unstage_let(&program.functions[0].body[0]),
        HirStmt::Let(
            "point".into(),
            HirType::Object(vec![
                ("x".into(), HirType::F64),
                ("label".into(), HirType::Str),
            ]),
            HirExpr::ObjectLit(vec![
                ("x".into(), HirExpr::Lit(HirLit::F64(1.0))),
                ("label".into(), HirExpr::Lit(HirLit::Str("point".into()))),
            ]),
        )
    );
}

#[test]
fn lowers_promise_constructor_then_and_catch_with_contextual_callbacks() {
    let program = lower(
        r#"async function main(): Promise<void> {
            const value: Promise<string> = new Promise<number>((resolve, reject) => {
                resolve(20);
            }).then(number => "ready");
            const recovered: Promise<number> = new Promise<number>((resolve, reject) => {
                reject("failure");
            }).catch(error => 42);
            console.log(await value);
            console.log(await recovered);
        }"#,
    );
    let HirStmt::Let(_, ty, HirExpr::PromiseThen(_, _, input, output, false, false)) =
        &program.functions[0].body[0]
    else {
        panic!("expected a typed Promise.then expression");
    };
    assert_eq!(ty, &HirType::Promise(Box::new(HirType::Str)));
    assert_eq!(input, &HirType::F64);
    assert_eq!(output, &HirType::Str);
    assert!(matches!(
        &program.functions[0].body[1],
        HirStmt::Let(
            _,
            HirType::Promise(_),
            HirExpr::PromiseThen(_, _, HirType::F64, HirType::F64, true, false)
        )
    ));
}

#[test]
fn void_and_async_callbacks_are_accepted_for_unknown_and_any_return_slots() {
    for source in [
        "declare function __thaw_typed_tjs_63616c6c(callback: () => unknown): void; function main(): void { __thaw_typed_tjs_63616c6c((): void => {}); }",
        "declare function __thaw_typed_tjs_63616c6c(callback: () => any): void; function main(): void { __thaw_typed_tjs_63616c6c((): void => {}); }",
        "declare function __thaw_typed_tjs_63616c6c(callback: () => unknown): void; function main(): void { __thaw_typed_tjs_63616c6c((): number => 1); }",
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        lower_module(&module).unwrap_or_else(|error| panic!("{source}: {error}"));
    }

    let void_callback = lower(
        "declare function __thaw_typed_tjs_63616c6c(callback: () => unknown): void; function main(): void { __thaw_typed_tjs_63616c6c((): void => {}); }",
    );
    let body = format!(
        "{:?}",
        void_callback.functions.iter().find(|function| function.name == "main").unwrap().body
    );
    assert!(body.contains("Function([], Json)"), "void callback is adapted to a Json slot: {body}");

    let invalid = thaw_parser::parse_typescript(
        "declare function __thaw_typed_tjs_63616c6c(callback: () => string): void; function main(): void { __thaw_typed_tjs_63616c6c((): void => {}); }",
    )
    .unwrap();
    let error = lower_module(&invalid).unwrap_err();
    assert!(error.contains("contextual callback declares return type"), "{error}");
}

#[test]
fn caught_promise_cast_uses_the_physical_json_payload_type() {
    let program = lower(
        r#"
        function main(): void {
            const reason: Promise<number> = Promise.resolve(23);
            try { throw reason; }
            catch (error) {
                const preserved = error as Promise<number>;
                console.log(preserved === reason);
            }
        }
        "#,
    );
    let body = format!("{:?}", program.functions);
    assert!(
        body.contains("Promise(\n                        Json,")
            || body.contains("Promise(Json)"),
        "caught Promise values preserve the physical JSON payload representation: {body}"
    );
}

#[test]
fn lowers_promise_void_constructor_with_zero_argument_resolve() {
    let program = lower(
        r#"async function main(): Promise<void> {
            await new Promise<void>((resolve, reject) => {
                resolve();
            });
        }"#,
    );
    let HirStmt::Expr(HirExpr::Await(inner)) = &program.functions[0].body[0] else {
        panic!("expected awaited Promise<void>");
    };
    let HirExpr::PromiseNewMixed(executor, HirType::Void, resolver, _) = inner.as_ref() else {
        panic!("expected Promise<void> constructor");
    };
    assert!(matches!(resolver,
        HirType::CallableFunction(params, mask, None, ret)
            if mask.contains(0) && ret.as_ref() == &HirType::Void
                && matches!(params.as_slice(), [HirType::Optional(inner)]
                    if inner.as_ref() == &HirType::Promise(Box::new(HirType::Void)))
    ));
    let HirExpr::Lambda(_, params, HirType::Void, _) = executor.as_ref() else {
        panic!("expected Promise executor lambda");
    };
    assert!(matches!(
        &params[0].ty,
        HirType::CallableFunction(resolve_params, mask, None, ret)
            if resolve_params.len() == 1 && mask.contains(0)
                && ret.as_ref() == &HirType::Void
    ));
}

#[test]
fn promise_constructor_resolver_has_per_call_value_or_promise_type() {
    let program = lower(r#"
        async function main(): Promise<void> {
            const first: number = await new Promise<number>((resolve, reject) => {
                resolve(7);
                resolve(Promise.resolve(8));
            });
            const second: number = await new Promise<number>((resolve, reject) => {
                resolve(Promise.resolve(9));
                resolve(10);
            });
            const optional: number | undefined = await new Promise<number | undefined>((resolve) => {
                resolve(undefined);
                resolve(Promise.resolve(11));
            });
            console.log(first, second, optional);
        }
    "#);
    assert_eq!(program.functions.len(), 1);
    let source = r#"
        async function main(): Promise<void> {
            const result: number = await new Promise<number>((resolve) => {
                resolve("wrong");
            });
            console.log(result);
        }
    "#;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("Promise resolve value has type"), "{error}");
}

#[test]
fn infers_promise_constructor_type_and_reports_conflicting_resolves() {
    let program = lower(
        r#"async function main(): Promise<void> {
            const value: number = await new Promise((resolve, reject) => {
                resolve(42);
            });
            console.log(value);
        }"#,
    );
    assert!(matches!(
        &program.functions[0].body[0],
        HirStmt::Let(_, HirType::F64, HirExpr::AwaitPromise(_, HirType::F64))
    ));

    let local_program = lower(
        r#"async function main(): Promise<void> {
            const value: number = await new Promise((resolve, reject) => {
                const base = 20;
                const answer = base + 22;
                resolve(answer);
            });
            console.log(value);
        }"#,
    );
    assert!(matches!(
        &local_program.functions[0].body[0],
        HirStmt::Let(_, HirType::F64, HirExpr::AwaitPromise(_, HirType::F64))
    ));

    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const value = new Promise((resolve, reject) => {
                resolve(1);
                resolve("wrong");
            });
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("conflicting Promise resolve types"),
        "{error}"
    );
}

#[test]
fn specializes_forward_referenced_generic_classes_once_per_type_tuple() {
    let program = lower(
        r#"
        function read(value: Box<number>): number { return value.get(); }
        function main(): number {
            const first = new Box<number>(40);
            const duplicate = new Box<number>(2);
            const inferredDuplicate = new Box(1);
            const text = new Box<string>("ready");
            const pair = new Pair<string, number>(text.get(), first.get() + duplicate.get());
            return read(new Box<number>(pair.second + inferredDuplicate.get()));
        }
        class Pair<T, U> {
            constructor(public first: T, public second: U) {}
        }
        class Box<T> {
            constructor(public value: T) {}
            get(): T { return this.value; }
        }
        "#,
    );
    let number_box = specialized_generic_name("Box", &[HirType::F64]);
    let string_box = specialized_generic_name("Box", &[HirType::Str]);
    let pair = specialized_generic_name("Pair", &[HirType::Str, HirType::F64]);
    for class_name in [&number_box, &string_box, &pair] {
        assert_eq!(
            program
                .functions
                .iter()
                .filter(|function| {
                    function.name == class_constructor_symbol(class_name.as_ref())
                })
                .count(),
            1,
            "specialization {class_name} must be emitted exactly once"
        );
    }
    let number_getter = program
        .functions
        .iter()
        .find(|function| function.name == class_method_symbol(&number_box, "get"))
        .expect("number Box method specialization");
    assert_eq!(number_getter.ret, HirType::F64);
    let string_getter = program
        .functions
        .iter()
        .find(|function| function.name == class_method_symbol(&string_box, "get"))
        .expect("string Box method specialization");
    assert_eq!(string_getter.ret, HirType::Str);
}

#[test]
fn validates_native_generic_class_defaults_and_constraints() {
    for (source, expected) in [
        (
            "class Numeric<T extends number> { constructor(public value: T) {} } function main(): void { new Numeric<string>(\"wrong\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "class Numeric<T extends number> { constructor(public value: T) {} } function main(): void { new Numeric(\"wrong\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "class Numeric<T extends number> { static count: number = 0; } function main(): void { console.log(Numeric<string>.count); }",
            "does not satisfy constraint F64",
        ),
        (
            "class Invalid<T extends number = string> { constructor(public value: T) {} } function main(): void { new Invalid(\"wrong\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "class Phantom<T> { constructor() {} } function main(): void { new Phantom(); }",
            "cannot infer generic class `Phantom` type parameter `T`",
        ),
        (
            "class Invalid<T = string, U> {} function main(): void {}",
            "required type parameter `U`",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn deduplicates_explicit_and_inferred_nested_generic_classes() {
    let program = lower(
        r#"
        class Box<T> { constructor(public value: T) {} }
        class Holder<T> { constructor(public value: T) {} }
        function main(): void {
            const boxed = new Box(42);
            const explicit = new Holder<Box<number>>(boxed);
            const inferred = new Holder(boxed);
            console.log(explicit.value.value + inferred.value.value);
        }
        "#,
    );
    assert_eq!(
        program
            .functions
            .iter()
            .filter(|function| {
                function.name.starts_with("__thaw_class_Holder__thaw_")
                    && function.name.ends_with("_constructor")
            })
            .count(),
        1
    );
}

#[test]
fn diagnoses_recursive_native_generic_class_layouts() {
    let module = thaw_parser::parse_typescript(
        r#"
        class Loop<T> { constructor(public next: Loop<T>) {} }
        function consume(value: Loop<number>): void {}
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("fixed-size native layout"), "{error}");
}

#[test]
fn lowers_one_shared_static_owner_for_generic_class_specializations() {
    let program = lower(
        r#"
        class Box<T> {
            static count: number = 0;
            constructor(public value: T) { Box.count += 1; }
        }
        function main(): void {
            new Box(1);
            new Box("two");
            console.log(Box.count);
        }
        "#,
    );
    let owner = generic_class_static_owner("Box");
    assert_eq!(
        program
            .globals
            .iter()
            .filter(|global| global.name == class_static_field_symbol(&owner, "count"))
            .count(),
        1
    );
    assert!(!program.globals.iter().any(|global| {
        global.name.contains("Box__thaw_f64_static_field_count")
            || global.name.contains("Box__thaw_str_static_field_count")
    }));
}

#[test]
fn rejects_generic_class_type_parameters_in_static_members() {
    let module = thaw_parser::parse_typescript(
        "class Invalid<T> { static value: T; } function main(): void {}",
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("static members cannot reference class type parameter `T`"),
        "{error}"
    );
}

#[test]
fn specializes_explicit_generic_class_methods_once_per_type_tuple() {
    let program = lower(
        r#"
        class Box {
            convert<T>(value: T): T { return value; }
        }
        function main(): void {
            const box = new Box();
            console.log(box.convert<string>("first"));
            console.log(box.convert<string>("second"));
            console.log(box.convert("inferred"));
            console.log(box.convert<number>(42));
        }
        "#,
    );
    assert_eq!(
        program
            .functions
            .iter()
            .filter(|function| {
                function.name == class_method_symbol("Box", "convert__thaw_str")
            })
            .count(),
        1
    );
    assert!(program
        .functions
        .iter()
        .any(|function| { function.name == class_method_symbol("Box", "convert__thaw_f64") }));
}

#[test]
fn specializes_generic_class_returns_from_generic_methods_after_method_inference() {
    lower(
        r#"
        class Box<T> {
            value: T;
            constructor(value: T) { this.value = value; }
            map<U>(fn: (value: T) => U): Box<U> {
                return new Box<U>(fn(this.value));
            }
        }
        function main(): void {
            const value: string = new Box<number>(21)
                .map<string>((item: number): string => String(item * 2))
                .value;
            console.log(value);
        }
        "#,
    );
}

#[test]
fn infers_generic_class_methods_from_instance_member_types() {
    let program = lower(
        r#"
        class SourceBase {
            value: string = "field";
            get current(): string { return this.value; }
            read(): string { return this.current; }
            convert<T>(value: T): T { return value; }
            fromThisField(): string { return this.convert(this.value); }
            fromThisGetter(): string { return this.convert(this.current); }
            fromThisMethod(): string { return this.convert(this.read()); }
        }
        class SourceDerived extends SourceBase {}
        function main(): void {
            const source = new SourceDerived();
            console.log(source.convert(source.value));
            console.log(source.convert(source.current));
            console.log(source.convert(source.read()));
            console.log(source.fromThisField());
            console.log(source.fromThisGetter());
            console.log(source.fromThisMethod());
        }
        "#,
    );
    assert_eq!(
        program
            .functions
            .iter()
            .filter(|function| {
                function.name == class_method_symbol("SourceBase", "convert__thaw_str")
            })
            .count(),
        1
    );
}

#[test]
fn specializes_generic_methods_through_interface_typed_aliases() {
    lower(
        r#"
        interface Mapper {
            map<T, U>(value: T, fn: (value: T) => U): U;
        }
        class DirectMapper implements Mapper {
            map<T, U>(value: T, fn: (value: T) => U): U {
                return fn(value);
            }
        }
        function main(): void {
            const mapper: Mapper = new DirectMapper();
            console.log(mapper.map(
                21,
                value => String(value * 2),
            ));
        }
        "#,
    );
}

#[test]
fn validates_explicit_generic_class_method_arguments() {
    for (source, expected) in [
        (
            "class Box { numeric<T extends number>(value: T): T { return value; } } function main(): void { const box = new Box(); box.numeric<string>(\"bad\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "class Box { pair<T, U>(left: T, right: U): T { return left; } } function main(): void { const box = new Box(); box.pair<number>(1, 2); }",
            "expects 2 type argument(s), got 1",
        ),
        (
            "class Box { numeric<T extends number>(value: T): T { return value; } } function main(): void { const box = new Box(); box.numeric(\"bad\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "class Box { collect<T>(first: T, ...rest: T[]): T { return first; } } function main(): void { const box = new Box(); box.collect(1, \"bad\"); }",
            "conflicting call-site types",
        ),
        (
            "class Box { convert<T>(value: T): T { return value; } } function main(): void { const box = new Box(); const values: string[] = [\"bad\"]; box.convert(...values); }",
            "requires a statically sized tuple spread",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn validates_abstract_generic_class_method_implementations() {
    let valid = thaw_parser::parse_typescript(
        "abstract class Base { abstract convert<T>(value: T): T; } class Derived extends Base { convert<U>(value: U): U { return value; } } function main(): void { new Derived().convert(42); }",
    )
    .unwrap();
    lower_module(&valid).unwrap();

    for (source, expected) in [
        (
            "abstract class Base { abstract convert<T>(value: T): T; } class Derived extends Base {} function main(): void {}",
            "must implement abstract generic member `convert`",
        ),
        (
            "abstract class Base { abstract convert<T>(value: T): T; } class Derived extends Base { convert<T>(value: T): string { return \"bad\"; } } function main(): void {}",
            "abstract generic member `convert` from `Base` with an incompatible signature",
        ),
        (
            "abstract class Base { abstract convert<T extends number>(value: T): T; } class Derived extends Base { convert<T extends string>(value: T): T { return value; } } function main(): void {}",
            "abstract generic member `convert` from `Base` with an incompatible signature",
        ),
        (
            "abstract class Base { abstract collect<T>(...value: T[]): T; } class Derived extends Base { collect<T>(value: T[]): T { return value[0]; } } function main(): void {}",
            "abstract generic member `collect` from `Base` with an incompatible signature",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn lowers_native_class_construction_and_this_field_initialization() {
    let program = lower(
        r#"class Counter {
            value: number = 1;
            label: string;
            constructor(value: number, label: string) {
                this.value = value;
                this.label = label;
            }
        }
        function main(): number {
            const counter = new Counter(42, "ready");
            return counter.value;
        }"#,
    );
    let constructor = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Counter_constructor")
        .expect("native class constructor");
    assert_eq!(constructor.params.len(), 2);
    assert!(matches!(
        &constructor.body[0],
        HirStmt::Let(name, HirType::Object(fields), HirExpr::ClassAlloc(_))
            if name == "__thaw_this"
                && fields.iter().any(|(name, ty)| name == "value" && ty == &HirType::F64)
                && fields.iter().any(|(name, ty)| name == "label" && ty == &HirType::Str)
    ));
    let initializer = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Counter_initialize")
        .expect("native class initializer");
    assert_eq!(initializer.params[0].name, "__thaw_this");
    assert!(matches!(
        constructor.body.last(),
        Some(HirStmt::Return(Some(HirExpr::Call(callee, args))))
            if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_class_Counter_initialize")
                && matches!(args.first(), Some(HirExpr::Var(name)) if name == "__thaw_this")
    ));
    assert_eq!(
        initializer
            .body
            .iter()
            .filter(|statement| matches!(statement, HirStmt::Expr(HirExpr::PropAssign(..))))
            .count(),
        3
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    assert!(matches!(
        &main.body[0],
        HirStmt::Let(_, HirType::Object(_), HirExpr::Call(callee, _))
            if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_class_Counter_constructor")
    ));
}

#[test]
fn lowers_native_class_instance_methods_with_explicit_receiver() {
    let program = lower(
        r#"class Counter {
            value: number;
            constructor(value: number) { this.value = value; }
            add(delta: number): number {
                this.value += delta;
                return this.value;
            }
        }
        function main(): number {
            const counter = new Counter(40);
            return counter.add(2);
        }"#,
    );
    let method = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Counter_method_add")
        .expect("native class method");
    assert_eq!(method.params[0].name, "__thaw_this");
    assert!(matches!(method.params[0].ty, HirType::Object(_)));
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    // The receiver (`counter`) and the argument are staged into call-argument temporaries and
    // the receiver is checked for class identity before it is passed explicitly.
    let lowered = format!("{:?}", main.body);
    assert!(lowered.contains(
        "Call(Var(\"__thaw_class_Counter_method_add\"), [Call(Var(\"__thaw_assert_class_identity\"), [Var(\"__thaw_class_call_arg_"
    ), "{lowered}");
    assert!(lowered.contains("Lit(Str(\"Counter\"))") && lowered.contains("Lit(F64(2.0))"), "{lowered}");
    assert!(lowered.contains("[Var(\"counter\")]"), "{lowered}");
}

#[test]
fn lowers_native_class_static_methods_without_a_receiver() {
    let program = lower(
        r#"class MathBox {
            static add(left: number, right: number): number { return left + right; }
        }
        function main(): number { return MathBox.add(40, 2); }"#,
    );
    let method = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_MathBox_static_add")
        .expect("native static method");
    assert_eq!(method.params.len(), 2);
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    assert!(format!("{:?}", main.body).contains(
        "Call(Var(\"__thaw_class_MathBox_static_add\"), [Lit(F64(40.0)), Lit(F64(2.0))])"
    ));
}

#[test]
fn lowers_native_class_instance_and_static_getters() {
    let program = lower(
        r#"class Box {
            value: number;
            constructor(value: number) { this.value = value; }
            get doubled(): number { return this.value * 2; }
            static get version(): string { return "v1"; }
        }
        function main(): number {
            const box = new Box(21);
            console.log(Box.version);
            return box.doubled;
        }"#,
    );
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "__thaw_class_Box_instance_getter_doubled"));
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "__thaw_class_Box_static_getter_version"));
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("__thaw_class_Box_static_getter_version"));
    assert!(body.contains("__thaw_class_Box_instance_getter_doubled"));
}

#[test]
fn lowers_native_class_setters_and_preserves_assignment_values() {
    let program = lower(
        r#"let version: number = 0;
        class Box {
            stored: number;
            constructor(value: number) { this.stored = value; }
            set value(next: number) { this.stored = next; }
            static set current(next: number) { version = next; }
        }
        function main(): number {
            const box = new Box(1);
            const assigned = (box.value = 40);
            const selected = (Box.current = 2);
            return assigned + selected + version;
        }"#,
    );
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "__thaw_class_Box_instance_setter_value"));
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "__thaw_class_Box_static_setter_current"));
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("__thaw_class_Box_instance_setter_value"));
    assert!(body.contains("__thaw_class_Box_static_setter_current"));
    let setter = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Box_instance_setter_value")
        .unwrap();
    assert_eq!(setter.ret, HirType::Void);
    assert!(!setter.body.iter().any(|statement| matches!(statement,
        HirStmt::Return(Some(_))
    )));
}

#[test]
fn lowers_constructor_parameter_properties_as_instance_fields() {
    let program = lower(
        r#"class Point {
            constructor(public x: number, readonly label: string) {}
            sum(y: number): number { return this.x + y; }
        }
        function main(): number {
            const point = new Point(40, "ready");
            console.log(point.label);
            return point.sum(2);
        }"#,
    );
    let constructor = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Point_constructor")
        .unwrap();
    let HirType::Object(fields) = &constructor.ret else {
        panic!("class layout")
    };
    assert!(fields
        .iter()
        .any(|(name, ty)| name == "x" && ty == &HirType::F64));
    assert!(fields
        .iter()
        .any(|(name, ty)| name == "label" && ty == &HirType::Str));
    let initializer = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Point_initialize")
        .unwrap();
    assert_eq!(
        initializer
            .body
            .iter()
            .filter(|statement| matches!(statement, HirStmt::Expr(HirExpr::PropAssign(..))))
            .count(),
        2
    );
}

#[test]
fn builds_forward_class_inheritance_layouts_in_base_to_derived_order() {
    let program = lower(
        r#"class Derived extends Base {
            label: string;
            read(): number { return this.value; }
        }
        class Base { value: number; }
        function main(): number {
            const value = new Derived();
            return value.read();
        }"#,
    );
    let constructor = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Derived_constructor")
        .unwrap();
    let HirType::Object(fields) = &constructor.ret else {
        panic!("derived layout")
    };
    assert_eq!(
        fields,
        &vec![
            ("__thaw_class_identity_\u{1e}Derived\u{1f}Base".into(), HirType::Bool),
            ("value".into(), HirType::F64),
            ("label".into(), HirType::Str),
        ]
    );
}

#[test]
fn rejects_class_inheritance_cycles_and_field_collisions() {
    let cycle = thaw_parser::parse_typescript(
        "class First extends Second {} class Second extends First {}",
    )
    .unwrap();
    assert!(lower_module(&cycle)
        .unwrap_err()
        .contains("class inheritance cycle"));

    let collision = thaw_parser::parse_typescript(
        "class Base { value: number; } class Derived extends Base { value: number; }",
    )
    .unwrap();
    assert!(lower_module(&collision)
        .unwrap_err()
        .contains("collides with an inherited or local field"));
}

#[test]
fn lowers_super_to_the_base_initializer_on_the_same_instance() {
    let program = lower(
        r#"class Derived extends Base {
            label: string = "ready";
            constructor(value: number) { super(value); }
            answer(): number { return this.value; }
        }
        class Base { constructor(public value: number) {} }
        function main(): number { return new Derived(42).answer(); }"#,
    );
    let initializer = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Derived_initialize")
        .unwrap();
    // The `super(...)` arguments are evaluated first (staged as `__thaw_native_arg_N`), then the
    // base initializer is invoked on the same `__thaw_this` instance.
    let super_call_index = initializer
        .body
        .iter()
        .position(|statement| matches!(statement, HirStmt::Expr(HirExpr::Call(_, _))))
        .expect("base initializer call");
    let super_call = format!("{:?}", initializer.body[super_call_index]);
    assert!(
        super_call.contains(
            "Call(Var(\"__thaw_class_Base_initialize\"), [Var(\"__thaw_this\"), Var(\"__thaw_native_arg_0\")])"
        ),
        "{super_call}"
    );
    assert!(matches!(
        &initializer.body[super_call_index + 1],
        HirStmt::Expr(HirExpr::PropAssign(_, _, field, _)) if field == "label"
    ));
}

#[test]
fn lowers_super_method_calls_to_the_direct_base_implementation() {
    let program = lower(
        r#"class Base {
            constructor(public value: number) {}
            answer(delta: number): number { return this.value + delta; }
        }
        class Derived extends Base {
            constructor(value: number) { super(value); }
            answer(delta: number): number { return super.answer(delta) + 1; }
        }
        function main(): number { return new Derived(40).answer(1); }"#,
    );
    let method = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Derived_method_answer")
        .unwrap();
    // The argument is staged (`__thaw_native_arg_N`) before the direct base call on `__thaw_this`.
    let lowered = format!("{:?}", method.body);
    assert!(
        lowered.contains(
            "Call(Var(\"__thaw_class_Base_method_answer\"), [Var(\"__thaw_this\"), Var(\"__thaw_native_arg_0\")])"
        ),
        "{lowered}"
    );
    assert!(lowered.contains("[Var(\"delta\")]"), "{lowered}");
}

#[test]
fn lowers_super_getter_and_setter_access_to_base_accessors() {
    let program = lower(
        r#"class Base {
            stored: number;
            constructor(value: number) { this.stored = value; }
            get value(): number { return this.stored; }
            set value(next: number) { this.stored = next; }
        }
        class Derived extends Base {
            constructor(value: number) { super(value); }
            get value(): number { return super.value + 1; }
            set value(next: number) { super.value = next + 1; }
        }
        function main(): number {
            const value = new Derived(1);
            value.value = 20;
            return value.value;
        }"#,
    );
    let getter = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Derived_instance_getter_value")
        .unwrap();
    assert!(format!("{:?}", getter.body).contains("__thaw_class_Base_instance_getter_value"));
    let setter = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Derived_instance_setter_value")
        .unwrap();
    assert!(format!("{:?}", setter.body).contains("__thaw_class_Base_instance_setter_value"));
}

#[test]
fn inherits_static_members_and_prefers_static_overrides() {
    let program = lower(
        r#"let stored: number = 0;
        class Base {
            static add(left: number, right: number): number { return left + right; }
            static get current(): number { return stored; }
            static set current(next: number) { stored = next; }
        }
        class Derived extends Base {
            static add(left: number, right: number): number { return left + right + 1; }
        }
        function main(): number {
            Derived.current = 40;
            return Derived.current + Derived.add(1, 1);
        }"#,
    );
    for symbol in [
        "__thaw_class_Derived_static_getter_current",
        "__thaw_class_Derived_static_setter_current",
    ] {
        assert!(program
            .functions
            .iter()
            .any(|function| function.name == symbol));
    }
    assert_eq!(
        program
            .functions
            .iter()
            .filter(|function| function.name == "__thaw_class_Derived_static_add")
            .count(),
        1
    );
}

#[test]
fn lowers_static_super_methods_getters_and_setters() {
    let program = lower(
        r#"let stored: number = 0;
        class Base {
            static add(value: number): number { return value + 1; }
            static get current(): number { return stored; }
            static set current(next: number) { stored = next; }
        }
        class Derived extends Base {
            static add(value: number): number { return super.add(value) + 1; }
            static get current(): number { return super.current + 1; }
            static set current(next: number) { super.current = next + 1; }
        }
        function main(): number {
            Derived.current = 40;
            return Derived.current + Derived.add(0);
        }"#,
    );
    for symbol in [
        "__thaw_class_Derived_static_add",
        "__thaw_class_Derived_static_getter_current",
        "__thaw_class_Derived_static_setter_current",
    ] {
        let function = program
            .functions
            .iter()
            .find(|function| function.name == symbol)
            .unwrap();
        assert!(format!("{:?}", function.body).contains("__thaw_class_Base_static"));
    }
}

#[test]
fn forwards_implicit_derived_constructor_arguments_through_multiple_levels() {
    let program = lower(
        r#"class Leaf extends Middle {}
        class Middle extends Base {}
        class Base {
            constructor(public value: number, public label: string) {}
            answer(): number { return this.value; }
        }
        function main(): number {
            const value = new Leaf(42, "ready");
            console.log(value.label);
            return value.answer();
        }"#,
    );
    for class_name in ["Middle", "Leaf"] {
        let constructor = program
            .functions
            .iter()
            .find(|function| function.name == format!("__thaw_class_{class_name}_constructor"))
            .unwrap();
        assert_eq!(constructor.params.len(), 2);
    }
    let leaf_initializer = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Leaf_initialize")
        .unwrap();
    assert!(format!("{:?}", leaf_initializer.body).contains("__thaw_class_Middle_initialize"));
}

#[test]
fn validates_native_class_implements_against_inherited_layout() {
    let program = lower(
        r#"interface NamedValue<N, V> { name: N; value: V; }
        class Named {
            constructor(public name: string) {}
        }
        class Value extends Named implements NamedValue<string, number> {
            constructor(name: string, public value: number) { super(name); }
        }
        function main(): number { return new Value("answer", 42).value; }"#,
    );
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "__thaw_class_Value_constructor"));
}

#[test]
fn validates_native_class_implements_methods_without_adding_layout_fields() {
    let program = lower(
        r#"interface Named { name(): string; }
        class User implements Named {
            private value: string;
            constructor(value: string) { this.value = value; }
            name(): string { return this.value; }
        }
        function main(): void {
            const user: Named = new User("Alice");
            console.log(user.name());
        }"#,
    );
    let HirType::Object(fields) = &program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_User_constructor")
        .expect("User constructor")
        .ret
    else {
        panic!("class constructor should return an object");
    };
    assert!(!fields.iter().any(|(name, _)| name == "name"));
}

#[test]
fn rejects_native_class_missing_an_implemented_field() {
    let module = thaw_parser::parse_typescript(
        r#"interface Required { value: number; label: string; }
        class Incomplete implements Required {
            constructor(public value: number) {}
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("missing field `label` required by `Required`"),
        "{error}"
    );
}

#[test]
fn rejects_native_class_implemented_field_type_mismatch() {
    let module = thaw_parser::parse_typescript(
        r#"type Required = { value: number };
        class Mismatch implements Required {
            constructor(public value: string) {}
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("field `value` has type Str, but `Required` requires F64"),
        "{error}"
    );
}

#[test]
fn lowers_initialized_native_static_fields_as_globals() {
    let program = lower(
        r#"class Counter {
            static base: number = 40;
            static value: number = Counter.base + 2;
            static readonly label: string = "ready";
            static next(): number { Counter.value += 1; return Counter.value; }
        }
        function main(): number { console.log(Counter.label); return Counter.next(); }"#,
    );
    for field in ["base", "value", "label"] {
        assert!(program
            .globals
            .iter()
            .any(|global| { global.name == class_static_field_symbol("Counter", field) }));
    }
    assert!(program.initializers.iter().any(|step| matches!(
        step,
        HirInitStep::StoreGlobal(name, _)
            if name == &class_static_field_symbol("Counter", "value")
    )));
}

#[test]
fn lowers_generic_static_this_initializers_on_the_shared_owner() {
    let program = lower(
        r#"class Box<T> {
            static label: string = "ready";
            static identity<U>(value: U): U { return value; }
            static initialized: string = this.identity<string>(this.label);
            constructor(public value: T) {}
        }
        function main(): void { new Box(1); console.log(Box.initialized); }"#,
    );
    let owner = generic_class_static_owner("Box");
    for field in ["label", "initialized"] {
        let symbol = class_static_field_symbol(&owner, field);
        assert!(
            program.globals.iter().any(|global| global.name == symbol),
            "missing shared static global {symbol}"
        );
    }
}

#[test]
fn rejects_assignment_to_readonly_native_static_field() {
    let module = thaw_parser::parse_typescript(
        r#"class Constants { static readonly answer: number = 42; }
        function main(): void { Constants.answer = 0; }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("cannot assign to constant"), "{error}");

    let through_this = thaw_parser::parse_typescript(
        r#"class Constants {
            static readonly answer: number = 42;
            static invalid(): number { return this.answer++; }
        }"#,
    )
    .unwrap();
    let error = lower_module(&through_this).unwrap_err();
    assert!(error.contains("cannot update constant"), "{error}");
}

#[test]
fn inherits_native_static_fields_without_copying_storage() {
    let program = lower(
        r#"class Base {
            static value: number = 40;
            static readonly label: string = "shared";
        }
        class Middle extends Base {}
        class Leaf extends Middle {}
        function main(): number { Leaf.value = 42; return Base.value; }"#,
    );
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == class_getter_symbol("Leaf", "value", true)));
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == class_setter_symbol("Leaf", "value", true)));
    assert!(!program
        .globals
        .iter()
        .any(|global| { global.name == class_static_field_symbol("Leaf", "value") }));
    assert!(!program
        .functions
        .iter()
        .any(|function| function.name == class_setter_symbol("Leaf", "label", true)));
}

#[test]
fn rejects_assignment_to_inherited_readonly_native_static_field() {
    let module = thaw_parser::parse_typescript(
        r#"class Base { static readonly label: string = "fixed"; }
        class Derived extends Base {}
        function main(): void { Derived.label = "changed"; }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("cannot assign to readonly static member `Derived.label`"),
        "{error}"
    );
}

#[test]
fn lowers_native_static_blocks_in_class_body_order() {
    let program = lower(
        r#"let trace: string = "";
        class Counter {
            static value: number = 1;
            static { Counter.value += 40; trace += "A"; }
            static result: number = Counter.value + 1;
            static { trace += "B"; }
        }
        function main(): number { console.log(trace); return Counter.result; }"#,
    );
    let value = class_static_field_symbol("Counter", "value");
    let result = class_static_field_symbol("Counter", "result");
    let value_index = program
        .initializers
        .iter()
        .position(|step| matches!(step, HirInitStep::StoreGlobal(name, _) if name == &value))
        .unwrap();
    let result_index = program
        .initializers
        .iter()
        .position(|step| matches!(step, HirInitStep::StoreGlobal(name, _) if name == &result))
        .unwrap();
    assert!(result_index > value_index + 1);
}

#[test]
fn lowers_string_literal_computed_native_class_members() {
    let program = lower(
        r#"class Box {
            ["value"]: number;
            static ["count"]: number = 40;
            constructor(value: number) { this["value"] = value; }
            ["add"](delta: number): number { return this["value"] + delta; }
            get ["current"](): number { return this["value"]; }
            set ["current"](value: number) { this["value"] = value; }
            static ["next"](): number { return ++Box["count"]; }
        }
        function main(): number {
            const value = new Box(40);
            value["current"] = value["add"](2);
            return value["current"] + Box["next"]();
        }"#,
    );
    for symbol in [
        class_method_symbol("Box", "add"),
        class_getter_symbol("Box", "current", false),
        class_setter_symbol("Box", "current", false),
        class_static_method_symbol("Box", "next"),
    ] {
        assert!(program
            .functions
            .iter()
            .any(|function| function.name == symbol));
    }
}

#[test]
fn folds_static_computed_native_class_member_names() {
    let program = lower(
        r#"const prefix = "val";
        const field = `${prefix}ue` as const;
        const method = ("re" + "ad") as string;
        class Box {
            [field]: number = 42;
            [method](): number { return this[field]; }
        }
        function main(): number { return new Box()[method](); }"#,
    );
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == class_method_symbol("Box", "read")));

    let module = thaw_parser::parse_typescript(
        r#"let key: string = "value";
        class Box { [key]: number = 42; }
        function main(): void {}"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("computed members require a string-literal name"),
        "{error}"
    );
}

#[test]
fn lowers_tuple_spreads_for_native_class_constructors_and_methods() {
    let program = lower(
        r#"class Calculator {
            constructor(public offset: number) {}
            sum(left: number, right: number): number {
                return this.offset + left + right;
            }
            static sum(left: number, right: number): number { return left + right; }
        }
        function main(): number {
            const constructorArgs: [number] = [1];
            const args: [number, number] = [20, 21];
            const calculator = new Calculator(...constructorArgs);
            return calculator.sum(...args) + Calculator.sum(...args);
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("__thaw_class_Calculator_constructor"));
    assert!(body.contains("__thaw_class_Calculator_method_sum"));
    assert!(body.contains("__thaw_class_Calculator_static_sum"));
}

#[test]
fn lowers_typed_tuple_spreads_for_native_method_bind() {
    let program = lower(
        r#"class Binder {
            join(left: string, right: string): string { return left + right; }
            static join(left: string, right: string): string { return left + right; }
        }
        function main(): void {
            const binder = new Binder();
            const first: [string] = ["left"];
            const both: [string, string] = ["left", "right"];
            const instanceBound = binder.join.bind(binder, ...first);
            const staticBound = Binder.join.bind(binder, ...both);
            console.log(instanceBound("right"));
            console.log(staticBound());
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("__thaw_class_Binder_method_join"));
    assert!(body.contains("__thaw_class_Binder_static_join"));
    assert_eq!(body.matches("__thaw_native_spread_").count(), 6);

    let module = thaw_parser::parse_typescript(
        r#"class Binder { join(value: string): string { return value; } }
        function main(): void {
            const binder = new Binder();
            const values: string[] = ["value"];
            binder.join.bind(binder, ...values);
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("spread source must have statically known tuple length"),
        "{error}"
    );
}

#[test]
fn extracts_this_independent_native_methods_as_function_values() {
    let program = lower(
        r#"class Operations {
            pass(value: string): string { return value; }
            static double(value: number): number { return value * 2; }
        }
        function main(): void {
            const operations = new Operations();
            const pass = operations.pass;
            const double = Operations.double;
            console.log(pass("extracted"));
            console.log(double(21));
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("__thaw_class_Operations_method_pass"));
    assert!(body.contains("__thaw_class_Operations_static_double"));
    assert!(body.contains("Lambda"));
    assert!(body.contains("FunctionRef"));
}

#[test]
fn invokes_saved_this_dependent_methods_with_call_and_apply() {
    let program = lower(
        r#"class Box {
            constructor(public value: string) {}
            read(suffix: string): string { return this.value + suffix; }
            maybe(useThis: boolean): string {
                if (useThis) return this.value;
                return this === undefined ? "undefined-this" : "wrong-this";
            }
        }
        class StaticBox {
            static value: string = "static";
            static read(suffix: string): string { return this.value + suffix; }
        }
        function main(): void {
            const first = new Box("first");
            const second = new Box("second");
            const read = first.read;
            const alias = read;
            const args: [string] = ["?"];
            const boundArgs: [string] = ["!"];
            const bound = alias.bind(second, ...boundArgs);
            const staticRead = StaticBox.read;
            const staticBound = staticRead.bind(first, ...boundArgs);
            const maybe = first.maybe;
            console.log(read.call(second, "!"));
            console.log(alias.apply(first, args));
            console.log(bound());
            console.log(staticRead.call(first, "!"));
            console.log(staticRead.apply(first, args));
            console.log(staticBound());
            console.log(maybe(false));
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    assert!(format!("{:?}", main.body).contains("__thaw_class_Box_method_read"));
    assert!(program.functions.iter().any(|function| {
        function.name == unbound_class_method_symbol(&class_method_symbol("Box", "maybe"))
    }));
}

#[test]
fn lowers_tuple_spreads_for_super_constructors_and_methods() {
    let program = lower(
        r#"class Base {
            constructor(public left: number, public right: number) {}
            sum(left: number, right: number): number { return left + right; }
            static sum(left: number, right: number): number { return left + right; }
        }
        class Derived extends Base {
            constructor(args: [number, number]) { super(...args); }
            sumPair(args: [number, number]): number { return super.sum(...args); }
            static sumPair(args: [number, number]): number { return super.sum(...args); }
        }
        function main(): number {
            const args: [number, number] = [20, 22];
            return new Derived(args).sumPair(args) + Derived.sumPair(args);
        }"#,
    );
    for symbol in [
        class_initializer_symbol("Derived"),
        class_method_symbol("Derived", "sumPair"),
        class_static_method_symbol("Derived", "sumPair"),
    ] {
        let function = program
            .functions
            .iter()
            .find(|function| function.name == symbol)
            .unwrap();
        assert!(format!("{:?}", function.body).contains("__thaw_native_spread_"));
    }
}

#[test]
fn lowers_static_block_super_fields_methods_and_accessors() {
    let program = lower(
        r#"class Base {
            static value: number = 40;
            static bump(value: number): number { return value + 1; }
            static get current(): number { return Base.value; }
            static set current(value: number) { Base.value = value; }
        }
        class Derived extends Base {
            static before: number = super.current;
            static viaMethod: number = super.bump(super.value);
            static { super.current = super.value + 2; }
            static after: number = super.current;
        }
        function main(): number { return Derived.after; }"#,
    );
    // Skip the class-token `loadScript` init statements (one per
    // value-referenced class) and find the static-block statement itself.
    let block = program
        .initializers
        .iter()
        .find(|step| {
            matches!(step, HirInitStep::Statement(_))
                && format!("{step:?}").contains("__thaw_class_Base_static_setter_current")
        })
        .unwrap();
    let debug = format!("{block:?}");
    assert!(debug.contains("__thaw_class_Base_static_setter_current"));
    assert!(debug.contains("__thaw_class_Base_static_field_value"));
}

#[test]
fn lowers_native_instanceof_across_the_inheritance_chain() {
    let program = lower(
        r#"class Base {}
        class Middle extends Base {}
        class Leaf extends Middle {}
        class Other {}
        function main(): boolean {
            const value = new Leaf();
            return value instanceof Leaf && value instanceof Middle
                && value instanceof Base && !(value instanceof Other);
        }"#,
    );
    let HirType::Object(fields) = &program
        .functions
        .iter()
        .find(|function| function.name == class_constructor_symbol("Leaf"))
        .unwrap()
        .ret
    else {
        panic!("leaf constructor must return an object")
    };
    assert_eq!(fields[0].0, "__thaw_class_identity_\u{1e}Leaf\u{1f}Middle\u{1f}Base");
}

#[test]
fn dollar_sign_in_class_name_does_not_split_nominal_ancestry() {
    let program = lower(
        r#"class Base$Name {}
           class Leaf extends Base$Name {}
           function main(): boolean {
               const value = new Leaf();
               return value instanceof Base$Name;
           }"#,
    );
    let class = program
        .functions
        .iter()
        .find(|function| function.name == class_constructor_symbol("Leaf"))
        .unwrap();
    let HirType::Object(fields) = &class.ret else {
        panic!("leaf constructor must return an object")
    };
    assert_eq!(fields[0].0, "__thaw_class_identity_\u{1e}Leaf\u{1f}Base$Name");
}

#[test]
fn lowers_native_class_defaults_on_canonical_signatures() {
    let program = lower(
        r#"class Box {
            constructor(public value: number = 40, public label: string = String(value)) {}
            add(delta: number = this.value): number { return this.value + delta; }
            static sum(left: number = 20, right: number = left + 22): number {
                return left + right;
            }
        }
        function main(): number {
            const value = new Box();
            console.log(value.label);
            return value.add() + Box.sum();
        }"#,
    );
    for symbol in [
        class_constructor_symbol("Box"),
        class_initializer_symbol("Box"),
        class_method_symbol("Box", "add"),
        class_static_method_symbol("Box", "sum"),
    ] {
        assert_eq!(
            program.functions.iter().filter(|function| function.name == symbol).count(),
            1,
            "{symbol} should have one canonical definition"
        );
    }
    assert!(program.functions.iter().all(|function| {
        !function.name.contains("__thawdefault_arity_")
            && !function.name.contains("__thawomitted_mask_")
    }));
}

#[test]
fn class_callable_defaults_have_linear_hir_growth() {
    let mut small_size = 0;
    for count in [8, 17, 65] {
        let parameters = (0..count)
            .map(|index| format!("p{index}: number = {index}"))
            .collect::<Vec<_>>()
            .join(", ");
        let optional = (0..count)
            .map(|index| format!("p{index}?: number"))
            .collect::<Vec<_>>()
            .join(", ");
        let program = lower(&format!(
            "class Box {{ constructor({parameters}) {{}} method({optional}): number {{ return 1; }} }} function main(): number {{ const box = new Box(); const method: ({}) => number = box.method; return method(); }}",
            (0..count).map(|index| format!("p{index}?: number")).collect::<Vec<_>>().join(", ")
        ));
        assert_eq!(program.functions.len(), 4, "{count} class slots must not emit wrapper clones");
        let debug_size = format!("{program:#?}").len();
        if count == 8 {
            small_size = debug_size;
            assert!(debug_size < 100_000, "8 class slots should keep debug HIR bounded");
        } else {
            assert!(debug_size < small_size * count * 2 / 8, "{count} class slots should grow linearly: {debug_size} vs {small_size}");
        }
    }
}

#[test]
fn required_undefined_class_arguments_remain_required() {
    for source in [
        "class Box { constructor(value: number | undefined) {} } function main(): void { new Box(); }",
        "class Box { method(value: number | undefined): void {} } function main(): void { new Box().method(); }",
        "class Box<T> { constructor(value: T | undefined) {} } function main(): void { new Box<number>(); }",
        "class Box<T> { method(value: T | undefined): void {} } function main(): void { new Box<number>().method(); }",
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        assert!(lower_module(&module).is_err(), "{source}");
    }
}

#[test]
fn lowers_native_method_defaults_with_tagged_bound_and_unbound_parameters() {
    let program = lower(
        r#"class Box {
            value: number = 40;
            add(delta: number = this.value): number { return delta; }
            pick({ left }: { left: number } = { left: 3 }): number { return left; }
            static sum(left: number = 20, right: number = left + 22): number {
                return left + right;
            }
        }
        function main(): number { return new Box().add() + Box.sum(); }"#,
    );
    for symbol in [
        class_method_symbol("Box", "add"),
        unbound_class_method_symbol(&class_method_symbol("Box", "add")),
        class_method_symbol("Box", "pick"),
        class_static_method_symbol("Box", "sum"),
    ] {
        let function = program
            .functions
            .iter()
            .find(|function| function.name == symbol)
            .unwrap_or_else(|| panic!("missing `{symbol}`"));
        let parameter = function.params.last().expect("method source parameter");
        if symbol == class_method_symbol("Box", "pick") {
            assert!(matches!(parameter.ty, HirType::Optional(_)));
        } else {
            assert_eq!(parameter.ty, HirType::Optional(Box::new(HirType::F64)));
        }
        assert!(format!("{:?}", function.body).contains("OptionalIsNone"));
    }
}

#[test]
fn rejects_constructing_an_abstract_native_class() {
    let module = thaw_parser::parse_typescript(
        r#"abstract class Shape { abstract area(): number; }
        function main(): void { const value = new Shape(); }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("cannot construct abstract class `Shape`"),
        "{error}"
    );
}

#[test]
fn rejects_missing_or_incompatible_abstract_implementations() {
    let missing = thaw_parser::parse_typescript(
        r#"abstract class Shape { abstract area(value: number): number; }
        class Missing extends Shape {}"#,
    )
    .unwrap();
    let error = lower_module(&missing).unwrap_err();
    assert!(
        error.contains("must implement abstract member `area`"),
        "{error}"
    );

    let incompatible = thaw_parser::parse_typescript(
        r#"abstract class Shape { abstract area(value: number): number; }
        class Wrong extends Shape { area(value: string): number { return 0; } }"#,
    )
    .unwrap();
    let error = lower_module(&incompatible).unwrap_err();
    assert!(error.contains("incompatible signature"), "{error}");

    let missing_field = thaw_parser::parse_typescript(
        r#"abstract class Named { abstract name: string; }
        class MissingField extends Named {}"#,
    )
    .unwrap();
    let error = lower_module(&missing_field).unwrap_err();
    assert!(
        error.contains("must implement abstract field `name`"),
        "{error}"
    );

    let wrong_field = thaw_parser::parse_typescript(
        r#"abstract class Named { abstract name: string; }
        class WrongField extends Named { name: number = 1; }"#,
    )
    .unwrap();
    let error = lower_module(&wrong_field).unwrap_err();
    assert!(
        error.contains("implements abstract field `name`"),
        "{error}"
    );
}

#[test]
fn rejects_uninitialized_non_optional_native_static_fields() {
    let module =
        thaw_parser::parse_typescript("class Invalid { static value: number; }").unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("needs an optional or undefined-capable type"),
        "{error}"
    );
}

#[test]
fn generic_class_method_type_parameter_shadows_class_parameter() {
    let program = lower(
        r#"
        class Box<T> {
            constructor(public value: T) {}
            get(): T { return this.value; }
            identity<T>(value: T): T { return value; }
        }
        function main(): void {
            const box = new Box<string>("ready");
            const text: string = box.get();
            const number: number = box.identity<number>(42);
            console.log(text, number);
        }
        "#,
    );
    let string_box = specialized_generic_name("Box", &[HirType::Str]);
    let getter = program.functions.iter().find(|function|
        function.name == class_method_symbol(&string_box, "get")).unwrap();
    assert_eq!(getter.ret, HirType::Str);
    let identity = program.functions.iter().find(|function|
        function.name.starts_with(&class_method_symbol(&string_box, "identity__thaw_f64")))
        .expect("method-local T specializes independently of class T");
    assert_eq!(identity.ret, HirType::F64);
}

#[test]
fn generic_type_substitution_respects_nested_type_binders_and_conditional_arms() {
    #[derive(Default)]
    struct References(Vec<String>);
    impl Visit for References {
        fn visit_ts_type_ref(&mut self, reference: &swc_ecma_ast::TsTypeRef) {
            if reference.type_params.is_none() {
                if let swc_ecma_ast::TsEntityName::Ident(name) = &reference.type_name {
                    self.0.push(name.sym.to_string());
                }
            }
            reference.visit_children_with(self);
        }
    }
    let mut module = thaw_parser::parse_typescript(
        r#"
        type FunctionShape = [T, <T>(value: T) => T, T];
        type MappedShape = { [T in keyof T]: T };
        type InferShape = T extends infer T ? T : T;
        type NestedInfer = T extends (string extends infer T ? T : never) ? T : T;
        type AliasShape<T> = T;
        type SignatureShape = { <T>(value: T): T; new <T>(value: T): T; method<T>(value: T): T };
        interface InterfaceShape<T> { value: T; }
        "#,
    ).unwrap();
    let replacement = TsType::TsKeywordType(swc_ecma_ast::TsKeywordType {
        span: swc_common::DUMMY_SP,
        kind: TsKeywordTypeKind::TsStringKeyword,
    });
    let substitutions = HashMap::from([("T".to_string(), Box::new(replacement))]);
    for item in &mut module.body {
        item.visit_mut_with(&mut GenericClassTypeSubstituter::new(&substitutions));
    }
    let mut references = HashMap::new();
    for item in &module.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::TsTypeAlias(alias))) => {
                let mut names = References::default();
                alias.visit_with(&mut names);
                references.insert(alias.id.sym.to_string(), names.0);
                if alias.id.sym == "NestedInfer" {
                    let TsType::TsConditionalType(outer) = alias.type_ann.as_ref() else {
                        panic!("outer conditional");
                    };
                    assert!(matches!(outer.true_type.as_ref(), TsType::TsKeywordType(_)),
                        "nested infer must not shadow the outer true arm");
                }
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::TsInterface(interface))) => {
                let mut names = References::default();
                interface.visit_with(&mut names);
                references.insert(interface.id.sym.to_string(), names.0);
            }
            _ => {}
        }
    }
    assert_eq!(references["FunctionShape"], ["T", "T"]);
    assert_eq!(references["MappedShape"], ["T"]);
    assert_eq!(references["InferShape"], ["T"]);
    assert_eq!(references["NestedInfer"], ["T"]);
    assert_eq!(references["AliasShape"], ["T"]);
    assert_eq!(references["SignatureShape"], ["T", "T", "T", "T", "T", "T"]);
    assert_eq!(references["InterfaceShape"], ["T"]);
}

#[test]
fn generic_static_and_instance_methods_keep_separate_templates_in_both_orders() {
    for methods in [
        "static convert<T>(value: T): string { return 'static'; } convert<T>(value: T): T { return value; }",
        "convert<T>(value: T): T { return value; } static convert<T>(value: T): string { return 'static'; }",
    ] {
        let source = format!(r#"
            class Box {{ {methods} }}
            function main(): void {{
                const box = new Box();
                const text: string = Box.convert<number>(4);
                const value: number = box.convert<number>(4);
                const inferredText: string = Box.convert(5);
                const inferredValue: number = box.convert(5);
                console.log(text, value, inferredText, inferredValue);
            }}
        "#);
        let program = lower(&source);
        for symbol in [
            class_static_method_symbol("Box", "convert__thaw_f64"),
            class_method_symbol("Box", "convert__thaw_f64"),
        ] {
            assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
        }
    }
}

#[test]
fn specializes_generic_static_and_instance_method_instantiations() {
    let program = lower(r#"
        class Source {
            static convert<T>(value: T): string { return "static"; }
            convert<T>(value: T): T { return value; }
        }
        function main(): void {
            const source = new Source();
            const staticMethod = Source.convert<number>;
            const instanceMethod = source.convert<number>;
            const text: string = staticMethod(4);
            const number: number = instanceMethod(4);
            console.log(text, number);
        }
    "#);
    for symbol in [
        class_static_method_symbol("Source", "convert__thaw_f64"),
        class_method_symbol("Source", "convert__thaw_f64"),
    ] {
        assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
    }
}

#[test]
fn specializes_inherited_generic_methods_by_this_and_super_receiver_kind() {
    let program = lower(r#"
        class Base {
            static convert<T>(value: T): string { return "static"; }
            convert<T>(value: T): T { return value; }
        }
        class Derived extends Base {
            static fromThis(): string { return this.convert<number>(1); }
            fromThis(): number { return this.convert<number>(2); }
            static fromSuper(): string { return super.convert<number>(3); }
            fromSuper(): number { return super.convert<number>(4); }
        }
        function main(): void {
            const derived = new Derived();
            console.log(Derived.fromThis(), derived.fromThis(), Derived.fromSuper(), derived.fromSuper());
        }
    "#);
    for symbol in [
        class_static_method_symbol("Base", "convert__thaw_f64"),
        class_method_symbol("Base", "convert__thaw_f64"),
    ] {
        assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
    }
}

#[test]
fn generic_method_collection_respects_class_name_shadowing() {
    let program = lower(r#"
        class Source {
            static convert<T>(value: T): string { return "static"; }
            convert<T>(value: T): T { return value; }
        }
        class Other { convert<T>(value: T): T { return value; } }
        function shadow(Source: Other): number { return Source.convert<number>(7); }
        function main(): void {
            const source = new Source();
            console.log(Source.convert<number>(1), source.convert<number>(2), shadow(new Other()));
        }
    "#);
    for symbol in [
        class_static_method_symbol("Source", "convert__thaw_f64"),
        class_method_symbol("Source", "convert__thaw_f64"),
        class_method_symbol("Other", "convert__thaw_f64"),
    ] {
        assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
    }
}

#[test]
fn shadowed_class_name_keeps_instance_generic_method_call_apply_bind_and_saved_this() {
    let program = lower(r#"
        class Box {
            value: number = 1;
            static value: number = 10;
            static convert<T>(item: T): T { this.value; return item; }
            convert<T>(item: T): T { this.value; return item; }
        }
        function shadow(Box: Box): number {
            const args: [number] = [2];
            const direct: number = Box.convert<number>.call(Box, 2);
            const applied: number = Box.convert<number>.apply(Box, args);
            const bound = Box.convert<number>.bind(Box, 3);
            const saved = Box.convert<number>;
            const stored: number = saved.call(Box, 4);
            return direct + applied + bound() + stored;
        }
        function main(): void {
            console.log(Box.convert<number>(1), shadow(new Box()));
        }
    "#);
    let shadow = program.functions.iter().find(|function| function.name == "shadow").unwrap();
    let body = format!("{:?}", shadow.body);
    assert!(body.contains(&class_method_symbol("Box", "convert__thaw_f64")), "{body}");
    assert!(!body.contains(&class_static_method_symbol("Box", "convert__thaw_f64")), "{body}");
    for symbol in [
        class_method_symbol("Box", "convert__thaw_f64"),
        class_static_method_symbol("Box", "convert__thaw_f64"),
    ] {
        assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
    }
}

#[test]
fn infers_generic_method_types_from_expanded_tuple_spread_positions() {
    let program = lower(r#"
        class Mapper {
            pair<T, U, V>(first: T, second: U, third: V): [T, U, V] {
                return [first, second, third];
            }
            collect<T>(first: T, ...rest: T[]): T { return first; }
            keep<T, U = string>(value: T): T { return value; }
        }
        function main(): void {
            const mapper = new Mapper();
            const prefix: [number, string] = [1, "two"];
            const numbers: [number, number] = [3, 4];
            const singleton: [number] = [5];
            const result: [number, string, boolean] = mapper.pair(...prefix, true);
            const collected: number = mapper.collect(...numbers);
            const kept: number = mapper.keep(...singleton);
            console.log(result, collected, kept);
        }
    "#);
    for symbol in [
        class_method_symbol("Mapper", &specialized_generic_name("pair", &[HirType::F64, HirType::Str, HirType::Bool])),
        class_method_symbol("Mapper", &specialized_generic_name("collect", &[HirType::F64])),
        class_method_symbol("Mapper", &specialized_generic_name("keep", &[HirType::F64, HirType::Str])),
    ] {
        assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
    }
}

#[test]
fn rejects_tuple_spread_that_exceeds_generic_method_parameters() {
    let module = thaw_parser::parse_typescript(r#"
        class Mapper { pair<T, U>(first: T, second: U): T { return first; } }
        function main(): void {
            const mapper = new Mapper();
            const values: [number, string, boolean] = [1, "two", true];
            mapper.pair(...values);
        }
    "#).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("too many arguments"), "{error}");
}

#[test]
fn tuple_spread_shifts_contextual_generic_callback_position() {
    let program = lower(r#"
        class Mapper {
            map<T, U, V>(first: T, second: U, callback: (value: T) => V): V {
                return callback(first);
            }
        }
        function main(): void {
            const mapper = new Mapper();
            const prefix: [number, string] = [7, "seven"];
            const result: string = mapper.map(...prefix, value => String(value * 2));
            console.log(result);
        }
    "#);
    let symbol = class_method_symbol(
        "Mapper",
        &specialized_generic_name("map", &[HirType::F64, HirType::Str, HirType::Str]),
    );
    assert_eq!(program.functions.iter().filter(|function| function.name == symbol).count(), 1);
}

#[test]
fn normalized_constructor_static_writes_keep_original_statement_order() {
    let source = "let state: number = 0; function Box() { this.value = 0; } \
        let before: number | undefined = Box.count; state = 4; \
        Box.count = state + 0; Box.count = state + 1; ++Box.count;";
    let module = thaw_parser::parse_typescript(source).unwrap();
    let normalized = normalize_constructor_functions(&module).unwrap();
    let class = normalized.body.iter().find_map(|item| match item {
        ModuleItem::Stmt(Stmt::Decl(Decl::Class(class))) if class.ident.sym == *"Box" => Some(class),
        _ => None,
    }).unwrap();
    let generated: Vec<_> = class.class.body.iter().filter_map(|member| match member {
        ClassMember::ClassProp(field) if field.is_static => Some(field),
        _ => None,
    }).collect();
    assert_eq!(generated.len(), 1);
    assert!(generated[0].value.is_none());
    assert!(generated[0].is_optional);
    let assignments = normalized.body.iter().filter(|item| matches!(item,
        ModuleItem::Stmt(Stmt::Expr(swc_ecma_ast::ExprStmt { expr, .. }))
            if matches!(expr.as_ref(), Expr::Assign(_)))).count();
    // state=4 and both writes to Box.count remain separate statements.
    assert_eq!(assignments, 3);
    let _ = lower_module(&module).unwrap();
}

#[test]
fn normalized_constructor_static_optional_update_lowers_before_first_write() {
    let source = "function Box() { this.value = 0; } \
        let previous: number = Box.count++; Box.count = 2; \
        let updated: number = ++Box.count; Box.count += 1;";
    let module = thaw_parser::parse_typescript(source).unwrap();
    let _ = lower_module(&module).unwrap();
}

#[test]
fn normalized_constructor_repeated_mixed_value_kinds_share_one_static_field() {
    let module = thaw_parser::parse_typescript(
        "function Box() { this.value = 0; } Box.mixed = 1; Box.mixed = 'later';"
    ).unwrap();
    let normalized = normalize_constructor_functions(&module).unwrap();
    let class = normalized.body.iter().find_map(|item| match item {
        ModuleItem::Stmt(Stmt::Decl(Decl::Class(class))) if class.ident.sym == *"Box" => Some(class),
        _ => None,
    }).unwrap();
    assert_eq!(class.class.body.iter().filter(|member| matches!(member,
        ClassMember::ClassProp(field) if field.is_static)).count(), 1);
    let _ = lower_module(&module).unwrap();
}
#[test]
fn native_string_union_add_does_not_construct_bigint_host_calls() {
    let program = lower(
        r#"function optional(present: boolean): string | undefined {
            return present ? "S" : undefined;
        }
        function choose(present: boolean): string | number {
            return present ? "S" : 2;
        }
        function nativeOptional(): any { return optional(true) + 2; }
        function nativeUnion(): any { return choose(true) + 2; }
        function nativeJson(value: any): any { return value + 2; }
        function nativePrimitive(value: number): number { return value + 2; }"#,
    );
    // Deliberate IR change: a Json-typed operand (any, or a union that lowers to
    // Json) carries a runtime-guarded live branch so an object-like value gets the
    // JS engine default-hint `+`. A statically primitive operand keeps no host call.
    for name in ["nativeOptional", "nativeUnion", "nativeJson"] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let body = format!("{:?}", function.body);
        assert!(body.contains("callDynamicValue"), "{name}: {body}");
    }
    let function = program.functions.iter().find(|function| function.name == "nativePrimitive").unwrap();
    let body = format!("{:?}", function.body);
    assert!(!body.contains("callDynamicValue"), "nativePrimitive: {body}");
    assert!(!body.contains("getDynamicValue"), "nativePrimitive: {body}");
}

// Unrun regression: a public spelling cannot collide with a normalized # slot.
#[test]
fn preserves_private_slot_identity_with_public_name_collision() {
    let module = thaw_parser::parse_typescript(r#"
        export class Vault {
            #value: number = 1;
            __thaw_private_Vault_value: number = 2;
            read(): number { return this.#value; }
        }
    "#).unwrap();
    PRIVATE_CLASS_SLOTS.with(|slots| slots.borrow_mut().clear());
    let normalized = normalize_private_class_members(&module);
    let ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) = &normalized.body[0] else {
        panic!("exported class was not preserved");
    };
    let Decl::Class(class) = &export.decl else { panic!("expected class"); };
    let names = class.class.body.iter().filter_map(|member| match member {
        ClassMember::ClassProp(property) => Some(class_property_name(&property.key).unwrap()),
        _ => None,
    }).collect::<Vec<_>>();
    assert_eq!(names, ["__thaw_private_Vault_value_", "__thaw_private_Vault_value"]);
    let ClassMember::Method(method) = &class.class.body[2] else { panic!("expected method"); };
    let Stmt::Return(returned) = &method.function.body.as_ref().unwrap().stmts[0] else {
        panic!("expected return");
    };
    let Expr::Member(read) = returned.arg.as_deref().unwrap() else { panic!("expected read"); };
    assert!(matches!(&read.prop, MemberProp::Ident(key) if key.sym == *"__thaw_private_Vault_value_"));
}

// Unrun regression: nested private declarations and reads remain in their scope.
#[test]
fn keeps_nested_private_class_scope_out_of_outer_normalization() {
    let module = thaw_parser::parse_typescript(r#"
        class Outer {
            #value: number = 1;
            #base: any;
            #outerValue: number = 5;
            inner() { return class Inner extends this.#base {
                #value: number = 3;
                #base: number = 4;
                read(): number { return this.#value; }
                outer(other: Outer): number { return other.#outerValue; }
            }; }
        }
    "#).unwrap();
    PRIVATE_CLASS_SLOTS.with(|slots| slots.borrow_mut().clear());
    let normalized = normalize_private_class_members(&module);
    let ModuleItem::Stmt(Stmt::Decl(Decl::Class(outer))) = &normalized.body[0] else {
        panic!("expected outer class");
    };
    let ClassMember::Method(method) = &outer.class.body[3] else { panic!("expected method"); };
    let Stmt::Return(returned) = &method.function.body.as_ref().unwrap().stmts[0] else {
        panic!("expected return");
    };
    let Expr::Class(inner) = returned.arg.as_deref().unwrap() else { panic!("expected inner class"); };
    assert!(matches!(&inner.class.body[0], ClassMember::PrivateProp(property) if property.key.name == *"value"));
    let ClassMember::Method(read) = &inner.class.body[2] else { panic!("expected read method"); };
    let Stmt::Return(returned) = &read.function.body.as_ref().unwrap().stmts[0] else { panic!("expected return"); };
    let Expr::Member(read) = returned.arg.as_deref().unwrap() else { panic!("expected private read"); };
    assert!(matches!(&read.prop, MemberProp::PrivateName(name) if name.name == *"value"));
    let Expr::Member(heritage) = inner.class.super_class.as_deref().unwrap() else { panic!("expected heritage read"); };
    assert!(matches!(&heritage.prop, MemberProp::Ident(name) if name.sym == *"__thaw_private_Outer_base"));
    let ClassMember::Method(method) = &inner.class.body[3] else { panic!("expected outer read"); };
    let Stmt::Return(returned) = &method.function.body.as_ref().unwrap().stmts[0] else { panic!("expected return"); };
    let Expr::Member(read) = returned.arg.as_deref().unwrap() else { panic!("expected outer private read"); };
    assert!(matches!(&read.prop, MemberProp::Ident(name) if name.sym == *"__thaw_private_Outer_outerValue"));
}

#[test]
fn computed_class_key_folding_respects_initialized_declaration_order() {
    for (source, expected) in [
        ("const KEY = 'm'; class C { [KEY](): number { return 1; } }", Some("m")),
        ("class C { [KEY](): number { return 1; } } const KEY = 'm';", None),
        ("const A = 'm', KEY = A; class C { [KEY](): number { return 1; } }", Some("m")),
        ("const KEY = A, A = 'm'; class C { [KEY](): number { return 1; } }", None),
        ("export class C { [KEY](): number { return 1; } } export const KEY = 'm';", None),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let normalized = normalize_static_computed_class_members(&module);
        let class = normalized.body.iter().find_map(|item| match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(class))) => Some(class),
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => match &export.decl {
                Decl::Class(class) => Some(class),
                _ => None,
            },
            _ => None,
        }).unwrap();
        let method = class.class.body.iter().find_map(|member| match member {
            ClassMember::Method(method) => Some(method),
            _ => None,
        }).unwrap();
        match expected {
            Some(expected) => {
                let PropName::Str(name) = &method.key else { panic!("key not folded: {source}"); };
                assert_eq!(name.value.to_string_lossy(), expected);
            }
            None => {
                let ClassMember::StaticBlock(block) = &class.class.body[0] else { panic!("missing runtime TDZ guard: {source}"); };
                assert!(matches!(&block.body.stmts[0], Stmt::Throw(_)), "{source}");
            },
        }
    }
}

#[test]
fn class_key_order_guard_preserves_object_keys_in_method_bodies() {
    struct Keys(Vec<String>);
    impl Visit for Keys {
        fn visit_prop_name(&mut self, property: &PropName) {
            if let PropName::Str(key) = property {
                self.0.push(key.value.to_string_lossy().into_owned());
            }
            property.visit_children_with(self);
        }
    }
    let module = thaw_parser::parse_typescript(
        "const K = 'x'; class C { m(): { x: number } { return { [K]: 1 }; } }",
    ).unwrap();
    let normalized = normalize_static_computed_class_members(&module);
    let mut keys = Keys(Vec::new());
    normalized.visit_with(&mut keys);
    assert!(keys.0.iter().any(|key| key == "x"));
}

#[test]
fn forward_class_key_throws_during_initialization_even_when_class_is_unused() {
    let program = lower(
        "const ReferenceError = 17; class C { [KEY](): number { return 1; } } const KEY = 'm'; function main(): void {}",
    );
    let thrown = program.initializers.iter().position(|step|
        matches!(step, HirInitStep::Statement(HirStmt::Throw(_)))
    ).unwrap();
    let key_initialized = program.initializers.iter().position(|step|
        matches!(step, HirInitStep::StoreGlobal(name, _) if name == "KEY")
    ).unwrap();
    assert!(thrown < key_initialized);
    // A throw now publishes a staged thrown value (`__thaw_thrown_value_N`), so the message lives
    // in the initializer steps that stage it just before the throw.
    let message = format!("{:?}", &program.initializers[..=thrown]);
    assert!(message.contains("ReferenceError"), "{message}");
    assert!(message.contains("before initialization"), "{message}");
}

#[test]
fn initialized_class_key_does_not_gain_a_synthetic_tdz_throw() {
    let program = lower(
        "const KEY = 'm'; class C { [KEY](): number { return 1; } } function main(): number { return new C().m(); }",
    );
    assert!(!program.initializers.iter().any(|step|
        matches!(step, HirInitStep::Statement(HirStmt::Throw(_)))
    ));
    assert!(program.functions.iter().any(|function| function.name == class_method_symbol("C", "m")));
}

#[test]
fn rejects_default_parameters_that_read_themselves_or_later_parameters() {
    for (source, needle) in [
        ("function f(first: any = second, second: any = 2): void {} function main(): void {}",
         "Parameter `first` cannot reference identifier `second` declared after it"),
        ("function f(value: any = value): void {} function main(): void {}",
         "Parameter `value` cannot reference itself"),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(needle), "{error}");
    }
    // Earlier parameters stay legal.
    let module = thaw_parser::parse_typescript(
        "function f(a: number = 1, b: number = a + 1): void {} function main(): void {}",
    )
    .unwrap();
    lower_module(&module).unwrap();
}

const MUTATED_ANY_CALLBACK: &str = r#"class C { x = 1; }
class D { z = 0; }
const c = new C();
function main(): void {
    setTimeout((o: any) => { o.x = 5; console.log(o === c, c === o, o instanceof C, o instanceof D); }, 1, c);
}"#;

#[test]
fn lowers_live_handle_identity_against_a_native_object_through_the_interned_view() {
    // Both operand orders lower to dynamic strict comparisons instead of a constant `false`.
    let count = |source: &str| format!("{:?}", lower(source)).matches("__thaw_strict_equal_dynamic").count();
    let without = count(&MUTATED_ANY_CALLBACK.replace("o === c, c === o", "o.x, c.x"));
    assert_eq!(without, 0);
    assert!(count(MUTATED_ANY_CALLBACK) >= 2);
}

#[test]
fn lowers_live_handle_instanceof_through_the_realm_without_a_native_owner_query() {
    let program = lower(MUTATED_ANY_CALLBACK);
    let body = format!("{program:?}");
    assert_eq!(body.matches("__thaw_native_view_target").count(), 0, "{body}");
    assert_eq!(body.matches("__thaw_object_has_class_identity").count(), 0, "{body}");
    assert_eq!(body.matches("\"__thaw_instanceof_dynamic_value\"").count(), 2, "{body}");
}

#[test]
fn non_null_assertion_of_optional_number_yields_nan_when_absent() {
    let program = lower(
        r#"class P { o?: number }
        function main(): void { const p = new P(); console.log(p.o! + 1); }"#,
    );
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("OptionalIsNone") && body.contains("NaN"), "{body}");
}

#[test]
fn non_null_assertion_of_narrowed_optional_number_adds_no_branch() {
    let program = lower(
        r#"class P { o?: number }
        function main(): void {
            const p = new P();
            const v = p.o;
            if (v !== undefined) { console.log(v! + 1); }
        }"#,
    );
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    assert!(!format!("{:?}", main.body).contains("__thaw_nonnull_value_"));
}

fn native_subclass_layout(program: &HirProgram, class: &str) -> Vec<(String, HirType)> {
    let HirType::Object(fields) = &program
        .functions
        .iter()
        .find(|function| function.name == class_constructor_symbol(class))
        .unwrap()
        .ret
    else {
        panic!("{class} constructor must return an object")
    };
    fields.clone()
}

#[test]
fn map_and_set_subclasses_wrap_a_hidden_native_collection() {
    let program = lower(
        r#"class Counter extends Map<string, number> {}
        class Leaf extends Counter {}
        class Tags extends Set<string> { label: string = "t"; }
        function main(): void {
            const c = new Counter();
            const l = new Leaf();
            const t = new Tags();
        }"#,
    );
    let counter = native_subclass_layout(&program, "Counter");
    assert_eq!(counter[0].0, "__thaw_class_identity_\u{1e}Counter\u{1f}Map");
    assert_eq!(
        counter[1],
        (
            "__thaw_base".to_string(),
            HirType::Map(Box::new(HirType::Str), Box::new(HirType::F64))
        )
    );
    let leaf = native_subclass_layout(&program, "Leaf");
    assert_eq!(leaf[0].0, "__thaw_class_identity_\u{1e}Leaf\u{1f}Counter\u{1f}Map");
    assert_eq!(leaf[1], counter[1]);
    let tags = native_subclass_layout(&program, "Tags");
    assert_eq!(tags[0].0, "__thaw_class_identity_\u{1e}Tags\u{1f}Set");
    assert_eq!(
        tags[1],
        ("__thaw_base".to_string(), HirType::Set(Box::new(HirType::Str)))
    );
    assert_eq!(tags[2].0, "label");
}

#[test]
fn generic_map_and_set_subclasses_substitute_their_type_arguments() {
    let program = lower(
        r#"class Q<T> extends Set<T> {}
        class Base<K, V> extends Map<K, V> {}
        class Leaf extends Base<string, number> {}
        function main(): void {
            const q = new Q<number>();
            const l = new Leaf();
        }"#,
    );
    let leaf = native_subclass_layout(&program, "Leaf");
    assert_eq!(
        leaf[1].1,
        HirType::Map(Box::new(HirType::Str), Box::new(HirType::F64))
    );
    let body = format!("{:?}", program.functions);
    assert!(body.contains("__thaw_base\", Set(F64)"), "{body}");
}

#[test]
fn rejects_native_collection_subclasses_without_type_arguments_or_unsupported_bases() {
    for (source, fragment) in [
        ("class C extends Map {} function main(): void { new C(); }", "needs explicit type arguments"),
        ("class C extends Set {} function main(): void { new C(); }", "needs explicit type arguments"),
        ("class C extends WeakMap<object, number> {} function main(): void { new C(); }", "extends unknown native class `WeakMap`"),
        ("class C extends Promise<number> {} function main(): void { new C(); }", "extends unknown native class `Promise`"),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(fragment), "{error}");
    }
}

#[test]
fn map_subclass_super_call_builds_and_stores_the_native_collection() {
    let program = lower(
        r#"class Reg extends Map<string, number> {
            constructor(entries: [string, number][]) { super(entries); }
        }
        class Plain extends Set<number> {}
        function main(): void { new Reg([["a", 1]]); new Plain(); }"#,
    );
    for class in ["Reg", "Plain"] {
        let initializer = program
            .functions
            .iter()
            .find(|function| function.name == class_initializer_symbol(class))
            .unwrap();
        let body = format!("{:?}", initializer.body);
        assert!(body.contains("PropAssign") && body.contains("\"__thaw_base\""), "{body}");
        assert!(body.contains("__thaw_map_new"), "{body}");
    }
}

#[test]
fn map_subclass_members_project_to_the_wrapped_collection() {
    let program = lower(
        r#"class Counter extends Map<string, number> {
            get2(k: string): number | undefined { return super.get(k); }
        }
        function total(m: Map<string, number>): number { return m.size; }
        function main(): void {
            const c = new Counter();
            c.set("a", 1);
            console.log(c.size, c.get("a"), total(c), [...c].length);
            for (const [k, v] of c) console.log(k, v);
        }"#,
    );
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.matches("\"__thaw_base\"").count() >= 5, "{body}");
    assert!(body.contains("__thaw_map_size"), "{body}");
    let method = program
        .functions
        .iter()
        .find(|f| f.name == class_method_symbol("Counter", "get2"))
        .unwrap();
    assert!(format!("{:?}", method.body).contains("\"__thaw_base\""));
}

#[test]
fn map_subclass_instanceof_queries_the_allocation_identity() {
    let program = lower(
        r#"class Counter extends Map<string, number> {}
        function main(): boolean {
            const c = new Counter();
            const plain = new Map<string, number>();
            return c instanceof Map && c instanceof Counter && !(c instanceof Set)
                && !(plain instanceof Counter);
        }"#,
    );
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.matches("__thaw_object_has_class_identity").count() >= 3, "{body}");
}

#[test]
fn array_subclasses_wrap_a_hidden_native_array() {
    let program = lower(
        r#"class Stack extends Array<number> { label: string = "s"; }
        class Wide extends Stack {}
        class Q<T> extends Array<T> {}
        function main(): void {
            const s = new Stack();
            const w = new Wide();
            const q = new Q<string>();
        }"#,
    );
    let stack = native_subclass_layout(&program, "Stack");
    assert_eq!(stack[0].0, "__thaw_class_identity_\u{1e}Stack\u{1f}Array");
    assert_eq!(
        stack[1],
        ("__thaw_base".to_string(), HirType::Array(Box::new(HirType::F64)))
    );
    assert_eq!(stack[2].0, "label");
    let wide = native_subclass_layout(&program, "Wide");
    assert_eq!(wide[0].0, "__thaw_class_identity_\u{1e}Wide\u{1f}Stack\u{1f}Array");
    assert_eq!(wide[1], stack[1]);
    let body = format!("{:?}", program.functions);
    assert!(body.contains("__thaw_base\", Array(Str)"), "{body}");
}

#[test]
fn array_subclass_without_type_arguments_is_rejected() {
    let module = thaw_parser::parse_typescript(
        "class C extends Array {} function main(): void { new C(); }",
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("needs explicit type arguments"), "{error}");
}

#[test]
fn array_subclass_implicit_constructor_takes_the_items_as_a_rest_array() {
    let program = lower(
        r#"class Stack extends Array<number> {}
        function main(): void { new Stack(1, 2); new Stack(); }"#,
    );
    let initializer = program
        .functions
        .iter()
        .find(|function| function.name == class_initializer_symbol("Stack"))
        .unwrap();
    let body = format!("{:?}", initializer.body);
    assert!(body.contains("PropAssign") && body.contains("\"__thaw_base\""), "{body}");
    assert_eq!(initializer.params.len(), 2, "{:?}", initializer.params);
}

#[test]
fn array_subclass_members_project_to_the_wrapped_array() {
    let program = lower(
        r#"class Stack extends Array<number> {
            top(): number { this.length = 1; return this[this.length - 1]; }
        }
        function total(xs: number[]): number { return xs.length; }
        function main(): void {
            const s = new Stack();
            s.push(1);
            total(s);
            for (const x of s) { total([x]); }
        }"#,
    );
    let body = format!("{:?}", program.functions);
    assert!(body.contains("PropAccess"), "{body}");
    assert!(body.contains("\"__thaw_base\""), "{body}");
}

fn maybe_uninit_of(source: &str) -> Vec<String> {
    let module = thaw_parser::parse_typescript(source).unwrap();
    let class = module
        .body
        .iter()
        .rev()
        .find_map(|item| match item {
            swc_ecma_ast::ModuleItem::Stmt(Stmt::Decl(swc_ecma_ast::Decl::Class(decl))) => {
                Some(&decl.class)
            }
            _ => None,
        })
        .expect("class");
    let mut names = maybe_uninit_fields(class).into_iter().collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn maybe_uninit_fields_follow_constructor_assignment_paths() {
    for (source, expected) in [
        ("class A { n: number = 1; s: string = ''; }", vec![]),
        ("class A { n!: number; }", vec!["n"]),
        ("class A { n: number; }", vec![]),
        ("class A { n: number; constructor() {} }", vec!["n"]),
        ("class A { o?: number; }", vec![]),
        ("class A { n: number; constructor() { this.n = 1; } }", vec![]),
        ("class A { n!: number; constructor() { this.n = 1; } }", vec![]),
        ("class A { n: number; constructor(f: boolean) { if (f) this.n = 1; } }", vec!["n"]),
        ("class A { n: number; constructor(f: boolean) { if (f) this.n = 1; else this.n = 2; } }", vec![]),
        ("class A { n: number; constructor(f: boolean) { if (f) { this.n = 1; } else { throw 1; } } }", vec![]),
        ("class A { n: number; constructor(f: boolean) { if (f) return; this.n = 1; } }", vec!["n"]),
        ("class A { n: number; constructor(f: boolean) { while (f) { this.n = 1; } } }", vec!["n"]),
        ("class A { n: number; constructor(p: any) { Object.assign(this, p); } }", vec!["n"]),
        ("class A { a: number; b: number; constructor() { this.a = this.b = 0; } }", vec![]),
        ("class A { n: number; k: number = 2; constructor() { const f = () => { this.n = 1; }; f(); } }", vec!["n"]),
        ("class B { x: number = 0; } class A extends B { n: number; constructor() { super(); this.n = 1; } }", vec![]),
    ] {
        assert_eq!(maybe_uninit_of(source), expected, "{source}");
    }
}

#[test]
fn abstract_fields_are_laid_out_after_the_concrete_base_fields() {
    let program = lower(
        r#"abstract class Base { abstract a: number; c: number = 1; }
        class Impl extends Base { a: number = 2; d: number = 3; }
        function main(): number { return new Impl().a; }"#,
    );
    let constructor = program
        .functions
        .iter()
        .find(|function| function.name == "__thaw_class_Impl_constructor")
        .unwrap();
    let HirType::Object(fields) = &constructor.ret else { panic!("layout") };
    let names: Vec<_> = fields.iter().skip(1).map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["c", "a", "d"]);
}

#[test]
fn bare_constructorless_fields_widen_only_when_the_module_can_observe_them() {
    let layout = |source: &str| {
        let program = lower(source);
        let constructor = program
            .functions
            .iter()
            .find(|function| function.name == "__thaw_class_C_constructor")
            .unwrap();
        let HirType::Object(fields) = &constructor.ret else { panic!("layout") };
        fields[1].1.clone()
    };
    assert_eq!(
        layout("class C { x: number; } function main(): number { return new C().x; }"),
        HirType::F64
    );
    assert_eq!(
        layout("class C { x: number; } function main(): void { console.log(new C()); }"),
        HirType::Optional(Box::new(HirType::F64))
    );
}

#[test]
fn untyped_new_map_takes_type_arguments_from_the_annotation() {
    let module = thaw_parser::parse_typescript(
        r#"class Z { w!: Map<string, number>; init(): void { this.w = new Map(); } }
        function main(): void { let m: Map<string, number>; m = new Map(); const z = new Z(); z.init(); }"#,
    )
    .unwrap();
    assert!(lower_module(&module).is_ok());
}

fn constructor_layout(program: &HirProgram, class: &str) -> Vec<(String, HirType)> {
    let constructor = program
        .functions
        .iter()
        .find(|function| function.name == format!("__thaw_class_{class}_constructor"))
        .unwrap();
    let HirType::Object(fields) = &constructor.ret else { panic!("class layout") };
    fields.clone()
}

fn bare_field_type(source: &str, class: &str, field: &str) -> HirType {
    let program = lower(source);
    constructor_layout(&program, class)
        .into_iter()
        .find_map(|(name, ty)| (name == field).then_some(ty))
        .unwrap()
}

#[test]
fn keeps_bare_fields_raw_when_printing_cannot_reach_an_instance() {
    let raw = HirType::F64;
    let widened = HirType::Optional(Box::new(HirType::F64));
    // Printing primitives (literals, arithmetic, typed numbers, string-returning calls) never
    // exposes the field, so the layout keeps its raw `number`.
    assert_eq!(
        bare_field_type(
            r#"class A { x: number; size(): number { return 1; } }
            function main(): void {
                const a = new A();
                const n: number = 3;
                console.log("hi", 1 + 2, n, a.size(), `${n}`, [1, 2], { k: 1 });
            }"#,
            "A",
            "x",
        ),
        raw
    );
    // An instance can reach `console.log`.
    assert_eq!(
        bare_field_type(
            r#"class A { x: number; }
            function main(): void { const a = new A(); console.log(a); }"#,
            "A",
            "x",
        ),
        widened
    );
    // The field itself is read where `undefined` is observable.
    assert_eq!(
        bare_field_type(
            r#"class A { x: number; }
            function main(): void { const a = new A(); console.log(a.x); }"#,
            "A",
            "x",
        ),
        widened
    );
    // A class nothing instantiates cannot expose its fields.
    assert_eq!(
        bare_field_type(
            r#"class A { x: number; }
            class B { y: number; }
            function main(): void { const b = new B(); console.log(b); }"#,
            "A",
            "x",
        ),
        raw
    );
}

#[test]
fn widens_inherited_bare_fields_through_an_instantiated_subclass() {
    let program = lower(
        r#"class Base { x: number; }
        class Derived extends Base { y: number; }
        function main(): void { console.log(new Derived()); }"#,
    );
    let widened = HirType::Optional(Box::new(HirType::F64));
    let layout = constructor_layout(&program, "Derived");
    assert!(layout.contains(&("x".to_string(), widened.clone())));
    assert!(layout.contains(&("y".to_string(), widened)));
}

#[test]
fn recursive_class_projection_is_a_diagnostic_not_a_stack_overflow() {
    let module = thaw_parser::parse_typescript(
        "class Chain { n = 0; add(): this { this.n++; return this; } }\n\
         function main(): void { const s = new Chain().add(); console.log(Object.getPrototypeOf(s) === Chain.prototype); }",
    )
    .unwrap();
    let result = lower_module(&module);
    // Either the projection now terminates or it reports why it cannot; it must not abort.
    if let Err(error) = result {
        assert!(error.contains("recursive class type"), "{error}");
    }
}

#[test]
fn date_and_regexp_subclasses_wrap_the_native_object() {
    let program = lower(
        r#"class MyDate extends Date { fmt(): string { return this.toISOString(); } }
        class MyRe extends RegExp { hit(s: string): boolean { return this.test(s); } }
        function main(): void { new MyDate(0); new MyRe("a"); }"#,
    );
    let date = native_subclass_layout(&program, "MyDate");
    assert_eq!(date[0].0, "__thaw_class_identity_\u{1e}MyDate\u{1f}Date");
    assert_eq!(date[1].0, "__thaw_base");
    let regexp = native_subclass_layout(&program, "MyRe");
    assert_eq!(regexp[0].0, "__thaw_class_identity_\u{1e}MyRe\u{1f}RegExp");
    assert_eq!(regexp[1].0, "__thaw_base");
}

#[test]
fn external_javascript_class_bases_get_a_named_diagnostic() {
    // A package-qualified JS-realm base is subclassable now (family 2); one without a `<pkg>::` key is not.
    let module = thaw_parser::parse_typescript(
        "class C extends __thaw_class_ctor_246e6577245472616e73666f726d {} function main(): void { new C(); }",
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("extends unknown native class"), "{error}");
}

#[test]
fn lays_out_parameter_properties_before_field_initializers() {
    let program = lower(
        r#"class Node2 {
            next: Node2 | null = null;
            constructor(public val: string) {}
        }
        function main(): void { const n = new Node2("a"); console.log(n.val); }"#,
    );
    let fields = program.functions.iter().flat_map(|function| function.body.iter()).find_map(|statement| {
        match statement {
            HirStmt::Let(_, HirType::Object(fields), _)
                if fields.first().is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_")) => Some(fields.clone()),
            _ => None,
        }
    }).expect("instance binding");
    let names: Vec<&str> = fields.iter().skip(1).map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["val", "next"]);
}

#[test]
fn an_exported_class_is_a_base_for_derived_and_local_classes() {
    for (label, source) in [
        ("local", "export class Base { x = 1; } function f(): void { class L extends Base { y = 2; } new L(); } function main(): void { f(); }"),
        ("derived", "export class Base { x = 1; } class D extends Base { y = 2; } function main(): void { new D(); }"),
        ("exported derived", "export class Base { x = 1; } export class D extends Base { y = 2; } function main(): void { new D(); }"),
        ("capturing local", "export class Base { x = 1; } function f(t: string): void { class L extends Base { y: string = t; } new L(); } function main(): void { f('a'); }"),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        lower_module(&module).unwrap_or_else(|error| panic!("{label}: {error}"));
    }
}

#[test]
fn instanceof_accepts_a_class_value_held_in_a_loop_or_destructured_binding() {
    for (label, body) in [
        ("loop", "for (const c of arr) { console.log(b instanceof c); }"),
        ("destructured", "const [k0, k1] = arr; console.log(b instanceof k0, a instanceof k1);"),
        ("indexed", "const k = arr[1]; console.log(b instanceof k);"),
    ] {
        let source = format!(
            "class A {{ x = 1; }} class B extends A {{ y = 2; }}
             function main(): void {{ const arr: any[] = [A, B]; const a = new A(), b = new B(); {body} }}"
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        lower_module(&module).unwrap_or_else(|error| panic!("{label}: {error}"));
    }
}

#[test]
fn constructor_property_reads_lower_for_instances_and_builtin_values() {
    for access in [
        "new B().constructor === B",
        "new A().constructor.name",
        "(new B() as A).constructor === B",
        "({ a: 1 }).constructor === Object",
        "(1).constructor === Number",
        "\"s\".constructor === String",
        "new Map<string, number>().constructor === Map",
    ] {
        let source = format!(
            "class A {{ x = 1; }} class B extends A {{ y = 2; }} function main(): void {{ console.log({access}); }}"
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        lower_module(&module).unwrap_or_else(|error| panic!("{access}: {error}"));
    }
    // a per-evaluation lifted local class has no one fixed constructor: still the build error, not a wrong answer
    let module = thaw_parser::parse_typescript(
        "function mk(tag: string) { class L { t: string = tag; } return new L(); }
         function main(): void { const x = mk(\"a\"); console.log(x.constructor === x.constructor); }",
    )
    .unwrap();
    assert!(lower_module(&module).unwrap_err().contains("constructor"));
}

#[test]
fn a_local_class_whose_value_escapes_is_lifted_per_evaluation() {
    // returned as a value: capturing path (one class per evaluation of `mk`)
    let escaping = lower(
        "class Animal { name: string = 'a'; }
         function mk(): any { class L extends Animal { v: number = 1; } return L; }
         function main(): void { const a = mk(), b = mk(); console.log(a === b); }",
    );
    let names: Vec<&str> = escaping.functions.iter().map(|function| function.name.as_str()).collect();
    assert!(names.iter().any(|name| name.contains("L__thaw_lifted")), "{names:?}");
    // only constructed, tested and read for statics: unchanged
    let quiet = lower(
        "class Animal { name: string = 'a'; }
         function mk(): number { class L extends Animal { static n: number = 1; v: number = 1; } const l = new L(); return (l instanceof L ? 1 : 0) + L.n; }
         function main(): void { console.log(mk()); }",
    );
    let names: Vec<&str> = quiet.functions.iter().map(|function| function.name.as_str()).collect();
    assert!(!names.iter().any(|name| name.contains("__thaw_lifted")), "{names:?}");
}

#[test]
fn classes_in_module_level_blocks_are_lifted_with_unique_names() {
    // the same name in two blocks, a name shared with a module-level binding, a block-scoped class that extends
    // a renamed sibling: all lower (no "declared inside a function" error), each class once
    let program = lower(
        "class Shared { a: number = 0; }
         { class Foo { x: number = 1; } console.log(new Foo().x); }
         { class Foo { x: number = 2; } class Bar extends Foo { y: number = 3; } console.log(new Bar().y); }
         { class Shared { b: number = 4; } console.log(new Shared().b); }
         function main(): void {}",
    );
    let names: Vec<&str> = program.functions.iter().map(|function| function.name.as_str()).collect();
    let count = |needle: &str| names.iter().filter(|name| name.contains(needle) && name.contains("constructor")).count();
    assert_eq!(count("Foo__thaw_block"), 2, "{names:?}");
    assert_eq!(count("Shared__thaw_block"), 1, "{names:?}");
    assert_eq!(count("Bar"), 1, "{names:?}");
}

#[test]
fn a_module_level_block_class_capturing_a_block_local_is_lifted_by_value() {
    let program = lower(
        "{ const n: number = 3; class Cap { v: number = n; } console.log(new Cap().v); }
         function main(): void {}",
    );
    let names: Vec<&str> = program.functions.iter().map(|function| function.name.as_str()).collect();
    assert!(names.iter().any(|name| name.contains("Cap__thaw_lifted")), "{names:?}");
}

#[test]
fn class_mixins_are_specialised_per_call_site() {
    let program = lower(
        "class Base { x = 1; }
         const Loud = (B: any) => class extends B { loud(): string { return 'l'; } };
         function Tagged<T extends new (...a: any[]) => Base>(B: T) { return class extends B { tag = 't'; }; }
         const C = Loud(Tagged(Base));
         const D = Loud(Base);
         class Final extends Tagged(Base) {}
         function main(): void { new C(); new D(); new Final(); }",
    );
    let names: Vec<&str> = program.functions.iter().map(|function| function.name.as_str()).collect();
    // three call sites of `Loud`/`Tagged` that reach a base class: Tagged, Loud (outer), Loud, Tagged
    for expected in ["__thaw_mixin_Tagged_0", "__thaw_mixin_Loud_1", "__thaw_mixin_Loud_2", "__thaw_mixin_Tagged_3"] {
        assert!(names.iter().any(|name| name.contains(expected)), "{expected} in {names:?}");
    }
}

#[test]
fn class_mixin_with_a_dynamic_or_capturing_base_is_a_clear_error() {
    for (source, fragment) in [
        (
            "class Base {} const M = (B: any) => class extends B {};
             function main(): void { const d: any = Math.random() > 2 ? Base : Object; const D = M(d); }",
            "class mixin `M` needs a class declared at module level",
        ),
        (
            "class Base {} function mk(B: any, name: string) { return class extends B { who(): string { return name; } }; }
             function main(): void { const label = process.argv[2]; const A = mk(Base, label); }",
            "class mixin `mk` takes the extra parameter `name`; its argument must be a literal or a module-level constant",
        ),
        (
            "class Base {} const M = (B: any) => class extends B {};
             function main(): void { const f = () => M(Base); f(); }",
            "class mixin `M` is called where no statement can hold its class",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(fragment), "{error}");
    }
}

#[test]
fn any_cast_to_class_receiver_is_a_dynamic_member_access() {
    // `(x as K).m()` / `.accessor = v` on an `any` value must not take the native-class path: the receiver is a
    // dynamic value, so the identity guard (which threw "Incompatible class accessor receiver") is not emitted.
    for access in [
        "(a as P).m()",
        "(<P>a).m()",
        "(a as unknown as P).m()",
        "(a as Box<number>).get()",
        "(a as P).dbl = 4",
    ] {
        let source = format!(
            "class P {{ x = 1; m(): number {{ return this.x; }} get dbl(): number {{ return 1; }} set dbl(v: number) {{}} }}
             class Box<T> {{ v: T; constructor(v: T) {{ this.v = v; }} get(): T {{ return this.v; }} }}
             function main(): void {{ const a: any = new P(); {access}; }}"
        );
        let program = lower(&source);
        let main = format!("{:?}", program.functions.iter().find(|function| function.name == "main").map(|function| &function.body));
        assert!(!main.contains("__thaw_assert_class_identity"), "{access}: {main}");
    }
    // a typed receiver keeps the native-class call and its guard
    let program = lower(
        "class P { x = 1; m(): number { return this.x; } } function main(): void { const p = new P(); (p as P).m(); }",
    );
    let main = format!("{:?}", program.functions.iter().find(|function| function.name == "main").map(|function| &function.body));
    assert!(main.contains("__thaw_assert_class_identity"), "{main}");
}

#[test]
fn native_number_format_lowers_literal_options_and_other_shapes_keep_the_engine_route() {
    let native = thaw_parser::parse_typescript(
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\", { style: \"currency\", currency: \"USD\" }); \
         console.log(f.format(1.5), f.formatToParts(1.5).length); }",
    )
    .unwrap();
    let program = format!("{:?}", lower_module(&native).unwrap());
    assert!(program.contains("__thaw_intl_number_parts") && program.contains("__ThawNumberFormat_0"), "{program}");
    let resolved = thaw_parser::parse_typescript(
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\", { style: \"percent\" }); console.log(JSON.stringify(f.resolvedOptions()), JSON.stringify(Intl.NumberFormat.supportedLocalesOf([\"en-US\"]))); }",
    )
    .unwrap();
    let resolved = format!("{:?}", lower_module(&resolved).unwrap());
    assert!(resolved.contains("__ThawNumberFormat_0") && resolved.contains("roundingPriority"), "{resolved}");
    let compact = thaw_parser::parse_typescript(
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\", { notation: \"compact\" }); console.log(f.format(1)); }",
    )
    .unwrap();
    assert!(format!("{:?}", lower_module(&compact).unwrap()).contains("__ThawNumberFormat_0"));
    // a native formatter beside an engine one (`any` holder) is all or nothing
    let mixed = thaw_parser::parse_typescript(
        "function main(): void { const e: any = new Intl.NumberFormat(\"en-US\"); const n = new Intl.NumberFormat(\"en-US\"); console.log(e.format(1), n.format(1)); }",
    )
    .unwrap();
    assert!(!format!("{:?}", lower_module(&mixed).unwrap()).contains("__ThawNumberFormat"));
    for source in [
        "function main(): void { const f = new Intl.NumberFormat(\"en-IN\", { notation: \"compact\" }); console.log(f.format(1)); }",
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\", { notation: \"compact\", style: \"currency\", currency: \"USD\" }); console.log(f.format(1)); }",
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\", { notation: \"compact\", maximumFractionDigits: 0 }); console.log(f.format(1)); }",
        "function main(): void { const c = \"USD\"; const f = new Intl.NumberFormat(\"en-US\", { style: \"currency\", currency: c }); console.log(f.format(1)); }",
        "function main(): void { const f = new Intl.NumberFormat(\"ar-EG\"); console.log(JSON.stringify(f.resolvedOptions())); }",
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\", { style: \"currency\", currency: \"XTS\" }); console.log(JSON.stringify(f.resolvedOptions())); }",
        "function main(): void { const f: any = new Intl.NumberFormat(\"en-US\"); console.log(f.format(1)); }",
        "function show(f: any): string { return f.format(1); } function main(): void { const f = new Intl.NumberFormat(\"en-US\"); console.log(show(f)); }",
        "function main(): void { const f = new Intl.NumberFormat(\"en-US\"); console.log(f instanceof Intl.NumberFormat); }",
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let program = lower_module(&module).map(|program| format!("{program:?}")).unwrap_or_else(|error| error);
        assert!(!program.contains("__ThawNumberFormat"), "{source}: {program}");
    }
}

#[test]
fn exported_class_mixins_with_extra_parameters_specialise_where_they_are_called() {
    let program = lower(
        "class Base { x = 1; }
         const DEPTH = 3;
         export const Named = (B: any, label: string, depth: number) => class extends B { tag(): string { return label + depth; } };
         export function Plain(B: any) { return class extends B { p = 1; }; }
         const Top = Named(Base, 'top', DEPTH);
         function inside(): void { const L = Plain(Base); new L(); for (let i = 0; i < 2; i++) { new (Named(Base, 'loop', 7))(); } }
         function main(): void { new Top(); inside(); }",
    );
    let names: Vec<&str> = program.functions.iter().map(|function| function.name.as_str()).collect();
    // a call that runs once at module level is a module-level class; calls in a function or a loop are local classes,
    // lifted with a per-evaluation token
    assert!(names.iter().any(|name| name.contains("__thaw_mixin_Named_0") && !name.contains("__thaw_lifted")), "{names:?}");
    for local in ["__thaw_mixin_Plain_1", "__thaw_mixin_Named_2"] {
        assert!(names.iter().any(|name| name.contains(local) && name.contains("__thaw_lifted")), "{local} in {names:?}");
    }
}

#[test]
fn a_number_to_locale_string_on_an_any_receiver_formats_natively() {
    let module = thaw_parser::parse_typescript(
        "function main(): void { const g: any = 1234.5; console.log(g.toLocaleString(\"de-DE\", { style: \"percent\" })); }",
    )
    .unwrap();
    let program = format!("{:?}", lower_module(&module).unwrap());
    assert!(program.contains("__thaw_intl_number"), "{program}");
}
