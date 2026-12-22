/// `(package, name, alias)` -- see `rewrite_qualified_calls`. `package`
/// here is the *qualifier identifier* (`qualifier_identifier`), not
/// necessarily the real package name.
type QualifiedCallRewrite = (String, String, String);
/// `(qualifier, class, [(argument_count, helper, parameter_types)])`.
type ClassConstructorRewrite = (
    String,
    String,
    Vec<(usize, String, Vec<thaw_hir::HirType>)>,
);
/// `(class, method, helper, argument_count, has_callback, parameter_types,
/// return_instance_class)`.
type ClassMethodRewrite = (
    String,
    String,
    String,
    usize,
    bool,
    Vec<thaw_hir::HirType>,
    Option<String>,
);
#[cfg(test)]
type TestClassMethodRewrite = (
    String,
    String,
    String,
    usize,
    bool,
    Vec<thaw_hir::HirType>,
);
/// `(argument_count, rendered return, return class, params, returns void)` of an emitted class-method overload.
type EmittedOverload = (usize, String, Option<String>, Vec<(String, thaw_hir::HirType)>, bool);
type GeneratedClassMethod = (
    String,
    String,
    usize,
    bool,
    Vec<thaw_hir::HirType>,
    Option<String>,
);
enum ClassMethodContext {
    CallbackInstance(String, usize, usize, String),
    LiteralArgument(String, usize, String),
}
/// `(function name, helper symbol, min arity, max arity, parameter
/// types, parameter field constraints, generic info)` -- a registry
/// Fallback function with more than one `.d.ts` overload (real example:
/// uuid's `v4`, a `(options?): string` overload alongside a generic
/// `<TBuf extends Uint8Array = Uint8Array>(options, buf, offset?):
/// TBuf` one) that "first successful overload wins" (below) can't fully
/// expose through a single bare-name alias. Each overload gets its own
/// helper symbol here; `class_methods.rs`'s
/// `rewrite_external_class_methods_with_static` picks between them at
/// each real call site by arity and, on a tie, `overload_type_score`
/// against the call's actual argument types -- the same mechanism
/// already used for external class method/constructor overloads. The
/// parameter field constraints (index-aligned with the parameter
/// types) let that same dispatch additionally disqualify a candidate
/// whose declared parameter widened to opaque `Json`/`JsValue` (an
/// unresolvable external interface, real example: tar's own
/// `TarOptionsWithAliasesAsyncFile` vs `...AsyncNoFile`, distinguished
/// only by whether a `file` key is required or forced absent) but whose
/// original type still carries a checkable required/excluded key --
/// see `thaw_bridge::FieldConstraints`'s own doc comment.
type FallbackFunctionOverloadRewrite = (
    String,
    String,
    usize,
    usize,
    Vec<thaw_hir::HirType>,
    Vec<Option<thaw_bridge::FieldConstraints>>,
    Option<thaw_bridge::DtsGenericFunction>,
);
/// `(class, property, helper)` for an instance getter.
type ClassGetterRewrite = (String, String, String);
/// `(class, property, helper, value_type)` for an instance setter.
type ClassSetterRewrite = (String, String, String, thaw_hir::HirType);
/// `(qualifier, class, property, helper)` for a static getter.
type StaticClassGetterRewrite = (String, String, String, String);
/// `(qualifier, class, property, helper, value_type)` for a static setter.
type StaticClassSetterRewrite = (String, String, String, String, thaw_hir::HirType);
/// `(qualifier, class, method, helper, argument_count, has_callback, parameter_types)`.
type StaticClassMethodRewrite = (
    String,
    String,
    String,
    String,
    usize,
    bool,
    Vec<thaw_hir::HirType>,
);

fn supported_class_method_param(ty: &thaw_bridge::DtsType, index: usize, len: usize) -> bool {
    matches!(ty, thaw_bridge::DtsType::Unsupported(reason) if reason == "`any` is not supported")
        || matches!(
        ty,
        thaw_bridge::DtsType::Native(
            thaw_hir::HirType::F64
                | thaw_hir::HirType::Str
                | thaw_hir::HirType::Bool
                | thaw_hir::HirType::Json
        )
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(thaw_hir::HirType::Object(fields))
            if fields.iter().all(|(_, field)| supported_json_collection_element(field))
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(
            thaw_hir::HirType::Optional(payload)
                | thaw_hir::HirType::Nullable(payload)
                | thaw_hir::HirType::Nullish(payload)
        )
            if supported_json_collection_element(payload)
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(thaw_hir::HirType::Array(element))
            if supported_json_collection_element(element)
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(thaw_hir::HirType::Tuple(elements))
            if elements.iter().all(|element| render_dynamic_type(element).is_some())
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(thaw_hir::HirType::Function(params, ret))
            if index + 1 == len
                && params.len() <= 2
                && params.iter().all(|param| *param == thaw_hir::HirType::Json)
                && matches!(**ret, thaw_hir::HirType::Json | thaw_hir::HirType::Void)
    )
}

fn supported_class_method_return(ty: &thaw_bridge::DtsType) -> bool {
    matches!(
        ty,
        thaw_bridge::DtsType::Native(
            thaw_hir::HirType::F64
                | thaw_hir::HirType::Str
                | thaw_hir::HirType::Bool
                | thaw_hir::HirType::Json
                | thaw_hir::HirType::JsValue
                | thaw_hir::HirType::Void
                | thaw_hir::HirType::Object(_)
        )
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(
            thaw_hir::HirType::Optional(payload)
                | thaw_hir::HirType::Nullable(payload)
                | thaw_hir::HirType::Nullish(payload)
        )
            if supported_json_collection_element(payload)
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(thaw_hir::HirType::Array(element))
            if supported_json_collection_element(element)
    ) || matches!(
        ty,
        thaw_bridge::DtsType::Native(thaw_hir::HirType::Tuple(elements))
            if elements.iter().all(|element| render_dynamic_type(element).is_some())
    )
}

