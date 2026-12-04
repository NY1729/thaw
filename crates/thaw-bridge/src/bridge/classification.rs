/// Classifies a whole function signature: `FastPath` only if *every*
/// parameter and the return type are `DtsType::Native` (see
/// docs/design/bridge.md section 4.2 for why partial native/dynamic
/// signatures aren't supported).
pub fn classify(func: &DtsFunction) -> Classification {
    if func.required_params < func.params.len() {
        return Classification::Fallback {
            function: func.name.clone(),
            reason: "optional parameters require a variable-arity wrapper".to_string(),
        };
    }
    let mut params = Vec::with_capacity(func.params.len());
    for (name, ty) in &func.params {
        match ty {
            DtsType::Native(HirType::Union(_)) => {
                return Classification::Fallback {
                    function: func.name.clone(),
                    reason: format!(
                        "parameter `{name}` uses a tagged union without an explicit C ABI"
                    ),
                }
            }
            DtsType::Native(hir_ty) if supports_direct_ffi_collections(hir_ty) => {
                params.push(hir_ty.clone())
            }
            DtsType::Native(hir_ty) => {
                return Classification::Fallback {
                    function: func.name.clone(),
                    reason: format!(
                        "parameter `{name}` has unsupported aggregate collection layout {hir_ty:?}"
                    ),
                }
            }
            DtsType::Unsupported(reason) => {
                return Classification::Fallback {
                    function: func.name.clone(),
                    reason: format!("parameter `{name}`: {reason}"),
                }
            }
        }
    }

    let ret = match &func.ret {
        DtsType::Native(HirType::Union(_)) => {
            return Classification::Fallback {
                function: func.name.clone(),
                reason: "return type uses a tagged union without an explicit C ABI".into(),
            }
        }
        DtsType::Native(hir_ty) if supports_direct_ffi_collections(hir_ty) => hir_ty.clone(),
        DtsType::Native(hir_ty) => {
            return Classification::Fallback {
                function: func.name.clone(),
                reason: format!("return type has unsupported aggregate collection layout {hir_ty:?}"),
            }
        }
        DtsType::Unsupported(reason) => {
            return Classification::Fallback {
                function: func.name.clone(),
                reason: format!("return type: {reason}"),
            }
        }
    };

    let variadic = match &func.rest_param {
        None => None,
        Some((_, DtsType::Native(ty))) if supports_variadic_element(ty) => Some(ty.clone()),
        Some((name, DtsType::Native(other))) => {
            return Classification::Fallback {
                function: func.name.clone(),
                reason: format!(
                "rest parameter `{name}` has unsupported native variadic element layout {other:?}"
            ),
            }
        }
        Some((name, DtsType::Unsupported(reason))) => {
            return Classification::Fallback {
                function: func.name.clone(),
                reason: format!("rest parameter `{name}`: {reason}"),
            }
        }
    };

    Classification::FastPath(Box::new(FfiSignature {
        symbol: func.name.clone(),
        params,
        variadic,
        variadic_abi: thaw_hir::FfiVariadicAbi::Native,
        ret,
        error_abi: FfiErrorAbi::Direct,
        return_ownership: FfiOwnership::Borrowed,
        error_ownership: FfiOwnership::Borrowed,
        param_string_abis: vec![FfiStringAbi::NullTerminated; func.params.len()],
        return_string_abi: FfiStringAbi::NullTerminated,
        calling_convention: FfiCallingConvention::C,
        aggregate_return_abi: FfiAggregateAbi::Internal,
        aggregate_return_layout: None,
    }))
}

fn supports_direct_ffi_collections(ty: &HirType) -> bool {
    match ty {
        // A source union has an internal tagged layout, but an arbitrary C
        // symbol has no matching discriminator ABI unless one is declared.
        HirType::Union(_) | HirType::Promise(_) => false,
        HirType::Array(element) => matches!(
            element.as_ref(),
            HirType::F64 | HirType::Str | HirType::Bool | HirType::JsValue
        ),
        HirType::Tuple(elements) => elements.iter().all(supports_direct_ffi_collections),
        HirType::Object(fields) => fields
            .iter()
            .all(|(_, field)| supports_direct_ffi_collections(field)),
        HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
            supports_direct_ffi_collections(payload)
        }
        _ => true,
    }
}

fn supports_variadic_element(ty: &HirType) -> bool {
    match ty {
        HirType::F64 | HirType::Bool | HirType::Str | HirType::JsValue => true,
        HirType::Array(element) => matches!(
            element.as_ref(),
            HirType::F64 | HirType::Bool | HirType::Str | HirType::JsValue
        ),
        HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
            supports_variadic_element(payload)
        }
        HirType::Object(fields) => fields
            .iter()
            .all(|(_, field)| supports_variadic_element(field)),
        _ => false,
    }
}

