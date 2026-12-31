#[derive(Clone, Copy, PartialEq, Eq)]
enum PromiseResolveKind {
    Value,
    Adopt,
    Mixed,
}

fn promise_resolved_argument(parameter: &HirType) -> (HirType, PromiseResolveKind) {
    if let HirType::Optional(inner) = parameter {
        if matches!(inner.as_ref(), HirType::Promise(value)
            if matches!(value.as_ref(), HirType::Void | HirType::Undefined)) {
            let HirType::Promise(value) = inner.as_ref() else { unreachable!() };
            return (value.as_ref().clone(), PromiseResolveKind::Mixed);
        }
    }
    if let HirType::Nullable(inner) = parameter {
        if matches!(inner.as_ref(), HirType::Promise(value)
            if value.as_ref() == &HirType::Null) {
            return (HirType::Null, PromiseResolveKind::Mixed);
        }
    }
    if let HirType::Union(parts) = parameter {
        if let [value, HirType::Promise(promised)] = parts.as_slice() {
            if value == promised.as_ref() {
                return (value.clone(), PromiseResolveKind::Mixed);
            }
        }
    }
    if let HirType::Promise(value) = parameter {
        return (value.as_ref().clone(), PromiseResolveKind::Adopt);
    }
    (parameter.clone(), PromiseResolveKind::Value)
}

fn promise_resolver_parameter(callback: &HirType) -> Result<(HirType, PromiseResolveKind), String> {
    let (params, ret) = match callback {
        HirType::Function(params, ret) => (params, ret),
        HirType::CallableFunction(params, _, None, ret) => (params, ret),
        _ => return Err("Promise resolve callback is not a function".into()),
    };
    if ret.as_ref() != &HirType::Void {
        return Err("Promise resolve callback must return void".into());
    }
    match params.as_slice() {
        [] => Ok((HirType::Void, PromiseResolveKind::Value)),
        [parameter] => Ok(promise_resolved_argument(parameter)),
        _ => Err("Promise resolve callback must take at most one value".into()),
    }
}

fn promise_mixed_resolver_type(resolved: &HirType, omittable: bool) -> HirType {
    let parameter = if matches!(resolved, HirType::Void | HirType::Undefined) {
        HirType::Optional(Box::new(HirType::Promise(Box::new(resolved.clone()))))
    } else if resolved == &HirType::Null {
        HirType::Nullable(Box::new(HirType::Promise(Box::new(HirType::Null))))
    } else {
        HirType::Union(vec![
            resolved.clone(), HirType::Promise(Box::new(resolved.clone())),
        ])
    };
    if omittable {
        HirType::CallableFunction(
            vec![parameter],
            HirOptionalMask::from_bools(&[true]),
            None,
            Box::new(HirType::Void),
        )
    } else {
        HirType::Function(vec![parameter], Box::new(HirType::Void))
    }
}

impl<'a> FnLowerer<'a> {
    fn promise_output_join(left: &HirType, right: &HirType) -> Option<HirType> {
        if left == right {
            Some(left.clone())
        } else if left == &HirType::Json
            || right == &HirType::Json
            // `p.catch(() => {})` resolves to `T | undefined`, which Json represents.
            || left == &HirType::Void
            || right == &HirType::Void
        {
            Some(HirType::Json)
        } else {
            None
        }
    }

    fn adapt_promise_callback_output(
        &mut self,
        callback: HirExpr,
        parameters: &[HirType],
        output: &HirType,
    ) -> Result<HirExpr, String> {
        let HirType::Function(_, original_return) = self.infer_expr_type(&callback)? else {
            return Err("Promise callback adapter requires a fixed function".into());
        };
        let original_return = original_return.as_ref().clone();
        let resolved_return = match &original_return {
            HirType::Promise(inner) => inner.as_ref().clone(),
            other => other.clone(),
        };
        if resolved_return == *output {
            return Ok(callback);
        }
        if output != &HirType::Json {
            return Err(format!(
                "cannot adapt Promise callback result {resolved_return:?} to {output:?}"
            ));
        }

        let callback_name = format!("__thaw_promise_result_callback_{}", self.next_binding);
        self.next_binding += 1;
        let argument_names = (0..parameters.len())
            .map(|index| format!("__thaw_promise_result_arg_{index}_{}", self.next_binding))
            .collect::<Vec<_>>();
        let callback_args = argument_names
            .iter()
            .map(|name| HirExpr::Var(name.clone()))
            .collect::<Vec<_>>();
        let callback_type = self.infer_expr_type(&callback)?;
        let callback_params = argument_names
            .iter()
            .zip(parameters)
            .map(|(name, ty)| HirParam {
                name: name.clone(),
                ty: ty.clone(),
            })
            .collect::<Vec<_>>();

        let saved_scope = self.scope.clone();
        self.scope
            .insert(callback_name.clone(), callback_type.clone());
        for parameter in &callback_params {
            self.scope
                .insert(parameter.name.clone(), parameter.ty.clone());
        }
        let adapted = (|| -> Result<HirExpr, String> {
            let invoked = HirExpr::Call(
                Box::new(HirExpr::Var(callback_name.clone())),
                callback_args,
            );
            if matches!(&original_return, HirType::Promise(_)) {
                self.coerce_to_declared(
                    &HirType::Promise(Box::new(output.clone())),
                    invoked,
                )
            } else if resolved_return == HirType::Void {
                let value = self.coerce_to_declared(output, HirExpr::Lit(HirLit::Undefined))?;
                Ok(HirExpr::Block(vec![
                    HirStmt::Expr(invoked),
                    HirStmt::Return(Some(value)),
                ]))
            } else {
                self.coerce_to_declared(output, invoked)
            }
        })();
        self.scope = saved_scope;
        let adapted = adapted?;
        let return_type = match original_return {
            HirType::Promise(_) => HirType::Promise(Box::new(output.clone())),
            _ => output.clone(),
        };
        let adapted = HirExpr::Lambda(
            vec![HirParam {
                name: callback_name.clone(),
                ty: callback_type.clone(),
            }],
            callback_params,
            return_type,
            Box::new(HirExpr::Block(vec![HirStmt::Return(Some(adapted))])),
        );
        self.wrap_call_argument_bindings(
            adapted,
            &[(callback_name, callback_type, callback)],
        )
    }

    fn identity_promise_callback(&mut self, input: &HirType, output: &HirType) -> Result<HirExpr, String> {
        let params = if input == &HirType::Void {
            Vec::new()
        } else {
            vec![input.clone()]
        };
        let names = params
            .iter()
            .enumerate()
            .map(|(index, _)| format!("__thaw_promise_identity_{index}_{}", self.next_binding))
            .collect::<Vec<_>>();
        let hir_params = names
            .iter()
            .zip(&params)
            .map(|(name, ty)| HirParam {
                name: name.clone(),
                ty: ty.clone(),
            })
            .collect::<Vec<_>>();
        let saved_scope = self.scope.clone();
        for parameter in &hir_params {
            self.scope
                .insert(parameter.name.clone(), parameter.ty.clone());
        }
        let value = if input == &HirType::Void {
            self.coerce_to_declared(output, HirExpr::Lit(HirLit::Undefined))
        } else {
            self.coerce_to_declared(output, HirExpr::Var(names[0].clone()))
        };
        self.scope = saved_scope;
        let value = value?;
        Ok(HirExpr::Lambda(
            Vec::new(),
            hir_params,
            output.clone(),
            Box::new(HirExpr::Block(vec![HirStmt::Return(Some(value))])),
        ))
    }

    fn promise_rejection_snapshot_name(binding: &str, field: &str) -> String {
        format!("@@thaw_promise_rejection:{binding}:{field}")
    }

