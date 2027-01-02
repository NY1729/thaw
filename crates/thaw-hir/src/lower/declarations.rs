/// Clones a class constructor body and makes each `return` in it end in `this`. A bare `return;`
/// becomes `return this`; a primitive literal return (`return 5`) is evaluated and then becomes
/// `return this`, as JS ignores primitive returns; `return new Other()` is a compile error.
/// Nested functions, arrows, classes and accessors keep their own returns.
fn rewrite_constructor_returns(class_name: &str, stmts: &[Stmt]) -> Result<Vec<Stmt>, String> {
    fn strip_wrappers(mut expr: &Expr) -> &Expr {
        loop {
            expr = match expr {
                Expr::Paren(paren) => &paren.expr,
                Expr::TsAs(cast) => &cast.expr,
                Expr::TsNonNull(assertion) => &assertion.expr,
                Expr::TsConstAssertion(assertion) => &assertion.expr,
                _ => return expr,
            };
        }
    }
    struct Rewrite<'a> {
        class_name: &'a str,
        error: Option<String>,
    }
    impl VisitMut for Rewrite<'_> {
        fn visit_mut_function(&mut self, _: &mut swc_ecma_ast::Function) {}
        fn visit_mut_arrow_expr(&mut self, _: &mut swc_ecma_ast::ArrowExpr) {}
        fn visit_mut_class(&mut self, _: &mut swc_ecma_ast::Class) {}
        fn visit_mut_getter_prop(&mut self, _: &mut swc_ecma_ast::GetterProp) {}
        fn visit_mut_setter_prop(&mut self, _: &mut swc_ecma_ast::SetterProp) {}
        fn visit_mut_stmt(&mut self, stmt: &mut Stmt) {
            stmt.visit_mut_children_with(self);
            let Stmt::Return(ret) = stmt else { return };
            let span = ret.span;
            let this_expr = || Box::new(Expr::This(swc_ecma_ast::ThisExpr { span }));
            let Some(value) = ret.arg.take() else {
                ret.arg = Some(this_expr());
                return;
            };
            let other_class = match strip_wrappers(&value) {
                Expr::New(new) => match new.callee.as_ref() {
                    Expr::Ident(id) if &*id.sym != self.class_name => Some(id.sym.to_string()),
                    _ => None,
                },
                _ => None,
            };
            if let Some(other) = other_class {
                self.error.get_or_insert(format!(
                    "class `{}` constructor returns an instance of `{other}`; returning an instance of a different class from a constructor is not supported",
                    self.class_name
                ));
                ret.arg = Some(value);
                return;
            }
            let primitive = matches!(
                strip_wrappers(&value),
                Expr::Lit(Lit::Num(_) | Lit::Str(_) | Lit::Bool(_) | Lit::Null(_) | Lit::BigInt(_))
            );
            if primitive {
                *stmt = Stmt::Block(swc_ecma_ast::BlockStmt {
                    span,
                    ctxt: swc_common::SyntaxContext::empty(),
                    stmts: vec![
                        Stmt::Expr(swc_ecma_ast::ExprStmt { span, expr: value }),
                        Stmt::Return(swc_ecma_ast::ReturnStmt { span, arg: Some(this_expr()) }),
                    ],
                });
                return;
            }
            ret.arg = Some(value);
        }
    }
    let mut stmts = stmts.to_vec();
    let mut rewrite = Rewrite { class_name, error: None };
    stmts.visit_mut_with(&mut rewrite);
    match rewrite.error {
        Some(error) => Err(error),
        None => Ok(stmts),
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_class_constructor(
    declaration: &ClassDecl,
    signatures: &HashMap<Symbol, FnSignature>,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    enum_values: &EnumValues,
    enum_reverse_values: &EnumReverseValues,
    global_types: &HashMap<Symbol, HirType>,
    immutable_globals: &HashSet<Symbol>,
) -> Result<Vec<HirFunction>, String> {
    let class_name = declaration.ident.sym.to_string();
    let constructor_symbol = class_constructor_symbol(&class_name);
    let initializer_symbol = class_initializer_symbol(&class_name);
    let instance_type = interfaces[&class_name].clone();
    let constructor = declaration
        .class
        .body
        .iter()
        .find_map(|member| match member {
            ClassMember::Constructor(constructor) if constructor.body.is_some() => {
                Some(constructor)
            }
            _ => None,
        });
    let source_params = constructor
        .map(|constructor| constructor.params.as_slice())
        .unwrap_or_default();
    let has_implicit_constructor = constructor.is_none();
    let mut params = Vec::with_capacity(source_params.len());
    for parameter in source_params {
        let pattern = class_constructor_param_pattern(parameter);
        let mut parameter = lower_param(
            &pattern,
            interfaces,
            generic_interfaces,
            false,
            &HashMap::new(),
        )?;
        if !matches!(pattern, Pat::Assign(_)) {
            parameter.ty = signatures[&constructor_symbol].params[params.len()].clone();
        }
        params.push(parameter);
    }
    if constructor.is_none() && declaration.class.super_class.is_some() {
        params = signatures[&constructor_symbol]
            .params
            .iter()
            .enumerate()
            .map(|(index, ty)| HirParam {
                name: format!("__thaw_implicit_super_arg_{index}"),
                ty: ty.clone(),
            })
            .collect();
    }

    let abi_params = if has_implicit_constructor {
        params.clone()
    } else {
        signatures[&constructor_symbol]
            .params
            .iter()
            .enumerate()
            .map(|(index, ty)| {
                let pattern = class_constructor_param_pattern(&source_params[index]);
                HirParam {
                    name: if matches!(pattern, Pat::Ident(_)) {
                        params[index].name.clone()
                    } else {
                        format!("__thaw_constructor_arg_{index}")
                    },
                    ty: ty.clone(),
                }
            })
            .collect()
    };

    let this_name = "__thaw_this".to_string();
    let mut initializer_params = vec![HirParam {
        name: this_name.clone(),
        ty: instance_type.clone(),
    }];
    initializer_params.extend(abi_params.iter().cloned());

    let mut lowerer = FnLowerer::new(
        signatures,
        interfaces,
        generic_interfaces,
        enum_values,
        enum_reverse_values,
        instance_type.clone(),
        None,
    );
    seed_global_scope(&mut lowerer, global_types, immutable_globals);
    if let Some(base) = &declaration.class.super_class {
        let Expr::Ident(base) = base.as_ref() else {
            unreachable!("class layout validation accepts identifier bases only")
        };
        lowerer.super_initializer = Some((
            class_initializer_symbol(base.sym.as_ref()),
            interfaces
                .get(base.sym.as_ref())
                .cloned()
                .unwrap_or(HirType::Void),
            base.sym.to_string(),
        ));
        lowerer.native_base_type_args = declaration.class.super_type_params.clone();
    }
    lowerer
        .bindings
        .entry("this".into())
        .or_default()
        .push(this_name.clone());
    lowerer
        .scope
        .insert(this_name.clone(), instance_type.clone());
    let mut initializer_body = Vec::new();
    if has_implicit_constructor {
        for parameter in &abi_params {
            lowerer.mark_array_parameter(&parameter.name, &parameter.ty);
            lowerer.mark_declared_nullable_parameter(&parameter.name, &parameter.ty);
            lowerer
                .scope
                .insert(parameter.name.clone(), parameter.ty.clone());
            lowerer
                .bindings
                .entry(parameter.name.clone())
                .or_default()
                .push(parameter.name.clone());
        }
    } else {
        for (index, (source, parameter)) in source_params.iter().zip(&params).enumerate() {
            let raw = &abi_params[index];
            let pattern = class_constructor_param_pattern(source);
            let (binding_pattern, default) = match &pattern {
                Pat::Assign(assignment) => {
                    (assignment.left.as_ref(), Some(assignment.right.as_ref()))
                }
                Pat::Rest(rest) => (rest.arg.as_ref(), None),
                other => (other, None),
            };
            let value = if let Some(default) = default {
                let default_value = lowerer.lower_expr(default)?;
                let default_value = lowerer.coerce_to_declared(&parameter.ty, default_value)?;
                let (missing, provided) = match &raw.ty {
                    HirType::Optional(payload) => (
                        HirExpr::OptionalIsNone(Box::new(HirExpr::Var(raw.name.clone())), payload.as_ref().clone()),
                        HirExpr::OptionalValue(Box::new(HirExpr::Var(raw.name.clone())), payload.as_ref().clone()),
                    ),
                    HirType::Nullish(payload) => {
                        let held = || Box::new(HirExpr::Var(raw.name.clone()));
                        // `p: T | null = d`: a provided argument is `T` or `null`, never `undefined`.
                        let provided = if parameter.ty == HirType::Nullable(payload.clone()) {
                            HirExpr::Conditional(
                                Box::new(HirExpr::NullishIsNone(held(), payload.as_ref().clone())),
                                Box::new(HirExpr::NullableNone(payload.as_ref().clone())),
                                Box::new(HirExpr::NullableSome(
                                    Box::new(HirExpr::NullishValue(held(), payload.as_ref().clone())),
                                    payload.as_ref().clone(),
                                )),
                                parameter.ty.clone(),
                            )
                        } else {
                            HirExpr::Var(raw.name.clone())
                        };
                        (HirExpr::NullishIsUndefined(held(), payload.as_ref().clone()), provided)
                    }
                    other => return Err(format!("defaulted constructor parameter needs an undefined-capable ABI type, got {other:?}")),
                };
                // a class used as an `any` value takes its parameters as `Json`: decode the provided one to the declared type
                lowerer.scope.insert(raw.name.clone(), raw.ty.clone());
                let provided = lowerer.coerce_to_declared(&parameter.ty, provided)?;
                HirExpr::Conditional(
                    Box::new(missing),
                    Box::new(default_value),
                    Box::new(provided),
                    parameter.ty.clone(),
                )
            } else {
                HirExpr::Var(raw.name.clone())
            };
            if matches!(binding_pattern, Pat::Ident(_)) {
                if default.is_some() || raw.name != parameter.name {
                    initializer_body.push(HirStmt::Let(
                        parameter.name.clone(),
                        parameter.ty.clone(),
                        value,
                    ));
                }
                lowerer.mark_array_parameter(&parameter.name, &parameter.ty);
                lowerer.mark_declared_nullable_parameter(&parameter.name, &parameter.ty);
                lowerer
                    .scope
                    .insert(parameter.name.clone(), parameter.ty.clone());
                lowerer
                    .bindings
                    .entry(parameter.name.clone())
                    .or_default()
                    .push(parameter.name.clone());
            } else {
                lowerer.lower_binding_pattern(
                    binding_pattern,
                    value,
                    &parameter.ty,
                    &mut initializer_body,
                )?;
            }
            lowerer.remember_source_parameter(&parameter.name, &pattern);
        }
    }

    let mut own_initializers = Vec::new();
    for member in &declaration.class.body {
        let ClassMember::ClassProp(property) = member else {
            continue;
        };
        if property.is_static {
            continue;
        }
        let field = class_property_name(&property.key)?;
        let HirType::Object(fields) = &instance_type else {
            unreachable!("native class layouts are fixed objects")
        };
        let expected = fields
            .iter()
            .find_map(|(name, ty)| (name == &field).then(|| ty.clone()))
            .ok_or_else(|| format!("class `{class_name}` has no field `{field}`"))?;
        let value = match property.value.as_deref() {
            Some(initializer) => {
                if let Some(source) = storage_source_type(property.span)
                    .filter(|source| has_dynamic_storage(property.span) && *source != expected)
                {
                    lowerer.validate_storage_source(initializer, &source)?;
                }
                let value = lowerer.lower_expr(initializer)?;
                Some(lowerer.coerce_to_declared(&expected, value)?)
            }
            None => match &expected {
                HirType::Optional(payload) => Some(HirExpr::OptionalNone(payload.as_ref().clone())),
                HirType::Nullish(payload) => {
                    Some(HirExpr::NullishUndefined(payload.as_ref().clone()))
                }
                _ => None,
            },
        };
        if let Some(value) = value {
            own_initializers.push(HirStmt::Expr(HirExpr::PropAssign(
                Box::new(HirExpr::Var(this_name.clone())),
                instance_type.clone(),
                field,
                Box::new(value),
            )));
        }
    }
    for (source, parameter) in source_params.iter().zip(&params) {
        let ParamOrTsParamProp::TsParamProp(property) = source else {
            continue;
        };
        let field = parameter_property_binding(property)?.id.sym.to_string();
        let HirType::Object(fields) = &instance_type else {
            unreachable!("native class layouts are fixed objects")
        };
        let expected = fields
            .iter()
            .find_map(|(name, ty)| (name == &field).then(|| ty.clone()))
            .ok_or_else(|| format!("class `{class_name}` has no field `{field}`"))?;
        let value = lowerer.coerce_to_declared(&expected, HirExpr::Var(parameter.name.clone()))?;
        own_initializers.push(HirStmt::Expr(HirExpr::PropAssign(
            Box::new(HirExpr::Var(this_name.clone())),
            instance_type.clone(),
            field,
            Box::new(value),
        )));
    }
    if declaration.class.super_class.is_some() {
        if let Some(constructor) = constructor {
            let block = constructor.body.as_ref().ok_or_else(|| {
                format!("class `{class_name}` constructor needs an implementation body")
            })?;
            let stmts = rewrite_constructor_returns(&class_name, &block.stmts)?;
            let mut called_super = false;
            for statement in &stmts {
                let is_super = matches!(statement, Stmt::Expr(expression) if matches!(expression.expr.as_ref(), Expr::Call(call) if matches!(call.callee, Callee::Super(_))));
                initializer_body.extend(lowerer.lower_stmt_seq(statement)?);
                if is_super {
                    if called_super {
                        return Err(format!(
                            "derived class `{class_name}` constructor calls super more than once"
                        ));
                    }
                    called_super = true;
                    initializer_body.append(&mut own_initializers);
                }
            }
            if !called_super {
                return Err(format!(
                    "derived class `{class_name}` constructor must call super(...)"
                ));
            }
        } else {
            let (base_initializer, _, base_name) = lowerer
                .super_initializer
                .clone()
                .expect("derived class has a base initializer");
            if base_name == "Array" && !signatures.contains_key(&base_initializer) {
                // `new Stack(a, b)`: the rest array of items is the wrapped array.
                let items = params.first().ok_or("implicit Array constructor is missing its items")?;
                let items_var = HirExpr::Var(items.name.clone());
                let mut base = items_var.clone();
                if let HirType::Array(element) = &items.ty {
                    if **element == HirType::F64 {
                        // `new Stack(3)` is an array of length 3 (holes), like `new Array(3)`.
                        let length = lowerer.lower_array_length_read(items_var.clone(), &items.ty)?;
                        let fresh = format!("{}_sized", items.name);
                        lowerer.scope.insert(fresh.clone(), items.ty.clone());
                        let sized = lowerer.wrap_call_argument_bindings(
                            HirExpr::Block(vec![
                                HirStmt::Expr(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_array_resize".into())),
                                    vec![
                                        HirExpr::Var(fresh.clone()),
                                        HirExpr::TypedIndex(
                                            Box::new(items_var.clone()),
                                            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                            HirType::F64,
                                        ),
                                    ],
                                )),
                                HirStmt::Return(Some(HirExpr::Var(fresh.clone()))),
                            ]),
                            &[(
                                fresh,
                                items.ty.clone(),
                                HirExpr::ArrayAlloc(
                                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                    HirType::F64,
                                ),
                            )],
                        )?;
                        base = HirExpr::Conditional(
                            Box::new(HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(length),
                                Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                            )),
                            Box::new(sized),
                            Box::new(items_var),
                            items.ty.clone(),
                        );
                    }
                }
                initializer_body.push(HirStmt::Expr(HirExpr::PropAssign(
                    Box::new(HirExpr::Var(this_name.clone())),
                    instance_type.clone(),
                    NATIVE_BASE_FIELD.to_string(),
                    Box::new(base),
                )));
                initializer_body.append(&mut own_initializers);
            } else if base_name == "RegExp" && !signatures.contains_key(&base_initializer) {
                let pattern = params.first().ok_or("implicit RegExp constructor is missing its pattern")?;
                let argument = swc_ecma_ast::ExprOrSpread {
                    spread: None,
                    expr: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                        pattern.name.as_str().into(),
                        swc_common::DUMMY_SP,
                    ))),
                };
                initializer_body.push(HirStmt::Expr(lowerer.lower_native_collection_super(&base_name, &[argument])?));
                initializer_body.append(&mut own_initializers);
            } else if matches!(base_name.as_str(), "Map" | "Set" | "Date")
                && !signatures.contains_key(&base_initializer)
            {
                let entries = params
                    .first()
                    .map(|parameter| match &parameter.ty {
                        HirType::Optional(payload) => Ok((parameter.name.clone(), payload.as_ref().clone())),
                        other => Err(format!("implicit native collection constructor argument has type {other:?}")),
                    })
                    .transpose()?;
                match entries {
                    None => initializer_body.push(HirStmt::Expr(
                        lowerer.lower_native_collection_super(&base_name, &[])?,
                    )),
                    Some((name, payload)) => {
                        // `new Sub()` builds an empty collection, `new Sub(entries)` fills it.
                        let empty = lowerer.lower_native_collection_super(&base_name, &[])?;
                        let bound = format!("{name}_entries");
                        lowerer.scope.insert(bound.clone(), payload.clone());
                        lowerer.bindings.entry(bound.clone()).or_default().push(bound.clone());
                        let argument = swc_ecma_ast::ExprOrSpread {
                            spread: None,
                            expr: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                                bound.as_str().into(),
                                swc_common::DUMMY_SP,
                            ))),
                        };
                        let filled = lowerer.lower_native_collection_super(&base_name, &[argument])?;
                        initializer_body.push(HirStmt::If(
                            HirExpr::OptionalIsNone(Box::new(HirExpr::Var(name.clone())), payload.clone()),
                            vec![HirStmt::Expr(empty)],
                            vec![
                                HirStmt::Let(
                                    bound,
                                    payload.clone(),
                                    HirExpr::OptionalValue(Box::new(HirExpr::Var(name)), payload),
                                ),
                                HirStmt::Expr(filled),
                            ],
                        ));
                    }
                }
                initializer_body.append(&mut own_initializers);
            } else if imported_class_key(&base_name).is_some() && !signatures.contains_key(&base_initializer) {
                // `class T extends Transform {}`: forward the rest arguments to the JS base.
                let key = imported_class_key(&base_name).expect("checked above");
                let rest = params.first().ok_or("implicit JS-base constructor is missing its rest parameter")?;
                let json = lowerer.wrap_native_value_as_json(
                    HirExpr::Var(rest.name.clone()),
                    HirType::Array(Box::new(HirType::Json)),
                )?;
                initializer_body.push(HirStmt::Expr(lowerer.js_base_construct_statement(&key, json)?));
                initializer_body.append(&mut own_initializers);
            } else if is_error_family_name(&base_name) {
                let message = params
                    .first()
                    .ok_or("implicit Error constructor is missing its message parameter")?;
                initializer_body.push(HirStmt::Expr(HirExpr::PropAssign(
                    Box::new(HirExpr::Var(this_name.clone())),
                    instance_type.clone(),
                    "message".to_string(),
                    Box::new(HirExpr::Var(message.name.clone())),
                )));
                // Same default as the explicit-`super(...)`-call path
                // (`lower/invocations/calls.rs`) -- a class with no
                // written constructor at all still needs its `name`
                // field initialized, or a later read (`.name`, or
                // `throw`ing it) reads uninitialized memory.
                initializer_body.push(HirStmt::Expr(HirExpr::PropAssign(
                    Box::new(HirExpr::Var(this_name.clone())),
                    instance_type.clone(),
                    "name".to_string(),
                    Box::new(HirExpr::Lit(HirLit::Str(base_name.clone()))),
                )));
                initializer_body.append(&mut own_initializers);
            } else {
                let signature = &signatures[&base_initializer];
                if signature.params.len() != params.len() + 1 {
                    return Err(format!(
                    "derived class `{class_name}` cannot forward its implicit constructor arguments to the base"
                ));
                }
                let mut args = vec![HirExpr::Var(this_name.clone())];
                args.extend(
                    params
                        .iter()
                        .map(|parameter| HirExpr::Var(parameter.name.clone())),
                );
                initializer_body.push(HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var(base_initializer)),
                    args,
                )));
                initializer_body.append(&mut own_initializers);
            }
        }
    } else {
        initializer_body.append(&mut own_initializers);
        if let Some(constructor) = constructor {
            let block = constructor.body.as_ref().ok_or_else(|| {
                format!("class `{class_name}` constructor needs an implementation body")
            })?;
            let stmts = rewrite_constructor_returns(&class_name, &block.stmts)?;
            initializer_body.extend(lowerer.lower_stmts(&stmts)?);
        }
    }
    initializer_body.push(HirStmt::Return(Some(HirExpr::Var(this_name.clone()))));

    let mut initialize_args = vec![HirExpr::Var(this_name.clone())];
    initialize_args.extend(
        abi_params
            .iter()
            .map(|parameter| HirExpr::Var(parameter.name.clone())),
    );
    let class_site = constructor.map_or(declaration.class.span, |constructor| constructor.span);
    record_fn_loc(&constructor_symbol, class_site);
    record_fn_loc(&initializer_symbol, class_site);
    let mut constructor_body = vec![HirStmt::Let(
        this_name.clone(),
        instance_type.clone(),
        HirExpr::ClassAlloc(instance_type.clone()),
    )];
    if has_js_base(&instance_type) {
        // `new.target` of the whole chain is this (most derived) class; see `module/js_base.rs`.
        constructor_body.push(HirStmt::Expr(HirExpr::PropAssign(
            Box::new(HirExpr::Var(this_name.clone())),
            instance_type.clone(),
            NEW_TARGET_FIELD.to_string(),
            // a capturing local class: this evaluation's own JS class (its token is the last hidden parameter)
            match abi_params
                .iter()
                .rev()
                .find(|parameter| {
                    parameter.name.starts_with("__thaw_tok_")
                        && matches!(parameter.ty, HirType::F64 | HirType::Json)
                })
            {
                Some(token) => Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var(crate::compiler_helpers::AOT_EVAL_CLASS_HANDLE.into())),
                    vec![
                        HirExpr::Lit(HirLit::Str(class_name.clone())),
                        if token.ty == HirType::Json {
                            HirExpr::JsonAsNumber(Box::new(HirExpr::Var(token.name.clone())))
                        } else {
                            HirExpr::Var(token.name.clone())
                        },
                    ],
                )),
                None => Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var(crate::compiler_helpers::AOT_CLASS_HANDLE.into())),
                    vec![HirExpr::Lit(HirLit::Str(class_name.clone()))],
                )),
            },
        )));
    }
    let initialize = HirExpr::Call(
        Box::new(HirExpr::Var(initializer_symbol.clone())),
        initialize_args,
    );
    // An evaluation's prototype is held only by its constructor value and by instances' records, and a record is
    // made by the first `any` view. View the finished instance once: otherwise a collection before the program's
    // first view drops the prototype, and `.constructor` with it. Not in the initializer `super()` shares.
    let links_evaluation = declaration.class.body.iter().any(|member| {
        matches!(member, ClassMember::Method(method) if matches!(&method.key, PropName::Ident(key)
            if key.sym.starts_with("__thaw_tokof_") && key.sym.ends_with("_read")))
    });
    if links_evaluation && !has_js_base(&instance_type) {
        let made = "__thaw_made".to_string();
        lowerer.scope.insert(made.clone(), instance_type.clone());
        let view = lowerer.coerce_to_declared(&HirType::Json, HirExpr::Var(made.clone()))?;
        constructor_body.push(HirStmt::Let(made.clone(), instance_type.clone(), initialize));
        constructor_body.push(HirStmt::Let("__thaw_view".to_string(), HirType::Json, view));
        constructor_body.push(HirStmt::Return(Some(HirExpr::Var(made))));
    } else {
        constructor_body.push(HirStmt::Return(Some(initialize)));
    }
    let constructor = HirFunction {
        name: constructor_symbol.clone(),
        params: abi_params.clone(),
        ret: instance_type.clone(),
        is_async: false,
        body: constructor_body,
    };
    let initializer = HirFunction {
        name: initializer_symbol.clone(),
        params: initializer_params,
        ret: instance_type.clone(),
        is_async: false,
        body: initializer_body,
    };
    let mut functions = vec![constructor, initializer];
    if has_js_base(&instance_type) {
        if class_name.contains("__thaw_local") {
            return Err(format!(
                "class `{class_name}` extends a JavaScript-realm class but is declared inside a function: a per-evaluation JS class is not supported yet; declare it at module level"
            ));
        }
        functions.push(lowerer.lower_aot_class_registration(
            &class_name,
            &instance_type,
            crate::compiler_helpers::aot_class_registration_symbol(&class_name),
        )?);
    }
    Ok(functions)
}

