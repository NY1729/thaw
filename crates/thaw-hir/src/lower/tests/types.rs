#[test]
fn union_with_js_value_member_passed_to_unknown_converts_per_member() {
    let program = lower(
        r#"
        function sink(v: unknown): void {}
        function f(live: JsValue, n: number): void { sink(n > 1 ? "x" : live); }
        function main(): void {}
        "#,
    );
    let body = format!(
        "{:?}",
        program.functions.iter().find(|function| function.name == "f").unwrap().body,
    );
    assert!(body.contains("JsValueAsJson"), "{body}");
}

#[test]
fn lowers_any_and_unknown_annotations_to_dynamic_values() {
    let program = lower(
        r#"
        function acceptUnknown(value: unknown): unknown { return value; }
        function acceptAny(value: any): any { return value; }
        function main(): void {}
        "#,
    );
    assert_eq!(program.functions[0].params[0].ty, HirType::Json);
    assert_eq!(program.functions[0].ret, HirType::Json);
    assert_eq!(program.functions[1].params[0].ty, HirType::Json);
    assert_eq!(program.functions[1].ret, HirType::Json);
}

#[test]
fn lowers_local_callable_defaults_with_declared_nullable_and_tuple_types() {
    lower(
        r#"
        function main(): void {
            const nullable = (x: number | null = null): number => x ?? 7;
            const tuple = (x: [number] = [7]): number => x[0];
            const readonlyTuple = (x: readonly [number] = [7]): number => x[0];
            const destructured = ([x]: [number] = [7]): number => x;
            const maybeUndefined = (x: number | undefined = undefined) => x;
            const narrowedUndefined = (x: number | undefined = 1) => x + 1;
            nullable(3); nullable(null); nullable(); nullable(undefined);
            tuple([3]); tuple(); tuple(undefined);
            readonlyTuple([3]); readonlyTuple(); readonlyTuple(undefined);
            destructured([3]); destructured(); destructured(undefined);
            maybeUndefined(3); maybeUndefined(); maybeUndefined(undefined);
            narrowedUndefined();
        }
        "#,
    );
}

#[test]
fn rejects_an_incompatible_local_callable_default() {
    let module = thaw_parser::parse_typescript(
        r#"function main(): void { const invalid = (x: number = "bad") => x; }"#,
    )
    .unwrap();
    assert!(lower_module(&module).is_err());
}

#[test]
fn required_callable_view_does_not_allow_omitting_its_argument() {
    let module = thaw_parser::parse_typescript(
        r#"
        function maybe(value: number | undefined): number { return value ?? 4; }
        function main(): void {
            const exact: (value: number) => number = maybe;
            exact();
        }
        "#,
    )
    .unwrap();
    assert!(lower_module(&module).is_err());
}

#[test]
fn generic_named_function_specializes_to_a_monomorphic_required_view() {
    let module = thaw_parser::parse_typescript(
        r#"
        function identity<T>(value: T): T { return value; }
        function main(): void {
            const exact: (value: number) => number = identity;
            const alias = identity;
            const exactAlias: (value: string) => string = alias;
        }
        "#,
    )
    .unwrap();
    let result = lower_module(&module);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn lowers_mixed_nullish_and_optional_tuple_callable_defaults() {
    lower(
        r#"
        function main(): void {
            const nullFallback = (x: number | null | undefined = null) => x;
            const scalarFallback = (x: number | null | undefined = 3) => x;
            const maybeFallback = (): number | undefined => undefined;
            const optionalFallback = (x: number | null | undefined = maybeFallback()) => x;
            const tuple = (x: [number] | undefined = [7]): number => x[0];
            const readonlyTuple = (x: readonly [number] | undefined = [7]): number => x[0];
            const arrayPattern = ([x]: [number] | undefined = [9]): number => x;
            nullFallback(); scalarFallback(); optionalFallback();
            tuple(); readonlyTuple(); arrayPattern();
        }
        "#,
    );
}

#[test]
fn stringifies_an_unknown_value_through_the_dynamic_host() {
    lower(
        r#"
        function stringify(value: unknown): string {
            return JSON.stringify(value);
        }
        function main(): void {}
        "#,
    );
}

#[test]
fn infers_void_for_a_dynamic_callback_with_a_bare_return() {
    lower(
        r#"
        function main(): void {
            const target: JsValue = getDynamicValue("target");
            target.consume((value) => {
                if (value) { return; }
            });
        }
        "#,
    );
}

#[test]
fn contextual_callback_abi_overrides_explicit_any_parameters() {
    lower(
        r#"
        declare function subscribe(callback: (value: JsValue) => Promise<any>): void;
        function main(): void {
            subscribe(async (value: any) => value.child.read());
        }
        "#,
    );
}

#[test]
fn unannotated_callbacks_in_an_object_argument_of_a_dynamic_method_are_contextually_any() {
    // Hapi's `server.route({ handler: (request, h) => .. })` on an `any` receiver:
    // the literal's unannotated callbacks take live `JsValue` parameters, as in TypeScript.
    let program = lower(
        r#"
        declare function serverValue(): JsValue;
        function main(): void {
            const s: JsValue = serverValue();
            s.route({ method: 'GET', path: '/', handler: (r, h) => h.response(r.path) });
        }
        "#,
    );
    let body = format!(
        "{:?}",
        program.functions.iter().find(|function| function.name == "main").unwrap().body,
    );
    assert!(body.contains("name: \"r\", ty: JsValue"), "{body}");
    assert!(body.contains("name: \"h\", ty: JsValue"), "{body}");
}

#[test]
fn unannotated_callback_in_a_plain_object_literal_still_needs_an_annotation() {
    let module = thaw_parser::parse_typescript(
        r#"
        function main(): void {
            const o = { f: (x) => x };
        }
        "#,
    )
    .expect("parse error");
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("needs an explicit type annotation"), "{error}");
}

#[test]
fn implicit_any_program_lowers_untyped_params_and_fields_as_any() {
    // JavaScript entries: no annotation and no inferable type is `any`, not an error.
    let module = thaw_parser::parse_typescript(
        r#"
        class Box { constructor(v) { this.v = v; } }
        function main(): void {
            const o = { f: (x) => x };
        }
        "#,
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    result.expect("implicit any lowers");
}

#[test]
fn unannotated_callback_in_an_object_argument_of_a_typed_call_keeps_its_contextual_json_parameters() {
    // A typed (non-dynamic) callee supplies the callback's parameter types: the new
    // dynamic-receiver rule must not change this path.
    let program = lower(
        r#"
        declare function typed(options: { handler: (request: any) => any }): void;
        function main(): void {
            typed({ handler: (request) => request });
        }
        "#,
    );
    let body = format!(
        "{:?}",
        program.functions.iter().find(|function| function.name == "main").unwrap().body,
    );
    assert!(body.contains("name: \"request\", ty: Json"), "{body}");
}

#[test]
fn accepts_an_abi_compatible_object_prefix() {
    lower(
        r#"
        type Narrow = { first: number; last: string };
        type Wide = { first: number; last: string; middle: boolean };
        function accept(value: Narrow): string { return value.last; }
        function main(): void {
            const value: Wide = { first: 1, last: "ok", middle: true };
            console.log(accept(value));
        }
        "#,
    );
}

#[test]
fn callback_parameter_naming_a_subset_of_fields_in_any_order_is_accepted() {
    // Plain, async and generator callbacks whose annotation names only some of the supplied
    // fields (not a prefix, different order) are lowered at the supplied physical layout.
    lower(
        r#"
        declare function subscribe(callback: (r: { a: number; b: number; c: string }) => void): void;
        declare function subscribeLater(callback: (r: { a: number; b: number; c: string }) => Promise<void>): void;
        function main(): void {
            subscribe((r: { c: string; a: number }): void => { r.a = 7; });
            subscribeLater(async (r: { b: number }): Promise<void> => { r.b = 1; });
        }
        "#,
    );
}

#[test]
fn callback_parameter_naming_a_field_the_caller_does_not_supply_is_rejected() {
    let module = thaw_parser::parse_typescript(
        r#"
        declare function subscribe(callback: (r: { a: number; b: number }) => void): void;
        function main(): void {
            subscribe((r: { a: number; missing: number }): void => { r.a = 1; });
        }
        "#,
    )
    .unwrap();
    assert!(lower_module(&module).is_err());
}

#[test]
fn reports_a_missing_required_object_property() {
    let module = thaw_parser::parse_typescript(
        "type User = { name: string; age: number }; function main(): void { const user: User = { name: 'A' }; }",
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert_eq!(error, "object literal is missing required property `age`");
}

#[test]
fn rejects_unsafe_union_array_composition() {
    let module = thaw_parser::parse_typescript(
        r#"
            function values(numbers: boolean): number[] | string[] {
                return numbers ? [1] : ["a"];
            }
            function main(): void { values(true).concat(2); }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("not safely representable by every union receiver member"),
        "unexpected error: {error}"
    );

    let module = thaw_parser::parse_typescript(
        r#"
            function values(numbers: boolean): number[] | string[] {
                return numbers ? [1] : ["a"];
            }
            function main(): void { const map = new Map(values(true)); }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("must contain [key, value] entries"),
        "unexpected error: {error}"
    );
}

#[test]
fn validates_satisfies_without_widening_the_expression() {
    let program = lower(
        r#"
            function main(): void {
                const value = { answer: 42 } satisfies { answer: number };
                console.log(value.answer);
            }
        "#,
    );
    assert!(matches!(
        program.functions[0].body[0],
        HirStmt::Let(_, HirType::Object(ref fields), _)
            if fields == &vec![("answer".into(), HirType::F64)]
    ));

    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const value = { answer: "wrong" } satisfies { answer: number };
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("expected F64"), "{error}");
}

#[test]
fn propagates_parameter_constraints_through_forward_call_chains() {
    let program = lower(
        "function first(value) { return second(value); } function second(value) { return value; } function main(): string { return first(\"ok\"); }",
    );
    assert_eq!(program.functions[0].params[0].ty, HirType::Str);
    assert_eq!(program.functions[0].ret, HirType::Str);
    assert_eq!(program.functions[1].params[0].ty, HirType::Str);
    assert_eq!(program.functions[1].ret, HirType::Str);
}

#[test]
fn rejects_conflicting_call_site_parameter_constraints() {
    let module = thaw_parser::parse_typescript(
        "function identity(value) { return value; } function main(): void { identity(1); identity(\"x\"); }",
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("conflicting inferred types"),
        "unexpected error: {error}"
    );
    assert!(error.contains("at bytes"));
}

#[test]
fn monomorphizes_a_generic_function_from_its_call_site() {
    let program = lower(
        "function identity<T>(value: T): T { return value; } function main(): string { return identity(\"ok\"); }",
    );
    let identity = program
        .functions
        .iter()
        .find(|function| function.name == "identity__thaw_str")
        .unwrap();
    assert_eq!(identity.params[0].ty, HirType::Str);
    assert_eq!(identity.ret, HirType::Str);
}

#[test]
fn named_generic_template_probe_matrix() {
    let probes = [
        ("direct", "identity(1);"),
        ("unannotated_alias", "const alias = identity; alias(1);"),
        ("typed_alias", "const alias: <U>(value: U) => U = identity; alias(1);"),
        ("explicit_instantiation", "const fixed = identity<number>; fixed(1);"),
        ("bare_bind", "const bound = identity.bind(null); bound(1);"),
        ("leading_bind", "const bound = pair.bind(null, 1); bound(\"x\");"),
        ("call", "identity.call(null, 1);"),
        ("apply", "identity.apply(null, [1]);"),
        ("explicit_bind", "const bound = (identity<number>).bind(null); bound(1);"),
        ("explicit_call", "(identity<number>).call(null, 1);"),
        ("alias_bind", "const alias = identity; const bound = alias.bind(null); bound(1);"),
        ("alias_call", "const alias = identity; alias.call(null, 1);"),
        ("alias_of_alias", "const first = identity; const second = first; second(1);"),
        ("typeof_alias", "const alias = identity; const kind: string = typeof alias;"),
    ];
    let mut failures = Vec::new();
    for (name, body) in probes {
        let source = format!("function identity<T>(value: T): T {{ return value; }} function pair<T, U>(left: T, right: U): U {{ return right; }} function main(): void {{ {body} }}");
        if let Err(error) = thaw_parser::parse_typescript(&source)
            .map_err(|error| error.to_string())
            .and_then(|module| lower_module(&module).map(|_| ()).map_err(|error| error.to_string()))
        {
            failures.push(format!("{name}: {error}"));
        }
    }
    assert!(failures.is_empty(), "named generic template probes failed:\n{}", failures.join("\n"));
}

#[test]
fn named_generic_template_specialization_keys_remain_distinct() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function main(): void {
            const alias = identity;
            alias(1);
            alias("x");
        }
    "#);
    assert!(program.functions.iter().any(|function| function.name == "identity__thaw_f64"));
    assert!(program.functions.iter().any(|function| function.name == "identity__thaw_str"));
}

#[test]
fn named_generic_template_call_apply_specialize_by_actual_types() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function optional<T = number>(value?: T): T | undefined { return value; }
        function collect<T>(first: T, ...rest: T[]): T { return first; }
        function numeric<T extends number>(value: T): T { return value; }
        function make<T>(value?: T): T { return value!; }
        function main(): void {
            identity.call(null, 1);
            identity.call(null, "x");
            identity.apply(null, [2]);
            identity.apply(null, ["y"]);
            optional.apply(null, []);
            optional.apply(null);
            collect.apply(null, [3, 4]);
            numeric.apply(null, [5]);
            const contextualNumber: number = make.call(null);
            const makeAlias = make;
            const contextualString: string = makeAlias.apply(null);
        }
    "#);
    for name in [
        "identity__thaw_f64",
        "identity__thaw_str",
        "optional__thaw_optional_f64",
        "collect__thaw_f64__array_f64",
        "make__thaw_optional_f64",
        "make__thaw_optional_str",
    ] {
        assert!(program.functions.iter().any(|function| function.name == name), "missing {name}: {:?}", program.functions.iter().map(|function| &function.name).collect::<Vec<_>>());
    }
    let module = thaw_parser::parse_typescript(
        "function numeric<T extends number>(value: T): T { return value; } function main(): void { numeric.apply(null, ['wrong']); }",
    ).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn named_generic_template_apply_accepts_nullable_tuple_container() {
    for (container_type, absence) in [
        ("[number] | undefined", "undefined"),
        ("[number] | null", "null"),
        ("[number] | null | undefined", "undefined"),
    ] {
        let source = format!(r#"
            function identity<T = number>(value?: T): T | undefined {{ return value; }}
            function main(): void {{
                const args: {container_type} = {absence};
                identity.apply(null, args);
            }}
        "#);
        let module = thaw_parser::parse_typescript(&source).unwrap();
        let program = lower_module(&module).unwrap_or_else(|error| panic!("{container_type}: {error}"));
        assert!(program.functions.iter().any(|function| function.name == "identity__thaw_optional_f64"));
    }
}

#[test]
fn named_generic_template_alias_and_chain_specialize_by_call_site() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function main(): void {
            const alias = identity;
            const chain = alias;
            chain(1);
            chain("x");
        }
    "#);
    assert!(program.functions.iter().any(|function| function.name == "identity__thaw_f64"));
    assert!(program.functions.iter().any(|function| function.name == "identity__thaw_str"));
}

#[test]
fn named_generic_template_bind_captures_key_literal_metadata() {
    let program = lower(r#"
        function pick<T, K extends keyof T>(obj: T, key: K): T[K] { return obj[key]; }
        function main(): string {
            const key = "name";
            const bound = pick.bind(null, { name: "ok" }, key);
            return bound();
        }
    "#);
    assert!(program.functions.iter().any(|function| function.name.contains("pick__thaw_")));
}

#[test]
fn named_generic_template_bind_keeps_unconstrained_string_as_string() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function main(): string {
            const bound = identity.bind(null, "x");
            return bound();
        }
    "#);
    assert!(program.functions.iter().any(|function| function.name == "identity__thaw_str"));
}

#[test]
fn named_generic_template_bind_checks_constraints() {
    let valid = lower(r#"
        function numeric<T extends number>(value: T): T { return value; }
        function main(): number { const bound = numeric.bind(null, 1); return bound(); }
    "#);
    assert!(valid.functions.iter().any(|function| function.name == "numeric__thaw_f64"));
    let module = thaw_parser::parse_typescript(
        "function numeric<T extends number>(value: T): T { return value; } function main(): void { const bound = numeric.bind(null, 'wrong'); bound(); }",
    ).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn named_generic_template_bind_rejects_explicit_generic_this() {
    for source in [
        "function identify<T>(this: T): T { return this; } function main(): void { const bound = identify.bind(1); bound(); }",
        "function identify<T>(this: T): T { return this; } function main(): void { const alias = identify; const bound = alias.bind(1); bound(); }",
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert_eq!(error, "generic function .bind() cannot specialize explicit generic this for `identify`");
    }
}

#[test]
fn named_generic_template_bind_rest_omission_uses_bound_type() {
    let module = thaw_parser::parse_typescript(r#"
        function collect<T>(first: T, ...rest: T[]): T { return first; }
        function collectDefault<T = number>(first?: T, ...rest: T[]): T | undefined { return first; }
        function collectExplicit<T>(first: T, ...rest: T[]): T { return first; }
        function main(): void {
            collect("direct");
            const bound = collect.bind(null, "bound"); bound();
            collectDefault();
            const defaultBound = collectDefault.bind(null); defaultBound();
            collectExplicit<string>("explicit");
        }
    "#).unwrap();
    let result = lower_module(&module);
    assert!(result.is_ok(), "{result:?}");
    let program = result.unwrap();
    assert!(program.functions.iter().any(|function| function.name.starts_with("collect__thaw_str__array_str")));
    assert!(program.functions.iter().any(|function| function.name.starts_with("collectDefault__thaw_optional_f64__array_f64")));
    assert!(program.functions.iter().any(|function| function.name.starts_with("collectExplicit__thaw_str__array_str")));
}

#[test]
fn named_generic_template_bind_captures_narrowed_source_hint() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function main(): void {
            const input: unknown = 7;
            if (typeof input === "number") {
                const bound = identity.bind(null, input);
                const result: number = bound();
            }
        }
    "#);
    assert!(program.functions.iter().any(|function| function.name == "identity__thaw_f64"));
}

#[test]
fn named_generic_template_alias_lookup_respects_local_shadowing() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function shadow(identity: number): number {
            const alias = identity;
            return alias;
        }
        function main(): void {}
    "#);
    let shadow = program.functions.iter().find(|function| function.name == "shadow").unwrap();
    assert_eq!(shadow.params[0].ty, HirType::F64);
    assert!(format!("{:?}", shadow.body).contains("Var(\"identity\")"));
}

#[test]
fn named_generic_template_aliases_reject_mutable_bindings() {
    for source in [
        "function identity<T>(value: T): T { return value; } function main(): void { let alias = identity; }",
        "function identity<T>(value: T): T { return value; } function main(): void { const first = identity; let second = first; }",
        "function identity<T>(value: T): T { return value; } function main(): void { var alias = identity; }",
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert_eq!(error, "generic function template aliases currently require an immutable binding");
    }
}

#[test]
fn named_generic_template_alias_typeof_is_function() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function main(): string {
            const alias = identity;
            const chain = alias;
            return typeof chain;
        }
    "#);
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    assert!(format!("{:?}", main.body).contains("Str(\"function\")"));
}