    fn snapshot_promise_rejection(&mut self, binding: &str) -> Vec<HirStmt> {
        let fields = [
            ("original", HirType::Str, None),
            ("native_text", HirType::Str, Some("__thaw_pending_exception_native_text")),
            ("aggregate", HirType::Object(Vec::new()), Some("__thaw_pending_exception_aggregate")),
            ("tag", HirType::I64, Some("__thaw_pending_exception_tag")),
            ("f64", HirType::F64, Some("__thaw_pending_exception_f64")),
            ("i64", HirType::BigInt, Some("__thaw_pending_exception_i64")),
            ("bool", HirType::Bool, Some("__thaw_pending_exception_bool")),
            ("object", HirType::Object(Vec::new()), Some("__thaw_pending_exception_object")),
            ("native", HirType::NativeException, Some("__thaw_pending_exception_native")),
        ];
        fields.into_iter().map(|(field, ty, getter)| {
            let name = Self::promise_rejection_snapshot_name(binding, field);
            self.scope.insert(name.clone(), ty.clone());
            let value = if field == "tag" {
                let active = HirExpr::Call(
                    Box::new(HirExpr::Var("@@thaw_is_active_rejection_text".into())),
                    vec![HirExpr::Var(binding.to_string())],
                );
                let tag = HirExpr::Call(
                    Box::new(HirExpr::Var(getter.expect("tag has a pending getter").to_string())),
                    Vec::new(),
                );
                HirExpr::Conditional(
                    Box::new(active),
                    Box::new(tag),
                    Box::new(HirExpr::Lit(HirLit::I64(4))),
                    HirType::I64,
                )
            } else if let Some(getter) = getter {
                HirExpr::Call(Box::new(HirExpr::Var(getter.to_string())), Vec::new())
            } else {
                HirExpr::Var(binding.to_string())
            };
            HirStmt::Let(name, ty, value)
        }).collect()
    }

    fn prepend_referenced_promise_snapshots(
        &mut self,
        params: &[HirParam],
        body: &mut Vec<HirStmt>,
    ) {
        let mut referenced = BTreeSet::new();
        collect_referenced_bindings(&HirExpr::Block(body.clone()), &mut referenced);
        let mut prefix = self.required_promise_snapshot_prefix(params, body, &referenced);
        prefix.append(body);
        *body = prefix;
    }

    fn prepend_referenced_promise_snapshots_expr(
        &mut self,
        params: &[HirParam],
        body: &mut HirExpr,
    ) {
        let mut referenced = BTreeSet::new();
        collect_referenced_bindings(body, &mut referenced);
        let existing = match body {
            HirExpr::Block(statements) => statements.clone(),
            _ => Vec::new(),
        };
        let prefix = self.required_promise_snapshot_prefix(params, &existing, &referenced);
        if prefix.is_empty() {
            return;
        }
        match body {
            HirExpr::Block(statements) => {
                let mut all = prefix;
                all.append(statements);
                *statements = all;
            }
            other => {
                let expression = std::mem::replace(other, HirExpr::Lit(HirLit::Undefined));
                let mut statements = prefix;
                statements.push(HirStmt::Return(Some(expression)));
                *other = HirExpr::Block(statements);
            }
        }
    }

    fn required_promise_snapshot_prefix(
        &mut self,
        params: &[HirParam],
        body: &[HirStmt],
        referenced: &BTreeSet<Symbol>,
    ) -> Vec<HirStmt> {
        let mut prefix = Vec::new();
        for param in params.iter().filter(|param| param.ty == HirType::Str) {
            let has_snapshot_reference = ["original", "object", "native", "tag", "f64", "i64", "bool"]
                .iter()
                .any(|field| referenced.contains(&Self::promise_rejection_snapshot_name(&param.name, field)));
            if !has_snapshot_reference {
                continue;
            }
            let original = Self::promise_rejection_snapshot_name(&param.name, "original");
            if body.iter().any(|statement| matches!(statement, HirStmt::Let(name, _, _) if name == &original)) {
                continue;
            }
            prefix.extend(self.snapshot_promise_rejection(&param.name));
        }
        prefix
    }

    fn promise_rejection_carrier(&mut self, binding: &str) -> HirExpr {
        let fields = [
            ("original", HirType::Str),
            ("object", HirType::Object(Vec::new())),
            ("native", HirType::NativeException),
            ("tag", HirType::I64),
            ("f64", HirType::F64),
            ("i64", HirType::BigInt),
            ("bool", HirType::Bool),
        ];
        HirExpr::Call(
            Box::new(HirExpr::Var("@@thaw_caught_exception_from_tuple".into())),
            fields
                .into_iter()
                .map(|(field, ty)| {
                    let name = Self::promise_rejection_snapshot_name(binding, field);
                    self.scope.entry(name.clone()).or_insert(ty);
                    HirExpr::Var(name)
                })
                .collect(),
        )
    }
    fn lower_promise_rejection_callback(
        &mut self,
        expr: &Expr,
        expected_return: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        let parameter = match expr {
            Expr::Arrow(arrow) => arrow.params.first(),
            Expr::Fn(function) => function.function.params.first().map(|param| &param.pat),
            _ => None,
        }
        .and_then(|param| match param {
            Pat::Ident(binding) => Some(binding.id.sym.to_string()),
            _ => None,
        });
        let saved = std::mem::replace(&mut self.promise_catch_parameter, parameter);
        let result = self.lower_promise_callback(expr, &[HirType::Str], expected_return);
        self.promise_catch_parameter = saved;
        result
    }

    /// A callback that native iteration (array, Map, Set methods) calls with `Json` elements.
    fn lower_native_iteration_callback(
        &mut self,
        expr: &Expr,
        parameter_types: &[HirType],
        expected_return: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        self.native_iteration_callback = true;
        let result = self.lower_promise_callback(expr, parameter_types, expected_return);
        self.native_iteration_callback = false;
        result
    }

    /// A JavaScript-realm `=> void` slot still hands the result to whoever calls the stored function
    /// (`emitter.rawListeners(name)[0]()`), so a callback returning data keeps its own return type.
    fn lower_listener_keeping_result(
        &mut self,
        expr: &Expr,
        parameter_types: &[HirType],
        slot: Option<&mut HirType>,
    ) -> Option<HirExpr> {
        let slot = slot?;
        let value = self.lower_promise_callback(expr, parameter_types, None).ok()?;
        let HirType::Function(_, result) = self.infer_expr_type(&value).ok()? else {
            return None;
        };
        if !matches!(
            *result,
            HirType::F64 | HirType::Str | HirType::Bool | HirType::Json | HirType::JsValue
        ) {
            return None;
        }
        match slot {
            HirType::Function(_, declared) | HirType::CallableFunction(.., declared) => {
                *declared = result;
            }
            _ => return None,
        }
        Some(value)
    }