#[allow(clippy::too_many_arguments)]
fn lower_class_methods(
    declaration: &ClassDecl,
    signatures: &HashMap<Symbol, FnSignature>,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    enum_values: &EnumValues,
    enum_reverse_values: &EnumReverseValues,
    global_types: &HashMap<Symbol, HirType>,
    immutable_globals: &HashSet<Symbol>,
    tolerant: bool,
) -> Result<Vec<HirFunction>, String> {
    let class_name = declaration.ident.sym.to_string();
    let instance_type = interfaces[&class_name].clone();
    let mut functions = Vec::new();
    for member in &declaration.class.body {
        let ClassMember::Method(method) = member else {
            continue;
        };
        if !matches!(
            method.kind,
            MethodKind::Method | MethodKind::Getter | MethodKind::Setter
        ) {
            continue;
        }
        let method_name = class_property_name(&method.key)?;
        let symbol = match method.kind {
            MethodKind::Getter => class_getter_symbol(&class_name, &method_name, method.is_static),
            MethodKind::Setter => class_setter_symbol(&class_name, &method_name, method.is_static),
            MethodKind::Method if method.is_static => {
                class_static_method_symbol(&class_name, &method_name)
            }
            MethodKind::Method => class_method_symbol(&class_name, &method_name),
        };
        let signature = &signatures[&symbol];
        let declared_ret = deferred_generator_ret(&signature.ret, method.function.is_generator);
        if method.is_abstract {
            // Never called with its own class's identity: a base-typed receiver dispatches to an
            // override, but the dispatch chain still names this symbol as its default branch.
            if !method.is_static && matches!(method.kind, MethodKind::Method) {
                let mut params = vec![HirParam { name: "__thaw_this".into(), ty: instance_type.clone() }];
                params.extend(signature.params[1..].iter().enumerate().map(|(index, ty)| HirParam {
                    name: format!("__thaw_abstract_arg_{index}"),
                    ty: ty.clone(),
                }));
                functions.push(HirFunction {
                    name: symbol,
                    params,
                    ret: signature.ret.clone(),
                    is_async: signature.is_async,
                    body: vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                        "\u{1}TypeError\u{1}abstract method called".into(),
                    )))],
                });
            }
            continue;
        }
        let mut params = if method.is_static {
            Vec::new()
        } else {
            vec![HirParam {
                name: "__thaw_this".into(),
                ty: instance_type.clone(),
            }]
        };
        let receiver_offset = usize::from(!method.is_static);
        for (index, parameter) in method.function.params.iter().enumerate() {
            let mut parameter = lower_param(
                &parameter.pat,
                interfaces,
                generic_interfaces,
                false,
                &HashMap::new(),
            )?;
            parameter.ty = signature.params[index + receiver_offset].clone();
            params.push(parameter);
        }
        let body =
            method.function.body.as_ref().ok_or_else(|| {
                format!("class `{class_name}` method `{method_name}` needs a body")
            })?;
        let mut lowerer = FnLowerer::new(
            signatures,
            interfaces,
            generic_interfaces,
            enum_values,
            enum_reverse_values,
            declared_ret.clone(),
            None,
        );
        lowerer.async_return = method.function.is_async && !method.function.is_generator;
        seed_global_scope(&mut lowerer, global_types, immutable_globals);
        lowerer.remember_source_return(method.function.span);
        for (pattern, parameter) in method.function.params.iter().map(|parameter| &parameter.pat).zip(params.iter().skip(receiver_offset)) {
            lowerer.remember_source_parameter(&parameter.name, pattern);
            register_parameter_discriminants(&mut lowerer, &parameter.name, pattern, generic_interfaces);
        }
        lowerer.class_static_context = method.is_static;
        lowerer.class_context = Some(class_name.clone());
        if let Some(base) = &declaration.class.super_class {
            let Expr::Ident(base) = base.as_ref() else {
                unreachable!("class layout validation accepts identifier bases only")
            };
            lowerer.super_initializer = Some((
                class_initializer_symbol(base.sym.as_ref()),
                interfaces.get(base.sym.as_ref()).cloned().unwrap_or(HirType::Void),
                base.sym.to_string(),
            ));
        }
        for parameter in &params {
            lowerer.mark_array_parameter(&parameter.name, &parameter.ty);
            lowerer.mark_declared_nullable_parameter(&parameter.name, &parameter.ty);
        lowerer.mark_declared_nullable_parameter(&parameter.name, &parameter.ty);
            lowerer
                .scope
                .insert(parameter.name.clone(), parameter.ty.clone());
            lowerer
                .bindings
                .entry(parameter.name.clone())
                .or_default()
                .push(parameter.name.clone());
        }
        if !method.is_static {
            lowerer
                .bindings
                .entry("this".into())
                .or_default()
                .push("__thaw_this".into());
        }
        let mut lowered_body = Vec::new();
        let prologue = (|| {
            for (source, parameter) in method
                .function
                .params
                .iter()
                .zip(params.iter().skip(receiver_offset))
            {
                if !matches!(source.pat, Pat::Ident(_) | Pat::Rest(_)) {
                    lowerer.lower_binding_pattern(
                        &source.pat,
                        HirExpr::Var(parameter.name.clone()),
                        &parameter.ty,
                        &mut lowered_body,
                    )?;
                }
            }
            Ok::<_, String>(())
        })();
        if let Err(error) = prologue {
            if tolerant {
                continue;
            }
            return Err(error);
        }
        // This whole function is also called from the convergence loop's
        // own *trial* pass (`module/pipeline.rs`), where a sibling
        // method's return type may not have converged yet -- e.g. `stepA
        // (x) { return this.stepB(x); }` declared before `stepB` fails to
        // resolve `this.stepB`'s call while `stepB`'s own return type is
        // still `Dynamic`. `?` here used to propagate that immediately,
        // aborting this *entire* class's convergence for the whole
        // iteration -- including `stepB` itself, declared later in this
        // same loop and never even attempted, so it could never converge
        // either, deadlocking regardless of how many iterations the outer
        // loop allows. `tolerant` (set only by that trial call site) skips
        // just this one method instead, exactly like the sibling free-
        // function loop already tolerates one failing function without
        // aborting the others -- `stepB` gets its own chance this same
        // pass, and `stepA` converges on a later one once it has.
        if let Err(error) = lower_function_statements(
            &mut lowerer,
            &body.stmts,
            &declared_ret,
            method.function.is_generator,
            &mut lowered_body,
        ) {
            if tolerant {
                continue;
            }
            return Err(error);
        }
        let method_ret = if method.function.is_generator
            && hir_type_contains_dynamic(&signature.ret)
        {
            lowerer.ret_type.clone()
        } else if declared_ret == HirType::Dynamic {
            // Mirrors the identical free-function case (`declared_ret ==
            // HirType::Dynamic => lowerer.infer_return_type(&body)`,
            // above in this same file) -- an unannotated method's
            // signature now defers to `Dynamic` too (see `module/
            // pipeline.rs`'s matching fix), so this is where that
            // deferral finally gets resolved, from the body that was
            // just lowered.
            lowerer.infer_body_return_type(&lowered_body)?
        } else {
            signature.ret.clone()
        };
        record_fn_loc(&symbol, method.span);
        functions.push(HirFunction {
            name: symbol.clone(),
            params: params.clone(),
            ret: method_ret.clone(),
            is_async: signature.is_async,
            body: lowered_body,
        });
        // A method that returns its own class (`return this`) has no valid
        // *detached* form: the unbound variant binds `this` to undefined, so
        // the `return this` would be an `undefined` where the class is
        // expected. Skip that variant (real example: a fluent `add(...): this`).
        if method.kind == MethodKind::Method
            && signature.uses_this
            && signature.ret != instance_type
        {
            let unbound_symbol = unbound_class_method_symbol(&symbol);
            let unbound_signature = signatures.get(&unbound_symbol).unwrap_or(signature);
            let unbound_declared_ret =
                deferred_generator_ret(&unbound_signature.ret, method.function.is_generator);
            let unbound_params = params[receiver_offset..].to_vec();
            let mut unbound = FnLowerer::new(
                signatures,
                interfaces,
                generic_interfaces,
                enum_values,
                enum_reverse_values,
                unbound_declared_ret.clone(),
                None,
            );
            seed_global_scope(&mut unbound, global_types, immutable_globals);
            unbound.class_static_context = method.is_static;
            unbound.class_context = Some(class_name.clone());
            unbound.unbound_this_context = true;
            if let Some(base) = &declaration.class.super_class {
                let Expr::Ident(base) = base.as_ref() else {
                    unreachable!("class layout validation accepts identifier bases only")
                };
                unbound.super_initializer = Some((
                    class_initializer_symbol(base.sym.as_ref()),
                    interfaces.get(base.sym.as_ref()).cloned().unwrap_or(HirType::Void),
                    base.sym.to_string(),
                ));
            }
            for (source, parameter) in method.function.params.iter().zip(&unbound_params) {
                register_parameter_discriminants(&mut unbound, &parameter.name, &source.pat, generic_interfaces);
            }
            for parameter in &unbound_params {
                unbound
                    .scope
                    .insert(parameter.name.clone(), parameter.ty.clone());
                unbound
                    .bindings
                    .entry(parameter.name.clone())
                    .or_default()
                    .push(parameter.name.clone());
            }
            let mut unbound_body = Vec::new();
            let prologue = (|| {
                for (source, parameter) in
                    method.function.params.iter().zip(&unbound_params)
                {
                    if !matches!(source.pat, Pat::Ident(_) | Pat::Rest(_)) {
                        unbound.lower_binding_pattern(
                            &source.pat,
                            HirExpr::Var(parameter.name.clone()),
                            &parameter.ty,
                            &mut unbound_body,
                        )?;
                    }
                }
                Ok::<_, String>(())
            })();
            // The bound variant above already lowered this body; a failure
            // here only means the detached form is unsupported (e.g. bare
            // `this` as a value), which in JS throws when called: emit a
            // throwing stub instead of failing the whole class.
            let lowered = if prologue.is_ok() {
                lower_function_statements(
                    &mut unbound,
                    &body.stmts,
                    &unbound_declared_ret,
                    method.function.is_generator,
                    &mut unbound_body,
                )
                .and_then(|()| {
                    if unbound_declared_ret == HirType::Dynamic {
                        unbound.infer_body_return_type(&unbound_body)
                    } else {
                        Ok(unbound_declared_ret.clone())
                    }
                })
            } else {
                Err(String::new())
            };
            let unbound_ret = match lowered {
                Ok(ret) => ret,
                Err(_) => {
                    unbound_body = vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                        "TypeError: cannot call a detached method that reads `this`".into(),
                    )))];
                    if unbound_declared_ret == HirType::Dynamic {
                        method_ret.clone()
                    } else {
                        unbound_declared_ret.clone()
                    }
                }
            };
            // A generator whose yields read `this` infers nothing detached: take the bound type.
            let unbound_ret = if method.function.is_generator && hir_type_contains_dynamic(&unbound_ret)
            {
                method_ret.clone()
            } else {
                unbound_ret
            };
            record_fn_loc(&unbound_symbol, method.span);
            functions.push(HirFunction {
                name: unbound_symbol,
                params: unbound_params,
                ret: unbound_ret,
                is_async: unbound_signature.is_async,
                body: unbound_body,
            });
        }

    }
    Ok(functions)
}