/// `napi` picks which backend the generated declaration's symbol resolves
/// to at lower time -- `__thaw_typed_napi_`/`DynamicBackend::Napi` for a
/// real native addon class, `__thaw_typed_tjs_`/`DynamicBackend::ThawJs`
/// for a thaw-js one (real example: hono's `Hono`) -- decoded by
/// `dynamic_symbol`, the same convention `generate_napi_class_method_
/// overloads` already uses. The `$new$Class$arityN` runtime-key scheme
/// itself is identical either way; `napi_constructor_export_name`/its
/// thaw-js counterpart both strip the same prefix back off.
fn generate_napi_class_constructors(
    class: &thaw_bridge::DtsClass,
    napi: bool,
    observed_arities: &std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
    shim: &mut String,
) -> Vec<(usize, String, Vec<thaw_hir::HirType>)> {
    if !class.constructible {
        return Vec::new();
    }
    let prefix = if napi { "napi" } else { "tjs" };
    let mut helpers = Vec::new();
    for (overload_index, constructor) in class.constructors.iter().enumerate() {
        // Checked per arity, not once for the whole constructor. Types the
        // declaration parser cannot classify still cross the dynamic ABI as
        // Json, matching ordinary Fallback function parameters.
        let mut arities = (constructor.required_params..=constructor.params.len())
            .collect::<std::collections::BTreeSet<_>>();
        if constructor.rest_param.is_some() {
            arities.extend(observed_arities.get(&class.name).into_iter().flatten()
                .copied().filter(|arity| *arity >= constructor.required_params));
        }
        for arity in arities {
            let mut params = constructor.params[..arity.min(constructor.params.len())].to_vec();
            if let Some((name, ty)) = &constructor.rest_param {
                for index in constructor.params.len()..arity {
                    params.push((format!("{name}{index}"), ty.clone()));
                }
            }
            if !params.iter().all(|(_, ty)| match ty {
                thaw_bridge::DtsType::Native(native) => render_dynamic_type(native).is_some(),
                thaw_bridge::DtsType::Unsupported(_) => true,
            }) {
                continue;
            }
            let parameter_types = params
                .iter()
                .map(|(_, ty)| match ty {
                    thaw_bridge::DtsType::Native(ty) => ty.clone(),
                    thaw_bridge::DtsType::Unsupported(_) => thaw_hir::HirType::Json,
                })
                .collect::<Vec<_>>();
            if helpers.iter().any(|(existing_arity, _, existing_types)| {
                *existing_arity == arity && existing_types == &parameter_types
            }) {
                continue;
            }
            let rendered = params
                .iter()
                .map(|(name, ty)| match ty {
                    thaw_bridge::DtsType::Native(ty) => {
                        format!("{name}: {}", render_dynamic_type(ty).unwrap())
                    }
                    thaw_bridge::DtsType::Unsupported(_) => format!("{name}: Json"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let overload = if class.constructors.len() > 1 {
                format!("$overload{overload_index}")
            } else {
                String::new()
            };
            let runtime_key = format!("$new${}$arity{arity}{overload}", class.name);
            let encoded = runtime_key
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let symbol = format!("__thaw_typed_{prefix}_{encoded}");
            shim.push_str(&format!(
                "declare function {symbol}({rendered}): JsValue;\n"
            ));
            helpers.push((arity, symbol, parameter_types));
        }
    }
    if class.constructors.is_empty() {
        let runtime_key = format!("$new${}$arity0", class.name);
        let encoded = runtime_key
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let symbol = format!("__thaw_typed_{prefix}_{encoded}");
        shim.push_str(&format!(
            "declare function {symbol}(): JsValue;\n"
        ));
        helpers.push((0, symbol, Vec::new()));
    }
    helpers
}

/// A single callable that dispatches a Fallback class construction to the
/// right per-arity `$new$` helper by the number of real arguments.
///
/// `generate_napi_class_constructors` emits one ambient
/// `$new${class}$arityN` symbol per constructor arity. A *direct*
/// `new Class(...)` never needs this wrapper: the source-level
/// `rewrite_external_class_constructors` picks the matching arity at the
/// call site. But a class reached through a namespace member alias
/// (`new winston.transports.Console(options)`) resolves through
/// `package_exports` to exactly one symbol, so `class_targets` needs a
/// single entry that accepts every arity this class declares. Without it,
/// the alias always bound arity 0 and any real argument was rejected
/// ("function `...$arity0` expects 0 argument(s), got 1").
///
/// Constructs through the ordinary `getDynamicValue`/
/// `constructDynamicValue` pair (the same `new Intl.DateTimeFormat(...)`
/// mechanism) rather than forwarding to a typed per-arity helper: the
/// class's own constructor parameters are JSON-marshaled at the *user*
/// call site, so a parameter object carrying a callback field still
/// crosses correctly as a live-handle placeholder -- forwarding a `Json`
/// argument to a typed helper instead tried to decode it back into a
/// native `CallableFunction` and failed codegen.
fn generate_class_constructor_dispatcher(
    class: &str,
    helpers: &[(usize, String, Vec<thaw_hir::HirType>)],
    shim: &mut String,
) -> Option<String> {
    if helpers.len() <= 1 {
        return None;
    }
    let encoded = format!("$new${class}")
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let name = format!("__thaw_class_ctor_{encoded}");
    shim.push_str(&format!(
        "function {name}(...args: Json[]): JsValue {{\n    return constructDynamicValue(getDynamicValue(\"{class}\"), JSON.parse(JSON.stringify(args, (_key: string, value: any) => (typeof value === \"number\" && !Number.isFinite(value) ? {{ \"$__thaw_non_finite$\": String(value) }} : value))));\n}}\n"
    ));
    Some(name)
}

/// `backend` is the symbol family: `napi` for a native addon's class, `tjs` for a thaw-js-routed one.
fn generate_napi_class_property_getter(
    class: &str,
    property: &str,
    ty: &thaw_bridge::DtsType,
    is_static: bool,
    backend: &str,
    shim: &mut String,
) -> Option<String> {
    let thaw_bridge::DtsType::Native(ty) = ty else {
        return None;
    };
    let rendered = render_dynamic_type(ty)?;
    let prefix = if is_static { "staticgetter" } else { "getter" };
    let runtime_key = format!("${prefix}${class}${property}");
    let encoded = runtime_key
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let symbol = format!("__thaw_typed_{backend}_{encoded}");
    shim.push_str(&format!(
        "declare function {symbol}({}): {rendered};\n",
        if is_static { "" } else { "receiver: JsValue" }
    ));
    Some(symbol)
}

fn generate_napi_class_property_setter(
    class: &str,
    property: &str,
    ty: &thaw_bridge::DtsType,
    is_static: bool,
    backend: &str,
    shim: &mut String,
) -> Option<(String, thaw_hir::HirType)> {
    let thaw_bridge::DtsType::Native(ty) = ty else {
        return None;
    };
    let rendered = render_dynamic_type(ty)?;
    let prefix = if is_static { "staticsetter" } else { "setter" };
    let runtime_key = format!("${prefix}${class}${property}");
    let encoded = runtime_key
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let symbol = format!("__thaw_typed_{backend}_{encoded}");
    shim.push_str(&format!(
        "declare function {symbol}({}value: {rendered}): {rendered};\n",
        if is_static { "" } else { "receiver: JsValue, " }
    ));
    Some((symbol, ty.clone()))
}

/// Per-class accessor rewrites produced by `generate_class_accessor_declarations`.
#[derive(Default)]
struct ClassAccessorRewrites {
    getters: Vec<(String, String, String)>,
    setters: Vec<ClassSetterRewrite>,
    static_getters: Vec<(String, String, String, String)>,
    static_setters: Vec<(String, String, String, String, thaw_hir::HirType)>,
}

/// Declares the instance/static getter and setter symbols of `class` (accessor methods and plain
/// properties) under `backend` (`napi` for a native addon's class, `tjs` for a thaw-js-routed one).
/// `runtime_name` is the `pkg::Class` key the runtime looks the class up by; `qualifier` is the
/// package's qualifier identifier.
fn generate_class_accessor_declarations(
    runtime_name: &str,
    class: &thaw_bridge::DtsClass,
    qualifier: &str,
    backend: &str,
    shim: &mut String,
) -> ClassAccessorRewrites {
    let mut accessors = ClassAccessorRewrites::default();
        for getter in class.methods.iter().filter(|method| {
            !method.is_static
                && method.kind == thaw_bridge::DtsMethodKind::Getter
                && method.params.is_empty()
                && supported_class_method_return(&method.ret)
        }) {
            let thaw_bridge::DtsType::Native(return_type) = &getter.ret else {
                continue;
            };
            let Some(return_type) = render_dynamic_type(return_type) else {
                continue;
            };
            let runtime_key = format!(
                "$getter${}{}",
                runtime_name,
                format_args!("${}", getter.name)
            );
            let encoded = runtime_key
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let symbol = format!("__thaw_typed_{backend}_{encoded}");
            shim.push_str(&format!(
                "declare function {symbol}(receiver: JsValue): {return_type};\n"
            ));
            accessors.getters.push((
                format!("{qualifier}::{}", class.name),
                getter.name.clone(),
                symbol,
            ));
        }
        for setter in class.methods.iter().filter(|method| {
            !method.is_static
                && method.kind == thaw_bridge::DtsMethodKind::Setter
                && method.params.len() == 1
                && supported_class_method_param(&method.params[0].1, 0, 1)
        }) {
            let thaw_bridge::DtsType::Native(value_type) = &setter.params[0].1 else {
                continue;
            };
            let Some(rendered_type) = render_dynamic_type(value_type) else {
                continue;
            };
            let runtime_key = format!(
                "$setter${}{}",
                runtime_name,
                format_args!("${}", setter.name)
            );
            let encoded = runtime_key
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let symbol = format!("__thaw_typed_{backend}_{encoded}");
            shim.push_str(&format!(
                "declare function {symbol}(receiver: JsValue, value: {rendered_type}): {rendered_type};\n"
            ));
            accessors.setters.push((
                format!("{qualifier}::{}", class.name),
                setter.name.clone(),
                symbol,
                value_type.clone(),
            ));
        }
        for getter in class.methods.iter().filter(|method| {
            method.is_static
                && method.kind == thaw_bridge::DtsMethodKind::Getter
                && method.params.is_empty()
                && supported_class_method_return(&method.ret)
        }) {
            let thaw_bridge::DtsType::Native(return_type) = &getter.ret else {
                continue;
            };
            let Some(return_type) = render_dynamic_type(return_type) else {
                continue;
            };
            let runtime_key = format!(
                "$staticgetter${}{}",
                runtime_name,
                format_args!("${}", getter.name)
            );
            let encoded = runtime_key
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let symbol = format!("__thaw_typed_{backend}_{encoded}");
            shim.push_str(&format!("declare function {symbol}(): {return_type};\n"));
            accessors.static_getters.push((
                qualifier.to_string(),
                class.name.clone(),
                getter.name.clone(),
                symbol,
            ));
        }
        for setter in class.methods.iter().filter(|method| {
            method.is_static
                && method.kind == thaw_bridge::DtsMethodKind::Setter
                && method.params.len() == 1
                && supported_class_method_param(&method.params[0].1, 0, 1)
        }) {
            let thaw_bridge::DtsType::Native(value_type) = &setter.params[0].1 else {
                continue;
            };
            let Some(rendered_type) = render_dynamic_type(value_type) else {
                continue;
            };
            let runtime_key = format!(
                "$staticsetter${}{}",
                runtime_name,
                format_args!("${}", setter.name)
            );
            let encoded = runtime_key
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let symbol = format!("__thaw_typed_{backend}_{encoded}");
            shim.push_str(&format!(
                "declare function {symbol}(value: {rendered_type}): {rendered_type};\n"
            ));
            accessors.static_setters.push((
                qualifier.to_string(),
                class.name.clone(),
                setter.name.clone(),
                symbol,
                value_type.clone(),
            ));
        }
        for property in &class.properties {
            let has_getter = class.methods.iter().any(|method| {
                method.name == property.name
                    && method.is_static == property.is_static
                    && method.kind == thaw_bridge::DtsMethodKind::Getter
            });
            if !has_getter {
                if let Some(symbol) = generate_napi_class_property_getter(
                    runtime_name,
                    &property.name,
                    &property.ty,
                    property.is_static,
                    backend,
                    shim,
                ) {
                    if property.is_static {
                        accessors.static_getters.push((
                            qualifier.to_string(),
                            class.name.clone(),
                            property.name.clone(),
                            symbol,
                        ));
                    } else {
                        accessors.getters.push((
                            format!("{qualifier}::{}", class.name),
                            property.name.clone(),
                            symbol,
                        ));
                    }
                }
            }

            let has_setter = class.methods.iter().any(|method| {
                method.name == property.name
                    && method.is_static == property.is_static
                    && method.kind == thaw_bridge::DtsMethodKind::Setter
            });
            if !property.readonly && !has_setter {
                if let Some((symbol, value_type)) = generate_napi_class_property_setter(
                    runtime_name,
                    &property.name,
                    &property.ty,
                    property.is_static,
                    backend,
                    shim,
                ) {
                    if property.is_static {
                        accessors.static_setters.push((
                            qualifier.to_string(),
                            class.name.clone(),
                            property.name.clone(),
                            symbol,
                            value_type,
                        ));
                    } else {
                        accessors.setters.push((
                            format!("{qualifier}::{}", class.name),
                            property.name.clone(),
                            symbol,
                            value_type,
                        ));
                    }
                }
            }
        }
    accessors
}

/// Generates one `declare function __thaw_typed_{napi,tjs}_<hex>(...)`
/// ambient declaration per callable overload/arity of `class`'s instance
/// or static methods (matching `method.is_static == is_static`), and
/// returns the `(method_name, symbol, argument_count, has_callback,
/// parameter_types)` tuples `class_method_rewrites`/
/// `static_class_method_rewrites` need to rewrite ordinary
/// `instance.method(...)` call syntax into a call to the right one.
///
/// `napi` selects which backend the generated declaration's symbol
/// resolves to at lower time (`__thaw_typed_napi_`/`DynamicBackend::Napi`
/// vs. `__thaw_typed_tjs_`/`DynamicBackend::ThawJs`, decoded by
/// `dynamic_symbol`) -- the runtime-key scheme itself (`$method$Class
/// $name$overloadN$arityM`, read back by `compile_typed_napi_method`,
/// which despite the name now serves both backends) is identical either
/// way, so this one generator covers a native addon's class (`napi:
/// true`) and a Fallback/thaw-js one (`napi: false`, real example:
/// dayjs's `Dayjs`) alike. A trailing callback parameter is excluded for
/// the thaw-js backend, which doesn't marshal one yet (see
/// `compile_typed_napi_method`'s explicit guard).
#[cfg(test)]
fn generate_napi_class_method_overloads(
    class: &thaw_bridge::DtsClass,
    is_static: bool,
    observed_arities: &std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
    shim: &mut String,
    napi: bool,
) -> Vec<(String, String, usize, bool, Vec<thaw_hir::HirType>)> {
    generate_napi_class_method_overloads_with_callback_instances(
        class,
        is_static,
        observed_arities,
        shim,
        napi,
        false,
        &mut Vec::new(),
    )
    .into_iter()
    .map(|(method, symbol, arity, callback, params, _)| {
        (method, symbol, arity, callback, params)
    })
    .collect()
}

/// `thaw_js` marks a thaw-js-routed class: a method whose declared return is a union with a
/// `Promise<T>` member (`Response | Promise<Response>`) gets a `$await` runtime-key suffix there, which
/// makes thaw-js settle the returned Promise (`class_call` flag bit 2). thaw-js keys are unchanged.
fn generate_napi_class_method_overloads_with_callback_instances(
    class: &thaw_bridge::DtsClass,
    is_static: bool,
    observed_arities: &std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
    shim: &mut String,
    napi: bool,
    thaw_js: bool,
    method_contexts: &mut Vec<ClassMethodContext>,
) -> Vec<GeneratedClassMethod> {
    let mut generated = Vec::new();
    let mut method_names = std::collections::HashSet::new();
    for method in &class.methods {
        if class.name.rsplit("::").next() == Some("Buffer") && method.name == "toString" {
            continue;
        }
        if method.is_static != is_static
            || method.kind != thaw_bridge::DtsMethodKind::Method
            || !method_names.insert(method.name.clone())
        {
            continue;
        }
        let overloads = class
            .methods
            .iter()
            .filter(|candidate| {
                candidate.name == method.name
                    && candidate.is_static == is_static
                    && candidate.kind == thaw_bridge::DtsMethodKind::Method
            })
            .filter(|candidate| {
                !napi || supported_class_method_return(&candidate.ret)
            })
            .collect::<Vec<_>>();
        let overload_count = overloads.len();
        // (argument_count, rendered return, return class, params) of each overload emitted below.
        let mut emitted: Vec<EmittedOverload> = Vec::new();
        for (overload_index, overload) in overloads.into_iter().enumerate() {
            let return_type = if overload.return_instance_class.is_some() {
                Some("JsValue".to_string())
            } else {
                match &overload.ret {
                thaw_bridge::DtsType::Native(return_type) => {
                    if *return_type == thaw_hir::HirType::Void {
                        Some("Json".to_string())
                    } else {
                        render_dynamic_type(return_type)
                    }
                }
                thaw_bridge::DtsType::Unsupported(_) if !napi => Some("JsValue".to_string()),
                thaw_bridge::DtsType::Unsupported(_) => None,
                }
            };
            let Some(return_type) = return_type else {
                continue;
            };
            let argument_counts = if overload.rest_param.is_some() {
                observed_arities
                    .get(&method.name)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|count| *count >= overload.required_params)
                    .collect::<Vec<_>>()
            } else {
                (overload.required_params..=overload.params.len()).collect()
            };
            for argument_count in argument_counts {
                let fixed_count = argument_count.min(overload.params.len());
                if napi
                    && (!overload.params[..fixed_count]
                        .iter()
                        .enumerate()
                        .all(|(index, (_, ty))| {
                            supported_class_method_param(ty, index, fixed_count)
                        })
                        || (argument_count > overload.params.len()
                            && overload.rest_param.as_ref().is_none_or(|(_, ty)| {
                                !supported_class_method_param(ty, 0, 1)
                            })))
                {
                    continue;
                }
                let mut included_params = overload.params[..fixed_count]
                    .iter()
                    .filter_map(|(name, ty)| match ty {
                        thaw_bridge::DtsType::Native(ty) => Some((name.clone(), ty.clone())),
                        thaw_bridge::DtsType::Unsupported(reason)
                            if !napi || reason == "`any` is not supported" =>
                        {
                            Some((name.clone(), thaw_hir::HirType::Json))
                        }
                        thaw_bridge::DtsType::Unsupported(_) => None,
                    })
                    .collect::<Vec<_>>();
                if argument_count > overload.params.len() {
                    let Some((name, rest_type)) = &overload.rest_param else {
                        continue;
                    };
                    let rest_type = match rest_type {
                        thaw_bridge::DtsType::Native(ty) => ty.clone(),
                        thaw_bridge::DtsType::Unsupported(reason)
                            if !napi || reason == "`any` is not supported" =>
                        {
                            thaw_hir::HirType::Json
                        }
                        thaw_bridge::DtsType::Unsupported(_) => continue,
                    };
                    included_params.extend(
                        (overload.params.len()..argument_count)
                            .map(|index| (format!("{name}{index}"), rest_type.clone())),
                    );
                }
                let params = (if is_static {
                    Vec::new()
                } else {
                    vec!["receiver: JsValue".to_string()]
                })
                .into_iter()
                .chain(included_params.iter().map(|(name, ty)| {
                    format!(
                        "{name}: {}",
                        render_dynamic_type(ty).expect("filtered above")
                    )
                }))
                .collect::<Vec<_>>()
                .join(", ");
                let has_callback = matches!(
                    included_params.last(),
                    Some((_, thaw_hir::HirType::Function(_, _) | thaw_hir::HirType::CallableFunction(..)))
                );
                let await_suffix = if thaw_js
                    && !napi
                    && matches!(&overload.ret, thaw_bridge::DtsType::Unsupported(reason)
                        if reason.starts_with(thaw_bridge::UNION_PROMISE_UNSUPPORTED))
                {
                    "$await"
                } else {
                    ""
                };
                let runtime_key = format!(
                    "{}{}${}$overload{overload_index}$arity{argument_count}{await_suffix}",
                    match (is_static, &overload.ret) {
                        (true, thaw_bridge::DtsType::Native(thaw_hir::HirType::Void)) => {
                            "$staticmethodvoid$"
                        }
                        (true, _) => "$staticmethod$",
                        (false, thaw_bridge::DtsType::Native(thaw_hir::HirType::Void)) => {
                            "$methodvoid$"
                        }
                        (false, _) => "$method$",
                    },
                    class.name,
                    method.name
                );
                let encoded = runtime_key
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                let symbol = format!(
                    "__thaw_typed_{}_{encoded}",
                    if napi { "napi" } else { "tjs" }
                );
                shim.push_str(&format!(
                    "declare function {symbol}({params}): {return_type};\n"
                ));
                for (argument_index, classes) in overload
                    .callback_instance_classes
                    .iter()
                    .take(fixed_count)
                    .enumerate()
                {
                    for (parameter_index, class) in classes.iter().enumerate() {
                        if let Some(class) = class {
                            method_contexts.push(ClassMethodContext::CallbackInstance(
                                symbol.clone(),
                                argument_index,
                                parameter_index,
                                class.clone(),
                            ));
                        }
                    }
                }
                for (argument_index, literal) in overload
                    .literal_params
                    .iter()
                    .take(fixed_count)
                    .enumerate()
                {
                    if let Some(literal) = literal {
                        method_contexts.push(ClassMethodContext::LiteralArgument(
                            symbol.clone(),
                            argument_index,
                            literal.clone(),
                        ));
                    }
                }
                emitted.push((
                    argument_count,
                    return_type.clone(),
                    overload.return_instance_class.clone(),
                    included_params.clone(),
                    matches!(&overload.ret, thaw_bridge::DtsType::Native(thaw_hir::HirType::Void)),
                ));
                generated.push((
                    method.name.clone(),
                    symbol,
                    argument_count,
                    has_callback,
                    included_params.into_iter().map(|(_, ty)| ty).collect(),
                    overload.return_instance_class.clone(),
                ));
            }
        }
        // Overloads of one arity that disagree at a parameter (`write(chunk, encoding: string)` vs `write(chunk,
        // callback)`) cannot be told apart for an argument whose static type is unknown (`any`): stringifying it into
        // the first overload's `encoding` is wrong when it holds a function. One more candidate takes `Json` at the
        // disagreeing positions, so the runtime method (which implements the overload dispatch itself) sees the value
        // as is. Scoring picks it only for unknown arguments; a typed argument still prefers its exact overload.
        let mut arities = emitted.iter().map(|entry| entry.0).collect::<Vec<_>>();
        arities.sort_unstable();
        arities.dedup();
        for argument_count in arities {
            let group = emitted
                .iter()
                .filter(|entry| entry.0 == argument_count)
                .collect::<Vec<_>>();
            let first = group[0];
            if group.len() < 2
                || group.iter().any(|entry| entry.1 != first.1 || entry.2 != first.2)
                || group.iter().any(|entry| entry.3.len() != first.3.len() || entry.4 != first.4)
            {
                continue;
            }
            let merged = first
                .3
                .iter()
                .enumerate()
                .map(|(index, (name, ty))| {
                    let same = group.iter().all(|entry| &entry.3[index].1 == ty);
                    (name.clone(), if same { ty.clone() } else { thaw_hir::HirType::Json })
                })
                .collect::<Vec<_>>();
            if merged.iter().zip(&first.3).all(|(left, right)| left.1 == right.1) {
                continue;
            }
            let params = (if is_static {
                Vec::new()
            } else {
                vec!["receiver: JsValue".to_string()]
            })
            .into_iter()
            .chain(merged.iter().map(|(name, ty)| {
                format!("{name}: {}", render_dynamic_type(ty).expect("rendered for the overloads above"))
            }))
            .collect::<Vec<_>>()
            .join(", ");
            let runtime_key = format!(
                "{}{}${}$overload{overload_count}$arity{argument_count}",
                match (is_static, first.4) {
                    (true, true) => "$staticmethodvoid$",
                    (true, false) => "$staticmethod$",
                    (false, true) => "$methodvoid$",
                    (false, false) => "$method$",
                },
                class.name,
                method.name
            );
            let encoded = runtime_key
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let symbol = format!("__thaw_typed_{}_{encoded}", if napi { "napi" } else { "tjs" });
            shim.push_str(&format!("declare function {symbol}({params}): {};\n", first.1));
            generated.push((
                method.name.clone(),
                symbol,
                argument_count,
                false,
                merged.into_iter().map(|(_, ty)| ty).collect(),
                first.2.clone(),
            ));
        }
    }
    generated
}
type ExternalExports = std::collections::HashMap<String, std::collections::HashMap<String, String>>;
/// `package name -> names that package's own `.d.ts` re-exports as a
/// self-referential namespace alias for its own export table` -- see
/// `thaw_bridge::self_referential_namespace_aliases`'s own doc comment.
/// Only ever populated for a package that actually has one (most
/// packages don't, so this stays empty for them).
type ExternalNamespaceAliases = std::collections::HashMap<String, std::collections::HashSet<String>>;
/// `package name -> { namespace name -> { member name -> real flattened
/// function name } }` -- see `thaw_bridge::nested_namespace_members`'s
/// own doc comment. Only ever populated for a package that actually has
/// one (most packages don't, so this stays empty for them).
type ExternalNestedNamespaces = std::collections::HashMap<
    String,
    std::collections::HashMap<String, std::collections::HashMap<String, String>>,
>;
type RegistryShims = (
    String,
    Vec<PathBuf>,
    Vec<QualifiedCallRewrite>,
    Vec<ClassConstructorRewrite>,
    Vec<ClassMethodRewrite>,
    Vec<ClassMethodContext>,
    Vec<StaticClassMethodRewrite>,
    Vec<ClassGetterRewrite>,
    Vec<ClassSetterRewrite>,
    Vec<StaticClassGetterRewrite>,
    Vec<StaticClassSetterRewrite>,
    Vec<FactoryClassRewrite>,
    Vec<FallbackFunctionOverloadRewrite>,
    ExternalExports,
    ExternalNamespaceAliases,
    ExternalNestedNamespaces,
    ExternalExportAssignments,
    std::collections::HashMap<String, usize>,
    std::collections::BTreeSet<&'static str>,
    JitSymbolOrigins,
);
/// `package -> the symbol its own `export = X;` assignment names`, for a
/// bare `import * as X from "pkg"` (`module_graph.rs`).
type ExternalExportAssignments = std::collections::HashMap<String, String>;
type JitSymbolOrigins = std::collections::HashMap<String, (String, String)>;

/// `(package-qualified factory function, package-qualified class)` -- a Fallback factory function
/// call (real example: dayjs's `dayjs(...)`) that should be tracked as
/// producing an instance of that class, the same way `new ClassName(...)`
/// already is (see `class_methods.rs`'s `constructed_class`), even
/// though the call itself doesn't say `new`. Imported aliases resolve
/// through their package; a bare name resolves only when unique.
type FactoryClassRewrite = (String, String);

/// The identifier a user writes as the object in `pkg.name(...)`
/// qualified-call syntax for a `--use`d package. A scoped package's real
/// name (`@hapi/hoek`) isn't a valid identifier at all (`@`, `/`), so
/// this uses its last path segment (`hoek`) instead -- an unscoped name
/// has no `/` to split on and passes through unchanged. Two different
fn qualifier_identifier(package: &str) -> &str {
    package.rsplit('/').next().unwrap_or(package)
}

fn package_qualifier_identifiers<'a>(
    packages: impl IntoIterator<Item = &'a str>,
) -> std::collections::HashMap<String, String> {
    let packages = packages
        .into_iter()
        .map(str::to_string)
        .collect::<std::collections::BTreeSet<_>>();
    let mut counts = std::collections::HashMap::new();
    for package in &packages {
        *counts
            .entry(qualifier_identifier(package).to_string())
            .or_insert(0usize) += 1;
    }
    let candidates = packages
        .into_iter()
        .map(|package| {
            let base = qualifier_identifier(&package);
            let qualifier = if counts[base] == 1 {
                base.to_string()
            } else {
                sanitize_identifier(&package)
            };
            (package, qualifier)
        })
        .collect::<Vec<_>>();
    let mut candidate_counts = std::collections::HashMap::new();
    for (_, candidate) in &candidates {
        *candidate_counts.entry(candidate.clone()).or_insert(0usize) += 1;
    }
    candidates
        .into_iter()
        .map(|(package, candidate)| {
            if candidate_counts[candidate.as_str()] == 1 {
                (package, candidate)
            } else {
                let encoded = package
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                (package, format!("{candidate}__{encoded}"))
            }
        })
        .collect()
}

fn is_native_builtin(package: &str) -> bool {
    package == "node:http"
}


/// Resolve local import spellings to the package qualifier and exported class
/// name used by constructor helpers. Unresolved imports still reserve their
/// local name, so they cannot fall through to a different package's bare class.
#[allow(clippy::type_complexity)]
fn constructor_imports(
    module: &thaw_parser::ast::Module,
    package_qualifiers: &std::collections::HashMap<String, String>,
) -> (
    std::collections::HashMap<String, (String, String)>,
    std::collections::HashMap<String, String>,
    std::collections::HashSet<String>,
) {
    use thaw_parser::ast::{ImportSpecifier, ModuleDecl, ModuleExportName, ModuleItem};
    let mut named = std::collections::HashMap::new();
    let mut namespaces = std::collections::HashMap::new();
    let mut imported = std::collections::HashSet::new();
    for item in &module.body {
        let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item else { continue; };
        let qualifier = import.src.value.as_str()
            .and_then(|source| {
                package_qualifiers
                    .get(source)
                    .or_else(|| package_qualifiers.get(&format!("node:{source}")))
            });
        for specifier in &import.specifiers {
            let local = match specifier {
                ImportSpecifier::Named(value) => value.local.sym.to_string(),
                ImportSpecifier::Default(value) => value.local.sym.to_string(),
                ImportSpecifier::Namespace(value) => value.local.sym.to_string(),
            };
            imported.insert(local.clone());
            let Some(qualifier) = qualifier else { continue; };
            if import.type_only { continue; }
            match specifier {
                ImportSpecifier::Named(value) if !value.is_type_only => {
                    let exported = match &value.imported {
                        Some(ModuleExportName::Ident(name)) => name.sym.to_string(),
                        Some(ModuleExportName::Str(name)) => name.value.as_str()
                            .unwrap_or_default().to_string(),
                        None => value.local.sym.to_string(),
                    };
                    named.insert(local, (qualifier.clone(), exported));
                }
                ImportSpecifier::Default(_) => {
                    named.insert(local.clone(), (qualifier.clone(), "default".to_string()));
                    namespaces.insert(local, qualifier.clone());
                }
                ImportSpecifier::Namespace(_) => {
                    namespaces.insert(local, qualifier.clone());
                }
                _ => {}
            }
        }
    }
    (named, namespaces, imported)
}

fn observed_constructor_arities_named(
    source: &str,
    source_name: &thaw_parser::common::FileName,
) -> Result<std::collections::HashMap<String, std::collections::BTreeSet<usize>>, String> {
    use swc_ecma_visit::{Visit, VisitWith};
    use thaw_parser::ast::{CallExpr, Callee, Expr, MemberProp, NewExpr};
    #[derive(Default)]
    struct Finder {
        arities: std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
    }
    fn dotted_name(callee: &Expr) -> Option<String> {
        match callee {
            Expr::Ident(name) => Some(name.sym.to_string()),
            Expr::Member(member) => {
                let mut parts = Vec::new();
                let mut current = member;
                let root = loop {
                    let MemberProp::Ident(property) = &current.prop else { break None; };
                    parts.push(property.sym.to_string());
                    match current.obj.as_ref() {
                        Expr::Ident(root) => break Some(root.sym.to_string()),
                        Expr::Member(parent) => current = parent,
                        _ => break None,
                    }
                };
                root.map(|root| {
                    parts.push(root);
                    parts.reverse();
                    parts.join(".")
                })
            }
            _ => None,
        }
    }
    impl Visit for Finder {
        fn visit_new_expr(&mut self, expression: &NewExpr) {
            if let Some(name) = dotted_name(expression.callee.as_ref()) {
                self.arities.entry(name).or_default()
                    .insert(expression.args.as_ref().map_or(0, Vec::len));
            }
            expression.visit_children_with(self);
        }
        // A legacy node class called without `new` (`http.Agent(options)`, `net.Stream(options)`)
        // constructs too, so its call arities count as constructor arities.
        fn visit_call_expr(&mut self, call: &CallExpr) {
            if let Callee::Expr(callee) = &call.callee {
                if let Some(name) = dotted_name(callee) {
                    self.arities.entry(name).or_default().insert(call.args.len());
                }
            }
            call.visit_children_with(self);
        }
    }
    let (module, _) = thaw_parser::parse_typescript_with_source_map_named(source, source_name.clone())?;
    let mut finder = Finder::default();
    module.visit_with(&mut finder);
    Ok(finder.arities)
}

/// The argument counts a call can reach: a spread argument (`f(a, ...rest)`) stands for any number
/// of values, so every count from the non-spread arguments up to that plus `MAX_SPREAD_ARITY`.
/// ponytail: wrappers cover at most `MAX_SPREAD_ARITY` spread values; raise it if a real call needs more.
fn call_arities(call: &thaw_parser::ast::CallExpr) -> std::ops::RangeInclusive<usize> {
    const MAX_SPREAD_ARITY: usize = 32;
    let fixed = call.args.iter().filter(|argument| argument.spread.is_none()).count();
    if fixed == call.args.len() {
        fixed..=fixed
    } else {
        fixed..=fixed + MAX_SPREAD_ARITY
    }
}

fn observed_member_call_arities_named(
    source: &str,
    source_name: &thaw_parser::common::FileName,
) -> Result<std::collections::HashMap<String, std::collections::BTreeSet<usize>>, String> {
    use swc_ecma_visit::{Visit, VisitWith};
    use thaw_parser::ast::{CallExpr, Callee, Expr, MemberProp, TaggedTpl};

    #[derive(Default)]
    struct Finder {
        arities: std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
    }

    impl Visit for Finder {
        fn visit_call_expr(&mut self, call: &CallExpr) {
            if let Callee::Expr(callee) = &call.callee {
                if let Expr::Member(member) = callee.as_ref() {
                    if let MemberProp::Ident(method) = &member.prop {
                        self.arities
                            .entry(method.sym.to_string())
                            .or_default()
                            .extend(call_arities(call));
                    }
                }
            }
            call.visit_children_with(self);
        }

        // A tagged template is a call too: the strings array, then one argument per substitution.
        fn visit_tagged_tpl(&mut self, tagged: &TaggedTpl) {
            if let Expr::Member(member) = tagged.tag.as_ref() {
                if let MemberProp::Ident(method) = &member.prop {
                    self.arities
                        .entry(method.sym.to_string())
                        .or_default()
                        .insert(1 + tagged.tpl.exprs.len());
                }
            }
            tagged.visit_children_with(self);
        }
    }

    let (module, _) = thaw_parser::parse_typescript_with_source_map_named(source, source_name.clone())?;
    let mut finder = Finder::default();
    module.visit_with(&mut finder);
    Ok(finder.arities)
}

/// Like `observed_member_call_arities`, but for a plain call through a bare
/// identifier (`clsx(...)`) rather than `obj.method(...)` -- the shape a
/// package's own top-level Fallback function is actually called through
/// once imported. Keyed by that bare name only, same limitation as the
/// member version: two same-named imports from different packages share
/// one observed-arity set.
fn observed_identifier_call_arities_named(
    source: &str,
    source_name: &thaw_parser::common::FileName,
) -> Result<std::collections::HashMap<String, std::collections::BTreeSet<usize>>, String> {
    use swc_ecma_visit::{Visit, VisitWith};
    use thaw_parser::ast::{CallExpr, Callee, Expr, TaggedTpl};

    #[derive(Default)]
    struct Finder {
        arities: std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
    }

    impl Visit for Finder {
        fn visit_call_expr(&mut self, call: &CallExpr) {
            if let Callee::Expr(callee) = &call.callee {
                if let Expr::Ident(name) = callee.as_ref() {
                    self.arities
                        .entry(name.sym.to_string())
                        .or_default()
                        .extend(call_arities(call));
                }
            }
            call.visit_children_with(self);
        }

        // A tagged template is a call too: the strings array, then one argument per substitution.
        fn visit_tagged_tpl(&mut self, tagged: &TaggedTpl) {
            if let Expr::Ident(name) = tagged.tag.as_ref() {
                self.arities
                    .entry(name.sym.to_string())
                    .or_default()
                    .insert(1 + tagged.tpl.exprs.len());
            }
            tagged.visit_children_with(self);
        }
    }

    let (module, _) = thaw_parser::parse_typescript_with_source_map_named(source, source_name.clone())?;
    let mut finder = Finder::default();
    module.visit_with(&mut finder);
    Ok(finder.arities)
}

/// Every bare identifier used as the object of *any* member expression
/// anywhere in `source` (`Expr::Member`, visited generically -- so this
/// covers a plain property read, an assignment target
/// (`AssignTarget::Simple(SimpleAssignTarget::Member(..))` still parses
/// as a `MemberExpr` on the AST side), and a method-call callee alike,
/// with no need to special-case any of those separately). Used to decide
/// whether an exported class needs a real bare-identifier *value*
/// binding at all (real example: luxon's `Settings.defaultLocale =
/// "en-US"` -- a plain static property *assignment*, not a method call,
/// so `static_class_method_rewrites` alone doesn't see it) -- scoping to
/// what the user's own source actually references by name avoids
/// binding a purely type-level helper class with no real runtime
/// counterpart at all (real example: socket.io's own
/// `StrictEventEmitter`, never referenced directly by name in real user
/// code) to a value that would silently read back `undefined`.
fn observed_bare_member_object_identifiers_named(
    source: &str,
    source_name: &thaw_parser::common::FileName,
) -> Result<std::collections::HashSet<String>, String> {
    use swc_ecma_visit::{Visit, VisitWith};
    use thaw_parser::ast::{Expr, MemberExpr};

    #[derive(Default)]
    struct Finder {
        names: std::collections::HashSet<String>,
    }

    impl Visit for Finder {
        fn visit_member_expr(&mut self, member: &MemberExpr) {
            if let Expr::Ident(object) = member.obj.as_ref() {
                self.names.insert(object.sym.to_string());
            }
            member.visit_children_with(self);
        }
    }

    let (module, _) = thaw_parser::parse_typescript_with_source_map_named(source, source_name.clone())?;
    let mut finder = Finder::default();
    module.visit_with(&mut finder);
    Ok(finder.names)
}

/// The name a package's own bundled `.d.ts` binds as its "default"
/// export, when there's a single unambiguous one -- `export = x;`
/// (CommonJS-style, the original shape this covered), but also either
/// ESM shape for a *named* default export: `export default x;` (an
/// existing identifier, resolved to that name) and `export default
/// function name(...): T;` (the function's own name, exactly what
/// `parse_dts`'s `extract_fn_decls` already registers it under -- see
/// its own doc comment). Without this, a package exporting more than one
/// function this way (real example: `leven`'s default `leven` alongside
/// its named `closestMatch`) had no way to resolve which one `import
/// leven from "leven"` actually means: the only other source for
/// `external_exports`'s `"default"` key is a package with *exactly one*
/// function total, a fallback this bypasses entirely once it names one.
#[allow(dead_code)]
fn commonjs_export_name(source: &str) -> Result<Option<String>, String> {
    commonjs_export_name_named(source, &thaw_parser::common::FileName::Custom("input.ts".into()))
}

fn commonjs_export_name_named(
    source: &str, filename: &thaw_parser::common::FileName,
) -> Result<Option<String>, String> {
    use thaw_parser::ast::{
        DefaultDecl, ExportSpecifier, Expr, ModuleDecl, ModuleExportName, ModuleItem,
    };

    let module = thaw_parser::parse_declarations_with_source_map_named(source, filename.clone())?.0;
    Ok(module.body.iter().find_map(|item| match item {
        ModuleItem::ModuleDecl(ModuleDecl::TsExportAssignment(export)) => {
            if let Expr::Ident(identifier) = export.expr.as_ref() {
                Some(identifier.sym.to_string())
            } else {
                None
            }
        }
        ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(export)) => {
            if let Expr::Ident(identifier) = export.expr.as_ref() {
                Some(identifier.sym.to_string())
            } else {
                None
            }
        }
        ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(export)) => match &export.decl {
            DefaultDecl::Fn(fn_expr) => fn_expr.ident.as_ref().map(|ident| ident.sym.to_string()),
            DefaultDecl::Class(class_expr) => Some(class_expr.ident.as_ref()
                .map_or_else(|| "default".to_string(), |ident| ident.sym.to_string())),
            _ => None,
        },
        // `export { helmet as default };` -- the ESM default spelled as a
        // named-export specifier rather than `export default helmet;`.
        // Real example: helmet's own `index.d.cts`, which ends with a single
        // `export { contentSecurityPolicy, ..., helmet as default, ... }`.
        // Without recognizing this, `commonjs_export_name` stayed `None`, so
        // `package_exports["default"]` was never bound and a plain `import
        // helmet from "helmet"` fell through to the *untyped*
        // `(argsArray: Json)` Fallback shim instead of the typed wrapper
        // (which rejected `helmet()` outright: "expects 1 argument(s), got
        // 0"). Only a local specifier (no `from` clause) names a value
        // declared in this same file.
        ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(named)) if named.src.is_none() => {
            named.specifiers.iter().find_map(|specifier| {
                let ExportSpecifier::Named(specifier) = specifier else {
                    return None;
                };
                let exported = match specifier.exported.as_ref()? {
                    ModuleExportName::Ident(ident) => ident.sym.as_ref(),
                    ModuleExportName::Str(value) => value.value.as_str()?,
                };
                if exported != "default" {
                    return None;
                }
                match &specifier.orig {
                    ModuleExportName::Ident(ident) => Some(ident.sym.to_string()),
                    ModuleExportName::Str(value) => value.value.as_str().map(str::to_string),
                }
            })
        }
        _ => None,
    }))
}

