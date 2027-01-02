fn function_type_substitution(function: &swc_ecma_ast::Function) -> HashMap<Symbol, HirType> {
    function
        .type_params
        .as_ref()
        .map(|params| {
            params
                .params
                .iter()
                .map(|param| (param.name.sym.to_string(), HirType::Dynamic))
                .collect()
        })
        .unwrap_or_default()
}

// A receiver envelope carries a value kind and one native word, not the
// source type's wrapper nesting. Canonicalize the hidden receiver to its
// distinct runtime leaves before HIR assigns the lambda parameter's ABI.
fn canonical_non_arrow_receiver_type(receiver: HirType) -> HirType {
    fn collect(receiver: HirType, leaves: &mut Vec<HirType>) {
        match receiver {
            HirType::Union(members) => {
                for member in members { collect(member, leaves); }
            }
            HirType::Optional(inner) => {
                collect(*inner, leaves);
                collect(HirType::Undefined, leaves);
            }
            HirType::Nullable(inner) => {
                collect(*inner, leaves);
                collect(HirType::Null, leaves);
            }
            HirType::Nullish(inner) => {
                collect(*inner, leaves);
                collect(HirType::Null, leaves);
                collect(HirType::Undefined, leaves);
            }
            leaf if !leaves.contains(&leaf) => leaves.push(leaf),
            _ => {}
        }
    }
    let mut leaves = Vec::new();
    collect(receiver, &mut leaves);
    if leaves.len() == 2 {
        if let Some(index) = leaves.iter().position(|leaf| *leaf == HirType::Undefined) {
            leaves.remove(index);
            return HirType::Optional(Box::new(leaves.remove(0)));
        }
        if let Some(index) = leaves.iter().position(|leaf| *leaf == HirType::Null) {
            leaves.remove(index);
            return HirType::Nullable(Box::new(leaves.remove(0)));
        }
    }
    if leaves.len() == 3 && leaves.contains(&HirType::Null)
        && leaves.contains(&HirType::Undefined)
    {
        leaves.retain(|leaf| !matches!(leaf, HirType::Null | HirType::Undefined));
        return HirType::Nullish(Box::new(leaves.remove(0)));
    }
    if leaves.len() == 1 { leaves.remove(0) } else { HirType::Union(leaves) }
}

// Only a function expression's hidden receiver needs the exact spelling of
// string literals. Other type annotations continue to widen them to string.
fn lower_non_arrow_receiver_type(
    ty: &TsType,
    substitution: &HashMap<Symbol, HirType>,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    in_progress: &mut Vec<Symbol>,
) -> Result<HirType, String> {
    match ty {
        TsType::TsTypeRef(reference) => {
            if let swc_ecma_ast::TsEntityName::Ident(name) = &reference.type_name {
                let name: &str = name.sym.as_ref();
                if reference.type_params.is_none() {
                    if let Some(concrete) = substitution.get(name) {
                        return Ok(concrete.clone());
                    }
                    if let Some(alias) = generic_interfaces.plain_aliases.get(name) {
                        if in_progress.iter().any(|active| active == name) {
                            return Err(format!("receiver type alias `{name}` is (indirectly) self-referential"));
                        }
                        in_progress.push(name.to_string());
                        let result = lower_non_arrow_receiver_type(&alias.type_ann, substitution,
                            interfaces, generic_interfaces, in_progress);
                        in_progress.pop();
                        return result;
                    }
                }
                if let Some(alias) = generic_interfaces.aliases.get(name) {
                    if in_progress.iter().any(|active| active == name) {
                        return Err(format!("receiver type alias `{name}` is (indirectly) self-referential"));
                    }
                    let parameters = &alias.type_params.as_ref()
                        .expect("generic alias has type parameters").params;
                    let arguments = reference.type_params.as_ref()
                        .map(|arguments| arguments.params.as_slice()).unwrap_or_default();
                    let required = parameters.iter().take_while(|parameter|
                        parameter.default.is_none()).count();
                    if arguments.len() < required || arguments.len() > parameters.len() {
                        return Err(format!("receiver type alias `{name}` expects {required}..={} type arguments, got {}",
                            parameters.len(), arguments.len()));
                    }
                    // Supplied arguments belong to the caller's type scope:
                    // Choice<Choice<"closed">> is finite. Only defaults and
                    // the alias body can recurse into this alias definition.
                    let supplied = arguments.iter().map(|argument|
                        lower_non_arrow_receiver_type(argument, substitution, interfaces,
                            generic_interfaces, in_progress)).collect::<Result<Vec<_>, _>>()?;
                    in_progress.push(name.to_string());
                    let result = (|| {
                        let mut concrete = HashMap::new();
                        for (index, parameter) in parameters.iter().enumerate() {
                            let argument = if let Some(argument) = supplied.get(index) {
                                argument.clone()
                            } else {
                                lower_non_arrow_receiver_type(parameter.default.as_ref()
                                    .expect("arity validation requires default"), &concrete,
                                    interfaces, generic_interfaces, in_progress)?
                            };
                            if let Some(constraint) = &parameter.constraint {
                                let constraint = resolve_ts_type_with_substitution(constraint,
                                    &concrete, interfaces, generic_interfaces, in_progress)?;
                                if !type_satisfies_constraint(&argument, &constraint) {
                                    return Err(format!("type argument {argument:?} does not satisfy constraint {constraint:?} for `{}` in receiver alias `{name}`",
                                        parameter.name.sym));
                                }
                            }
                            concrete.insert(parameter.name.sym.to_string(), argument);
                        }
                        lower_non_arrow_receiver_type(&alias.type_ann, &concrete, interfaces,
                            generic_interfaces, in_progress)
                    })();
                    in_progress.pop();
                    return result;
                }
            }
            resolve_ts_type_with_substitution(ty, substitution, interfaces,
                generic_interfaces, in_progress)
        }
        TsType::TsParenthesizedType(parenthesized) => lower_non_arrow_receiver_type(
            &parenthesized.type_ann, substitution, interfaces, generic_interfaces, in_progress),
        TsType::TsLitType(literal) => {
            if let swc_ecma_ast::TsLit::Str(value) = &literal.lit {
                if let Ok(value) = std::str::from_utf8(value.value.as_wtf8().as_bytes()) {
                    return Ok(HirType::StrLiteral(value.to_string()));
                }
            }
            lower_ts_type(ty, interfaces, generic_interfaces)
        }
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(union)) => {
            let mut elements = Vec::new();
            for member in &union.types {
                let member = lower_non_arrow_receiver_type(member, substitution, interfaces,
                    generic_interfaces, in_progress)?;
                // A referenced alias can itself be a union. Keep this
                // receiver union flat so its member tag still names a leaf.
                let leaves = match member {
                    HirType::Union(leaves) => leaves,
                    leaf => vec![leaf],
                };
                for leaf in leaves {
                    if !elements.contains(&leaf) {
                        elements.push(leaf);
                    }
                }
            }
            if let [single] = elements.as_slice() {
                return Ok(single.clone());
            }
            if elements.len() == 3 && elements.contains(&HirType::Null)
                && elements.contains(&HirType::Undefined)
            {
                if let Some(payload) = elements.iter()
                    .find(|element| !matches!(element, HirType::Null | HirType::Undefined))
                {
                    return Ok(HirType::Nullish(Box::new(payload.clone())));
                }
            }
            if elements.len() == 2 {
                if let Some(payload) = elements.iter().find(|element| **element != HirType::Undefined)
                    .filter(|_| elements.contains(&HirType::Undefined))
                {
                    return Ok(HirType::Optional(Box::new(payload.clone())));
                }
                if let Some(payload) = elements.iter().find(|element| **element != HirType::Null)
                    .filter(|_| elements.contains(&HirType::Null))
                {
                    return Ok(HirType::Nullable(Box::new(payload.clone())));
                }
            }
            Ok(HirType::Union(elements))
        }
        _ if substitution.is_empty() => lower_ts_type(ty, interfaces, generic_interfaces),
        _ => resolve_ts_type_with_substitution(ty, substitution, interfaces,
            generic_interfaces, in_progress),
    }
}

/// A runtime-keyed dictionary type. Array values are held as `Json`: a native array read out of
/// a dictionary is a copy, so `d.k.push(x)` or `const g = d[k]; g.push(x)` would be lost, while
/// a `Json` array read shares the stored allocation.
/// A fixed property is compatible with an index signature whose value type is wider
/// (`[k: string]: number | undefined` with `fixed: number`); the dictionary covers it.
fn index_value_admits(element: &HirType, field: &HirType) -> bool {
    element == field
        || matches!(element, HirType::Optional(inner) if inner.as_ref() == field)
        || matches!(element, HirType::Union(members) if members.contains(field))
}