#[allow(clippy::too_many_arguments)]
fn lower_fn_decl(
    fn_decl: &FnDecl,
    signatures: &HashMap<Symbol, FnSignature>,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    enum_values: &EnumValues,
    enum_reverse_values: &EnumReverseValues,
    global_types: &HashMap<Symbol, HirType>,
    immutable_globals: &HashSet<Symbol>,
    call_constraints: Option<&RefCell<Vec<CallConstraint>>>,
) -> Result<HirFunction, String> {
    let name = fn_decl.ident.sym.to_string();
    let func = &fn_decl.function;
    let type_substitution = function_type_substitution(func);

    let mut params = func
        .params
        .iter()
        .map(|param| {
            lower_param(
                &param.pat,
                interfaces,
                generic_interfaces,
                true,
                &type_substitution,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let this_type = func
        .this_param
        .as_ref()
        .map(|_| signatures[&name].params[0].clone());
    let inferred = &signatures[&name].params[usize::from(this_type.is_some())..];
    for (param, inferred) in params.iter_mut().zip(inferred) {
        param.ty = inferred.clone();
    }
    if let Some(this_type) = &this_type {
        params.insert(
            0,
            HirParam {
                name: "__thaw_this".into(),
                ty: this_type.clone(),
            },
        );
    }

    let declared_ret = deferred_generator_ret(&signatures[&name].ret, func.is_generator);

    let body_block = func
        .body
        .as_ref()
        .ok_or_else(|| format!("function `{name}` has no body (ambient/overload decl?)"))?;

    let mut lowerer = FnLowerer::new(
        signatures,
        interfaces,
        generic_interfaces,
        enum_values,
        enum_reverse_values,
        declared_ret.clone(),
        call_constraints,
    );
    lowerer.async_return = func.is_async && !func.is_generator;
    seed_global_scope(&mut lowerer, global_types, immutable_globals);
    if let Some(this_type) = this_type {
        if let HirType::NonArrowReceiver(receiver) = &this_type {
            lowerer.active_non_arrow_this = Some(("__thaw_this".into(), receiver.as_ref().clone()));
        }
        lowerer.scope.insert("__thaw_this".into(), this_type);
        lowerer
            .bindings
            .entry("this".into())
            .or_default()
            .push("__thaw_this".into());
    }
    let runtime_params = &params[usize::from(func.this_param.is_some())..];
    lowerer.remember_source_return(func.span);
    let promise_rejection_callback = name.ends_with(PROMISE_REJECTION_CALLBACK_SUFFIX);
    let patterns: Vec<_> = func
        .params
        .iter()
        .zip(runtime_params)
        .enumerate()
        .map(|(index, (source, param))| widened_parameter_pattern(&name, index, &param.ty, &source.pat))
        .collect();
    for (index, (pattern, param)) in patterns.iter().zip(runtime_params).enumerate() {
        lowerer.remember_source_parameter(&param.name, pattern);
        lowerer.mark_array_parameter(&param.name, &param.ty);
        lowerer.mark_declared_nullable_parameter(&param.name, &param.ty);
        lowerer.immutable_bindings.remove(&param.name);
        lowerer.scope.insert(param.name.clone(), param.ty.clone());
        lowerer
            .bindings
            .entry(param.name.clone())
            .or_default()
            .push(param.name.clone());
        if promise_rejection_callback && index == 0 {
            lowerer.promise_catch_bindings.insert(param.name.clone());
        }
        register_parameter_discriminants(&mut lowerer, &param.name, pattern, generic_interfaces);
    }
    let mut body = Vec::new();
    if promise_rejection_callback {
        if let Some(binding) = runtime_params.first() {
            body.extend(lowerer.snapshot_promise_rejection(&binding.name));
        }
    }
    for (pattern, param) in patterns.iter().zip(runtime_params) {
        if !matches!(pattern.as_ref(), Pat::Ident(_) | Pat::Rest(_)) {
            lowerer.lower_binding_pattern(
                pattern,
                HirExpr::Var(param.name.clone()),
                &param.ty,
                &mut body,
            )?;
        }
    }
    lower_function_statements(
        &mut lowerer,
        &body_block.stmts,
        &declared_ret,
        func.is_generator,
        &mut body,
    )?;
    lowerer.prepend_referenced_promise_snapshots(&params, &mut body);
    if func.is_generator && !func.is_async {
        if let Some(HirStmt::Return(Some(producer))) = body.last_mut() {
            let producer_expr = std::mem::replace(producer, HirExpr::Lit(HirLit::Undefined));
            *producer = mark_lambda(producer_expr, &name, &format!("{name}.next"), func.span);
        }
    }
    let ret = if func.is_generator && hir_type_contains_dynamic(&declared_ret) {
        lowerer.ret_type
    } else if declared_ret == HirType::Dynamic {
        lowerer.infer_body_return_type(&body)?
    } else {
        declared_ret
    };

    record_fn_loc(&name, func.span);
    Ok(HirFunction {
        name,
        params,
        ret,
        is_async: func.is_async && !func.is_generator,
        body,
    })
}

/// Records the discriminant tables of a parameter's annotated type so `switch`/`if` narrowing of a union-typed
/// parameter works, in plain functions and in class methods alike.
fn register_parameter_discriminants(
    lowerer: &mut FnLowerer<'_>,
    name: &str,
    pattern: &Pat,
    generic_interfaces: &GenericInterfaces,
) {
    let annotation = match pattern {
        Pat::Ident(binding) => binding.type_ann.as_ref(),
        Pat::Object(pattern) => pattern.type_ann.as_ref(),
        Pat::Array(pattern) => pattern.type_ann.as_ref(),
        _ => None,
    };
    let Some(annotation) = annotation else {
        return;
    };
    let name = name.to_string();
    lowerer.register_object_union_discriminants(&name, &annotation.type_ann);
    let element_discriminants = array_element_union_discriminants(&annotation.type_ann, generic_interfaces);
    if !element_discriminants.is_empty() {
        lowerer.array_element_discriminants.insert(name.clone(), element_discriminants);
    }
    let nested_discriminants = nested_array_union_discriminants(&annotation.type_ann, generic_interfaces);
    if !nested_discriminants.is_empty() {
        lowerer.nested_array_discriminants.insert(name.clone(), nested_discriminants);
    }
    let property_discriminants = object_array_property_discriminants(&annotation.type_ann, generic_interfaces);
    if !property_discriminants.is_empty() {
        lowerer.object_array_property_discriminants.insert(name.clone(), property_discriminants);
    }
    let function_property_discriminants =
        object_function_property_discriminants(&annotation.type_ann, generic_interfaces);
    if !function_property_discriminants.is_empty() {
        lowerer.object_function_property_discriminants.insert(name.clone(), function_property_discriminants);
    }
    let return_discriminants = function_return_discriminants(&annotation.type_ann, generic_interfaces);
    if !return_discriminants.is_empty() {
        lowerer.function_value_discriminants.insert(name.clone(), return_discriminants);
    }
    let return_array_discriminants = function_return_array_discriminants(&annotation.type_ann, generic_interfaces);
    if !return_array_discriminants.is_empty() {
        lowerer.function_value_array_discriminants.insert(name.clone(), return_array_discriminants);
    }
    let return_property_discriminants =
        function_return_object_array_property_discriminants(&annotation.type_ann, generic_interfaces);
    if !return_property_discriminants.is_empty() {
        lowerer
            .function_value_object_array_property_discriminants
            .insert(name.clone(), return_property_discriminants);
    }
    let return_function_property_discriminants =
        function_return_object_function_property_discriminants(&annotation.type_ann, generic_interfaces);
    if !return_function_property_discriminants.is_empty() {
        lowerer
            .function_value_object_function_property_discriminants
            .insert(name, return_function_property_discriminants);
    }
}

fn lower_function_statements(
    lowerer: &mut FnLowerer<'_>,
    statements: &[Stmt],
    declared_ret: &HirType,
    is_generator: bool,
    body: &mut Vec<HirStmt>,
) -> Result<(), String> {
    if is_generator {
        let HirType::Function(params, declared_generated) = declared_ret else {
            return Err("a generator whose parameter types cannot be inferred needs type annotations".into());
        };
        let (generated, async_generator) = match declared_generated.as_ref() {
            HirType::Array(_) => (declared_generated.as_ref().clone(), false),
            HirType::Promise(generated) if matches!(generated.as_ref(), HirType::Array(_)) => {
                (generated.as_ref().clone(), true)
            }
            _ => unreachable!("generator functions lazily return arrays"),
        };
        let HirType::Array(element) = &generated else {
            unreachable!("generator functions lazily return arrays");
        };
        debug_assert_eq!(params.len(), 6);
        let values = "__thaw_generator_values".to_string();
        let control = "__thaw_generator_control".to_string();
        let error = "__thaw_generator_error".to_string();
        let input = "__thaw_generator_input".to_string();
        let input_type = params[2].clone();
        let returns = "__thaw_generator_returns".to_string();
        let return_request = "__thaw_generator_return_request".to_string();
        let pending_return = "__thaw_generator_pending_return".to_string();
        let pending_control = "__thaw_generator_pending_control".to_string();
        let forced_return = "__thaw_generator_forced_return".to_string();
        let HirType::Array(return_type) = &params[3] else {
            unreachable!("generator completion channel is an array");
        };
        let return_type = return_type.as_ref().clone();
        lowerer.scope.insert(values.clone(), generated.clone());
        // A nested lambda (an `await` inside a `yield*` branch) captures the control word by scope lookup.
        lowerer.scope.insert(control.clone(), HirType::I64);
        lowerer.scope.insert(error.clone(), HirType::Str);
        lowerer.scope.insert(input.clone(), input_type.clone());
        lowerer.scope.insert(returns.clone(), params[3].clone());
        lowerer
            .scope
            .insert(return_request.clone(), params[4].clone());
        lowerer
            .scope
            .insert(pending_return.clone(), params[4].clone());
        lowerer
            .scope
            .insert(pending_control.clone(), HirType::Array(Box::new(HirType::Bool)));
        lowerer
            .scope
            .insert(forced_return.clone(), params[5].clone());
        lowerer.generator_yields = Some((
            values.clone(),
            element.as_ref().clone(),
            input.clone(),
            input_type.clone(),
            returns.clone(),
            return_type,
        ));
        body.push(HirStmt::Let(
            values.clone(),
            generated.clone(),
            HirExpr::ArrayLit(Vec::new()),
        ));
        body.push(HirStmt::Let(
            pending_return.clone(),
            params[4].clone(),
            HirExpr::ArrayLit(Vec::new()),
        ));
        body.push(HirStmt::Let(
            pending_control.clone(),
            HirType::Array(Box::new(HirType::Bool)),
            HirExpr::ArrayLit(Vec::new()),
        ));
        let lowered_generator_body = inline_generator_loops(lowerer.lower_stmts(statements)?, &values);
        if hir_type_contains_dynamic(declared_ret) {
            let (yielded, returned) =
                lowerer.infer_generator_types(&lowered_generator_body, &values, &returns)?;
            lowerer.ret_type = generator_function_type(
                async_generator,
                yielded,
                returned,
                input_type.clone(),
            );
        }
        let fresh = crate::fresh_cell_bindings(&lowered_generator_body);
        // A fresh cell outlives one `next()` only where the producer's capture slots do: an async
        // generator then needs the suspending form, whose producer is the closure itself.
        let generator_suspends = lowered_generator_body.iter().any(stmt_contains_await)
            || (async_generator && !fresh.is_empty());
        let preserves_return = lowerer
            .generator_finalizers
            .values()
            .any(|finalizer| generator_statements_emit_value(finalizer, &values));
        let mut generator_body = Vec::new();
        let state = "__thaw_generator_state".to_string();
        let mut close_generator = HirStmt::Expr(HirExpr::Assign(
            "__thaw_generator_initialized".into(),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
        ));
        // A thrown value keeps its identity: publish its provenance and throw
        // its display text, exactly as a source `throw` does.
        let error_throw = lowerer.lower_throw_value_statements(
            HirExpr::Var(error.clone()),
            HirType::Json,
        )?;
        if let Some((entry, locals, state_machine)) =
            lower_generator_state_machine(
                &lowered_generator_body,
                &lowerer.generator_finalizers,
                &values,
                &state,
                &control,
                &error_throw,
                "__thaw_generator_initialized",
                &returns,
                &return_request,
                preserves_return.then_some(pending_return.as_str()),
                &pending_control,
                generator_suspends,
                &forced_return,
                &fresh,
            )
        {
            close_generator = HirStmt::Expr(HirExpr::Assign(
                state.clone(), Box::new(HirExpr::Lit(HirLit::F64(-1.0))),
            ));
            lowerer.scope.insert(state.clone(), HirType::F64);
            lowerer
                .scope
                .insert("__thaw_generator_initialized".into(), HirType::Bool);
            // Locals hoisted out of nested loops left the scope with their blocks; the
            // producer closure must still capture them.
            for local in &locals {
                if let HirStmt::Let(name, ty, _) = local {
                    lowerer.scope.insert(name.clone(), ty.clone());
                }
            }
            body.extend(locals);
            body.push(HirStmt::Let(
                "__thaw_generator_initialized".into(),
                HirType::Bool,
                HirExpr::Lit(HirLit::Bool(false)),
            ));
            body.push(HirStmt::Let(
                state.clone(),
                HirType::F64,
                HirExpr::Lit(HirLit::F64(entry as f64)),
            ));
            // The state machine hoists loop-body locals into one cell each; tell codegen
            // which of them get a new one at every declaration.
            if !fresh.is_empty() {
                generator_body.push(HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_fresh_bindings".into())),
                    fresh
                        .into_iter()
                        .map(|name| HirExpr::Lit(HirLit::Str(name)))
                        .collect(),
                )));
            }
            generator_body.extend(state_machine);
        } else {
            let initialized = "__thaw_generator_initialized".to_string();
            lowerer.scope.insert(initialized.clone(), HirType::Bool);
            body.push(HirStmt::Let(
                initialized.clone(),
                HirType::Bool,
                HirExpr::Lit(HirLit::Bool(false)),
            ));
            generator_body.extend([
                generator_cancel_guard(
                    &control,
                    &values,
                    &initialized,
                    HirExpr::Lit(HirLit::Bool(true)),
                ),
                HirStmt::If(
                    HirExpr::Var(initialized.clone()),
                    vec![HirStmt::Return(Some(HirExpr::Var(values.clone())))],
                    Vec::new(),
                ),
                HirStmt::Expr(HirExpr::Assign(
                    initialized,
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                )),
            ]);
            generator_body.extend(lowered_generator_body);
            generator_body.push(HirStmt::Return(Some(HirExpr::Var(values.clone()))));
        }
        generator_body.push(HirStmt::Return(Some(HirExpr::Var(values))));
        if !async_generator {
            let running = "__thaw_generator_running".to_string();
            let reentry_error = "__thaw_generator_reentry_error".to_string();
            lowerer.scope.insert(running.clone(), HirType::Bool);
            lowerer.scope.insert(reentry_error.clone(), HirType::Str);
            body.push(HirStmt::Let(
                running.clone(),
                HirType::Bool,
                HirExpr::Lit(HirLit::Bool(false)),
            ));
            let clear_running = HirStmt::Expr(HirExpr::Assign(
                running.clone(),
                Box::new(HirExpr::Lit(HirLit::Bool(false))),
            ));
            generator_body = vec![
                HirStmt::If(
                    HirExpr::Var(running.clone()),
                    vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                        "TypeError: Generator is already running".into(),
                    )))],
                    Vec::new(),
                ),
                HirStmt::Expr(HirExpr::Assign(
                    running,
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                )),
                HirStmt::Try(
                    lowerer.inject_finally_before_exits(
                        generator_body,
                        std::slice::from_ref(&clear_running),
                        false,
                        1,
                    )?,
                    reentry_error.clone(),
                    vec![
                        clear_running.clone(),
                        close_generator.clone(),
                        HirStmt::Throw(HirExpr::Var(reentry_error.clone())),
                    ],
                    Some(reentry_error.clone()),
                ),
                clear_running,
            ];
        } else {
            let uncaught_error = "__thaw_generator_uncaught_error".to_string();
            lowerer.scope.insert(uncaught_error.clone(), HirType::Str);
            generator_body = vec![HirStmt::Try(
                generator_body,
                uncaught_error.clone(),
                vec![close_generator, HirStmt::Throw(HirExpr::Var(uncaught_error.clone()))],
                Some(uncaught_error),
            )];
            if generator_suspends {
                // Requests queue: a `next()` issued while an earlier request is
                // suspended in an `await` waits for its turn (ticket/serving).
                let next_ticket = "__thaw_async_generator_next_ticket".to_string();
                let serving = "__thaw_async_generator_serving".to_string();
                let ticket = "__thaw_async_generator_ticket".to_string();
                let queue_error = "__thaw_async_generator_queue_error".to_string();
                for name in [&next_ticket, &serving] {
                    lowerer.scope.insert(name.clone(), HirType::F64);
                    body.push(HirStmt::Let(name.clone(), HirType::F64, HirExpr::Lit(HirLit::F64(0.0))));
                }
                lowerer.scope.insert(ticket.clone(), HirType::F64);
                lowerer.scope.insert(queue_error.clone(), HirType::Str);
                let var = |name: &String| Box::new(HirExpr::Var(name.clone()));
                let plus_one = || HirExpr::BinOp(
                    BinOp::Add, var(&ticket), Box::new(HirExpr::Lit(HirLit::F64(1.0))));
                let advance = HirStmt::Expr(HirExpr::Assign(serving.clone(), Box::new(plus_one())));
                let turn = HirExpr::PromiseNew(
                    Box::new(HirExpr::Lambda(
                        Vec::new(),
                        vec![HirParam {
                            name: "__thaw_async_generator_turn_resolve".into(),
                            ty: HirType::Function(Vec::new(), Box::new(HirType::Void)),
                        }],
                        HirType::Void,
                        Box::new(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_async_generator_turn_resolve".into())),
                            Vec::new(),
                        )),
                    )),
                    HirType::Void,
                    false,
                    false,
                );
                generator_body = vec![
                    HirStmt::Let(ticket.clone(), HirType::F64, HirExpr::Var(next_ticket.clone())),
                    HirStmt::Expr(HirExpr::Assign(
                        next_ticket.clone(),
                        Box::new(plus_one()),
                    )),
                    HirStmt::While(
                        HirExpr::BinOp(BinOp::Lt, var(&serving), var(&ticket)),
                        vec![HirStmt::Expr(HirExpr::Await(Box::new(turn)))],
                    ),
                    // A fresh result array per request: an earlier request's
                    // consumer may not have drained the previous one yet.
                    HirStmt::Expr(HirExpr::Assign(
                        "__thaw_generator_values".to_string(),
                        Box::new(HirExpr::ArrayLit(Vec::new())),
                    )),
                    HirStmt::Try(
                        lowerer.inject_finally_before_exits(
                            generator_body,
                            std::slice::from_ref(&advance),
                            false,
                            1,
                        )?,
                        queue_error.clone(),
                        vec![advance.clone(), HirStmt::Throw(HirExpr::Var(queue_error.clone()))],
                        Some(queue_error.clone()),
                    ),
                    advance,
                ];
            }
        }
        let generator_body = HirExpr::Block(generator_body);
        let mut referenced = BTreeSet::new();
        collect_referenced_bindings(&generator_body, &mut referenced);
        let captures: Vec<HirParam> = referenced
            .into_iter()
            .filter(|name| name != &control)
            .filter(|name| name != &error)
            .filter(|name| name != &input)
            .filter(|name| name != &returns)
            .filter(|name| name != &return_request)
            .filter(|name| name != &forced_return)
            .filter_map(|name| {
                lowerer
                    .scope
                    .get(&name)
                    .cloned()
                    .map(|ty| HirParam { name, ty })
            })
            .collect();
        let producer_params = vec![
                HirParam {
                    name: control,
                    ty: HirType::I64,
                },
                HirParam {
                    name: error,
                    ty: HirType::Str,
                },
                HirParam {
                    name: input,
                    ty: input_type,
                },
                HirParam {
                    name: returns,
                    ty: params[3].clone(),
                },
                HirParam {
                    name: return_request,
                    ty: params[4].clone(),
                },
                HirParam {
                    name: forced_return,
                    ty: params[5].clone(),
                },
            ];
        let (producer_return, generator_body) = if async_generator && generator_suspends {
            (
                HirType::Promise(Box::new(generated.clone())),
                generator_body,
            )
        } else if async_generator {
            let mut inner_captures = captures.clone();
            inner_captures.extend(producer_params.clone());
            let inner = HirExpr::Lambda(
                inner_captures.clone(),
                Vec::new(),
                generated.clone(),
                Box::new(generator_body),
            );
            let resolve = "__thaw_async_generator_resolve".to_string();
            let executor = HirExpr::Lambda(
                inner_captures,
                vec![HirParam {
                    name: resolve.clone(),
                    ty: HirType::Function(
                        vec![generated.clone()],
                        Box::new(HirType::Void),
                    ),
                }],
                HirType::Void,
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var(resolve)),
                    vec![HirExpr::Call(Box::new(inner), Vec::new())],
                )),
            );
            (
                HirType::Promise(Box::new(generated.clone())),
                HirExpr::PromiseNew(Box::new(executor), generated.clone(), false, false),
            )
        } else {
            (generated.clone(), generator_body)
        };
        body.push(HirStmt::Return(Some(HirExpr::Lambda(
            captures,
            producer_params,
            producer_return,
            Box::new(generator_body),
        ))));
    } else {
        body.extend(lowerer.lower_stmts(statements)?);
    }
    Ok(())
}