/// Classifies every function in `functions`, but only once per distinct
/// name: a `.d.ts` overload set (multiple `declare function foo(...)`
/// signatures sharing a name -- common in real npm packages, e.g. `ms`'s
/// `ms(value: number, options?): string` / `ms(value: string): number`)
/// can't become a single native `extern "C"` symbol the way Fast path
/// needs, even when one individual overload would classify Fast path on
/// its own. So a name with more than one signature always falls back as
/// a whole; Fallback's `callDynamic` doesn't care about a fixed shape,
/// so the real JS function is free to handle whatever overload logic it
/// wants. A name with exactly one signature classifies exactly as
/// `classify` would.
///
/// Found necessary by running a real overloaded package (`ms`) through
/// `generate_shim`: without this, an overload set whose members classify
/// differently produced two separate, name-colliding top-level
/// declarations, and thaw-hir/codegen silently picked whichever was
/// declared last -- no error, and the outcome depended entirely on
/// declaration order rather than being a real decision.
pub fn classify_all(functions: &[DtsFunction]) -> Vec<(String, Classification)> {
    let mut by_name: Vec<(&str, Vec<&DtsFunction>)> = Vec::new();
    for func in functions {
        match by_name.iter_mut().find(|(name, _)| *name == func.name) {
            Some((_, group)) => group.push(func),
            None => by_name.push((&func.name, vec![func])),
        }
    }

    by_name
        .into_iter()
        .map(|(name, group)| {
            let classification = match group.as_slice() {
                [only] => classify(only),
                overloads => Classification::Fallback {
                    function: name.to_string(),
                    reason: format!(
                        "`{name}` has {} overloaded signatures in the .d.ts; Fast path needs exactly one",
                        overloads.len()
                    ),
                },
            };
            (name.to_string(), classification)
        })
        .collect()
}

/// A TypeScript property key: bare when it is an identifier, quoted otherwise (`~standard`).
pub fn ts_property_key(name: &str) -> String {
    let mut chars = name.chars();
    let identifier = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    if identifier { name.to_string() } else { format!("{name:?}") }
}

/// Renders a `HirType` back into the TS syntax `thaw_hir::lower::lower_ts_type`
/// accepts, for `generate_shim`'s ambient declarations. Only ever called on
/// types that actually came from a successful classification (primitives,
/// `number[]`, and flat/nested objects), so the `Json`/`Union`/`Dynamic`
/// arms are just defensive completeness, not expected to be exercised.
/// `T[]`, parenthesizing element types whose rendering has a top-level operator (`A | B`,
/// `(x) => y`), which would otherwise bind tighter than the `[]`.
pub(crate) fn render_ts_array_of(element: &HirType) -> String {
    fn needs_grouping(ty: &HirType) -> bool {
        match ty {
            HirType::Optional(_)
            | HirType::Nullable(_)
            | HirType::Nullish(_)
            | HirType::Function(..)
            | HirType::CallableFunction(..) => true,
            HirType::FunctionWithThis(_, visible) => needs_grouping(visible),
            _ => false,
        }
    }
    let rendered = render_ts_type(element);
    if needs_grouping(element) { format!("({rendered})[]") } else { format!("{rendered}[]") }
}