fn dictionary_hir_type(value: HirType) -> HirType {
    // Array and union values have no typed dictionary read; they are dynamic values.
    HirType::Dictionary(Box::new(if matches!(value, HirType::Array(_) | HirType::Union(_) | HirType::Dictionary(_)) { HirType::Json } else { value }))
}

/// Dotted spelling of a type name for diagnostics (`M.URL`).
fn entity_name_text(name: &swc_ecma_ast::TsEntityName) -> String {
    match name {
        swc_ecma_ast::TsEntityName::Ident(id) => id.sym.to_string(),
        swc_ecma_ast::TsEntityName::TsQualifiedName(qualified) => {
            format!("{}.{}", entity_name_text(&qualified.left), qualified.right.sym)
        }
    }
}

fn lower_ts_type(
    ty: &TsType,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
) -> Result<HirType, String> {
    match ty {
        TsType::TsTypePredicate(_) => Ok(HirType::Bool),
        TsType::TsParenthesizedType(parenthesized) => lower_ts_type(
            &parenthesized.type_ann,
            interfaces,
            generic_interfaces,
        ),
        TsType::TsTypeOperator(operator)
            if operator.op == swc_ecma_ast::TsTypeOperatorOp::KeyOf =>
        {
            hir_object_keys(lower_ts_type(
                &operator.type_ann,
                interfaces,
                generic_interfaces,
            )?)?;
            Ok(HirType::Str)
        }
        TsType::TsTypeOperator(operator)
            if operator.op == swc_ecma_ast::TsTypeOperatorOp::ReadOnly =>
        {
            lower_ts_type(&operator.type_ann, interfaces, generic_interfaces)
        }
        TsType::TsKeywordType(kw) => match kw.kind {
            TsKeywordTypeKind::TsNumberKeyword => Ok(HirType::F64),
            TsKeywordTypeKind::TsBigIntKeyword => Ok(HirType::BigInt),
            TsKeywordTypeKind::TsStringKeyword => Ok(HirType::Str),
            TsKeywordTypeKind::TsSymbolKeyword => Ok(HirType::Symbol),
            TsKeywordTypeKind::TsBooleanKeyword => Ok(HirType::Bool),
            TsKeywordTypeKind::TsUndefinedKeyword => Ok(HirType::Undefined),
            TsKeywordTypeKind::TsNullKeyword => Ok(HirType::Null),
            TsKeywordTypeKind::TsVoidKeyword => Ok(HirType::Void),
            TsKeywordTypeKind::TsAnyKeyword | TsKeywordTypeKind::TsUnknownKeyword => {
                Ok(HirType::Json)
            }
            // `HirType::Json`, not `HirType::Dynamic`: `Dynamic` has no
            // codegen representation at all ("Phase 1/2 codegen does not
            // support type Dynamic yet" -- confirmed empirically, even a
            // trivial `const x: object = {}` failed at codegen before
            // this change, independent of any WeakMap/private-brand
            // question) and collapses `object` into the exact same value
            // used as the "unannotated parameter, not yet resolved"
            // placeholder elsewhere (round27's own investigation, real
            // regressions when changed carelessly). An `Object(vec![])`
            // sentinel (tried first) has a working codegen representation
            // but is *statically* fixed-shape once declared -- `in`'s own
            // `HirType::Object(fields)` arm only compares a key against
            // the *declared* field list at compile time, so it silently
            // always returns `false` for a genuinely-any-shaped value
            // (confirmed empirically: `#count in other` incorrectly
            // returned `false` for an object that really did have that
            // field). `Json` is the one existing representation whose
            // `in` check (`__thaw_json_has_own`) is already a genuine
            // runtime lookup, matching what `object` needs. This makes
            // `object` indistinguishable from `any`/`unknown` (both
            // already lower to `Json` above) -- `type_satisfies_
            // constraint` (below in this file) needs a matching update so
            // a `Json`-typed generic constraint still accepts anything,
            // preserving N-API's own `<T extends object>` ambient bridge.
            TsKeywordTypeKind::TsObjectKeyword => Ok(HirType::Json),
            other => Err(format!(
                "unsupported type keyword {other:?}"
            )),
        },
        TsType::TsLitType(literal) => match &literal.lit {
            swc_ecma_ast::TsLit::Number(_) => Ok(HirType::F64),
            swc_ecma_ast::TsLit::BigInt(_) => Ok(HirType::BigInt),
            swc_ecma_ast::TsLit::Str(_) => Ok(HirType::Str),
            swc_ecma_ast::TsLit::Bool(_) => Ok(HirType::Bool),
            swc_ecma_ast::TsLit::Tpl(_) => Ok(HirType::Str),
        },
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(union)) => {
            let mut elements = Vec::new();
            for element in &union.types {
                let element = lower_ts_type(element, interfaces, generic_interfaces)?;
                if !elements.contains(&element) {
                    elements.push(element);
                }
            }
            if let [element] = elements.as_slice() {
                return Ok(element.clone());
            }
            if elements.len() == 3
                && elements.contains(&HirType::Null)
                && elements.contains(&HirType::Undefined)
            {
                let payloads = elements
                    .iter()
                    .filter(|element| {
                        **element != HirType::Null && **element != HirType::Undefined
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                if let [payload] = payloads.as_slice() {
                    return Ok(HirType::Nullish(Box::new(payload.clone())));
                }
            }
            if elements.len() == 2 {
                if elements[0] == HirType::Undefined {
                    return Ok(HirType::Optional(Box::new(elements[1].clone())));
                }
                if elements[1] == HirType::Undefined {
                    return Ok(HirType::Optional(Box::new(elements[0].clone())));
                }
                if elements[0] == HirType::Null {
                    return Ok(HirType::Nullable(Box::new(elements[1].clone())));
                }
                if elements[1] == HirType::Null {
                    return Ok(HirType::Nullable(Box::new(elements[0].clone())));
                }
                // The Promise constructor's resolver may accept either its
                // result layout or a promise for that same layout. Keep the
                // result as one member even when it is itself a wrapper,
                // union, or aggregate that the general union grammar does
                // not otherwise expose as a leaf.
                let mixed_value = if matches!(&elements[1], HirType::Promise(inner)
                    if inner.as_ref() == &elements[0]) {
                    Some(elements[0].clone())
                } else if matches!(&elements[0], HirType::Promise(inner)
                    if inner.as_ref() == &elements[1]) {
                    Some(elements[1].clone())
                } else {
                    None
                };
                if let Some(value) = mixed_value {
                    if value == HirType::Void {
                        return Ok(HirType::Optional(Box::new(HirType::Promise(
                            Box::new(HirType::Void),
                        ))));
                    }
                    return Ok(HirType::Union(vec![
                        value.clone(), HirType::Promise(Box::new(value)),
                    ]));
                }
            }
            if elements.len() >= 2
                && elements.iter().all(|element| {
                    matches!(
                        element,
                        HirType::F64
                            | HirType::I64 | HirType::BigInt
                            | HirType::Bool
                            | HirType::Str
                            | HirType::StrLiteral(_)
                            | HirType::Json
                            | HirType::JsValue
                            | HirType::Array(_)
                            | HirType::Tuple(_)
                            | HirType::Object(_)
                            | HirType::Map(..)
                            | HirType::Set(_)
                            | HirType::Promise(_)
                            | HirType::Optional(_)
                            | HirType::Nullable(_)
                            | HirType::Nullish(_)
                            | HirType::Union(_)
                            | HirType::Function(_, _)
                            | HirType::CallableFunction(_, _, _, _)
                            | HirType::Undefined
                            | HirType::Null
                    )
                })
            {
                Ok(HirType::Union(elements))
            } else {
                Err(format!("unsupported union type {elements:?}"))
            }
        }
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsIntersectionType(
            intersection,
        )) => {
            let elements = intersection
                .types
                .iter()
                .map(|element| lower_ts_type(element, interfaces, generic_interfaces))
                .collect::<Result<Vec<_>, _>>()?;
            let Some(first) = elements.first() else {
                return Err("empty intersection type is not supported".into());
            };
            if elements.iter().all(|element| element == first) {
                Ok(first.clone())
            } else if elements.iter().all(|element| matches!(element, HirType::Object(_))) {
                let mut merged = Vec::<(Symbol, HirType)>::new();
                for element in elements {
                    let HirType::Object(fields) = element else { unreachable!() };
                    for (name, ty) in fields {
                        if let Some((_, existing)) =
                            merged.iter().find(|(existing, _)| existing == &name)
                        {
                            if existing != &ty {
                                return Err(format!(
                                    "intersection field `{name}` has conflicting types {existing:?} and {ty:?}"
                                ));
                            }
                        } else {
                            merged.push((name, ty));
                        }
                    }
                }
                Ok(HirType::Object(merged))
            } else {
                Err(format!("unsupported intersection type {elements:?}"))
            }
        }
        TsType::TsArrayType(arr) => Ok(HirType::Array(Box::new(lower_ts_type(
            &arr.elem_type,
            interfaces,
            generic_interfaces,
        )?))),
        TsType::TsOptionalType(optional) => Ok(HirType::Optional(Box::new(lower_ts_type(
            &optional.type_ann,
            interfaces,
            generic_interfaces,
        )?))),
        TsType::TsTupleType(tuple) => {
            if let Some(TsType::TsRestType(rest)) =
                tuple.elem_types.last().map(|element| element.ty.as_ref())
            {
                let HirType::Array(rest) =
                    lower_ts_type(&rest.type_ann, interfaces, generic_interfaces)?
                else {
                    return Err("tuple rest element needs an array type".into());
                };
                let prefix = tuple.elem_types[..tuple.elem_types.len() - 1]
                    .iter()
                    .map(|element| lower_ts_type(&element.ty, interfaces, generic_interfaces))
                    .collect::<Result<Vec<_>, _>>()?;
                if prefix.iter().all(|element| element == rest.as_ref()) {
                    return Ok(HirType::Array(rest));
                }
                return Ok(HirType::Array(Box::new(HirType::Json)));
            }
            Ok(HirType::Tuple(
                tuple
                    .elem_types
                    .iter()
                    .map(|element| lower_ts_type(&element.ty, interfaces, generic_interfaces))
                    .collect::<Result<Vec<_>, _>>()?,
            ))
        }
        TsType::TsMappedType(mapped) => {
            if mapped.name_type.is_some() {
                return Err("mapped type key remapping is not supported".into());
            }
            let constraint = mapped
                .type_param
                .constraint
                .as_ref()
                .ok_or("mapped type parameter needs a key constraint")?;
            let keys = utility_keys(constraint, interfaces, generic_interfaces)?;
            let value = mapped
                .type_ann
                .as_ref()
                .ok_or("mapped type needs a value annotation")?;
            let mut value = lower_ts_type(value, interfaces, generic_interfaces)?;
            if matches!(
                mapped.optional,
                Some(swc_ecma_ast::TruePlusMinus::True | swc_ecma_ast::TruePlusMinus::Plus)
            ) {
                value = optional_parameter_type(value);
            }
            Ok(HirType::Object(
                keys.into_iter().map(|key| (key, value.clone())).collect(),
            ))
        }
        TsType::TsIndexedAccessType(indexed) => indexed_access_hir_type(
            lower_ts_type(&indexed.obj_type, interfaces, generic_interfaces)?,
            &utility_keys(&indexed.index_type, interfaces, generic_interfaces)?,
        ),
        TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(function)) => {
            if function.type_params.is_some() {
                // Generic callable values have no single native ABI. Class/interface
                // method calls with a known receiver still specialize through the
                // existing generic-method pipeline.
                return Ok(HirType::Dynamic);
            }
            let mut params = Vec::new();
            let mut optional = Vec::new();
            let mut rest = None;
            for (index, param) in function.params.iter().enumerate() {
                match param {
                    TsFnParam::Ident(param) => {
                        let annotation = param.type_ann.as_ref().ok_or_else(|| {
                            format!(
                                "function parameter `{}` needs a type annotation",
                                param.id.sym
                            )
                        })?;
                        let mut ty = lower_ts_type(
                            &annotation.type_ann,
                            interfaces,
                            generic_interfaces,
                        )?;
                        if param.id.optional {
                            ty = optional_parameter_type(ty);
                        }
                        params.push(ty);
                        optional.push(param.id.optional);
                    }
                    TsFnParam::Rest(param) if index + 1 == function.params.len() => {
                        let annotation = param
                            .type_ann
                            .as_ref()
                            .ok_or("function rest parameter needs an array type annotation")?;
                        let lowered = lower_ts_type(
                            &annotation.type_ann,
                            interfaces,
                            generic_interfaces,
                        )?;
                        let HirType::Array(element) = lowered else {
                            return Err(
                                "function rest parameter needs an array type annotation".into(),
                            );
                        };
                        rest = Some(element);
                    }
                    TsFnParam::Rest(_) => {
                        return Err("function rest parameter must be last".into())
                    }
                    _ => {
                        return Err(
                            "function types only support identifier and trailing rest parameters"
                                .into(),
                        )
                    }
                }
            }
            let ret = lower_ts_type(
                &function.type_ann.type_ann,
                interfaces,
                generic_interfaces,
            )?;
            Ok(if rest.is_some() || optional.iter().any(|value| *value) {
                HirType::CallableFunction(
                    params,
                    optional_parameter_mask(&optional),
                    rest,
                    Box::new(ret),
                )
            } else {
                HirType::Function(params, Box::new(ret))
            })
        }
        TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsConstructorType(constructor)) => {
            lower_ts_type(
                &TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(
                    swc_ecma_ast::TsFnType {
                        span: constructor.span,
                        params: constructor.params.clone(),
                        type_params: constructor.type_params.clone(),
                        type_ann: constructor.type_ann.clone(),
                    },
                )),
                interfaces,
                generic_interfaces,
            )
        }
        TsType::TsTypeRef(ty_ref) => {
            // `Intl.NumberFormat`, `Intl.DateTimeFormat`...: engine-owned objects, held as opaque handles
            if let swc_ecma_ast::TsEntityName::TsQualifiedName(qualified) = &ty_ref.type_name {
                if matches!(&qualified.left, swc_ecma_ast::TsEntityName::Ident(namespace) if namespace.sym == *"Intl") {
                    return Ok(HirType::JsValue);
                }
            }
            let ref_name = match &ty_ref.type_name {
                swc_ecma_ast::TsEntityName::Ident(id) => Some(id.sym.as_str()),
                swc_ecma_ast::TsEntityName::TsQualifiedName(_) => None,
            };

            // A name matching a resolved (non-generic) `interface` --
            // treated exactly like an inline `{ ... }` type literal.
            if let Some(name) = ref_name {
                if name == "RegExp" {
                    return Ok(regex_object_type());
                }
                if name == "Date" {
                    return Ok(date_object_type());
                }
                // `exec()`/`match()` results: capture groups may be absent.
                if matches!(name, "RegExpExecArray" | "RegExpMatchArray") && !interfaces.contains_key(name) {
                    return Ok(HirType::Array(Box::new(HirType::Optional(Box::new(HirType::Str)))));
                }
                if let Some(resolved) = interfaces.get(name) {
                    return Ok(resolved.clone());
                }
                // A generic interface, referenced with concrete type
                // arguments -- resolved on demand via substitution. See
                // `resolve_generic_interface`'s doc comment for scope
                // limits (no nested-inside-another-interface use, no
                // `extends` on the generic interface itself).
                if let Some(decl) = generic_interfaces.interfaces.get(name) {
                    return resolve_generic_interface(
                        name,
                        decl,
                        ty_ref,
                        interfaces,
                        generic_interfaces,
                        None,
                        &mut Vec::new(),
                    );
                }
                if let Some(decl) = generic_interfaces.aliases.get(name) {
                    return resolve_generic_alias(
                        name,
                        decl,
                        ty_ref,
                        interfaces,
                        generic_interfaces,
                        None,
                        &mut Vec::new(),
                    );
                }
            }

            // `Json`, with no type arguments -- the annotation spelling for
            // `HirType::Json` (a dynamic value, e.g. from `JSON.parse`).
            // Without this there was no way to *write* a `Json`-typed
            // parameter/`let` annotation; it could only ever be inferred
            // as an expression's type. Needed for e.g. thaw-bridge's
            // generated Fallback wrappers (`function f(args: Json): Json`).
            if ref_name == Some("Json") && ty_ref.type_params.is_none() {
                return Ok(HirType::Json);
            }
            // The `Function` interface: an untyped callable, held dynamically.
            if ref_name == Some("Function") && ty_ref.type_params.is_none() {
                return Ok(HirType::Json);
            }
            if ref_name == Some("JsValue") && ty_ref.type_params.is_none() {
                return Ok(HirType::JsValue);
            }
            // A typed array parameter whose function only uses it natively (see `native_typed_parameters`).
            if let Some(kind) = ref_name
                .and_then(|name| name.strip_prefix(NATIVE_TYPED_PARAMETER_PREFIX))
                .and_then(TypedKind::from_class)
            {
                return Ok(HirType::TypedArray(kind));
            }
            // A `__thaw_`-prefixed name in type position is never
            // user-written: it's a registry rewrite of an imported
            // external value (e.g. `import { Context } from "hono"`, where
            // `Context` is a class the module graph maps to its
            // constructor helper) that also got used as a type
            // annotation. The external value has no thaw-modelled type, so
            // an annotation naming it means "some opaque value from that
            // package" -- treat it as `JsValue` rather than failing the
            // build.
            if ref_name.is_some_and(|name| name.starts_with("__thaw_")) {
                return Ok(HirType::JsValue);
            }
            // A standard-library / Web API type (`URL`, `Response`,
            // `AbortSignal`, `ReadableStream<T>`, ...) has no compiled layout;
            // its value is a real JS engine object at runtime, so an annotation
            // naming one is an opaque `JsValue`. Type arguments, if any, are
            // ignored.
            // `ArrayBuffer` / `DataView` are native byte views (`new ArrayBuffer(n)`, `buf.buffer`),
            // like `Buffer` / `Uint8Array`.
            if matches!(ref_name, Some("ArrayBuffer" | "DataView")) {
                return Ok(HirType::Bytes);
            }
            if ref_name.is_some_and(is_opaque_global_type) {
                return Ok(HirType::JsValue);
            }
            // The built-in error classes have no `interface` entry of their
            // own (`new Error(m)` is lowered to a tagged string, see
            // `expressions/lowering.rs`), so an annotation naming one --
            // `(err: Error) => ...`, real example: rxjs's `catchError` --
            // used to fall through to the generic "unsupported type
            // reference" error. At runtime the value really is that tagged
            // string, so lower it to `Str` (what `catch` already binds).
            if ref_name.is_some_and(is_error_family_name) {
                return Ok(HirType::Str);
            }
            // A byte buffer, spelled either way (reached only when the
            // name isn't a resolved `interface` -- that's handled above --
            // and isn't a rewritten external `__thaw_` name). Type
            // arguments, if any, are ignored: `Uint8Array` is bytes.
            if matches!(ref_name, Some("Buffer" | "Uint8Array")) {
                return Ok(HirType::Bytes);
            }
            if ref_name == Some("Record") {
                let [keys, value] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err("Record<K, V> requires exactly two type arguments".into());
                };
                let value = lower_ts_type(value, interfaces, generic_interfaces)?;
                if is_string_keyword(keys) {
                    return Ok(dictionary_hir_type(value));
                }
                return Ok(HirType::Object(
                    utility_keys(keys, interfaces, generic_interfaces)?
                        .into_iter()
                        .map(|key| (key, value.clone()))
                        .collect(),
                ));
            }
            if matches!(ref_name, Some("Map" | "WeakMap")) {
                let name = ref_name.unwrap();
                let [key, value] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err(format!("{name}<K, V> requires exactly two type arguments"));
                };
                let key = lower_ts_type(key, interfaces, generic_interfaces)?;
                if name == "WeakMap" {
                    weak_key_intrinsic_suffix(&key)?;
                } else {
                    map_key_intrinsic_suffix(&key)?;
                }
                let value = lower_ts_type(value, interfaces, generic_interfaces)?;
                return Ok(if name == "WeakMap" {
                    HirType::WeakMap(Box::new(key), Box::new(value))
                } else {
                    HirType::Map(Box::new(key), Box::new(value))
                });
            }
            if matches!(ref_name, Some("Set" | "WeakSet")) {
                let name = ref_name.unwrap();
                let [element] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err(format!("{name}<T> requires exactly one type argument"));
                };
                let element = lower_ts_type(element, interfaces, generic_interfaces)?;
                if name == "WeakSet" {
                    weak_key_intrinsic_suffix(&element)?;
                } else {
                    map_key_intrinsic_suffix(&element)?;
                }
                return Ok(if name == "WeakSet" {
                    HirType::WeakSet(Box::new(element))
                } else {
                    HirType::Set(Box::new(element))
                });
            }
            if matches!(ref_name, Some("Pick" | "Omit")) {
                let [object, keys] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err(format!(
                        "{}<T, K> requires exactly two type arguments",
                        ref_name.unwrap()
                    ));
                };
                let object = lower_ts_type(object, interfaces, generic_interfaces)?;
                let keys = utility_keys(keys, interfaces, generic_interfaces)?;
                return if ref_name == Some("Pick") {
                    pick_hir_type(object, &keys)
                } else {
                    omit_hir_type(object, &keys)
                };
            }

            // Otherwise, accept `Array<T>` / `Promise<T>` as the two
            // other built-in generic spellings we recognize.
            let single_type_param = ty_ref
                .type_params
                .as_ref()
                .and_then(|params| match params.params.as_slice() {
                    [elem] => Some(elem.as_ref()),
                    _ => None,
                });

            if ref_name == Some("TemplateStringsArray") && ty_ref.type_params.is_none() {
                return Ok(HirType::Array(Box::new(HirType::Str)));
            }

            // Explicit resource management: `Disposable` is `{ [Symbol.dispose](): void }`,
            // `AsyncDisposable` the same with `[Symbol.asyncDispose](): Promise<void>`.
            if let (Some(name @ ("Disposable" | "AsyncDisposable")), None) =
                (ref_name, ty_ref.type_params.as_ref())
            {
                let (key, returned) = if name == "Disposable" {
                    ("dispose", HirType::Void)
                } else {
                    ("asyncDispose", HirType::Promise(Box::new(HirType::Void)))
                };
                return Ok(HirType::Object(vec![(
                    well_known_symbol_key(key),
                    HirType::Function(Vec::new(), Box::new(returned)),
                )]));
            }

            if matches!(
                ref_name,
                Some("Generator" | "IterableIterator" | "AsyncGenerator" | "AsyncIterableIterator")
            ) {
                let params = ty_ref
                    .type_params
                    .as_ref()
                    .ok_or("generator type needs a yield type")?;
                let yielded = params
                    .params
                    .first()
                    .ok_or_else(|| "generator type needs a yield type".to_string())
                    .and_then(|ty| lower_ts_type(ty, interfaces, generic_interfaces))?;
                let returned = params
                    .params
                    .get(1)
                    .map(|ty| lower_ts_type(ty, interfaces, generic_interfaces))
                    .transpose()?
                    .unwrap_or_else(|| yielded.clone());
                let input = params
                    .params
                    .get(2)
                    .map(|ty| lower_ts_type(ty, interfaces, generic_interfaces))
                    .transpose()?
                    .unwrap_or(HirType::Undefined);
                return Ok(generator_function_type(
                    matches!(ref_name, Some("AsyncGenerator" | "AsyncIterableIterator")),
                    yielded,
                    if returned == HirType::Void {
                        HirType::Undefined
                    } else {
                        returned
                    },
                    input,
                ));
            }

            match (ref_name, single_type_param) {
                (Some("Array" | "ReadonlyArray"), Some(elem)) => Ok(HirType::Array(Box::new(
                    lower_ts_type(elem, interfaces, generic_interfaces)?,
                ))),
                (Some("Promise"), Some(inner)) => Ok(HirType::Promise(Box::new(lower_ts_type(
                    inner,
                    interfaces,
                    generic_interfaces,
                )?))),
                // `WeakRef<T>` is modeled as a one-element array holding a
                // strong reference (see `new WeakRef()` in expression
                // lowering), so `.deref()` is a plain index-0 read.
                (Some("WeakRef"), Some(inner)) => Ok(HirType::Array(Box::new(lower_ts_type(
                    inner,
                    interfaces,
                    generic_interfaces,
                )?))),
                // Structural iteration annotations, common in real TS.
                // `IteratorResult<T>`/`Iterator<T>`/`Iterable<T>` resolve
                // to the object shapes the iteration lowering already
                // recognizes (`next` returning `{ value, done }`; a
                // `[Symbol.iterator]` method normalized to
                // `__thaw_symbol_iterator`), so an object literal
                // implementing them type-checks and `for...of`/spread work.
                (Some("IteratorResult"), Some(elem)) => {
                    let value = lower_ts_type(elem, interfaces, generic_interfaces)?;
                    Ok(HirType::Object(vec![
                        ("value".into(), value),
                        ("done".into(), HirType::Bool),
                    ]))
                }
                (Some("Iterator"), Some(elem)) => {
                    let value = lower_ts_type(elem, interfaces, generic_interfaces)?;
                    let result = HirType::Object(vec![
                        ("value".into(), value),
                        ("done".into(), HirType::Bool),
                    ]);
                    Ok(HirType::Object(vec![(
                        "next".into(),
                        HirType::Function(Vec::new(), Box::new(result)),
                    )]))
                }
                (Some("Iterable"), Some(elem)) => {
                    let value = lower_ts_type(elem, interfaces, generic_interfaces)?;
                    let result = HirType::Object(vec![
                        ("value".into(), value),
                        ("done".into(), HirType::Bool),
                    ]);
                    let iterator = HirType::Object(vec![(
                        "next".into(),
                        HirType::Function(Vec::new(), Box::new(result)),
                    )]);
                    Ok(HirType::Object(vec![(
                        "__thaw_symbol_iterator".into(),
                        HirType::Function(Vec::new(), Box::new(iterator)),
                    )]))
                }
                (Some("Readonly"), Some(inner)) => {
                    lower_ts_type(inner, interfaces, generic_interfaces)
                }
                (Some("Awaited"), Some(inner)) => {
                    Ok(awaited_hir_type(lower_ts_type(
                        inner,
                        interfaces,
                        generic_interfaces,
                    )?))
                }
                (Some("NonNullable"), Some(inner)) => non_nullable_hir_type(lower_ts_type(
                    inner,
                    interfaces,
                    generic_interfaces,
                )?),
                (Some("Partial"), Some(inner)) => partial_hir_type(lower_ts_type(
                    inner,
                    interfaces,
                    generic_interfaces,
                )?),
                (Some("Required"), Some(inner)) => required_hir_type(lower_ts_type(
                    inner,
                    interfaces,
                    generic_interfaces,
                )?),
                _ if ref_name.is_none() => Err(format!(
                    "unsupported type reference `{}`",
                    entity_name_text(&ty_ref.type_name)
                )),
                _ => Err("unsupported type reference (generics are not supported yet)".into()),
            }
        }
        TsType::TsTypeLit(type_lit) => {
            if let Some(signature) = type_literal_index_signature(type_lit)? {
                let value = lower_ts_type(
                    index_signature_value(signature)?,
                    interfaces,
                    generic_interfaces,
                )?;
                for member in &type_lit.members {
                    match member {
                        TsTypeElement::TsIndexSignature(_) => {}
                        TsTypeElement::TsPropertySignature(property) => {
                            let annotation = property.type_ann.as_ref().ok_or_else(|| {
                                "dictionary property needs an explicit type annotation".to_string()
                            })?;
                            let field = lower_ts_type(
                                &annotation.type_ann,
                                interfaces,
                                generic_interfaces,
                            )?;
                            if property.optional || field != value {
                                return Err(
                                    "dictionary properties must match the index value type".into(),
                                );
                            }
                        }
                        _ => return Err("dictionary types only support properties".into()),
                    }
                }
                return Ok(dictionary_hir_type(value));
            }
            let fields = type_lit
                .members
                .iter()
                .map(|member| {
                    let (key, ty, optional) = match member {
                        TsTypeElement::TsPropertySignature(property) => {
                            let annotation = property.type_ann.as_ref().ok_or_else(|| {
                                "object property needs an explicit type annotation".to_string()
                            })?;
                            (
                                property.key.as_ref(),
                                std::borrow::Cow::Borrowed(annotation.type_ann.as_ref()),
                                property.optional,
                            )
                        }
                        TsTypeElement::TsMethodSignature(method) => (
                            method.key.as_ref(),
                            std::borrow::Cow::Owned(method_signature_function_type(method)?),
                            false,
                        ),
                        _ => return Err("object types only support properties and methods".into()),
                    };
                    let name = literal_expr_property_name(key)
                        .ok_or_else(|| "unsupported object type literal key".to_string())?;
                    let mut ty = lower_ts_type(&ty, interfaces, generic_interfaces)?;
                    if optional {
                        ty = optional_parameter_type(ty);
                    }
                    Ok((name, ty))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(HirType::Object(fields))
        }
        other => Err(format!(
            "unsupported type annotation {other:?} (supports primitive keywords, T[]/Array<T>, interfaces, and object type literals)"
        )),
    }
}