    fn lower_promise_callback(
        &mut self,
        expr: &Expr,
        parameter_types: &[HirType],
        expected_return: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        // `.then(JSON.parse)`: a builtin has no function value of its own.
        let conversion = self.builtin_conversion_callback(expr).filter(|_| {
            !matches!(expr, Expr::Ident(ident) if self.scope.contains_key(&self.resolve_binding(ident.sym.as_ref())))
        });
        let expr = conversion.as_ref().unwrap_or(expr);
        let callback = match expr {
            Expr::Arrow(_) | Expr::Fn(_) => {
                let lowered = match expr {
                    Expr::Fn(function) => {
                        self.lower_function_expression(function, Some((parameter_types, expected_return)))?
                    }
                    Expr::Arrow(arrow) => self.lower_contextual_arrow(arrow, parameter_types, expected_return)?,
                    _ => unreachable!(),
                };
                // Storage promotion can hand the callback a `Json` payload while
                // the arrow annotates a native type (`(v: number) => ..` next
                // to an `(v: any) => ..` on the same promise): unbox it.
                let mismatched = matches!(
                    self.infer_expr_type(&lowered)?,
                    HirType::Function(fixed, _) if fixed.len() == parameter_types.len()
                        && fixed.iter().zip(parameter_types).any(|(physical, supplied)| {
                            supplied == &HirType::Json
                                // `JsValue`: an `any` parameter the body writes to is an engine value
                                && matches!(physical, HirType::F64 | HirType::I64 | HirType::BigInt | HirType::Bool | HirType::Str | HirType::JsValue)
                        })
                );
                return if mismatched {
                    self.normalize_promise_callback(lowered, parameter_types)
                } else {
                    Ok(lowered)
                };
            }
            Expr::Member(member) if self.console_method_value(member).is_some() => {
                let method = self.console_method_value(member).unwrap_or_default();
                let forwarder = console_forwarder(&method, parameter_types.len(), false);
                return self.lower_contextual_arrow(&forwarder, parameter_types, expected_return);
            }
            // A dynamic (`JsValue`/`Json`) method value such as `new Intl.Collator().compare` passed
            // as a callback: forward the call through a synthesized arrow instead of rejecting it.
            Expr::Member(member)
                if matches!(member.obj.as_ref(), Expr::Ident(_))
                    && matches!(member.prop, swc_ecma_ast::MemberProp::Ident(_))
                    && {
                        let value = self.lower_expr(expr)?;
                        matches!(self.infer_expr_type(&value)?, HirType::JsValue | HirType::Json | HirType::Dynamic)
                    } =>
            {
                let forwarder = member_forwarder(member, parameter_types.len());
                return self.lower_contextual_arrow(&forwarder, parameter_types, expected_return);
            }
            // The same for a receiver that is an expression, not a name (`new Intl.Collator("de").compare`): evaluate it
            // once, bind it, and forward through the bound name.
            Expr::Member(member)
                if !matches!(member.obj.as_ref(), Expr::Ident(_) | Expr::This(_))
                    && matches!(member.prop, swc_ecma_ast::MemberProp::Ident(_))
                    && {
                        let value = self.lower_expr(expr)?;
                        matches!(self.infer_expr_type(&value)?, HirType::JsValue | HirType::Json | HirType::Dynamic)
                    } =>
            {
                let receiver = self.lower_expr(&member.obj)?;
                let receiver_type = self.infer_expr_type(&receiver)?;
                let name = format!("__thaw_member_receiver_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), receiver_type.clone());
                let mut bound = member.clone();
                *bound.obj = swc_ecma_ast::Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                    name.clone().into(),
                    swc_common::DUMMY_SP,
                ));
                let forwarder = member_forwarder(&bound, parameter_types.len());
                let lowered = self.lower_contextual_arrow(&forwarder, parameter_types, expected_return);
                self.scope.remove(&name);
                let lowered = lowered?;
                let ty = self.infer_expr_type(&lowered)?;
                let binder = HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam { name, ty: receiver_type }],
                    ty,
                    Box::new(HirExpr::Block(vec![HirStmt::Return(Some(lowered))])),
                );
                return Ok(HirExpr::Call(Box::new(binder), vec![receiver]));
            }
            Expr::Ident(ident) => {
                let mut name = self.resolve_binding(ident.sym.as_ref());
                if let Some(arrow) = self.generic_arrows.get(&name).cloned() {
                    return self.lower_stored_generic_arrow(
                        &name,
                        &arrow,
                        parameter_types,
                        expected_return,
                    );
                }
                if let Some(target) = self.generic_named_templates.get(&name) {
                    name = target.clone();
                }
                if self.scope.contains_key(&name) {
                    self.lower_expr(expr)?
                } else {
                    let signature = self
                        .signatures
                        .get(&name)
                        .ok_or_else(|| format!("unknown Promise callback `{name}`"))?;
                    if !signature.generic_type_params.is_empty() {
                        if signature.params.len() != parameter_types.len() {
                            return Err(format!(
                                "generic callback `{name}` expects {} argument(s), contextual call provides {}",
                                signature.params.len(),
                                parameter_types.len()
                            ));
                        }
                        let types = infer_generic_type_tuple(
                            signature,
                            parameter_types,
                            self.interfaces,
                            self.generic_interfaces,
                            None,
                        )
                        .map_err(|error| {
                            format!("cannot specialize generic callback `{name}`: {error}")
                        })?;
                        if let Some(constraints) = self.call_constraints {
                            constraints
                                .borrow_mut()
                                .push(CallConstraint::Generic(name.clone(), types.clone()));
                        }
                        let substitution = signature
                            .generic_type_params
                            .iter()
                            .cloned()
                            .zip(types.iter().cloned())
                            .collect::<HashMap<_, _>>();
                        let mut ret = resolve_ts_type_with_substitution(
                            signature
                                .generic_return_type
                                .as_ref()
                                .expect("generic callback return type"),
                            &substitution,
                            self.interfaces,
                            self.generic_interfaces,
                            &mut Vec::new(),
                        )?;
                        if signature.is_async && !matches!(ret, HirType::Promise(_)) {
                            ret = HirType::Promise(Box::new(ret));
                        }
                        let specialized = specialized_generic_function_name(
                            &name,
                            parameter_types,
                            signature,
                            &types,
                        );
                        // ponytail: a generic function with `this` is not adapted here.
                        if signature.uses_this {
                            return Err(format!(
                                "generic function `{name}` with `this` cannot be passed as a callback"
                            ));
                        }
                        return Ok(HirExpr::FunctionRef(
                            specialized,
                            parameter_types.to_vec(),
                            ret,
                        ));
                    }
                    let ret = if signature.is_async {
                        HirType::Promise(Box::new(signature.ret.clone()))
                    } else {
                        signature.ret.clone()
                    };
                    self.function_ref_value(name, signature.params.clone(), ret)
                }
            }
            _ => self.lower_expr(expr)?,
        };
        // An `any` value (`common.mustCall(fn)`, a wrapper returned as `any`) is a dynamic callable: bind it once
        // and forward the promise arguments to it through a dynamic call.
        let callback_type = self.infer_expr_type(&callback)?;
        if matches!(callback_type, HirType::Json | HirType::JsValue) {
            let name = format!("__thaw_promise_dynamic_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), callback_type.clone());
            let forwarder = call_forwarder(
                swc_ecma_ast::Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.clone().into(), swc_common::DUMMY_SP)),
                parameter_types.len(),
            );
            let lowered = self.lower_contextual_arrow(&forwarder, parameter_types, expected_return);
            self.scope.remove(&name);
            let lowered = lowered?;
            let ty = self.infer_expr_type(&lowered)?;
            let binder = HirExpr::Lambda(
                Vec::new(),
                vec![HirParam { name, ty: callback_type }],
                ty,
                Box::new(HirExpr::Block(vec![HirStmt::Return(Some(lowered))])),
            );
            return Ok(HirExpr::Call(Box::new(binder), vec![callback]));
        }
        let callback = if parameter_types
            .iter()
            .any(|ty| matches!(ty, HirType::Optional(_) | HirType::Nullish(_)))
        {
            if let Some(expected_return) = expected_return {
                let optional = parameter_types
                    .iter()
                    .map(|ty| matches!(ty, HirType::Optional(_) | HirType::Nullish(_)))
                    .collect::<Vec<_>>();
                let declared = HirType::CallableFunction(
                    parameter_types.to_vec(),
                    optional_parameter_mask(&optional),
                    None,
                    Box::new(expected_return.clone()),
                );
                self.adapt_named_function_to_callable(&declared, &callback)?
                    .unwrap_or(callback)
            } else {
                callback
            }
        } else {
            callback
        };
        self.validate_promise_callback_value(&callback, parameter_types, expected_return)?;
        self.normalize_promise_callback(callback, parameter_types)
    }

    fn validate_promise_callback_value(
        &mut self,
        callback: &HirExpr,
        parameter_types: &[HirType],
        expected_return: Option<&HirType>,
    ) -> Result<(), String> {
        let callback_type = self.infer_expr_type(callback)?;
        // A `this`-taking closure exposes the signature it wraps.
        let callback_type = match callback_type {
            HirType::FunctionWithThis(_, inner) => *inner,
            other => other,
        };
        // The function type here must stay physical: generated JS callback
        // adapters call it using this exact ABI. Validate its TypeScript
        // contract separately, because storage promotion can turn an
        // annotated `number` result into a Json pointer.
        let (params, rest, ret) = match callback_type {
            HirType::Function(mut params, ret) => {
                let rest = if let HirExpr::FunctionRef(symbol, _, _) = callback {
                    self.signatures.get(symbol).and_then(|signature| signature.native_rest.clone())
                } else { None };
                if rest.is_some() { params.pop(); }
                (params, rest.map(Box::new), ret)
            },
            HirType::CallableFunction(params, _, rest, ret) => (params, rest, ret),
            other => return Err(format!("Promise callback is not a function value (got {other:?})")),
        };
        let (source_params, source_rest, source_return) = match callback {
            HirExpr::FunctionRef(symbol, _, _) => self.signatures.get(symbol).map(|signature| {
                let mut params = storage_source_callable_parameters(
                    signature.source_range.0,
                    &signature.params,
                );
                let source_rest = if signature.native_rest.is_some() {
                    match params.pop() {
                        Some(HirType::Array(element)) => Some(element.as_ref().clone()),
                        _ => None,
                    }
                } else {
                    None
                };
                let ret = storage_source_return_type(signature.source_range.0).map(|source| {
                    if signature.is_async && !matches!(source, HirType::Promise(_)) {
                        HirType::Promise(Box::new(source))
                    } else {
                        source
                    }
                });
                (Some(params), source_rest, ret)
            }).unwrap_or((None, None, None)),
            HirExpr::Var(name) => self.source_scope.get(name).map(|source| match source {
                HirType::Function(params, ret) => {
                    (Some(params.clone()), None, Some(ret.as_ref().clone()))
                }
                HirType::CallableFunction(params, _, rest, ret) => (
                    Some(params.clone()),
                    rest.as_deref().cloned(),
                    Some(ret.as_ref().clone()),
                ),
                HirType::FunctionWithThis(_, inner) => match inner.as_ref() {
                    HirType::Function(params, ret) => {
                        (Some(params.clone()), None, Some(ret.as_ref().clone()))
                    }
                    HirType::CallableFunction(params, _, rest, ret) => (
                        Some(params.clone()),
                        rest.as_deref().cloned(),
                        Some(ret.as_ref().clone()),
                    ),
                    _ => (None, None, None),
                },
                _ => (None, None, None),
            }).unwrap_or((None, None, None)),
            _ => (None, None, None),
        };
        let mut contract_params = source_params.unwrap_or_else(|| params.clone());
        if rest.is_some() && contract_params.len() > params.len() {
            contract_params.pop();
        }
        let contract_rest = source_rest.map(Box::new).or(rest);
        // `any`/`unknown` callback parameters lower to Json in the source
        // contract. They accept the Promise rejection string (and every
        // other input) before the physical callback adapter boxes it for the
        // callback's actual storage ABI. Keep this permissive rule local to
        // source-level Promise validation; ordinary physical callback shape
        // checks must still require their exact ABI.
        let accepts_callback_input = |actual: &HirType, supplied: &HirType| {
            actual == &HirType::Json
                || (implicit_any() && actual == &HirType::Dynamic)
                || callback_param_compatible(supplied, actual)
        };
        // Extra optional parameters are fine: the caller passes fewer arguments and they read as undefined.
        let extra_params_optional = contract_rest.is_none()
            && contract_params
                .get(parameter_types.len()..)
                .is_some_and(|extra| {
                    extra.iter().all(|ty| match ty {
                        HirType::Optional(_) | HirType::Json => true,
                        // `resolve` (`(value: T | PromiseLike<T>) => void`) read as a zero-argument callback:
                        // a dynamic payload reads as `undefined`.
                        HirType::Union(members) => members.contains(&HirType::Json),
                        _ => false,
                    })
                });
        if (contract_params.len() > parameter_types.len() && !extra_params_optional)
            || !contract_params.iter().zip(parameter_types).all(|(actual, supplied)| {
                accepts_callback_input(actual, supplied)
                    || match actual {
                        HirType::Optional(payload)
                        | HirType::Nullable(payload)
                        | HirType::Nullish(payload) => accepts_callback_input(payload, supplied),
                        _ => false,
                    }
            })
            || contract_rest.as_ref().is_some_and(|element| {
                !supplied_is_rest_array(&parameter_types[params.len()..], element)
                    && parameter_types[params.len()..].iter().any(|supplied| {
                        !accepts_callback_input(element, supplied)
                    })
            })
        {
            return Err(format!(
                "Promise callback has parameters {contract_params:?} and rest {contract_rest:?}, expected a prefix of {parameter_types:?}"
            ));
        }
        if let Some(expected) = expected_return {
            let contract_return = source_return.as_ref().unwrap_or(&ret);
            if !callable_return_compatible(expected, contract_return) {
                return Err(format!(
                    "Promise callback returns {:?}, expected {expected:?}",
                    contract_return
                ));
            }
        }
        Ok(())
    }

    /// Bind a callback expression once and expose the exact fixed Promise
    /// callback ABI. Callable optional/rest slots and zero-argument functions
    /// are invoked through their own original signature inside the wrapper.
    fn normalize_promise_callback(
        &mut self,
        callback: HirExpr,
        supplied: &[HirType],
    ) -> Result<HirExpr, String> {
        let original = self.infer_expr_type(&callback)?;
        // A receiver-taking callback keeps its own `this` ABI; the caller supplies the receiver.
        // Another arity is adapted like any callback, and the adapter's call leaves `this` undefined.
        let shape = match &original {
            HirType::FunctionWithThis(_, visible) => {
                if matches!(visible.as_ref(), HirType::Function(fixed, _) if fixed == supplied) {
                    return Ok(callback);
                }
                visible.as_ref().clone()
            }
            other => other.clone(),
        };
        let (fixed, rest, ret) = match &shape {
            HirType::Function(fixed, ret) => {
                let rest = if let HirExpr::FunctionRef(symbol, _, _) = &callback {
                    self.signatures.get(symbol).and_then(|signature| signature.native_rest.clone())
                } else { None };
                let mut fixed = fixed.clone();
                if rest.is_some() { fixed.pop(); }
                (fixed, rest, ret.as_ref().clone())
            },
            HirType::CallableFunction(fixed, _, rest, ret) => {
                (fixed.clone(), rest.as_deref().cloned(), ret.as_ref().clone())
            }
            _ => return Err("Promise callback is not a function value".into()),
        };
        let source_rest = match &callback {
            HirExpr::FunctionRef(symbol, _, _) => self.signatures.get(symbol).and_then(|signature| {
                signature.native_rest.as_ref()?;
                storage_source_callable_parameters(signature.source_range.0, &signature.params)
                    .last()
                    .and_then(|parameter| match parameter {
                        HirType::Array(element) => Some(element.as_ref().clone()),
                        _ => None,
                    })
            }),
            HirExpr::Var(name) => self.source_scope.get(name).and_then(|source| match source {
                HirType::CallableFunction(_, _, rest, _) => rest.as_deref().cloned(),
                HirType::Function(_, _) => None,
                HirType::FunctionWithThis(_, inner) => match inner.as_ref() {
                    HirType::CallableFunction(_, _, rest, _) => rest.as_deref().cloned(),
                    _ => None,
                },
                _ => None,
            }),
            _ => None,
        };
        let promoted_parameter_adapter = fixed.len() == supplied.len()
            && fixed.iter().zip(supplied).any(|(physical, source)| {
                physical == &HirType::Json && source != &HirType::Json
            })
            || rest.as_ref().zip(source_rest.as_ref()).is_some_and(|(physical, source)| {
                physical == &HirType::Json && source != &HirType::Json
            });
        if matches!(&original, HirType::Function(..)) && rest.is_none() && fixed == supplied {
            return Ok(callback);
        }
        let callback_name = format!("__thaw_promise_callback_{}", self.next_binding);
        self.next_binding += 1;
        let input_names = (0..supplied.len())
            .map(|index| format!("__thaw_promise_argument_{index}_{}", self.next_binding))
            .collect::<Vec<_>>();
        let inputs = input_names.iter().zip(supplied).map(|(name, ty)| HirParam {
            name: name.clone(), ty: ty.clone(),
        }).collect::<Vec<_>>();
        for (name, ty) in input_names.iter().zip(supplied) {
            self.scope.insert(name.clone(), ty.clone());
        }
        let arguments = (|| -> Result<Vec<HirExpr>, String> {
            let mut arguments = Vec::new();
            for (index, expected) in fixed.iter().enumerate() {
                // An omitted optional parameter is passed absent (JS: undefined); the physical closure ABI
                // still takes its slot, so it is not dropped.
                if index >= supplied.len() {
                    // A dynamic parameter (`resolve`'s `T | PromiseLike<T>`) reads the omitted argument as undefined.
                    if *expected == HirType::Json
                        || matches!(expected, HirType::Union(members) if members.contains(&HirType::Json))
                    {
                        let undefined = self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?;
                        arguments.push(self.coerce_to_declared(expected, undefined)?);
                        continue;
                    }
                    let HirType::Optional(payload) = expected else {
                        return Err(format!("Promise callback omits required parameter {expected:?}"));
                    };
                    arguments.push(HirExpr::OptionalNone(payload.as_ref().clone()));
                    continue;
                }
                let input = HirExpr::Var(input_names[index].clone());
                // A live Error landing in a `string`/`: Error` slot keeps its Error identity
                // (`JsonAsNative` decodes via the Error-aware string path, not `String(error)`).
                if *expected == HirType::Str && supplied[index] == HirType::Json {
                    arguments.push(HirExpr::JsonAsNative(Box::new(input), HirType::Str));
                    continue;
                }
                arguments.push(self.coerce_to_declared(expected, input)?);
            }
            if let Some(element) = rest {
                let rest_start = fixed.len().min(supplied.len());
                let source_element = source_rest.as_ref().unwrap_or(&element);
                if supplied_is_rest_array(&supplied[rest_start..], source_element) {
                    let packed = HirExpr::Var(input_names[fixed.len()].clone());
                    let packed_element = source_element.clone();
                    if packed_element == element {
                        arguments.push(packed);
                    } else {
                        let item_name = format!("__thaw_promise_rest_item_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(item_name.clone(), packed_element.clone());
                        let item = self.coerce_to_declared(&element, HirExpr::Var(item_name.clone()))?;
                        self.scope.remove(&item_name);
                        let mapper = HirExpr::Lambda(
                            Vec::new(),
                            vec![HirParam {
                                name: item_name,
                                ty: packed_element.clone(),
                            }],
                            element.clone(),
                            Box::new(item),
                        );
                        arguments.push(self.lower_array_map(
                            packed,
                            HirType::Array(Box::new(packed_element.clone())),
                            packed_element.clone(),
                            packed_element,
                            mapper,
                            None,
                        )?);
                    }
                    return Ok(arguments);
                }
                let remaining = input_names.iter().skip(fixed.len())
                    .map(|name| self.coerce_to_declared(&element, HirExpr::Var(name.clone())))
                    .collect::<Result<Vec<_>, _>>()?;
                arguments.push(HirExpr::ArrayLit(remaining));
            }
            Ok(arguments)
        })();
        for name in &input_names { self.scope.remove(name); }
        let arguments = arguments?;
        let call = HirExpr::Call(Box::new(HirExpr::Var(callback_name.clone())), arguments);
        let body = if ret == HirType::Void {
            HirExpr::Block(vec![HirStmt::Expr(call), HirStmt::Return(None)])
        } else {
            HirExpr::Block(vec![HirStmt::Return(Some(call))])
        };
        let normalized = HirExpr::Lambda(
            vec![HirParam { name: callback_name.clone(), ty: original.clone() }],
            inputs,
            ret.clone(),
            Box::new(body),
        );
        let result_type = HirType::Function(supplied.to_vec(), Box::new(ret));
        let physical_type = result_type.clone();
        let binder = HirExpr::Lambda(
            Vec::new(),
            vec![HirParam { name: callback_name, ty: original }],
            result_type,
            Box::new(HirExpr::Block(vec![HirStmt::Return(Some(normalized))])),
        );
        // An adapter for a plain variable is a new closure on every use;
        // alias it to the variable's closure so the host sees one identity.
        let stable = matches!(&callback, HirExpr::Var(_));
        let adapted = HirExpr::Call(Box::new(binder), vec![callback.clone()]);
        let adapted = if stable {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_closure_alias".into())),
                vec![adapted, callback],
            )
        } else {
            adapted
        };
        if promoted_parameter_adapter {
            // This marker records that source-level signature validation
            // already happened before adapting a storage-promoted Json
            // parameter. The wrapper's actual signature remains exactly the
            // supplied one.
            Ok(HirExpr::TypedClosure(physical_type, Box::new(adapted)))
        } else {
            Ok(adapted)
        }
    }

    fn callback_parameter_count(&self, expr: &Expr, label: &str) -> Result<usize, String> {
        match expr {
            Expr::Arrow(arrow) => Ok(arrow.params.len()),
            Expr::Fn(function) => Ok(function.function.params.len()),
            Expr::Ident(ident) => {
                let name = self.resolve_binding(ident.sym.as_ref());
                self.scope
                    .get(&name)
                    .and_then(|ty| match ty {
                        HirType::Function(params, _)
                        | HirType::CallableFunction(params, _, _, _) => Some(params.len()),
                        _ => None,
                    })
                    .or_else(|| {
                        self.generic_arrows
                            .get(&name)
                            .map(|arrow| arrow.params.len())
                    })
                    .or_else(|| {
                        self.generic_named_templates
                            .get(&name)
                            .and_then(|target| self.signatures.get(target))
                            .map(|signature| signature.params.len())
                    })
                    .or_else(|| {
                        self.signatures
                            .get(&name)
                            .map(|signature| signature.params.len())
                    })
                    .ok_or_else(|| format!("unknown {label} `{name}`"))
            }
            _ => Err(format!("{label} must be an arrow or function value")),
        }
    }

    fn declared_promise_resolver(
        &mut self,
        executor: &Expr,
    ) -> Result<Option<HirType>, String> {
        let annotation = match executor {
            Expr::Arrow(arrow) => arrow.params.first().and_then(|parameter| match parameter {
                Pat::Ident(binding) => binding.type_ann.as_ref(),
                Pat::Assign(assignment) => match assignment.left.as_ref() {
                    Pat::Ident(binding) => binding.type_ann.as_ref(),
                    _ => None,
                },
                _ => None,
            }),
            Expr::Fn(function) => function.function.params.first().and_then(|parameter| {
                match &parameter.pat {
                    Pat::Ident(binding) => binding.type_ann.as_ref(),
                    _ => None,
                }
            }),
            _ => None,
        };
        if let Some(annotation) = annotation {
            if matches!(annotation.type_ann.as_ref(),
                TsType::TsKeywordType(keyword)
                    if keyword.kind == TsKeywordTypeKind::TsAnyKeyword)
            {
                return Ok(None);
            }
            return lower_ts_type(
                &annotation.type_ann,
                self.interfaces,
                self.generic_interfaces,
            ).map(Some);
        }
        if let Expr::Ident(ident) = executor {
            let name = self.resolve_binding(ident.sym.as_ref());
            if let Some(ty) = self.scope.get(&name) {
                return Ok(match ty {
                    HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _) => {
                        params.first().filter(|param| *param != &HirType::Dynamic).cloned()
                    }
                    _ => None,
                });
            }
            return Ok(self.signatures.get(&name).and_then(|signature| {
                signature.params.first().filter(|param| *param != &HirType::Dynamic).cloned()
            }));
        }
        Ok(None)
    }

    /// `new Function(...args)` -- the args are the parameter names followed
    /// by the body. An AOT compiler can't compile a runtime source string,
    /// so this is lowered to the JS realm's own `Function` constructor via
    /// `newDynamicFunction`, which caches the compiled function per source
    /// (`thaw_js_new_function`).
    fn lower_function_constructor(
        &mut self,
        new_expr: &swc_ecma_ast::NewExpr,
    ) -> Result<HirExpr, String> {
        let args = new_expr.args.clone().unwrap_or_default();
        if args.iter().any(|argument| argument.spread.is_some()) {
            return Err("`new Function()` does not support spread arguments".into());
        }
        // A: a dynamic source string goes to the JS realm's own `Function`
        // constructor (cached per source in `thaw_js_new_function`).
        let mut values = Vec::with_capacity(args.len());
        for argument in &args {
            let value = self.lower_expr(&argument.expr)?;
            let value = self.coerce_primitive_to_string(value)?;
            values.push(self.coerce_to_declared(&HirType::Json, value)?);
        }
        let args_json = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(values))?;
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("newDynamicFunction".into())),
            vec![args_json],
        ))
    }

    fn lower_promise_new(&mut self, new_expr: &swc_ecma_ast::NewExpr) -> Result<HirExpr, String> {
        // The executor's `reject` parameter: a call passing it a dynamic (`any`) reason keeps the value
        // (see `try_lower_executor_reject`), which marks the promise's rejections as typed.
        let reject_name = new_expr.args.as_deref().and_then(|args| match args {
            [argument] => match argument.expr.as_ref() {
                Expr::Arrow(arrow) => arrow.params.get(1).and_then(|pat| match pat {
                    Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                    _ => None,
                }),
                Expr::Fn(function) => function.function.params.get(1).and_then(|param| match &param.pat {
                    Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                    _ => None,
                }),
                _ => None,
            },
            _ => None,
        });
        let saved_typed = std::mem::replace(&mut self.executor_reject_typed, false);
        let pushed = reject_name.is_some();
        if let Some(name) = reject_name {
            self.executor_rejects.push(name);
        }
        let result = self.lower_promise_new_inner(new_expr);
        if pushed {
            self.executor_rejects.pop();
        }
        let typed = std::mem::replace(&mut self.executor_reject_typed, saved_typed);
        match result {
            Ok(HirExpr::PromiseNew(executor, resolved, adopt, _)) if typed => {
                Ok(HirExpr::PromiseNew(executor, resolved, adopt, true))
            }
            Ok(HirExpr::PromiseNewMixed(executor, resolved, resolver, _)) if typed => {
                Ok(HirExpr::PromiseNewMixed(executor, resolved, resolver, true))
            }
            other => other,
        }
    }

    /// `reject(reason)` inside a `new Promise` executor with an `any`/`JsValue` reason: settle the promise
    /// the way `Promise.reject(reason)` does, publishing the reason's provenance (tag, object, original
    /// value) before the string packet, so `await`/`catch` observe the same value (`===`, `name`, `code`).
    fn try_lower_executor_reject(&mut self, call: &CallExpr) -> Result<Option<HirExpr>, String> {
        let Callee::Expr(callee) = &call.callee else { return Ok(None) };
        let Expr::Ident(ident) = callee.as_ref() else { return Ok(None) };
        if !self.executor_rejects.iter().any(|name| name.as_str() == ident.sym.as_ref())
            || call.args.len() != 1
            || call.args[0].spread.is_some()
            || call.type_args.is_some()
        {
            return Ok(None);
        }
        let name = self.resolve_binding(ident.sym.as_ref());
        if self.scope.get(&name) != Some(&HirType::Function(vec![HirType::Str], Box::new(HirType::Void))) {
            return Ok(None);
        }
        let value = self.lower_expr(&call.args[0].expr)?;
        let value_type = self.infer_expr_type_inner(&value)?;
        if !matches!(value_type, HirType::Json | HirType::JsValue) {
            return Ok(None);
        }
        let value_name = format!("__thaw_rejected_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(value_name.clone(), value_type.clone());
        let value_var = HirExpr::Var(value_name.clone());
        let setters = self.rejection_provenance_statements(value_var.clone(), &value_type)?;
        let message = self.rejection_display_without_user_coercion(value_var, &value_type)?;
        let mut block = vec![HirStmt::Let(value_name, value_type, value)];
        block.push(HirStmt::Expr(HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_clear_pending_exception_provenance".into())),
            Vec::new(),
        )));
        block.extend(setters);
        block.push(HirStmt::Return(Some(HirExpr::Call(Box::new(HirExpr::Var(name)), vec![message]))));
        self.executor_reject_typed = true;
        Ok(Some(HirExpr::Block(block)))
    }

    fn lower_promise_new_inner(&mut self, new_expr: &swc_ecma_ast::NewExpr) -> Result<HirExpr, String> {
        let Expr::Ident(callee) = new_expr.callee.as_ref() else {
            return Err("only `new Promise<T>(...)` is supported".into());
        };
        if callee.sym != *"Promise" {
            let name = self.resolve_binding(callee.sym.as_ref());
            return Err(format!(
                "only `new Promise<T>(...)` is supported (`new {}`: callee type {:?})",
                callee.sym,
                self.scope.get(&name)
            ));
        }
        let args = new_expr.args.as_deref().unwrap_or_default();
        let [executor] = args else {
            return Err("`new Promise<T>` expects exactly one executor".into());
        };
        let (spread_executor, spread_bindings) = if executor.spread.is_some() {
            let (executors, bindings) =
                self.lower_native_spread_values(args, "Promise executor")?;
            let [executor] = executors.as_slice() else {
                return Err(
                    "`new Promise<T>` expects exactly one executor after spread expansion".into(),
                );
            };
            (Some(executor.clone()), bindings)
        } else {
            (None, Vec::new())
        };
        let explicit = if let Some(type_args) = &new_expr.type_args {
            let [resolved] = type_args.params.as_slice() else {
                return Err("`new Promise` requires exactly one type argument".into());
            };
            Some(lower_ts_type(resolved, self.interfaces, self.generic_interfaces)?)
        } else {
            None
        };
        let declared_resolver = if let Some(executor) = &spread_executor {
            match self.infer_expr_type(executor)? {
                HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _) => {
                    params.first().filter(|param| *param != &HirType::Dynamic).cloned()
                }
                _ => return Err("Promise executor is not a function value".into()),
            }
        } else {
            self.declared_promise_resolver(&executor.expr)?
        };
        let inferred_resolve = if let Some(executor) = &spread_executor {
            self.infer_promise_constructor_value_type(executor, explicit.as_ref())
                .map(|value| (value, true))
        } else {
            self.infer_promise_constructor_type(&executor.expr, explicit.as_ref())
        };
        // `new Promise((_, reject) => ...)` never resolves: TypeScript types it `Promise<unknown>`.
        let explicit = match (&explicit, &inferred_resolve) {
            (None, Err(error))
                if error.starts_with(
                    "cannot infer Promise type because the executor has no resolvable",
                ) =>
            {
                Some(HirType::Json)
            }
            _ => explicit,
        };
        if let Err(error) = &inferred_resolve {
            if explicit.is_none()
                || !error.starts_with(
                    "cannot infer Promise type because the executor has no resolvable",
                )
            {
                return Err(error.clone());
            }
        }
        let inferred = inferred_resolve.as_ref().ok()
            .map(|(result, observed)| (result.clone(), *observed));
        let legacy_unobserved_void = explicit.is_none()
            && matches!(inferred.as_ref(), Some((HirType::Void, false)));
        let resolved = if let Some(explicit) = explicit {
            if let Some((result, observed)) = inferred {
                let compatible = if declared_resolver.is_some() {
                    result == explicit
                } else {
                    promise_resolve_value_fits(&result, &explicit)
                };
                if observed && !compatible {
                    return Err(format!(
                        "Promise resolve value has type {result:?}, expected {explicit:?}"
                    ));
                }
            }
            explicit
        } else {
            inferred_resolve.map(|(result, _)| result)?
        };
        // A value-typed resolver (`(v: number) => void`) still adopts a Promise
        // passed to it at runtime (`resolve(Promise.resolve(2))`), so it widens
        // to the mixed resolver when the executor body passes one.
        let mut declared_widened = false;
        let kind = if let Some(declared) = &declared_resolver {
            let (declared_result, kind) = promise_resolver_parameter(declared)?;
            if declared_result != resolved {
                return Err(format!(
                    "Promise resolve callback has result {declared_result:?}, expected {resolved:?}"
                ));
            }
            if kind == PromiseResolveKind::Value
                && spread_executor.is_none()
                && self.executor_resolve_adopts_promise(&executor.expr)?
            {
                declared_widened = true;
                PromiseResolveKind::Mixed
            } else {
                kind
            }
        } else if legacy_unobserved_void {
            PromiseResolveKind::Value
        } else {
            PromiseResolveKind::Mixed
        };
        let resolve = if kind == PromiseResolveKind::Mixed {
            match declared_resolver {
                Some(declared) if !declared_widened => declared,
                _ => promise_mixed_resolver_type(&resolved, resolved == HirType::Void),
            }
        } else {
            let resolve_value = if kind == PromiseResolveKind::Adopt {
                vec![HirType::Promise(Box::new(resolved.clone()))]
            } else if resolved == HirType::Void {
                Vec::new()
            } else {
                vec![resolved.clone()]
            };
            HirType::Function(resolve_value, Box::new(HirType::Void))
        };
        let reject = HirType::Function(vec![HirType::Str], Box::new(HirType::Void));
        let arity = if let Some(executor) = &spread_executor {
            match self.infer_expr_type(executor)? {
                HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _) => {
                    params.len()
                }
                _ => return Err("Promise executor is not a function value".into()),
            }
        } else {
            self.callback_parameter_count(&executor.expr, "Promise executor")?
        };
        if arity > 2 {
            return Err(format!(
                "Promise executor accepts at most two parameters, got {arity}"
            ));
        }
        let available = [resolve, reject];
        let executor = if let Some(executor) = spread_executor {
            self.validate_promise_callback_value(
                &executor,
                &available[..arity],
                Some(&HirType::Void),
            )?;
            self.normalize_promise_callback(executor, &available[..arity])?
        } else {
            // A widened resolver is contextually typed by the mixed parameter, so the
            // executor's own `resolve: (v: T) => void` annotation must not pin it back.
            let widened_executor;
            let executor_expr = if declared_widened {
                widened_executor = without_resolver_annotation(&executor.expr);
                &widened_executor
            } else {
                &executor.expr
            };
            self.lower_promise_callback(
                executor_expr,
                &available[..arity],
                Some(&HirType::Void),
            )?
        };
        let result = if kind == PromiseResolveKind::Mixed {
            HirExpr::PromiseNewMixed(Box::new(executor), resolved, available[0].clone(), false)
        } else {
            HirExpr::PromiseNew(
                Box::new(executor), resolved,
                kind == PromiseResolveKind::Adopt, false,
            )
        };
        self.wrap_call_argument_bindings(result, &spread_bindings)
    }

    /// Whether a direct `resolve(...)` call in the executor passes a Promise (or a
    /// `T | Promise<T>` union), which the resolver must accept by adoption.
    fn executor_resolve_adopts_promise(&mut self, executor: &Expr) -> Result<bool, String> {
        let name = match executor {
            Expr::Arrow(arrow) => match arrow.params.first() {
                Some(Pat::Ident(binding)) => binding.id.sym.to_string(),
                Some(Pat::Assign(assignment)) => match assignment.left.as_ref() {
                    Pat::Ident(binding) => binding.id.sym.to_string(),
                    _ => return Ok(false),
                },
                _ => return Ok(false),
            },
            Expr::Fn(function) => match function.function.params.first().map(|param| &param.pat) {
                Some(Pat::Ident(binding)) => binding.id.sym.to_string(),
                _ => return Ok(false),
            },
            _ => return Ok(false),
        };
        let calls = scan_resolve_calls(executor, &name);
        for (mut value, spread) in calls.values {
            if spread {
                continue;
            }
            value.visit_mut_with(&mut ExpandExecutorLocals {
                locals: &calls.locals,
                expanding: BTreeSet::new(),
            });
            // Lowering errors are reported by the constructor lowering itself.
            let Ok(lowered) = self.lower_expr(&value) else { continue };
            let Ok(actual) = self.infer_expr_type(&lowered) else { continue };
            if promise_resolved_argument(&actual).1 != PromiseResolveKind::Value {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn infer_promise_constructor_value_type(
        &mut self,
        executor: &HirExpr,
        explicit: Option<&HirType>,
    ) -> Result<HirType, String> {
        let (params, _) = match self.infer_expr_type(executor)? {
            HirType::Function(params, ret) => (params, ret),
            HirType::CallableFunction(params, _, _, ret) => (params, ret),
            _ => return Err("cannot infer Promise type from executor function".into()),
        };
        let Some(resolve) = params.first() else {
            return Err("cannot infer Promise type from executor resolve parameter".into());
        };
        if resolve == &HirType::Dynamic {
            return explicit.cloned().ok_or(
                "cannot infer Promise type from a generic executor without a type argument".into(),
            );
        }
        Ok(promise_resolver_parameter(resolve)?.0)
    }

    fn infer_promise_constructor_type(
        &mut self,
        executor: &Expr,
        explicit: Option<&HirType>,
    ) -> Result<(HirType, bool), String> {
        if let Expr::Ident(ident) = executor {
            let name = self.resolve_binding(ident.sym.as_ref());
            let callback_type = self.scope.get(&name).cloned().or_else(|| {
                self.signatures.get(&name).map(|signature| {
                    HirType::Function(
                        signature.params.clone(),
                        Box::new(if signature.is_async {
                            HirType::Promise(Box::new(signature.ret.clone()))
                        } else {
                            signature.ret.clone()
                        }),
                    )
                })
            });
            let Some(HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _)) = callback_type else {
                return Err("cannot infer Promise type from executor function".into());
            };
            let Some(resolve) = params.first() else {
                return Err("cannot infer Promise type from executor resolve parameter".into());
            };
            if resolve == &HirType::Dynamic {
                return explicit.cloned().map(|resolved| (resolved, false))
                    .ok_or("cannot infer Promise type from a generic executor without a type argument".into());
            }
            return Ok((promise_resolver_parameter(resolve)?.0, true));
        }

        let resolve_binding = match executor {
            Expr::Arrow(arrow) => arrow.params.first(),
            Expr::Fn(function) => function.function.params.first().map(|param| &param.pat),
            _ => return Err("cannot infer Promise type from this executor".into()),
        };
        let Some(resolve_binding) = resolve_binding else {
            // `new Promise<T>(() => ...)`: no resolver to read the type from,
            // so the explicit type argument is the Promise's result type.
            // Without a type argument nothing can resolve the promise: `Promise<void>`.
            return Ok((explicit.cloned().unwrap_or(HirType::Void), false));
        };
        let resolve_binding = match resolve_binding {
            Pat::Ident(binding) => binding,
            Pat::Assign(assignment) => match assignment.left.as_ref() {
                Pat::Ident(binding) => binding,
                _ => return Err("cannot infer Promise type without a resolve parameter".into()),
            },
            _ => return Err("cannot infer Promise type without a resolve parameter".into()),
        };
        if let Some(annotation) = &resolve_binding.type_ann {
            if !matches!(annotation.type_ann.as_ref(),
                TsType::TsKeywordType(keyword)
                    if keyword.kind == TsKeywordTypeKind::TsAnyKeyword)
            {
                let declared = lower_ts_type(
                    &annotation.type_ann,
                    self.interfaces,
                    self.generic_interfaces,
                )?;
                return Ok((promise_resolver_parameter(&declared)?.0, true));
            }
        }
        let calls = scan_resolve_calls(executor, resolve_binding.id.sym.as_ref());

        let mut inferred = None;
        let mut unobservable_argument = false;
        for (mut value, mut spread) in calls.values {
            if spread {
                let single = match &value {
                    Expr::Array(array) => match array.elems.as_slice() {
                        [Some(element)] if element.spread.is_none() => {
                            Some(element.expr.as_ref().clone())
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(single) = single {
                    value = single;
                    spread = false;
                }
            }
            value.visit_mut_with(&mut ExpandExecutorLocals {
                locals: &calls.locals,
                expanding: BTreeSet::new(),
            });
            let lowered = self.lower_expr(&value).and_then(|lowered| {
                self.infer_expr_type(&lowered).map(|actual| (lowered, actual))
            });
            let (value, actual) = match lowered {
                Ok(pair) => pair,
                // The argument may use a binding local to the executor body
                // (`xs.forEach((v) => resolve(v))`): with an explicit type
                // argument the Promise type does not depend on it.
                Err(_) if explicit.is_some() => {
                    unobservable_argument = true;
                    continue;
                }
                // JS: an argument bound inside a nested callback (`p.on('close', (code) => resolve(code))`) is `any`.
                Err(_) if implicit_any() => {
                    unobservable_argument = true;
                    inferred = Some(HirType::Json);
                    continue;
                }
                Err(error) => {
                    return Err(format!(
                        "cannot infer Promise type from resolve argument: {error}"
                    ));
                }
            };
            let _ = &value;
            let actual = if spread {
                match actual {
                    HirType::Tuple(mut values) if values.len() == 1 => values.remove(0),
                    other => return Err(format!(
                        "Promise resolve spread must supply one static value, got {other:?}"
                    )),
                }
            } else {
                actual
            };
            let (actual, _) = promise_resolved_argument(&actual);
            if let Some(expected) = explicit {
                if !promise_resolve_value_fits(&actual, expected) {
                    return Err(format!(
                        "Promise resolve value has type {actual:?}, expected {expected:?}"
                    ));
                }
                inferred = Some(expected.clone());
                continue;
            }
            if let Some(expected) = &inferred {
                if expected != &actual && implicit_any() {
                    inferred = Some(HirType::Json);
                } else if expected != &actual {
                    return Err(format!(
                        "conflicting Promise resolve types: {expected:?} and {actual:?}"
                    ));
                }
            } else {
                inferred = Some(actual);
            }
        }
        if calls.zero_arg_calls > 0 {
            if explicit.is_some_and(|expected| *expected != HirType::Void)
                || inferred.as_ref().is_some_and(|inferred| *inferred != HirType::Void)
            {
                return Err("Promise resolve() without a value requires Promise<void>".into());
            }
            return Ok((HirType::Void, true));
        }
        if let Some(inferred) = inferred {
            return Ok((inferred, !unobservable_argument));
        }
        if unobservable_argument {
            if let Some(explicit) = explicit {
                return Ok((explicit.clone(), false));
            }
        }
        if calls.referenced {
            // `resolve` is handed off by reference (no direct
            // `resolve(value)` call anywhere in the visible source) --
            // defaults to `void`, matching the overwhelmingly common
            // reason to do this (a timer, a one-shot event listener, a
            // "done" callback signaling completion with no value). An
            // explicit `new Promise<T>(...)` type argument still
            // overrides this when the callback truly resolves with a
            // value some other way this static scan can't see.
            // JS has no type argument: a handed-off `resolve` (`w.once('message', resolve)`) can carry anything.
            if implicit_any() && explicit.is_none() {
                return Ok((HirType::Json, false));
            }
            return Ok((HirType::Void, false));
        }
        // `resolve` is never called or passed on (`new Promise((_, reject) => ...)`): it can only reject.
        Ok((HirType::Void, false))
    }
}

/// A native callback ABI passes a rest parameter as one array of its element type.
fn supplied_is_rest_array(supplied: &[HirType], element: &HirType) -> bool {
    matches!(supplied, [HirType::Array(inner)] if inner.as_ref() == element)
        && !callback_param_compatible(&supplied[0], element)
}

struct ResolveCalls {
    name: Symbol,
    values: Vec<(Expr, bool)>,
    zero_arg_calls: usize,
    locals: HashMap<Symbol, Expr>,
    // Whether `resolve` is referenced anywhere at all, in any
    // position -- including handed off *by reference* rather
    // than called directly (`setTimeout(resolve, ms)`, the
    // standard zero-dependency "sleep" idiom, or a one-shot
    // event listener/"done" callback). `values` alone can't see
    // this: `resolve` never appears in call-callee position at
    // all in that shape.
    referenced: bool,
}
impl ResolveCalls {
    fn shadows_resolve(&self, pattern: &Pat) -> bool {
        match pattern {
            Pat::Ident(binding) => binding.id.sym == self.name,
            Pat::Assign(assignment) => self.shadows_resolve(&assignment.left),
            _ => false,
        }
    }
}
impl Visit for ResolveCalls {
    fn visit_arrow_expr(&mut self, arrow: &swc_ecma_ast::ArrowExpr) {
        if !arrow.params.iter().any(|pattern| self.shadows_resolve(pattern)) {
            arrow.visit_children_with(self);
        }
    }

    fn visit_function(&mut self, function: &swc_ecma_ast::Function) {
        if !function.params.iter().any(|param| self.shadows_resolve(&param.pat)) {
            function.visit_children_with(self);
        }
    }

    fn visit_call_expr(&mut self, call: &CallExpr) {
        if let Callee::Expr(callee) = &call.callee {
            if let Expr::Ident(ident) = callee.as_ref() {
                let mut current = ident.sym.to_string();
                let mut seen = BTreeSet::new();
                while current != self.name && seen.insert(current.clone()) {
                    let Some(Expr::Ident(next)) = self.locals.get(&current) else {
                        break;
                    };
                    current = next.sym.to_string();
                }
                if current == self.name {
                    if let [arg] = call.args.as_slice() {
                        self.values.push((arg.expr.as_ref().clone(), arg.spread.is_some()));
                    } else if call.args.is_empty() {
                        self.zero_arg_calls += 1;
                    }
                }
            }
        }
        call.visit_children_with(self);
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::Ident(ident) = expr {
            if ident.sym == self.name {
                self.referenced = true;
            }
        }
        expr.visit_children_with(self);
    }

    fn visit_var_declarator(&mut self, declarator: &swc_ecma_ast::VarDeclarator) {
        if let (Pat::Ident(binding), Some(initializer)) =
            (&declarator.name, &declarator.init)
        {
            self.locals
                .insert(binding.id.sym.to_string(), initializer.as_ref().clone());
        }
        declarator.visit_children_with(self);
    }

}

struct ExpandExecutorLocals<'a> {
    locals: &'a HashMap<Symbol, Expr>,
    expanding: BTreeSet<Symbol>,
}
impl VisitMut for ExpandExecutorLocals<'_> {
    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        if let Expr::Ident(ident) = expr {
            let name = ident.sym.to_string();
            if let Some(initializer) = self.locals.get(&name) {
                if self.expanding.insert(name.clone()) {
                    let mut replacement = initializer.clone();
                    replacement.visit_mut_with(self);
                    self.expanding.remove(&name);
                    *expr = replacement;
                }
                return;
            }
        }
        expr.visit_mut_children_with(self);
    }
}

/// Scans an executor body for the direct calls to its resolve parameter.
fn scan_resolve_calls(executor: &Expr, resolve: &str) -> ResolveCalls {
    let mut calls = ResolveCalls {
        name: resolve.to_string(),
        values: Vec::new(),
        zero_arg_calls: 0,
        locals: HashMap::new(),
        referenced: false,
    };
    match executor {
        Expr::Arrow(arrow) => arrow.body.visit_with(&mut calls),
        Expr::Fn(function) => {
            if let Some(body) = &function.function.body {
                body.visit_with(&mut calls);
            }
        }
        _ => unreachable!(),
    }
    calls
}

/// The executor with its first (resolve) parameter's type annotation removed.
fn without_resolver_annotation(executor: &Expr) -> Expr {
    let mut executor = executor.clone();
    match &mut executor {
        Expr::Arrow(arrow) => {
            if let Some(Pat::Ident(binding)) = arrow.params.first_mut() {
                binding.type_ann = None;
            }
        }
        Expr::Fn(function) => {
            if let Some(Pat::Ident(binding)) = function.function.params.first_mut().map(|param| &mut param.pat) {
                binding.type_ann = None;
            }
        }
        _ => {}
    }
    executor
}