#[test]
fn named_generic_template_typeof_preserves_shadowing() {
    let program = lower(r#"
        function identity<T>(value: T): T { return value; }
        function shadow(identity: number): string { return typeof identity; }
        function localTemplates(): string {
            const typed: <U>(value: U) => U = identity;
            const arrow = <T>(value: T): T => value;
            return typeof typed + typeof arrow;
        }
        function main(): string { return typeof identity; }
    "#);
    let shadow = program.functions.iter().find(|function| function.name == "shadow").unwrap();
    assert!(format!("{:?}", shadow.body).contains("Str(\"number\")"), "shadowing typeof must retain the parameter's number type: {:?}", shadow.body);
    let local_templates = program.functions.iter().find(|function| function.name == "localTemplates").unwrap();
    assert_eq!(format!("{:?}", local_templates.body).matches("Str(\"function\")").count(), 2);
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    assert!(format!("{:?}", main.body).contains("Str(\"function\")"));
}

#[test]
fn named_generic_template_rejects_unresolved_value_escapes() {
    let escapes = [
        (
            "return",
            "identity",
            "function leak(): any { return identity; } function main(): void { leak(); }",
        ),
        (
            "array",
            "identity",
            "function main(): void { const values = [identity]; }",
        ),
        (
            "object value",
            "identity",
            "function main(): void { const values = { value: identity }; }",
        ),
        (
            "object shorthand",
            "identity",
            "function main(): void { const values = { identity }; }",
        ),
        (
            "any consumer",
            "identity",
            "function consume(value: any): void {} function main(): void { consume(identity); }",
        ),
        (
            "alias return",
            "alias",
            "function leak(): any { const alias = identity; return alias; } function main(): void { leak(); }",
        ),
        (
            "alias array",
            "alias",
            "function main(): void { const alias = identity; const values = [alias]; }",
        ),
        (
            "alias object",
            "alias",
            "function main(): void { const alias = identity; const values = { value: alias }; }",
        ),
        (
            "alias object shorthand",
            "alias",
            "function main(): void { const alias = identity; const values = { alias }; }",
        ),
        (
            "alias any consumer",
            "alias",
            "function consume(value: any): void {} function main(): void { const alias = identity; consume(alias); }",
        ),
    ];
    for (label, name, body) in escapes {
        let source = format!(
            "function identity<T>(value: T): T {{ return value; }} {body}"
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert_eq!(
            error,
            format!("generic function template `{name}` needs a call-site specialization before it can be used as a value"),
            "{label}: {error}"
        );
    }
}

#[test]
fn specializes_multiple_generic_arguments_as_one_call_tuple() {
    let program = lower(
        r#"
        interface Pair<T, U> { first: T; second: U; }
        function chooseFirst<T, U>(first: T, second: U): T { return first; }
        function makePair<T, U>(first: T, second: U): Pair<T, U> {
            return { first: first, second: second };
        }
        function main(): void {
            console.log(chooseFirst(1, "ignored"));
            const pair = makePair("left", 2);
            console.log(pair.first);
            console.log(pair.second);
        }
        "#,
    );
    let choose = program
        .functions
        .iter()
        .find(|function| function.name == "chooseFirst__thaw_f64__str")
        .expect("chooseFirst<number, string> specialization");
    assert_eq!(choose.params[0].ty, HirType::F64);
    assert_eq!(choose.params[1].ty, HirType::Str);
    assert_eq!(choose.ret, HirType::F64);

    let pair = program
        .functions
        .iter()
        .find(|function| function.name == "makePair__thaw_str__f64")
        .expect("makePair<string, number> specialization");
    assert_eq!(
        pair.ret,
        HirType::Object(vec![
            ("first".into(), HirType::Str),
            ("second".into(), HirType::F64),
        ])
    );
    // The returned literal is now wrapped in the native-owner staging; compare it unstaged.
    assert!(
        matches!(&pair.body[0], HirStmt::Return(Some(returned))
            if matches!(unstage_object_literal(returned, &[]), HirExpr::ObjectLit(fields)
                if fields[0].0 == "first" && fields[1].0 == "second")),
        "{:?}", pair.body[0]
    );
}

#[test]
fn enforces_repeated_generic_type_constraints_across_arguments() {
    let module = thaw_parser::parse_typescript(
        r#"
        function same<T>(left: T, right: T): T { return left; }
        function main(): void { same(1, "wrong"); }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("conflicting call-site types"), "{error}");
    assert!(error.contains("F64") && error.contains("Str"), "{error}");
}

#[test]
fn enforces_declared_generic_function_constraints() {
    let primitive = thaw_parser::parse_typescript(
        r#"
        function numeric<T extends number>(value: T): T { return value; }
        function main(): void { numeric("wrong"); }
        "#,
    )
    .unwrap();
    let error = lower_module(&primitive).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");

    let dependent = thaw_parser::parse_typescript(
        r#"
        function choose<T, U extends T>(left: T, right: U): U { return right; }
        function main(): void { choose(1, "wrong"); }
        "#,
    )
    .unwrap();
    let error = lower_module(&dependent).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");

    let structural = thaw_parser::parse_typescript(
        r#"
        function named<T extends { name: string }>(value: T): T { return value; }
        function main(): void { named({ value: 1 }); }
        "#,
    )
    .unwrap();
    let error = lower_module(&structural).unwrap_err();
    assert!(
        error.contains("does not satisfy constraint Object"),
        "{error}"
    );
}

#[test]
fn validates_generic_function_defaults_against_constraints() {
    let module = thaw_parser::parse_typescript(
        r#"
        function invalid<T extends number = string>(): T { return "wrong"; }
        function main(): void { invalid(); }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn rejects_required_type_parameters_after_defaults() {
    for (source, kind) in [
        (
            "interface Invalid<T = string, U> { first: T; second: U } function main(): void {}",
            "generic interface",
        ),
        (
            "type Invalid<T = string, U> = { first: T; second: U }; function main(): void {}",
            "generic type alias",
        ),
        (
            "function invalid<T = string, U>(value: U): U { return value; } function main(): void { invalid(1); }",
            "generic function",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(kind), "{error}");
        assert!(error.contains("required type parameter `U`"), "{error}");
    }
}

#[test]
fn validates_explicit_generic_function_type_arguments() {
    for (source, expected) in [
        (
            "function id<T>(value: T): T { return value; } function main(): void { id<string>(1); }",
            "explicit type is Str",
        ),
        (
            "function pair<T, U>(left: T, right: U): T { return left; } function main(): void { pair<number>(1, 2); }",
            "expects 2 explicit type argument",
        ),
        (
            "function numeric<T extends number>(value: T): T { return value; } function main(): void { numeric<string>(\"x\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "function plain(value: number): number { return value; } function main(): void { plain<number>(1); }",
            "non-generic function `plain`",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn validates_contextually_specialized_generic_callbacks() {
    let module = thaw_parser::parse_typescript(
        r#"
        function numeric<T extends number>(value: T): T { return value; }
        function main(): void { ["wrong"].map(numeric); }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("cannot specialize generic callback `numeric`"),
        "{error}"
    );
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn infers_generic_function_types_from_contextual_callbacks() {
    lower(
        r#"
        function transform<T, U>(value: T, callback: (value: T) => U): U {
            return callback(value);
        }
        function main(): void {
            const result: string = transform(
                21,
                value => String(value * 2),
            );
            console.log(result);
        }
        "#,
    );
}

#[test]
fn dispatches_local_function_overloads_by_argument_type() {
    lower(
        r#"
        function __thawmod0_label(value: number): string;
        function __thawmod0_label(value: string): string;
        function __thawmod0_label(value: number | string): string {
            return typeof value === "number" ? "n:" + String(value) : "s:" + value;
        }
        function main(): void {
            console.log(__thawmod0_label(4), __thawmod0_label("x"));
        }
        "#,
    );
}

#[test]
fn public_overload_signature_controls_admissibility_and_result() {
    let source = r#"
        function pick(value: number): number;
        function pick(value: string): string;
        function pick(value: number | string | boolean): number | string | boolean { return value; }
        function main(): void {
            const n: number = pick(1);
            const s: string = pick("x");
            const alias = pick;
            const n2: number = alias(2);
            const n3: number = pick.call(undefined, 3);
            const s3: string = pick.apply(undefined, ["z"]);
            const numberArgs: [number] = [8];
            const tupleResult: number = pick.apply(undefined, numberArgs);
            const object = { pick };
            const s4: string = object.pick("q");
            const array = [pick];
            const n4: number = array[0](4);
            function factory() { return pick; }
            const s5: string = factory()("r");
        }
    "#;
    let module = thaw_parser::parse_typescript(source).unwrap();
    assert!(lower_module(&module).is_ok(), "valid overload calls rejected: {:?}", lower_module(&module).unwrap_err());

    for call in [
        "pick(true)",
        "const alias = pick; alias(true)",
        "const object = { pick }; object.pick(true)",
        "const array = [pick]; array[0](true)",
        "function factory() { return pick; } factory()(true)",
        "pick.call(undefined, true)",
        "pick.apply(undefined, [true])",
        "const args: [boolean] = [true]; pick.apply(undefined, args)",
    ] {
        let source = format!(
            "function pick(value: number): number; function pick(value: string): string; function pick(value: number | string | boolean): number | string | boolean {{ return value; }} function main(): void {{ {call}; }}"
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(
            error.contains("no public overload"),
            "{call} did not fail at public overload selection: {error}"
        );
    }

    let wrong_return = thaw_parser::parse_typescript(
        "function pick(value: number): number; function pick(value: string): string; function pick(value: number | string | boolean): number | string | boolean { return value; } function main(): void { const wrong: string = pick(1); }",
    ).unwrap();
    assert!(lower_module(&wrong_return).is_err(), "selected return type was not enforced");

    lower(
        r#"
        function choose(value: number, fallback?: string): number;
        function choose(value: string, ...tail: number[]): string;
        function choose(value: number | string, fallback?: string | number[], ...tail: number[]): number | string {
            return typeof value === "number" ? value : value;
        }
        function main(): void {
            const optional: number = choose(1);
            const optionalWithValue: number = choose(1, "default");
            const optionalUndefined: number = choose(1, undefined);
            const rest: string = choose("x", 1, 2);
            const chooseAlias = choose;
            const aliasOptional: number = chooseAlias(2);
            const aliasRest: string = chooseAlias("y", 3, 4);
            const chooseObject = { choose };
            const objectRest: string = chooseObject.choose("o", 9);
            const callRest: string = choose.call(undefined, "c", 5, 6);
            const restArgs: [string, number, number] = ["a", 7, 8];
            const applyRest: string = choose.apply(undefined, restArgs);
        }
        "#,
    );
}

#[test]
fn overloaded_bind_rejects_implementation_only_prefix_arguments() {
    let source = r#"
        function pick(prefix: number, value: number): number;
        function pick(prefix: string, value: string): string;
        function pick(prefix: number | string | boolean, value: number | string | boolean): number | string | boolean { return value; }
        function main(): void { pick.bind(undefined, true); }
    "#;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("no public overload"), "implementation-only bind argument escaped: {error}");
}

#[test]
fn overloaded_bind_preserves_viable_residual_signatures_and_returns() {
    lower(
        r#"
        function pick(prefix: number, value: number): number;
        function pick(prefix: string, value: string): string;
        function pick(prefix: number | string | boolean, value: number | string | boolean): number | string | boolean { return value; }
        function main(): void {
            const numberBound = pick.bind(undefined, 1);
            const numberResult: number = numberBound(2);
            const numberCallback: (value: number) => number = numberBound;
            const numberCallbackResult: number = numberCallback(4);
            const repeated = numberBound.bind(undefined);
            const repeatedResult: number = repeated(5);
            const viaCall: number = numberBound.call(undefined, 6);
            const viaApply: number = numberBound.apply(undefined, [7]);
            const stringBound = pick.bind(undefined, "prefix");
            const stringResult: string = stringBound("value");
            const partial = pick.bind(undefined);
            const partialNumber: number = partial(3, 4);
            const partialString: string = partial("x", "y");
        }
        "#,
    );
}

#[test]
fn overloaded_bind_preserves_optional_rest_and_callback_residuals() {
    lower(
        r#"
        function choose(prefix: string, value?: number): string;
        function choose(prefix: string, ...values: number[]): string;
        function choose(prefix: string | boolean, ...values: number[]): string | boolean { return prefix; }
        function main(): void {
            const bound = choose.bind(undefined, "p");
            const optional: string = bound();
            const present: string = bound(1);
            const rest: string = bound(1, 2);
        }
        "#,
    );
}

#[test]
fn overloaded_bind_rejects_prefix_when_no_public_signature_accepts_it() {
    let source = r#"
        function choose(prefix: number, value: number): number;
        function choose(prefix: string, value: string): string;
        function choose(prefix: number | string | boolean, value: number | string | boolean): number | string | boolean { return value; }
        function main(): void { choose.bind(undefined, true, false); }
    "#;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("no public overload"), "implementation-only bind args escaped: {error}");
}

#[test]
fn overloaded_bind_applies_selected_callback_context_before_physical_adaptation() {
    lower(
        r#"
        function useCallback(callback: (value: number) => string): string;
        function useCallback(callback: (value: string) => number): number;
        function useCallback(callback: (value: number | string) => string | number): string | number { return callback(1); }
        function main(): void {
            const bound = useCallback.bind(undefined, (value) => value.toFixed());
            const result: string = bound();
        }
        "#,
    );
}

#[test]
fn overloaded_bind_rejects_receiver_outside_public_overload_shapes() {
    let source = r#"
        function read(this: { value: number }, key: string): number;
        function read(this: { value: string }, key: number): string;
        function read(this: { value: number | string }, key: string | number): number | string { return 1; }
        function main(): void { read.bind({ value: true }); }
    "#;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("no public overload"), "implementation-only receiver escaped: {error}");
}

#[test]
fn overloaded_bind_selects_typed_tuple_prefix_without_candidate_state_leaks() {
    lower(
        r#"
        function pick(prefix: number, value: number): number;
        function pick(prefix: string, value: string): string;
        function pick(prefix: number | string | boolean, value: number | string | boolean): number | string | boolean { return value; }
        function main(): void {
            const prefix: [number] = [1];
            const bound = pick.bind(undefined, ...prefix);
            const result: number = bound(2);
        }
        "#,
    );
}

#[test]
fn overloaded_function_value_adapts_to_selected_callback_signature() {
    lower(
        r#"
        function pick(value: number): number;
        function pick(value: string): string;
        function pick(value: number | string | boolean): number | string | boolean { return value; }
        function main(): void {
            const callback: (value: number) => number = pick;
            const result: number = callback(4);
        }
        "#,
    );
}

#[test]
fn overloaded_function_value_rejects_incompatible_callback_signature() {
    let source = r#"
        function pick(value: number): number;
        function pick(value: string): string;
        function pick(value: number | string | boolean): number | string | boolean { return value; }
        function main(): void {
            const callback: (value: boolean) => number = pick;
        }
    "#;
    let module = thaw_parser::parse_typescript(source).unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("no public overload"), "unexpected callback implementation fallback: {error}");
}

#[test]
fn overloaded_apply_selects_from_typed_tuple() {
    let valid = thaw_parser::parse_typescript(
        "function pick(value: number): number; function pick(value: string): string; function pick(value: number | string | boolean): number | string | boolean { return value; } function main(): void { const args: [number] = [8]; const result: number = pick.apply(undefined, args); }")
        .unwrap();
    assert!(lower_module(&valid).is_ok(), "typed tuple apply should select the number overload");

    let invalid = thaw_parser::parse_typescript(
        "function pick(value: number): number; function pick(value: string): string; function pick(value: number | string | boolean): number | string | boolean { return value; } function main(): void { const args: [boolean] = [true]; pick.apply(undefined, args); }")
        .unwrap();
    let error = lower_module(&invalid).unwrap_err();
    assert!(error.contains("no public overload"), "typed tuple boolean escaped overload selection: {error}");
}

#[test]
fn overloaded_composite_return_uses_checked_projection() {
    let module = thaw_parser::parse_typescript(
        "function record(): { value: number }; function record(): string; function record(): { value: number } | string { return { value: 1 }; } function main(): void { const value: { value: number } = record(); }")
        .unwrap();
    assert!(lower_module(&module).is_ok(), "composite selected return projection should use a typed unreachable fallback");

    let subset_union = thaw_parser::parse_typescript(
        "function choose(value: number): number | string; function choose(value: string): boolean; function choose(value: number | string | boolean): number | string | boolean { return value; } function main(): void { const result: number | string = choose(1); }")
        .unwrap();
    let subset_result = lower_module(&subset_union);
    assert!(
        subset_result.is_ok(),
        "subset-union selected return should remap tags into the selected union: {subset_result:?}"
    );
}

#[test]
fn overloaded_callback_arguments_use_candidate_context_without_state_leaks() {
    lower(
        r#"
        function transform(kind: number, callback: (value: number) => number): number;
        function transform(kind: string, callback: (value: string) => string): string;
        function transform(kind: number | string, callback: (value: number | string) => number | string): number | string {
            if (typeof kind === "number") return callback(kind);
            return callback(kind);
        }
        function main(): void {
            const numeric: number = transform(1, value => value + 1);
            const textual: string = transform("x", value => value.toUpperCase());
            const spreadNumeric: number = transform(...[1, value => value + 1]);
            const applyTextual: string = transform.apply(undefined, ["x", value => value.toUpperCase()]);
        }
        "#,
    );
    lower(
        r#"
        function onlyCallback(callback: (value: number) => number): number;
        function onlyCallback(callback: (value: string) => string): string;
        function onlyCallback(callback: (value: number | string) => number | string): number | string {
            return "implementation does not invoke the callback";
        }
        function main(): void {
            const result: string = onlyCallback(value => value.toUpperCase());
        }
        "#,
    );
}

#[test]
fn specializes_generic_keyof_indexed_accesses() {
    lower(
        r#"
        function read<T, K extends keyof T>(value: T, key: K): T[K] {
            return value[key];
        }
        function main(): void {
            const user = { name: "Alice", age: 21 };
            console.log(read(user, "name"), read(user, "age"));
        }
        "#,
    );
}

#[test]
fn preserves_union_narrowing_after_an_early_return() {
    lower(
        r#"
        type Value = { text: string } | { count: number };
        function show(value: Value): string {
            if ("text" in value && typeof value.text === "string") {
                return value.text;
            }
            return String(value.count);
        }
        function main(): void {
            console.log(show({ text: "ok" }), show({ count: 42 }));
        }
        "#,
    );
}

#[test]
fn narrows_unions_with_user_defined_type_predicates() {
    lower(
        r#"
        type Value = string | number;
        function isString(value: Value): value is string {
            return typeof value === "string";
        }
        function show(value: Value): string {
            return isString(value) ? value.toUpperCase() : String(value * 2);
        }
        function main(): void {
            console.log(show("ok"), show(21));
        }
        "#,
    );
}

#[test]
fn specializes_generic_type_predicates() {
    lower(
        r#"
        function present<T>(value: T | undefined): value is T {
            return value !== undefined;
        }
        function show(value: string | undefined): string {
            return present(value) ? value.toUpperCase() : "none";
        }
        function main(): void {
            console.log(show("ok"), show(undefined));
        }
        "#,
    );
}

#[test]
fn accepts_omitted_optional_tuple_elements() {
    lower(
        r#"
        function show(value: [string, number?]): string {
            const [name, count = 0] = value;
            return name + ":" + String(count);
        }
        function main(): void {
            console.log(show(["a"]), show(["b", 2]));
        }
        "#,
    );
}

#[test]
fn lowers_homogeneous_rest_tuples_to_arrays() {
    lower(
        r#"
        function total(values: [number, ...number[]]): number {
            let sum: number = 0;
            for (const value of values) sum += value;
            return sum;
        }
        function main(): void {
            console.log(total([1, 2, 3]));
        }
        "#,
    );
}

#[test]
fn lowers_heterogeneous_rest_tuples_to_json_arrays() {
    let program = lower(
        r#"
        function total(value: [string, ...number[]]): string {
            let sum: number = 0;
            for (let index: number = 1; index < value.length; index++) sum += value[index];
            return value[0] + ":" + String(sum);
        }
        function main(): void { console.log(total(["n", 1, 2, 3])); }
        "#,
    );
    assert_eq!(
        program.functions[0].params[0].ty,
        HirType::Array(Box::new(HirType::Json))
    );
}

#[test]
fn accepts_template_strings_array_for_tagged_templates() {
    lower(
        r#"function tag(parts: TemplateStringsArray, value: number): string {
            return parts[0] + String(value) + parts[1];
        }
        function main(): void { console.log(tag`value=${21}!`); }"#,
    );
}

#[test]
fn lowers_generator_to_a_lazy_array_producer() {
    let module = thaw_parser::parse_typescript(
        "function* values(): Generator<number> { yield 1; } function main(): void {}",
    )
    .unwrap();
    let program = lower_module(&module).unwrap();
    let values = program
        .functions
        .iter()
        .find(|function| function.name == "values")
        .unwrap();
    assert_eq!(
        values.ret,
        HirType::Function(
            vec![
                HirType::I64,
                HirType::Json,
                HirType::Undefined,
                HirType::Array(Box::new(HirType::F64)),
                HirType::Array(Box::new(HirType::F64)),
                HirType::Array(Box::new(HirType::F64)),
            ],
            Box::new(HirType::Array(Box::new(HirType::F64)))
        )
    );
}

#[test]
fn preserves_union_narrowing_after_assertion_calls() {
    lower(
        r#"
        type Value = string | number;
        function assertString(value: Value): asserts value is string {
            if (typeof value !== "string") throw new Error("not string");
        }
        function upper(value: Value): string {
            assertString(value);
            return value.toUpperCase();
        }
        function main(): void {
            console.log(upper("ok"));
        }
        "#,
    );
}

#[test]
fn narrows_unknown_values_with_typeof() {
    lower(
        r#"
        function show(value: unknown): string {
            if (typeof value === "string") return value.toUpperCase();
            if (typeof value === "number") return String(value * 2);
            return "other";
        }
        function main(): void {
            console.log(show("ok"), show(21), show(false));
        }
        "#,
    );
}

#[test]
fn validates_contextual_generic_arrow_constraints() {
    let module = thaw_parser::parse_typescript(
        r#"
        function main(): void {
            ["wrong"].map(<T extends number>(value: T): T => value);
        }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn validates_generic_instantiation_expressions() {
    for (source, expected) in [
        (
            "function numeric<T extends number>(value: T): T { return value; } function main(): void { const bad = numeric<string>; }",
            "does not satisfy constraint F64",
        ),
        (
            "function plain(value: number): number { return value; } function main(): void { const bad = plain<number>; }",
            "non-generic function `plain`",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn validates_annotated_generic_arrow_constraints() {
    let module = thaw_parser::parse_typescript(
        r#"
        function main(): void {
            const invalid: (value: string) => string =
                <T extends number>(value: T): T => value;
        }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn validates_local_generic_arrow_calls() {
    for (source, expected) in [
        (
            "function main(): void { const numeric = <T extends number>(value: T): T => value; numeric(\"wrong\"); }",
            "does not satisfy constraint F64",
        ),
        (
            "function main(): void { const pair = <T, U>(left: T, right: U): T => left; pair(1); }",
            "expects 2 argument(s), got 1",
        ),
        (
            "function main(): void { const identity = <T>(value: T): T => value; identity<string>(1); }",
            "explicit type is Str",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn validates_user_function_generic_callback_constraints() {
    let module = thaw_parser::parse_typescript(
        r#"
        function apply(callback: (value: string) => string, value: string): string {
            return callback(value);
        }
        function numeric<T extends number>(value: T): T { return value; }
        function main(): void { apply(numeric, "wrong"); }
        "#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(
        error.contains("cannot specialize generic callback `numeric`"),
        "{error}"
    );
    assert!(error.contains("does not satisfy constraint F64"), "{error}");
}

#[test]
fn validates_generic_function_type_alias_assignments() {
    for (source, expected) in [
        (
            "type Identity = <T>(value: T) => T; function main(): void { const bad: Identity = <U>(value: U): string => String(value); }",
            "incompatible with function type alias `Identity`",
        ),
        (
            "type Numeric = <T extends number>(value: T) => T; function main(): void { const bad: Numeric = <U extends string>(value: U): U => value; }",
            "constraints do not match function type alias `Numeric`",
        ),
        (
            "type Identity = <T>(value: T) => T; function bad<T>(value: T): string { return \"wrong\"; } function main(): void { const invalid: Identity = bad; }",
            "incompatible with function type alias `Identity`",
        ),
        (
            "type Identity = <T>(value: T) => T; type Stringify = <T>(value: T) => string; function main(): void { const identity: Identity = <T>(value: T): T => value; const invalid: Stringify = identity; }",
            "incompatible with function type alias `Stringify`",
        ),
        (
            "type Forward = Stringify; type Stringify = <T>(value: T) => string; function main(): void { const invalid: Forward = <T>(value: T): T => value; }",
            "incompatible with function type alias `Forward`",
        ),
        (
            "type Stringify = { <T>(value: T): string }; function main(): void { const invalid: Stringify = <T>(value: T): T => value; }",
            "incompatible with function type alias `Stringify`",
        ),
        (
            "type Identity = <T>(value: T) => T; function main(): void { const invalid: Identity = function<T>(value: T): string { return String(value); }; }",
            "incompatible with function type alias `Identity`",
        ),
        (
            "type Factory = <T = string>() => T; function main(): void { const invalid: Factory = <T = number>(): T => 1; }",
            "defaults do not match function type alias `Factory`",
        ),
        (
            "type Identity = <T>(value: T) => T; function main(): void { const invalid: Identity = <T>(value: T) => String(value); }",
            "incompatible with function type alias `Identity`",
        ),
        (
            "type Stringify = <T>(value: T) => string; function main(): void { const invalid: Stringify = <T>(value: T) => 1; }",
            "incompatible with function type alias `Stringify`",
        ),
        (
            "type Nullify = <T>(value: T) => null; function main(): void { const invalid: Nullify = <T>(value: T) => undefined; }",
            "incompatible with function type alias `Nullify`",
        ),
        (
            "type Identity = <T>(value: T) => T; function main(): void { const invalid: Identity = <T>(value: T) => \"value=\" + String(value); }",
            "incompatible with function type alias `Identity`",
        ),
        (
            "type Predicate = <T>(value: T, flag: boolean) => boolean; function main(): void { const invalid: Predicate = <T>(value: T, flag: boolean) => flag && \"wrong\"; }",
            "needs an explicit return type",
        ),
        (
            "type OptionalIdentity = <T>(value?: T) => T; function main(): void { const invalid: OptionalIdentity = <T>(value: T): T => value; }",
            "optional parameters do not match function type alias `OptionalIdentity`",
        ),
        (
            "type Choose = <T, U>(left: T, right: U) => T; function main(): void { const invalid: Choose = function<T, U>(left: T, right: U) { if (true) return left; return right; }; }",
            "needs an explicit return type",
        ),
        (
            "type Identity = <T>(value: T) => T; async function asynchronous<T>(value: T): Promise<T> { return value; } function main(): void { const invalid: Identity = asynchronous; }",
            "incompatible with function type alias `Identity`",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn validates_inline_generic_function_type_assignments() {
    let module = thaw_parser::parse_typescript(
        "function main(): void { const invalid: <T>(value: T) => T = <U>(value: U): string => String(value); }",
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("inline generic function type"), "{error}");
    assert!(error.contains("incompatible"), "{error}");
}

#[test]
fn validates_generic_callable_interface_assignments() {
    for (source, name) in [
        (
            "interface Identity { <T>(value: T): T; } function main(): void { const invalid: Identity = <U>(value: U): string => \"wrong\"; }",
            "Identity",
        ),
        (
            "interface Derived extends Middle {} interface Middle extends Identity {} interface Identity { <T>(value: T): T; } function main(): void { const invalid: Derived = <U>(value: U): string => \"wrong\"; }",
            "Derived",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(
            error.contains(&format!(
                "incompatible with function type alias `{name}`"
            )),
            "{error}"
        );
    }
}

#[test]
fn enforces_repeated_generic_constraints_inside_arrays_and_interfaces() {
    let array = thaw_parser::parse_typescript(
        r#"
        function sameArrays<T>(left: T[], right: T[]): T[] { return left; }
        function main(): void { sameArrays([1], [2]); }
        "#,
    )
    .unwrap();
    assert!(lower_module(&array).is_ok());

    let pair = thaw_parser::parse_typescript(
        r#"
        interface Pair<T, U> { first: T; second: U; }
        function diagonal<T>(value: Pair<T, T>): T { return value.first; }
        function main(): void { diagonal({ first: 1, second: "wrong" }); }
        "#,
    )
    .unwrap();
    let error = lower_module(&pair).unwrap_err();
    assert!(error.contains("conflicting call-site types"), "{error}");
}

#[test]
fn diagnoses_uninferable_and_unsupported_generic_layouts() {
    let uninferable = thaw_parser::parse_typescript(
        r#"
        function phantom<T, U>(value: T): T { return value; }
        function main(): void { phantom(1); }
        "#,
    )
    .unwrap();
    let error = lower_module(&uninferable).unwrap_err();
    assert!(
        error.contains("cannot infer generic type parameter `U`"),
        "{error}"
    );

    let unsupported = thaw_parser::parse_typescript(
        r#"
        function identity<T>(value: T): T { return value; }
        function main(): void { identity(JSON.parse("null")); }
        "#,
    )
    .unwrap();
    let error = lower_module(&unsupported).unwrap_err();
    assert!(
        error.contains("cannot specialize for native layout Json"),
        "{error}"
    );
}

#[test]
fn generic_class_identity_keeps_physical_json_layout_without_opening_json_objects() {
    let class_value = thaw_parser::parse_typescript(
        r#"
        declare function __thaw_typed_tjs_7368617065(value: { value: number }): number;
        class Item { value: number = 5; }
        function identity<T>(value: T): T { return value; }
        function main(): void {
            const item = new Item();
            __thaw_typed_tjs_7368617065(item);
            const returned = identity(item);
            returned.value = 13;
            console.log(item.value);
        }
        "#,
    )
    .unwrap();
    assert!(lower_module(&class_value).is_ok());

    let plain_json_field = thaw_parser::parse_typescript(
        r#"
        function identity<T>(value: T): T { return value; }
        function main(): void {
            const value: { value: Json } = { value: JSON.parse("null") };
            identity(value);
        }
        "#,
    )
    .unwrap();
    let error = lower_module(&plain_json_field).unwrap_err();
    assert!(error.contains("cannot specialize for native layout"), "{error}");
    assert!(error.contains("Json"), "{error}");
}

#[test]
fn extern_generics_accept_json_collection_layouts() {
    let module = thaw_parser::parse_typescript(
        r#"
        declare function map<T>(values: T): T;
        function main(): void { map(JSON.parse("[]")); }
        "#,
    )
    .unwrap();
    assert!(lower_module(&module).is_ok());
}

#[test]
fn extern_dynamic_parameters_contextually_type_callback_arguments() {
    let module = thaw_parser::parse_typescript(
        r#"
        declare function subscribe(callback: any): void;
        function main(): void {
            subscribe((error, value) => {
                if (error) console.log(error);
                console.log(value);
            });
        }
        "#,
    )
    .unwrap();
    assert!(lower_module(&module).is_ok());
}

#[test]
fn propagates_specializations_through_generic_function_calls() {
    let program = lower(
        r#"
        function forward<T, U>(first: T, second: U): T {
            return chooseFirst(first, second);
        }
        function chooseFirst<T, U>(first: T, second: U): T {
            return first;
        }
        function main(): void { console.log(forward(42, "unused")); }
        "#,
    );
    let forward = program
        .functions
        .iter()
        .find(|function| function.name == "forward__thaw_f64__str")
        .expect("outer specialization");
    assert!(format!("{:?}", forward.body).contains("chooseFirst__thaw_f64__str"));
    assert_eq!(
        program
            .functions
            .iter()
            .filter(|function| function.name == "chooseFirst__thaw_f64__str")
            .count(),
        1
    );
}

#[test]
fn specializes_type_variables_nested_in_arrays_and_objects() {
    let program = lower(
        r#"
        interface Box<T> { value: T; }
        interface Wrapper<T> { boxed: Box<T>; }
        function sameArray<T>(value: T[]): T[] { return value; }
        function sameBox<T>(value: { value: T }): { value: T } { return value; }
        function namedBox<T>(value: Box<T>): Box<T> { return value; }
        function wrapped<T>(value: Wrapper<T>): Wrapper<T> { return value; }
        function main(): void {
            sameArray([1, 2]);
            sameBox({ value: 3 });
            namedBox({ value: 4 });
            wrapped({ boxed: { value: 5 } });
        }
        "#,
    );
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "sameArray__thaw_array_f64"));
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "sameBox__thaw_object_value_f64"));
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "namedBox__thaw_object_value_f64"));
    assert!(program
        .functions
        .iter()
        .any(|function| { function.name == "wrapped__thaw_object_boxed_object_value_f64" }));
}

#[test]
fn specializes_named_structures_with_multiple_type_parameters() {
    let program = lower(
        r#"
        interface Pair<T, U> { first: T; second: U; }
        function samePair<T, U>(value: Pair<T, U>): Pair<T, U> { return value; }
        function main(): void { samePair({ first: 1, second: "two" }); }
        "#,
    );
    let pair = program
        .functions
        .iter()
        .find(|function| function.name == "samePair__thaw_object_first_f64_second_str")
        .expect("Pair<number, string> specialization");
    assert_eq!(
        pair.params[0].ty,
        HirType::Object(vec![
            ("first".into(), HirType::F64),
            ("second".into(), HirType::Str),
        ])
    );
    assert_eq!(pair.ret, pair.params[0].ty);
}

#[test]
fn specializes_generic_property_projections() {
    let program = lower(
        r#"
        interface Pair<T, U> { first: T; second: U; }
        interface Box<T> { value: T; }
        interface Wrapper<T> { boxed: Box<T>; }
        function first<T, U>(value: Pair<T, U>): T { return value.first; }
        function unbox<T>(value: Wrapper<T>): T { return value.boxed.value; }
        function main(): void {
            const n = first({ first: 1, second: "two" });
            const deep = unbox({ boxed: { value: 3 } });
        }
        "#,
    );
    let first = program
        .functions
        .iter()
        .find(|function| function.name == "first__thaw_object_first_f64_second_str")
        .unwrap();
    assert_eq!(first.ret, HirType::F64);
    let unbox = program
        .functions
        .iter()
        .find(|function| function.name == "unbox__thaw_object_boxed_object_value_f64")
        .unwrap();
    assert_eq!(unbox.ret, HirType::F64);
}

#[test]
fn resolves_forward_type_aliases_and_rejects_cycles() {
    let program = lower(
        r#"type Later = Base & { count: number };
           type Base = { name: string };
           type Choice = string | number;
           function choose(value: Choice): Later {
               return { count: 2, name: "alias" };
           }"#,
    );
    assert_eq!(
        program.functions[0].params[0].ty,
        HirType::Union(vec![HirType::Str, HirType::F64])
    );
    assert_eq!(
        program.functions[0].ret,
        HirType::Object(vec![
            ("name".into(), HirType::Str),
            ("count".into(), HirType::F64),
        ])
    );

    let module = thaw_parser::parse_typescript("type A = B; type B = A;").unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("type declaration cycle"));

    let mixed = lower(
        r#"interface Item { label: Label; count: Count }
           type Count = number;
           type Label = string;
           function item(value: Item): string { return value.label; }"#,
    );
    assert_eq!(
        mixed.functions[0].params[0].ty,
        HirType::Object(vec![
            ("label".into(), HirType::Str),
            ("count".into(), HirType::F64),
        ])
    );

    // An alias of an interface that refers back through the alias is a legal recursive type.
    let module =
        thaw_parser::parse_typescript("type Link = Node; interface Node { next: Link; }")
            .unwrap();
    assert!(lower_module(&module).is_ok());
}

#[test]
fn validates_generic_type_alias_instantiations() {
    let module = thaw_parser::parse_typescript(
        "type Boxed<T> = { value: T }; function bad(value: Boxed<number, string>): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("expects 1 type argument(s), got 2"));

    let module = thaw_parser::parse_typescript(
        "type Loop<T> = Loop<T>; function bad(value: Loop<number>): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("generic type alias `Loop` is (indirectly) self-referential"));

    let module = thaw_parser::parse_typescript(
        "type Numeric<T extends number> = { value: T }; function bad(value: Numeric<string>): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("does not satisfy constraint F64"));

    let module = thaw_parser::parse_typescript(
        "type Missing = NonNullable<null | undefined>; function bad(value: Missing): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("NonNullable<T> has no native value"));

    let module = thaw_parser::parse_typescript(
        "type Dynamic = Record<string, number>; function accepts(value: Dynamic): void {}",
    )
    .unwrap();
    let program = lower_module(&module).unwrap();
    assert_eq!(
        program.functions[0].params[0].ty,
        HirType::Dictionary(Box::new(HirType::F64))
    );

    let module = thaw_parser::parse_typescript(
        "type Bad = Pick<{ value: number }, \"missing\">; function bad(value: Bad): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("key `missing` does not exist"));

    let module = thaw_parser::parse_typescript(
        "type Bad = { value: number }[\"missing\"]; function bad(value: Bad): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("indexed access key `missing` does not exist"));
}

#[test]
fn lowers_constructor_signatures_and_generic_aliases() {
    let program = lower(
        r#"type Factory<T> = new (value: T) => { value: T };
           function accept(factory: Factory<number>): void {}"#,
    );
    assert_eq!(
        program.functions[0].params[0].ty,
        HirType::Function(
            vec![HirType::F64],
            Box::new(HirType::Object(vec![("value".into(), HirType::F64)])),
        )
    );
}

#[test]
fn lowers_string_index_signatures_as_typed_dictionaries() {
    let program = lower(
        r#"
        type Scores = { [key: string]: number; total: number };
        interface Labels<T> { [key: string]: T; primary: T }

        function sum(scores: Scores, key: string): number {
            scores[key] += 2;
            scores.total++;
            return scores[key] + scores.total;
        }

        function label(values: Labels<string>, key: string): string {
            values[key] = "ready";
            return values.primary + values[key];
        }
        "#,
    );
    assert_eq!(
        program.functions[0].params,
        vec![
            HirParam {
                name: "scores".into(),
                ty: HirType::Dictionary(Box::new(HirType::F64)),
            },
            HirParam {
                name: "key".into(),
                ty: HirType::Str,
            },
        ]
    );
    assert_eq!(
        program.functions[1].params[0].ty,
        HirType::Dictionary(Box::new(HirType::Str))
    );
}

#[test]
fn validates_generic_interface_defaults_and_constraints() {
    let module = thaw_parser::parse_typescript(
        "interface Numeric<T extends number> { value: T } function bad(value: Numeric<string>): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("does not satisfy constraint F64"));
}

#[test]
fn validates_generic_interface_inherited_field_collisions() {
    let module = thaw_parser::parse_typescript(
        "interface Base<T> { value: T } interface Child<T> extends Base<T> { value: string } function bad(value: Child<number>): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("incompatible type"));
}

#[test]
fn validates_concrete_generic_base_constraints() {
    let module = thaw_parser::parse_typescript(
        "interface Bad extends Numeric<string> {} interface Numeric<T extends number> { value: T } function bad(value: Bad): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("does not satisfy constraint F64"));
}

#[test]
fn rejects_non_object_generic_alias_base() {
    let module = thaw_parser::parse_typescript(
        "type Value<T> = T; interface Bad extends Value<number> {} function bad(value: Bad): void {}",
    )
    .unwrap();
    assert!(lower_module(&module)
        .unwrap_err()
        .contains("can only extend object-shaped"));
}

#[test]
fn lowers_interface_as_a_named_object_type() {
    let program = lower(
        r#"interface Point {
            x: number;
            y: number;
        }

        function dist(p: Point): number {
            return p.x + p.y;
        }

        function main(): void {
            const p: Point = { y: 2, x: 1 };
            console.log(dist(p));
        }"#,
    );

    let point_ty =
        HirType::Object(vec![("x".into(), HirType::F64), ("y".into(), HirType::F64)]);

    let dist = &program.functions[0];
    assert_eq!(
        dist.params,
        vec![HirParam {
            name: "p".into(),
            ty: point_ty.clone()
        }]
    );

    let main = &program.functions[1];
    // Declared via the interface name; the literal keeps its source field order as the
    // physical layout and the interface's `{ x, y }` order is realized by the registered
    // layout view (same machinery as inline object type literals).
    assert_eq!(
        unstage_let(&main.body[0]),
        HirStmt::Let(
            "p".into(),
            point_ty,
            HirExpr::ObjectLit(vec![
                ("y".into(), HirExpr::Lit(HirLit::F64(2.0))),
                ("x".into(), HirExpr::Lit(HirLit::F64(1.0))),
            ]),
        )
    );
}

#[test]
fn interfaces_can_reference_each_other_regardless_of_declaration_order() {
    // `Line` is declared before `Point`, and refers to it -- the
    // resolver must not depend on source order.
    let program = lower(
        r#"interface Line {
            start: Point;
            length: number;
        }

        interface Point {
            x: number;
            y: number;
        }

        function main(): void {
            const l: Line = { start: { x: 1, y: 2 }, length: 5 };
            console.log(l.length);
        }"#,
    );

    let point_ty =
        HirType::Object(vec![("x".into(), HirType::F64), ("y".into(), HirType::F64)]);
    let line_ty = HirType::Object(vec![
        ("start".into(), point_ty),
        ("length".into(), HirType::F64),
    ]);

    assert_eq!(
        unstage_let(&program.functions[0].body[0]),
        HirStmt::Let(
            "l".into(),
            line_ty,
            HirExpr::ObjectLit(vec![
                (
                    "start".into(),
                    HirExpr::ObjectLit(vec![
                        ("x".into(), HirExpr::Lit(HirLit::F64(1.0))),
                        ("y".into(), HirExpr::Lit(HirLit::F64(2.0))),
                    ]),
                ),
                ("length".into(), HirExpr::Lit(HirLit::F64(5.0))),
            ]),
        )
    );
}

#[test]
fn lowers_self_referential_interface_through_a_back_edge() {
    // TypeScript (and Node, which only strips the types) accept this declaration.
    let program = lower(
        r#"interface Node {
            value: number;
            next: Node;
        }
        function value(n: Node): number { return n.value; }
        function main(): void {}"#,
    );
    // A recursive declaration is its back-edge wherever it is named; one level expands to the layout.
    let layout = program.functions[0].params[0].ty.expand();
    let HirType::Object(fields) = &layout else {
        panic!("expected an object layout");
    };
    assert!(matches!(&fields[1], (name, HirType::Recursive(_)) if name == "next"));
}

#[test]
fn mutually_recursive_interfaces_share_back_edges_instead_of_inlining_each_other() {
    let program = lower(
        r#"interface Server { listen: (cb: (res: Response) => void) => Server; socket: Socket; }
        interface Socket { server: Server; res: Response; }
        interface Response { end: () => Response; socket: Socket; on: (e: string, cb: (r: Response) => void) => Response; }
        function f(res: Response): void { res.end().end().end(); }
        function main(): void {}"#,
    );
    let ty = &program.functions[0].params[0].ty;
    assert!(matches!(ty, HirType::Recursive(_)), "{ty:?}");
    // Every nested mention is a back-edge, so the layout stays small.
    assert!(format!("{:?}", ty.expand()).len() < 4000);
}

#[test]
fn lowers_generic_interface_instantiated_with_a_concrete_type() {
    let program = lower(
        r#"interface Box<T> {
            value: T;
        }
        function unwrap(b: Box<number>): number {
            return b.value;
        }
        function main(): void {
            const b: Box<number> = { value: 5 };
            console.log(unwrap(b));
        }"#,
    );

    let box_number_ty = HirType::Object(vec![("value".into(), HirType::F64)]);
    assert_eq!(
        program.functions[0].params,
        vec![HirParam {
            name: "b".into(),
            ty: box_number_ty.clone()
        }]
    );
    assert_eq!(
        unstage_let(&program.functions[1].body[0]),
        HirStmt::Let(
            "b".into(),
            box_number_ty,
            HirExpr::ObjectLit(vec![("value".into(), HirExpr::Lit(HirLit::F64(5.0)))]),
        )
    );
}

#[test]
fn generic_interface_instantiations_with_different_arguments_are_distinct_shapes() {
    let program = lower(
        r#"interface Box<T> { value: T; }
        function f(a: Box<number>, b: Box<string>): void {}
        function main(): void {}"#,
    );
    assert_eq!(
        program.functions[0].params[0].ty,
        HirType::Object(vec![("value".into(), HirType::F64)])
    );
    assert_eq!(
        program.functions[0].params[1].ty,
        HirType::Object(vec![("value".into(), HirType::Str)])
    );
}

#[test]
fn generic_interface_field_can_be_an_array_or_object_literal_of_the_type_parameter() {
    let program = lower(
        r#"interface Box<T> {
            items: T[];
        }
        function main(): void {
            const b: Box<number> = { items: [1, 2, 3] };
            console.log(b.items.length);
        }"#,
    );
    let box_ty = HirType::Object(vec![(
        "items".into(),
        HirType::Array(Box::new(HirType::F64)),
    )]);
    assert!(matches!(&program.functions[0].body[0], HirStmt::Let(_, ty, _) if *ty == box_ty));
}

#[test]
fn rejects_wrong_number_of_generic_type_arguments() {
    let module = thaw_parser::parse_typescript(
        r#"interface Pair<A, B> { first: A; second: B; }
        function main(): void {
            const p: Pair<number> = { first: 1, second: 2 };
        }"#,
    )
    .unwrap();
    let err = lower_module(&module).unwrap_err();
    assert!(err.contains("type argument"), "unexpected error: {err}");
}

#[test]
fn rejects_self_referential_generic_interface() {
    // Triggered via a parameter type (not a `let`) so the error comes
    // from resolving `Node<number>` itself, not from lowering some
    // initializer expression first.
    let module = thaw_parser::parse_typescript(
        r#"interface Node<T> {
            value: T;
            next: Node<T>;
        }
        function f(n: Node<number>): void {}
        function main(): void {}"#,
    )
    .unwrap();
    let err = lower_module(&module).unwrap_err();
    assert!(err.contains("self-referential"), "unexpected error: {err}");
}

#[test]
fn interface_extends_prepends_base_fields() {
    let program = lower(
        r#"interface Shape {
            color: number;
        }
        interface Circle extends Shape {
            radius: number;
        }
        function main(): void {
            const c: Circle = { color: 1, radius: 2 };
            console.log(c.radius);
        }"#,
    );

    let circle_ty = HirType::Object(vec![
        ("color".into(), HirType::F64),
        ("radius".into(), HirType::F64),
    ]);
    assert_eq!(
        unstage_let(&program.functions[0].body[0]),
        HirStmt::Let(
            "c".into(),
            circle_ty,
            HirExpr::ObjectLit(vec![
                ("color".into(), HirExpr::Lit(HirLit::F64(1.0))),
                ("radius".into(), HirExpr::Lit(HirLit::F64(2.0))),
            ]),
        )
    );
}

#[test]
fn interface_can_extend_multiple_bases_in_order() {
    let program = lower(
        r#"interface A { a: number; }
        interface B { b: number; }
        interface C extends A, B {
            c: number;
        }
        function main(): void {
            const v: C = { a: 1, b: 2, c: 3 };
            console.log(v.a);
        }"#,
    );
    let c_ty = HirType::Object(vec![
        ("a".into(), HirType::F64),
        ("b".into(), HirType::F64),
        ("c".into(), HirType::F64),
    ]);
    assert_eq!(
        unstage_let(&program.functions[0].body[0]),
        HirStmt::Let(
            "v".into(),
            c_ty,
            HirExpr::ObjectLit(vec![
                ("a".into(), HirExpr::Lit(HirLit::F64(1.0))),
                ("b".into(), HirExpr::Lit(HirLit::F64(2.0))),
                ("c".into(), HirExpr::Lit(HirLit::F64(3.0))),
            ]),
        )
    );
}

#[test]
fn records_arrow_capture_names_and_types() {
    let program = lower(
        r#"function main(): void {
            const base: number = 40;
            const add = (value: number): number => base + value;
            console.log(add(2));
        }"#,
    );
    let HirStmt::Let(_, _, HirExpr::Lambda(captures, _, _, _)) = &program.functions[0].body[1]
    else {
        panic!("expected captured lambda");
    };
    assert_eq!(
        captures,
        &[HirParam {
            name: "base".into(),
            ty: HirType::F64,
        }]
    );
}

#[test]
fn record_and_mapped_keys_accept_literal_union_aliases() {
    let program = lower(
        r#"type State = "idle" | "done";
        type N = 0 | 1;
        function main(): void {
            const next: Record<State, number> = { idle: 1, done: 2 };
            const labels: { [K in State]: number } = { idle: 1, done: 2 };
            const nn: Record<N, number> = { 0: 1, 1: 2 };
            console.log(next.idle + labels.done + nn[1]);
        }"#,
    );
    let keys = |i: usize| match &program.functions[0].body[i] {
        HirStmt::Let(_, HirType::Object(fields), _) => {
            fields.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>()
        }
        other => panic!("expected object-typed let, got {other:?}"),
    };
    assert_eq!(keys(0), ["idle", "done"]);
    assert_eq!(keys(1), ["idle", "done"]);
    assert_eq!(keys(2), ["0", "1"]);
}

#[test]
fn map_accepts_object_array_and_function_keys_but_rejects_union_keys() {
    let program = lower(
        r#"function main(): void {
            const byPoint: Map<{ x: number }, string> = new Map<{ x: number }, string>();
            const byRow: Map<number[], string> = new Map<number[], string>();
            console.log(byPoint.size + byRow.size);
        }"#,
    );
    assert!(matches!(
        program.functions[0].body[0],
        HirStmt::Let(_, HirType::Map(_, _), _)
    ));

    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const byUnion: Map<string | number, string> = new Map<string | number, string>();
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("Map/Set keys must be"), "{error}");

    lower(
        r#"function main(): void {
            const byCallback: Map<() => void, string> = new Map<() => void, string>();
            console.log(byCallback.size);
        }"#,
    );
}

#[test]
fn strong_map_set_json_constructors_coerce_original_slots() {
    let program = lower(
        r#"let sourceCalls = 0;
        function makeEntries(): [{ id: number }, { id: number }][] {
            sourceCalls++;
            const key = { id: 1 };
            const value = { id: 2 };
            return [[key, value], [key, { id: 2 }]];
        }
        function makeTuplePair(key: { id: number }, value: { id: number }): [{ id: number }, { id: number }] {
            sourceCalls++;
            return [key, value];
        }
        function makeUnion(flag: boolean) {
            sourceCalls++;
            return flag
                ? [[{ left: 1 }, 1]]
                : [[{ right: 2 }, "two"]];
        }
        function makeUnionSet(flag: boolean) {
            sourceCalls++;
            return flag ? [{ left: 1 }] : ["right"];
        }
        function objectMap(key: { id: number }, value: { id: number }): Map<any, any> {
            return new Map<any, any>([[key, value]]);
        }
        function keyProducer(): { id: number } { sourceCalls++; return { id: 3 }; }
        function valueProducer(): { id: number } { sourceCalls++; return { id: 4 }; }
        function main(): void {
            const key = { id: 1 };
            const duplicate = { id: 1 };
            const value = { id: 2 };
            const primitivePair: [number, string] = [5, "five"];
            const objectPair: [{ id: number }, { id: number }] = [key, value];
            const typedEntries: [{ id: number }, { id: number }][] = [
                [key, value], [key, duplicate],
            ];
            const fromPrimitiveTuple = new Map<any, any>([primitivePair]);
            const fromObjectTuple = new Map<any, any>([objectPair]);
            const fromTupleFactory = new Map<any, any>([makeTuplePair(key, value)]);
            const fromVariable = new Map<any, any>(typedEntries);
            const fromFunction = new Map<any, any>(makeEntries());
            const fromUnion = new Map<any, any>(makeUnion(true));
            const setFromUnion = new Set<any>(makeUnionSet(false));
            const objectSet = new Set<any>([key, key, duplicate]);
            const literalOrder = new Map<any, any>([[keyProducer(), valueProducer()]]);
            const objectLiteralMap = new Map<any, any>([[{ key: 1 }, { value: 2 }]]);
            const primitiveMap = new Map<any, any>([
                [1, "one"], ["one", true], [null, undefined],
            ]);
            const homogeneousNumeric = new Map<number, number>([[1, 2], [3, 4]]);
            const homogeneousObjects = new Map<{ id: number }, { id: number }>([[key, value]]);
            const typedStringValues = new Map<string, number>([["one", 1]]);
            const typedObjectKeys = new Map<{ id: number }, number>([[key, 1]]);
            const arrayKey: number[] = [1, 2];
            const typedArrayKeys = new Map<number[], string>([[arrayKey, "array"]]);
            const existingJson = new Map<any, any>([[JSON.parse("{}"), JSON.parse("{}")]]);
            const emptyMap = new Map<any, any>([]);
            const emptySet = new Set<any>([]);
            const noArgumentMap = new Map<any, any>();
            const noArgumentSet = new Set<any>();
            const inferred = new Map([[key, 1]]);
            console.log(
                fromPrimitiveTuple.size + fromObjectTuple.size + fromTupleFactory.size
                    + fromVariable.size + fromFunction.size + fromUnion.size
                    + setFromUnion.size + objectSet.size + primitiveMap.size + existingJson.size
                    + literalOrder.size + objectLiteralMap.size + homogeneousNumeric.size + homogeneousObjects.size
                    + typedStringValues.size + typedObjectKeys.size + typedArrayKeys.size
                    + emptyMap.size + emptySet.size + noArgumentMap.size
                    + noArgumentSet.size + inferred.size + sourceCalls
            );
        }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    #[derive(Default)]
    struct Observed {
        indexed_types: Vec<HirType>,
        any_set_calls: Vec<Vec<HirExpr>>,
        projection_calls: usize,
        evaluated_calls: Vec<String>,
        union_source_params: Vec<String>,
        literal_slot_params: Vec<(String, HirType)>,
        literal_pair_params: Vec<(String, HirType)>,
        literal_pair_slot_reads: Vec<(String, HirType)>,
        union_members: Vec<Vec<HirType>>,
    }
    fn visit_statement(statement: &HirStmt, observed: &mut Observed) {
        match statement {
            HirStmt::Expr(value) | HirStmt::Throw(value) => visit_expression(value, observed),
            HirStmt::Return(value) => {
                if let Some(value) = value { visit_expression(value, observed); }
            }
            HirStmt::Let(_, _, value) => visit_expression(value, observed),
            HirStmt::If(test, yes, no) => {
                visit_expression(test, observed);
                for statement in yes.iter().chain(no) { visit_statement(statement, observed); }
            }
            HirStmt::While(test, body) => {
                visit_expression(test, observed);
                for statement in body { visit_statement(statement, observed); }
            }
            HirStmt::Try(body, _, catch, _) => {
                for statement in body.iter().chain(catch) { visit_statement(statement, observed); }
            }
            HirStmt::Finally(body, _) => {
                for statement in body { visit_statement(statement, observed); }
            }
            HirStmt::Break | HirStmt::Continue | HirStmt::BreakDepth(_) | HirStmt::ContinueDepth(_) => {}
        }
    }
    fn visit_expression(expression: &HirExpr, observed: &mut Observed) {
        match expression {
            HirExpr::Call(callee, arguments) => {
                if let HirExpr::Var(name) = callee.as_ref() {
                    if name == "keyProducer" || name == "valueProducer" {
                        observed.evaluated_calls.push(name.clone());
                    }
                    if name == "makeEntries" || name == "makeTuplePair" || name == "makeUnion" || name == "makeUnionSet" {
                        observed.evaluated_calls.push(name.clone());
                    }
                    if name == "__thaw_map_any_set" {
                        observed.any_set_calls.push(arguments.clone());
                    }
                    if name == "__thaw_json_from_consumed_dynamic" {
                        observed.projection_calls += 1;
                    }
                }
                if let HirExpr::Lambda(_, parameters, _, body) = callee.as_ref() {
                    observed.union_source_params.extend(parameters.iter().filter(|parameter| parameter.name.starts_with("__thaw_union_map_source_") || parameter.name.starts_with("__thaw_union_set_source_")).map(|parameter| parameter.name.clone()));
                    observed.literal_slot_params.extend(parameters.iter().filter(|parameter| parameter.name.starts_with("__thaw_map_literal_") && !parameter.name.starts_with("__thaw_map_literal_pair_")).map(|parameter| (parameter.name.clone(), parameter.ty.clone())));
                    observed.literal_pair_params.extend(parameters.iter().filter(|parameter| parameter.name.starts_with("__thaw_map_literal_pair_")).map(|parameter| (parameter.name.clone(), parameter.ty.clone())));
                    for argument in arguments { visit_expression(argument, observed); }
                    visit_expression(body, observed);
                } else {
                    visit_expression(callee, observed);
                    for argument in arguments { visit_expression(argument, observed); }
                }
            }
            HirExpr::Lambda(_, parameters, _, body) => {
                observed.union_source_params.extend(parameters.iter().filter(|parameter| parameter.name.starts_with("__thaw_union_map_source_") || parameter.name.starts_with("__thaw_union_set_source_")).map(|parameter| parameter.name.clone()));
                observed.literal_slot_params.extend(parameters.iter().filter(|parameter| parameter.name.starts_with("__thaw_map_literal_") && !parameter.name.starts_with("__thaw_map_literal_pair_")).map(|parameter| (parameter.name.clone(), parameter.ty.clone())));
                observed.literal_pair_params.extend(parameters.iter().filter(|parameter| parameter.name.starts_with("__thaw_map_literal_pair_")).map(|parameter| (parameter.name.clone(), parameter.ty.clone())));
                visit_expression(body, observed);
            }
            HirExpr::RecursiveClosure(_, _, body) | HirExpr::TypedClosure(_, body) => visit_expression(body, observed),
            HirExpr::Block(statements) => {
                for statement in statements { visit_statement(statement, observed); }
            }
            HirExpr::TypedIndex(array, index, ty) => {
                observed.indexed_types.push(ty.clone());
                if let HirExpr::Var(name) = array.as_ref() {
                    if name.starts_with("__thaw_map_literal_pair_") {
                        observed.literal_pair_slot_reads.push((name.clone(), ty.clone()));
                    }
                }
                visit_expression(array, observed);
                visit_expression(index, observed);
            }
            HirExpr::UnionValue(value, _, members) => {
                observed.union_members.push(members.clone());
                visit_expression(value, observed);
            }
            HirExpr::Conditional(test, consequent, alternate, _) => {
                visit_expression(test, observed);
                visit_expression(consequent, observed);
                visit_expression(alternate, observed);
            }
            HirExpr::UnionTag(value, _) | HirExpr::UnionInject(value, _, _) => {
                visit_expression(value, observed);
            }
            HirExpr::ArrayLit(values) => {
                for value in values { visit_expression(value, observed); }
            }
            _ => {}
        }
    }
    let mut observed = Observed::default();
    for statement in &main.body {
        visit_statement(statement, &mut observed);
    }
    let object_type = HirType::Object(vec![("id".into(), HirType::F64)]);
    let source_pair_type = HirType::Tuple(vec![object_type.clone(), object_type.clone()]);
    assert!(observed.indexed_types.contains(&source_pair_type), "tuple reads keep the actual source pair layout");
    assert!(observed.indexed_types.iter().filter(|ty| *ty == &object_type).count() >= 2,
        "key and value reads keep their actual native Object layouts");
    let primitive_tuple = HirType::Tuple(vec![HirType::F64, HirType::Str]);
    let object_tuple = HirType::Tuple(vec![object_type.clone(), object_type.clone()]);
    assert!(observed.literal_pair_params.iter().any(|(_, ty)| ty == &primitive_tuple),
        "a primitive Tuple entry keeps its actual source layout");
    assert!(observed.literal_pair_params.iter().any(|(_, ty)| ty == &object_tuple),
        "an Object Tuple entry keeps its actual source layout");
    let primitive_pair_name = observed.literal_pair_params.iter()
        .find(|(_, ty)| ty == &primitive_tuple).unwrap().0.clone();
    assert!(observed.literal_pair_slot_reads.contains(&(primitive_pair_name.clone(), HirType::F64)));
    assert!(observed.literal_pair_slot_reads.contains(&(primitive_pair_name.clone(), HirType::Str)));
    let object_pair_name = observed.literal_pair_params.iter()
        .find(|(_, ty)| ty == &object_tuple).unwrap().0.clone();
    assert_eq!(observed.literal_pair_slot_reads.iter()
        .filter(|(name, ty)| name == &object_pair_name && ty == &object_type).count(), 2,
        "Object Tuple reads use both source slot layouts");
    let union_left_pair = HirType::Tuple(vec![
        HirType::Object(vec![("left".into(), HirType::F64)]),
        HirType::F64,
    ]);
    let union_right_pair = HirType::Tuple(vec![
        HirType::Object(vec![("right".into(), HirType::F64)]),
        HirType::Str,
    ]);
    assert!(observed.indexed_types.contains(&union_left_pair));
    assert!(observed.indexed_types.contains(&union_right_pair));
    assert!(observed.indexed_types.contains(&HirType::Object(vec![("left".into(), HirType::F64)])));
    assert!(observed.indexed_types.contains(&HirType::Str), "Set union branches retain their source element types");
    let map_union_members = vec![
        HirType::Array(Box::new(union_left_pair)),
        HirType::Array(Box::new(union_right_pair)),
    ];
    let set_union_members = vec![
        HirType::Array(Box::new(HirType::Object(vec![("left".into(), HirType::F64)]))),
        HirType::Array(Box::new(HirType::Str)),
    ];
    assert!(observed.union_members.contains(&map_union_members));
    assert!(observed.union_members.contains(&set_union_members));
    assert!(observed.any_set_calls.iter().any(|arguments| {
        arguments.len() == 3
            && matches!(&arguments[1], HirExpr::TypedIndex(_, _, HirType::Json))
            && matches!(&arguments[2], HirExpr::TypedIndex(_, _, HirType::Json))
    }), "constructor insertion uses Json target slots after conversion");
    assert!(observed.any_set_calls.iter().any(|arguments| {
        arguments.len() == 3
            && matches!(&arguments[1], HirExpr::Call(callee, _)
                if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_json_from_consumed_dynamic"))
            && matches!(&arguments[2], HirExpr::Call(callee, _)
                if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_json_from_consumed_dynamic"))
    }), "nonliteral native Object slots use the live projection at their insertion");
    assert!(observed.any_set_calls.iter().any(|arguments| arguments.len() == 3
        && matches!(&arguments[1], HirExpr::TypedIndex(_, _, HirType::Json))
        && matches!(&arguments[2], HirExpr::Lit(HirLit::F64(0.0)))),
        "Set union insertion keeps the Json target separate from its dummy value");
    assert_eq!(observed.evaluated_calls.iter().filter(|name| *name == "makeEntries").count(), 1);
    assert_eq!(observed.evaluated_calls.iter().filter(|name| *name == "makeTuplePair").count(), 1,
        "a Tuple-returning entry factory is evaluated once");
    assert_eq!(observed.evaluated_calls.iter().filter(|name| *name == "makeUnion").count(), 1);
    assert_eq!(observed.evaluated_calls.iter().filter(|name| *name == "makeUnionSet").count(), 1);
    assert_eq!(observed.evaluated_calls.iter().filter(|name| *name == "keyProducer").count(), 1);
    assert_eq!(observed.evaluated_calls.iter().filter(|name| *name == "valueProducer").count(), 1);
    assert_eq!(observed.union_source_params.iter().filter(|name| name.starts_with("__thaw_union_map_source_")).count(), 1);
    assert_eq!(observed.union_source_params.iter().filter(|name| name.starts_with("__thaw_union_set_source_")).count(), 1);
    let key_position = observed.evaluated_calls.iter().position(|name| name == "keyProducer").unwrap();
    let value_position = observed.evaluated_calls.iter().position(|name| name == "valueProducer").unwrap();
    assert!(key_position < value_position, "literal key producer precedes its value producer");
    let object_map = program.functions.iter().find(|function| function.name == "objectMap").unwrap();
    let mut object_map_observed = Observed::default();
    for statement in &object_map.body {
        visit_statement(statement, &mut object_map_observed);
    }
    assert_eq!(object_map_observed.projection_calls, 2, "the selected Object-to-Json slots use live projection");
    assert_eq!(object_map_observed.literal_slot_params.iter().filter(|(_, ty)| *ty == object_type).count(), 2,
        "literal key and value bindings retain their original Object layouts");
    assert!(object_map_observed.any_set_calls.iter().any(|arguments| arguments.len() == 3
        && matches!(&arguments[1], HirExpr::TypedIndex(_, _, HirType::Json))
        && matches!(&arguments[2], HirExpr::TypedIndex(_, _, HirType::Json))));
}

#[test]
fn strong_map_set_json_constructors_keep_shape_and_typed_mismatch_errors() {
    for (source, expected) in [
        (
            "function main(): void { new Map<any, any>([[{ x: 1 }]]); }",
            "Map constructor entries must be [key, value] pairs",
        ),
        (
            "function main(): void { new Map<any, any>([[{ x: 1 }, 1, 2]]); }",
            "Map constructor entries must be [key, value] pairs",
        ),
        (
            "function main(): void { new Map<any, any>([1]); }",
            "Map constructor entries must be a two-slot native Tuple",
        ),
        (
            "function main(): void { new Map<any, any>(1); }",
            "Map constructor entries must be an array of [key, value] pairs",
        ),
        (
            "function main(): void { new Map<number, string>([[{ x: 1 }, 'value']]); }",
            "Map constructor key has type",
        ),
        (
            "function main(): void { new Map<string, number>([['key', 'value']]); }",
            "Map constructor value has type",
        ),
        (
            "function main(entries: [number, number][] | number[][]): void { new Map<any, any>(entries); }",
            "Map constructor union member must contain [key, value] entries",
        ),
        (
            "function main(): void { const entries: [number, number][] = []; new Map<any, any>(...entries); }",
            "does not support spread arguments",
        ),
        (
            "function main(): void { new Set<any>([], []); }",
            "expects zero or one argument",
        ),
        (
            "function main(): void { new Map<any, any>([[[1, 2], {}]]); }",
            "Map constructor key has type",
        ),
        (
            "function main(): void { new WeakSet<number>([1]); }",
            "WeakMap/WeakSet keys must be a reference type",
        ),
        (
            "function main(): void { const pair: [number] = [1]; new Map<any, any>([pair]); }",
            "Map constructor entries must be [key, value] pairs",
        ),
        (
            "function main(): void { const pair: [number, number, number] = [1, 2, 3]; new Map<any, any>([pair]); }",
            "Map constructor entries must be [key, value] pairs",
        ),
        (
            "function main(): void { const pair: number[] = [1, 2]; new Map<any, any>([pair]); }",
            "Map constructor entries must be a two-slot native Tuple",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert!(error.contains(expected), "expected {expected:?}, got {error:?} for {source}");
    }
}

#[test]
fn weak_map_accepts_object_keys_but_rejects_primitive_keys() {
    let program = lower(
        r#"function main(): void {
            const cache: WeakMap<{ x: number }, string> = new WeakMap<{ x: number }, string>();
            const key = { x: 1 };
            cache.set(key, "value");
            console.log(cache.get(key));
        }"#,
    );
    assert!(matches!(
        program.functions[0].body[0],
        HirStmt::Let(_, HirType::WeakMap(_, _), _)
    ));

    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const byString: WeakMap<string, number> = new WeakMap<string, number>();
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("WeakMap/WeakSet keys must be"), "{error}");

    for operation in [
        "console.log(cache.size);",
        "cache.clear();",
        "cache.keys();",
        "cache.forEach((value: string) => console.log(value));",
        "for (const entry of cache) console.log(entry);",
    ] {
        let source = format!(
            "function main(): void {{ const cache: WeakMap<{{ x: number }}, string> = new WeakMap<{{ x: number }}, string>(); {operation} }}"
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        assert!(lower_module(&module).is_err(), "unexpectedly accepted {operation}");
    }
}

#[test]
fn never_calls_terminate_the_enclosing_return_path() {
    let program = lower(
        r#"function fail(message: string): never { throw new Error(message); }
        function value(flag: boolean): string {
            if (flag) return "ok";
            return fail("bad");
        }
        function main(): void { console.log(value(true)); }"#,
    );
    let body = &program.functions[1].body;
    assert!(matches!(body[1], HirStmt::Expr(HirExpr::Call(_, _))));
    assert!(matches!(body[2], HirStmt::Throw(_)));
}

#[test]
fn explicit_this_parameters_are_forwarded_by_function_call() {
    let program = lower(
        r#"function label(this: { prefix: string }, value: number): string {
            return this.prefix + String(value);
        }
        function main(): void {
            const context = { prefix: "item-" };
            console.log(label.call(context, 42));
        }"#,
    );
    assert_eq!(program.functions[0].params[0].name, "__thaw_this");
    let HirStmt::Expr(HirExpr::Call(_, arguments)) = &program.functions[1].body[1] else {
        panic!("expected console call");
    };
    assert!(matches!(arguments[0], HirExpr::Call(_, ref values) if values.len() == 2));

    let bound = lower(
        r#"function label(this: { prefix: string }, value: number): string {
            return this.prefix + String(value);
        }
        function main(): void {
            const bound = label.bind({ prefix: "item-" });
            console.log(bound(42));
        }"#,
    );
    assert!(matches!(
        bound.functions[1].body[0],
        HirStmt::Let(_, HirType::Function(ref params, _), _) if params == &[HirType::F64]
    ));
}

#[test]
fn function_expression_receiver_provenance_survives_contextual_lowering() {
    let program = lower(
        r#"function main(): void {
            const ordinary: (value: number) => number = function(value) { return value; };
            const lexical: (value: number) => number = value => value;
            console.log(ordinary(1), lexical(2));
        }"#,
    );
    let body = &program.functions[0].body;
    assert!(matches!(
        &body[0],
        HirStmt::Let(_, _, HirExpr::NonArrowFunction(_))
    ));
    assert!(matches!(&body[1], HirStmt::Let(_, _, HirExpr::Lambda(..))));
}

#[test]
fn non_arrow_this_is_explicit_at_each_site_and_lexical_captures() {
    let program = lower(r#"function main(): void {
            const ordinary = function(this: { a: number, b: number }, flag: boolean): () => number {
                if (flag) { this.a; } else { this.b; }
                this.a = this.b;
                const consume = (value: any): any => value;
                consume(this);
                const lexical = () => this.a;
                const nested = function(this: { a: number }): number { return this.a; };
                return lexical;
            };
        }"#);
    let debug = format!("{:#?}", program.functions);
    let accesses = debug.lines().collect::<Vec<_>>();
    for property in ["a", "b"] {
        assert!(accesses.windows(2).any(|lines| {
            lines[0].contains("access: Read(") && lines[1].trim() == format!("\"{property}\",")
        }), "missing independent read for {property}: {debug}");
    }
    assert!(accesses.windows(2).any(|lines| {
        lines[0].contains("access: Write(") && lines[1].trim() == "\"a\","
    }), "missing write metadata: {debug}");
    assert!(debug.contains("access: Value"), "missing bare value access: {debug}");
    assert!(debug.match_indices("Lambda(\n").any(|(offset, _)| {
        debug[offset..]
            .split_once("],\n")
            .is_some_and(|(captures, _)| captures.contains("name: \"__thaw_this\""))
    }), "lexical arrow did not capture this: {debug}");
    let ordinary = debug.matches("name: \"__thaw_this\"").count();
    assert!(ordinary >= 3, "expected outer and nested ordinary receiver bindings: {debug}");
    let native = lower("class Native { value: number = 1; read(): number { return this.value; } } function main(): void {}");
    assert!(
        !format!("{:#?}", native.functions).contains("NonArrowThis {"),
        "class-native `this` must stay native"
    );
}

#[test]
fn named_function_assigned_to_local_callback_keeps_native_scalar_return() {
    let program = lower(
        r#"function captureFunction(): () => boolean {
            let read: () => boolean = () => false;
            try {
                throw true;
            } catch (error) {
                read = function readCaught(): boolean { return error as boolean; };
                error = false;
            }
            return read;
        }
        function main(): void { console.log(captureFunction()()); }"#,
    );
    let capture = program
        .functions
        .iter()
        .find(|function| function.name == "captureFunction")
        .unwrap();
    let catch_body = capture.body.iter().find_map(|statement| match statement {
        HirStmt::Try(_, _, catch_body, _) => Some(catch_body),
        _ => None,
    }).expect("expected the catch body with the named callback assignment");
    let HirStmt::Expr(HirExpr::Assign(_, value)) = &catch_body[0] else {
        panic!("expected the callback assignment in the catch body");
    };
    let HirExpr::NonArrowFunction(closure) = value.as_ref() else {
        panic!("expected a non-arrow function expression");
    };
    let HirExpr::Lambda(_, _, ret, _) = closure.as_ref() else {
        panic!("expected the lowered callback body");
    };
    assert_eq!(*ret, HirType::Bool);
}

#[test]
fn arrow_assigned_to_local_callback_keeps_native_scalar_return() {
    let program = lower(
        r#"function captureArrow(): () => boolean {
            let read: () => boolean = () => false;
            try {
                throw true;
            } catch (error) {
                read = (): boolean => error as boolean;
                error = false;
            }
            return read;
        }
        function main(): void { console.log(captureArrow()()); }"#,
    );
    let capture = program
        .functions
        .iter()
        .find(|function| function.name == "captureArrow")
        .unwrap();
    let catch_body = capture
        .body
        .iter()
        .find_map(|statement| match statement {
            HirStmt::Try(_, _, catch_body, _) => Some(catch_body),
            _ => None,
        })
        .expect("expected the catch body with the callback assignment");
    let HirStmt::Expr(HirExpr::Assign(_, value)) = &catch_body[0] else {
        panic!("expected the callback assignment in the catch body");
    };
    let HirExpr::Lambda(_, _, ret, _) = value.as_ref() else {
        panic!("expected the lowered callback body");
    };
    assert_eq!(*ret, HirType::Bool);
}

#[test]
fn named_function_assigned_to_js_function_alias_keeps_boundary_mapping() {
    let program = lower(
        r#"declare function __thaw_typed_tjs_6563686f(values: number[]): number[];
        function main(): void {
            let alias: (values: number[]) => number[] = __thaw_typed_tjs_6563686f;
            alias = function echoValues(values: number[]): number[] { return values; };
            const input: any = JSON.parse('[1]');
            const result: any = alias(input);
            result[0] = 7;
            console.log(input === result, input[0]);
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(
        body.contains("params: [Json], ret: Json"),
        "the imported JS function alias and its named replacement must keep live JSON slots: {body}"
    );
}

#[test]
fn generic_optional_arrow_accepts_a_present_native_argument() {
    let program = lower(
        r#"type OptionalIdentity = <T>(value?: T) => T;
        function main(): void {
            const optionalIdentity: OptionalIdentity = <T>(value?: T): T => value;
            console.log(optionalIdentity(41));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn generic_optional_arrow_keeps_omitted_and_undefined_capable_arguments_optional() {
    let program = lower(
        r#"type OptionalIdentity = <T>(value?: T) => T | undefined;
        function main(): void {
            const identity: OptionalIdentity = <T>(value?: T): T | undefined => value;
            console.log(identity(41));
            console.log(identity<number>());
            const maybe: number | undefined = undefined;
            console.log(identity(maybe));
            const later = identity.bind(null);
            console.log(later<number>());
            const destructured: OptionalIdentity = <T>(value?: T): T | undefined => {
                [value] = [undefined];
                return value;
            };
            console.log(destructured(41));
            const iterated: OptionalIdentity = <T>(value?: T): T | undefined => {
                const values: (number | undefined)[] = [undefined];
                for (value of values) {}
                return value;
            };
            console.log(iterated(41));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn generic_optional_bound_arrow_specializes_explicit_type_arguments() {
    let program = lower(
        r#"type OptionalIdentity = <T>(value?: T) => T | undefined;
        function main(): void {
            const identity: OptionalIdentity = <T>(value?: T): T | undefined => value;
            const later = identity.bind(null);
            console.log(later(41));
            console.log(later<number>(41));
            console.log(later<number>());
        }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("Optional(F64)"), "omitted optional parameter/return should specialize to Optional(F64): {body}");
    assert!(body.contains("OptionalNone(F64)"), "omitted bound argument should use the optional ABI slot: {body}");
    assert!(!body.contains("Var(\"later\")"), "specialized calls must not retain the generic template: {body}");
}

#[test]
fn generic_optional_bound_arrow_requires_inference_for_omitted_generic_argument() {
    let module = thaw_parser::parse_typescript(
        r#"type OptionalIdentity = <T>(value?: T) => T | undefined;
        function main(): void {
            const identity: OptionalIdentity = <T>(value?: T): T | undefined => value;
            const later = identity.bind(null);
            later();
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("cannot infer generic type parameter `T`"), "unexpected error: {error}");
}

#[test]
fn non_generic_optional_arrow_bind_keeps_omittable_parameter() {
    let program = lower(
        r#"function main(): void {
            const plain = (value?: number): number | undefined => value;
            const later = plain.bind(null);
            console.log(later());
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn non_generic_optional_arrow_bind_shifts_mask_and_keeps_rest_shape() {
    let program = lower(
        r#"function main(): void {
            const optional = (value?: number): number | undefined => value;
            const noBound = optional.bind(null);
            const prefix = (first: number, later?: string): string | undefined => later;
            const shifted = prefix.bind(null, 1);
            const boundOptional = prefix.bind(null, 1, "fixed");
            const optionalRest = (first?: number, ...rest: number[]): number => rest.length;
            const packed = optionalRest.bind(null);
        }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let callable = |name: &str| {
        main.body.iter().find_map(|statement| match statement {
            HirStmt::Let(found, HirType::CallableFunction(params, optional, rest, _), _)
                if found == name => Some((params, optional, rest)),
            _ => None,
        }).unwrap_or_else(|| panic!("bound callable `{name}` missing from HIR: {:#?}", main.body))
    };

    let (params, mask, rest) = callable("noBound");
    assert_eq!(params, &[HirType::Optional(Box::new(HirType::F64))]);
    assert!(mask.contains(0));
    assert!(rest.is_none());

    let (params, mask, rest) = callable("shifted");
    assert_eq!(params, &[HirType::Optional(Box::new(HirType::Str))]);
    assert!(mask.contains(0), "original optional bit 1 must shift to bound bit 0");
    assert!(rest.is_none());

    let (params, mask, rest) = callable("boundOptional");
    assert!(params.is_empty(), "binding the optional slot leaves no fixed parameters");
    assert!(mask.is_empty());
    assert!(rest.is_none());

    let (params, mask, rest) = callable("packed");
    assert_eq!(params, &[HirType::Optional(Box::new(HirType::F64))]);
    assert!(mask.contains(0));
    assert_eq!(rest.as_deref(), Some(&HirType::F64));
}

#[test]
fn generator_expressions_keep_optional_and_rest_callable_shape() {
    let program = lower(
        r#"function main(): void {
            const optional = function* (value?: number): Generator<number | undefined> { yield value; };
            const bound = optional.bind(null);
            const rest = function* (...values: number[]): Generator<number> { yield values.length; };
            const packed = rest.bind(null);
            const contextual: (value?: number) => Generator<number> = function* (value: number = 7): Generator<number> { yield value; };
            const receiver = function* (this: { base: number }, value?: number): Generator<number> { yield this.base + (value ?? 0); };
        }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let callable = |name: &str| {
        main.body.iter().find_map(|statement| match statement {
            HirStmt::Let(found, HirType::CallableFunction(params, optional, rest, _), _)
                if found == name => Some((params, optional, rest)),
            _ => None,
        }).unwrap_or_else(|| panic!("callable `{name}` missing from HIR: {:#?}", main.body))
    };
    let (params, mask, rest) = callable("bound");
    assert_eq!(params, &[HirType::Optional(Box::new(HirType::F64))]);
    assert!(mask.contains(0));
    assert!(rest.is_none());
    let (params, mask, rest) = callable("packed");
    assert!(params.is_empty());
    assert!(mask.is_empty());
    assert_eq!(rest.as_deref(), Some(&HirType::F64));
    let receiver = main.body.iter().find_map(|statement| match statement {
        HirStmt::Let(name, HirType::FunctionWithThis(_, ty), init) if name == "receiver" => {
            Some((ty.as_ref(), init))
        }
        _ => None,
    }).unwrap();
    let HirType::CallableFunction(params, mask, rest, _) = receiver.0 else {
        panic!("explicit receiver lost callable metadata: {:?}", receiver.0)
    };
    assert_eq!(params, &[HirType::Optional(Box::new(HirType::F64))]);
    assert!(mask.contains(0));
    assert!(rest.is_none());
    let HirExpr::NonArrowFunction(closure) = receiver.1 else {
        panic!("explicit receiver lost its non-arrow closure: {:?}", receiver.1)
    };
    let HirExpr::TypedClosure(_, closure) = closure.as_ref() else {
        panic!("explicit receiver lost its callable wrapper: {closure:?}")
    };
    let HirExpr::Lambda(_, physical_params, _, _) = closure.as_ref() else {
        panic!("explicit receiver lost its closure lambda: {closure:?}")
    };
    assert_eq!(physical_params.first().map(|param| param.name.as_str()), Some("__thaw_this"));
}

#[test]
fn non_generic_optional_arrow_direct_call_keeps_omittable_parameter() {
    let program = lower(
        r#"function main(): void {
            const plain = (value?: number): number | undefined => value;
            console.log(plain());
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn unannotated_optional_local_callables_keep_their_callable_shape() {
    let program = lower(
        r#"function main(): void {
            const arrow = (value?: number) => value;
            const expression = function (value?: number) { return value; };
        }"#,
    );
    let body = format!("{:?}", program.functions.iter().find(|f| f.name == "main").unwrap().body);
    assert_eq!(body.matches("CallableFunction([Optional(F64)], Inline(1), None").count(), 4, "both optional local callables must retain bit zero: {body}");
}

#[test]
fn required_undefined_capable_local_parameter_stays_required() {
    let program = lower(
        r#"function main(): void {
            const required = (value: number | undefined) => value;
        }"#,
    );
    let body = format!("{:?}", program.functions.iter().find(|f| f.name == "main").unwrap().body);
    assert!(!body.contains("CallableFunction([Optional(F64)], Inline(1)"), "required parameter was made omittable: {body}");
}

#[test]
fn required_undefined_capable_parameter_stays_required_when_called_or_bound() {
    for source in [
        r#"function main(): void {
            const required = (value: number | undefined) => value;
            required();
        }"#,
        r#"function main(): void {
            const required = (value: number | undefined) => value;
            const bound = required.bind(null);
            bound();
        }"#,
        r#"function main(): void {
            const required = (value: number) => value;
            required();
        }"#,
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        assert!(lower_module(&module).is_err(), "omitted required argument was accepted: {source}");
    }
}

#[test]
fn required_undefined_generator_parameter_stays_required_when_called_or_bound() {
    for source in [
        r#"function main(): void { const required = function* (value: number | undefined): Generator<number | undefined> { yield value; }; required(); }"#,
        r#"function main(): void { const required = function* (value: number | undefined): Generator<number | undefined> { yield value; }; const bound = required.bind(null); bound(); }"#,
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        assert!(lower_module(&module).is_err(), "omitted required generator argument was accepted: {source}");
    }
}

#[test]
fn required_callback_context_keeps_defaulted_arrow_parameter_required() {
    lower(
        r#"function invoke(cb: (value: number) => number): number { return cb(9); }
        function main(): void {
            console.log(invoke((value: number = 5): number => value));
        }"#,
    );
}

#[test]
fn required_callback_context_rejects_incompatible_defaulted_parameter() {
    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const invalid: (value: number) => number = (value: string = "x"): number => 1;
        }"#,
    )
    .unwrap();
    assert!(lower_module(&module).is_err());
}

#[test]
fn local_default_callable_can_be_called_and_bound_without_its_argument() {
    lower(
        r#"function main(): void {
            const f = (value: number = 5): number => value;
            console.log(f());
            const g = f.bind(null);
            console.log(g());
        }"#,
    );
}

#[test]
fn optional_function_expression_with_this_keeps_receiver_type() {
    let program = lower(
        r#"function main(): void {
            const f = function(this: { value: number }, arg?: number): number {
                return arg === undefined ? this.value : arg;
            };
            const g = f.bind({ value: 7 });
            console.log(g());
            console.log(g(3));
        }"#,
    );
    let body = format!("{:?}", program.functions.iter().find(|f| f.name == "main").unwrap().body);
    assert!(body.contains("FunctionWithThis"), "function-expression receiver metadata was lost: {body}");
    assert!(body.contains("CallableFunction([Optional(F64)], Inline(1)"), "optional argument metadata was lost: {body}");
}

#[test]
fn non_generic_bound_arrow_rejects_explicit_type_arguments() {
    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const plain = (value?: number): number | undefined => value;
            const later = plain.bind(null);
            later<number>(41);
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert!(error.contains("non-generic function `later`"), "unexpected error: {error}");
}

#[test]
fn generic_arrow_bind_does_not_emit_an_unresolved_runtime_template_reference() {
    let program = lower(
        r#"function main(): void {
            const identity = <T>(value: T): T => value;
            const bound = identity.bind(null);
            console.log(bound(42));
        }"#,
    );
    let main = program
        .functions
        .iter()
        .find(|function| function.name == "main")
        .unwrap();
    let body = format!("{:?}", main.body);
    assert!(!body.contains("__thaw_call_selected_dynamic_method"), "{body}");
    assert!(!body.contains("Var(\"identity\")"), "{body}");
}

#[test]
fn generic_arrow_bind_rejects_unresolved_value_escapes() {
    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const identity = <T>(value: T): T => value;
            const bound = identity.bind(null);
            console.log(bound);
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert_eq!(
        error,
        "generic bound function `bound` needs a call-site specialization before it can be used as a value"
    );
}

#[test]
fn generic_arrow_bind_rejects_unresolved_member_calls() {
    for member_use in ["bound.foo();", "bound.call(null, 1);"] {
        let source = format!(
            r#"function main(): void {{
                const identity = <T>(value: T): T => value;
                const bound = identity.bind(null);
                {member_use}
            }}"#
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert_eq!(
            error,
            "generic bound function `bound` needs a call-site specialization before it can be used as a value"
        );
    }
}

#[test]
fn generic_arrow_bind_rejects_mutable_binding() {
    for kind in ["let", "var"] {
        let source = format!(
            r#"function main(): void {{
                const identity = <T>(value: T): T => value;
                {kind} bound = identity.bind(null);
            }}"#
        );
        let module = thaw_parser::parse_typescript(&source).unwrap();
        let error = lower_module(&module).unwrap_err();
        assert_eq!(
            error,
            "generic bound function templates currently require an immutable binding"
        );
    }
}

#[test]
fn generic_arrow_bind_rejects_assignment_to_template() {
    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const identity = <T>(value: T): T => value;
            const bound = identity.bind(null);
            bound = identity;
        }"#,
    )
    .unwrap();
    let error = lower_module(&module).unwrap_err();
    assert_eq!(error, "cannot assign to constant `bound`");
}

#[test]
fn generic_arrow_bind_captures_tuple_spread_before_later_argument_mutation() {
    let program = lower(
        r#"function main(): void {
            const tuple: [number, number] = [1, 2];
            const mutable: any = tuple;
            const first = <A, B, C>(a: A, b: B, c: C): A => a;
            const bound = first.bind(null, ...tuple, (mutable[0] = 3));
        }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    let spread_read = body.find("TypedIndex(Var(\"__thaw_native_spread_").unwrap();
    let mutation = body.find("JsonIndexSet(").unwrap();
    assert!(spread_read < mutation, "tuple spread element is read after a later bind argument mutates it: {body}");
}

#[test]
fn recursive_generic_function_expression_keeps_an_omitted_optional_argument() {
    let program = lower(
        r#"function main(): void {
            const recurse = function recurse<T>(seed: T, value?: T): T | undefined {
                if (value === undefined) return recurse(seed, 1);
                return value;
            };
            console.log(recurse(0));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn recursive_generic_function_expression_keeps_optional_after_a_supplied_first_call() {
    let program = lower(
        r#"function main(): void {
            const recurse = function recurse<T>(seed: T, value?: T): T | undefined {
                if (value === undefined) return value;
                return recurse(seed);
            };
            console.log(recurse(0, 1));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn recursive_generic_function_expression_accepts_explicit_undefined_recursion() {
    let program = lower(
        r#"function main(): void {
            const recurse = function recurse<T>(seed: T, value?: T): T | undefined {
                if (value === undefined) return value;
                return recurse(seed, undefined);
            };
            console.log(recurse(0, 1));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn recursive_generic_optional_rest_function_keeps_only_fixed_self_parameters() {
    let program = lower(
        r#"function main(): void {
            const recurse = function recurse<T>(seed: T, value?: T, ...rest: T[]): T | undefined {
                if (value === undefined) return seed;
                return recurse(seed);
            };
            console.log(recurse(0));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn expected_generic_function_expression_keeps_recursive_optional_self_signature() {
    let program = lower(
        r#"type Recur = <T>(value?: T) => T | undefined;
        function main(): void {
            const recurse: Recur = function recurse<T>(value?: T): T | undefined {
                if (value === undefined) return value;
                return recurse(undefined);
            };
            console.log(recurse(1));
        }"#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn generic_declaration_optional_before_rest_accepts_omission() {
    let program = lower(
        r#"function collect<T>(seed: T, value?: T, ...rest: T[]): T | undefined {
                return value === undefined ? seed : value;
            }
            function main(): void {
                console.log(collect<number>(1));
                console.log(collect(1, 2, 3, 4));
            }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("collect__thaw_f64__optional_f64__array_f64"), "{body}");
    assert!(body.contains("OptionalNone(F64)"), "missing fixed optional ABI slot: {body}");
    assert!(body.contains("ArrayLit([])"), "missing packed rest ABI slot: {body}");
}

#[test]
fn generic_function_declaration_optional_specializations_match_definitions() {
    let program = lower(
        r#"function recurse<T>(seed: T, value?: T): T | undefined {
                if (value === undefined) return value;
                return recurse(seed);
            }
            function main(): void {
                console.log(recurse<number>(0));
                console.log(recurse(0, 1));
            }"#,
    );
    let declaration = program.functions.iter()
        .filter(|function| function.name.starts_with("recurse__thaw_"))
        .collect::<Vec<_>>();
    assert!(!declaration.is_empty(), "expected a specialized recurse declaration");
    assert!(declaration.iter().all(|function| {
        function.params.get(1).is_some_and(|parameter| {
            parameter.ty == HirType::Optional(Box::new(HirType::F64))
        })
    }), "optional generic parameter must remain undefined-capable in each specialization: {declaration:?}");
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    for function in declaration {
        assert!(body.contains(&format!("Var(\"{}\")", function.name)),
            "call sites should reference a declared specialization: {} in {body}", function.name);
    }
}

#[test]
fn generic_function_declaration_nonrecursive_optional_specializations_match_definitions() {
    let program = lower(
        r#"function identity<T>(value?: T): T | undefined { return value; }
            function main(): void {
                console.log(identity<number>());
                console.log(identity(1));
            }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    for function in program.functions.iter().filter(|function| function.name.starts_with("identity__thaw_")) {
        assert_eq!(function.params[0].ty, HirType::Optional(Box::new(HirType::F64)));
        assert!(body.contains(&format!("Var(\"{}\")", function.name)),
            "call sites should reference a declared specialization: {} in {body}", function.name);
    }
}

#[test]
fn generic_function_declaration_preserves_direct_specialization_names() {
    let program = lower(
        r#"function identity<T>(value: T): T { return value; }
            function main(): void {
                console.log(identity(1));
                console.log(identity("x"));
            }"#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("identity__thaw_f64"), "{body}");
    assert!(body.contains("identity__thaw_str"), "{body}");
}

#[test]
fn generic_function_declaration_still_rejects_omitted_required_arguments() {
    let module = thaw_parser::parse_typescript(
        "function identity<T>(value: T): T { return value; } function main(): void { identity<number>(); }",
    ).unwrap();
    assert!(lower_module(&module).is_err());
}

#[test]
fn generic_function_expression_keeps_receiver_provenance_after_specialization() {
    let program = lower(
        r#"function main(): void {
            const identity = function<T>(value: T): T { return value; };
            console.log(identity(7));
        }"#,
    );
    assert!(format!("{:?}", program.functions[0].body).contains("NonArrowFunction"));
}

#[test]
fn merges_compatible_interface_declarations() {
    lower(
        r#"interface User { name: string }
        interface User { age: number }
        function main(): void {
            const user: User = { name: "A", age: 1 };
            console.log(user.name, user.age);
        }"#,
    );
}

#[test]
fn accepts_undefined_for_an_optional_callable_annotation() {
    lower(
        r#"type Handler = ((value: number) => number) | undefined;
        function main(): void {
            let handler: Handler = undefined;
            console.log(handler?.(20) ?? 42);
        }"#,
    );
}

#[test]
fn rewritten_external_type_name_resolves_to_jsvalue_bare_and_generic() {
    // The module graph renames an imported external class/interface used
    // in type position to a `__thaw_`-prefixed rewrite symbol. That name
    // has no thaw-modelled type; resolving it (with or without type
    // arguments -- `Context` vs `Context<Env, Params>`) must degrade to
    // `JsValue`, not fail the build. A `JsValue` parameter admits a
    // dynamic member call; a failed resolution would abort lowering.
    lower(
        r#"
        function bare(value: __thaw_typed_tjs_abc123): string {
            return value.text("hi");
        }
        function generic(value: __thaw_type_pkg_Ctx<number, string>): string {
            return value.text("bye");
        }
        function main(): void {
            console.log(bare(getDynamicValue("x")), generic(getDynamicValue("y")));
        }
        "#,
    );
}

#[test]
fn buffer_is_a_distinct_type_that_erases_to_a_number_array() {
    // `Buffer` / `Uint8Array` -> `HirType::Bytes` during lowering
    // (type-checks and would dispatch differently), but the erase pass
    // collapses it to `Array(F64)` before the program leaves lowering,
    // so codegen -- and this assertion -- never see `Bytes`.
    let program = lower(
        r#"
        declare function raw(): Buffer;
        function takesArray(a: number[]): number { return a.length; }
        function nested(): void {
            const pair: Uint8Array[] = [raw(), raw()];
            const opt: Uint8Array | undefined = raw();
        }
        function main(): void {
            const b: Uint8Array = raw();
            let sum = 0;
            for (const byte of b) { sum = sum + byte; }
            const asArray: number[] = b;
            const backToBuf: Buffer = asArray;
            console.log(b.length, b[0], sum, takesArray(b), backToBuf.length);
        }
        "#,
    );
    assert!(
        !format!("{program:?}").contains("Bytes"),
        "a `Bytes` marker survived the erase pass into the lowered program"
    );
}

#[test]
fn array_of_buffers_keeps_byte_dispatch() {
    let program = lower(
        r#"
        declare function raw(): Buffer;
        function main(): void {
            const a = raw(); const b = raw();
            const pair = [a, b];
            console.log(pair[1].readUInt8(0), Buffer.isBuffer(pair[0]), pair[0].toString("hex"));
        }
        "#,
    );
    assert!(!format!("{program:?}").contains("Bytes"));
}

#[test]
fn object_literal_buffer_field_keeps_byte_dispatch() {
    let program = lower(
        r#"
        declare function raw(): Buffer;
        function main(): void { const o = { b: raw(), n: 1 }; console.log(o.b.readUInt8(0), Buffer.isBuffer(o.b)); }
        "#,
    );
    assert!(!format!("{program:?}").contains("Bytes"));
}

#[test]
fn buffer_array_is_layout_compatible_with_number_arrays_both_ways() {
    let program = lower(
        r#"
        declare function raw(): Buffer;
        function take(xs: number[][]): number { return xs.length; }
        function takeBuf(xs: Buffer[]): number { return xs.length; }
        function main(): void {
            const pair = [raw(), raw()];
            const nums: number[][] = pair;
            const bufs: Buffer[] = nums;
            const mixed = [raw(), [1, 2]];
            console.log(take(pair), takeBuf(nums), bufs.length, mixed.length);
        }
        "#,
    );
    assert!(!format!("{program:?}").contains("Bytes"));
}

#[test]
fn unannotated_buffer_binding_still_dispatches_byte_specific_methods() {
    // Storing a `let`/`const` binding's *declared* type from the erasing
    // `infer_expr_type` (instead of `infer_expr_type_inner`) used to
    // permanently downgrade an unannotated `Bytes` value to `Array(F64)`
    // in `scope` the moment it was bound -- `.length`/spread/indexing
    // still worked (they're written for `Array` either way), but a
    // byte-specific method (`bytes_methods.rs`) or `Buffer.isBuffer`
    // (`static_builtins.rs`) misdispatched or hard-errored, since both
    // read the receiver's type back out of `scope`. This would fail to
    // even lower (`` `.readUInt8()` is only supported on a Buffer /
    // Uint8Array ``) without the fix.
    let program = lower(
        r#"
        declare function raw(): Buffer;
        function main(): void {
            const b = raw();
            console.log(Buffer.isBuffer(b), b.readUInt8(0));
        }
        "#,
    );
    assert!(
        !format!("{program:?}").contains("Bytes"),
        "a `Bytes` marker survived the erase pass into the lowered program"
    );
}

#[test]
fn direct_and_bound_buffer_to_string_keep_byte_dispatch() {
    let program = lower(
        r#"
        declare function __thaw_typed_tjs_627566666572(): Buffer;
        function main(): void {
            const direct = __thaw_typed_tjs_627566666572().toString();
            const buffer: Buffer = __thaw_typed_tjs_627566666572();
            const bound = buffer.toString();
            const numbers = [72, 105].toString();
            console.log(direct, bound, numbers);
        }
        "#,
    );
    let body = format!("{program:?}");
    assert_eq!(
        body.matches("__thaw_bytes_to_string").count(),
        1,
        "a direct Buffer result should select byte decoding: {body}"
    );
    assert!(
        body.contains("__thaw_call_selected_dynamic_method"),
        "a bound Json Buffer should keep its live method dispatch: {body}"
    );
    assert!(
        body.contains("__thaw_number_array_to_string"),
        "a number array's toString should keep its native comma-join path: {body}"
    );
}

#[test]
fn function_expression_this_is_hidden_from_public_signature() {
    let program = lower(
        r#"function main(): void {
            const add: (delta: number) => number = function(this: Json, delta: number): number {
                return Number(this["base"]) + delta;
            };
            const holder: Json = { base: 7 };
            console.log(add.call(holder, 3));
        }"#,
    );
    let HirStmt::Let(_, HirType::Function(visible, _), HirExpr::NonArrowFunction(closure)) =
        &program.functions[0].body[0] else { panic!("expected typed non-arrow function expression"); };
    assert_eq!(visible, &[HirType::F64]);
    let HirExpr::Lambda(_, params, _, _) = closure.as_ref() else { panic!("expected lambda body"); };
    assert_eq!(params[0].name, "__thaw_this");
    assert_eq!(params[0].ty, HirType::NonArrowReceiver(Box::new(HirType::Json)));
    assert_eq!(params.len(), 2);
}

#[test]
fn unused_function_expression_this_keeps_visible_arity() {
    let program = lower(
        r#"function main(): void {
            const add = function(delta: number): number { return delta + 1; };
            console.log(add(2));
        }"#,
    );
    let HirStmt::Let(_, _, HirExpr::NonArrowFunction(closure)) = &program.functions[0].body[0]
        else { panic!("expected non-arrow function expression"); };
    let HirExpr::Lambda(_, params, _, _) = closure.as_ref() else { panic!("expected lambda body"); };
    assert_eq!(params.len(), 1);
}

#[test]
fn generic_non_arrow_this_annotation_is_retained_until_specialization() {
    lower(r#"function main(): void {
        const choose = function<T>(this: T, value: T): T { return this; };
        const alias = choose;
        console.log(alias.call(7, 7));
        console.log(alias.apply(8, [8] as [number]));
        const bound = alias.bind(9);
        console.log(bound(9));
    }"#);
}

#[test]
fn generic_non_arrow_this_scope_and_empty_operations_lower() {
    lower(r#"function main(): void {
        const choose = function<T>(this: T): T { return this; };
        {
            const choose = function<T>(this: T, value: T): T { return value; };
            console.log(choose.call(3, 4));
        }
        console.log(choose.call(5));
        console.log(typeof choose.call());
        console.log(typeof choose.apply());
        console.log(typeof choose.bind()());
        console.log(choose.apply(6));
        console.log(choose.apply(7, null));
        console.log(choose.apply(8, undefined));
        let effects = 0;
        function missing(): null { effects++; return null; }
        console.log(choose.apply(9, missing()));
        console.log(effects);
        const order: string[] = [];
        function receiver(): number { order.push("receiver"); return 10; }
        function tuple(): [] { order.push("tuple"); return []; }
        function extra(): number { order.push("extra"); return 1; }
        function absent(): null { order.push("null"); return null; }
        console.log(choose.apply(receiver(), tuple(), extra()));
        console.log(order.join(","));
        order.length = 0;
        console.log(choose.apply(receiver(), absent(), extra()));
        console.log(order.join(","));
    }"#);
}

#[test]
fn generic_non_arrow_optional_this_operations_lower() {
    lower(r#"function main(): void {
        const choose = function<T>(this: T, value?: T): T { return this; };
        console.log(choose.call(7));
        console.log(choose.apply(8, null));
        console.log(choose.apply(9, undefined));
        const bound = choose.bind(10);
        console.log(bound());
        console.log(bound(10));
    }"#);
}

#[test]
fn generic_non_arrow_rest_this_operations_lower() {
    lower(r#"function main(): void {
        const count = function<T>(this: T, ...values: T[]): number {
            return values.length;
        };
        console.log(count.call(7, 7, 7));
        console.log(count.apply(8, [8, 8] as [number, number]));
        const bound = count.bind(9);
        console.log(bound(9, 9));
        const partial = count.bind(10, 10);
        console.log(partial(10));
    }"#);
}

#[test]
fn callable_apply_without_tuple_uses_empty_arguments() {
    lower(r#"function main(): void {
        const zero = (): number => 7;
        const optional = (value?: number): number | undefined => value;
        const defaulted = (value: number = 7): number => value;
        const rest = (...values: number[]): number => values.length;
        const bound = optional.bind(null);
        console.log(zero.apply(null), optional.apply(null), defaulted.apply(null), rest.apply(null), bound.apply(null));
    }"#);
}

#[test]
fn omitted_apply_tuple_still_checks_required_arguments_and_shape() {
    for source in [
        r#"function main(): void { const f = (value: number): number => value; f.apply(null); }"#,
        r#"function main(): void { const f = (value: number | undefined): number => value ?? 0; f.apply(null); }"#,
        r#"function main(): void { const f = (first: number, ...rest: number[]): number => first; f.apply(null); }"#,
        r#"declare function f(this: number): number; function main(): void { f.apply("bad"); }"#,
        r#"function main(): void { const f = (): number => 1; f.apply(...[null]); }"#,
        r#"function main(): void { const f = (): number => 1; f.apply(null, [], []); }"#,
        r#"function main(): void { const f = (): number => 1; f.apply(); }"#,
    ] {
        let module = thaw_parser::parse_typescript(source).unwrap();
        assert!(lower_module(&module).is_err(), "accepted invalid source: {source}");
    }
}

#[test]
fn generic_non_arrow_apply_runtime_nullish_tuple_preserves_order() {
    lower(r#"function main(): void {
        const order: string[] = [];
        const choose = function<T>(this: T, value?: T): T {
            order.push("body");
            return this;
        };
        function receiver(): number { order.push("receiver"); return 7; }
        function maybe(mode: number): [number] | null | undefined {
            order.push("tuple");
            if (mode === 0) return null;
            if (mode === 1) return undefined;
            return [7] as [number];
        }
        function extra(): number { order.push("extra"); return 0; }
        function spreadExtra(): [number, number] { order.push("spread"); return [1, 2]; }
        console.log(choose.apply(receiver(), maybe(0), extra()));
        console.log(choose.apply(receiver(), maybe(1), extra()));
        console.log(choose.apply(receiver(), maybe(2), extra()));
        console.log(choose.apply(receiver(), maybe(0), ...spreadExtra()));
        console.log(order.join(","));
    }"#);
}

#[test]
fn non_arrow_receiver_nullability_and_disjoint_union_lower() {
    lower(r#"function main(): void {
        const optional = function(this: number | undefined): string { return typeof this; };
        const nullable = function(this: number | null): string { return typeof this; };
        const nullish = function(this: number | null | undefined): string { return typeof this; };
        const choice = function(this: number | string): string { return typeof this; };
        const jsonOptional = function(this: Json | undefined): string { return typeof this; };
        console.log(optional(), optional.call(5), optional.call(undefined));
        console.log(nullable.call(null), nullable.call(6));
        console.log(nullish(), nullish.call(null), nullish.call(7));
        console.log(choice.call(8), choice.call("x"));
        console.log(jsonOptional(), jsonOptional.call({ value: 1 } as Json));
    }"#);
}
#[test]
fn non_arrow_string_literal_union_receiver_lowers() {
    lower(r#"type Choice<T> = "open" | T;
    type Plain = "open" | "closed";
    function main(): void {
        const exact = function(this: "open" | "closed"): string { return typeof this; };
        console.log(exact.call("open"), exact.call("closed"));
        const wide = function(this: string | "open"): string { return typeof this; };
        console.log(wide.call("other"));
        const json = function(this: Json | "open"): string { return typeof this; };
        console.log(json.call("other"));
        const genericAlias = function(this: Choice<"closed">): string { return typeof this; };
        console.log(genericAlias.call("open"), genericAlias.call("closed"));
        const nestedAlias = function(this: Choice<Choice<"closed">>): string { return typeof this; };
        console.log(nestedAlias.call("open"), nestedAlias.call("closed"));
        const plainAlias = function(this: Plain): string { return typeof this; };
        console.log(plainAlias.call("open"), plainAlias.call("closed"));
    }"#);

    let circular = thaw_parser::parse_typescript(r#"
        type Cycle = "open" | Cycle;
        function main(): void {
            const bad = function(this: Cycle): string { return typeof this; };
            console.log(bad.call("open"));
        }
    "#).unwrap();
    let error = lower_module(&circular).unwrap_err();
    assert!(error.contains("cycle"), "unexpected error: {error}");

    let generic_cycle = thaw_parser::parse_typescript(r#"
        type Loop<T> = "open" | Loop<T>;
        function main(): void {
            const bad = function(this: Loop<"closed">): string { return typeof this; };
            console.log(bad.call("open"));
        }
    "#).unwrap();
    let error = lower_module(&generic_cycle).unwrap_err();
    assert!(error.contains("receiver type alias `Loop` is (indirectly) self-referential"),
        "unexpected error: {error}");

    let default_cycle = thaw_parser::parse_typescript(r#"
        type DefaultLoop<T = DefaultLoop> = "open" | T;
        function main(): void {
            const bad = function(this: DefaultLoop): string { return typeof this; };
            console.log(bad.call("open"));
        }
    "#).unwrap();
    let error = lower_module(&default_cycle).unwrap_err();
    assert!(error.contains("receiver type alias `DefaultLoop` is (indirectly) self-referential"),
        "unexpected error: {error}");
}

#[test]
fn non_arrow_nested_receiver_wrappers_lower_to_leaf_abi() {
    lower(r#"type Maybe<T> = T | undefined;
        class Carrier { value: number; constructor(value: number) { this.value = value; } }
        function main(): void {
            const branch = function(this: Maybe<number> | string): string { return typeof this; };
            console.log(branch(), branch.call(3), branch.call("x"));
            const overlap = function(this: (number | undefined) | number): string { return typeof this; };
            console.log(overlap(), overlap.call(5));
            const nullish = function(this: (number | null) | undefined): string { return typeof this; };
            console.log(nullish(), nullish.call(null), nullish.call(6));
            const native = function(this: (Carrier | undefined) | string): string { return typeof this; };
            console.log(native(), native.call(new Carrier(1)), native.call("x"));
        }"#);
}

#[test]
fn byte_method_receiver_binding_precedes_normal_and_spread_arguments() {
    for operation in [
        "receiver().readUInt16LE(offset())",
        "receiver().writeUInt16LE(value(), offset())",
        "receiver().readUIntLE(offset(), width())",
        "receiver().writeUIntLE(value(), offset(), width())",
        "receiver().readBigUInt64LE(offset())",
        "receiver().writeBigUInt64LE(big(), offset())",
        "receiver().copy(target(), offset())",
        "receiver().set(target(), offset())",
        "receiver().indexOf(text(), offset())",
        "receiver().setFromHex(text())",
        "receiver().setFromBase64(text())",
        "receiver().writeUInt16LE(...[value(), offset()])",
        "receiver().set(...[target(), offset()])",
    ] {
        let program = lower(&format!(
            r#"
            declare function receiver(): Buffer;
            declare function target(): Buffer;
            declare function value(): number;
            declare function offset(): number;
            declare function width(): number;
            declare function big(): bigint;
            declare function text(): string;
            function main(): void {{ {operation}; }}
            "#,
        ));
        let main = program.functions.iter().find(|function| function.name == "main").unwrap();
        let body = format!("{:?}", main.body);
        let receiver_at = body.find("__thaw_bytes_receiver_").expect("missing byte receiver binding");
        let argument_at = body.find("__thaw_native_arg_").expect("missing argument binding");
        assert!(receiver_at < argument_at, "{operation}: receiver must evaluate before arguments: {body}");
    }
}

#[test]
fn throwing_byte_receiver_is_bound_before_side_effecting_spread_arguments() {
    let program = lower(
        r#"
        declare function sideEffect(): number;
        function throwingReceiver(): Buffer { throw new Error("receiver"); }
        function main(): void {
            throwingReceiver().writeUInt16LE(...[sideEffect(), sideEffect()]);
        }
        "#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    let receiver_at = body.find("__thaw_bytes_receiver_").unwrap();
    let argument_at = body.find("__thaw_native_arg_").unwrap();
    assert!(receiver_at < argument_at, "a throwing receiver must prevent argument evaluation: {body}");
}

#[test]
fn optional_call_preserves_nullable_and_nullish_result_tags() {
    lower(r#"
        type Maybe = (() => number | null) | undefined;
        type Both = (() => number | null | undefined) | undefined;
        function main(): void {
            let f: Maybe = undefined;
            let g: Both = undefined;
            const a: number | null | undefined = f?.();
            const b: number | null | undefined = g?.();
            let o: { method: () => number | null } | undefined = undefined;
            const c: number | null | undefined = o?.method();
            console.log(a, b, c);
        }
    "#);
}

#[test]
fn resolves_keyof_alias_target_before_its_owner_alias() {
    let module = thaw_parser::parse_typescript(
        "type I = { a: number }; type Keys = keyof I; function main(): void { const key: Keys = 'a'; console.log(key); }",
    )
    .unwrap();
    let mut aliases = HashMap::new();
    for item in &module.body {
        if let ModuleItem::Stmt(Stmt::Decl(Decl::TsTypeAlias(alias))) = item {
            aliases.insert(alias.id.sym.to_string(), alias.as_ref());
        }
    }
    let mut resolved = HashMap::new();
    assert_eq!(
        resolve_named_type(
            "Keys",
            &HashMap::new(),
            &aliases,
            &GenericInterfaces::new(),
            &mut resolved,
            &mut Vec::new(),
        )
        .unwrap(),
        HirType::Str,
    );
    assert_eq!(
        resolved.get("I"),
        Some(&HirType::Object(vec![("a".to_string(), HirType::F64)])),
    );
    lower("type I = { a: number }; type Keys = keyof I; function main(): void { const key: Keys = 'a'; console.log(key); }");
}

#[test]
fn typeof_nullish_narrowing_keeps_null_until_it_is_excluded() {
    let unsafe_undefined = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (typeof x !== "undefined") return x.value;
            return 0;
        }
    "#).unwrap();
    assert!(lower_module(&unsafe_undefined).is_err());

    let unsafe_object = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (typeof x === "object") return x.value;
            return 0;
        }
    "#).unwrap();
    assert!(lower_module(&unsafe_object).is_err());

    let safe = lower(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            return x.value;
        }
        function choose(x: Item | null | undefined): number {
            return typeof x === "undefined" ? 0 : x === null ? 1 : x.value;
        }
        function objectBranch(x: Item | null | undefined): number {
            if (typeof x === "object") {
                if (x !== null) return x.value;
            }
            return 0;
        }
    "#);
    let body = format!("{:?}", safe.functions);
    assert!(body.contains("NullableNone"), "{body}");
    assert!(body.contains("NullishIsNull"), "{body}");

    let reassigned = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (typeof x !== "undefined") {
                x = null;
                return x.value;
            }
            return 0;
        }
    "#).unwrap();
    assert!(lower_module(&reassigned).is_err());
}

#[test]
fn typeof_partial_narrowing_tracks_nested_writes_without_losing_sibling_guards() {
    let stale_after_block = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (flag) { x = undefined; }
            if (x === null) return 1;
            return x.value;
        }
    "#).unwrap();
    assert!(lower_module(&stale_after_block).is_err());

    let stale_after_expression = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            const ignored = flag ? (x = undefined, 0) : 1;
            if (x === null) return 1;
            return x.value;
        }
    "#).unwrap();
    assert!(lower_module(&stale_after_expression).is_err());

    lower(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (flag) { x = undefined; }
            else { if (x === null) return 1; return x.value; }
            return 0;
        }
        function choose(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            return flag ? (x = undefined, 0) : x === null ? 1 : x.value;
        }
        function shadowed(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (flag) { let x: Item | null | undefined = undefined; x = undefined; }
            if (x === null) return 1;
            return x.value;
        }
    "#);
}

#[test]
fn completed_typeof_nullish_narrowing_does_not_survive_nested_writes() {
    let stale_after_completion = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            if (flag) { x = undefined; }
            return x.value;
        }
    "#).unwrap();
    assert!(lower_module(&stale_after_completion).is_err());

    let stale_after_expression = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            const ignored = flag ? (x = undefined, 0) : 1;
            return x.value;
        }
    "#).unwrap();
    assert!(lower_module(&stale_after_expression).is_err());

    lower(r#"
        type Item = { value: number };
        function branch(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            if (flag) { x = undefined; }
            else { return x.value; }
            return 0;
        }
        function choice(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            return flag ? (x = undefined, 0) : x.value;
        }
        function shadowed(x: Item | null | undefined, flag: boolean): number {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            if (flag) { let x: Item | null | undefined = undefined; x = undefined; }
            return x.value;
        }
    "#);
}

#[test]
fn typeof_guard_does_not_reapply_after_its_condition_writes_the_binding() {
    let stale_if = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (typeof x !== "undefined" && (x = undefined, true)) {
                if (x !== null) return x.value;
            }
            return 0;
        }
    "#).unwrap();
    assert!(lower_module(&stale_if).is_err());

    let stale_guard_clause = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (!(typeof x !== "undefined" && (x = undefined, true))) return 0;
            if (x !== null) return x.value;
            return 0;
        }
    "#).unwrap();
    assert!(lower_module(&stale_guard_clause).is_err());

    let stale_conditional = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            return (typeof x !== "undefined" && (x = undefined, true))
                ? x.value : 0;
        }
    "#).unwrap();
    assert!(lower_module(&stale_conditional).is_err());

    lower(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x !== "undefined" && flag) {
                if (x !== null) return x.value;
            }
            return 0;
        }
        function choose(x: Item | null | undefined, flag: boolean): number {
            return typeof x !== "undefined" && flag
                ? x === null ? 0 : x.value
                : 0;
        }
    "#);
}

#[test]
fn typeof_guard_distinguishes_test_writes_from_exiting_body_writes() {
    lower(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if (typeof x === "undefined") { x = undefined; return 0; }
            if (x === null) return 1;
            return x.value;
        }
    "#);

    let stale_nested_logical = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined): number {
            if ((typeof x !== "undefined" && (x = undefined, true))
                && (x !== null && x.value > 0)) return 1;
            return 0;
        }
    "#).unwrap();
    assert!(lower_module(&stale_nested_logical).is_err());

    lower(r#"
        type Item = { value: number };
        function read(x: Item | null | undefined, flag: boolean): number {
            if (typeof x !== "undefined" && flag) {
                if (x !== null) return x.value;
            }
            return 0;
        }
    "#);
}

#[test]
fn generator_resume_assignment_invalidates_completed_nullish_narrowing() {
    let stale_resume = thaw_parser::parse_typescript(r#"
        type Item = { value: number };
        function* read(x: Item | null | undefined): Generator<number, number, Item | null | undefined> {
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            x = yield 2;
            return x.value;
        }
    "#).unwrap();
    assert!(lower_module(&stale_resume).is_err());

    lower(r#"
        type Item = { value: number };
        function* read(x: Item | null | undefined): Generator<number, number, Item | null | undefined> {
            x = yield 2;
            if (typeof x === "undefined") return 0;
            if (x === null) return 1;
            return x.value;
        }
    "#);
}

#[test]
fn function_typed_values_keep_runtime_undefined_checks() {
    // A later class-method read can carry undefined in the existing raw
    // Function pointer ABI. These source functions are already lowerable;
    // the test checks their HIR retains runtime checks before that producer
    // is enabled.
    let program = lower(r#"
        type Callback = (value: number) => number;
        function kind(callback: Callback): string { return typeof callback; }
        function maybeKind(callback: Callback | undefined): string { return typeof callback; }
        function branch(callback: Callback): number { if (callback) return 1; return 0; }
        function strict(callback: Callback): boolean { return callback === undefined; }
        function reverse(callback: Callback): boolean { return undefined === callback; }
        function loose(callback: Callback): boolean { return callback == null; }
        function main(): void {}
    "#);
    for name in ["kind", "maybeKind", "branch", "strict", "reverse", "loose"] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let lowered = format!("{:?}", function.body);
        assert!(lowered.contains("OptionalNone"), "{name}: {lowered}");
    }
}



#[test]
fn strict_live_jsvalue_nullish_literals_bind_before_dynamic_check() {
    let program = lower(r#"
        function eqNullLeft(value: JsValue): boolean { return value === null; }
        function eqNullRight(value: JsValue): boolean { return null === value; }
        function neNullLeft(value: JsValue): boolean { return value !== null; }
        function neNullRight(value: JsValue): boolean { return null !== value; }
        function eqUndefinedLeft(value: JsValue): boolean { return value === undefined; }
        function eqUndefinedRight(value: JsValue): boolean { return undefined === value; }
        function neUndefinedLeft(value: JsValue): boolean { return value !== undefined; }
        function neUndefinedRight(value: JsValue): boolean { return undefined !== value; }
        function nonliteral(value: JsValue, other: JsValue): boolean { return value === other; }
        function main(): void {}
    "#);
    for (name, helper) in [
        ("eqNullLeft", "__thaw_is_null_dynamic_value"),
        ("eqNullRight", "__thaw_is_null_dynamic_value"),
        ("neNullLeft", "__thaw_is_null_dynamic_value"),
        ("neNullRight", "__thaw_is_null_dynamic_value"),
        ("eqUndefinedLeft", "__thaw_is_undefined_dynamic_value"),
        ("eqUndefinedRight", "__thaw_is_undefined_dynamic_value"),
        ("neUndefinedLeft", "__thaw_is_undefined_dynamic_value"),
        ("neUndefinedRight", "__thaw_is_undefined_dynamic_value"),
    ] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let body = format!("{:?}", function.body);
        assert!(body.contains(helper), "{name}: {body}");
        assert!(body.contains("Call(Lambda([], [HirParam { name: \"__thaw_strict_dynamic_nullish_"),
            "{name}: operand must be evaluated as the single lambda argument before helper lookup: {body}");
        assert!(body.contains("Var(\"value\")"), "{name}: source operand must appear in the outer argument: {body}");
    }
    let nonliteral = program.functions.iter().find(|function| function.name == "nonliteral").unwrap();
    let body = format!("{:?}", nonliteral.body);
    assert!(body.contains("__thaw_strict_equal_dynamic"), "{body}");
    assert!(!body.contains("__thaw_strict_dynamic_nullish_"), "nonliteral comparison must keep the previous path: {body}");
    assert!(!body.contains("__thaw_is_null_dynamic_value") && !body.contains("__thaw_is_undefined_dynamic_value"),
        "nonliteral comparison must not add a nullish helper lookup: {body}");
}

#[test]
fn tagged_function_absence_is_observed_before_equality_fallbacks() {
    let program = lower(r#"
        type Callback = (value: number) => number;
        function strictOther(callback: Callback | undefined, number: number | undefined): boolean {
            return callback === number;
        }
        function strictReverse(number: number | undefined, callback: Callback | undefined): boolean {
            return number === callback;
        }
        function strictNull(callback: Callback | null, number: number | null): boolean {
            return callback === number;
        }
        function looseNull(callback: Callback | undefined, other: null): boolean {
            return callback == other;
        }
        function typeofNested(callback: (Callback | undefined) | null): string {
            return typeof callback;
        }
        function sparse(callbacks: Callback[], index: number): boolean {
            return callbacks[index] === undefined;
        }
        function replaceSparse(callbacks: Callback[], index: number, replacement: Callback): undefined {
            callbacks[index] = replacement;
            return undefined;
        }
        function sparseMutatingRhs(callbacks: Callback[], index: number, replacement: Callback): boolean {
            return callbacks[index] === replaceSparse(callbacks, index, replacement);
        }
        function reverseSparseMutation(callbacks: Callback[], index: number, replacement: Callback): boolean {
            return replaceSparse(callbacks, index, replacement) === callbacks[index];
        }
        function main(): void {}
    "#);
    for name in ["strictOther", "strictReverse", "strictNull", "looseNull", "typeofNested", "sparse", "sparseMutatingRhs", "reverseSparseMutation"] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let body = format!("{:?}", function.body);
        assert!(body.contains("Conditional"), "{name}: {body}");
        if name != "strictNull" {
            assert!(body.contains("OptionalNone"), "{name}: {body}");
        } else {
            assert!(body.contains("NullableIsNone"), "{name}: {body}");
        }
        if name == "strictOther" || name == "strictReverse" {
            assert!(body.contains("OptionalIsNone"), "{name}: {body}");
            assert!(body.contains("__thaw_strict_left_status_"), "{name}: {body}");
            assert!(body.contains("__thaw_strict_right_status_"), "{name}: {body}");
        }
        if name == "sparse" || name == "sparseMutatingRhs" {
            assert!(body.contains("__thaw_array_index_state"), "{name}: {body}");
            assert!(body.contains("__thaw_index_missing_"), "{name}: {body}");
        }
        if name == "sparseMutatingRhs" {
            // The missing/present snapshot is bound by an outer lambda,
            // before the RHS call that can fill the formerly sparse slot.
            assert!(body.contains("replaceSparse"), "{name}: {body}");
            assert!(body.contains("__thaw_index_undefined_"), "{name}: {body}");
        }
        if name == "reverseSparseMutation" {
            assert!(body.contains("replaceSparse"), "{name}: {body}");
        }
    }
}

#[test]
fn tagged_function_present_leaves_keep_native_identity_and_ordered_dynamic_comparison() {
    let program = lower(r#"
        type Callback = (value: number) => number;
        function looseMixed(callback: Callback | undefined, number: number | undefined): boolean {
            return callback == number;
        }
        function looseReverse(number: number | undefined, callback: Callback | undefined): boolean {
            return number == callback;
        }
        function unionMixed(value: Callback | number | undefined, number: number | undefined): boolean {
            return value == number;
        }
        function strictLive(callback: Callback, value: any): boolean {
            return callback === value;
        }
        function symbolMixed(callback: Callback | undefined, value: symbol | undefined): boolean {
            return callback == value;
        }
        function bigintMixed(callback: Callback | undefined, value: bigint | undefined): boolean {
            return callback == value;
        }
        function dictionaryStrict(callback: Callback, value: Record<string, any>): boolean {
            return callback === value;
        }
        function dictionaryLoose(callback: Callback | undefined, value: Record<string, any>): boolean {
            return callback == value;
        }
        type RestCallback = (head: number, ...rest: number[]) => number;
        function callableMixed(callback: RestCallback | undefined, value: number | undefined): boolean {
            return callback == value;
        }
        function main(): void {}
    "#);
    for name in ["looseMixed", "looseReverse", "unionMixed", "symbolMixed", "bigintMixed", "callableMixed"] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let body = format!("{:?}", function.body);
        assert!(body.contains("__thaw_native_loose_equal"), "{name}: {body}");
        assert!(body.contains("__thaw_loose_left_status_"), "{name}: {body}");
        assert!(body.contains("__thaw_loose_right_status_"), "{name}: {body}");
    }
    let strict = program.functions.iter().find(|function| function.name == "strictLive").unwrap();
    let body = format!("{:?}", strict.body);
    assert!(body.contains("__thaw_strict_equal_dynamic"), "{body}");
    assert!(body.contains("callDynamicValueMixed"), "{body}");
    assert!(body.contains("registerNativeCallback"), "{body}");
    assert!(body.contains("JsValueAsJson"), "{body}");
    assert!(body.contains("F64(3.0)"), "native Function side must retain the trusted identity flag: {body}");
    for (name, comparison) in [("dictionaryStrict", "__thaw_strict_equal_dynamic"),
        ("dictionaryLoose", "__thaw_native_loose_equal")] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let body = format!("{:?}", function.body);
        assert!(body.contains("__thaw_json_is_undefined"), "{name}: {body}");
        assert!(body.contains(comparison), "{name}: {body}");
        assert!(body.contains("TypedClosure(Json"), "{name}: {body}");
    }
    let callable = program.functions.iter().find(|function| function.name == "callableMixed").unwrap();
    let body = format!("{:?}", callable.body);
    assert!(body.contains("registerNativeCallback"), "{body}");
    assert!(body.contains("JsValueAsJson"), "{body}");
}

#[test]
fn function_dynamic_conversion_keeps_raw_undefined_before_registration() {
    let program = lower(r#"
        function asJson(callback: (value: number) => number): any { return callback; }
        function asHandle(callback: (value: number) => number): JsValue { return callback; }
        function asCallableJson(callback: (head: number, ...rest: number[]) => number): any {
            return callback;
        }
        function main(): void {}
    "#);
    for name in ["asJson", "asCallableJson"] {
        let function = program.functions.iter().find(|function| function.name == name).unwrap();
        let body = format!("{:?}", function.body);
        assert!(body.contains("__thaw_function_json_source_"), "{name}: {body}");
        assert!(body.contains("OptionalNone"), "{name}: {body}");
        assert!(body.contains("Conditional"), "{name}: {body}");
        assert!(body.contains("registerNativeCallback"), "{name}: {body}");
    }
    let handle = program.functions.iter().find(|function| function.name == "asHandle").unwrap();
    assert!(format!("{:?}", handle.body).contains("registerNativeCallback"));
}

#[test]
fn dynamic_symbol_rejects_nonascii_hex_without_slicing_codepoints() {
    assert!(dynamic_symbol("__thaw_typed_tjs_aéa").is_none());
    assert!(dynamic_symbol("__thaw_typed_napi_zz").is_none());
    assert_eq!(dynamic_symbol("__thaw_typed_tjs_666f6f__arity_1"),
        Some((DynamicBackend::ThawJs, "foo".into())));
    // the JS engine prefix no longer decodes
    assert!(dynamic_symbol("__thaw_typed_js_666f6f").is_none());
}

#[test]
fn dynamic_symbol_decodes_the_thaw_js_backend() {
    assert_eq!(dynamic_symbol("__thaw_typed_tjs_6d733a3a6d73"),
        Some((DynamicBackend::ThawJs, "ms::ms".into())));
    assert_eq!(dynamic_symbol("__thaw_typed_tjs_6d733a3a6d73__arity_2"),
        Some((DynamicBackend::ThawJs, "ms::ms".into())));
    // A thaw-js plain function is a function value (live reference slots), but a thaw-js method symbol is not.
    assert!(ordinary_js_typed_symbol("__thaw_typed_tjs_6d733a3a6d73").is_some());
    assert!(ordinary_js_typed_symbol("__thaw_typed_tjs_246d6574686f6424782424").is_none());
}

#[test]
fn thaw_js_array_parameter_function_value_takes_a_live_view() {
    fn hex(text: &str) -> String {
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }
    let name = format!("__thaw_typed_tjs_{}", hex("k::append"));
    let program = lower(&format!(
        r#"
        declare function {name}(values: number[]): number;
        function main(): void {{
            const append: (values: number[]) => number = {name};
            const values: number[] = [1, 2];
            append(values);
        }}
        "#
    ));
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    // The call hands over a live view and the typed call's wire slot is `Json`, not a by-value
    // `Array` copy.
    assert_eq!(body.matches("__thaw_array_with_native_view").count(), 1, "{body}");
    assert!(!body.contains("params: [Array"), "{body}");
}

#[test]
fn thaw_js_only_array_containing_parameters_take_a_live_view() {
    fn hex(text: &str) -> String {
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }
    fn main_body(param: &str, argument: &str) -> String {
        let name = format!("__thaw_typed_tjs_{}", hex("k::probe"));
        let program = lower(&format!(
            r#"
            declare function {name}(value: {param}): boolean;
            function main(): void {{
                {name}({argument});
            }}
            "#
        ));
        let main = program.functions.iter().find(|function| function.name == "main").unwrap();
        format!("{:?}", main.body)
    }
    for (param, argument) in [
        ("Json", "new Map<string, number>()"),
        ("Json", "new Set<number>()"),
        ("Json", "new Date(0)"),
        ("Json", "/x/"),
        ("Map<string, number>", "new Map<string, number>()"),
        ("Set<number>", "new Set<number>()"),
        ("Date", "new Date(0)"),
        ("RegExp", "/x/"),
        ("Uint8Array", "new Uint8Array(2)"),
    ] {
        let body = main_body(param, argument);
        assert!(!body.contains("__thaw_array_with_native_view"), "{param}: {body}");
        assert!(!body.contains("__thaw_collection_with_native_view"), "{param}: {body}");
        assert!(!body.contains("registerNativeCallbackGraph"), "{param}: {body}");
        assert!(param == "Json" || !body.contains("params: [Json]"), "{param}: {body}");
    }
    // Arrays and aggregates holding an array stay live (through a function value, as the
    // function-value test above).
    for (param, init) in [("number[]", "[1, 2]"), ("{ values: number[] }", "{ values: [1] }")] {
        let name = format!("__thaw_typed_tjs_{}", hex("k::probe"));
        let program = lower(&format!(
            r#"
            declare function {name}(value: {param}): boolean;
            function main(): void {{
                const probe: (value: {param}) => boolean = {name};
                const value: {param} = {init};
                probe(value);
            }}
            "#
        ));
        let main = program.functions.iter().find(|function| function.name == "main").unwrap();
        let body = format!("{:?}", main.body);
        assert!(body.contains("params: [Json]"), "{param}: {body}");
    }
}

#[test]
fn ambient_js_export_passed_to_promisify_is_fetched_by_registry_key_on_both_backends() {
    fn hex(text: &str) -> String {
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }
    fn main_body(backend: &str, symbol: &str) -> String {
        let name = format!("__thaw_typed_{backend}_{}", hex(symbol));
        let program = lower(&format!(
            r#"
            declare function {name}(file: string): JsValue;
            declare function promisify(fn: any): any;
            function main(): void {{
                const promisified = promisify({name});
            }}
            "#
        ));
        let main = program
            .functions
            .iter()
            .find(|function| function.name == "main")
            .expect("main is lowered");
        format!("{:?}", main.body)
    }
    let body = main_body("tjs", "child_process::execFile");
    assert!(body.contains("getDynamicValue"), "{body}");
    assert!(body.contains(r#"Str("child_process::execFile")"#), "{body}");
    // thaw-js method symbols keep the typed stub: no registry-key fetch.
    let method = main_body("tjs", "$method$k::Emitter$emit$overload0$arity0");
    assert!(!method.contains("getDynamicValue"), "{method}");
}

// Receiver-generic inference controls for the reviewed r1 prerequisite. These
// tests deliberately stop at metadata and actual-call type inference; they do
// not claim a receiver-aware specialization ABI or runtime function value.
fn receiver_pattern_inference_function(
    module: &swc_ecma_ast::Module,
) -> &swc_ecma_ast::FnDecl {
    module
        .body
        .iter()
        .find_map(|item| match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Fn(function))) => Some(function),
            _ => None,
        })
        .expect("parsed source contains a function declaration")
}

fn receiver_pattern_inference_this_type(source: &str) -> TsType {
    let module = thaw_parser::parse_typescript(source).expect("parse receiver annotation fixture");
    let function = receiver_pattern_inference_function(&module);
    function
        .function
        .this_param
        .as_ref()
        .and_then(|parameter| parameter.type_ann.as_ref())
        .expect("function has an annotated this parameter")
        .type_ann
        .as_ref()
        .clone()
}

#[allow(clippy::type_complexity)]
fn receiver_pattern_inference_type_parameters(
    source: &str,
) -> Vec<(Option<Box<TsType>>, Option<Box<TsType>>)> {
    let module = thaw_parser::parse_typescript(source).expect("parse generic type fixture");
    let function = receiver_pattern_inference_function(&module);
    function
        .function
        .type_params
        .as_ref()
        .expect("function has generic type parameters")
        .params
        .iter()
        .map(|parameter| (parameter.constraint.clone(), parameter.default.clone()))
        .collect()
}

fn receiver_pattern_inference_type_from_return(source: &str) -> TsType {
    let module = thaw_parser::parse_typescript(source).expect("parse explicit type fixture");
    let function = receiver_pattern_inference_function(&module);
    function
        .function
        .return_type
        .as_ref()
        .expect("function has an annotated return type")
        .type_ann
        .as_ref()
        .clone()
}

fn receiver_pattern_inference_signature(
    uses_this: bool,
    generic_this_pattern: Option<GenericReceiverPattern>,
    type_parameters: &[&str],
    visible_patterns: Vec<GenericTypePattern>,
) -> FnSignature {
    let physical_parameter_count = visible_patterns.len() + usize::from(uses_this);
    FnSignature {
                        public_overloads: Vec::new(),
        params: vec![HirType::Dynamic; physical_parameter_count],
        variadic: None,
        native_rest: None,
        abstract_class_constructor: false,
        ret: HirType::Dynamic,
        is_async: false,
        returns_sparse_array: false,
        uses_this,
        is_extern: false,
        source_range: (0, 0),
        source_length: None,
        accessor_owner: None,
        generic_type_params: type_parameters.iter().map(|name| (*name).to_string()).collect(),
        generic_type_constraints: vec![None; type_parameters.len()],
        generic_type_defaults: vec![None; type_parameters.len()],
        generic_param_patterns: visible_patterns.clone(),
        generic_param_optional: vec![false; visible_patterns.len()],
        generic_return_type: None,
        source_omittable: HirOptionalMask::default(),
        type_predicate: None,
        generic_return_pattern: None,
        generic_this_pattern,
    }
}

fn receiver_pattern_inference_apply_type_parameters(
    signature: &mut FnSignature,
    source: &str,
) {
    let parameters = receiver_pattern_inference_type_parameters(source);
    assert_eq!(parameters.len(), signature.generic_type_params.len());
    signature.generic_type_constraints = parameters
        .iter()
        .map(|(constraint, _)| constraint.clone())
        .collect();
    signature.generic_type_defaults = parameters
        .iter()
        .map(|(_, default)| default.clone())
        .collect();
}

#[test]
fn receiver_pattern_inference_parsed_annotations_keep_pattern_and_legacy_states() {
    let mut substitutions = HashMap::new();
    substitutions.insert("T".to_string(), GenericTypePattern::Variable("T".to_string()));
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();

    let variable = receiver_pattern_inference_this_type(
        "declare function receiver_pattern_inference_pick<T>(this: T): T;",
    );
    assert!(matches!(
        generic_receiver_pattern_from_annotation(
            &variable,
            &substitutions,
            &interfaces,
            &generic_interfaces,
        ),
        GenericReceiverPattern::Pattern(GenericTypePattern::Variable(name)) if name == "T"
    ));

    let concrete = receiver_pattern_inference_this_type(
        "declare function receiver_pattern_inference_concrete<T>(this: number, value: T): T;",
    );
    assert!(matches!(
        generic_receiver_pattern_from_annotation(
            &concrete,
            &substitutions,
            &interfaces,
            &generic_interfaces,
        ),
        GenericReceiverPattern::Pattern(GenericTypePattern::Concrete(HirType::F64))
    ));

    let union = receiver_pattern_inference_this_type(
        "declare function receiver_pattern_inference_union<T>(this: T | number, value: T): T;",
    );
    assert!(matches!(
        generic_receiver_pattern_from_annotation(
            &union,
            &substitutions,
            &interfaces,
            &generic_interfaces,
        ),
        GenericReceiverPattern::LegacyUnmatched
    ));
}

#[test]
fn receiver_pattern_inference_declarations_remain_accepted_without_calls() {
    let module = thaw_parser::parse_typescript(
        r#"
        declare function receiver_pattern_inference_pick<T>(this: T): T;
        declare function receiver_pattern_inference_concrete<T>(this: number, value: T): T;
        declare function receiver_pattern_inference_union<T>(this: T | number, value: T): T;
        declare function receiver_pattern_inference_id<T>(value: T): T;
        function receiver_pattern_inference_main(): void {}
        "#,
    )
    .expect("parse accepted generic-this declaration fixture");
    let program = lower_module(&module)
        .expect("generic this annotations accepted by physical type resolution remain accepted");
    assert!(program
        .functions
        .iter()
        .any(|function| function.name == "receiver_pattern_inference_main"));
}

#[test]
fn receiver_pattern_inference_source_negative_and_shape_controls() {
    // The two unbound names in the source-order case fail during type
    // extraction. Seeing the receiver name first checks lowering order only;
    // this is not a runtime side-effect-order claim.
    for (source, expected) in [
        (
            r#"declare function receiver_pattern_inference_same<T>(this: T, value: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_same.call(1, "visible");
               }"#,
            "conflicting call-site types F64 and Str",
        ),
        (
            r#"declare function receiver_pattern_inference_apply<T>(this: T, value: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_apply.apply(1, ["visible"]);
               }"#,
            "conflicting call-site types F64 and Str",
        ),
        (
            r#"declare function receiver_pattern_inference_number<T>(this: number, value: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_number.call("wrong", 1);
               }"#,
            "incompatible with parameter pattern",
        ),
        (
            r#"declare function receiver_pattern_inference_needs_this<T>(this: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_needs_this.call();
               }"#,
            "thisArg",
        ),
        (
            r#"declare function receiver_pattern_inference_optional<T>(this: T, required: T, optional?: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_optional.call("receiver");
               }"#,
            "expects",
        ),
        (
            r#"declare function receiver_pattern_inference_optional_overrun<T>(this: T, value?: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_optional_overrun.call("receiver", 1, 2);
               }"#,
            "expects 2 argument(s), got 3",
        ),
        (
            r#"function receiver_pattern_inference_rest<T>(this: T, value: T, ...values: T[]): T {
                   return value;
               }
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_rest.call(1, "visible", ...["tail"]);
               }"#,
            "conflicting call-site types F64 and Str",
        ),
        (
            r#"declare function receiver_pattern_inference_free<T>(left: T, right: T): T;
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_free(1, "different");
               }"#,
            "conflicting call-site types",
        ),
        (
            r#"function receiver_pattern_inference_order<T>(this: T, value: T): T { return value; }
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_order.call(receiver_first_missing, visible_second_missing);
               }"#,
            "unknown variable `receiver_first_missing`",
        ),
        (
            r#"function receiver_pattern_inference_key<T, K extends keyof T>(this: T, key: K): T[K] {
                   return this[key];
               }
               function receiver_pattern_inference_main(): void {
                   receiver_pattern_inference_key.call({ name: "value" }, "missing");
               }"#,
            "indexed access key `missing` does not exist on the object type",
        ),
        (
            r#"function receiver_pattern_inference_non_arrow<T>(this: T, value: T): T { return value; }
               function receiver_pattern_inference_main(): void {
                   const fn = function<T>(this: T, value: T): T { return value; };
                   fn.call("receiver", 1);
               }"#,
            "conflicting call-site types",
        ),
    ] {
        let module = thaw_parser::parse_typescript(source).expect("parse call-shape fixture");
        let error = lower_module(&module).expect_err("fixture records a negative control");
        assert!(error.contains(expected), "expected {expected:?}, got {error}");
    }
}

#[test]
fn receiver_pattern_inference_physical_and_split_modes_match_receiver_first() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let receiver_pattern = GenericTypePattern::Variable("T".to_string());
    let mut signature = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(receiver_pattern.clone())),
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    let receiver_only = [HirType::F64];
    let receiver_only_signature = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(receiver_pattern.clone())),
        &["T"],
        vec![],
    );
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &receiver_only_signature,
            GenericMatchActuals::Physical(&receiver_only),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::F64]
    );
    let physical_agreement = [HirType::F64, HirType::F64];
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &signature,
            GenericMatchActuals::Physical(&physical_agreement),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::F64]
    );

    let receiver = HirType::Str;
    let visible = [HirType::Str];
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &signature,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&receiver),
                visible: &visible,
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Str]
    );

    let physical_conflict = [HirType::Str, HirType::F64];
    let error = infer_generic_type_tuple_for_call(
        &signature,
        GenericMatchActuals::Physical(&physical_conflict),
        &interfaces,
        &generic_interfaces,
        None,
    )
    .unwrap_err();
    assert!(error.contains("conflicting call-site types"), "{error}");

    signature.generic_this_pattern = Some(GenericReceiverPattern::Pattern(
        GenericTypePattern::Concrete(HirType::F64),
    ));
    let concrete_mismatch = [HirType::Str, HirType::Str];
    let error = infer_generic_type_tuple_for_call(
        &signature,
        GenericMatchActuals::Physical(&concrete_mismatch),
        &interfaces,
        &generic_interfaces,
        None,
    )
    .unwrap_err();
    assert!(error.contains("incompatible with parameter pattern"), "{error}");
}