/// Resolves `Name<ConcreteArg, ...>` for a generic interface `Name`, by
/// substituting each type parameter with its corresponding concrete
/// argument's `HirType` throughout the interface's field types (see
/// `resolve_ts_type_with_substitution`). `in_progress` guards against a
/// generic interface that references itself (directly, or through another
/// generic interface) -- freshly created at each top-level `lower_ts_type`
/// call, so it only needs to catch a cycle within one such call tree.
///
/// Base interfaces are expanded before the interface's own fields, using the
/// same substitution for generic base arguments. Type arguments are resolved
/// through an optional outer substitution, so function type variables
/// in `Box<T>` and nested forms such as `Wrapper<Box<T>>` are concrete before
/// the interface's own fields are expanded.
fn resolve_generic_interface(
    name: &str,
    decl: &TsInterfaceDecl,
    ty_ref: &swc_ecma_ast::TsTypeRef,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    outer_substitution: Option<&HashMap<Symbol, HirType>>,
    in_progress: &mut Vec<Symbol>,
) -> Result<HirType, String> {
    if in_progress.iter().any(|n| n == name) {
        return Err(format!(
            "generic interface `{name}` is (indirectly) self-referential, which Thaw's fixed-size object layout can't represent"
        ));
    }
    let parameters = &decl
        .type_params
        .as_ref()
        .expect("caller only reaches here for a generic interface")
        .params;

    let type_args: &[Box<TsType>] = ty_ref
        .type_params
        .as_ref()
        .map(|params| params.params.as_slice())
        .unwrap_or(&[]);
    let required = parameters
        .iter()
        .take_while(|parameter| parameter.default.is_none())
        .count();
    if type_args.len() < required || type_args.len() > parameters.len() {
        let expected = if required == parameters.len() {
            required.to_string()
        } else {
            format!("{required}..={}", parameters.len())
        };
        return Err(format!(
            "interface `{name}` expects {expected} type argument(s), got {}",
            type_args.len()
        ));
    }
    let mut substitution = HashMap::new();
    for (index, parameter) in parameters.iter().enumerate() {
        let concrete = if let Some(argument) = type_args.get(index) {
            match outer_substitution {
                Some(outer) => resolve_ts_type_with_substitution(
                    argument,
                    outer,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?,
                None => lower_ts_type(argument, interfaces, generic_interfaces)?,
            }
        } else {
            resolve_ts_type_with_substitution(
                parameter
                    .default
                    .as_ref()
                    .expect("arity validation requires a default"),
                &substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?
        };
        if let Some(constraint) = &parameter.constraint {
            let constraint = resolve_ts_type_with_substitution(
                constraint,
                &substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?;
            if !type_satisfies_constraint(&concrete, &constraint) {
                return Err(format!(
                    "type argument {concrete:?} does not satisfy constraint {constraint:?} for `{}` in interface `{name}`",
                    parameter.name.sym
                ));
            }
        }
        substitution.insert(parameter.name.sym.to_string(), concrete);
    }

    in_progress.push(name.to_string());

    let mut fields = Vec::with_capacity(decl.body.body.len());
    let mut dictionary = None;
    for base in &decl.extends {
        let Expr::Ident(base_ident) = base.expr.as_ref() else {
            return Err(format!(
                "generic interface `{name}` has an unsupported `extends` target (only a plain interface name is supported)"
            ));
        };
        let base_name = base_ident.sym.as_str();
        let base_ty = if let Some(base_decl) = generic_interfaces.interfaces.get(base_name) {
            let reference = swc_ecma_ast::TsTypeRef {
                span: base.span,
                type_name: swc_ecma_ast::TsEntityName::Ident(base_ident.clone()),
                type_params: base.type_args.clone(),
            };
            resolve_generic_interface(
                base_name,
                base_decl,
                &reference,
                interfaces,
                generic_interfaces,
                Some(&substitution),
                in_progress,
            )?
        } else {
            if base.type_args.is_some() {
                return Err(format!(
                    "interface `{name}` supplies type arguments to non-generic base `{base_name}`"
                ));
            }
            interfaces
                .get(base_name)
                .cloned()
                .ok_or_else(|| format!("unknown base interface `{base_name}` for `{name}`"))?
        };
        let base_fields = match base_ty {
            HirType::Object(fields) => fields,
            HirType::Dictionary(element) => {
                if dictionary
                    .as_ref()
                    .is_some_and(|existing| existing != element.as_ref())
                {
                    return Err(format!(
                        "interface `{name}` inherits incompatible dictionary value types"
                    ));
                }
                dictionary = Some(*element);
                Vec::new()
            }
            _ => {
                return Err(format!(
                    "interface `{name}` can only extend object-shaped interface `{base_name}`"
                ))
            }
        };
        for (field_name, field_ty) in base_fields {
            if fields.iter().any(|(existing, _)| existing == &field_name) {
                return Err(format!(
                    "interface `{name}` inherits field `{field_name}` from `{base_name}`, which collides with an earlier field of the same name"
                ));
            }
            fields.push((field_name, field_ty));
        }
    }
    for member in &decl.body.body {
        if let TsTypeElement::TsIndexSignature(signature) = member {
            let value = resolve_ts_type_with_substitution(
                index_signature_value(signature)?,
                &substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?;
            if dictionary
                .as_ref()
                .is_some_and(|existing| existing != &value)
            {
                return Err(format!(
                    "interface `{name}` declares an incompatible dictionary value type"
                ));
            }
            dictionary = Some(value);
            continue;
        }
        let (key, ty, optional) = match member {
            TsTypeElement::TsPropertySignature(property) => {
                let annotation = property.type_ann.as_ref().ok_or_else(|| {
                    "generic interface property needs an explicit type annotation".to_string()
                })?;
                (
                    property.key.as_ref(),
                    std::borrow::Cow::Borrowed(annotation.type_ann.as_ref()),
                    property.optional,
                )
            }
            TsTypeElement::TsMethodSignature(method) => (
                method.key.as_ref(),
                std::borrow::Cow::Owned(method_signature_function_type(method)?),
                false,
            ),
            _ => {
                return Err(format!(
                    "interface `{name}` has an unsupported member (properties and methods are supported; index signatures are not)"
                ))
            }
        };
        let field_name = literal_expr_property_name(key)
            .ok_or_else(|| format!("interface `{name}` has an unsupported property key"))?;
        let mut field_ty = resolve_ts_type_with_substitution(
            &ty,
            &substitution,
            interfaces,
            generic_interfaces,
            in_progress,
        )?;
        if optional {
            field_ty = optional_parameter_type(field_ty);
        }
        if dictionary
            .as_ref()
            .is_some_and(|element| !index_value_admits(element, &field_ty))
        {
            return Err(format!(
                "interface `{name}` property `{field_name}` does not match its index value type"
            ));
        }
        if let Some((_, existing)) = fields.iter().find(|(name, _)| name == &field_name) {
            if existing == &field_ty {
                continue;
            }
            return Err(format!(
                "interface `{name}` redeclares field `{field_name}` with an incompatible type"
            ));
        }
        fields.push((field_name, field_ty));
    }

    in_progress.pop();

    if let Some(element) = dictionary {
        Ok(dictionary_hir_type(element))
    } else {
        Ok(HirType::Object(fields))
    }
}

fn resolve_generic_alias(
    name: &str,
    decl: &swc_ecma_ast::TsTypeAliasDecl,
    ty_ref: &swc_ecma_ast::TsTypeRef,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    outer_substitution: Option<&HashMap<Symbol, HirType>>,
    in_progress: &mut Vec<Symbol>,
) -> Result<HirType, String> {
    if in_progress.iter().any(|active| active == name) {
        return Err(format!(
            "generic type alias `{name}` is (indirectly) self-referential"
        ));
    }
    let parameters = &decl
        .type_params
        .as_ref()
        .expect("caller only reaches generic aliases")
        .params;
    let arguments = ty_ref
        .type_params
        .as_ref()
        .map(|parameters| parameters.params.as_slice())
        .unwrap_or_default();
    let required = parameters
        .iter()
        .take_while(|parameter| parameter.default.is_none())
        .count();
    if arguments.len() < required || arguments.len() > parameters.len() {
        let expected = if required == parameters.len() {
            required.to_string()
        } else {
            format!("{required}..={}", parameters.len())
        };
        return Err(format!(
            "type alias `{name}` expects {expected} type argument(s), got {}",
            arguments.len()
        ));
    }
    let mut substitution = HashMap::new();
    for (index, parameter) in parameters.iter().enumerate() {
        let concrete = if let Some(argument) = arguments.get(index) {
            match outer_substitution {
                Some(outer) => resolve_ts_type_with_substitution(
                    argument,
                    outer,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?,
                None => lower_ts_type(argument, interfaces, generic_interfaces)?,
            }
        } else {
            resolve_ts_type_with_substitution(
                parameter
                    .default
                    .as_ref()
                    .expect("arity validation requires a default"),
                &substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?
        };
        if let Some(constraint) = &parameter.constraint {
            let constraint = resolve_ts_type_with_substitution(
                constraint,
                &substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?;
            if !type_satisfies_constraint(&concrete, &constraint) {
                return Err(format!(
                    "type argument {concrete:?} does not satisfy constraint {constraint:?} for `{}` in alias `{name}`",
                    parameter.name.sym
                ));
            }
        }
        substitution.insert(parameter.name.sym.to_string(), concrete);
    }
    in_progress.push(name.to_string());
    let result = resolve_ts_type_with_substitution(
        &decl.type_ann,
        &substitution,
        interfaces,
        generic_interfaces,
        in_progress,
    );
    in_progress.pop();
    result
}

fn type_satisfies_constraint(actual: &HirType, constraint: &HirType) -> bool {
    if matches!(actual, HirType::StrLiteral(_)) && constraint == &HirType::Str {
        return true;
    }
    // `Dynamic` is the "unannotated parameter" placeholder -- no real
    // constraint to check yet, always accept. `Json` is every "top type"
    // TS keyword this compiler collapses to one representation
    // (`any`/`unknown`/`object`, `type_resolution.rs`'s own keyword
    // arm) -- a constraint that resolved to it was never meant to
    // reject anything (real TS: everything satisfies `T extends any`/
    // `T extends unknown`, and `object` here specifically needs to keep
    // accepting a `Function` argument the way N-API's own ambient
    // bridge, `declare function ...<T extends object>(value: T):
    // JsValue`, already relies on).
    if actual == constraint || matches!(constraint, HirType::Dynamic | HirType::Json) {
        return true;
    }
    match constraint {
        HirType::Union(elements) => elements
            .iter()
            .any(|element| type_satisfies_constraint(actual, element)),
        HirType::Object(required) => required.iter().all(|(name, ty)| {
            // A class instance provides its interface methods through the class symbol table,
            // not as layout fields; the source was already type-checked, so accept them here.
            if matches!(ty, HirType::Function(..) | HirType::CallableFunction(..))
                && matches!(actual, HirType::Object(fields)
                    if fields.iter().all(|(field, _)| field != name) && class_name_from_type(actual).is_some())
            {
                return true;
            }
            let actual_field = match actual {
                HirType::Object(fields) => fields
                    .iter()
                    .find(|(field, _)| field == name)
                    .map(|(_, ty)| ty),
                HirType::Str | HirType::Array(_) | HirType::Tuple(_) if name == "length" => {
                    Some(&HirType::F64)
                }
                _ => None,
            };
            actual_field.is_some_and(|actual| type_satisfies_constraint(actual, ty))
        }),
        // `E extends Record<string, V>`: an object or record whose every value is a `V`.
        HirType::Dictionary(value) => match actual {
            HirType::Object(fields) => {
                fields.iter().all(|(_, ty)| type_satisfies_constraint(ty, value))
            }
            HirType::Dictionary(actual) => type_satisfies_constraint(actual, value),
            _ => false,
        },
        _ => false,
    }
}

/// Like `lower_ts_type`, but a bare `TsTypeRef` matching one of `Name`'s
/// type parameters resolves to the corresponding concrete `HirType`
/// instead of erroring as an unknown reference. Recurses into itself (not
/// plain `lower_ts_type`) for `T[]`/`Array<T>`/`Promise<T>`/object type
/// literal sub-parts, so a type parameter used deeper inside those still
/// gets substituted.
fn resolve_ts_type_with_substitution(
    ty: &TsType,
    substitution: &HashMap<Symbol, HirType>,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    in_progress: &mut Vec<Symbol>,
) -> Result<HirType, String> {
    if let TsType::TsTypeRef(ty_ref) = ty {
        if let swc_ecma_ast::TsEntityName::Ident(id) = &ty_ref.type_name {
            let ref_name = id.sym.as_str();
            if let Some(concrete) = substitution.get(ref_name) {
                return Ok(concrete.clone());
            }
            if let Some(decl) = generic_interfaces.interfaces.get(ref_name) {
                return resolve_generic_interface(
                    ref_name,
                    decl,
                    ty_ref,
                    interfaces,
                    generic_interfaces,
                    Some(substitution),
                    in_progress,
                );
            }
            if let Some(decl) = generic_interfaces.aliases.get(ref_name) {
                return resolve_generic_alias(
                    ref_name,
                    decl,
                    ty_ref,
                    interfaces,
                    generic_interfaces,
                    Some(substitution),
                    in_progress,
                );
            }
            if !interfaces.contains_key(ref_name) && matches!(ref_name, "Map" | "WeakMap") {
                let name = ref_name;
                let [key, value] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err(format!("{name}<K, V> requires exactly two type arguments"));
                };
                let key = resolve_ts_type_with_substitution(key, substitution, interfaces, generic_interfaces, in_progress)?;
                if name == "WeakMap" {
                    weak_key_intrinsic_suffix(&key)?;
                } else {
                    map_key_intrinsic_suffix(&key)?;
                }
                let value = resolve_ts_type_with_substitution(value, substitution, interfaces, generic_interfaces, in_progress)?;
                return Ok(if name == "WeakMap" {
                    HirType::WeakMap(Box::new(key), Box::new(value))
                } else {
                    HirType::Map(Box::new(key), Box::new(value))
                });
            }
            if !interfaces.contains_key(ref_name) && matches!(ref_name, "Set" | "WeakSet") {
                let name = ref_name;
                let [element] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err(format!("{name}<T> requires exactly one type argument"));
                };
                let element = resolve_ts_type_with_substitution(element, substitution, interfaces, generic_interfaces, in_progress)?;
                if name == "WeakSet" {
                    weak_key_intrinsic_suffix(&element)?;
                } else {
                    map_key_intrinsic_suffix(&element)?;
                }
                return Ok(if name == "WeakSet" {
                    HirType::WeakSet(Box::new(element))
                } else {
                    HirType::Set(Box::new(element))
                });
            }
            // TypeScript's built-in legacy-decorator aliases (`lib.es5.d.ts`)
            // have no ambient `.d.ts` of their own in thaw, so a package
            // like class-validator/TypeORM declaring
            // `IsEmail(...): PropertyDecorator` would otherwise resolve to
            // `Dynamic`, which blocks calling the factory's returned
            // decorator as a real function (`make(x)(y)`, see
            // `lower/invocations/calls.rs`). Give each alias a concrete
            // shape matching the arguments thaw's own decorator-invocation
            // lowering (`lower/module/globals.rs`) actually passes: a class
            // name string for `ClassDecorator`, a class name + property-key
            // string pair for `PropertyDecorator`/`MethodDecorator` (thaw
            // does not synthesize a real `descriptor`, so `MethodDecorator`'s
            // third parameter is omitted here too). `ParameterDecorator` is
            // left unresolved: thaw does not call parameter decorators yet.
            if matches!(
                ref_name,
                "ClassDecorator" | "PropertyDecorator" | "MethodDecorator"
            ) {
                let params = if ref_name == "ClassDecorator" {
                    vec![HirType::Str]
                } else {
                    vec![HirType::Str, HirType::Str]
                };
                return Ok(HirType::Function(params, Box::new(HirType::Void)));
            }
            if matches!(
                ref_name,
                "Generator" | "IterableIterator" | "AsyncGenerator" | "AsyncIterableIterator"
            ) {
                let parameters = ty_ref
                    .type_params
                    .as_ref()
                    .map(|parameters| parameters.params.as_slice())
                    .unwrap_or_default();
                let yielded = parameters
                    .first()
                    .ok_or_else(|| format!("{ref_name}<T> requires a yield type"))?;
                let yielded = resolve_ts_type_with_substitution(
                    yielded,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                let returned = match parameters.get(1) {
                    Some(returned) => {
                        let returned = resolve_ts_type_with_substitution(
                            returned,
                            substitution,
                            interfaces,
                            generic_interfaces,
                            in_progress,
                        )?;
                        if returned == HirType::Void {
                            HirType::Undefined
                        } else {
                            returned
                        }
                    }
                    None => yielded.clone(),
                };
                let input = parameters
                    .get(2)
                    .map(|input| {
                        resolve_ts_type_with_substitution(
                            input,
                            substitution,
                            interfaces,
                            generic_interfaces,
                            in_progress,
                        )
                    })
                    .transpose()?
                    .unwrap_or(HirType::Undefined);
                return Ok(generator_function_type(
                    matches!(ref_name, "AsyncGenerator" | "AsyncIterableIterator"),
                    yielded,
                    returned,
                    input,
                ));
            }
            if ref_name == "Record" {
                let [keys, value] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err("Record<K, V> requires exactly two type arguments".into());
                };
                let value = resolve_ts_type_with_substitution(
                    value,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                if is_string_keyword(keys) {
                    return Ok(dictionary_hir_type(value));
                }
                return Ok(HirType::Object(
                    substituted_utility_keys(
                        keys,
                        substitution,
                        interfaces,
                        generic_interfaces,
                        in_progress,
                    )?
                    .into_iter()
                    .map(|key| (key, value.clone()))
                    .collect(),
                ));
            }
            if ref_name == "Pick" || ref_name == "Omit" {
                let [object, keys] = ty_ref
                    .type_params
                    .as_ref()
                    .map(|params| params.params.as_slice())
                    .unwrap_or_default()
                else {
                    return Err(format!(
                        "{ref_name}<T, K> requires exactly two type arguments"
                    ));
                };
                let object = resolve_ts_type_with_substitution(
                    object,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                let keys = substituted_utility_keys(
                    keys,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                return if ref_name == "Pick" {
                    pick_hir_type(object, &keys)
                } else {
                    omit_hir_type(object, &keys)
                };
            }
            if let Some(params) = &ty_ref.type_params {
                if let [elem] = params.params.as_slice() {
                    let resolved_elem = resolve_ts_type_with_substitution(
                        elem,
                        substitution,
                        interfaces,
                        generic_interfaces,
                        in_progress,
                    )?;
                    match ref_name {
                        "Array" | "ReadonlyArray" => {
                            return Ok(HirType::Array(Box::new(resolved_elem)))
                        }
                        "Promise" => return Ok(HirType::Promise(Box::new(resolved_elem))),
                        "Readonly" => return Ok(resolved_elem),
                        "Awaited" => return Ok(awaited_hir_type(resolved_elem)),
                        "NonNullable" => return non_nullable_hir_type(resolved_elem),
                        "Partial" => return partial_hir_type(resolved_elem),
                        "Required" => return required_hir_type(resolved_elem),
                        _ => {}
                    }
                }
            }
        }
        return lower_ts_type(ty, interfaces, generic_interfaces);
    }

    match ty {
        TsType::TsTypePredicate(_) => Ok(HirType::Bool),
        TsType::TsParenthesizedType(parenthesized) => resolve_ts_type_with_substitution(
            &parenthesized.type_ann,
            substitution,
            interfaces,
            generic_interfaces,
            in_progress,
        ),
        TsType::TsTypeOperator(operator)
            if operator.op == swc_ecma_ast::TsTypeOperatorOp::KeyOf =>
        {
            hir_object_keys(resolve_ts_type_with_substitution(
                &operator.type_ann,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?)?;
            Ok(HirType::Str)
        }
        TsType::TsTypeOperator(operator)
            if operator.op == swc_ecma_ast::TsTypeOperatorOp::ReadOnly =>
        {
            resolve_ts_type_with_substitution(
                &operator.type_ann,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )
        }
        TsType::TsArrayType(arr) => {
            Ok(HirType::Array(Box::new(resolve_ts_type_with_substitution(
                &arr.elem_type,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?)))
        }
        TsType::TsOptionalType(optional) => Ok(HirType::Optional(Box::new(
            resolve_ts_type_with_substitution(
                &optional.type_ann,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?,
        ))),
        TsType::TsTupleType(tuple) => {
            if let Some(TsType::TsRestType(rest)) =
                tuple.elem_types.last().map(|element| element.ty.as_ref())
            {
                let HirType::Array(rest) = resolve_ts_type_with_substitution(
                    &rest.type_ann,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?
                else {
                    return Err("tuple rest element needs an array type".into());
                };
                let prefix = tuple.elem_types[..tuple.elem_types.len() - 1]
                    .iter()
                    .map(|element| {
                        resolve_ts_type_with_substitution(
                            &element.ty,
                            substitution,
                            interfaces,
                            generic_interfaces,
                            in_progress,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if prefix.iter().all(|element| element == rest.as_ref()) {
                    return Ok(HirType::Array(rest));
                }
                return Ok(HirType::Array(Box::new(HirType::Json)));
            }
            Ok(HirType::Tuple(
                tuple
                    .elem_types
                    .iter()
                    .map(|element| {
                        resolve_ts_type_with_substitution(
                            &element.ty,
                            substitution,
                            interfaces,
                            generic_interfaces,
                            in_progress,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ))
        }
        TsType::TsMappedType(mapped) => {
            if mapped.name_type.is_some() {
                return Err("mapped type key remapping is not supported".into());
            }
            let constraint = mapped
                .type_param
                .constraint
                .as_ref()
                .ok_or("mapped type parameter needs a key constraint")?;
            let keys = substituted_utility_keys(
                constraint,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?;
            let value = mapped
                .type_ann
                .as_ref()
                .ok_or("mapped type needs a value annotation")?;
            let optional = matches!(
                mapped.optional,
                Some(swc_ecma_ast::TruePlusMinus::True | swc_ecma_ast::TruePlusMinus::Plus)
            );
            let mut fields = Vec::with_capacity(keys.len());
            for key in keys {
                let mut nested = substitution.clone();
                nested.insert(
                    mapped.type_param.name.sym.to_string(),
                    HirType::StrLiteral(key.clone()),
                );
                let mut value = resolve_ts_type_with_substitution(
                    value,
                    &nested,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                if optional {
                    value = optional_parameter_type(value);
                }
                fields.push((key, value));
            }
            Ok(HirType::Object(fields))
        }
        TsType::TsIndexedAccessType(indexed) => {
            let object = resolve_ts_type_with_substitution(
                &indexed.obj_type,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?;
            if object == HirType::Dynamic {
                return Ok(HirType::Dynamic);
            }
            indexed_access_hir_type(
                object,
                &substituted_utility_keys(
                &indexed.index_type,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
                )?,
            )
        }
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsUnionType(union)) => {
            let mut elements = Vec::new();
            for element in &union.types {
                let element = resolve_ts_type_with_substitution(
                    element,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                if !elements.contains(&element) {
                    elements.push(element);
                }
            }
            if let [element] = elements.as_slice() {
                return Ok(element.clone());
            }
            if elements.len() == 3
                && elements.contains(&HirType::Null)
                && elements.contains(&HirType::Undefined)
            {
                if let Some(payload) = elements
                    .iter()
                    .find(|element| !matches!(element, HirType::Null | HirType::Undefined))
                {
                    return Ok(HirType::Nullish(Box::new(payload.clone())));
                }
            }
            if elements.len() == 2 {
                if let Some(payload) = elements
                    .iter()
                    .find(|element| **element != HirType::Undefined)
                    .filter(|_| elements.contains(&HirType::Undefined))
                {
                    return Ok(optional_parameter_type(payload.clone()));
                }
                if let Some(payload) = elements
                    .iter()
                    .find(|element| **element != HirType::Null)
                    .filter(|_| elements.contains(&HirType::Null))
                {
                    return Ok(HirType::Nullable(Box::new(payload.clone())));
                }
            }
            Ok(HirType::Union(elements))
        }
        TsType::TsUnionOrIntersectionType(TsUnionOrIntersectionType::TsIntersectionType(
            intersection,
        )) => {
            let elements = intersection
                .types
                .iter()
                .map(|element| {
                    resolve_ts_type_with_substitution(
                        element,
                        substitution,
                        interfaces,
                        generic_interfaces,
                        in_progress,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let Some(first) = elements.first() else {
                return Err("empty intersection type is not supported".into());
            };
            if elements.iter().all(|element| element == first) {
                return Ok(first.clone());
            }
            if elements
                .iter()
                .all(|element| matches!(element, HirType::Object(_)))
            {
                let mut fields = Vec::<(Symbol, HirType)>::new();
                for element in elements {
                    let HirType::Object(element_fields) = element else {
                        unreachable!()
                    };
                    for (name, ty) in element_fields {
                        if let Some((_, existing)) =
                            fields.iter().find(|(existing, _)| existing == &name)
                        {
                            if existing != &ty {
                                return Err(format!(
                                    "intersection field `{name}` has conflicting types"
                                ));
                            }
                        } else {
                            fields.push((name, ty));
                        }
                    }
                }
                return Ok(HirType::Object(fields));
            }
            Err(format!("unsupported intersection type {elements:?}"))
        }
        TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(function)) => {
            if function.type_params.is_some() {
                return Ok(HirType::Dynamic);
            }
            let mut params = Vec::new();
            let mut optional = Vec::new();
            let mut rest = None;
            for (index, parameter) in function.params.iter().enumerate() {
                match parameter {
                    TsFnParam::Ident(parameter) => {
                        let annotation = parameter.type_ann.as_ref().ok_or_else(|| {
                            format!(
                                "function parameter `{}` needs a type annotation",
                                parameter.id.sym
                            )
                        })?;
                        let mut ty = resolve_ts_type_with_substitution(
                            &annotation.type_ann,
                            substitution,
                            interfaces,
                            generic_interfaces,
                            in_progress,
                        )?;
                        if parameter.id.optional {
                            ty = optional_parameter_type(ty);
                        }
                        params.push(ty);
                        optional.push(parameter.id.optional);
                    }
                    TsFnParam::Rest(parameter) if index + 1 == function.params.len() => {
                        let annotation = parameter
                            .type_ann
                            .as_ref()
                            .ok_or("function rest parameter needs an array type annotation")?;
                        let lowered = resolve_ts_type_with_substitution(
                            &annotation.type_ann,
                            substitution,
                            interfaces,
                            generic_interfaces,
                            in_progress,
                        )?;
                        let HirType::Array(element) = lowered else {
                            return Err(
                                "function rest parameter needs an array type annotation".into()
                            );
                        };
                        rest = Some(element);
                    }
                    TsFnParam::Rest(_) => return Err("function rest parameter must be last".into()),
                    _ => {
                        return Err(
                            "function types only support identifier and trailing rest parameters"
                                .into(),
                        )
                    }
                }
            }
            let ret = resolve_ts_type_with_substitution(
                &function.type_ann.type_ann,
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )?;
            Ok(if rest.is_some() || optional.iter().any(|value| *value) {
                HirType::CallableFunction(
                    params,
                    optional_parameter_mask(&optional),
                    rest,
                    Box::new(ret),
                )
            } else {
                HirType::Function(params, Box::new(ret))
            })
        }
        TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsConstructorType(constructor)) => {
            resolve_ts_type_with_substitution(
                &TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(
                    swc_ecma_ast::TsFnType {
                        span: constructor.span,
                        params: constructor.params.clone(),
                        type_params: constructor.type_params.clone(),
                        type_ann: constructor.type_ann.clone(),
                    },
                )),
                substitution,
                interfaces,
                generic_interfaces,
                in_progress,
            )
        }
        TsType::TsTypeLit(type_lit) => {
            if let Some(signature) = type_literal_index_signature(type_lit)? {
                let value = resolve_ts_type_with_substitution(
                    index_signature_value(signature)?,
                    substitution,
                    interfaces,
                    generic_interfaces,
                    in_progress,
                )?;
                for member in &type_lit.members {
                    match member {
                        TsTypeElement::TsIndexSignature(_) => {}
                        TsTypeElement::TsPropertySignature(property) => {
                            let annotation = property.type_ann.as_ref().ok_or_else(|| {
                                "dictionary property needs an explicit type annotation".to_string()
                            })?;
                            let field = resolve_ts_type_with_substitution(
                                &annotation.type_ann,
                                substitution,
                                interfaces,
                                generic_interfaces,
                                in_progress,
                            )?;
                            if property.optional || field != value {
                                return Err(
                                    "dictionary properties must match the index value type".into(),
                                );
                            }
                        }
                        _ => return Err("dictionary types only support properties".into()),
                    }
                }
                return Ok(dictionary_hir_type(value));
            }
            let fields = type_lit
                .members
                .iter()
                .map(|member| {
                    let (key, ty, optional) = match member {
                        TsTypeElement::TsPropertySignature(property) => {
                            let annotation = property.type_ann.as_ref().ok_or_else(|| {
                                "object property needs an explicit type annotation".to_string()
                            })?;
                            (
                                property.key.as_ref(),
                                std::borrow::Cow::Borrowed(annotation.type_ann.as_ref()),
                                property.optional,
                            )
                        }
                        TsTypeElement::TsMethodSignature(method) => (
                            method.key.as_ref(),
                            std::borrow::Cow::Owned(method_signature_function_type(method)?),
                            false,
                        ),
                        _ => return Err("object types only support properties and methods".into()),
                    };
                    let name = literal_expr_property_name(key)
                        .ok_or_else(|| "unsupported object type literal key".to_string())?;
                    let mut field_ty = resolve_ts_type_with_substitution(
                        &ty,
                        substitution,
                        interfaces,
                        generic_interfaces,
                        in_progress,
                    )?;
                    if optional {
                        field_ty = optional_parameter_type(field_ty);
                    }
                    Ok((name, field_ty))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(HirType::Object(fields))
        }
        other => lower_ts_type(other, interfaces, generic_interfaces),
    }
}