/// A non-generator function returning an unannotated generator carries a
/// signature return type that still holds `Dynamic` until the generator's
/// own signature converges; treat it as an unresolved return so it is
/// re-inferred instead of coercing the converged value to the stale type.
fn deferred_generator_ret(ret: &HirType, is_generator: bool) -> HirType {
    if !is_generator && is_generator_producer_type(ret) && hir_type_contains_dynamic(ret) {
        HirType::Dynamic
    } else {
        ret.clone()
    }
}

fn generator_cancel_guard(
    control: &str,
    values: &str,
    completion: &str,
    completed: HirExpr,
) -> HirStmt {
    let mut body = vec![HirStmt::Expr(HirExpr::Assign(
        values.into(),
        Box::new(HirExpr::ArrayLit(Vec::new())),
    ))];
    body.push(HirStmt::Expr(HirExpr::Assign(
        completion.into(),
        Box::new(completed),
    )));
    body.push(HirStmt::Return(Some(HirExpr::Var(values.into()))));
    HirStmt::If(
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Var(control.into())),
            Box::new(HirExpr::Lit(HirLit::I64(1))),
        ),
        body,
        Vec::new(),
    )
}

fn seed_global_scope(
    lowerer: &mut FnLowerer<'_>,
    global_types: &HashMap<Symbol, HirType>,
    immutable_globals: &HashSet<Symbol>,
) {
    for (name, ty) in global_types {
        lowerer.scope.insert(name.clone(), ty.clone());
        lowerer
            .bindings
            .entry(name.clone())
            .or_default()
            .push(name.clone());
    }
    lowerer
        .immutable_bindings
        .extend(immutable_globals.iter().cloned());
}