#[test]
fn receiver_pattern_inference_synthetic_and_contextual_modes_stay_separate() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let synthetic_pattern = GenericTypePattern::Variable("R".to_string());
    let mut signature = receiver_pattern_inference_signature(
        false,
        None,
        &["R", "T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    signature.params.clear();
    assert!(signature.params.is_empty());
    assert!(!signature.uses_this);
    assert!(signature.generic_this_pattern.is_none());
    let receiver = HirType::Str;
    let visible = [HirType::F64];
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &signature,
            GenericMatchActuals::SyntheticReceiverAndVisible {
                pattern: &synthetic_pattern,
                receiver: &receiver,
                visible: &visible,
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Str, HirType::F64]
    );

    let synthetic_receiver_only = receiver_pattern_inference_signature(
        false,
        None,
        &["T"],
        vec![],
    );
    let undefined_receiver = HirType::Undefined;
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &synthetic_receiver_only,
            GenericMatchActuals::SyntheticReceiverAndVisible {
                pattern: &GenericTypePattern::Variable("T".to_string()),
                receiver: &undefined_receiver,
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Undefined]
    );

    let mut contextual_signature = receiver_pattern_inference_signature(
        true,
        None,
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    assert_eq!(contextual_signature.params.len(), 2);
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &contextual_signature,
            GenericMatchActuals::ContextualVisible(&visible),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::F64]
    );
    contextual_signature.generic_return_pattern =
        Some(GenericTypePattern::Variable("T".to_string()));
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &contextual_signature,
            GenericMatchActuals::ContextualVisible(&[]),
            &interfaces,
            &generic_interfaces,
            Some(&HirType::Bool),
        )
        .unwrap(),
        vec![HirType::Bool]
    );

    let explicit_number = Box::new(receiver_pattern_inference_type_from_return(
        "declare function receiver_pattern_inference_number(): number;",
    ));
    let mut explicit_contextual = receiver_pattern_inference_signature(
        true,
        None,
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    explicit_contextual.generic_this_pattern = None;
    let contextual_actual = [HirType::Str];
    let error = resolve_explicit_generic_type_tuple(
        &explicit_contextual,
        &[explicit_number],
        GenericMatchActuals::ContextualVisible(&contextual_actual),
        &interfaces,
        &generic_interfaces,
    )
    .unwrap_err();
    assert!(
        error.contains("argument infers T as Str, but explicit type is F64"),
        "{error}"
    );

    let mut explicit_synthetic = receiver_pattern_inference_signature(
        false,
        None,
        &["R", "T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    explicit_synthetic.params.clear();
    assert!(explicit_synthetic.params.is_empty());
    assert!(!explicit_synthetic.uses_this);
    assert!(explicit_synthetic.generic_this_pattern.is_none());
    let explicit_number = Box::new(receiver_pattern_inference_type_from_return(
        "declare function receiver_pattern_inference_number(): number;",
    ));
    let explicit_receiver = HirType::Str;
    let explicit_visible = [HirType::F64];
    let error = resolve_explicit_generic_type_tuple(
        &explicit_synthetic,
        &[explicit_number.clone(), explicit_number],
        GenericMatchActuals::SyntheticReceiverAndVisible {
            pattern: &synthetic_pattern,
            receiver: &explicit_receiver,
            visible: &explicit_visible,
        },
        &interfaces,
        &generic_interfaces,
    )
    .unwrap_err();
    assert!(
        error.contains("argument infers R as Str, but explicit type is F64"),
        "{error}"
    );
}

#[test]
fn receiver_pattern_inference_distinguishes_absent_undefined_and_legacy_receivers() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let signature = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Variable(
            "T".to_string(),
        ))),
        &["T"],
        vec![],
    );
    let undefined = HirType::Undefined;
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &signature,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&undefined),
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Undefined]
    );
    let error = infer_generic_type_tuple_for_call(
        &signature,
        GenericMatchActuals::ReceiverAndVisible {
            receiver: None,
            visible: &[],
        },
        &interfaces,
        &generic_interfaces,
        None,
    )
    .unwrap_err();
    assert!(error.contains("receiver") || error.contains("thisArg"), "{error}");

    let mut missing_metadata = signature.clone();
    missing_metadata.generic_this_pattern = None;
    let error = infer_generic_type_tuple_for_call(
        &missing_metadata,
        GenericMatchActuals::Physical(&[HirType::F64]),
        &interfaces,
        &generic_interfaces,
        None,
    )
    .unwrap_err();
    assert!(error.contains("metadata") || error.contains("receiver"), "{error}");

    let legacy = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::LegacyUnmatched),
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    let legacy_actuals = [HirType::Bool, HirType::Str];
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &legacy,
            GenericMatchActuals::Physical(&legacy_actuals),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Str]
    );
    let error = infer_generic_type_tuple_for_call(
        &legacy,
        GenericMatchActuals::Physical(&[]),
        &interfaces,
        &generic_interfaces,
        None,
    )
    .unwrap_err();
    assert!(error.contains("receiver") || error.contains("thisArg"), "{error}");
}