thread_local! {
    /// Recursive layouts named by `render_ts_type` since the last `take_rendered_recursive_aliases`.
    static RENDERED_RECURSIVE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn recursive_alias_name(key: &str) -> String {
    RENDERED_RECURSIVE.with(|names| {
        let mut names = names.borrow_mut();
        if !names.iter().any(|name| name == key) {
            names.push(key.to_string());
        }
    });
    let sanitized: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("__ThawRecursive_{sanitized}")
}

/// `type __ThawRecursive_X = { ... }` declarations for every recursive layout rendered so far (a layout
/// rendering may name further layouts, so this runs until none is new).
pub(crate) fn take_rendered_recursive_aliases() -> String {
    let mut out = String::new();
    let mut done = Vec::new();
    loop {
        let pending: Vec<String> = RENDERED_RECURSIVE.with(|names| std::mem::take(&mut *names.borrow_mut()));
        let pending: Vec<String> = pending.into_iter().filter(|key| !done.contains(key)).collect();
        if pending.is_empty() {
            return out;
        }
        for key in pending {
            let layout = HirType::Recursive(key.clone()).expand();
            let sanitized: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            out.push_str(&format!("type __ThawRecursive_{sanitized} = {};\n", render_ts_type(&layout)));
            done.push(key);
        }
    }
}

pub(crate) fn render_ts_type(ty: &HirType) -> String {
    match ty {
        HirType::F64 => "number".to_string(),
        HirType::I64 | HirType::BigInt => "bigint".to_string(),
        HirType::Bool => "boolean".to_string(),
        HirType::Undefined => "undefined".to_string(),
        HirType::Null => "null".to_string(),
        HirType::Void => "void".to_string(),
        HirType::Str | HirType::StrLiteral(_) => "string".to_string(),
        HirType::Symbol => "symbol".to_string(),
        // A self-reference is named; `generate_shim` declares the alias (`take_rendered_recursive_aliases`).
        HirType::Recursive(key) => recursive_alias_name(key),
        HirType::Json => "Json".to_string(),
        HirType::Dictionary(element) => {
            format!("{{ [key: string]: {} }}", render_ts_type(element))
        }
        HirType::JsValue => "JsValue".to_string(),
        HirType::Bytes => "Uint8Array".to_string(),
        HirType::TypedArray(_) => "Uint8Array".to_string(),
        HirType::Array(elem) => render_ts_array_of(elem),
        HirType::Tuple(elements) => format!(
            "[{}]",
            elements
                .iter()
                .map(render_ts_type)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        HirType::Promise(inner) => format!("Promise<{}>", render_ts_type(inner)),
        HirType::Optional(inner) => format!("{} | undefined", render_ts_type(inner)),
        HirType::Nullable(inner) => format!("{} | null", render_ts_type(inner)),
        HirType::Nullish(inner) => {
            format!("{} | null | undefined", render_ts_type(inner))
        }
        HirType::Object(fields) => {
            let rendered = fields
                .iter()
                .map(|(name, ty)| format!("{}: {}", ts_property_key(name), render_ts_type(ty)))
                .collect::<Vec<_>>()
                .join("; ");
            format!("{{ {rendered} }}")
        }
        HirType::Function(params, ret) => {
            let params = params
                .iter()
                .enumerate()
                .map(|(index, ty)| format!("arg{index}: {}", render_ts_type(ty)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("({params}) => {}", render_ts_type(ret))
        }
        HirType::CallableFunction(params, optional, rest, ret) => {
            let mut params = params
                .iter()
                .enumerate()
                .map(|(index, ty)| {
                    format!(
                        "arg{index}{}: {}",
                        if optional.contains(index) { "?" } else { "" },
                        render_ts_type(ty)
                    )
                })
                .collect::<Vec<_>>();
            if let Some(rest) = rest {
                params.push(format!("...rest: {}[]", render_ts_type(rest)));
            }
            format!("({}) => {}", params.join(", "), render_ts_type(ret))
        }
        // The physical callable is an implementation detail; ambient
        // declarations must preserve each public overload signature.
        HirType::OverloadedFunction(overloads, _) => overloads
            .iter()
            .map(|overload| format!("({})", render_ts_type(overload)))
            .collect::<Vec<_>>()
            .join(" & "),
        HirType::Map(key, value) => {
            format!("Map<{}, {}>", render_ts_type(key), render_ts_type(value))
        }
        HirType::WeakMap(key, value) => {
            format!("WeakMap<{}, {}>", render_ts_type(key), render_ts_type(value))
        }
        HirType::Set(element) => format!("Set<{}>", render_ts_type(element)),
        HirType::WeakSet(element) => format!("WeakSet<{}>", render_ts_type(element)),
        // The `this` type is not part of the declared TS signature.
        HirType::FunctionWithThis(_, visible) => render_ts_type(visible),
        HirType::NonArrowReceiver(inner) => render_ts_type(inner),
        HirType::NativeException => "Error".to_string(),
        HirType::Union(_) | HirType::Dynamic => "any".to_string(),
    }
}

#[cfg(test)]
mod classification_render_tests {
    use super::render_ts_type;
    use thaw_hir::HirType;

    #[test]
    fn renders_overloaded_function_public_signatures() {
        let ty = HirType::OverloadedFunction(
            vec![
                HirType::Function(vec![HirType::Str], Box::new(HirType::Str)),
                HirType::Function(vec![HirType::F64], Box::new(HirType::Bool)),
            ],
            Box::new(HirType::Function(vec![HirType::JsValue], Box::new(HirType::JsValue))),
        );

        assert_eq!(
            render_ts_type(&ty),
            "((arg0: string) => string) & ((arg0: number) => boolean)"
        );
        assert_eq!(
            render_ts_type(&HirType::NonArrowReceiver(Box::new(HirType::F64))),
            "number"
        );
    }
}
