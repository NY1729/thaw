#[test]
fn a_referenced_handler_is_an_ordinary_function_and_an_unreferenced_one_the_lambda_entry() {
    let dir = std::env::temp_dir().join(format!("thaw referenced handler {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let lambda = |source: &str| {
        std::fs::write(&entry, source).unwrap();
        let module = module_graph::bundle(
            &entry,
            source,
            &std::collections::HashMap::new(),
            &std::collections::HashMap::new(),
            &std::collections::HashMap::new(),
            &std::collections::HashMap::new(),
        )
        .unwrap();
        let program = thaw_hir::lower_module(&module).unwrap();
        program.functions.iter().any(|function| function.name == "handler")
    };
    let declared = "function handler(event: string): string { return event; }\n";
    for ordinary in ["console.log(handler('a'));", "const all = [handler];", "const o = { handler };"] {
        assert!(!lambda(&format!("{declared}{ordinary}")), "{ordinary}");
    }
    for entry_point in [
        "",
        "export default handler;",
        "function on(handler: number): number { return handler; }",
        "const run = () => { const handler = 1; return handler; };",
    ] {
        assert!(lambda(&format!("{declared}{entry_point}")), "{entry_point}");
    }
    assert!(lambda("function handler(event: string): string { return event === '' ? event : handler(''); }"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn preserves_local_function_overloads_while_renaming_modules() {
    let dir = std::env::temp_dir().join(format!("thaw overload module {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"
        function label(value: number): string;
        function label(value: string): string;
        function label(value: number | string): string {
            return typeof value === "number" ? "n:" + String(value) : "s:" + value;
        }
        function main(): void { console.log(label(4), label("x")); }
    "#;
    std::fs::write(&entry, source).unwrap();
    let module = module_graph::bundle(
        &entry,
        source,
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    thaw_hir::lower_module(&module).unwrap();
}

#[test]
fn create_require_literal_calls_are_external_dependencies() {
    let dir = std::env::temp_dir().join(format!("thaw create require {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = "import { createRequire } from 'node:module'; const require = createRequire(import.meta.url); const path = require('node:path');";
    std::fs::write(&entry, source).unwrap();
    let dependencies = module_graph::external_specifiers(&entry, source).unwrap();
    assert_eq!(
        dependencies
            .iter()
            .map(|(specifier, _)| specifier.as_str())
            .collect::<Vec<_>>(),
        vec!["node:module", "node:path"]
    );
}

#[test]
fn created_require_calls_preserve_live_results_and_binding_identity() {
    use swc_ecma_visit::{Visit, VisitWith};
    use thaw_parser::ast::{Callee, Expr};
    use std::collections::HashMap;

    #[derive(Default)]
    struct Calls {
        helper: Vec<(String, String)>,
        raw_r: usize,
        resolve: usize,
        side_effect: usize,
        properties: std::collections::HashSet<String>,
    }
    impl Visit for Calls {
        fn visit_member_expr(&mut self, member: &thaw_parser::ast::MemberExpr) {
            if matches!(member.obj.as_ref(), Expr::Ident(ident) if ident.sym.as_ref() == "__thawmod0_r") {
                if let thaw_parser::ast::MemberProp::Ident(property) = &member.prop {
                    self.properties.insert(property.sym.to_string());
                }
            }
            member.visit_children_with(self);
        }
        fn visit_call_expr(&mut self, call: &thaw_parser::ast::CallExpr) {
            if let Callee::Expr(callee) = &call.callee {
                match callee.as_ref() {
                    Expr::Ident(ident) if ident.sym.to_string().starts_with("__thawmod0_created_require_result") => {
                        let callable = call.args.first().and_then(|arg| match arg.expr.as_ref() {
                            Expr::Ident(ident) => Some(ident.sym.to_string()), _ => None,
                        }).unwrap_or_default();
                        let argument = call.args.get(1).map(|arg| match arg.expr.as_ref() {
                            Expr::Call(inner) => match &inner.callee {
                                Callee::Expr(callee) => match callee.as_ref() {
                                    Expr::Ident(ident) => ident.sym.to_string(), _ => String::new(),
                                }, _ => String::new(),
                            }, _ => String::new(),
                        }).unwrap_or_default();
                        self.helper.push((callable, argument));
                    }
                    Expr::Ident(ident) if matches!(ident.sym.as_ref(), "r" | "__thawmod0_r") => self.raw_r += 1,
                    Expr::Ident(ident) if ident.sym.to_string().ends_with("sideEffect") => self.side_effect += 1,
                    Expr::Member(member) if matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(prop) if prop.sym == *"resolve") => self.resolve += 1,
                    _ => {}
                }
            }
            call.visit_children_with(self);
        }
    }

    let dir = std::env::temp_dir().join(format!("thaw-created-require-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"
        import { createRequire as make } from 'node:module';
        import * as moduleApi from 'node:module';
        const r = make(import.meta.url);
        const created_require_result = 1;
        function callDynamicValueHandle(callable: unknown, args: unknown): string { return 'user binding'; }
        function sideEffect(): string { console.log('argument'); return 'dynamic-only'; }
        const dynamic = r(sideEffect());
        const nodeTty = r('node:tty');
        const bareTty = r('tty');
        const resolved = r.resolve('node:tty');
        const cache = r.cache;
        const addon = r.addon;
        const spreadArgs: [string] = ['tty'];
        const spreadResult = r(...spreadArgs);
        function shadow(r: (specifier: string) => string): string { return r('shadow'); }
        function shadowImport(make: (url: string) => (specifier: string) => unknown): unknown {
            const nested = make(import.meta.url);
            return nested('shadowed-import');
        }
        function nestedImmutable(): unknown {
            const nested = make(import.meta.url);
            return nested('nested-immutable-only');
        }
        function nestedMutable(): unknown {
            let nested = make(import.meta.url);
            return nested('mutable-only');
        }
        function nestedNamespace(): unknown {
            const local = moduleApi.createRequire(import.meta.url);
            return local('nested-namespace-only');
        }
        if (true) { var blockVar = make(import.meta.url); }
        blockVar('var-block-only');
        for (var forVar = make(import.meta.url); false;) { }
        forVar('var-for-only');
        function varAcrossBlocks(): unknown {
            { var siblingVar = make(import.meta.url); }
            { return siblingVar('var-sibling-only'); }
        }
        const namedFunction = function make(url: string): any {
            if (url === 'stop') return (specifier: string) => 'plain:' + specifier;
            const localRequire = make('stop');
            return localRequire('function-self-only');
        };
        const NamedClass = class make {
            method(): any {
                // @ts-ignore the named class self binding intentionally shadows the imported callable spelling.
                const localRequire = make('stop');
                return localRequire('class-self-only');
            }
        };
        let mutable = make(import.meta.url);
        mutable = make(import.meta.url);
        const reassigned = mutable('reassigned');
    "#;
    std::fs::write(&entry, source).unwrap();
    let external_exports = HashMap::from([(
        "node:module".to_string(),
        HashMap::from([("createRequire".to_string(), "__node_module_createRequire".to_string())]),
    )]);
    let module = module_graph::bundle(
        &entry, source, &external_exports, &Default::default(), &Default::default(), &Default::default(),
    ).unwrap();
    let mut calls = Calls::default();
    module.visit_with(&mut calls);
    assert_eq!(calls.helper.len(), 5, "named, namespace, and nested immutable created bindings use the live route");
    assert_eq!(calls.raw_r, 2, "the shadowing parameter and spread calls remain ordinary");
    assert_eq!(calls.resolve, 1, "property calls on the created require remain intact");
    assert!(calls.properties.contains("resolve") && calls.properties.contains("cache") && calls.properties.contains("addon"),
        "created-require property reads stay on the original function");
    assert_eq!(calls.side_effect, 1, "the nonliteral argument is evaluated once");
    assert!(calls.helper.iter().any(|(callable, argument)| callable == "__thawmod0_r" && argument == "__thawmod0_sideEffect"),
        "the live helper receives the created callable before the original argument expression");
    assert_eq!(calls.helper.iter().filter(|(callable, _)| callable == "nested").count(), 1,
        "the nested immutable local resolves through its lexical binding; the sibling mutable local does not route live values");
    assert!(module.body.iter().any(|item| format!("{item:?}").contains("__thawmod0_created_require_result_1")),
        "the generated helper avoids a user binding with its default name");
    assert!(module.body.iter().any(|item| format!("{item:?}").contains("callDynamicValueHandle")),
        "the private helper uses the existing live-value intrinsic after source renaming");
    assert!(module.body.iter().any(|item| format!("{item:?}").contains("__thawmod0_callDynamicValueHandle")),
        "a user binding with the intrinsic's spelling is renamed and cannot capture the helper");

    let static_specs = module_graph::external_static_specifiers(&entry, source).unwrap();
    assert!(static_specs.contains("node:tty"));
    assert!(static_specs.contains("tty"));
    assert!(static_specs.contains("node:module"));
    assert!(!static_specs.contains("dynamic-only"));
    assert!(!static_specs.contains("shadow"));
    assert!(!static_specs.contains("shadowed-import"), "a shadowed creator parameter must not create a false dependency");
    assert!(static_specs.contains("reassigned"), "mutable created-require calls still contribute literal dependencies");
    assert!(static_specs.contains("mutable-only"), "nested mutable aliases retain literal dependency discovery without live rewriting");
    assert!(static_specs.contains("nested-immutable-only"));
    assert!(static_specs.contains("nested-namespace-only"));
    assert!(static_specs.contains("var-block-only"), "block-declared var aliases remain visible to outside calls");
    assert!(static_specs.contains("var-for-only"), "for-initializer var aliases remain visible to outside calls");
    assert!(static_specs.contains("var-sibling-only"), "function-owned var aliases are shared with sibling blocks for discovery");
    assert!(!static_specs.contains("function-self-only"), "a named function expression's self binding shadows the imported creator");
    assert!(!static_specs.contains("class-self-only"), "a named class expression's self binding shadows the imported creator");

    let namespace_source = "import * as moduleApi from 'node:module'; const r = moduleApi.createRequire(import.meta.url); const loaded = r('tty');";
    std::fs::write(&entry, namespace_source).unwrap();
    let namespace_module = module_graph::bundle(
        &entry, namespace_source, &external_exports, &Default::default(), &Default::default(), &Default::default(),
    ).unwrap();
    let mut namespace_calls = Calls::default();
    namespace_module.visit_with(&mut namespace_calls);
    assert_eq!(namespace_calls.helper.len(), 1, "namespace createRequire uses the same live route");

    let body_scope_source = r#"
        import { createRequire as make } from 'node:module';
        const r = (specifier: string): string => specifier;
        function functionConst(defaultArg: string = r('function-const-default-only')): unknown {
            const r = make(import.meta.url);
            return r('function-const-body-only');
        }
        const arrowConst = (defaultArg: string = r('arrow-const-default-only')): unknown => {
            const r = make(import.meta.url);
            return r('arrow-const-body-only');
        };
        function functionVar(defaultArg: string = r('function-var-default-only')): unknown {
            var r = make(import.meta.url);
            return r('function-var-body-only');
        }
        const arrowVar = (defaultArg: string = r('arrow-var-default-only')): unknown => {
            var r = make(import.meta.url);
            return r('arrow-var-body-only');
        };
    "#;
    std::fs::write(&entry, body_scope_source).unwrap();
    let body_scope_module = module_graph::bundle(
        &entry, body_scope_source, &external_exports, &Default::default(), &Default::default(), &Default::default(),
    ).unwrap();
    let mut body_scope_calls = Calls::default();
    body_scope_module.visit_with(&mut body_scope_calls);
    assert_eq!(body_scope_calls.helper.len(), 2,
        "only immutable body const aliases use the live route; mutable var aliases stay raw");
    #[derive(Default)]
    struct RawBodyCalls(Vec<String>);
    impl Visit for RawBodyCalls {
        fn visit_call_expr(&mut self, call: &thaw_parser::ast::CallExpr) {
            let is_r = matches!(&call.callee, Callee::Expr(callee)
                if matches!(callee.as_ref(), Expr::Ident(ident) if matches!(ident.sym.as_ref(), "r" | "__thawmod0_r")));
            if is_r {
                if let Some(Expr::Lit(thaw_parser::ast::Lit::Str(specifier))) =
                    call.args.first().map(|argument| argument.expr.as_ref())
                {
                    self.0.push(specifier.value.to_string_lossy().into_owned());
                }
            }
            call.visit_children_with(self);
        }
    }
    let mut raw_body_calls = RawBodyCalls::default();
    body_scope_module.visit_with(&mut raw_body_calls);
    let raw_var_body_calls = raw_body_calls.0.iter().filter(|specifier| {
        matches!(specifier.as_str(), "function-var-body-only" | "arrow-var-body-only")
    }).count();
    assert_eq!(raw_var_body_calls, 2, "mutable function-body var calls remain ordinary calls");
    let body_scope_specs = module_graph::external_static_specifiers(&entry, body_scope_source).unwrap();
    for specifier in ["function-const-body-only", "arrow-const-body-only", "function-var-body-only", "arrow-var-body-only"] {
        assert!(body_scope_specs.contains(specifier), "function-body alias should retain {specifier}");
    }
    for specifier in ["function-const-default-only", "arrow-const-default-only", "function-var-default-only", "arrow-var-default-only"] {
        assert!(!body_scope_specs.contains(specifier), "parameter default must not be classified by body alias {specifier}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn sourced_reexport_does_not_fall_back_to_a_same_named_local() {
    let dir = std::env::temp_dir().join(format!("thaw-reexport-source-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("other.ts"), "export const unrelated: number = 1;").unwrap();
    let entry = dir.join("main.ts");
    let source = "const value: number = 2; export { value } from './other';";
    std::fs::write(&entry, source).unwrap();
    let error = module_graph::bundle(&entry, source, &Default::default(), &Default::default(), &Default::default(), &Default::default()).unwrap_err();
    assert!(error.contains("cannot export unknown name `value`"), "{error}");
    let local = "const value: number = 2; export { value };";
    std::fs::write(&entry, local).unwrap();
    assert!(module_graph::bundle(&entry, local, &Default::default(), &Default::default(), &Default::default(), &Default::default()).is_ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn type_only_imports_keep_interfaces_without_running_dependency_statements() {
    let dir = std::env::temp_dir().join(format!("thaw-type-only-module-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("types.ts"),
        "export interface User { name: string; } export class Box { name: string = 'unused'; static { console.log('class static ran'); } } export enum Kind { One = 1 } console.log('type module ran');").unwrap();
    let entry = dir.join("main.ts");
    let source = "import type { User, Box, Kind } from './types'; function accept(box: Box, kind: Kind): void {} function main(): void { const user: User = { name: 'Ada' }; console.log(user.name); }";
    std::fs::write(&entry, source).unwrap();
    let module = module_graph::bundle(&entry, source, &Default::default(), &Default::default(), &Default::default(), &Default::default()).unwrap();
    thaw_hir::lower_module(&module).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "Ada\n");
    let named_type_source = "import { type User } from './types'; function main(): void { const user: User = { name: 'Grace' }; console.log(user.name); }";
    std::fs::write(&entry, named_type_source).unwrap();
    let named_type_module = module_graph::bundle(&entry, named_type_source, &Default::default(), &Default::default(), &Default::default(), &Default::default()).unwrap();
    thaw_hir::lower_module(&named_type_module).unwrap();
    let named_output = dir.join("named_app");
    build(&entry, &named_output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let named_result = Command::new(&named_output).output().unwrap();
    assert!(named_result.status.success());
    assert_eq!(String::from_utf8_lossy(&named_result.stdout), "Grace\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn type_only_external_packages_are_resolved_without_runtime_loading() {
    let dir = std::env::temp_dir().join(format!("thaw-type-only-external-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("types.ts"), "import type { Hidden } from 'types-only'; export type Alias = Hidden;").unwrap();
    let entry = dir.join("main.ts");
    let source = "import type { Alias } from './types'; import { value } from 'runtime-package'; function main(): void { console.log(value); }";
    std::fs::write(&entry, source).unwrap();
    let all = module_graph::external_specifiers(&entry, source).unwrap();
    assert!(all.iter().any(|(name, _)| name == "types-only"));
    assert!(all.iter().any(|(name, _)| name == "runtime-package"));
    let runtime = module_graph::external_runtime_specifiers(&entry, source).unwrap();
    assert!(!runtime.contains("types-only"));
    assert!(runtime.contains("runtime-package"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn type_only_module_keeps_link_features_for_retained_function_bodies() {
    let dir = std::env::temp_dir().join(format!("thaw-type-only-features-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("types.ts"),
        "export interface Shape { value: number; } export function unused(): void { const locale = new Intl.Locale('en'); console.log(locale); }").unwrap();
    let entry = dir.join("main.ts");
    let source = "import type { Shape } from './types'; function main(): void { const shape: Shape = { value: 1 }; console.log(shape.value); }";
    std::fs::write(&entry, source).unwrap();
    assert!(module_graph::runtime_features(&entry, source).unwrap().contains("intl"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn type_only_registry_package_does_not_load_its_bundle() {
    let dir = std::env::temp_dir().join(format!("thaw-type-registry-{}", std::process::id()));
    let registry = dir.join("registry");
    let package = registry.join("types-only");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("package.d.ts"), "export interface Shape { value: number; }\nexport function f(): number;\nexport const value: number;\nexport class Client { read(): number; }\n").unwrap();
    std::fs::write(package.join("bundle.js"), "throw new Error('type-only bundle ran');\n").unwrap();
    std::fs::write(dir.join("types.ts"), "import { f, value } from 'types-only'; export interface LocalShape { value: number; } export function unused(): number { return f() + value; }").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, "import type { Shape, Client } from 'types-only'; import type { LocalShape } from './types'; function accept(value: Shape, client: Client, local: LocalShape): void {} function main(): void { console.log('ok'); }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &registry, &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ok\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn preserves_interface_declarations_for_typescript_merging() {
    let dir = std::env::temp_dir().join(format!("thaw interface merge {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"interface User { name: string }
        interface User { age: number }
        function main(): void {
            const user: User = { name: "A", age: 1 };
            console.log(user.name, user.age);
        }"#;
    std::fs::write(&entry, source).unwrap();
    let module = module_graph::bundle(
        &entry,
        source,
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    thaw_hir::lower_module(&module).unwrap();
}

#[test]
fn builds_relative_typescript_module_graph_with_generics_and_aliases() {
    let dir = std::env::temp_dir().join(format!("thaw cli user modules {}", std::process::id()));
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(
        dir.join("lib/pair.ts"),
        r#"
                export interface Pair<T, U> { first: T; second: U; }
                export function makePair<T, U>(first: T, second: U): Pair<T, U> {
                    return { first: first, second: second };
                }
                export function chooseFirst<T, U>(first: T, second: U): T {
                    return first;
                }
            "#,
    )
    .unwrap();
    std::fs::write(
            dir.join("lib/values.ts"),
            "export function value(): number { return 40; }\nexport default function(): number { return 2; }\n",
        )
        .unwrap();
    std::fs::write(
            dir.join("lib/index.ts"),
            "export { makePair, chooseFirst } from './pair';\nexport { value, default as offset } from './values';\nexport * as values from './values';\n",
        )
        .unwrap();
    std::fs::write(
        dir.join("lib/other.ts"),
        "export function value(): number { return 2; }\n",
    )
    .unwrap();
    std::fs::write(
            dir.join("lib/expression.ts"),
            "function offset(): number { return 2; }\nexport function moduleUrl(): string { return import.meta.url; }\nexport function moduleFilename(): string { return import.meta.filename; }\nexport function moduleDirname(): string { return import.meta.dirname; }\nexport function moduleMain(): boolean { return import.meta.main; }\nexport function resolvedUrl(): string { return import.meta.resolve((`../${'data '}` as string) + 'file.json?raw#part'); }\nexport default offset;\n",
        )
        .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
            &entry,
            r#"
                import { makePair, chooseFirst as first, value, values, offset as reexportedOffset } from "./lib";
                import offset, { value as sameValue } from "./lib/values";
                import { value as otherValue } from "./lib/other";
                import expressionOffset, { moduleUrl, moduleFilename, moduleDirname, moduleMain, resolvedUrl } from "./lib/expression";
                function main(): void {
                    const pair = makePair(value(), "ok");
                    console.log(pair.first + otherValue());
                    console.log(first("selected", sameValue() + offset()));
                    console.log(values.value() + values.default());
                    console.log(value() + reexportedOffset());
                    console.log(value() + expressionOffset());
                    console.log(moduleUrl());
                    console.log(moduleFilename());
                    console.log(moduleDirname());
                    console.log(moduleMain());
                    console.log(import.meta.main);
                    console.log(resolvedUrl());
                }
            "#,
        )
        .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            format!(
                "42\nselected\n42\n42\n42\nfile://{}\n{}\n{}\nfalse\ntrue\nfile://{}/data%20file.json?raw#part\n",
                dir.join("lib/expression.ts")
                    .display()
                    .to_string()
                    .replace(' ', "%20"),
                dir.join("lib/expression.ts").display(),
                dir.join("lib").display(),
                dir.display().to_string().replace(' ', "%20")
            )
        );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builds_and_runs_a_local_named_export_list_with_an_alias() {
    // `export { a, b as c } from '...'` (a re-export) is already covered
    // above; this is the bare form with no `from`, capturing multiple
    // same-file declarations -- including an aliasing rename -- in one
    // statement rather than one `export` per declaration.
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-local-named-export-list-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("lib.ts"),
        r#"
                const one = 1;
                function two(): number {
                    return 2;
                }
                export { one, two as second };
            "#,
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                import { one, second } from "./lib";
                function main(): void {
                    console.log(one + second());
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&result.stdout), "3\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builds_and_runs_classes_across_user_modules() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-user-module-classes-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("base.ts"),
        r#"
                export const Base = class Base {
                    constructor(public value: number) {}
                    #answer(): number { return this.value; }
                    answer(): number { return this.#answer(); }
                };
            "#,
    )
    .unwrap();
    std::fs::write(
        dir.join("derived.ts"),
        r#"
                import { Base } from "./base";
                export default class Derived extends Base {
                    constructor(value: number, public label: string) { super(value); }
                }
            "#,
    )
    .unwrap();
    std::fs::write(
        dir.join("label.ts"),
        r#"
                export default class {
                    constructor(public text: string) {}
                }
            "#,
    )
    .unwrap();
    std::fs::write(
        dir.join("index.ts"),
        r#"
                export { default as Derived } from "./derived";
                export { default as Label } from "./label";
                export { Box as LeftBox } from "./left";
                export { Box as RightBox } from "./right";
            "#,
    )
    .unwrap();
    std::fs::write(
        dir.join("left.ts"),
        "export class Box { constructor(public value: number) {} }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("right.ts"),
        "export class Box { constructor(public value: string) {} }\n",
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                import { Derived, Label, LeftBox, RightBox } from "./index";
                import * as models from "./index";
                function read(value: Derived): number { return value.answer(); }
                function main(): void {
                    const value = new Derived(42, "ready");
                    const label = new Label("module class");
                    const namespaced = new models.Derived(7, "namespace");
                    const left = new LeftBox(8);
                    const right = new RightBox("separate");
                    console.log(read(value));
                    console.log(value.label);
                    console.log(label.text);
                    console.log(namespaced.answer());
                    console.log(namespaced.label);
                    console.log(left.value);
                    console.log(right.value);
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "42\nready\nmodule class\n7\nnamespace\n8\nseparate\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builds_generic_class_specializations_across_user_modules() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-user-module-generic-classes-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("models.ts"),
        r#"
                export class Box<T> {
                    static count: number = 0;
                    static { Box.count += 1; }
                    constructor(public value: T) { Box.count += 1; }
                    get(): T { return this.value; }
                    convert<U>(value: U): U { return value; }
                    static identity<U>(value: U): U { return value; }
                }
                export class Pair<T, U> {
                    constructor(public first: T, public second: U) {}
                }
                export class Holder<T> {
                    constructor(public value: T) {}
                }
                export class NumberBox extends Box<number> {
                    double(): number { return this.value * 2; }
                }
                export function makeNumber(): number { return 6; }
            "#,
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
            &entry,
            r#"
                import { Box, Pair, Holder, NumberBox, makeNumber } from "./models";
                function read(value: Box<number>): number { return value.get(); }
                function main(): void {
                    const first = new Box<number>(40);
                    const duplicate = new Box<number>(2);
                    const text = new Box<string>("module");
                    const pair = new Pair<string, number>(text.get(), read(first) + duplicate.get());
                    const nested = new Holder<Box<number>>(first);
                    const inferredNested = new Holder(first);
                    const nestedBox = nested.value;
                    const inferredNestedBox = inferredNested.value;
                    const derived = new NumberBox(21);
                    const fromCall = new Box(makeNumber());
                    console.log(pair.first);
                    console.log(pair.second);
                    console.log(nestedBox.get());
                    console.log(inferredNestedBox.get());
                    console.log(first.convert("method"));
                    console.log(Box.identity(true));
                    console.log(fromCall.get());
                    console.log(Box.count);
                    console.log(derived.double());
                    console.log(derived.get());
                }
            "#,
        )
        .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "module\n42\n40\n40\nmethod\ntrue\n6\n6\n42\n21\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builds_multifile_top_level_bindings_into_one_executable() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-top-level-bindings-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("values.ts"),
        r#"
                export const base = 40;
                export const answer = makeAnswer();
                export let counter = answer;
                function makeAnswer(): number { return base + 2; }
                export function next(): number {
                    counter = counter + 1;
                    return counter;
                }
            "#,
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                import { answer, next } from "./values";
                const label = "answer";
                const record = { answer };
                function local(answer: number): number {
                    answer = answer + 1;
                    return answer;
                }
                function main(): void {
                    console.log(label);
                    console.log(record.answer);
                    console.log(answer);
                    console.log(local(1));
                    console.log(next());
                    console.log(next());
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "answer\n42\n42\n2\n43\n44\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn compiles_general_default_export_expressions_once() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-default-export-expression-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("value.ts"),
        r#"
                let calls = 0;
                function compute(): number {
                    calls++;
                    return 40 + 2;
                }
                export function getCalls(): number { return calls; }
                export default { answer: compute(), label: "ready" };
                console.log("value init");
            "#,
    )
    .unwrap();
    std::fs::write(
            dir.join("left.ts"),
            "import value from './value'; export const leftAtInit = value.answer + 1; console.log('left init');",
        )
        .unwrap();
    std::fs::write(
            dir.join("right.ts"),
            "import value from './value'; export const rightAtInit = value.answer + 2; console.log('right init');",
        )
        .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                import value, { getCalls } from "./value";
                import { leftAtInit } from "./left";
                import { rightAtInit } from "./right";
                console.log("entry init");
                function main(): void {
                    console.log(value.label);
                    console.log(value.answer);
                    console.log(value.answer);
                    console.log(leftAtInit);
                    console.log(rightAtInit);
                    console.log(getCalls());
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "value init\nleft init\nright init\nentry init\nready\n42\n42\n43\n44\n1\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn top_level_exception_skips_main_and_fails_the_process() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-top-level-exception-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                console.log("before failure");
                throw "module initialization failed";
                function main(): void { console.log("main must not run"); }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before failure\n");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr),
        "module initialization failed\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// An uncaught `new Error(...)`/subclass throw used to print as the
/// illegible "Errorboom" -- `thaw_runtime_report_uncaught`
/// (thaw-runtime) printed the exception channel's raw tagged string
/// directly, whose `\u{1}Error\u{1}boom`-style control-byte markers
/// aren't visible in a terminal, so the real separator real Node
/// always includes ("Error: boom") was simply missing. A plain
/// untagged string throw (the sibling test above,
/// `top_level_exception_skips_main_and_fails_the_process`) was
/// already correct and stays that way -- real Node prints a non-Error
/// thrown value completely unchanged, no "Error:" prefix at all.
#[test]
fn top_level_error_throw_reports_name_and_message() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-top-level-error-throw-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                class MyError extends Error {
                    constructor(message: string) {
                        super(message);
                        this.name = "MyError";
                    }
                }
                function main(): void {
                    throw new MyError("custom oops");
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&result.stderr),
        "MyError: custom oops\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Literal local imports resolve at build time while their module initializer
/// runs only from the import Promise continuation. Computed specifiers remain
/// unsupported by the ahead-of-time resolver.
#[test]
fn dynamic_import_of_a_literal_local_path_resolves_named_and_default_exports() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-dynamic-import-literal-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("other.ts"),
        r#"
                export function greet(): string { return "hi"; }
                export function farewell(): string { return "bye"; }
                export default function (): string { return "default export"; }
            "#,
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                async function main(): Promise<void> {
                    const mod = await import("./other");
                    console.log(mod.greet());
                    console.log(mod.farewell());
                    console.log(mod.default());
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "hi\nbye\ndefault export\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_import_initializes_once_and_reads_live_exports() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-local-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("later.ts"),
        "console.log('loaded'); export let count: number = 1; export function increment(): void { count++; }").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry,
        "async function main(): Promise<void> { console.log('before'); const first = await import('./later'); first.increment(); const second = await import('./later'); console.log(first === second, first.count, second.count); }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before\nloaded\ntrue 2 2\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_import_caches_initialization_failure() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-failure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("later.ts"),
        "console.log('attempt'); throw new Error('boom'); export const value: number = 1;").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry,
        "async function main(): Promise<void> { try { await import('./later'); } catch (error) { console.log('rejected'); } try { await import('./later'); } catch (error) { console.log('rejected'); } }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "attempt\nrejected\nrejected\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_import_failure_cache_survives_lambda_arena_reset() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-lambda-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("later.ts"),
        "throw new Error('cached failure'); export const value: number = 1;").unwrap();
    let entry = dir.join("handler.ts");
    std::fs::write(&entry,
        "async function handler(event: Json): Promise<Json> { try { await import('./later'); } catch (error) { console.log(error.message); } return event; }").unwrap();
    let output = dir.join("bootstrap");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (sender, receiver) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for index in 0..2 {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let _ = connection.read(&mut request).unwrap();
            let event = format!("{{\"invocation\":{index}}}");
            connection.write_all(format!(
                "HTTP/1.1 200 OK\r\nLambda-Runtime-Aws-Request-Id: lazy-{index}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{event}",
                event.len(),
            ).as_bytes()).unwrap();
            drop(connection);
            let (mut connection, _) = listener.accept().unwrap();
            let mut posted = Vec::new();
            connection.read_to_end(&mut posted).unwrap();
            sender.send(String::from_utf8_lossy(&posted).into_owned()).unwrap();
            connection.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    let mut child = Command::new(&output)
        .env("AWS_LAMBDA_RUNTIME_API", address)
        .stdout(Stdio::piped())
        .spawn().unwrap();
    for index in 0..2 {
        let posted = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(posted.starts_with(&format!(
            "POST /2018-06-01/runtime/invocation/lazy-{index}/response"
        )), "{posted}");
    }
    server.join().unwrap();
    let _ = child.kill();
    let output = child.wait_with_output().unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "cached failure\ncached failure\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_external_import_defers_package_script() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-package-{}", std::process::id()));
    let package = dir.join("registry/later");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("package.d.ts"), "export function value(): number;").unwrap();
    std::fs::write(package.join("bundle.js"),
        "globalThis.__later_count = (globalThis.__later_count || 0) + 1; module.exports.value = function() { return globalThis.__later_count; };").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry,
        "async function main(): Promise<void> { console.log('before'); const first = await import('later'); const second = await import('later'); console.log(first === second, second.value()); }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before\ntrue 1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_import_initializes_static_dependencies_only_on_first_call() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-dependency-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("base.ts"), "console.log('base'); export const value: number = 7;").unwrap();
    std::fs::write(dir.join("later.ts"), "import { value } from './base'; console.log('later'); export const result: number = value;").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry,
        "async function main(): Promise<void> { console.log('before'); const first = await import('./later'); const second = await import('./later'); console.log(first.result, second.result); }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before\nbase\nlater\n7 7\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn side_effect_only_external_dynamic_import_is_deferred() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-side-effect-{}", std::process::id()));
    let package = dir.join("registry/side-effect");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("package.d.ts"), "export interface Marker { value: number; }").unwrap();
    std::fs::write(package.join("bundle.js"), "console.log('package loaded');").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry,
        "async function main(): Promise<void> { console.log('before'); await import('side-effect'); await import('side-effect'); console.log('after'); }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before\npackage loaded\nafter\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_back_edge_to_a_static_dependency_keeps_one_initialization() {
    let dir = std::env::temp_dir().join(format!("thaw-lazy-cycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("later.ts"),
        "import { base } from './main'; console.log('later'); export const result: number = base + 1;").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry,
        "export const base: number = 7; async function main(): Promise<void> { console.log('before'); const later = await import('./later'); console.log(later.result); }").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "before\nlater\n8\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn static_import_cycle_is_rejected_before_emitting_uninitialized_exports() {
    let dir = std::env::temp_dir().join(format!("thaw-static-cycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("other.ts"), "import { left } from './main'; export const right: number = left + 1;").unwrap();
    let entry = dir.join("main.ts");
    let source = "import { right } from './other'; export const left: number = right + 1; function main(): void {}";
    std::fs::write(&entry, source).unwrap();
    let error = module_graph::bundle(&entry, source, &Default::default(), &Default::default(), &Default::default(), &Default::default()).unwrap_err();
    assert!(error.contains("cyclic static user-module import"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn type_only_cycle_keeps_both_interface_declarations_without_startup_effects() {
    let dir = std::env::temp_dir().join(format!("thaw-type-cycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("other.ts"),
        "import type { Left } from './main'; export interface Right { value: number; } export function accept(left: Left): void {} console.log('other initialized');").unwrap();
    let entry = dir.join("main.ts");
    let source = "import type { Right } from './other'; export interface Left { value: number; } function accept(right: Right): void {} function main(): void { console.log('ready'); }";
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "ready\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dynamic_import_of_a_non_literal_specifier_is_still_rejected() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-dynamic-import-non-literal-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
        &entry,
        r#"
                async function main(): Promise<void> {
                    const name = "other";
                    const mod = await import(name);
                    console.log(mod);
                }
            "#,
    )
    .unwrap();
    let output = dir.join("app");
    let error = build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap_err();
    assert!(error.contains("import calls not supported"), "{error}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn exports_top_level_destructured_bindings() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-top-level-destructuring-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("values.ts"),
        r#"
                interface Config { fallback: number | undefined; }
                export const { answer, label: text } = { answer: 42, label: "ready" };
                export const [first, second] = [20, 22];
                export const { fallback = 42 }: Config = { fallback: undefined };
                export const [head, ...tail] = [20, 10, 12];
                export const { primary, ...metadata } = { primary: 42, label: "meta", code: 2 };
            "#,
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
            &entry,
            r#"
                import { answer, text, first, second, fallback, head, tail, primary, metadata } from "./values";
                function main(): void {
                    console.log(text);
                    console.log(answer);
                    console.log(first + second);
                    console.log(fallback);
                    console.log(head + tail[0] + tail[1]);
                    console.log(metadata.label);
                    console.log(primary + metadata.code - 2);
                }
            "#,
        )
        .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "ready\n42\n42\n42\n42\nmeta\n42\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn resolves_and_reports_star_export_ambiguity() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-star-export-ambiguity-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
            dir.join("left.ts"),
            "export function left(): number { return 1; } export function shared(): number { return 10; }",
        )
        .unwrap();
    std::fs::write(
            dir.join("right.ts"),
            "export function right(): number { return 2; } export function shared(): number { return 20; }",
        )
        .unwrap();
    std::fs::write(
        dir.join("index.ts"),
        "export * from './left'; export * from './right'; export { shared } from './left';",
    )
    .unwrap();
    std::fs::write(dir.join("barrel.ts"), "export * from './index';").unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(
            &entry,
            "import { left, right, shared } from './barrel'; function main(): void { console.log(left() + right() + shared()); }",
        )
        .unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "13\n");

    std::fs::write(
        dir.join("index.ts"),
        "export * from './left'; export * from './right';",
    )
    .unwrap();
    let source = std::fs::read_to_string(&entry).unwrap();
    let error = module_graph::bundle(
        &entry,
        &source,
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap_err();
    assert!(
        error.contains("ambiguous star export named `shared`"),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rejects_relative_typescript_import_cycles_with_the_full_chain() {
    let dir =
        std::env::temp_dir().join(format!("thaw-cli-user-module-cycle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.ts"),
        "import { b } from './b'; function main(): void { b(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("b.ts"),
        "import { c } from './c'; export function b(): void { c(); }",
    )
    .unwrap();
    std::fs::write(
        dir.join("c.ts"),
        "import { b } from './b'; export function c(): void { b(); }",
    )
    .unwrap();
    let error = module_graph::bundle(
        &dir.join("main.ts"),
        &std::fs::read_to_string(dir.join("main.ts")).unwrap(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap_err();
    assert!(error.contains("cyclic static user-module import"));
    assert!(error.contains("b.ts"));
    assert!(error.contains("c.ts"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builds_and_runs_a_multifile_async_json_lambda_handler() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-user-module-lambda-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("transform.ts"),
        r#"
                interface PendingEvent { value: Promise<Json>; }
                async function delayed(event: Json): Promise<Json> {
                    await sleep(1);
                    return event;
                }
                export async function transform(event: Json): Promise<Json> {
                    const chained: Promise<Json> = new Promise<Json>((resolve, reject) => {
                        resolve(event);
                    }).then(value => delayed(value));
                    const pending: PendingEvent = { value: chained };
                    return await pending.value;
                }
            "#,
    )
    .unwrap();
    let entry = dir.join("handler.ts");
    std::fs::write(
        &entry,
        r#"
                import { transform } from "./transform";
                async function handler(event: Json): Promise<Json> {
                    return await transform(event);
                }
            "#,
    )
    .unwrap();
    let output = dir.join("bootstrap");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut request = [0u8; 4096];
        let _ = conn.read(&mut request).unwrap();
        let event = "{\"message\":\"module lambda\"}";
        conn.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nLambda-Runtime-Aws-Request-Id: module-request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    event.len(), event
                )
                .as_bytes(),
            )
            .unwrap();
        drop(conn);

        let (mut conn, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        conn.read_to_end(&mut request).unwrap();
        tx.send(String::from_utf8_lossy(&request).into_owned())
            .unwrap();
        conn.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let mut child = Command::new(&output)
        .env("AWS_LAMBDA_RUNTIME_API", addr)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let request = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("multifile Lambda handler did not post a response");
    server.join().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(request.starts_with("POST /2018-06-01/runtime/invocation/module-request/response"));
    assert!(request.ends_with("{\"message\":\"module lambda\"}"));
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn block_and_catch_bindings_do_not_shadow_outer_module_references() {
    let dir = std::env::temp_dir().join(format!("thaw lexical blocks {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(dir.join("helper.ts"), "export function getValue(): number { return 9; }").unwrap();
    std::fs::write(&input, r#"
        import { getValue } from './helper';
        import * as lib from './helper';
        const value: number = 7;
        function main(): void {
            if (true) { const value: number = 3; console.log(value); }
            console.log(value);
            for (let value: number = 0; value < 1; value++) { console.log(value); }
            console.log(value);
            const f = (): void => {
                { const value: number = 5; console.log(value); }
                console.log(value);
            };
            f();
            try { throw "caught"; } catch (value) { console.log(value); }
            console.log(value);
            { const getValue = (): number => 3; console.log(getValue()); }
            console.log(getValue());
            { const lib = { getValue: (): number => 4 }; console.log(lib.getValue()); }
            console.log(lib.getValue());
        }
    "#).unwrap();
    build(&input, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(String::from_utf8_lossy(&result.stdout), "3\n7\n0\n7\n5\n7\ncaught\n7\n3\n9\n4\n9\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn registry_transform_receives_each_module_path_for_source_maps() {
    use thaw_parser::common::{FileName, Spanned};

    let dir = std::env::temp_dir().join(format!("thaw-registry-transform-source-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let dependency = dir.join("dependency.ts");
    let entry_source = "import { value } from './dependency'; console.log(value);";
    let dependency_source = "export const value: number = 1;";
    std::fs::write(&entry, entry_source).unwrap();
    std::fs::write(&dependency, dependency_source).unwrap();
    let observed = std::cell::RefCell::new(Vec::new());
    let transform = |source: &str, path: &Path, is_override: bool| {
        let name = if is_override && source != entry_source {
            FileName::Custom(format!("{} (in-memory entry override)", path.display()))
        } else {
            FileName::Real(path.to_path_buf())
        };
        let (module, map) = thaw_parser::parse_typescript_with_source_map_named(source, name.clone())?;
        assert_eq!(map.lookup_char_pos(module.body[0].span().lo).file.name.as_ref(), &name);
        observed.borrow_mut().push((path.to_path_buf(), is_override, name));
        Ok(if is_override { source.to_string() } else { source.replace("= 1", "= 2") })
    };
    module_graph::bundle_with_named_source_transform(
        &entry, entry_source, &Default::default(), &Default::default(),
        &Default::default(), &Default::default(), &Default::default(),
        &Default::default(), &transform,
    ).unwrap();
    let seen = observed.borrow();
    assert!(seen.contains(&(entry.clone(), true, FileName::Real(entry.clone()))));
    assert!(seen.contains(&(dependency.clone(), false, FileName::Real(dependency.clone()))));
    drop(seen);
    let override_source = "import { value } from './dependency'; console.log(value + 1);";
    let overrides = std::cell::RefCell::new(Vec::new());
    let override_transform = |source: &str, path: &Path, is_override: bool| {
        if is_override {
            let name = FileName::Custom(format!("{} (in-memory entry override)", path.display()));
            let (module, map) = thaw_parser::parse_typescript_with_source_map_named(source, name.clone())?;
            assert_eq!(map.lookup_char_pos(module.body[0].span().lo).file.name.as_ref(), &name);
            overrides.borrow_mut().push(name);
        }
        Ok(source.to_string())
    };
    module_graph::bundle_with_named_source_transform(
        &entry, override_source, &Default::default(), &Default::default(),
        &Default::default(), &Default::default(), &Default::default(),
        &Default::default(), &override_transform,
    ).unwrap();
    assert_eq!(overrides.borrow().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn lambda_trace_header_reaches_warm_legacy_engine_string_and_json_handlers() {
    for (name, source, expected_bodies) in [
        (
            "trace-string",
            r#"function handler(event: string): string { loadScript("globalThis.lambdaTrace = () => Object.prototype.hasOwnProperty.call(process.env, '_X_AMZN_TRACE_ID') ? process.env._X_AMZN_TRACE_ID : null;"); return JSON.stringify(callDynamic("lambdaTrace", JSON.parse("[]"))); }"#,
            ["\"Root=first\"", "\"Root=second\"", "null"],
        ),
        (
            "trace-json",
            r#"function handler(event: Json): Json { loadScript("globalThis.lambdaTrace = () => Object.prototype.hasOwnProperty.call(process.env, '_X_AMZN_TRACE_ID') ? process.env._X_AMZN_TRACE_ID : null;"); return callDynamic("lambdaTrace", JSON.parse("[]")); }"#,
            ["\"Root=first\"", "\"Root=second\"", "null"],
        ),
        (
            "trace-async-json",
            r#"async function handler(event: Json): Promise<Json> { await sleep(1); loadScript("globalThis.lambdaTrace = () => Object.prototype.hasOwnProperty.call(process.env, '_X_AMZN_TRACE_ID') ? process.env._X_AMZN_TRACE_ID : null;"); return callDynamic("lambdaTrace", JSON.parse("[]")); }"#,
            ["\"Root=first\"", "\"Root=second\"", "null"],
        ),
        (
            "trace-native-only",
            "function handler(event: string): string { return event; }",
            ["first", "second", "third"],
        ),
    ] {
        let dir = std::env::temp_dir().join(format!("thaw-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("handler.ts");
        std::fs::write(&entry, source).unwrap();
        let output = dir.join("bootstrap");
        build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (sender, receiver) = mpsc::channel();
        let server = std::thread::spawn(move || {
            for (index, trace) in [Some("Root=first"), Some("Root=second"), None].into_iter().enumerate() {
                let (mut connection, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                connection.read_to_end(&mut request).unwrap();
                let event = if name == "trace-native-only" { ["first", "second", "third"][index] } else { "{}" };
                let trace_header = trace.map(|value| format!("Lambda-Runtime-Trace-Id: {value}\r\n")).unwrap_or_default();
                connection.write_all(format!(
                    "HTTP/1.1 200 OK\r\nLambda-Runtime-Aws-Request-Id: trace-{index}\r\n{trace_header}Content-Length: {}\r\nConnection: close\r\n\r\n{event}",
                    event.len(),
                ).as_bytes()).unwrap();
                drop(connection);
                let (mut connection, _) = listener.accept().unwrap();
                let mut posted = Vec::new();
                connection.read_to_end(&mut posted).unwrap();
                sender.send(String::from_utf8_lossy(&posted).into_owned()).unwrap();
                connection.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        let mut child = Command::new(&output)
            .env("AWS_LAMBDA_RUNTIME_API", address)
            .env("_X_AMZN_TRACE_ID", "stale-parent")
            .spawn().unwrap();
        for (index, expected) in expected_bodies.into_iter().enumerate() {
            let posted = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(posted.starts_with(&format!(
                "POST /2018-06-01/runtime/invocation/trace-{index}/response"
            )), "{posted}");
            assert!(posted.ends_with(expected), "{posted}");
        }
        server.join().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The warm-handler trace header reaches a thaw-js package's `process.env` on every invocation (thaw-js reads the
/// live environment, so no thaw-js-style snapshot sync is involved) and is dropped when a response has no header.
#[test]
fn lambda_trace_header_reaches_warm_thaw_js_package_handlers() {
    let dir = std::env::temp_dir().join(format!("thaw-trace-tjs-{}", std::process::id()));
    let package = dir.join("registry/trace-kit");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(package.join("package.d.ts"), "export declare function readTrace(): string;\n").unwrap();
    std::fs::write(
        package.join("bundle.js"),
        "module.exports.readTrace = () => Object.prototype.hasOwnProperty.call(process.env, '_X_AMZN_TRACE_ID') ? process.env._X_AMZN_TRACE_ID : 'none';\n",
    ).unwrap();
    let entry = dir.join("handler.ts");
    std::fs::write(&entry, "import { readTrace } from 'trace-kit'; function handler(event: string): string { return readTrace(); }").unwrap();
    let output = dir.join("bootstrap");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (sender, receiver) = mpsc::channel();
    let server = std::thread::spawn(move || {
        for (index, trace) in [Some("Root=first"), Some("Root=second"), None].into_iter().enumerate() {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            connection.read_to_end(&mut request).unwrap();
            let trace_header = trace.map(|value| format!("Lambda-Runtime-Trace-Id: {value}\r\n")).unwrap_or_default();
            connection.write_all(format!(
                "HTTP/1.1 200 OK\r\nLambda-Runtime-Aws-Request-Id: tjs-trace-{index}\r\n{trace_header}Content-Length: 1\r\nConnection: close\r\n\r\nx",
            ).as_bytes()).unwrap();
            drop(connection);
            let (mut connection, _) = listener.accept().unwrap();
            let mut posted = Vec::new();
            connection.read_to_end(&mut posted).unwrap();
            sender.send(String::from_utf8_lossy(&posted).into_owned()).unwrap();
            connection.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    let mut child = Command::new(&output)
        .env("AWS_LAMBDA_RUNTIME_API", address)
        .env("_X_AMZN_TRACE_ID", "stale-parent")
        .spawn().unwrap();
    for (index, expected) in ["Root=first", "Root=second", "none"].into_iter().enumerate() {
        let posted = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(posted.starts_with(&format!("POST /2018-06-01/runtime/invocation/tjs-trace-{index}/response")), "{posted}");
        assert!(posted.ends_with(expected), "{posted}");
    }
    server.join().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn lambda_runtime_gives_up_instead_of_spinning_when_the_runtime_api_is_unreachable() {
    let dir = std::env::temp_dir().join(format!("thaw-api-down-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("handler.ts");
    std::fs::write(&entry, "function handler(event: string): string { return event; }").unwrap();
    let output = dir.join("bootstrap");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    // A port nothing listens on: bind, remember the address, close.
    let address = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    };
    let started = std::time::Instant::now();
    let mut child = Command::new(&output)
        .env("AWS_LAMBDA_RUNTIME_API", address)
        .stderr(std::process::Stdio::piped())
        .spawn().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            panic!("the runtime kept retrying an unreachable Runtime API for 60 s");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let log = reader.join().unwrap();
    assert!(!status.success(), "exit status {status:?}");
    assert!(log.contains("giving up after"), "{log}");
    assert!(log.lines().count() < 100, "the failure log must stay bounded: {} lines", log.lines().count());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn renames_instanceof_value_rhs_and_preserves_external_class_identifiers() {
    use swc_ecma_visit::{Visit, VisitWith};

    let dir = std::env::temp_dir()
        .join(format!("thaw-instanceof-value-rhs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("local.ts"), "export class LocalError {}\n").unwrap();
    let entry = dir.join("main.ts");
    let source = r#"
        import assert, { ExternalError as ImportedError, Holder, key as importedKey, makeConstructor, ExternalError } from "assert-fixture";
        import alias from "assert-fixture";
        import * as namespace from "assert-fixture";
        import { LocalError } from "./local";
        class LocalDeclaredError {}
        const value: any = {};
        function references(): boolean {
            value instanceof assert.AssertionError;
            value instanceof alias.AssertionError;
            value instanceof namespace.ExternalError;
            value instanceof Holder.AssertionError;
            value instanceof assert[importedKey];
            value instanceof assert["AssertionError"];
            value instanceof makeConstructor();
            value instanceof LocalError;
            value instanceof LocalDeclaredError;
            value instanceof ImportedError;
            value instanceof ExternalError;
            function shadow(assert: any): boolean {
                return value instanceof assert.AssertionError;
            }
            return true;
        }
    "#;
    std::fs::write(&entry, source).unwrap();
    let external_exports = std::collections::HashMap::from([(
        "assert-fixture".to_string(),
        std::collections::HashMap::from([
            ("default".to_string(), "__thaw_test_default_value".to_string()),
            ("Holder".to_string(), "__thaw_test_holder".to_string()),
            ("key".to_string(), "__thaw_test_key".to_string()),
            (
                "makeConstructor".to_string(),
                "__thaw_test_make_constructor".to_string(),
            ),
            ("ExternalError".to_string(), "__thaw_test_external_error".to_string()),
        ]),
    )]);
    let module = module_graph::bundle(
        &entry,
        source,
        &external_exports,
        &Default::default(),
        &Default::default(),
        &Default::default(),
    )
    .unwrap();

    struct InstanceofRhs(Vec<thaw_parser::ast::Expr>);
    impl Visit for InstanceofRhs {
        fn visit_bin_expr(&mut self, binary: &thaw_parser::ast::BinExpr) {
            if binary.op == thaw_parser::ast::BinaryOp::InstanceOf {
                self.0.push(*binary.right.clone());
            }
            binary.visit_children_with(self);
        }
    }
    let mut rhs = InstanceofRhs(Vec::new());
    module.visit_with(&mut rhs);

    use thaw_parser::ast::{Callee, Expr, Lit, MemberProp};
    fn ident(expression: &Expr, expected: &str) -> bool {
        matches!(expression, Expr::Ident(value) if value.sym == expected)
    }
    fn dot_member(expression: &Expr, object: &str, property: &str) -> bool {
        matches!(expression, Expr::Member(member)
            if ident(&member.obj, object)
                && matches!(&member.prop, MemberProp::Ident(name) if name.sym == property))
    }
    fn computed_member_ident(expression: &Expr, object: &str, key: &str) -> bool {
        matches!(expression, Expr::Member(member)
            if ident(&member.obj, object)
                && matches!(&member.prop, MemberProp::Computed(computed)
                    if ident(&computed.expr, key)))
    }

    assert_eq!(
        rhs.0.len(),
        12,
        "expected every authored instanceof RHS in order: {:#?}",
        rhs.0
    );
    assert!(
        dot_member(&rhs.0[0], "__thaw_test_default_value", "AssertionError"),
        "default import member target: {:#?}",
        rhs.0[0]
    );
    assert!(
        dot_member(&rhs.0[1], "__thaw_test_default_value", "AssertionError"),
        "default alias member target: {:#?}",
        rhs.0[1]
    );
    assert!(
        ident(&rhs.0[2], "__thaw_test_external_error"),
        "namespace export member target: {:#?}",
        rhs.0[2]
    );
    assert!(
        dot_member(&rhs.0[3], "__thaw_test_holder", "AssertionError"),
        "named holder member target: {:#?}",
        rhs.0[3]
    );
    assert!(
        computed_member_ident(&rhs.0[4], "__thaw_test_default_value", "__thaw_test_key"),
        "computed imported key target: {:#?}",
        rhs.0[4]
    );
    assert!(matches!(&rhs.0[5], Expr::Member(member)
        if ident(&member.obj, "__thaw_test_default_value")
            && matches!(&member.prop, MemberProp::Computed(computed)
                if matches!(computed.expr.as_ref(), Expr::Lit(Lit::Str(value)) if value.value.to_string_lossy() == "AssertionError"))), "computed string member target: {:#?}", rhs.0[5]);
    assert!(matches!(&rhs.0[6], Expr::Call(call)
        if matches!(&call.callee, Callee::Expr(callee) if ident(callee, "__thaw_test_make_constructor"))
            && call.args.is_empty()), "RHS call target: {:#?}", rhs.0[6]);

    struct ClassIds(Vec<String>);
    impl Visit for ClassIds {
        fn visit_class_decl(&mut self, declaration: &thaw_parser::ast::ClassDecl) {
            self.0.push(declaration.ident.sym.to_string());
            declaration.visit_children_with(self);
        }
    }
    let mut classes = ClassIds(Vec::new());
    module.visit_with(&mut classes);
    let relative_class = classes.0.iter()
        .find(|name| name.ends_with("LocalError") && !name.ends_with("LocalDeclaredError"))
        .expect("bundled relative LocalError class declaration");
    let same_module_class = classes.0.iter()
        .find(|name| name.ends_with("LocalDeclaredError"))
        .expect("bundled same-module LocalDeclaredError class declaration");
    assert!(
        ident(&rhs.0[7], relative_class),
        "relative class RHS must target its bundled declaration {relative_class}: {:#?}",
        rhs.0[7]
    );
    assert!(
        ident(&rhs.0[8], same_module_class),
        "same-module class RHS must target its bundled declaration {same_module_class}: {:#?}",
        rhs.0[8]
    );
    assert!(
        ident(&rhs.0[9], "ImportedError"),
        "bare external alias must retain ImportedError: {:#?}",
        rhs.0[9]
    );
    assert!(
        ident(&rhs.0[10], "ExternalError"),
        "bare external name must retain ExternalError: {:#?}",
        rhs.0[10]
    );
    assert!(
        dot_member(&rhs.0[11], "assert", "AssertionError"),
        "shadowed parameter member must retain local assert: {:#?}",
        rhs.0[11]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn entry_module_kind_follows_node_syntax_detection() {
    let kind = |file: &str, source: &str| {
        module_graph::entry_is_commonjs(std::path::Path::new(file), source).unwrap()
    };
    assert!(kind("a.ts", "function main(): void {}"));
    assert!(kind("a.ts", "import type { X } from './x'; export interface Y {} export type Z = number;"));
    assert!(kind("a.ts", "import fs = require('fs'); export = fs;"));
    assert!(!kind("a.ts", "import process from 'node:process';"));
    assert!(!kind("a.ts", "export const x = 1;"));
    assert!(!kind("a.ts", "export {};"));
    assert!(!kind("a.ts", "export default 1;"));
    assert!(!kind("a.mts", "function main(): void {}"));
    assert!(kind("a.cts", "function main(): void {}"));
}

#[test]
fn node_timers_value_reads_name_the_realm_global_and_calls_keep_the_shim() {
    use swc_ecma_visit::{Visit, VisitWith};
    let source = r#"
        import * as timers from 'node:timers';
        import { setImmediate as wait } from 'node:timers';
        import { setTimeout as later } from 'node:timers/promises';
        function main(): void {
            const same = timers.setTimeout === globalThis.setTimeout;
            const other = wait;
            timers.setTimeout(() => {}, 1);
            const kept = later;
        }
    "#;
    let mut module = thaw_parser::parse_typescript(source).unwrap();
    crate::module_graph::rewrite_node_timers_value_reads(&mut module);
    #[derive(Default)]
    struct ValueIdents(Vec<String>);
    impl Visit for ValueIdents {
        fn visit_expr(&mut self, expr: &thaw_parser::ast::Expr) {
            if let thaw_parser::ast::Expr::Ident(ident) = expr {
                self.0.push(ident.sym.to_string());
            }
            expr.visit_children_with(self);
        }
    }
    let mut idents = ValueIdents::default();
    module.visit_with(&mut idents);
    let count = |name: &str| idents.0.iter().filter(|ident| ident.as_str() == name).count();
    // `timers.setTimeout` as a value and `wait` (named import) name the realm globals.
    assert_eq!(count("setTimeout"), 1, "{:?}", idents.0);
    assert_eq!(count("setImmediate"), 1, "{:?}", idents.0);
    // The callee `timers.setTimeout(...)` keeps its namespace object; `timers/promises` is not a timer global.
    assert_eq!(count("timers"), 1, "{:?}", idents.0);
    assert_eq!(count("later"), 1, "{:?}", idents.0);
}

/// Bundles `source` with `node:url` exporting `URL` and `Buffer` (as flattened
/// idents) and returns every type-reference name left in the bundled module,
/// dotted for qualified names.
fn qualified_type_ref_names(source: &str) -> Vec<String> {
    use swc_ecma_visit::{Visit, VisitWith};

    #[derive(Default)]
    struct Names(Vec<String>);
    impl Visit for Names {
        fn visit_ts_type_ref(&mut self, reference: &thaw_parser::ast::TsTypeRef) {
            fn text(name: &thaw_parser::ast::TsEntityName) -> String {
                match name {
                    thaw_parser::ast::TsEntityName::Ident(ident) => ident.sym.to_string(),
                    thaw_parser::ast::TsEntityName::TsQualifiedName(qualified) => {
                        format!("{}.{}", text(&qualified.left), qualified.right.sym)
                    }
                }
            }
            self.0.push(text(&reference.type_name));
            reference.visit_children_with(self);
        }
    }

    let dir = std::env::temp_dir().join(format!("thaw qualified type {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let external_exports = std::collections::HashMap::from([(
        "node:url".to_string(),
        std::collections::HashMap::from([
            ("URL".to_string(), "__thaw_url_URL".to_string()),
            ("Buffer".to_string(), "__thaw_buffer_Buffer".to_string()),
        ]),
    )]);
    let module = module_graph::bundle(
        &entry,
        source,
        &external_exports,
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let mut names = Names::default();
    module.visit_with(&mut names);
    names.0
}

#[test]
fn qualified_namespace_type_refs_rewrite_to_the_member_target() {
    let names = qualified_type_ref_names(
        "import * as M from 'node:url';\n\
         function main(): void { const u: M.URL = new M.URL('http://a.b/c'); let b: M.Buffer; }",
    );
    assert!(names.contains(&"__thaw_url_URL".to_string()), "{names:?}");
    assert!(names.contains(&"__thaw_buffer_Buffer".to_string()), "{names:?}");
    assert!(!names.iter().any(|name| name.starts_with("M.")), "{names:?}");
}

#[test]
fn qualified_type_refs_of_a_shadowed_namespace_or_unknown_member_stay_qualified() {
    let shadowed = qualified_type_ref_names(
        "import * as M from 'node:url';\n\
         function main(M: any): void { const u: M.URL = M; }",
    );
    assert!(shadowed.contains(&"M.URL".to_string()), "{shadowed:?}");

    let unknown = qualified_type_ref_names(
        "import * as M from 'node:url';\n\
         function main(): void { const x: M.Nope | null = null; const y: Foo.Bar | null = null; }",
    );
    assert!(unknown.contains(&"M.Nope".to_string()), "{unknown:?}");
    assert!(unknown.contains(&"Foo.Bar".to_string()), "{unknown:?}");
}

#[test]
fn qualified_namespace_type_annotation_builds_and_runs() {
    let (stdout, stderr, code) = run_async_streams_program(
        "qualified-type-ref-url",
        "import * as M from 'node:url';\n\
         function main(): void { const u: M.URL = new M.URL('http://a.b/c?d=1'); console.log(u.pathname, u.search); }\n",
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "/c ?d=1\n");
}

/// Bundles `source` with `node:path` exporting `join` and `basename` and returns every
/// expression-position identifier left in the bundled module, in source order.
fn namespace_value_idents(source: &str) -> Vec<String> {
    namespace_value_idents_with(
        source,
        std::collections::HashMap::from([(
            "node:path".to_string(),
            std::collections::HashMap::from([
                ("join".to_string(), "__thaw_path_join".to_string()),
                ("basename".to_string(), "__thaw_path_basename".to_string()),
            ]),
        )]),
    )
}

/// `namespace_value_idents` over the given external export map.
fn namespace_value_idents_with(
    source: &str,
    external_exports: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
) -> Vec<String> {
    use swc_ecma_visit::{Visit, VisitWith};

    #[derive(Default)]
    struct Idents(Vec<String>);
    impl Visit for Idents {
        fn visit_expr(&mut self, expr: &thaw_parser::ast::Expr) {
            if let thaw_parser::ast::Expr::Ident(ident) = expr {
                self.0.push(ident.sym.to_string());
            }
            expr.visit_children_with(self);
        }
    }

    let dir = std::env::temp_dir().join(format!("thaw namespace value {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let module = module_graph::bundle(
        &entry,
        source,
        &external_exports,
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(dir);
    let mut idents = Idents::default();
    module.visit_with(&mut idents);
    idents.0
}

#[test]
fn bare_namespace_value_rewrites_to_a_namespace_object() {
    let idents = namespace_value_idents(
        "import * as M from 'node:path';\n\
         function main(): void { const m: any = M; console.log(typeof M, m); }",
    );
    assert!(!idents.contains(&"M".to_string()), "{idents:?}");
    // The synthesized object names the namespace's exports.
    assert!(idents.contains(&"__thaw_path_join".to_string()), "{idents:?}");
    assert!(idents.contains(&"__thaw_path_basename".to_string()), "{idents:?}");
}

#[test]
fn thaw_js_builtin_bare_namespace_is_the_module_handle_not_a_member_list() {
    // The shim binds a thaw-js builtin's own module value under BARE_NAMESPACE_EXPORT.
    let exports = std::collections::HashMap::from([(
        "node:path".to_string(),
        std::collections::HashMap::from([
            ("join".to_string(), "__thaw_path_join".to_string()),
            ("basename".to_string(), "__thaw_path_basename".to_string()),
            (
                module_graph::BARE_NAMESPACE_EXPORT.to_string(),
                "__thaw_value_node_path___namespace".to_string(),
            ),
        ]),
    )]);
    let idents = namespace_value_idents_with(
        "import * as M from 'node:path';\n\
         function main(): void { const m: any = M; console.log(typeof m.join, m.join('a', 'b')); }",
        exports,
    );
    assert!(!idents.contains(&"M".to_string()), "{idents:?}");
    assert!(idents.contains(&"__thaw_value_node_path___namespace".to_string()), "{idents:?}");
    // No per-function references: the handle stands for every export, so none is linked as a value.
    assert!(!idents.contains(&"__thaw_path_join".to_string()), "{idents:?}");
    assert!(!idents.contains(&"__thaw_path_basename".to_string()), "{idents:?}");
}

#[test]
fn shadowed_namespace_value_stays_the_local_binding() {
    let idents = namespace_value_idents(
        "import * as M from 'node:path';\n\
         function main(M: any): void { const m: any = M; }",
    );
    assert!(idents.contains(&"M".to_string()), "{idents:?}");
    assert!(!idents.contains(&"__thaw_path_basename".to_string()), "{idents:?}");
}

#[test]
fn namespace_member_access_keeps_the_flattened_export_and_skips_the_object() {
    let idents = namespace_value_idents(
        "import * as M from 'node:path';\n\
         function main(): void { console.log(M.join('a', 'b')); }",
    );
    assert!(!idents.contains(&"M".to_string()), "{idents:?}");
    assert!(idents.contains(&"__thaw_path_join".to_string()), "{idents:?}");
    // Only a bare use builds the object, so `basename` is not linked.
    assert!(!idents.contains(&"__thaw_path_basename".to_string()), "{idents:?}");
}

#[test]
fn bare_namespace_value_builds_and_runs() {
    let (stdout, stderr, code) = run_async_streams_program(
        "bare-namespace-path",
        "import * as M from 'node:path';\n\
         function main(): void { const m: any = M; console.log(typeof m.join, m.join('a', 'b'), typeof M, Object.keys(M).includes('basename')); }\n",
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "function a/b object true\n");
}

#[test]
fn bare_namespace_value_builds_and_runs_for_os_and_url() {
    let (stdout, stderr, code) = run_async_streams_program(
        "bare-namespace-os",
        "import * as O from 'node:os';\n\
         function main(): void { const m: any = O; console.log(typeof m.platform, typeof O, Object.keys(O).includes('platform'), m.EOL === O.EOL); }\n",
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "function object true true\n");

    let (stdout, stderr, code) = run_async_streams_program(
        "bare-namespace-url",
        "import * as U from 'node:url';\n\
         function main(): void { const m: any = U; console.log(typeof m.URL, typeof U, Object.keys(U).includes('URL'), m.fileURLToPath('file:///a/b')); }\n",
    );
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert_eq!(stdout, "function object true /a/b\n");
}

/// Uncaught throws/rejections print Node's value text (Error name+message and own props, `x`,
/// `{ a: 1 }`) instead of "Uncaught opaque exception", also for a thaw-js-created error (fs ENOENT).
#[test]
fn top_level_uncaught_values_report_like_node() {
    let cases: [(&str, &str, &str); 4] = [
        ("import { readFile } from 'node:fs/promises';\nawait readFile('/nonexistent-thaw-dir/x');\n", "Error: ENOENT: no such file or directory, open '/nonexistent-thaw-dir/x'", "ENOENT"),
        ("throw new Error('x');\n", "Error: x\n", ""),
        ("await Promise.reject(new Error('e'));\n", "Error: e\n", ""),
        ("throw { a: 1 };\n", "{ a: 1 }\n", ""),
    ];
    for (index, (source, expected, extra)) in cases.iter().enumerate() {
        let dir = std::env::temp_dir().join(format!("thaw-cli-uncaught_values_report_like_node-{}-{index}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("main.mjs");
        std::fs::write(&entry, source).unwrap();
        let output = dir.join("app");
        build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.starts_with(expected), "{stderr}");
        assert!(stderr.contains(extra), "{stderr}");
        assert!(!stderr.contains("opaque"), "{stderr}");
        assert_eq!(String::from_utf8_lossy(&result.stdout), "");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn variadic_builtin_call_in_a_non_entry_module_keeps_its_arguments() {
    // `path.join('/x/y', s)` in an imported module used to lower to the zero-argument shape (".").
    let dir = std::env::temp_dir().join(format!("thaw-cli-nonentry-variadic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("helper.ts"),
        "import nodePath from 'node:path';\n\
         export function j(s: string): string { return nodePath.join('/x/y', s); }\n\
         export function r(s: string): string { return nodePath.resolve('/x/y', s); }\n",
    )
    .unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, "import { j, r } from './helper.ts';\nconsole.log(j('f'), r('g'));\n").unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = std::process::Command::new(output).output().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert_eq!(String::from_utf8_lossy(&result.stdout), "/x/y/f /x/y/g\n");
}

#[test]
fn function_body_declarations_shadow_module_level_names() {
    let dir = std::env::temp_dir().join(format!("thaw body shadow {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"
        const num = 10;
        function declared(): number { const num = 20; return num; }
        const arrow = (): number => { const num = 30; return num; };
        class Holder {
            constructor() { const num = 40; console.log(num); }
            get value(): number { const num = 50; return num; }
            method(): number { const num = 60; return num; }
        }
        console.log(declared(), arrow(), num);
    "#;
    std::fs::write(&entry, source).unwrap();
    let module = module_graph::bundle(
        &entry, source, &std::collections::HashMap::new(), &std::collections::HashMap::new(),
        &std::collections::HashMap::new(), &std::collections::HashMap::new(),
    ).unwrap();
    let program = thaw_hir::lower_module(&module).unwrap();
    for function in &program.functions {
        let body = format!("{:?}", function.body);
        assert!(!body.contains("__thawmod0_num"), "{} reads the module-level `num`: {body}", function.name);
    }
}