#[test]
fn receiver_pattern_inference_optional_rest_indices_and_key_literals_stay_visible_only() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let mut optional = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Variable(
            "T".to_string(),
        ))),
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    optional.generic_param_optional = vec![true];
    let receiver = HirType::Str;
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &optional,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&receiver),
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Str]
    );

    let rest = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Variable(
            "R".to_string(),
        ))),
        &["R", "T"],
        vec![GenericTypePattern::Array(Box::new(
            GenericTypePattern::Variable("T".to_string()),
        ))],
    );
    let physical = [HirType::Bool, HirType::Array(Box::new(HirType::F64))];
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &rest,
            GenericMatchActuals::Physical(&physical),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Bool, HirType::F64]
    );
    assert!(matches!(
        generic_pattern_for_physical_argument(&rest, 0),
        Some(GenericTypePattern::Variable(name)) if name == "R"
    ));
    assert!(matches!(
        generic_pattern_for_physical_argument(&rest, 1),
        Some(GenericTypePattern::Array(inner))
            if matches!(inner.as_ref(), GenericTypePattern::Variable(name) if name == "T")
    ));
    assert!(generic_pattern_for_physical_argument(&rest, 2).is_none());

    let mut key_signature = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Variable(
            "T".to_string(),
        ))),
        &["T", "Key"],
        vec![GenericTypePattern::Variable("Key".to_string())],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut key_signature,
        "declare function receiver_pattern_inference_key<T, Key extends keyof T>(this: T, key: Key): T[Key];",
    );
    let literal_key = HirType::StrLiteral("name".to_string());
    let key_actuals = [HirType::Object(vec![("name".to_string(), HirType::Str)]), literal_key.clone()];
    assert!(matches!(
        generic_pattern_for_physical_argument(&key_signature, 1),
        Some(GenericTypePattern::Variable(name)) if name == "Key"
    ));
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &key_signature,
            GenericMatchActuals::Physical(&key_actuals),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![key_actuals[0].clone(), literal_key]
    );

    let no_this = receiver_pattern_inference_signature(
        false,
        None,
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    assert!(matches!(
        generic_pattern_for_physical_argument(&no_this, 0),
        Some(GenericTypePattern::Variable(name)) if name == "T"
    ));
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &no_this,
            GenericMatchActuals::Physical(&[HirType::Str]),
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Str]
    );
    assert_eq!(
        infer_generic_type_tuple(
            &no_this,
            &[HirType::F64],
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::F64]
    );
    let legacy_receiver_index = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::LegacyUnmatched),
        &["T", "U"],
        vec![
            GenericTypePattern::Variable("T".to_string()),
            GenericTypePattern::Variable("U".to_string()),
        ],
    );
    assert!(generic_pattern_for_physical_argument(&legacy_receiver_index, 0).is_none());
    assert!(matches!(
        generic_pattern_for_physical_argument(&legacy_receiver_index, 1),
        Some(GenericTypePattern::Variable(name)) if name == "T"
    ));
    assert!(matches!(
        generic_pattern_for_physical_argument(&legacy_receiver_index, 2),
        Some(GenericTypePattern::Variable(name)) if name == "U"
    ));
    assert!(generic_pattern_for_physical_argument(&legacy_receiver_index, 3).is_none());
}