/// Like [`commonjs_export_name`], but only for a genuine `export = X;`
/// assignment -- not an ESM `export default`. A bare `import * as X from
/// "pkg"` of an `export =` package binds `X` to the exported *value itself*
/// (real TypeScript/esModuleInterop: `import * as Koa from "koa"` where
/// `export = Application` makes `new Koa()` valid), whereas a real ESM
/// default export's namespace object is not constructible. Real example:
/// koa's own `@types` barrel.
#[allow(dead_code)]
fn commonjs_export_assignment(source: &str) -> Result<Option<String>, String> {
    commonjs_export_assignment_named(source, &thaw_parser::common::FileName::Custom("input.ts".into()))
}

fn commonjs_export_assignment_named(
    source: &str, filename: &thaw_parser::common::FileName,
) -> Result<Option<String>, String> {
    use thaw_parser::ast::{Expr, ModuleDecl, ModuleItem};

    let module = thaw_parser::parse_declarations_with_source_map_named(source, filename.clone())?.0;
    Ok(module.body.iter().find_map(|item| match item {
        ModuleItem::ModuleDecl(ModuleDecl::TsExportAssignment(export)) => {
            if let Expr::Ident(identifier) = export.expr.as_ref() {
                Some(identifier.sym.to_string())
            } else {
                None
            }
        }
        _ => None,
    }))
}

