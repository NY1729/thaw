impl<'a> FnLowerer<'a> {
    fn with_function_control_flow<T>(
        &mut self,
        lower: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let loop_depth = std::mem::take(&mut self.loop_depth);
        let source_break_depths = std::mem::take(&mut self.source_break_depths);
        let source_continue_depths = std::mem::take(&mut self.source_continue_depths);
        let labels = std::mem::take(&mut self.labels);
        let function_var_names = std::mem::take(&mut self.function_var_names);
        let source_return = self.source_ret_type.take();
        let source_scope = self.source_scope.clone();
        let implicit_any_callbacks = std::mem::take(&mut self.implicit_any_callbacks);
        // A nested function is not part of the enclosing generator: its `return` returns from itself, not into the
        // generator's value/return channels.
        let generator_yields = self.generator_yields.take();
        let generator_finalizers = std::mem::take(&mut self.generator_finalizers);
        let result = lower(self);
        self.generator_finalizers = generator_finalizers;
        self.generator_yields = generator_yields;
        self.implicit_any_callbacks = implicit_any_callbacks;
        self.source_ret_type = source_return;
        self.source_scope = source_scope;
        self.function_var_names = function_var_names;
        self.loop_depth = loop_depth;
        self.source_break_depths = source_break_depths;
        self.source_continue_depths = source_continue_depths;
        self.labels = labels;
        result
    }

    fn lower_function_expression(
        &mut self,
        expression: &swc_ecma_ast::FnExpr,
        contextual: Option<(&[HirType], Option<&HirType>)>,
    ) -> Result<HirExpr, String> {
        let arrow = function_expression_as_arrow(expression)?;
        let receiver = self.function_expression_receiver_type(expression)?;
        let previous = self.non_arrow_receiver.replace((receiver, "__thaw_this".into()));
        let lowered = match contextual {
            Some((params, ret)) => self.lower_contextual_arrow(&arrow, params, ret),
            None => self.lower_arrow_unnamed(&arrow),
        };
        self.non_arrow_receiver = previous;
        let lowered = lowered?;
        let lowered = match split_named_function(&lowered) {
            Some((inner, _)) => inner.clone(),
            None => lowered,
        };
        let closure = HirExpr::NonArrowFunction(Box::new(lowered));
        let name = function_expression_name(
            expression.ident.as_ref().map(|ident| ident.sym.as_ref()),
            expression.function.span,
        );
        let closure = mark_user_function(closure, expression.ident.as_ref().map(|ident| ident.sym.as_ref()).or(name.as_deref()), expression.function.span, expression.function.is_async, expression.function.is_generator);
        Ok(name_function_value(closure, name, expression.function.is_async, expression.function.is_generator))
    }

    /// The value of a bare reference to a declared function. One with a `this` parameter is the same
    /// receiver-taking closure a function expression is, so the call site's `this` reaches it and the
    /// arguments are not shifted into the receiver. It aliases the plain `FunctionRef`, so every
    /// reference to one function compares identical.
    pub(in crate::lower) fn function_ref_value(
        &self,
        symbol: Symbol,
        physical: Vec<HirType>,
        ret: HirType,
    ) -> HirExpr {
        let plain = HirExpr::FunctionRef(symbol.clone(), physical.clone(), ret.clone());
        if !self.signatures.get(&symbol).is_some_and(|signature| signature.uses_this) {
            return plain;
        }
        // A typed receiver has a variant reading `this` from the tagged receiver itself.
        let variant = receiver_variant_symbol(&symbol);
        let (target, receiver) = match self.signatures.get(&variant).map(|variant| &variant.params[0]) {
            Some(HirType::NonArrowReceiver(receiver)) => (variant.clone(), receiver.as_ref().clone()),
            _ => (symbol.clone(), physical[0].clone()),
        };
        // The name `infer_expr_type` recognises as the receiver parameter.
        let this_name = "__thaw_this".to_string();
        let mut params = vec![HirParam {
            name: this_name.clone(),
            ty: HirType::NonArrowReceiver(Box::new(receiver.clone())),
        }];
        params.extend(physical[1..].iter().enumerate().map(|(index, ty)| HirParam {
            name: format!("__thaw_function_argument_{index}"),
            ty: ty.clone(),
        }));
        let mut arguments = vec![if target == symbol {
            HirExpr::NonArrowThis {
                payload: Box::new(HirExpr::Var(this_name)),
                access: if receiver == HirType::Json {
                    NonArrowThisAccess::Value
                } else {
                    NonArrowThisAccess::TypedValue
                },
                declared: receiver.clone(),
            }
        } else {
            HirExpr::Var(this_name)
        }];
        arguments.extend(params[1..].iter().map(|param| HirExpr::Var(param.name.clone())));
        let call = HirExpr::Call(Box::new(HirExpr::Var(target)), arguments);
        let body = if ret == HirType::Void {
            vec![HirStmt::Expr(call), HirStmt::Return(None)]
        } else {
            vec![HirStmt::Return(Some(call))]
        };
        // Optional and rest parameters keep their callable shape when the ABI is unchanged.
        let visible = match self.logical_function_ref_type(&symbol, &physical, &ret) {
            HirType::CallableFunction(fixed, optional, rest, ret)
                if fixed[1..] == physical[1..fixed.len()] =>
            {
                let optional = HirOptionalMask::from_bools(
                    &(1..fixed.len()).map(|index| optional.contains(index)).collect::<Vec<_>>(),
                );
                HirType::CallableFunction(fixed[1..].to_vec(), optional, rest, ret)
            }
            _ => HirType::Function(physical[1..].to_vec(), Box::new(ret.clone())),
        };
        let closure = HirExpr::NonArrowFunction(Box::new(HirExpr::Lambda(
            Vec::new(),
            params,
            ret,
            Box::new(HirExpr::Block(body)),
        )));
        // Named here: a new closure would otherwise take the name of the binding it is stored in.
        let display = symbol.strip_prefix("__thawmod").and_then(|rest| rest.split_once('_'))
            .map_or(symbol.as_str(), |(_, name)| name);
        let is_async = self.signatures.get(&symbol).is_some_and(|signature| signature.is_async);
        let closure = name_function_value(closure, Some(display.to_string()), is_async, false);
        HirExpr::TypedClosure(
            HirType::FunctionWithThis(Box::new(receiver), Box::new(visible)),
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_closure_alias".into())),
                vec![closure, plain],
            )),
        )
    }

    fn function_expression_receiver_type(
        &self,
        expression: &swc_ecma_ast::FnExpr,
    ) -> Result<HirType, String> {
        if let Some(this) = &expression.function.this_param {
            let annotation = this.type_ann.as_ref()
                .ok_or("function expression `this` needs a type annotation")?;
            lower_non_arrow_receiver_type(&annotation.type_ann, &HashMap::new(),
                self.interfaces, self.generic_interfaces, &mut Vec::new())
                .map(canonical_non_arrow_receiver_type)
                .map(|receiver| storage_type(this.span(), receiver))
        } else {
            Ok(HirType::Json)
        }
    }

    fn store_generic_function_expression_receiver(
        &mut self,
        name: &str,
        expression: &swc_ecma_ast::FnExpr,
    ) -> Result<(), String> {
        if let Some(annotation) = expression.function.this_param.as_ref()
            .and_then(|this| this.type_ann.as_ref())
        {
            self.generic_non_arrow_receiver_templates
                .insert(name.to_string(), annotation.type_ann.clone());
        } else {
            let receiver = self.function_expression_receiver_type(expression)?;
            self.generic_non_arrow_receivers.insert(name.to_string(), receiver);
        }
        Ok(())
    }

    fn specialized_generic_receiver(
        &self,
        name: &str,
        signature: &FnSignature,
        concrete_types: &[HirType],
    ) -> Result<Option<HirType>, String> {
        if let Some(template) = self.generic_non_arrow_receiver_templates.get(name) {
            let substitution = signature.generic_type_params.iter().cloned()
                .zip(concrete_types.iter().cloned()).collect::<HashMap<_, _>>();
            return lower_non_arrow_receiver_type(template, &substitution,
                self.interfaces, self.generic_interfaces, &mut Vec::new())
                .map(canonical_non_arrow_receiver_type)
                .map(|receiver| storage_type(template.span(), receiver))
                .map(Some);
        }
        Ok(self.generic_non_arrow_receivers.get(name).cloned())
    }

    fn lower_sparse_mapping_returns(&mut self, statements: &mut [HirStmt]) -> Result<(), String> {
        for statement in statements {
            match statement {
                HirStmt::Return(Some(value)) => {
                    *value = self.lower_array_index_operand(value.clone())?;
                }
                HirStmt::If(_, then_branch, else_branch) => {
                    self.lower_sparse_mapping_returns(then_branch)?;
                    self.lower_sparse_mapping_returns(else_branch)?;
                }
                HirStmt::While(_, body) => self.lower_sparse_mapping_returns(body)?,
                HirStmt::Finally(body, _) => self.lower_sparse_mapping_returns(body)?,
                HirStmt::Try(body, _, catch, _) => {
                    self.lower_sparse_mapping_returns(body)?;
                    self.lower_sparse_mapping_returns(catch)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn lower_satisfies(
        &mut self,
        satisfies: &swc_ecma_ast::TsSatisfiesExpr,
    ) -> Result<HirExpr, String> {
        let value = self.lower_expr(&satisfies.expr)?;
        let expected = lower_ts_type(
            &satisfies.type_ann,
            self.interfaces,
            self.generic_interfaces,
        )?;
        self.coerce_to_declared(&expected, value.clone())?;
        Ok(value)
    }

    fn lower_non_null_assertion(
        &mut self,
        assertion: &swc_ecma_ast::TsNonNullExpr,
    ) -> Result<HirExpr, String> {
        let value = self.lower_expr(&assertion.expr)?;
        match self.infer_expr_type(&value)? {
            // An absent `number | undefined` asserted non-null reads as NaN (`undefined`
            // coerced to a number), not the zero payload. Evaluate the operand once.
            HirType::Optional(payload) if *payload == HirType::F64 => {
                let name = format!("__thaw_nonnull_value_{}", self.next_binding);
                self.next_binding += 1;
                let value_type = HirType::Optional(payload.clone());
                self.scope.insert(name.clone(), value_type.clone());
                let var = HirExpr::Var(name.clone());
                let result = HirExpr::Conditional(
                    Box::new(HirExpr::OptionalIsNone(Box::new(var.clone()), HirType::F64)),
                    Box::new(HirExpr::Lit(HirLit::F64(f64::NAN))),
                    Box::new(HirExpr::OptionalValue(Box::new(var), HirType::F64)),
                    HirType::F64,
                );
                self.wrap_call_argument_bindings(result, &[(name, value_type, value)])
            }
            HirType::Optional(payload) => Ok(HirExpr::OptionalValue(
                Box::new(value),
                payload.as_ref().clone(),
            )),
            HirType::Nullable(payload) => Ok(HirExpr::NullableValue(
                Box::new(value),
                payload.as_ref().clone(),
            )),
            HirType::Nullish(payload) => Ok(HirExpr::NullishValue(
                Box::new(value),
                payload.as_ref().clone(),
            )),
            HirType::Null | HirType::Undefined => Err(
                "non-null assertion cannot produce a native value from a statically null or undefined expression"
                    .into(),
            ),
            _ => Ok(value),
        }
    }

    /// Lowers a top-level `const`/`let` initializer. A function-valued global is visible
    /// inside its own body (`const fib = (n) => ... fib(n - 1)`, `const f = function g() { g() }`),
    /// so it is bound before lowering; the flag says the caller must not bind it again.
    fn lower_global_initializer(
        &mut self,
        name: &Symbol,
        init: &Expr,
        expected: &HirType,
    ) -> Result<(HirExpr, bool), String> {
        // An unannotated `const f = (n: number): number => ...` is still `Dynamic` here;
        // its fully written-out signature gives the type its own body sees.
        let self_type = match expected {
            HirType::Function(..) | HirType::CallableFunction(..) => Some(expected.clone()),
            HirType::Dynamic => self.written_out_function_type(init),
            _ => None,
        };
        let function_init = matches!(init, Expr::Arrow(_) | Expr::Fn(_)) && self_type.is_some();
        let mut internal_name = None;
        if let (true, Some(self_type)) = (function_init, &self_type) {
            self.scope.insert(name.clone(), self_type.clone());
            self.bindings.entry(name.clone()).or_default().push(name.clone());
            if let Expr::Fn(function) = init {
                internal_name = function
                    .ident
                    .as_ref()
                    .map(|ident| ident.sym.to_string())
                    .filter(|internal| internal != name);
                if let Some(internal) = &internal_name {
                    self.bindings.entry(internal.clone()).or_default().push(name.clone());
                }
            }
        }
        // A closure inside any other initializer may name the global (`const t = setInterval(() => clearInterval(t))`):
        // it runs after the store, so bind the declared type up front too.
        let prebound = function_init || !self.scope.contains_key(name);
        if prebound && !function_init {
            self.scope.insert(name.clone(), expected.clone());
            self.bindings.entry(name.clone()).or_default().push(name.clone());
        }
        let lowered = if let Some(lowered) = self.lower_contextual_function_initializer(init, expected) {
            lowered
        } else if *expected == HirType::Json {
            self.lower_expr_with_expected_type(init, Some(expected))
        } else if *expected == HirType::JsValue && matches!(init, Expr::Await(_)) {
            // `await fetch(..)` asks for the realm's `Response` through this hint (see `Expr::Await`).
            let saved = self.expected_return_hint.replace(HirType::JsValue);
            let lowered = self.lower_expr(init);
            self.expected_return_hint = saved;
            lowered
        } else {
            self.lower_expr(init)
        };
        if let Some(stack) = internal_name.and_then(|internal| self.bindings.get_mut(&internal)) {
            stack.pop();
        }
        Ok((lowered?, prebound))
    }

    /// The type of a non-generic, non-async-generator function expression whose every
    /// parameter and its return type are annotated (`(n: number): number => ...`).
    fn written_out_function_type(&self, init: &Expr) -> Option<HirType> {
        let (params, return_type, generator, generic) = match init {
            Expr::Arrow(arrow) => (
                arrow.params.iter().collect::<Vec<_>>(),
                arrow.return_type.as_ref()?,
                arrow.is_generator,
                arrow.type_params.is_some(),
            ),
            Expr::Fn(function) => (
                function.function.params.iter().map(|param| &param.pat).collect(),
                function.function.return_type.as_ref()?,
                function.function.is_generator,
                function.function.type_params.is_some(),
            ),
            _ => return None,
        };
        if generator || generic {
            return None;
        }
        let mut types = Vec::with_capacity(params.len());
        for param in params {
            let Pat::Ident(binding) = param else { return None };
            if binding.id.optional {
                return None;
            }
            let annotation = binding.type_ann.as_ref()?;
            types.push(lower_ts_type(&annotation.type_ann, self.interfaces, self.generic_interfaces).ok()?);
        }
        let ret = lower_ts_type(&return_type.type_ann, self.interfaces, self.generic_interfaces).ok()?;
        Some(HirType::Function(types, Box::new(ret)))
    }

    /// A function-valued initializer whose unannotated parameters take their types from
    /// the declared function type (`const f: (a: number) => number = (x) => x`), the way
    /// a local `const` already does. `None` when every parameter is annotated (nothing
    /// to infer) or the shapes do not pair up.
    fn lower_contextual_function_initializer(
        &mut self,
        init: &Expr,
        expected: &HirType,
    ) -> Option<Result<HirExpr, String>> {
        let unannotated = |pat: &Pat| matches!(pat, Pat::Ident(binding) if binding.type_ann.is_none());
        let needs_context = match init {
            Expr::Arrow(arrow) => arrow.params.iter().any(unannotated),
            Expr::Fn(function) => function.function.params.iter().any(|param| unannotated(&param.pat)),
            Expr::Object(object) => object.props.iter().any(|prop| match prop {
                swc_ecma_ast::PropOrSpread::Prop(prop) => match prop.as_ref() {
                    Prop::Method(method) => method.function.params.iter().any(|param| unannotated(&param.pat)),
                    Prop::KeyValue(KeyValueProp { value, .. }) => match value.as_ref() {
                        Expr::Arrow(arrow) => arrow.params.iter().any(unannotated),
                        Expr::Fn(function) => function.function.params.iter().any(|param| unannotated(&param.pat)),
                        _ => false,
                    },
                    _ => false,
                },
                _ => false,
            }),
            _ => false,
        };
        if !needs_context {
            return None;
        }
        if matches!(init, Expr::Object(_)) {
            return matches!(expected, HirType::Object(_))
                .then(|| self.lower_expr_with_expected_type(init, Some(expected)));
        }
        let (params, ret) = match expected {
            HirType::Function(params, ret) => (params.clone(), ret.as_ref().clone()),
            HirType::CallableFunction(params, _, rest, ret) => {
                let mut params = params.clone();
                if let Some(rest) = rest {
                    params.push(HirType::Array(rest.clone()));
                }
                (params, ret.as_ref().clone())
            }
            _ => return None,
        };
        self.stored_arrow_initializer = true;
        let lowered = match init {
            Expr::Arrow(arrow) => self.lower_contextual_arrow(arrow, &params, Some(&ret)),
            Expr::Fn(function) => self.lower_function_expression(function, Some((&params, Some(&ret)))),
            _ => unreachable!("checked above"),
        };
        self.stored_arrow_initializer = false;
        Some(lowered)
    }

    /// An unannotated callback written where `any` is expected: its parameters are
    /// contextually `any` (live `JsValue`s), as in TypeScript. `None` when there is
    /// nothing to infer or a parameter is not a plain identifier.
    fn lower_implicit_any_callback(&mut self, expr: &Expr) -> Option<Result<HirExpr, String>> {
        let simple = |pat: &Pat| matches!(pat, Pat::Ident(_));
        let unannotated = |pat: &Pat| matches!(pat, Pat::Ident(binding) if binding.type_ann.is_none());
        match expr {
            Expr::Arrow(arrow)
                if arrow.params.iter().all(simple)
                    && arrow.params.iter().any(unannotated)
                    && !arrow.is_generator
                    && arrow.type_params.is_none() =>
            {
                let params = vec![HirType::JsValue; arrow.params.len()];
                Some(self.lower_contextual_arrow(arrow, &params, None))
            }
            Expr::Fn(function)
                if function.function.params.iter().all(|param| simple(&param.pat))
                    && function.function.params.iter().any(|param| unannotated(&param.pat))
                    && !function.function.is_generator
                    && function.function.type_params.is_none() =>
            {
                let params = vec![HirType::JsValue; function.function.params.len()];
                Some(self.lower_function_expression(function, Some((&params, None))))
            }
            _ => None,
        }
    }

    fn lower_recursive_function_expression(
        &mut self,
        outer_name: &str,
        expression: &swc_ecma_ast::FnExpr,
        annotated: Option<&HirType>,
        immutable: bool,
    ) -> Result<Option<(Symbol, HirType, HirExpr)>, String> {
        if !named_function_is_recursive(expression) {
            return Ok(None);
        }
        if expression.function.type_params.is_some() {
            return Ok(None);
        }
        let internal = expression
            .ident
            .as_ref()
            .expect("recursive named function expression")
            .sym
            .to_string();
        let arrow = function_expression_as_arrow(expression)?;
        let ty = if let Some(annotated) = annotated {
            annotated.clone()
        } else {
            let params = arrow
                .params
                .iter()
                .map(|parameter| {
                    lower_param(
                        parameter,
                        self.interfaces,
                        self.generic_interfaces,
                        false,
                        &HashMap::new(),
                    )
                    .map(|parameter| parameter.ty)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = match arrow.return_type.as_ref() {
                Some(annotation) => lower_ts_type(
                    &annotation.type_ann,
                    self.interfaces,
                    self.generic_interfaces,
                )?,
                // Unannotated: a body with no `return <value>` is void; one that returns values has the
                // implicit-`any` result TypeScript gives a recursive function without an annotation.
                None if !expression.function.is_async && !expression.function.is_generator => {
                    match expression.function.body.as_ref() {
                        Some(body) if function_body_returns_a_value(body) => HirType::Json,
                        _ => HirType::Void,
                    }
                }
                None => {
                    return Err("recursive local function values need a return annotation or an outer function type".to_string())
                }
            };
            // `function f(...xs)` calling itself: the self type keeps the rest parameter.
            match (params.split_last(), arrow.params.last()) {
                (Some((HirType::Array(element), fixed)), Some(Pat::Rest(_))) => HirType::CallableFunction(
                    fixed.to_vec(), HirOptionalMask::default(), Some(element.clone()), Box::new(result),
                ),
                _ => HirType::Function(params, Box::new(result)),
            }
        };
        let (params, ret) = match &ty {
            HirType::Function(params, ret) => (params.clone(), ret),
            HirType::CallableFunction(params, _, rest, ret) => (
                params.iter().cloned().chain(rest.iter().map(|element| HirType::Array(element.clone()))).collect(),
                ret,
            ),
            _ => return Err("recursive named function expression needs a function type".into()),
        };
        let hir_name = self.bind_decl_local(outer_name, ty.clone(), immutable);
        let saved_internal = (internal != outer_name)
            .then(|| self.bindings.get(&internal).cloned())
            .flatten();
        if internal != outer_name {
            self.bindings
                .entry(internal.clone())
                .or_default()
                .push(hir_name.clone());
        }
        let lowered = self.lower_function_expression(expression, Some((&params, Some(ret))));
        if internal != outer_name {
            if let Some(saved) = saved_internal {
                self.bindings.insert(internal, saved);
            } else {
                self.bindings.remove(&internal);
            }
        }
        let closure = self.coerce_to_declared(
            &ty,
            lowered?,
        )?;
        Ok(Some((
            hir_name.clone(),
            ty.clone(),
            HirExpr::RecursiveClosure(hir_name, ty, Box::new(closure)),
        )))
    }

    fn lower_arrow(&mut self, arrow: &swc_ecma_ast::ArrowExpr) -> Result<HirExpr, String> {
        let lowered = self.lower_arrow_unnamed(arrow)?;
        let lowered = mark_user_function(lowered, None, arrow.span, arrow.is_async, arrow.is_generator);
        Ok(name_function_value(lowered, function_expression_name(None, arrow.span), arrow.is_async, arrow.is_generator))
    }

    fn lower_arrow_unnamed(&mut self, arrow: &swc_ecma_ast::ArrowExpr) -> Result<HirExpr, String> {
        let sparse_mapping_result = self.sparse_mapping_result;
        self.sparse_mapping_result = false;
        let receiver = self.non_arrow_receiver.take();
        let saved_class_static_context = self.class_static_context;
        let saved_class_context = self.class_context.clone();
        let saved_unbound_this_context = self.unbound_this_context;
        let saved_active_non_arrow_this = self.active_non_arrow_this.clone();
        if arrow.type_params.is_some() {
            return Err("generic arrow functions are not supported yet".into());
        }
        let source_params = arrow
            .params
            .iter()
            .map(|param| {
                lower_param(
                    param,
                    self.interfaces,
                    self.generic_interfaces,
                    false,
                    &HashMap::new(),
                ).map(|mut lowered| {
                    lowered.ty = storage_parameter_type(param, lowered.ty);
                    if matches!(param, Pat::Assign(_)) {
                        lowered.ty = optional_parameter_type(lowered.ty);
                    }
                    lowered
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if arrow.is_generator {
            return self.lower_generator_arrow(arrow, source_params, None, receiver);
        }
        let declared_return = arrow
            .return_type
            .as_ref()
            .map(|ann| lower_ts_type(&ann.type_ann, self.interfaces, self.generic_interfaces))
            .transpose()?;

        let declared_return = declared_return.map(|ty| storage_return_type(arrow.span, ty));
        let saved_scope = self.scope.clone();
        let saved_source_scope = self.source_scope.clone();
        let saved_source_return = self.source_ret_type.clone();
        let saved_bindings = self.bindings.clone();
        let saved_sparse_arrays = self.sparse_arrays.clone();
        let saved_conservative_sparse_arrays = self.conservative_sparse_arrays.clone();
        let saved_sparse_array_functions = self.sparse_array_functions.clone();
        let saved_return = self.ret_type.clone();
        let saved_async_return = self.async_return;
        let result = self.with_function_control_flow(|lowerer| {
            lowerer.remember_source_return(arrow.span);
            let mut params = Vec::with_capacity(source_params.len() + usize::from(receiver.is_some()));
            if let Some((receiver, name)) = &receiver {
                lowerer.class_static_context = false;
                lowerer.class_context = None;
                lowerer.unbound_this_context = false;
                lowerer.active_non_arrow_this = Some((name.clone(), receiver.clone()));
                let physical = HirType::NonArrowReceiver(Box::new(receiver.clone()));
                lowerer.scope.insert(name.clone(), physical.clone());
                lowerer.bindings.entry("this".into()).or_default().push(name.clone());
                params.push(HirParam { name: name.clone(), ty: physical });
            }
            let mut any_reason = None;
            let mut destructuring = Vec::new();
            let json_iteration_callback = std::mem::take(&mut lowerer.native_iteration_callback)
                | std::mem::take(&mut lowerer.stored_arrow_initializer);
            for (pattern, param) in arrow.params.iter().zip(source_params) {
                // A callback parameter annotated `any`/`unknown` that the
                // body *mutates* receives a live JavaScript value, not a
                // JSON snapshot: a package hands the closure its own
                // mutable object (real trigger: immer's own
                // `produce(value, draft => { draft.x = ... })`, whose
                // `draft` is a Proxy). Typing it `JsValue` routes the
                // body's `.x` writes through `setDynamicProperty` on the
                // real handle instead of a `Json` snapshot's local
                // `JsonSet`, which never reaches the caller. A merely-read
                // `any` parameter (a callback that just consumes JSON data)
                // stays `Json`, so no existing callback changes shape.
                let untyped = !json_iteration_callback
                    && parameter_is_any_annotated(pattern)
                    && arrow_body_mutates(&param.name, arrow);
                let ty = if untyped && matches!(param.ty, HirType::Dynamic | HirType::Json) {
                    HirType::JsValue
                } else {
                    param.ty.clone()
                };
                if let Some(reason) = lowerer.any_catch_reason_parameter(&param.name, pattern, &arrow.body) {
                    any_reason = Some((param.name.clone(), reason.name.clone()));
                    params.push(reason);
                    continue;
                }
                let name = lowerer.bind_local(&param.name, ty.clone());
                lowerer.remember_source_parameter(&name, pattern);
                lowerer.mark_array_parameter(&name, &ty);
                if lowerer.promise_catch_parameter.as_ref() == Some(&param.name) {
                    lowerer.promise_catch_bindings.insert(name.clone());
                }
                if !matches!(pattern, Pat::Ident(_) | Pat::Rest(_)) {
                    destructuring.push((pattern, name.clone(), ty.clone()));
                }
                params.push(HirParam { name, ty });
            }
            let mut prefix = Vec::new();
            if let Some(binding) = params.iter()
                .find(|param| lowerer.promise_catch_bindings.contains(&param.name))
                .map(|param| param.name.clone())
            {
                prefix.extend(lowerer.snapshot_promise_rejection(&binding));
            }
            if let Some((source, reason)) = any_reason {
                prefix.push(lowerer.bind_any_catch_reason(&source, &reason)?);
            }
            for (pattern, name, ty) in destructuring {
                lowerer.lower_binding_pattern(pattern, HirExpr::Var(name), &ty, &mut prefix)?;
            }
            if arrow.is_async {
                lowerer.source_ret_type = lowerer.source_ret_type.take().map(|source| match source {
                    HirType::Promise(result) => *result,
                    other => other,
                });
            }
            let declared_async_result = if arrow.is_async {
                match &declared_return {
                    Some(HirType::Promise(result)) => Some(result.as_ref().clone()),
                    Some(other) => {
                        return Err(format!(
                            "async arrow return annotation must be Promise<T>, got {other:?}"
                        ))
                    }
                    None => None,
                }
            } else {
                None
            };
            // One-shot, taken regardless of `is_async` so it never leaks
            // into a nested arrow's own lowering -- only actually used
            // below when this arrow is a plain (non-async) callback with
            // no declared return annotation.
            let arrow_return_hint = lowerer.expected_arrow_return_hint.take();
            // `const g: () => Promise<any> = async () => 1`: the contextual `any` result boxes the value.
            let declared_async_result = declared_async_result.or_else(|| {
                (arrow.is_async && arrow_return_hint == Some(HirType::Json)).then_some(HirType::Json)
            });
            lowerer.async_return = arrow.is_async;
            lowerer.ret_type = declared_async_result
                .clone()
                .or_else(|| declared_return.clone())
                .or(arrow_return_hint)
                .unwrap_or(HirType::Dynamic);
            let (body, inferred_return) = match arrow.body.as_ref() {
                ArrowFunctionBody::Expr(expr) => {
                    // An implicit-return arrow (`(c) => c.text(...)`, no
                    // braces) is this same body's own tail return
                    // expression -- give it the identical hint
                    // `Stmt::Return` gets for the braced form, or a bare
                    // dynamic method call in tail position here defaults
                    // to the untyped JSON-snapshot path the exact same
                    // way.
                    let ret_type = lowerer.ret_type.clone();
                    if let Some(source) = lowerer.source_ret_type.clone().filter(|source| *source != ret_type) {
                        lowerer.validate_storage_source(expr, &source)?;
                    }
                    let mut expression = lowerer.lower_expr_with_expected_type(expr, Some(&ret_type))?;
                    if declared_return.is_none() && !arrow.is_async {
                        expression = lowerer.lower_inferred_array_literal(expression)?;
                    }
                    if sparse_mapping_result && declared_return.is_none() && !arrow.is_async {
                        expression = lowerer.lower_array_index_operand(expression)?;
                    }
                    // Keep `Bytes`: an arrow returning a buffer must hand the buffer type to its caller.
                    let mut inferred = lowerer.infer_expr_type_inner(&expression)?;
                    if arrow.is_async {
                        if let HirExpr::AwaitPromise(promise, resolved) = expression {
                            expression = *promise;
                            inferred = HirType::Promise(Box::new(resolved));
                        } else if let HirExpr::Await(promise) = expression {
                            expression = *promise;
                            inferred = HirType::Promise(Box::new(inferred));
                        }
                        let resolved = declared_async_result.clone().unwrap_or_else(|| {
                            if let HirType::Promise(inner) = &inferred {
                                inner.as_ref().clone()
                            } else {
                                inferred.clone()
                            }
                        });
                        expression = lowerer.coerce_user_value(&resolved, expression, arrow.span.lo)?;
                        if contains_await(&expression) {
                            expression = lowerer.coerce_to_declared(&resolved, expression)?;
                            inferred = HirType::Promise(Box::new(resolved));
                        } else {
                            let assimilates = matches!(
                                &inferred,
                                HirType::Promise(inner) if inner.as_ref() == &resolved
                            );
                            if !assimilates {
                                expression = lowerer.coerce_to_declared(&resolved, expression)?;
                            }
                            let resolve_type = HirType::Function(
                                vec![if assimilates {
                                    HirType::Promise(Box::new(resolved.clone()))
                                } else {
                                    resolved.clone()
                                }],
                                Box::new(HirType::Void),
                            );
                            let resolve_name =
                                format!("__thaw_async_arrow_resolve_{}", lowerer.next_binding);
                            lowerer.next_binding += 1;
                            let mut referenced = BTreeSet::new();
                            collect_referenced_bindings(&expression, &mut referenced);
                            let executor_captures = referenced
                                .into_iter()
                                .filter_map(|name| {
                                    lowerer.scope
                                        .get(&name)
                                        .cloned()
                                        .map(|ty| HirParam { name, ty })
                                })
                                .collect();
                            let executor = HirExpr::Lambda(
                                executor_captures,
                                vec![HirParam {
                                    name: resolve_name.clone(),
                                    ty: resolve_type,
                                }],
                                HirType::Void,
                                Box::new(HirExpr::Call(
                                    Box::new(HirExpr::Var(resolve_name)),
                                    vec![expression],
                                )),
                            );
                            expression = HirExpr::PromiseNew(
                                Box::new(executor),
                                resolved.clone(),
                                assimilates,
                                false,
                            );
                            inferred = HirType::Promise(Box::new(resolved));
                        }
                    } else if let Some(expected) = &declared_return {
                        expression = lowerer.coerce_user_value(expected, expression, arrow.span.lo)?;
                        expression = lowerer.coerce_to_declared(expected, expression)?;
                        inferred = lowerer.infer_expr_type_inner(&expression)?;
                    }
                    let body = if prefix.is_empty() {
                        expression
                    } else {
                        prefix.push(HirStmt::Return(Some(expression)));
                        HirExpr::Block(prefix)
                    };
                    (body, inferred)
                }
                ArrowFunctionBody::FunctionBody(block) => {
                    let mut stmts = prefix;
                    stmts.extend(lowerer.lower_stmts(&block.stmts)?);
                    if sparse_mapping_result && declared_return.is_none() {
                        lowerer.lower_sparse_mapping_returns(&mut stmts)?;
                    }
                    let saved_locals = lowerer.restore_body_locals(&stmts);
                    let mut inferred = lowerer.infer_return_type(&stmts)?;
                    if declared_return.is_none() && declared_async_result.is_none() {
                        lowerer.coerce_inferred_union_returns(&mut stmts, &mut inferred);
                    }
                    lowerer.scope = saved_locals;
                    if arrow.is_async {
                        let has_await = stmts.iter().any(stmt_contains_await);
                        let only_tail_awaits =
                            has_await && async_arrow_has_only_tail_await_returns(&stmts);
                        let resolved = declared_async_result.clone().unwrap_or(inferred);
                        if has_await && !only_tail_awaits {
                            (HirExpr::Block(stmts), HirType::Promise(Box::new(resolved)))
                        } else {
                            let assimilates = if only_tail_awaits {
                                stmts = strip_async_arrow_tail_awaits(stmts);
                                true
                            } else {
                                false
                            };
                            let resolve_type = HirType::Function(
                                if assimilates {
                                    vec![HirType::Promise(Box::new(resolved.clone()))]
                                } else if resolved == HirType::Void {
                                    Vec::new()
                                } else {
                                    vec![resolved.clone()]
                                },
                                Box::new(HirType::Void),
                            );
                            let resolve_name =
                                format!("__thaw_async_arrow_resolve_{}", lowerer.next_binding);
                            lowerer.next_binding += 1;
                            let mut executor_body =
                                rewrite_async_arrow_returns(stmts, &resolve_name, &resolved)?;
                            if resolved == HirType::Void && !assimilates {
                                executor_body.push(HirStmt::Expr(HirExpr::Call(
                                    Box::new(HirExpr::Var(resolve_name.clone())),
                                    Vec::new(),
                                )));
                            }
                            let executor_body = HirExpr::Block(executor_body);
                            let mut referenced = BTreeSet::new();
                            collect_referenced_bindings(&executor_body, &mut referenced);
                            let executor_captures = referenced
                                .into_iter()
                                .filter(|name| name != &resolve_name)
                                .filter_map(|name| {
                                    lowerer.scope
                                        .get(&name)
                                        .cloned()
                                        .map(|ty| HirParam { name, ty })
                                })
                                .collect();
                            let executor = HirExpr::Lambda(
                                executor_captures,
                                vec![HirParam {
                                    name: resolve_name,
                                    ty: resolve_type,
                                }],
                                HirType::Void,
                                Box::new(executor_body),
                            );
                            (
                                HirExpr::PromiseNew(
                                    Box::new(executor),
                                    resolved.clone(),
                                    assimilates,
                                    false,
                                ),
                                HirType::Promise(Box::new(resolved)),
                            )
                        }
                    } else {
                        (HirExpr::Block(stmts), inferred)
                    }
                }
            };
            // The storage plan marks a function-valued result `Dynamic`: the body says what it is.
            let return_type = declared_return
                .clone()
                .filter(|ty| *ty != HirType::Dynamic)
                .unwrap_or(inferred_return);
            let mut body = body;
            lowerer.prepend_referenced_promise_snapshots_expr(&params, &mut body);
            let mut referenced = BTreeSet::new();
            collect_referenced_bindings(&body, &mut referenced);
            if let Some((_, name)) = &receiver {
                if name == "__thaw_this" && !referenced.contains(name) {
                    params.retain(|param| &param.name != name);
                }
            }
            let captures = referenced
                .into_iter()
                // A nested ordinary function may reuse the hidden receiver name
                // from an outer function. Its own parameter wins over that
                // outer binding; a nested lexical arrow has no such parameter
                // and still captures the enclosing receiver.
                .filter(|name| !params.iter().any(|param| param.name == name.as_str()))
                .filter_map(|name| {
                    saved_scope
                        .get(&name)
                        .cloned()
                        .map(|ty| HirParam { name, ty })
                })
                .collect();
            Ok(callable_aware_closure(
                &arrow.params,
                HirExpr::Lambda(captures, params, return_type, Box::new(body)),
            ))
        });
        self.scope = saved_scope;
        self.source_scope = saved_source_scope;
        self.source_ret_type = saved_source_return;
        self.bindings = saved_bindings;
        self.sparse_arrays = saved_sparse_arrays;
        self.conservative_sparse_arrays = saved_conservative_sparse_arrays;
        self.sparse_array_functions = saved_sparse_array_functions;
        self.ret_type = saved_return;
        self.async_return = saved_async_return;
        self.class_static_context = saved_class_static_context;
        self.class_context = saved_class_context;
        self.unbound_this_context = saved_unbound_this_context;
        self.active_non_arrow_this = saved_active_non_arrow_this;
        result
    }

    fn lower_generator_arrow(
        &mut self,
        arrow: &swc_ecma_ast::ArrowExpr,
        source_params: Vec<HirParam>,
        inferred_return: Option<HirType>,
        receiver: Option<(HirType, Symbol)>,
    ) -> Result<HirExpr, String> {
        let ArrowFunctionBody::FunctionBody(block) = arrow.body.as_ref() else {
            return Err("generator function expression needs a body".into());
        };
        let declared_return = match inferred_return {
            Some(inferred) => inferred,
            None => lower_generator_return_type(
                arrow.is_async,
                &arrow.return_type,
                "<anonymous>",
                self.interfaces,
                self.generic_interfaces,
                &HashMap::new(),
                Some(block.stmts.as_slice()),
            )?,
        };
        let saved_scope = self.scope.clone();
        let saved_source_scope = self.source_scope.clone();
        let saved_source_return = self.source_ret_type.clone();
        let saved_bindings = self.bindings.clone();
        let saved_sparse_arrays = self.sparse_arrays.clone();
        let saved_conservative_sparse_arrays = self.conservative_sparse_arrays.clone();
        let saved_sparse_array_functions = self.sparse_array_functions.clone();
        let saved_return = self.ret_type.clone();
        let saved_async_return = self.async_return;
        let saved_generator_yields = self.generator_yields.clone();
        let saved_generator_finalizers = self.generator_finalizers.clone();
        let saved_class_static_context = self.class_static_context;
        let saved_class_context = self.class_context.clone();
        let saved_unbound_this_context = self.unbound_this_context;
        let saved_active_non_arrow_this = self.active_non_arrow_this.clone();
        let result = self.with_function_control_flow(|lowerer| {
            let mut params = Vec::with_capacity(source_params.len() + usize::from(receiver.is_some()));
            let mut body = Vec::new();
            if let Some((receiver, name)) = &receiver {
                lowerer.class_static_context = false;
                lowerer.class_context = None;
                lowerer.unbound_this_context = false;
                lowerer.active_non_arrow_this = Some((name.clone(), receiver.clone()));
                let physical = HirType::NonArrowReceiver(Box::new(receiver.clone()));
                lowerer.scope.insert(name.clone(), physical.clone());
                lowerer.bindings.entry("this".into()).or_default().push(name.clone());
                params.push(HirParam { name: name.clone(), ty: physical });
            }
            for (pattern, param) in arrow.params.iter().zip(source_params.clone()) {
                let name = lowerer.bind_local(&param.name, param.ty.clone());
                lowerer.mark_array_parameter(&name, &param.ty);
                if !matches!(pattern, Pat::Ident(_) | Pat::Rest(_)) {
                    lowerer.lower_binding_pattern(
                        pattern,
                        HirExpr::Var(name.clone()),
                        &param.ty,
                        &mut body,
                    )?;
                }
                params.push(HirParam { name, ty: param.ty });
            }
            lowerer.async_return = false;
            lowerer.ret_type = declared_return.clone();
            lower_function_statements(
                lowerer,
                &block.stmts,
                &declared_return,
                true,
                &mut body,
            )?;
            let expression = HirExpr::Block(body);
            let mut referenced = BTreeSet::new();
            collect_referenced_bindings(&expression, &mut referenced);
            if let Some((_, name)) = &receiver {
                if name == "__thaw_this" && !referenced.contains(name) {
                    params.retain(|param| &param.name != name);
                }
            }
            let captures = referenced
                .into_iter()
                // A nested ordinary function may reuse the hidden receiver name
                // from an outer function. Its own parameter wins over that
                // outer binding; a nested lexical arrow has no such parameter
                // and still captures the enclosing receiver.
                .filter(|name| !params.iter().any(|param| param.name == name.as_str()))
                .filter_map(|name| {
                    saved_scope
                        .get(&name)
                        .cloned()
                        .map(|ty| HirParam { name, ty })
                })
                .collect();
            Ok(HirExpr::Lambda(
                captures,
                params,
                declared_return.clone(),
                Box::new(expression),
            ))
        });
        let inferred_return = self.ret_type.clone();
        self.scope = saved_scope;
        self.source_scope = saved_source_scope;
        self.source_ret_type = saved_source_return;
        self.bindings = saved_bindings;
        self.sparse_arrays = saved_sparse_arrays;
        self.conservative_sparse_arrays = saved_conservative_sparse_arrays;
        self.sparse_array_functions = saved_sparse_array_functions;
        self.ret_type = saved_return;
        self.async_return = saved_async_return;
        self.generator_yields = saved_generator_yields;
        self.generator_finalizers = saved_generator_finalizers;
        self.class_static_context = saved_class_static_context;
        self.class_context = saved_class_context;
        self.unbound_this_context = saved_unbound_this_context;
        self.active_non_arrow_this = saved_active_non_arrow_this;
        if result.is_ok()
            && hir_type_contains_dynamic(&declared_return)
            && inferred_return != declared_return
        {
            return self.lower_generator_arrow(arrow, source_params, Some(inferred_return), receiver);
        }
        result.map(|closure| callable_aware_closure(&arrow.params, closure))
    }

    fn lower_generic_instantiation_expression(
        &mut self,
        instantiation: &swc_ecma_ast::TsInstantiation,
    ) -> Result<HirExpr, String> {
        let Expr::Ident(identifier) = instantiation.expr.as_ref() else {
            return Err(
                "generic instantiation expressions require a named top-level function".into(),
            );
        };
        let name = identifier.sym.to_string();
        let signature = self
            .signatures
            .get(&name)
            .ok_or_else(|| format!("unknown function `{name}` in instantiation expression"))?;
        if signature.generic_type_params.is_empty() {
            return Err(format!(
                "non-generic function `{name}` cannot be used in an instantiation expression"
            ));
        }
        let types = resolve_explicit_generic_type_tuple(
            signature,
            &instantiation.type_args.params,
            GenericMatchActuals::TypeOnly,
            self.interfaces,
            self.generic_interfaces,
        )?;
        for ty in &types {
            if !supports_generic_native_layout(ty) {
                return Err(format!(
                    "generic function `{name}` cannot specialize for native layout {ty:?}"
                ));
            }
        }
        let substitution = signature
            .generic_type_params
            .iter()
            .cloned()
            .zip(types.iter().cloned())
            .collect::<HashMap<_, _>>();
        let params = signature
            .generic_param_patterns
            .iter()
            .map(|pattern| instantiate_generic_pattern(pattern, &substitution))
            .collect::<Result<Vec<_>, _>>()?;
        let mut ret = resolve_ts_type_with_substitution(
            signature
                .generic_return_type
                .as_ref()
                .expect("generic instantiation return type"),
            &substitution,
            self.interfaces,
            self.generic_interfaces,
            &mut Vec::new(),
        )?;
        if signature.is_async && !matches!(ret, HirType::Promise(_)) {
            ret = HirType::Promise(Box::new(ret));
        }
        if let Some(constraints) = self.call_constraints {
            constraints
                .borrow_mut()
                .push(CallConstraint::Generic(name.clone(), types.clone()));
        }
        let specialized = specialized_generic_function_name(&name, &params, signature, &types);
        Ok(HirExpr::FunctionRef(specialized, params, ret))
    }

    fn lower_stored_generic_arrow(
        &mut self,
        name: &str,
        arrow: &swc_ecma_ast::ArrowExpr,
        parameter_types: &[HirType],
        expected_return: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        let Some(internal) = self.generic_arrow_self_names.get(name).cloned() else {
            let signature = self.generic_arrow_signature(arrow)?;
            let concrete = infer_generic_type_tuple(&signature, parameter_types,
                self.interfaces, self.generic_interfaces, expected_return)?;
            let receiver = self.specialized_generic_receiver(name, &signature, &concrete)?;
            let previous = std::mem::replace(&mut self.non_arrow_receiver, receiver.map(|ty| (ty, "__thaw_this".into())));
            let closure = self.lower_contextual_arrow(arrow, parameter_types, expected_return);
            self.non_arrow_receiver = previous;
            let closure = closure?;
            return Ok(if self.generic_non_arrow_names.contains(name) {
                HirExpr::NonArrowFunction(Box::new(closure))
            } else {
                closure
            });
        };
        let signature = self.generic_arrow_signature(arrow)?;
        let concrete_types = infer_generic_type_tuple(
            &signature,
            parameter_types,
            self.interfaces,
            self.generic_interfaces,
            expected_return,
        )?;
        let substitution = signature.generic_type_params.iter().cloned()
            .zip(concrete_types.iter().cloned()).collect::<HashMap<_, _>>();
        let specialized_parameters = signature.generic_param_patterns.iter().enumerate()
            .map(|(index, pattern)| {
                let ty = instantiate_generic_pattern(pattern, &substitution)?;
                Ok(if signature.generic_param_optional[index] {
                    optional_parameter_type(ty)
                } else {
                    ty
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let return_type =
            if let Some(expected) = expected_return.filter(|ty| **ty != HirType::Dynamic) {
                expected.clone()
            } else {
                let declared = signature.generic_return_type.as_ref().ok_or_else(|| {
                    format!("recursive generic local function `{name}` needs a return annotation")
                })?;
                let substitution = signature
                    .generic_type_params
                    .iter()
                    .cloned()
                    .zip(concrete_types.iter().cloned())
                    .collect::<HashMap<_, _>>();
                resolve_ts_type_with_substitution(
                    declared,
                    &substitution,
                    self.interfaces,
                    self.generic_interfaces,
                    &mut Vec::new(),
                )?
        };
        let receiver = self.specialized_generic_receiver(name, &signature, &concrete_types)?;
        let has_rest = matches!(arrow.params.last(), Some(Pat::Rest(_)));
        let rest = has_rest.then(|| match specialized_parameters.last() {
            Some(HirType::Array(element)) => Box::new(element.as_ref().clone()),
            _ => Box::new(HirType::Dynamic),
        });
        let callable_fixed_count = specialized_parameters.len() - usize::from(has_rest);
        let callable_parameters = &specialized_parameters[..callable_fixed_count];
        let callable_optional = &signature.generic_param_optional[..callable_fixed_count];
        let self_type = if rest.is_some()
            || callable_optional.iter().any(|optional| *optional)
        {
            HirType::CallableFunction(
                callable_parameters.to_vec(),
                optional_parameter_mask(callable_optional),
                rest,
                Box::new(return_type),
            )
        } else {
            HirType::Function(callable_parameters.to_vec(), Box::new(return_type))
        };
        let self_name = format!("__thaw_recursive_generic_{}", self.next_binding);
        self.next_binding += 1;
        let saved_binding = self.bindings.get(&internal).cloned();
        self.scope.insert(self_name.clone(), self_type.clone());
        self.bindings
            .entry(internal.clone())
            .or_default()
            .push(self_name.clone());
        let previous = std::mem::replace(&mut self.non_arrow_receiver, receiver.map(|ty| (ty, "__thaw_this".into())));
        let lowered = self.lower_contextual_arrow(arrow, &specialized_parameters, expected_return);
        self.non_arrow_receiver = previous;
        self.scope.remove(&self_name);
        if let Some(saved) = saved_binding {
            self.bindings.insert(internal.clone(), saved);
        } else {
            self.bindings.remove(&internal);
        }
        lowered.map(|closure| {
            let closure = if self.generic_non_arrow_names.contains(name) {
                HirExpr::NonArrowFunction(Box::new(closure))
            } else {
                closure
            };
            HirExpr::RecursiveClosure(self_name, self_type, Box::new(closure))
        })
    }

    fn lower_contextual_arrow(
        &mut self,
        arrow: &swc_ecma_ast::ArrowExpr,
        parameter_types: &[HirType],
        expected_return: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        let lowered = self.lower_contextual_arrow_unnamed(arrow, parameter_types, expected_return)?;
        if split_named_function(&lowered).is_some() {
            return Ok(lowered);
        }
        let lowered = mark_user_function(lowered, None, arrow.span, arrow.is_async, arrow.is_generator);
        Ok(name_function_value(lowered, function_expression_name(None, arrow.span), arrow.is_async, arrow.is_generator))
    }

    fn lower_contextual_arrow_unnamed(
        &mut self,
        arrow: &swc_ecma_ast::ArrowExpr,
        parameter_types: &[HirType],
        expected_return: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        if arrow.params.len() > parameter_types.len() {
            return Err(format!(
                "contextual callback accepts at most {} parameter(s), got {}",
                parameter_types.len(),
                arrow.params.len()
            ));
        }
        if arrow.is_generator {
            let mut contextual = arrow.clone();
            for (parameter, ty) in contextual.params.iter_mut().zip(parameter_types) {
                let annotation = parameter_annotation_mut(parameter)
                    .ok_or("unsupported contextual generator parameter pattern")?;
                if annotation.as_ref().is_none_or(|annotation| {
                    lower_ts_type(&annotation.type_ann, self.interfaces, self.generic_interfaces)
                        .is_ok_and(|annotated| object_width_subset(&annotated, ty))
                }) {
                    *annotation = Some(Box::new(swc_ecma_ast::TsTypeAnn {
                        span: swc_common::DUMMY_SP,
                        type_ann: Box::new(hir_type_as_ts_type(ty)?),
                    }));
                }
            }
            return self.lower_arrow(&contextual);
        }
        if arrow.is_async {
            if let (Some(annotation), Some(expected)) = (&arrow.return_type, expected_return) {
                let declared = lower_ts_type(
                    &annotation.type_ann,
                    self.interfaces,
                    self.generic_interfaces,
                )?;
                let contextual = match expected {
                    HirType::Promise(_) => expected.clone(),
                    other => HirType::Promise(Box::new(other.clone())),
                };
                let contextual_inner = match &contextual {
                    HirType::Promise(inner) => inner.as_ref(),
                    other => other,
                };
                if !callback_return_accepts_any(contextual_inner)
                    && !callable_return_compatible(&contextual, &declared)
                {
                    return Err(format!(
                        "contextual callback declares return type {declared:?}, expected {contextual:?}"
                    ));
                }
            }
            let mut contextual = arrow.clone();
            for (parameter, ty) in contextual.params.iter_mut().zip(parameter_types) {
                let annotation = parameter_annotation_mut(parameter)
                    .ok_or("unsupported contextual async arrow parameter pattern")?;
                if annotation.as_ref().is_none_or(|annotation| {
                    matches!(
                        annotation.type_ann.as_ref(),
                        TsType::TsKeywordType(keyword)
                            if keyword.kind == TsKeywordTypeKind::TsAnyKeyword
                    ) || lower_ts_type(&annotation.type_ann, self.interfaces, self.generic_interfaces)
                        .is_ok_and(|annotated| object_width_subset(&annotated, ty))
                }) {
                    *annotation = Some(Box::new(swc_ecma_ast::TsTypeAnn {
                        span: swc_common::DUMMY_SP,
                        type_ann: Box::new(hir_type_as_ts_type(ty)?),
                    }));
                }
            }
            for ty in parameter_types.iter().skip(contextual.params.len()) {
                let name = format!("__thaw_unused_{}", self.next_binding);
                self.next_binding += 1;
                contextual.params.push(Pat::Ident(swc_ecma_ast::BindingIdent {
                    id: swc_ecma_ast::Ident::new_no_ctxt(
                        name.into(),
                        swc_common::DUMMY_SP,
                    ),
                    type_ann: Some(Box::new(swc_ecma_ast::TsTypeAnn {
                        span: swc_common::DUMMY_SP,
                        type_ann: Box::new(hir_type_as_ts_type(ty)?),
                    })),
                }));
            }
            if contextual.return_type.is_none() {
                if let Some(expected) = expected_return {
                    self.expected_arrow_return_hint = Some(match expected {
                        HirType::Promise(resolved) => resolved.as_ref().clone(),
                        other => other.clone(),
                    });
                }
            }
            return self.lower_arrow(&contextual);
        }
        let generic_return = if let Some(type_params) = &arrow.type_params {
            validate_trailing_type_parameter_defaults(
                "generic arrow function",
                "<anonymous>",
                type_params,
            )?;
            let generic_type_params = type_params
                .params
                .iter()
                .map(|parameter| parameter.name.sym.to_string())
                .collect::<Vec<_>>();
            let substitutions = generic_type_params
                .iter()
                .map(|name| (name.clone(), GenericTypePattern::Variable(name.clone())))
                .collect::<HashMap<_, _>>();
            let generic_param_patterns = arrow
                .params
                .iter()
                .map(|parameter| {
                    let Pat::Ident(binding) = parameter else {
                        return Err(
                            "generic contextual arrows require identifier parameters".into()
                        );
                    };
                    let annotation = binding
                        .type_ann
                        .as_ref()
                        .ok_or("generic contextual arrow parameters need type annotations")?;
                    generic_type_pattern(
                        &annotation.type_ann,
                        &substitutions,
                        self.interfaces,
                        self.generic_interfaces,
                        &mut Vec::new(),
                    )
                })
                .collect::<Result<Vec<_>, String>>()?;
            let signature = FnSignature {
                        public_overloads: Vec::new(),
                params: Vec::new(),
                variadic: None,
                native_rest: None,
                abstract_class_constructor: false,
                ret: HirType::Dynamic,
                is_async: false,
                returns_sparse_array: false,
                uses_this: false,
                generic_this_pattern: None,
                is_extern: false,
                source_range: (arrow.span.lo.0, arrow.span.hi.0),
                source_length: None,
                accessor_owner: None,
                generic_type_params,
                generic_type_constraints: type_params
                    .params
                    .iter()
                    .map(|parameter| parameter.constraint.clone())
                    .collect(),
                generic_type_defaults: type_params
                    .params
                    .iter()
                    .map(|parameter| parameter.default.clone())
                    .collect(),
                generic_param_patterns,
                generic_param_optional: arrow
                    .params
                    .iter()
                    .map(
                        |parameter| matches!(parameter, Pat::Ident(binding) if binding.id.optional),
                    )
                    .collect(),
                generic_return_type: arrow
                    .return_type
                    .as_ref()
                    .map(|annotation| annotation.type_ann.clone()),
                generic_return_pattern: None,
                source_omittable: source_omission_mask(&arrow.params, 0),
                type_predicate: None,
            };
            let types = infer_generic_type_tuple(
                &signature,
                parameter_types,
                self.interfaces,
                self.generic_interfaces,
                None,
            )?;
            let substitution = signature
                .generic_type_params
                .iter()
                .cloned()
                .zip(types)
                .collect::<HashMap<_, _>>();
            arrow
                .return_type
                .as_ref()
                .map(|annotation| {
                    resolve_ts_type_with_substitution(
                        &annotation.type_ann,
                        &substitution,
                        self.interfaces,
                        self.generic_interfaces,
                        &mut Vec::new(),
                    )
                })
                .transpose()?
        } else {
            None
        };
        if let (Some(declared), Some(contextual)) = (&generic_return, expected_return) {
            if contextual != &HirType::Dynamic && declared != contextual {
                return Err(format!(
                    "generic callback declares return type {declared:?}, expected {contextual:?}"
                ));
            }
        }
        let contextual_return = generic_return.as_ref().or(expected_return);
        let annotated_return = if arrow.type_params.is_none() {
            arrow
                .return_type
                .as_ref()
                .map(|annotation| {
                    lower_ts_type(
                        &annotation.type_ann,
                        self.interfaces,
                        self.generic_interfaces,
                    )
                })
                .transpose()?
        } else {
            None
        };
        if let (Some(annotated), Some(contextual)) = (&annotated_return, contextual_return) {
            if !callback_return_accepts_any(contextual)
                && !callable_return_compatible(contextual, annotated)
            {
                return Err(format!(
                    "contextual callback declares return type {annotated:?}, expected {contextual:?}"
                ));
            }
        }
        let source_return = annotated_return
            .as_ref()
            .or(contextual_return)
            .cloned();
        let physical_return = source_return
            .as_ref()
            .map(|ty| {
                if contextual_return == Some(&HirType::Void) {
                    HirType::Void
                } else if self.stored_arrow_initializer {
                    ty.clone()
                } else {
                    storage_return_type(arrow.span, ty.clone())
                }
            });
        let expected_return = physical_return.as_ref();
        let declared_parameter_types = if arrow.type_params.is_none() {
            arrow
                .params
                .iter()
                .zip(parameter_types)
                .map(|(parameter, contextual)| {
                    if matches!(parameter, Pat::Assign(_)) {
                        // A live `any` slot already carries `undefined`; wrapping it as `Optional(JsValue)` would
                        // hand the native-callback wrapper a tagged type it decodes as always absent.
                        if *contextual == HirType::JsValue {
                            return Ok(HirType::JsValue);
                        }
                        return Ok(optional_parameter_type(contextual.clone()));
                    }
                    let annotation = match parameter {
                        Pat::Ident(binding) => binding.type_ann.as_ref(),
                        Pat::Rest(rest) => rest.type_ann.as_ref(),
                        Pat::Assign(assignment) => match assignment.left.as_ref() {
                            Pat::Ident(binding) => binding.type_ann.as_ref(),
                            _ => None,
                        },
                        _ => None,
                    };
                    // `(...args)` in an `any` slot collects the arguments; the slot's own type is one of them.
                    if annotation.is_none()
                        && matches!(parameter, Pat::Rest(_))
                        && matches!(contextual, HirType::Dynamic | HirType::Json | HirType::JsValue)
                    {
                        return Ok(HirType::Array(Box::new(HirType::Json)));
                    }
                    let ty = annotation.map_or_else(
                        || Ok(contextual.clone()),
                        |annotation| {
                            if matches!(
                                annotation.type_ann.as_ref(),
                                TsType::TsKeywordType(keyword)
                                    if keyword.kind == TsKeywordTypeKind::TsAnyKeyword
                            ) {
                                return Ok(contextual.clone());
                            }
                            lower_ts_type(
                                &annotation.type_ann,
                                self.interfaces,
                                self.generic_interfaces,
                            )
                        },
                    )?;
                    Ok(if matches!(parameter, Pat::Ident(binding) if binding.id.optional) {
                        optional_parameter_type(ty)
                    } else { ty })
                })
                .chain(parameter_types.iter().skip(arrow.params.len()).cloned().map(Ok))
                .collect::<Result<Vec<_>, String>>()?
        } else {
            parameter_types.to_vec()
        };
        // The callback's *declared* (contextual) parameter types, before the
        // arrow's own annotations are substituted in. Used below to decide
        // whether a mutated parameter really is handed over as a live JS
        // value (a dynamic/`any` slot) or as a native object.
        let expected_parameter_types = parameter_types.to_vec();
        let json_iteration_callback = std::mem::take(&mut self.native_iteration_callback)
            | std::mem::take(&mut self.stored_arrow_initializer);
        let parameter_types = declared_parameter_types.as_slice();
        let sparse_mapping_result = self.sparse_mapping_result;
        self.sparse_mapping_result = false;
        let receiver = self.non_arrow_receiver.take();
        let saved_class_static_context = self.class_static_context;
        let saved_class_context = self.class_context.clone();
        let saved_unbound_this_context = self.unbound_this_context;
        let saved_active_non_arrow_this = self.active_non_arrow_this.clone();
        let saved_scope = self.scope.clone();
        let saved_source_scope = self.source_scope.clone();
        let saved_source_return = self.source_ret_type.clone();
        let saved_bindings = self.bindings.clone();
        let saved_sparse_arrays = self.sparse_arrays.clone();
        let saved_conservative_sparse_arrays = self.conservative_sparse_arrays.clone();
        let saved_sparse_array_functions = self.sparse_array_functions.clone();
        let saved_return = self.ret_type.clone();
        let saved_async_return = self.async_return;
        let result = self.with_function_control_flow(|lowerer| {
            lowerer.remember_source_return(arrow.span);
            if lowerer.source_ret_type.is_none() {
                lowerer.source_ret_type = source_return.clone();
            }
            let mut params = Vec::with_capacity(parameter_types.len() + usize::from(receiver.is_some()));
            if let Some((receiver, name)) = &receiver {
                lowerer.class_static_context = false;
                lowerer.class_context = None;
                lowerer.unbound_this_context = false;
                lowerer.active_non_arrow_this = Some((name.clone(), receiver.clone()));
                let physical = HirType::NonArrowReceiver(Box::new(receiver.clone()));
                lowerer.scope.insert(name.clone(), physical.clone());
                lowerer.bindings.entry("this".into()).or_default().push(name.clone());
                params.push(HirParam { name: name.clone(), ty: physical });
            }
            let mut any_reason = None;
            let mut destructuring = Vec::new();
            for (index, (pat, ty)) in arrow.params.iter().zip(parameter_types).enumerate() {
                let source_name = match pat {
                    Pat::Ident(binding) => binding.id.sym.to_string(),
                    Pat::Assign(assignment) => match assignment.left.as_ref() {
                        Pat::Ident(binding) => binding.id.sym.to_string(),
                        _ => {
                            return Err(
                                "default callback parameters require an identifier binding".into()
                            )
                        }
                    },
                    Pat::Rest(rest) => match rest.arg.as_ref() {
                        Pat::Ident(binding) => binding.id.sym.to_string(),
                        _ => {
                            return Err(
                                "rest callback parameters require an identifier binding".into()
                            )
                        }
                    },
                    Pat::Object(pattern) => format!("__thaw_param_{}", pattern.span.lo.0),
                    Pat::Array(pattern) => format!("__thaw_param_{}", pattern.span.lo.0),
                    _ => return Err("unsupported Promise callback parameter pattern".into()),
                };
                // A contextual callback parameter that decodes as a JSON
                // value-copy snapshot (`compile_json_value_to_native`,
                // json_bridge/decoding.rs) gets retyped to a live `JsValue`
                // handle when the body mutates it directly -- the same
                // reasoning as `lower_arrow`'s own any/unannotated-only
                // override (real trigger there: immer's `draft => { draft.x
                // = ... }`), but also covering an explicit `Dictionary`/
                // `Object` annotation, not just `any`/unannotated. Real-world
                // Proxy handlers are object-literal methods, not arrows (`{
                // set(obj, prop, value) { obj[prop] = value * 2; } }`),
                // lowered here (via `lower_object_function`'s synthesized
                // arrow) rather than through `lower_arrow` -- and the
                // parameter is routinely given a concrete annotation like
                // `Record<string, number>` (-> `Dictionary`), not `any`, so
                // `lower_arrow`'s narrower any-annotated gate would never
                // have caught this. The `Dictionary`/`Object` branch requires
                // an *explicit* source annotation, unlike `Dynamic`/`Json`:
                // `lower_object_function`'s own synthesized, unannotated
                // `this`-receiver parameter for an object-literal accessor
                // (`get`/`set` methods referencing `this`) is also `Object`-
                // typed and its body also "mutates" it (`this.value = ...`
                // rewrites to an assignment on that receiver) -- retyping
                // *that* internal placeholder to `JsValue` breaks the
                // accessor's own closure ABI (confirmed by a real LLVM
                // module-verification failure, `compiles_object_literal_
                // accessors`). Requiring a real annotation excludes it, since
                // it's purely contextually inferred, never user-annotated.
                let is_annotated_dictionary_or_object = matches!(
                    ty,
                    HirType::Dictionary(_) | HirType::Object(_)
                ) && parameter_has_explicit_type_annotation(pat);
                // Only retype a mutated parameter when the *caller* really
                // hands a live JS value. Two cases retype: a dynamic/`any`
                // slot (a JSON snapshot that must be written back live), and
                // an object-literal method whose declared type came from its
                // own annotation (a JS-side handler like a `Proxy` trap).
                // An *arrow argument* whose annotation was overridden by a
                // concrete native callback type (e.g. `createServer`'s
                // `ServerResponse`) is passed a native object that supports
                // field assignment directly -- retyping it to `JsValue`
                // would change the callback ABI and crash.
                let expected_index = expected_parameter_types.get(index);
                let expected_is_dynamic = expected_index.is_none_or(|expected| {
                    matches!(
                        expected,
                        HirType::Dynamic | HirType::Json | HirType::JsValue
                    )
                });
                let expected_matches_declared = expected_index == parameter_types.get(index);
                let allow_mutation_retype = expected_is_dynamic || expected_matches_declared;
                let ty = if allow_mutation_retype
                    && !(json_iteration_callback && matches!(ty, HirType::Dynamic | HirType::Json))
                    && (matches!(ty, HirType::Dynamic | HirType::Json)
                        || is_annotated_dictionary_or_object)
                    && arrow_body_mutates(&source_name, arrow)
                {
                    HirType::JsValue
                } else if let Some(supplied) = expected_index
                    .filter(|supplied| object_width_subset(ty, supplied))
                {
                    // The annotation names only some of the fields the caller supplies
                    // (width subtyping by name): lower the parameter at the supplied type.
                    // The value keeps its one physical layout, so reads and writes through
                    // the narrower annotation reach the original object.
                    supplied.clone()
                } else {
                    ty.clone()
                };
                let ty = if is_js_function_value_slot(pat.span()) {
                    storage_parameter_type(pat, ty)
                } else {
                    ty
                };
                if let Some(reason) = lowerer.any_catch_reason_parameter(&source_name, pat, &arrow.body) {
                    any_reason = Some((source_name.clone(), reason.name.clone()));
                    params.push(reason);
                    continue;
                }
                let name = lowerer.bind_local(&source_name, ty.clone());
                lowerer.remember_source_parameter(&name, pat);
                lowerer.mark_array_parameter(&name, &ty);
                if lowerer.promise_catch_parameter.as_deref() == Some(source_name.as_str()) {
                    lowerer.promise_catch_bindings.insert(name.clone());
                }
                if !matches!(pat, Pat::Ident(_) | Pat::Rest(_)) {
                    destructuring.push((pat, name.clone(), ty.clone()));
                }
                params.push(HirParam {
                    name,
                    ty,
                });
            }
            for ty in parameter_types.iter().skip(arrow.params.len()) {
                let name = format!("__thaw_unused_{}", lowerer.next_binding);
                lowerer.next_binding += 1;
                params.push(HirParam {
                    name,
                    ty: ty.clone(),
                });
            }
            let mut prefix = Vec::new();
            if let Some(binding) = params.iter()
                .find(|param| lowerer.promise_catch_bindings.contains(&param.name))
                .map(|param| param.name.clone())
            {
                prefix.extend(lowerer.snapshot_promise_rejection(&binding));
            }
            if let Some((source, reason)) = any_reason {
                prefix.push(lowerer.bind_any_catch_reason(&source, &reason)?);
            }
            for (pattern, name, ty) in destructuring {
                lowerer.lower_binding_pattern(pattern, HirExpr::Var(name), &ty, &mut prefix)?;
            }
            lowerer.async_return = arrow.is_async;
            lowerer.ret_type = expected_return.cloned().unwrap_or(HirType::Dynamic);
            let (body, inferred) = match arrow.body.as_ref() {
                ArrowFunctionBody::Expr(expr) => {
                    let expression = if let Some(expected) = expected_return {
                        let expression = lowerer.lower_expr_with_expected_type(expr, Some(expected))?;
                        if matches!(expected, HirType::Void | HirType::JsValue) {
                            expression
                        } else {
                            lowerer.coerce_to_declared(expected, expression)?
                        }
                    } else {
                        lowerer.lower_expr(expr)?
                    };
                    let expression = if sparse_mapping_result && expected_return.is_none() {
                        lowerer.lower_array_index_operand(expression)?
                    } else {
                        expression
                    };
                    let expression = if expected_return.is_none() {
                        lowerer.lower_inferred_array_literal(expression)?
                    } else {
                        expression
                    };
                    let inferred = lowerer.infer_expr_type_inner(&expression)?;
                    // A tuple literal infers as an array; `expect_type` knows it satisfies the tuple.
                    let inferred = match expected_return {
                        Some(expected)
                            if inferred != *expected
                                && lowerer.expect_type(expected, &expression, "arrow return").is_ok() =>
                        {
                            expected.clone()
                        }
                        _ => inferred,
                    };
                    if expected_return == Some(&HirType::Void)
                        || (inferred == HirType::Void && !prefix.is_empty())
                    {
                        prefix.push(HirStmt::Expr(expression));
                        (HirExpr::Block(prefix), HirType::Void)
                    } else {
                    let body = if prefix.is_empty() {
                        expression
                    } else {
                        prefix.push(HirStmt::Return(Some(expression)));
                        HirExpr::Block(prefix)
                    };
                    (body, inferred)
                    }
                }
                ArrowFunctionBody::FunctionBody(block) => {
                    let mut stmts = prefix;
                    stmts.extend(lowerer.lower_stmts(&block.stmts)?);
                    if sparse_mapping_result && expected_return.is_none() {
                        lowerer.lower_sparse_mapping_returns(&mut stmts)?;
                    }
                    let saved_locals = lowerer.restore_body_locals(&stmts);
                    let mut inferred = lowerer.infer_return_type(&stmts)?;
                    if expected_return.is_none() {
                        lowerer.coerce_inferred_union_returns(&mut stmts, &mut inferred);
                    }
                    lowerer.scope = saved_locals;
                    // A body without a value `return` satisfies an `any` result: it yields `undefined`.
                    if inferred == HirType::Void && expected_return == Some(&HirType::Json) {
                        if !ast_block_terminates(&block.stmts) {
                            let undefined = lowerer.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?;
                            stmts.push(HirStmt::Return(Some(undefined)));
                        }
                        inferred = HirType::Json;
                    }
                    // A body that always throws has no `return`, so it infers
                    // `Void`, but it satisfies any declared return type.
                    if inferred == HirType::Void
                        && expected_return.is_some_and(|expected| *expected != HirType::Void)
                        && ast_block_terminates(&block.stmts)
                    {
                        inferred = expected_return.cloned().unwrap_or(inferred);
                    }
                    // As for an expression body: tuple literals infer as arrays but satisfy
                    // the declared tuple return.
                    if let Some(expected) = expected_return.filter(|expected| inferred != **expected) {
                        let mut values = Vec::new();
                        collect_return_values(&stmts, &mut values, &mut false);
                        if !values.is_empty()
                            && values.iter().all(|value| lowerer.expect_type(expected, value, "arrow return").is_ok())
                        {
                            inferred = expected.clone();
                        }
                    }
                    (HirExpr::Block(stmts), inferred)
                }
            };
            if let Some(expected) = expected_return {
                if inferred != *expected
                    && inferred != HirType::Dynamic
                    && *expected != HirType::JsValue
                {
                    return Err(format!(
                        "Promise callback returns {inferred:?}, expected {expected:?}"
                    ));
                }
            }
            let ret = match expected_return {
                Some(HirType::JsValue) if inferred != HirType::Dynamic => inferred,
                Some(expected) => expected.clone(),
                None => inferred,
            };
            let mut body = body;
            lowerer.prepend_referenced_promise_snapshots_expr(&params, &mut body);
            let mut referenced = BTreeSet::new();
            collect_referenced_bindings(&body, &mut referenced);
            if let Some((_, name)) = &receiver {
                if name == "__thaw_this" && !referenced.contains(name) {
                    params.retain(|param| &param.name != name);
                }
            }
            let captures = referenced
                .into_iter()
                // A nested ordinary function may reuse the hidden receiver name
                // from an outer function. Its own parameter wins over that
                // outer binding; a nested lexical arrow has no such parameter
                // and still captures the enclosing receiver.
                .filter(|name| !params.iter().any(|param| param.name == name.as_str()))
                .filter_map(|name| {
                    saved_scope
                        .get(&name)
                        .cloned()
                        .map(|ty| HirParam { name, ty })
                })
                .collect();
            Ok(callable_aware_closure(
                &arrow.params,
                HirExpr::Lambda(captures, params, ret, Box::new(body)),
            ))
        });
        self.scope = saved_scope;
        self.source_scope = saved_source_scope;
        self.source_ret_type = saved_source_return;
        self.bindings = saved_bindings;
        self.sparse_arrays = saved_sparse_arrays;
        self.conservative_sparse_arrays = saved_conservative_sparse_arrays;
        self.sparse_array_functions = saved_sparse_array_functions;
        self.ret_type = saved_return;
        self.async_return = saved_async_return;
        self.class_static_context = saved_class_static_context;
        self.class_context = saved_class_context;
        self.unbound_this_context = saved_unbound_this_context;
        self.active_non_arrow_this = saved_active_non_arrow_this;
        result
    }
}

/// A JavaScript arrow's own logical type is a `CallableFunction` when source
/// syntax carries optional/default or rest parameters -- the flattened trailing
/// `Array(element)` parameter is only its *native* ABI, produced by
/// `lower_param` packing `Pat::Rest`. When an arrow is lowered without a
/// declared callback type to carry that distinction (the bare call site
/// of `lower_expr`, e.g. a `callDynamicMethod` argument object's own
/// field -- unlike a typed Fallback signature slot, which reaches
/// `coerce_to_declared`'s `CallableFunction` branch and is wrapped there),
/// the rest would otherwise disappear into a plain `Function([Array(..)])`.
/// A native-to-JS callback adapter built from that fixed type then passes
/// each real JS argument through positionally instead of collecting the
/// trailing ones into the array the native ABI expects -- the callback
/// reads an uninitialized array (real trigger: `new Widget().use({
/// renderer: { heading(...args) { ... } } })`, the modern marked API,
/// where the class method call is compiled through the untyped
/// `callDynamicMethod` JSON path). Re-tagging the closure's own inferred
/// type here keeps `has_rest` intact through every downstream consumer
/// (`compile_json_object_set_native_with_undefined`'s `CallableFunction`
/// arm, `compile_register_native_callback_from_closure_with_rest`).
fn callable_aware_closure(source_parameters: &[Pat], closure: HirExpr) -> HirExpr {
    let HirExpr::Lambda(_, params, ret, _) = &closure else {
        return closure;
    };
    let has_rest = matches!(source_parameters.last(), Some(Pat::Rest(_)));
    let (fixed, rest) = if has_rest {
        let Some((last, fixed)) = params.split_last() else { return closure };
        let HirType::Array(element) = &last.ty else { return closure };
        (fixed, Some(element.clone()))
    } else {
        (params.as_slice(), None)
    };
    let private_receiver = fixed.first().is_some_and(|param|
        param.name != "__thaw_this" && matches!(param.ty, HirType::NonArrowReceiver(_)));
    let receiver_offset = usize::from(private_receiver || fixed.first().is_some_and(|param| param.name == "__thaw_this"));
    let visible_fixed = &fixed[usize::from(!private_receiver && receiver_offset == 1)..];
    let source_fixed = if has_rest {
        &source_parameters[..source_parameters.len() - 1]
    } else {
        source_parameters
    };
    let mut optional = vec![false; usize::from(private_receiver)];
    optional.extend(source_fixed
        .iter()
        .map(pattern_is_omittable)
        .collect::<Vec<_>>());
    if !has_rest && !optional.iter().any(|optional| *optional) {
        return closure;
    }
    let callable = HirType::CallableFunction(
        if private_receiver { fixed.iter().map(|parameter| parameter.ty.clone()).collect() }
        else { visible_fixed.iter().map(|parameter| parameter.ty.clone()).collect() },
        optional_parameter_mask(&optional),
        rest,
        Box::new(ret.clone()),
    );
    HirExpr::TypedClosure(callable, Box::new(closure))
}

/// Whether an arrow/function body mutates the parameter `name` -- a direct
/// assignment to one of its members (`draft.x = ...`, `draft[i] = ...`), a
/// mutating method call on it (`draft.push(...)`, `draft.set(...)`), or
/// `++`/`--`/`delete` on a member. Such a parameter must be a *live*
/// `JsValue` so the mutation reaches the real object (immer's Proxy draft);
/// a merely-read parameter keeps its `Json` snapshot shape.
fn arrow_body_mutates(name: &str, arrow: &swc_ecma_ast::ArrowExpr) -> bool {
    use swc_ecma_visit::{Visit, VisitWith};

    struct Finder<'a> {
        name: &'a str,
        mutated: bool,
    }

    /// The base identifier of a member/assignment target chain
    /// (`a.b[c]` -> `Some("a")`), following the object side down.
    fn root_ident(expr: &swc_ecma_ast::Expr) -> Option<&str> {
        match expr {
            swc_ecma_ast::Expr::Ident(ident) => Some(ident.sym.as_ref()),
            swc_ecma_ast::Expr::Member(member) => root_ident(member.obj.as_ref()),
            swc_ecma_ast::Expr::Paren(paren) => root_ident(paren.expr.as_ref()),
            _ => None,
        }
    }

    fn is_mutating_method(name: &str) -> bool {
        matches!(
            name,
            "push" | "pop" | "shift" | "unshift" | "splice" | "sort" | "reverse" | "fill" | "copyWithin"
                | "set" | "delete" | "clear" | "add"
        )
    }

    fn pattern_binds_name(pattern: &Pat, name: &str) -> bool {
        match pattern {
            Pat::Ident(binding) => binding.id.sym == name,
            Pat::Array(array) => array
                .elems
                .iter()
                .flatten()
                .any(|element| pattern_binds_name(element, name)),
            Pat::Rest(rest) => pattern_binds_name(&rest.arg, name),
            Pat::Object(object) => object.props.iter().any(|property| match property {
                swc_ecma_ast::ObjectPatProp::KeyValue(property) => {
                    pattern_binds_name(&property.value, name)
                }
                swc_ecma_ast::ObjectPatProp::Assign(property) => property.key.sym == name,
                swc_ecma_ast::ObjectPatProp::Rest(rest) => pattern_binds_name(&rest.arg, name),
            }),
            Pat::Assign(assignment) => pattern_binds_name(&assignment.left, name),
            Pat::Invalid(_) | Pat::Expr(_) => false,
        }
    }

    fn statements_shadow_name(statements: &[swc_ecma_ast::Stmt], name: &str) -> bool {
        statements.iter().any(|statement| {
            let swc_ecma_ast::Stmt::Decl(declaration) = statement else {
                return false;
            };
            match declaration {
                swc_ecma_ast::Decl::Var(var) if var.kind != swc_ecma_ast::VarDeclKind::Var => {
                    var_decl_binds_name(var, name)
                }
                swc_ecma_ast::Decl::Fn(function) => function.ident.sym == name,
                swc_ecma_ast::Decl::Class(class) => class.ident.sym == name,
                _ => false,
            }
        })
    }

    fn var_decl_binds_name(declaration: &swc_ecma_ast::VarDecl, name: &str) -> bool {
        declaration
            .decls
            .iter()
            .any(|declarator| pattern_binds_name(&declarator.name, name))
    }

    impl Visit for Finder<'_> {
        fn visit_arrow_expr(&mut self, arrow: &swc_ecma_ast::ArrowExpr) {
            if arrow
                .params
                .iter()
                .any(|parameter| pattern_binds_name(parameter, self.name))
            {
                return;
            }
            arrow.visit_children_with(self);
        }

        fn visit_function(&mut self, function: &swc_ecma_ast::Function) {
            if function
                .params
                .iter()
                .any(|parameter| pattern_binds_name(&parameter.pat, self.name))
            {
                return;
            }
            function.visit_children_with(self);
        }

        fn visit_fn_expr(&mut self, function: &swc_ecma_ast::FnExpr) {
            if function
                .ident
                .as_ref()
                .is_some_and(|identifier| identifier.sym == self.name)
            {
                return;
            }
            function.visit_children_with(self);
        }

        fn visit_class_expr(&mut self, class: &swc_ecma_ast::ClassExpr) {
            if class
                .ident
                .as_ref()
                .is_some_and(|identifier| identifier.sym == self.name)
            {
                return;
            }
            class.visit_children_with(self);
        }

        fn visit_catch_clause(&mut self, catch: &swc_ecma_ast::CatchClause) {
            if catch
                .param
                .as_ref()
                .is_some_and(|parameter| pattern_binds_name(parameter, self.name))
            {
                return;
            }
            catch.visit_children_with(self);
        }

        fn visit_block_stmt(&mut self, block: &swc_ecma_ast::BlockStmt) {
            if statements_shadow_name(&block.stmts, self.name) {
                return;
            }
            block.visit_children_with(self);
        }

        fn visit_for_stmt(&mut self, statement: &swc_ecma_ast::ForStmt) {
            if matches!(
                statement.init.as_ref(),
                Some(swc_ecma_ast::VarDeclOrExpr::VarDecl(declaration))
                    if declaration.kind != swc_ecma_ast::VarDeclKind::Var
                        && var_decl_binds_name(declaration.as_ref(), self.name)
            ) {
                return;
            }
            statement.visit_children_with(self);
        }

        fn visit_for_in_stmt(&mut self, statement: &swc_ecma_ast::ForInStmt) {
            if matches!(
                &statement.left,
                swc_ecma_ast::ForHead::VarDecl(declaration)
                    if declaration.kind != swc_ecma_ast::VarDeclKind::Var
                        && var_decl_binds_name(declaration, self.name)
            ) {
                statement.right.visit_with(self);
                return;
            }
            statement.visit_children_with(self);
        }

        fn visit_for_of_stmt(&mut self, statement: &swc_ecma_ast::ForOfStmt) {
            if matches!(
                &statement.left,
                swc_ecma_ast::ForHead::VarDecl(declaration)
                    if declaration.kind != swc_ecma_ast::VarDeclKind::Var
                        && var_decl_binds_name(declaration, self.name)
            ) {
                statement.right.visit_with(self);
                return;
            }
            statement.visit_children_with(self);
        }

        fn visit_switch_stmt(&mut self, statement: &swc_ecma_ast::SwitchStmt) {
            statement.discriminant.visit_with(self);
            if statement
                .cases
                .iter()
                .any(|case| statements_shadow_name(&case.cons, self.name))
            {
                return;
            }
            for case in &statement.cases {
                case.visit_with(self);
            }
        }

        fn visit_assign_expr(&mut self, assignment: &swc_ecma_ast::AssignExpr) {
            if let swc_ecma_ast::AssignTarget::Simple(simple) = &assignment.left {
                let target = match simple {
                    swc_ecma_ast::SimpleAssignTarget::Member(member) => {
                        Some(member.obj.as_ref())
                    }
                    _ => None,
                };
                if target.and_then(root_ident) == Some(self.name) {
                    self.mutated = true;
                }
            }
            assignment.visit_children_with(self);
        }

        fn visit_update_expr(&mut self, update: &swc_ecma_ast::UpdateExpr) {
            if root_ident(update.arg.as_ref()) == Some(self.name) {
                self.mutated = true;
            }
            update.visit_children_with(self);
        }

        fn visit_unary_expr(&mut self, unary: &swc_ecma_ast::UnaryExpr) {
            if unary.op == swc_ecma_ast::UnaryOp::Delete
                && root_ident(unary.arg.as_ref()) == Some(self.name)
            {
                self.mutated = true;
            }
            unary.visit_children_with(self);
        }

        fn visit_call_expr(&mut self, call: &swc_ecma_ast::CallExpr) {
            if let swc_ecma_ast::Callee::Expr(callee) = &call.callee {
                if let swc_ecma_ast::Expr::Member(member) = callee.as_ref() {
                    if root_ident(member.obj.as_ref()) == Some(self.name) {
                        if let swc_ecma_ast::MemberProp::Ident(property) = &member.prop {
                            if is_mutating_method(property.sym.as_ref()) {
                                self.mutated = true;
                            }
                        }
                    }
                }
            }
            call.visit_children_with(self);
        }
    }

    // Follow nested closures that capture this parameter, but do not count
    // writes below a scope that binds the same spelling to a different value.
    let mut finder = Finder {
        name,
        mutated: false,
    };
    arrow.body.visit_with(&mut finder);
    finder.mutated
}

/// Whether an arrow/function parameter carries a real, written-out type
/// annotation, of any kind -- distinguishes a genuine `obj: Record<string,
/// number>` from a purely internal, contextually-inferred placeholder
/// parameter that was never written by the user (e.g. `lower_object_
/// function`'s synthesized `this`-receiver for an accessor referencing
/// `this`) -- see `lower_contextual_arrow`'s call site.
fn parameter_has_explicit_type_annotation(pattern: &Pat) -> bool {
    match pattern {
        Pat::Ident(binding) => binding.type_ann.is_some(),
        Pat::Rest(rest) => rest.type_ann.is_some(),
        Pat::Object(object) => object.type_ann.is_some(),
        Pat::Array(array) => array.type_ann.is_some(),
        Pat::Assign(assignment) => parameter_has_explicit_type_annotation(&assignment.left),
        _ => false,
    }
}

/// Where a parameter pattern carries its type annotation: the binding itself, or the left side of
/// its default.
fn parameter_annotation_mut(pattern: &mut Pat) -> Option<&mut Option<Box<swc_ecma_ast::TsTypeAnn>>> {
    match pattern {
        Pat::Ident(binding) => Some(&mut binding.type_ann),
        Pat::Rest(rest) => Some(&mut rest.type_ann),
        Pat::Object(object) => Some(&mut object.type_ann),
        Pat::Array(array) => Some(&mut array.type_ann),
        Pat::Assign(assignment) => parameter_annotation_mut(&mut assignment.left),
        _ => None,
    }
}

impl FnLowerer<'_> {
    /// `.catch((e: any) => ..)` receives the rejection as text with its value in side channels.
    /// The text becomes a hidden parameter, and `e` is the value as `any`.
    fn any_catch_reason_parameter(
        &mut self,
        source: &str,
        pattern: &Pat,
        body: &ArrowFunctionBody,
    ) -> Option<HirParam> {
        if self.promise_catch_parameter.as_deref() != Some(source)
            // Unannotated ones keep the text binding, whose `throw e` forwards every side channel.
            || !matches!(pattern, Pat::Ident(binding) if binding.type_ann.is_some())
            || !parameter_is_any_annotated(pattern)
            // An `AggregateError`'s entries are complete only in the text binding.
            || reads_errors_member(body, source)
        {
            return None;
        }
        // Consumed: a nested callback's parameter of the same name is not a rejection.
        self.promise_catch_parameter = None;
        let name = self.bind_local(&format!("{source}__thaw_reason"), HirType::Str);
        self.promise_catch_bindings.insert(name.clone());
        Some(HirParam { name, ty: HirType::Str })
    }

    fn bind_any_catch_reason(&mut self, source: &str, reason: &str) -> Result<HirStmt, String> {
        let carrier = self.promise_rejection_carrier(reason);
        let value = self.caught_carrier_as_json(carrier)?;
        let name = self.bind_local(source, HirType::Json);
        Ok(HirStmt::Let(name, HirType::Json, value))
    }
}

/// Whether the body reads `name.errors`.
fn reads_errors_member(body: &ArrowFunctionBody, name: &str) -> bool {
    struct Errors<'a>(&'a str, bool);
    impl Visit for Errors<'_> {
        fn visit_member_expr(&mut self, member: &swc_ecma_ast::MemberExpr) {
            self.1 |= matches!(member.obj.as_ref(), Expr::Ident(object) if object.sym == *self.0)
                && matches!(&member.prop, MemberProp::Ident(property) if property.sym == *"errors");
            member.visit_children_with(self);
        }
    }
    let mut errors = Errors(name, false);
    body.visit_with(&mut errors);
    errors.1
}

/// Whether an arrow/function parameter's own annotation is `any`/`unknown`
/// (or entirely absent) -- see the `lower_arrow` call site.
fn parameter_is_any_annotated(pattern: &Pat) -> bool {
    let annotation = match pattern {
        Pat::Ident(binding) => binding.type_ann.as_ref(),
        Pat::Rest(rest) => rest.type_ann.as_ref(),
        Pat::Object(object) => object.type_ann.as_ref(),
        Pat::Array(array) => array.type_ann.as_ref(),
        Pat::Assign(assignment) => return parameter_is_any_annotated(&assignment.left),
        _ => return false,
    };
    let Some(annotation) = annotation else {
        return true;
    };
    matches!(
        annotation.type_ann.as_ref(),
        TsType::TsKeywordType(keyword)
            if matches!(
                keyword.kind,
                TsKeywordTypeKind::TsAnyKeyword | TsKeywordTypeKind::TsUnknownKeyword
            )
    )
}

#[cfg(test)]
mod mutation_detection_tests {
    use super::*;

    fn parsed_arrow(source: &str) -> swc_ecma_ast::ArrowExpr {
        let module = thaw_parser::parse_typescript(source).unwrap();
        let swc_ecma_ast::ModuleItem::Stmt(swc_ecma_ast::Stmt::Decl(
            swc_ecma_ast::Decl::Var(declaration),
        )) = &module.body[0]
        else {
            panic!("expected variable declaration");
        };
        let Some(swc_ecma_ast::Expr::Arrow(arrow)) = declaration.decls[0]
            .init
            .as_deref()
        else {
            panic!("expected arrow initializer");
        };
        arrow.clone()
    }

    #[test]
    fn mutation_detection_respects_nested_shadowing_and_captures() {
        for source in [
            "const callback = (draft: any) => { const nested = (draft: any) => { draft.x++; }; nested({}); };",
            "const callback = (draft: any) => { for (let draft of []) { draft.x++; } };",
            "const callback = (draft: any) => { const nested = function draft() { draft.x++; }; nested(); };",
            "const callback = (draft: any) => { switch (0) { case 0: let draft: any; draft.x++; } };",
        ] {
            assert!(!arrow_body_mutates("draft", &parsed_arrow(source)), "{source}");
        }

        let captured = parsed_arrow(
            "const callback = (draft: any) => { const nested = () => { draft.x++; }; nested(); };",
        );
        assert!(arrow_body_mutates("draft", &captured));
    }
}

/// Registers the label `console.log` prints for a named function value (`[Function: name]`,
/// `[AsyncFunction: name]`).
fn name_function_value(closure: HirExpr, name: Option<String>, is_async: bool, is_generator: bool) -> HirExpr {
    let kind = match (is_async, is_generator) {
        (false, false) => 'f',
        (true, false) => 'a',
        (false, true) => 'g',
        (true, true) => 'A',
    };
    // Anonymous functions need no label (an unregistered function prints `(anonymous)`); keeping
    // them unwrapped also leaves callback lambdas visible to the builtins that take them.
    if name.is_none() {
        return closure;
    }
    HirExpr::Call(
        Box::new(HirExpr::Var("__thaw_named_function".into())),
        vec![closure, HirExpr::Lit(HirLit::Str(format!("{kind}{}", name.unwrap_or_default())))],
    )
}

/// Tags the lambda of a function the program text wrote (not one the compiler synthesises) so
/// codegen gives it a frame in `Error.stack`: a leading `USER_FN_MARK` string statement (fields: see `thaw_hir::USER_FN_MARK`),
/// or `EvalThen` for an expression body. Async and generator bodies are left alone.
fn mark_user_function(closure: HirExpr, name: Option<&str>, span: swc_common::Span, is_async: bool, is_generator: bool) -> HirExpr {
    if is_async || is_generator {
        return closure;
    }
    let via = CALLBACK_VIA.with(|via| via.borrow().get(&span.lo).cloned()).unwrap_or_default();
    // `@name`: the frame is named after the builtin that calls the function (a timer callback).
    match via.strip_prefix('@') {
        Some(frame) => mark_lambda(closure, name.filter(|name| !name.is_empty()).unwrap_or(frame), "", span),
        None => mark_lambda(closure, name.unwrap_or_default(), &via, span),
    }
}

/// `mark_user_function` for a lambda that is known to be source-written: the producer closure of a
/// generator (`via` is `gen.next`, the frame Node shows under it).
fn mark_lambda(mut closure: HirExpr, name: &str, via: &str, span: swc_common::Span) -> HirExpr {
    fn lambda(expr: &mut HirExpr) -> Option<&mut HirExpr> {
        match expr {
            HirExpr::RecursiveClosure(_, _, inner) | HirExpr::TypedClosure(_, inner) | HirExpr::NonArrowFunction(inner) => lambda(inner),
            HirExpr::Lambda(..) => Some(expr),
            _ => None,
        }
    }
    if let Some(HirExpr::Lambda(_, _, _, body)) = lambda(&mut closure) {
        let (file, line, col) = thaw_parser::span_location(span).unwrap_or_default();
        let file = file.strip_suffix(" (in-memory module source)").unwrap_or(&file);
        let mark = HirExpr::Lit(HirLit::Str(format!("{}\u{1}{line}\u{1}{col}\u{1}{via}\u{1}{name}\u{1}{file}", crate::USER_FN_MARK)));
        match body.as_mut() {
            HirExpr::Block(statements) => statements.insert(0, HirStmt::Expr(mark)),
            other => {
                let inner = std::mem::replace(other, HirExpr::Lit(HirLit::Undefined));
                *other = HirExpr::EvalThen(Box::new(mark), Box::new(inner));
            }
        }
    }
    closure
}

/// The closure inside a `__thaw_named_function` wrapper, and its label.
fn split_named_function(expr: &HirExpr) -> Option<(&HirExpr, &str)> {
    let HirExpr::Call(callee, args) = expr else { return None };
    if !matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_named_function") {
        return None;
    }
    match args.as_slice() {
        [closure, HirExpr::Lit(HirLit::Str(label))] => Some((closure, label)),
        _ => None,
    }
}