#[test]
fn receiver_pattern_inference_implicit_fallbacks_follow_actual_match_order() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let receiver = HirType::Bool;
    let mut defaulted = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::LegacyUnmatched),
        &["T"],
        vec![],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut defaulted,
        "declare function receiver_pattern_inference_default<T = string>(): T;",
    );
    defaulted.generic_return_pattern = Some(GenericTypePattern::Variable("T".to_string()));
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &defaulted,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&receiver),
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            Some(&HirType::F64),
        )
        .unwrap(),
        vec![HirType::F64]
    );
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &defaulted,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&receiver),
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Str]
    );

    let mut constrained = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::LegacyUnmatched),
        &["T"],
        vec![],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut constrained,
        "declare function receiver_pattern_inference_constraint<T extends number>(): T;",
    );
    constrained.generic_return_pattern = Some(GenericTypePattern::Variable("T".to_string()));
    let error = infer_generic_type_tuple_for_call(
        &constrained,
        GenericMatchActuals::ReceiverAndVisible {
            receiver: Some(&receiver),
            visible: &[],
        },
        &interfaces,
        &generic_interfaces,
        Some(&HirType::Str),
    )
    .unwrap_err();
    assert!(error.contains("does not satisfy constraint"), "{error}");
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &constrained,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&receiver),
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::F64]
    );

    let mut extern_fallback = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::LegacyUnmatched),
        &["T"],
        vec![],
    );
    extern_fallback.is_extern = true;
    assert_eq!(
        infer_generic_type_tuple_for_call(
            &extern_fallback,
            GenericMatchActuals::ReceiverAndVisible {
                receiver: Some(&receiver),
                visible: &[],
            },
            &interfaces,
            &generic_interfaces,
            None,
        )
        .unwrap(),
        vec![HirType::Dynamic]
    );

    let mut conflicting = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Variable(
            "T".to_string(),
        ))),
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut conflicting,
        "declare function receiver_pattern_inference_default<T extends number = number>(): T;",
    );
    conflicting.generic_return_pattern = Some(GenericTypePattern::Variable("T".to_string()));
    conflicting.is_extern = true;
    let actuals = [HirType::Str, HirType::F64];
    let error = infer_generic_type_tuple_for_call(
        &conflicting,
        GenericMatchActuals::Physical(&actuals),
        &interfaces,
        &generic_interfaces,
        Some(&HirType::Bool),
    )
    .unwrap_err();
    assert!(error.contains("conflicting call-site types"), "{error}");
}