/// Whether a generator body reads a `yield` result (`const x = yield 1`,
/// `x = yield`, ...) rather than only emitting values; only then does the
/// resume value need a real (dynamic) channel instead of `undefined`.
fn generator_reads_resume_value(body: Option<&[Stmt]>) -> bool {
    struct Finder(bool);
    impl Visit for Finder {
        fn visit_expr_stmt(&mut self, statement: &swc_ecma_ast::ExprStmt) {
            match statement.expr.as_ref() {
                Expr::Yield(yielded) => yielded.arg.visit_with(self),
                other => other.visit_with(self),
            }
        }
        fn visit_yield_expr(&mut self, yielded: &swc_ecma_ast::YieldExpr) {
            // `yield*` forwards the resume value to its delegate; only a plain
            // `yield` can observe it.
            if yielded.delegate {
                yielded.arg.visit_with(self);
            } else {
                self.0 = true;
            }
        }
        fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}
        fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}
        fn visit_class(&mut self, _: &swc_ecma_ast::Class) {}
    }
    let mut finder = Finder(false);
    for statement in body.unwrap_or_default() {
        statement.visit_with(&mut finder);
    }
    finder.0
}

fn lower_generator_return_type(
    is_async: bool,
    return_type: &Option<Box<swc_ecma_ast::TsTypeAnn>>,
    fn_name: &str,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    type_substitution: &HashMap<Symbol, HirType>,
    body: Option<&[Stmt]>,
) -> Result<HirType, String> {
    let default_input = if generator_reads_resume_value(body) {
        HirType::Json
    } else {
        HirType::Undefined
    };
    let Some(annotation) = return_type else {
        return Ok(generator_function_type(
            is_async,
            HirType::Dynamic,
            HirType::Dynamic,
            default_input,
        ));
    };
    let TsType::TsTypeRef(reference) = annotation.type_ann.as_ref() else {
        return Err(format!(
            "generator function `{fn_name}` must return `Generator<T>`"
        ));
    };
    let TsEntityName::Ident(name) = &reference.type_name else {
        return Err(format!(
            "generator function `{fn_name}` must return `Generator<T>`"
        ));
    };
    let valid_name = if is_async {
        matches!(name.sym.as_ref(), "AsyncGenerator" | "AsyncIterableIterator")
    } else {
        matches!(name.sym.as_ref(), "Generator" | "IterableIterator")
    };
    if !valid_name {
        return Err(format!(
            "generator function `{fn_name}` must return `{}<T>`",
            if is_async { "AsyncGenerator" } else { "Generator" }
        ));
    }
    let yielded = reference
        .type_params
        .as_ref()
        .and_then(|parameters| parameters.params.first())
        .ok_or_else(|| format!("generator function `{fn_name}` needs a yield type"))?;
    let input = reference
        .type_params
        .as_ref()
        .and_then(|parameters| parameters.params.get(2))
        .map(|input| {
            resolve_ts_type_with_substitution(
                input,
                type_substitution,
                interfaces,
                generic_interfaces,
                &mut Vec::new(),
            )
        })
        .transpose()?
        .unwrap_or(default_input);
    let yielded = resolve_ts_type_with_substitution(
        yielded,
        type_substitution,
        interfaces,
        generic_interfaces,
        &mut Vec::new(),
    )?;
    let returned = match reference
        .type_params
        .as_ref()
        .and_then(|parameters| parameters.params.get(1))
    {
        Some(returned) => {
            let returned = resolve_ts_type_with_substitution(
                returned,
                type_substitution,
                interfaces,
                generic_interfaces,
                &mut Vec::new(),
            )?;
            if returned == HirType::Void {
                HirType::Undefined
            } else {
                returned
            }
        }
        None => yielded.clone(),
    };
    Ok(generator_function_type(is_async, yielded, returned, input))
}