/// Function-valued properties merged onto a callable CommonJS export.
/// DefinitelyTyped commonly spells these as `namespace e { var json:
/// typeof bodyParser.json; }` (rather than a namespace `function`), so
/// `parse_dts` cannot recover their imported signature from this file.
/// Only return properties the program actually calls; the dynamic host
/// already handles their values and argument packing.
#[allow(dead_code)]
fn called_commonjs_namespace_properties(
    source: &str,
    namespace: Option<&str>,
    observed: &std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
) -> Result<Vec<String>, String> {
    called_commonjs_namespace_properties_named(
        source, &thaw_parser::common::FileName::Custom("input.ts".into()), namespace, observed,
    )
}

fn called_commonjs_namespace_properties_named(
    source: &str,
    filename: &thaw_parser::common::FileName,
    namespace: Option<&str>,
    observed: &std::collections::HashMap<String, std::collections::BTreeSet<usize>>,
) -> Result<Vec<String>, String> {
    use thaw_parser::ast::{Decl, ModuleDecl, ModuleItem, Pat, Stmt, TsModuleName, TsNamespaceBody, TsType};

    let Some(namespace) = namespace else {
        return Ok(Vec::new());
    };
    let module = thaw_parser::parse_declarations_with_source_map_named(source, filename.clone())?.0;
    let mut names = Vec::new();
    for item in &module.body {
        let ModuleItem::Stmt(Stmt::Decl(Decl::TsModule(module_decl))) = item else {
            continue;
        };
        let TsModuleName::Ident(module_name) = &module_decl.id else {
            continue;
        };
        if module_name.sym.as_str() != namespace {
            continue;
        }
        let Some(TsNamespaceBody::TsModuleBlock(block)) = &module_decl.body else {
            continue;
        };
        for member in &block.body {
            let declaration = match member {
                ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => Some(declaration),
                ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                    if let Decl::Var(declaration) = &export.decl {
                        Some(declaration)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(declaration) = declaration else {
                continue;
            };
            for declarator in &declaration.decls {
                let Pat::Ident(binding) = &declarator.name else {
                    continue;
                };
                let name = binding.id.sym.to_string();
                if observed.contains_key(&name)
                    && matches!(
                        binding.type_ann.as_ref().map(|annotation| annotation.type_ann.as_ref()),
                        Some(TsType::TsTypeQuery(_))
                    )
                {
                    names.push(name);
                }
            }
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}