#[test]
fn receiver_pattern_inference_explicit_constraints_precede_actual_mismatch() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let mut constrained = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Concrete(
            HirType::F64,
        ))),
        &["T"],
        vec![],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut constrained,
        "declare function receiver_pattern_inference_constraint<T extends number>(): T;",
    );
    let explicit_string = Box::new(receiver_pattern_inference_type_from_return(
        "declare function receiver_pattern_inference_string(): string;",
    ));
    let actual_receiver = [HirType::Str];
    let error = resolve_explicit_generic_type_tuple(
        &constrained,
        std::slice::from_ref(&explicit_string),
        GenericMatchActuals::Physical(&actual_receiver),
        &interfaces,
        &generic_interfaces,
    )
    .unwrap_err();
    assert!(
        error.contains("explicit type Str does not satisfy constraint F64"),
        "{error}"
    );
    assert!(!error.contains("argument infers"), "{error}");
    assert!(
        !error.contains("incompatible with parameter pattern"),
        "{error}"
    );

    let mut valid_constraint = receiver_pattern_inference_signature(
        true,
        Some(GenericReceiverPattern::Pattern(GenericTypePattern::Variable(
            "T".to_string(),
        ))),
        &["T"],
        vec![],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut valid_constraint,
        "declare function receiver_pattern_inference_constraint<T extends string>(): T;",
    );
    let receiver_conflict = [HirType::F64];
    let error = resolve_explicit_generic_type_tuple(
        &valid_constraint,
        &[explicit_string],
        GenericMatchActuals::Physical(&receiver_conflict),
        &interfaces,
        &generic_interfaces,
    )
    .unwrap_err();
    assert!(
        error.contains("argument infers T as F64, but explicit type is Str"),
        "{error}"
    );
}