fn generator_function_type(
    is_async: bool,
    yielded: HirType,
    returned: HirType,
    input: HirType,
) -> HirType {
    let generated = HirType::Array(Box::new(yielded.clone()));
    HirType::Function(
        vec![
            HirType::I64,
            HirType::Json,
            input,
            HirType::Array(Box::new(returned.clone())),
            HirType::Array(Box::new(returned.clone())),
            HirType::Array(Box::new(returned)),
        ],
        Box::new(if is_async {
            HirType::Promise(Box::new(generated))
        } else {
            generated
        }),
    )
}

/// Computes a function's *unwrapped* return type: `async function`s must be
/// declared as returning `Promise<T>`, and this returns `T` -- V1
/// async/await erases `Promise` entirely at lowering time (see
/// docs/design/async-await.md). Non-async functions are unaffected.
fn lower_fn_return_type(
    is_async: bool,
    return_type: &Option<Box<swc_ecma_ast::TsTypeAnn>>,
    fn_name: &str,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    type_substitution: &HashMap<Symbol, HirType>,
    // The enclosing class's instance type, for a `: this` return. `None`
    // for a free function / closure, where `this` has no meaning.
    this_type: Option<&HirType>,
) -> Result<HirType, String> {
    // `never` has no runtime representation: a correctly implemented
    // function cannot return a value at all, so it uses the existing void
    // ABI. Call-site lowering separately preserves its control-flow meaning.
    if matches!(
        return_type.as_deref().map(|annotation| annotation.type_ann.as_ref()),
        Some(TsType::TsKeywordType(keyword))
            if keyword.kind == swc_ecma_ast::TsKeywordTypeKind::TsNeverKeyword
    ) {
        return Ok(HirType::Void);
    }
    let declared = match return_type {
        // A bare `: this` resolves to the enclosing class's own instance
        // type (real example: a fluent `add(...): this { ...; return this; }`).
        Some(ann) if matches!(ann.type_ann.as_ref(), TsType::TsThisType(_)) => this_type
            .cloned()
            .ok_or_else(|| format!("`this` return type is only valid in a class method (`{fn_name}`)"))?,
        Some(ann) => resolve_ts_type_with_substitution(
            &ann.type_ann,
            type_substitution,
            interfaces,
            generic_interfaces,
            &mut Vec::new(),
        )?,
        None => HirType::Void,
    };
    if !is_async {
        return Ok(declared);
    }
    match declared {
        HirType::Promise(inner) => Ok(*inner),
        other => Err(format!(
            "async function `{fn_name}` must be declared as returning `Promise<T>`, found {other:?}"
        )),
    }
}