#[test]
fn receiver_pattern_inference_type_only_and_receiver_free_promise_controls() {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let mut defaulted = receiver_pattern_inference_signature(
        true,
        None,
        &["T"],
        vec![GenericTypePattern::Variable("T".to_string())],
    );
    receiver_pattern_inference_apply_type_parameters(
        &mut defaulted,
        "declare function receiver_pattern_inference_default<T = string>(): T;",
    );
    assert_eq!(
        resolve_explicit_generic_type_tuple(
            &defaulted,
            &[],
            GenericMatchActuals::TypeOnly,
            &interfaces,
            &generic_interfaces,
        )
        .unwrap(),
        vec![HirType::Str]
    );

    let module = thaw_parser::parse_typescript(
        r#"
        function receiver_pattern_inference_id<T>(value: T): T { return value; }
        function receiver_pattern_inference_callback<T>(value: T): T { return value; }
        function receiver_pattern_inference_main(): void {
            const specialized = receiver_pattern_inference_id<number>;
            const pending = new Promise<string>((resolve) => resolve("ok"))
                .then(receiver_pattern_inference_callback);
        }
        "#,
    )
    .expect("parse receiver-free instantiation and named Promise callback fixture");
    lower_module(&module)
        .expect("receiver-free explicit instantiation and named contextual Promise callback remain controls");
}


// Source-only direct controls for Error constructor argument staging. These
// fixtures call the argument helper itself, never an Error constructor or
// held field builder. All executable gates remain unrun.
fn error_argument_staging_signature(ret: HirType) -> FnSignature {
    FnSignature {
                        public_overloads: Vec::new(),
        params: Vec::new(), variadic: None, native_rest: None,
        abstract_class_constructor: false, ret, is_async: false,
        returns_sparse_array: false, uses_this: false, is_extern: false,
        source_range: (0, 0), accessor_owner: None,
        source_length: None,
        generic_type_params: Vec::new(), generic_type_constraints: Vec::new(),
        generic_type_defaults: Vec::new(), generic_param_patterns: Vec::new(),
        generic_param_optional: Vec::new(), generic_this_pattern: None,
        source_omittable: HirOptionalMask::default(),
        generic_return_type: None, type_predicate: None, generic_return_pattern: None,
    }
}

fn error_argument_staging_signatures() -> HashMap<Symbol, FnSignature> {
    let object = HirType::Object(vec![("field".into(), HirType::F64)]);
    let carrier = crate::caught_exception_carrier_type();
    let mut signatures = HashMap::new();
    for (name, ret) in [
        ("error_stage_number", HirType::F64),
        ("error_stage_string", HirType::Str),
        ("error_stage_object", object.clone()),
        ("error_stage_bytes", HirType::Bytes),
        ("error_stage_json", HirType::Json),
        ("error_stage_js", HirType::JsValue),
        ("error_stage_carrier", carrier.clone()),
        ("error_stage_tuple", HirType::Tuple(vec![HirType::F64, HirType::Str])),
        ("error_stage_empty_tuple", HirType::Tuple(Vec::new())),
        ("error_stage_representation_tuple", HirType::Tuple(vec![
            object, HirType::Json, HirType::JsValue, carrier,
        ])),
        ("error_stage_array", HirType::Array(Box::new(HirType::F64))),
        ("error_stage_function", HirType::Function(Vec::new(), Box::new(HirType::F64))),
        ("error_stage_message", HirType::Str),
    ] {
        signatures.insert(name.into(), error_argument_staging_signature(ret));
    }
    signatures
}

fn with_error_argument_staging_lowerer<R>(
    signatures: &HashMap<Symbol, FnSignature>,
    f: impl FnOnce(&mut FnLowerer<'_>) -> R,
) -> R {
    let interfaces = HashMap::new();
    let generic_interfaces = GenericInterfaces::new();
    let enum_values = EnumValues::new();
    let enum_reverse_values = EnumReverseValues::new();
    let mut lowerer = FnLowerer::new(signatures, &interfaces, &generic_interfaces,
        &enum_values, &enum_reverse_values, HirType::Void, None);
    f(&mut lowerer)
}

fn error_argument_staging_args(source: &str) -> Vec<swc_ecma_ast::ExprOrSpread> {
    let module = thaw_parser::parse_typescript(source).expect("parse argument staging fixture");
    assert_eq!(module.body.len(), 1);
    let ModuleItem::Stmt(Stmt::Expr(statement)) = &module.body[0] else {
        panic!("expected one expression statement");
    };
    let Expr::Call(call) = statement.expr.as_ref() else { panic!("expected call expression"); };
    call.args.clone()
}

fn error_argument_staging_call(name: &str) -> HirExpr {
    HirExpr::Call(Box::new(HirExpr::Var(name.into())), Vec::new())
}


fn assert_error_argument_staging_fresh_vars(
    lowerer: &FnLowerer<'_>,
    values: &[HirExpr],
    bindings: &[(Symbol, HirType, HirExpr)],
) {
    let names: std::collections::HashSet<_> = bindings.iter().map(|(name, _, _)| name.clone()).collect();
    assert_eq!(names.len(), bindings.len(), "staging names are fresh");
    let mut returned = std::collections::HashSet::new();
    for value in values {
        let HirExpr::Var(name) = value else { panic!("staged value must be a Var"); };
        assert!(returned.insert(name.clone()), "returned Vars must be distinct");
        let (_, expected, _) = bindings.iter().find(|(binding, _, _)| binding == name)
            .expect("returned Var has a staging binding");
        let actual = lowerer.infer_expr_type(value).unwrap();
        assert_eq!(&actual, expected, "returned Var has its registered type");
    }
}

fn error_argument_staging_array_read_expected(
    index_value: f64,
    receiver_name: &str,
    offset_name: &str,
) -> HirExpr {
    let array = HirType::Array(Box::new(HirType::F64));
    let optional = HirType::Optional(Box::new(HirType::F64));
    let receiver = HirExpr::Var(receiver_name.into());
    let offset = HirExpr::Var(offset_name.into());
    let absent = HirExpr::OptionalNone(HirType::F64);
    let present = HirExpr::OptionalSome(Box::new(HirExpr::TypedIndex(
        Box::new(receiver.clone()), Box::new(offset.clone()), HirType::F64,
    )), HirType::F64);
    let slot_state = HirExpr::Call(Box::new(HirExpr::Var("__thaw_array_index_state".into())),
        vec![receiver.clone(), offset.clone()]);
    let present_if_slot = HirExpr::Conditional(
        Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(slot_state),
            Box::new(HirExpr::Lit(HirLit::F64(1.0))))),
        Box::new(present), Box::new(absent.clone()), optional.clone());
    let present_if_in_bounds = HirExpr::Conditional(
        Box::new(HirExpr::BinOp(BinOp::Lt, Box::new(offset.clone()),
            Box::new(HirExpr::ArrayLen(Box::new(receiver.clone()))))),
        Box::new(present_if_slot), Box::new(absent.clone()), optional.clone());
    let present_if_nonnegative = HirExpr::Conditional(
        Box::new(HirExpr::BinOp(BinOp::GtEq, Box::new(offset.clone()),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))))),
        Box::new(present_if_in_bounds), Box::new(absent.clone()), optional.clone());
    let present_if_integer = HirExpr::Conditional(
        Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(offset.clone()),
            Box::new(HirExpr::Call(Box::new(HirExpr::Var("__thaw_math_trunc".into())),
                vec![offset])))),
        Box::new(present_if_nonnegative), Box::new(absent), optional.clone());
    let offset_wrapper = HirExpr::Call(Box::new(HirExpr::Lambda(
        vec![HirParam { name: receiver_name.into(), ty: array.clone() }],
        vec![HirParam { name: offset_name.into(), ty: HirType::F64 }],
        optional.clone(), Box::new(present_if_integer))),
        vec![HirExpr::Lit(HirLit::F64(index_value))]);
    HirExpr::Call(Box::new(HirExpr::Lambda(Vec::new(),
        vec![HirParam { name: receiver_name.into(), ty: array }],
        optional, Box::new(offset_wrapper))),
        vec![error_argument_staging_call("error_stage_array")])
}

#[test]
fn error_argument_staging_keeps_all_raw_values_once() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(error_stage_number(), error_stage_string(), error_stage_object(), error_stage_bytes(), error_stage_number(), error_stage_string())");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_error_constructor_arguments(&args, "SuppressedError").unwrap();
        let types = [HirType::F64, HirType::Str,
            HirType::Object(vec![("field".into(), HirType::F64)]),
            HirType::Array(Box::new(HirType::F64)), HirType::F64, HirType::Str];
        let calls = ["error_stage_number", "error_stage_string", "error_stage_object",
            "error_stage_bytes", "error_stage_number", "error_stage_string"];
        assert_eq!(values.len(), 6);
        assert_eq!(bindings.len(), 6);
        for i in 0..6 {
            assert_eq!(bindings[i].1, types[i], "inferred storage type {i}");
            assert_eq!(bindings[i].2, error_argument_staging_call(calls[i]));
            assert_eq!(values[i], HirExpr::Var(bindings[i].0.clone()));
        }
        assert!(values.iter().all(|value| matches!(value, HirExpr::Var(_))));
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);
    });
}

#[test]
fn error_argument_staging_flattens_literal_spreads_in_order() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(error_stage_number(), ...[error_stage_number(), 7, undefined, , error_stage_string()], ...[], ...[false, null], error_stage_string())");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_error_constructor_arguments(&args, "SuppressedError").unwrap();
        let types = [HirType::F64, HirType::F64, HirType::F64, HirType::Undefined,
            HirType::Undefined, HirType::Str, HirType::Bool, HirType::Null, HirType::Str];
        let inits = [error_argument_staging_call("error_stage_number"),
            error_argument_staging_call("error_stage_number"), HirExpr::Lit(HirLit::F64(7.0)),
            HirExpr::Lit(HirLit::Undefined), HirExpr::Lit(HirLit::ArrayHole),
            error_argument_staging_call("error_stage_string"), HirExpr::Lit(HirLit::Bool(false)),
            HirExpr::Lit(HirLit::Null), error_argument_staging_call("error_stage_string")];
        assert_eq!(values.len(), 9);
        assert_eq!(bindings.len(), 9);
        for i in 0..9 {
            assert_eq!(bindings[i].1, types[i]);
            assert_eq!(bindings[i].2, inits[i]);
            assert_eq!(values[i], HirExpr::Var(bindings[i].0.clone()));
        }
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);
    });
}

#[test]
fn error_argument_staging_snapshots_tuple_members_before_next_argument() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(...error_stage_tuple(), error_stage_number())");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_error_constructor_arguments(&args, "SuppressedError").unwrap();
        assert_eq!(values.len(), 3);
        assert_eq!(bindings.len(), 4);
        assert_eq!(bindings[0].1, HirType::Tuple(vec![HirType::F64, HirType::Str]));
        assert_eq!(bindings[0].2, error_argument_staging_call("error_stage_tuple"));
        for (i, ty) in [HirType::F64, HirType::Str].iter().enumerate() {
            assert_eq!(bindings[i + 1].1, *ty);
            assert_eq!(bindings[i + 1].2, HirExpr::TypedIndex(
                Box::new(HirExpr::Var(bindings[0].0.clone())),
                Box::new(HirExpr::Lit(HirLit::F64(i as f64))), ty.clone()));
            assert_eq!(values[i], HirExpr::Var(bindings[i + 1].0.clone()));
        }
        assert_eq!(bindings[3].1, HirType::F64);
        assert_eq!(bindings[3].2, error_argument_staging_call("error_stage_number"));
        assert_eq!(values[2], HirExpr::Var(bindings[3].0.clone()));
        assert!(values.iter().all(|value| matches!(value, HirExpr::Var(_))));
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);
    });
}

#[test]
fn error_argument_staging_evaluates_empty_tuple_and_extras() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(...error_stage_empty_tuple(), error_stage_number(), ...[error_stage_string()])");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_error_constructor_arguments(&args, "SuppressedError").unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(bindings.len(), 3);
        assert_eq!(bindings[0].1, HirType::Tuple(Vec::new()));
        assert_eq!(bindings[0].2, error_argument_staging_call("error_stage_empty_tuple"));
        assert_eq!(bindings[1].2, error_argument_staging_call("error_stage_number"));
        assert_eq!(bindings[2].2, error_argument_staging_call("error_stage_string"));
        let wrapped = lowerer.wrap_call_argument_bindings(values[0].clone(), &bindings).unwrap();
        let mut current = &wrapped;
        for (name, ty, source) in &bindings {
            let HirExpr::Call(callee, args) = current else { panic!("expected binding call"); };
            assert_eq!(args, &vec![source.clone()]);
            let HirExpr::Lambda(_, params, result_type, body) = callee.as_ref() else { panic!("expected lambda"); };
            assert_eq!(params.len(), 1);
            assert_eq!(&params[0].name, name);
            assert_eq!(&params[0].ty, ty);
            assert_eq!(result_type, &HirType::F64);
            current = body.as_ref();
        }
        assert_eq!(current, &values[0]);
    });
}

#[test]
fn error_argument_staging_preserves_reference_and_union_representations() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(error_stage_object(), error_stage_json(), error_stage_js(), error_stage_carrier(), ...error_stage_representation_tuple())");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_error_constructor_arguments(&args, "SuppressedError").unwrap();
        let object = HirType::Object(vec![("field".into(), HirType::F64)]);
        let carrier = crate::caught_exception_carrier_type();
        let tuple_type = HirType::Tuple(vec![object.clone(), HirType::Json, HirType::JsValue, carrier.clone()]);
        assert_eq!(values.len(), 8);
        assert_eq!(bindings.len(), 9);
        let raw_types = [object.clone(), HirType::Json, HirType::JsValue, carrier.clone()];
        let raw_calls = ["error_stage_object", "error_stage_json", "error_stage_js", "error_stage_carrier"];
        for i in 0..4 {
            assert_eq!(bindings[i].1, raw_types[i]);
            assert_eq!(bindings[i].2, error_argument_staging_call(raw_calls[i]));
            assert_eq!(values[i], HirExpr::Var(bindings[i].0.clone()));
        }
        assert_eq!(bindings[4].1, tuple_type);
        assert_eq!(bindings[4].2, error_argument_staging_call("error_stage_representation_tuple"));
        for (i, ty) in [object, HirType::Json, HirType::JsValue, carrier].iter().enumerate() {
            let slot = i + 5;
            assert_eq!(bindings[slot].1, *ty);
            assert_eq!(bindings[slot].2, HirExpr::TypedIndex(
                Box::new(HirExpr::Var(bindings[4].0.clone())),
                Box::new(HirExpr::Lit(HirLit::F64(i as f64))), ty.clone()));
            assert_eq!(values[i + 4], HirExpr::Var(bindings[slot].0.clone()));
        }
        assert!(values.iter().all(|value| matches!(value, HirExpr::Var(_))));
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);
    });
}