fn lower_param(
    pat: &Pat,
    interfaces: &HashMap<Symbol, HirType>,
    generic_interfaces: &GenericInterfaces,
    allow_inference: bool,
    type_substitution: &HashMap<Symbol, HirType>,
) -> Result<HirParam, String> {
    if let Pat::Assign(assignment) = pat {
        return lower_param(
            &assignment.left,
            interfaces,
            generic_interfaces,
            allow_inference,
            type_substitution,
        );
    }
    if let Pat::Rest(rest) = pat {
        let mut argument = rest.arg.as_ref().clone();
        match &mut argument {
            Pat::Ident(binding) => binding.type_ann = rest.type_ann.clone(),
            Pat::Array(pattern) => pattern.type_ann = rest.type_ann.clone(),
            Pat::Object(pattern) => pattern.type_ann = rest.type_ann.clone(),
            _ => {}
        }
        let mut parameter = lower_param(
            &argument,
            interfaces,
            generic_interfaces,
            allow_inference,
            type_substitution,
        )?;
        if let Some(source) = storage_source_type(argument.span()) { remember_storage_source(storage_key(rest.span), &source); }
        if allow_inference && has_dynamic_storage(rest.span) {
            parameter.ty = HirType::Array(Box::new(HirType::Json));
        }
        // A rest parameter is always a packed array: the widening of the inner binding's storage slot must not
        // turn it into `Json` (a callback registered for the engine would then get the first argument unpacked).
        if !matches!(parameter.ty, HirType::Array(_)) {
            parameter.ty = HirType::Array(Box::new(HirType::Json));
        }
        return Ok(parameter);
    }
    let (name, type_ann, optional) = match pat {
        Pat::Ident(binding) => (
            binding.id.sym.to_string(),
            binding.type_ann.as_ref(),
            binding.id.optional,
        ),
        Pat::Object(pattern) => (
            format!("__thaw_param_{}", pattern.span.lo.0),
            pattern.type_ann.as_ref(),
            false,
        ),
        Pat::Array(pattern) => (
            format!("__thaw_param_{}", pattern.span.lo.0),
            pattern.type_ann.as_ref(),
            false,
        ),
        _ => return Err("unsupported function parameter pattern".into()),
    };
    let mut ty = match type_ann {
        Some(ann)
            if allow_inference
                && matches!(
                    ann.type_ann.as_ref(),
                    TsType::TsKeywordType(keyword)
                        if keyword.kind == TsKeywordTypeKind::TsAnyKeyword
                ) =>
        {
            // `Json`, not `Dynamic`: `Dynamic` made the parameter a
            // non-coercing placeholder, so a compiled closure passed in
            // stayed a raw native function pointer and calling it failed
            // ("call to unknown function `cb`", real trigger: `function
            // callIt(cb: any) { cb(41); }`). `Json` is also what a plain
            // `any` annotation lowers to everywhere else
            // (`resolve_ts_type`'s own keyword arm), and it can hold either
            // a native value or -- via `coerce_to_declared`'s
            // `Function`-into-`Json` branch -- a `registerNativeCallback`
            // handle, so `cb(41)` resolves through the dynamic-call path.
            // Deliberately *not* `JsValue`: that would reject an ordinary
            // native argument (`id(42)` for `function id(x: any)`), which
            // must keep working.
            HirType::Json
        }
        Some(ann) => resolve_ts_type_with_substitution(
            &ann.type_ann,
            type_substitution,
            interfaces,
            generic_interfaces,
            &mut Vec::new(),
        )?,
        None if allow_inference => HirType::Dynamic,
        // No annotation and no call-site inference: the parameter is `any`.
        None if crate::lower::implicit_any() => HirType::Json,
        None => {
            return Err(format!(
            "parameter `{name}` needs an explicit type annotation (no type inference for params)"
        ))
        }
    };
    // `any` already holds `undefined`; an `Optional(Json)` made `fn?: any` uncallable (`fn(...)`, `Reflect.apply(fn, ..)`).
    if optional && !matches!(ty, HirType::Json | HirType::Dynamic | HirType::JsValue | HirType::Undefined) {
        ty = optional_parameter_type(ty);
    }
    let ty = if allow_inference { storage_parameter_type(pat, ty) } else { ty };
    Ok(HirParam { name, ty })
}