#[test]
fn error_argument_staging_wrapper_precedes_message_work() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(error_stage_number(), ...error_stage_tuple(), error_stage_string())");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, mut bindings) = lowerer.lower_error_constructor_arguments(&args, "SuppressedError").unwrap();
        assert_eq!(values.len(), 4);
        assert_eq!(bindings.len(), 5);
        assert_eq!(bindings[0].1, HirType::F64);
        assert_eq!(bindings[0].2, error_argument_staging_call("error_stage_number"));
        assert_eq!(bindings[1].1, HirType::Tuple(vec![HirType::F64, HirType::Str]));
        assert_eq!(bindings[1].2, error_argument_staging_call("error_stage_tuple"));
        for (i, ty) in [HirType::F64, HirType::Str].iter().enumerate() {
            assert_eq!(bindings[i + 2].1, *ty);
            assert_eq!(bindings[i + 2].2, HirExpr::TypedIndex(
                Box::new(HirExpr::Var(bindings[1].0.clone())),
                Box::new(HirExpr::Lit(HirLit::F64(i as f64))), ty.clone()));
            assert_eq!(values[i + 1], HirExpr::Var(bindings[i + 2].0.clone()));
        }
        assert_eq!(bindings[4].1, HirType::Str);
        assert_eq!(bindings[4].2, error_argument_staging_call("error_stage_string"));
        assert_eq!(values[0], HirExpr::Var(bindings[0].0.clone()));
        assert_eq!(values[3], HirExpr::Var(bindings[4].0.clone()));
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);

        let message_name = "__test_message_work".to_string();
        let message = error_argument_staging_call("error_stage_message");
        lowerer.scope.insert(message_name.clone(), HirType::Str);
        bindings.push((message_name, HirType::Str, message.clone()));
        assert_eq!(bindings.len(), 6);
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);
        let wrapped = lowerer.wrap_call_argument_bindings(values[0].clone(), &bindings).unwrap();
        let mut current = &wrapped;
        for (name, ty, source) in &bindings {
            let HirExpr::Call(callee, args) = current else { panic!("message work missing from wrapper"); };
            assert_eq!(args, &vec![source.clone()]);
            let HirExpr::Lambda(_, params, result_type, body) = callee.as_ref() else { panic!("expected lambda"); };
            assert_eq!(params.len(), 1);
            assert_eq!(&params[0].name, name);
            assert_eq!(&params[0].ty, ty);
            assert_eq!(result_type, &HirType::F64);
            current = body.as_ref();
        }
        assert_eq!(current, &values[0]);
        assert_eq!(bindings.last().unwrap().2, message);
        for name in ["error_stage_number", "error_stage_tuple", "error_stage_string", "error_stage_message"] {
            assert_eq!(bindings.iter().filter(|(_, _, init)| *init == error_argument_staging_call(name)).count(), 1, "{name}");
        }
    });
}

#[test]
fn existing_native_spread_staging_mode_false_is_unchanged() {
    let signatures = error_argument_staging_signatures();
    let args = error_argument_staging_args("sink(error_stage_number(), ...[1, , 3], ...error_stage_tuple(), ...error_stage_empty_tuple(), ...[])");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_native_spread_values(&args, "native control").unwrap();
        assert_eq!(bindings.len(), 3);
        assert_eq!(bindings[0].1, HirType::F64);
        assert_eq!(bindings[0].2, error_argument_staging_call("error_stage_number"));
        assert_eq!(bindings[1].1, HirType::Tuple(vec![HirType::F64, HirType::Str]));
        assert_eq!(bindings[1].2, error_argument_staging_call("error_stage_tuple"));
        assert_eq!(bindings[2].1, HirType::Tuple(Vec::new()));
        assert_eq!(bindings[2].2, error_argument_staging_call("error_stage_empty_tuple"));
        assert_eq!(values, vec![
            HirExpr::Var(bindings[0].0.clone()),
            HirExpr::Lit(HirLit::F64(1.0)), HirExpr::Lit(HirLit::ArrayHole),
            HirExpr::Lit(HirLit::F64(3.0)),
            HirExpr::TypedIndex(Box::new(HirExpr::Var(bindings[1].0.clone())),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))), HirType::F64),
            HirExpr::TypedIndex(Box::new(HirExpr::Var(bindings[1].0.clone())),
                Box::new(HirExpr::Lit(HirLit::F64(1.0))), HirType::Str),
        ]);
    });

    let args = error_argument_staging_args("sink(...[], (n) => n, (s) => s)");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let number_fn = HirType::Function(vec![HirType::F64], Box::new(HirType::F64));
        let string_fn = HirType::Function(vec![HirType::Str], Box::new(HirType::Str));
        let expected = [HirType::Tuple(Vec::new()), number_fn.clone()];
        let (values, bindings) = lowerer.lower_native_spread_values_with_expected(
            &args, "native expected", &expected, Some(&string_fn)).unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(bindings.len(), 2);
        assert_eq!(bindings[0].1, number_fn);
        assert_eq!(bindings[0].2, HirExpr::Lambda(Vec::new(), vec![HirParam {
            name: "n".into(), ty: HirType::F64,
        }], HirType::F64, Box::new(HirExpr::EvalThen(Box::new(HirExpr::Lit(HirLit::Str(format!("{}\u{1}0\u{1}0\u{1}\u{1}\u{1}", crate::USER_FN_MARK)))), Box::new(HirExpr::Var("n".into()))))));
        assert_eq!(bindings[1].1, string_fn);
        assert_eq!(bindings[1].2, HirExpr::Lambda(Vec::new(), vec![HirParam {
            name: "s".into(), ty: HirType::Str,
        }], HirType::Str, Box::new(HirExpr::EvalThen(Box::new(HirExpr::Lit(HirLit::Str(format!("{}\u{1}0\u{1}0\u{1}\u{1}\u{1}", crate::USER_FN_MARK)))), Box::new(HirExpr::Var("s".into()))))));
        assert_eq!(values[0], HirExpr::Var(bindings[0].0.clone()));
        assert_eq!(values[1], HirExpr::Var(bindings[1].0.clone()));
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);
    });

    let args = error_argument_staging_args("sink(error_stage_array()[0], ...[error_stage_array()[1]])");
    with_error_argument_staging_lowerer(&signatures, |lowerer| {
        let (values, bindings) = lowerer.lower_native_spread_array_values(&args, "native array-read").unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(bindings.len(), 2);
        let optional = HirType::Optional(Box::new(HirType::F64));
        assert_eq!(bindings[0].1, optional);
        assert_eq!(bindings[1].1, optional);
        assert_eq!(bindings[0].0, "__thaw_native_arg_2");
        assert_eq!(bindings[1].0, "__thaw_native_arg_5");
        assert_eq!(bindings[0].2, error_argument_staging_array_read_expected(
            0.0, "__thaw_index_receiver_0", "__thaw_index_offset_1"));
        assert_eq!(bindings[1].2, error_argument_staging_array_read_expected(
            1.0, "__thaw_index_receiver_3", "__thaw_index_offset_4"));
        assert_eq!(values[0], HirExpr::Var(bindings[0].0.clone()));
        assert_eq!(values[1], HirExpr::Var(bindings[1].0.clone()));
        assert_error_argument_staging_fresh_vars(lowerer, &values, &bindings);

        let literal_args = error_argument_staging_args("sink(error_stage_number(), ...[2, ,])");
        let (literal_values, literal_bindings) = lowerer.lower_native_spread_array_values(
            &literal_args, "native array-read literal").unwrap();
        assert_eq!(literal_bindings.len(), 1);
        assert_eq!(literal_bindings[0].1, HirType::F64);
        assert_eq!(literal_bindings[0].2, error_argument_staging_call("error_stage_number"));
        assert_eq!(literal_values, vec![HirExpr::Var(literal_bindings[0].0.clone()),
            HirExpr::Lit(HirLit::F64(2.0)), HirExpr::Lit(HirLit::ArrayHole)]);
    });
}

#[test]
fn error_argument_staging_retains_existing_spread_admission() {
    let signatures = error_argument_staging_signatures();
    for (source, label, source_type) in [
        ("sink(...error_stage_array())", "array control", "Array(F64)"),
        ("sink(...error_stage_json())", "json control", "Json"),
        ("sink(...error_stage_js())", "js control", "JsValue"),
        ("sink(...error_stage_function())", "function control", "Function([], F64)"),
    ] {
        let args = error_argument_staging_args(source);
        let error_only = with_error_argument_staging_lowerer(&signatures, |lowerer|
            lowerer.lower_error_constructor_arguments(&args, label).unwrap_err());
        let generic = with_error_argument_staging_lowerer(&signatures, |lowerer|
            lowerer.lower_native_spread_values(&args, label).unwrap_err());
        let expected = format!("{label} spread source must have statically known tuple length, got {source_type}");
        assert_eq!(error_only, generic, "inherited admission for {source}");
        assert_eq!(error_only, expected, "baseline diagnostic for {source}");
    }
}

/// `(b as T).m()` and `b!.m()` on a `T | null` receiver lower the method call natively
/// (the cast/assertion removes the null from the static type), for every native
/// collection receiver.
#[test]
fn member_calls_through_nullable_casts_and_assertions_stay_native() {
    for (ty, value, call) in [
        ("Map<number, string>", "new Map<number, string>([[1, \"a\"]])", "clear()"),
        ("Map<number, string>", "new Map<number, string>([[1, \"a\"]])", "get(1)"),
        ("Set<number>", "new Set<number>([1, 2])", "has(1)"),
        ("WeakMap<object, number>", "new WeakMap<object, number>()", "has({})"),
        ("WeakSet<object>", "new WeakSet<object>()", "has({})"),
    ] {
        for receiver in [format!("(b as {ty})"), "b!".to_string()] {
            let source = format!(
                "function flip(): boolean {{ return true; }}
                function main(): void {{
                    const b: {ty} | null = flip() ? {value} : null;
                    console.log({receiver}.{call});
                }}"
            );
            let text = format!("{:?}", lower(&source).functions);
            assert!(!text.contains("unsupported"), "{receiver}.{call}:\n{text}");
        }
    }
}

/// A `Buffer | null` / `Uint8Array | null` union keeps its Bytes payload: the cast reads the
/// bytes, so the method call is typed against `Bytes`, not `Array(F64)`.
#[test]
fn byte_receivers_through_nullable_casts_keep_bytes_identity() {
    for (ty, value) in [
        ("Buffer", "Buffer.from([1, 2, 3, 250])"),
        ("Uint8Array", "new Uint8Array([1, 2, 3, 250])"),
    ] {
        for receiver in [format!("(b as {ty})"), "b!".to_string()] {
            let source = format!(
                "function flip(): boolean {{ return true; }}
                function main(): void {{
                    const b: {ty} | null = flip() ? {value} : null;
                    console.log({receiver}.length);
                    console.log({receiver}.includes(2));
                    console.log({receiver}.join(\"-\"));
                }}"
            );
            // Lowering must succeed (the Bytes payload is not lost to `Array(F64)` in the union);
            // `includes` on a byte receiver dispatches to the byte runtime, not the number-array one.
            let text = format!("{:?}", lower(&source).functions);
            assert!(text.contains("__thaw_bytes_index_of"), "{receiver}:\n{text}");
        }
    }
}

/// `ArrayBuffer.isView(x)` used to fail to compile on the AOT typed lane ("call to unknown
/// function `ArrayBuffer.isView`") because `static_builtins` never routed it. Every operand
/// type must now lower: static byte values and static non-view values fold to a constant
/// (after evaluating the operand), while `any` / `JsValue` operands ask the live engine.
#[test]
fn lowers_array_buffer_is_view_for_every_operand_type() {
    let program = lower(
        r#"
        declare function raw(): Buffer;
        declare function wrap(): any;
        declare function live(): JsValue;
        declare function either(): any | number;
        function main(): void {
            console.log(ArrayBuffer.isView(either()));
            const buffer = raw();
            const array = new ArrayBuffer(8);
            console.log(ArrayBuffer.isView(buffer), ArrayBuffer.isView(array));
            console.log(ArrayBuffer.isView(42), ArrayBuffer.isView("text"), ArrayBuffer.isView([1, 2]));
            console.log(ArrayBuffer.isView(null), ArrayBuffer.isView(undefined), ArrayBuffer.isView({ a: 1 }));
            console.log(ArrayBuffer.isView(wrap()), ArrayBuffer.isView(live()));
            console.log(ArrayBuffer.isView());
        }
        "#,
    );
    let body = format!("{:?}", program.functions[0].body);
    assert!(!body.contains("unknown function"), "{body}");
    assert!(body.contains("__thaw_is_view_dynamic_value"), "a dynamic operand must ask the live engine");
}

/// A `Json`-typed `any` operand may be a Buffer wrapper (`{type:'Buffer',data:[...]}`) or a
/// live handle placeholder; both must be routed through the existing Json helpers, not
/// folded to a constant `false`.
#[test]
fn array_buffer_is_view_json_operand_checks_buffer_shape_and_live_handles() {
    let program = lower(
        r#"
        declare function wrap(): any;
        function main(): void {
            console.log(ArrayBuffer.isView(wrap()));
        }
        "#,
    );
    let body = format!("{:?}", program.functions[0].body);
    assert!(body.contains("__thaw_json_is_buffer"), "{body}");
    assert!(body.contains("__thaw_js_handle_id__"), "{body}");
}

// Pins (passing before and after the fix): a tag with a rest parameter receives every substitution,
// packed after the strings array, and a fixed-parameter tag still takes only its declared count.
#[test]
fn tagged_template_passes_every_value_to_a_rest_parameter_tag() {
    let program = lower(
        r#"function tag(strings: TemplateStringsArray, ...params: any[]): string { return String(params.length); }
        function main(): void { console.log(tag`a${1}b${"x"}c`); }"#,
    );
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("ArrayLit([Call("), "{body}");
    assert!(body.contains("Lit(F64(1.0))") && body.contains("Lit(Str(\"x\"))"), "{body}");
    assert!(!body.contains("__thaw_template_arg_"), "{body}");
}

#[test]
fn tagged_template_with_fixed_parameters_keeps_the_declared_count() {
    let program = lower(
        r#"function tag(strings: TemplateStringsArray, value: number): string { return String(value); }
        function main(): void { console.log(tag`a${21}b${1}c`); }"#,
    );
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let body = format!("{:?}", main.body);
    assert!(body.contains("Let(\"__thaw_template_arg_"), "{body}");
    assert!(body.contains("Var(\"__thaw_template_arg_"), "{body}");
}

#[test]
fn implicit_any_object_literal_that_gains_a_property_later_is_a_growable_any() {
    // JavaScript entries: `const h = {a: 1}; h.b = 2` is legal; a fixed record could not grow.
    let source = r#"
        function main(): void {
            const h = { "content-type": "x" };
            h.authorization = "Basic";
            const keep = { a: 1 };
            keep.a = 2;
        }
        "#;
    let module = thaw_parser::parse_typescript(source).expect("parse error");
    crate::set_implicit_any(true);
    let grown = lower_module(&module);
    crate::set_implicit_any(false);
    grown.expect("a literal gaining a property lowers as any");
    // Outside implicit-any (typed TypeScript) the same assignment is still an error.
    let module = thaw_parser::parse_typescript(source).expect("parse error");
    assert!(lower_module(&module).is_err());
}

#[test]
fn top_level_const_arrow_params_are_inferred_from_call_sites_in_js_programs() {
    let module = thaw_parser::parse_typescript(
        "const sq = (x) => x * x; function main(): void { console.log(sq(4)); }",
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    let program = result.expect("lowers");
    let sq = program.functions.iter().find(|f| f.name == "sq").expect("sq is a function declaration");
    assert_eq!(sq.params[0].ty, HirType::F64);
}

#[test]
fn js_parameters_fed_both_live_and_plain_values_stay_any() {
    // A `JsValue` parameter would convert every plain `any` caller into a new live handle that nothing releases.
    let module = thaw_parser::parse_typescript(
        "function take(v) {} function main(): void { const plain: any = JSON.parse('1'); take(plain); \
         const live: JsValue = retainDynamicJson({}); take(live); }",
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    let program = result.expect("lowers");
    let take = program.functions.iter().find(|f| f.name == "take").expect("take is a function");
    assert_eq!(take.params[0].ty, HirType::Json);
}

#[test]
fn js_default_typed_parameters_widen_only_for_another_type_or_unseen_callers() {
    let module = thaw_parser::parse_typescript(
        r#"
        function same(n = 1) { return n * 2; }
        function text(s = "a") { return s; }
        function other(n = 1) { return n; }
        function held(n = 1) { return n; }
        function main(): void {
            console.log(same(), same(2), same(undefined), text("b"), other(null));
            const h = held;
        }
        "#,
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    let program = result.expect("lowers");
    let param = |name: &str| program.functions.iter().find(|f| f.name == name).unwrap().params[0].ty.clone();
    let is = |name: &str, ty: HirType| param(name) == ty || param(name) == HirType::Optional(Box::new(ty));
    // uniformly typed and only called directly: the native type stays
    assert!(is("same", HirType::F64), "{:?}", param("same"));
    assert!(is("text", HirType::Str), "{:?}", param("text"));
    assert!(is("other", HirType::Json), "{:?}", param("other"));
    assert!(is("held", HirType::Json), "{:?}", param("held"));
    // the body of the widened one applies the default without converting back to `number`
    let other = program.functions.iter().find(|f| f.name == "other").unwrap();
    assert!(!format!("{:?}", other.body).contains("JsonToNumber"), "{:?}", other.body);
}

#[test]
fn truthy_narrowed_nullable_regex_match_member_reads_groups() {
    let program = lower(
        r#"function f(re: RegExp, s: string, ok: boolean): string {
            const m = ok && re.exec(s);
            if (m) { const g = m.groups; return g ? "g" : "none"; }
            return "none";
        }
        function main(): void { console.log(f(/(?<id>\d+)/, "ab12", true)); }"#,
    );
    let f = program.functions.iter().find(|f| f.name == "f").unwrap();
    assert!(format!("{:?}", f.body).contains("__thaw_regex_exec_groups"));
}

#[test]
fn self_recursive_untyped_arrow_is_any_typed_in_implicit_any_programs() {
    let module = thaw_parser::parse_typescript(
        "function main(): void { const run = (i) => (i < 3 ? run(i + 1) + 1 : 0); console.log(run(0)); }",
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    result.expect("recursive untyped arrow lowers");
}

#[test]
fn any_typed_index_into_a_typed_array_is_converted_to_a_number() {
    let module = thaw_parser::parse_typescript(
        "function main(): void { const a = [10, 20]; const at = (i) => a[i]; console.log(at(1)); }",
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    result.expect("any index lowers");
}

#[test]
fn conditional_joining_a_live_any_call_with_a_record_union_becomes_any() {
    let module = thaw_parser::parse_typescript(
        r#"function main(): void {
            const mw = [(x) => x + 1];
            const fin = (n) => (n > 0 ? { status: 200, body: 1 } : { status: 404, body: null });
            const run = (i) => (i < mw.length ? mw[i](i) : fin(i));
            console.log(run(0));
        }"#,
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    result.expect("conditional lowers");
}

#[test]
fn escaping_record_binding_becomes_an_any_reference_in_js_programs() {
    let module = thaw_parser::parse_typescript(
        "function main(): void { const mw = [(c, n) => { c.t.push(1); return n(); }]; const ctx = { t: [] }; \
         console.log(mw[0](ctx, () => 1)); }",
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let program = lower_module(&module);
    crate::set_implicit_any(false);
    let program = program.expect("lowers");
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").unwrap().body);
    assert!(main.contains("Let(\"ctx\", Json"), "{main}");
}

#[test]
fn exec_on_an_any_regexp_keeps_groups_index_and_input_on_a_prototype_record() {
    let module = thaw_parser::parse_typescript(
        "function main(): void { const a = []; a.push({ re: /(?<id>\\d+)/ }); const m = a[0].re.exec('ab12'); console.log(m.groups.id, m.index); }",
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let program = lower_module(&module);
    crate::set_implicit_any(false);
    let program = program.expect("lowers");
    let main = format!("{:?}", program.functions.iter().find(|f| f.name == "main").unwrap().body);
    assert!(main.contains("__thaw_json_set_prototype"), "{main}");
}

#[test]
fn a_recursive_back_edge_equals_its_one_level_unrolled_layout() {
    let key = crate::new_recursive_key("Node");
    let node = HirType::Object(vec![
        ("next".to_string(), HirType::Function(Vec::new(), Box::new(HirType::Recursive(key.clone())))),
        ("value".to_string(), HirType::F64),
    ]);
    crate::register_recursive_layout(&key, node.clone());
    let unrolled = HirType::Object(vec![
        ("next".to_string(), HirType::Function(Vec::new(), Box::new(node.clone()))),
        ("value".to_string(), HirType::F64),
    ]);
    assert!(node.same_modulo_recursive(&unrolled));
    assert!(unrolled.same_modulo_recursive(&node));
    let other = HirType::Object(vec![("value".to_string(), HirType::Str)]);
    assert!(!node.same_modulo_recursive(&other));
}

#[test]
fn a_back_edge_behind_a_method_is_reached_and_an_unrolled_layout_finds_its_key() {
    let key = crate::new_recursive_key("Chain");
    let node = HirType::Object(vec![
        ("chain_next".to_string(), HirType::Function(Vec::new(), Box::new(HirType::Recursive(key.clone())))),
        ("chain_value".to_string(), HirType::F64),
    ]);
    crate::register_recursive_layout(&key, node.clone());
    // `contains_recursive` only looks through value wrappers; the method result is reached deeper.
    assert!(!node.contains_recursive());
    assert!(node.reaches_recursive());
    assert!(!HirType::Object(vec![("chain_value".to_string(), HirType::F64)]).reaches_recursive());
    let unrolled = HirType::Object(vec![
        ("chain_next".to_string(), HirType::Function(Vec::new(), Box::new(node.clone()))),
        ("chain_value".to_string(), HirType::F64),
    ]);
    assert_eq!(crate::recursive_key_for_layout(&node), Some(key.clone()));
    assert_eq!(crate::recursive_key_for_layout(&unrolled), Some(key));
}

#[test]
fn an_unrolled_copy_of_a_recursive_layout_folds_back_and_hashes_like_the_back_edge() {
    let key = crate::new_recursive_key("Fold");
    let method = |ret: HirType| ("fold_next".to_string(), HirType::Function(vec![HirType::F64], Box::new(ret)));
    let layout = HirType::Object(vec![method(HirType::Recursive(key.clone())), ("fold_n".to_string(), HirType::F64)]);
    crate::register_recursive_layout(&key, layout.clone());
    let unrolled = HirType::Object(vec![method(layout.clone()), ("fold_n".to_string(), HirType::F64)]);
    assert_eq!(crate::recursive_key_for_unrolled(&layout), Some(key.clone()));
    assert_eq!(crate::recursive_key_for_unrolled(&unrolled), Some(key.clone()));
    // A class instance keeps its own layout.
    let class = HirType::Object(vec![("__thaw_class_identity_\u{1e}K".to_string(), HirType::Bool)]);
    assert_eq!(crate::recursive_key_for_unrolled(&class), None);
    // The token of a holder is the same whether it holds the layout inline or as its back-edge.
    let inline = [("holder".to_string(), unrolled)];
    let folded = [("holder".to_string(), HirType::Recursive(key))];
    assert_eq!(crate::native_object_layout_token(&inline), crate::native_object_layout_token(&folded));
}

#[test]
fn folding_unrolled_layouts_keeps_the_token_and_shrinks_the_type() {
    let key = crate::new_recursive_key("Shrink");
    let method = |ret: HirType| ("shrink_next".to_string(), HirType::Function(vec![HirType::F64], Box::new(ret)));
    let layout = HirType::Object(vec![method(HirType::Recursive(key.clone())), ("shrink_n".to_string(), HirType::F64)]);
    crate::register_recursive_layout(&key, layout.clone());
    let deep = HirType::Object(vec![method(HirType::Object(vec![method(layout.clone()), ("shrink_n".to_string(), HirType::F64)])), ("shrink_n".to_string(), HirType::F64)]);
    let mut folded = deep.clone();
    crate::fold_unrolled_layouts(&mut folded);
    assert!(format!("{folded:?}").len() < format!("{deep:?}").len());
    let (HirType::Object(a), HirType::Object(b)) = (&deep, &folded) else { unreachable!() };
    assert_eq!(crate::native_object_layout_token(a), crate::native_object_layout_token(b));
}

#[test]
fn a_native_layout_token_is_a_field_wise_prefix_that_tells_types_apart() {
    let one = vec![("a".to_string(), HirType::F64)];
    let two = vec![("a".to_string(), HirType::F64), ("b".to_string(), HirType::Str)];
    let other = vec![("a".to_string(), HirType::Str), ("b".to_string(), HirType::Str)];
    let (short, long, different) = (
        crate::native_object_layout_token(&one),
        crate::native_object_layout_token(&two),
        crate::native_object_layout_token(&other),
    );
    // A complete expected layout is a byte prefix of a wider allocation's layout ...
    assert!(long.starts_with(&short));
    // ... only when the preceding field name and type match, and the token is stable.
    assert!(!different.starts_with(&short));
    assert_eq!(long, crate::native_object_layout_token(&two));
    // A huge unrolled type still gives a short token.
    let mut nested = HirType::F64;
    for _ in 0..8 {
        nested = HirType::Object(vec![("x".to_string(), nested.clone()), ("y".to_string(), nested)]);
    }
    assert!(crate::native_object_layout_token(&[("n".to_string(), nested)]).len() < 200);
}

#[test]
fn a_const_captured_by_a_wrapped_callback_in_its_own_initializer_lowers() {
    let program = lower(
        r#"
        function wrap(fn: (...a: any[]) => any): any { return fn; }
        function run(cb: any): number { return 1; }
        function main(): void {
            const n = run(wrap(() => n));
            console.log(n);
        }
        "#,
    );
    assert!(program.functions.iter().any(|function| function.name == "main"));
}

#[test]
fn js_mixed_literals_used_as_arrays_and_empty_reduce_seeds_are_any_arrays() {
    let module = thaw_parser::parse_typescript(
        r#"
        const sizes = [1, "a"];
        function main(): void {
            const parameters = [true, 0, 2];
            parameters.pop();
            for (const size of sizes) console.log(size);
            console.log(["a"].reduce((all, e) => all.concat(e), []));
        }
        "#,
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    result.expect("lowers as any arrays");
    // Typed TypeScript keeps the tuple, which has no `.pop()`.
    assert!(lower_module(&module).is_err());
}

#[test]
fn js_variables_that_change_kind_are_any() {
    let module = thaw_parser::parse_typescript(
        r#"
        let joined = ["a"];
        joined = joined.join("-");
        function main(): void {
            let data = ["x"];
            data = data.join("+");
            console.log(joined, data);
        }
        "#,
    )
    .expect("parse error");
    crate::set_implicit_any(true);
    let result = lower_module(&module);
    crate::set_implicit_any(false);
    result.expect("lowers as any");
    // Typed TypeScript keeps the array type.
    assert!(lower_module(&module).is_err());
}

#[test]
fn an_any_use_of_a_native_record_method_result_keeps_the_record_native() {
    let program = lower(
        r#"
        interface Box { get: () => number; size: number; }
        declare function make(): Box;
        function main(): void {
            const box = make();
            const value: any = box.get();
            console.log(value, box.size);
        }
        "#,
    );
    let main = program.functions.iter().find(|function| function.name == "main").unwrap();
    let binding = main.body.iter().find_map(|statement| match statement {
        HirStmt::Let(name, ty, _) if name.starts_with("box") => Some(ty.clone()),
        _ => None,
    });
    assert!(matches!(binding, Some(HirType::Object(_))), "{binding:?}");
}
