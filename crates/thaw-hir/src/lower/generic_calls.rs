#[derive(Clone)]
enum GenericCallableTemplate {
    Arrow {
        binding: Symbol,
        expression: swc_ecma_ast::ArrowExpr,
    },
    Named {
        symbol: Symbol,
    },
}

struct GenericCallContext<'a> {
    call: &'a CallExpr,
    json_lease_args: &'a [usize],
    packed_native_rest_fixed_count: Option<usize>,
    expected_source_return_hint: Option<&'a HirType>,
    expected_return_hint: Option<&'a HirType>,
}

fn packed_empty_native_rest_index(
    args: &[HirExpr],
    signature: &FnSignature,
    packed_native_rest_fixed_count: Option<usize>,
) -> Option<usize> {
    if packed_native_rest_fixed_count.is_none() || signature.native_rest.is_none() {
        return None;
    }
    if !matches!(signature.generic_param_patterns.last(), Some(GenericTypePattern::Array(_))) {
        return None;
    }
    let index = args.len().checked_sub(1)?;
    match args.get(index)? {
        HirExpr::ArrayLit(values) if values.is_empty() => Some(index),
        HirExpr::ArrayAlloc(length, _) if matches!(length.as_ref(), HirExpr::Lit(HirLit::F64(n)) if *n == 0.0) => Some(index),
        _ => None,
    }
}

impl FnLowerer<'_> {
    /// Infer and validate type arguments for the canonical direct-call path.
    /// Keep source-AST alignment here: literals and primitive-array indices
    /// intentionally use different metadata than the aligned hint filter.
    fn infer_generic_call_types(
        &self,
        callee_name: &str,
        signature: Option<&FnSignature>,
        args: &[HirExpr],
        context: &GenericCallContext<'_>,
    ) -> Result<Option<Vec<HirType>>, String> {
        let GenericCallContext {
            call,
            json_lease_args,
            packed_native_rest_fixed_count,
            expected_source_return_hint,
            expected_return_hint,
        } = context;
        let Some(signature) = signature.filter(|signature| !signature.generic_type_params.is_empty()) else {
            if call.type_args.is_some() {
                return Err(format!(
                    "non-generic function `{callee_name}` does not accept type arguments"
                ));
            }
            return Ok(None);
        };
        let preserves_key_literal = |index: usize| {
            let Some(GenericTypePattern::Variable(name)) =
                generic_pattern_for_physical_argument(signature, index)
            else {
                return false;
            };
            signature
                .generic_type_params
                .iter()
                .position(|parameter| parameter == name)
                .and_then(|index| signature.generic_type_constraints.get(index))
                .and_then(Option::as_deref)
                .is_some_and(|constraint| {
                    matches!(constraint, TsType::TsTypeOperator(operator) if operator.op == swc_ecma_ast::TsTypeOperatorOp::KeyOf)
                })
        };
        let empty_rest_index = packed_empty_native_rest_index(args, signature, *packed_native_rest_fixed_count);
        let inference_argument_count = packed_native_rest_fixed_count
            .filter(|supplied_fixed| {
                signature
                    .generic_param_optional
                    .iter()
                    .skip(*supplied_fixed)
                    .take(signature.generic_param_patterns.len().saturating_sub(1))
                    .any(|optional| *optional)
            })
            .unwrap_or(args.len())
            .min(empty_rest_index.unwrap_or(args.len()));
        let preserve_class_physical = !signature.is_extern;
        let mut actual = args
            .iter()
            .enumerate()
            .take(inference_argument_count)
            .map(|(index, arg)| {
                if json_lease_args.contains(&index) {
                    return Ok(HirType::Json);
                }
                let source = (signature.native_rest.is_none() && call.args.len() == args.len())
                    .then(|| call.args.get(index))
                    .flatten()
                    .filter(|argument| argument.spread.is_none())
                    .map(|argument| argument.expr.as_ref());
                match (call.type_args.is_none() && preserves_key_literal(index))
                    .then(|| call.args.get(index))
                    .flatten()
                    .filter(|argument| argument.spread.is_none())
                {
                    Some(argument) => match argument.expr.as_ref() {
                        Expr::Lit(Lit::Str(value)) => Ok(HirType::StrLiteral(
                            value.value.to_string_lossy().into_owned(),
                        )),
                        Expr::Ident(identifier) => self.static_string_bindings
                            .get(&self.resolve_binding(identifier.sym.as_ref()))
                            .map(|value| HirType::StrLiteral(value.clone()))
                            .map(Ok)
                            .unwrap_or_else(|| self.generic_call_argument_source_type(
                                source, arg, preserve_class_physical,
                            )),
                        _ => self.generic_call_argument_source_type(
                            source,
                            arg,
                            preserve_class_physical,
                        ),
                    },
                    None => self.generic_call_argument_source_type(
                        source,
                        arg,
                        preserve_class_physical,
                    ),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        if call.type_args.is_some() {
            for (index, ty) in actual.iter_mut().enumerate() {
                let Some(argument) = call.args.get(index).filter(|arg| arg.spread.is_none()) else {
                    continue;
                };
                let HirType::Optional(payload) = ty else {
                    continue;
                };
                if self.is_primitive_array_index(&argument.expr, payload) {
                    *ty = payload.as_ref().clone();
                }
            }
        }
        let types = if let Some(type_args) = &call.type_args {
            resolve_explicit_generic_type_tuple(
                signature,
                &type_args.params,
                GenericMatchActuals::Physical(&actual),
                self.interfaces,
                self.generic_interfaces,
            )
        } else {
            infer_generic_type_tuple_for_call(
                signature,
                GenericMatchActuals::Physical(&actual),
                self.interfaces,
                self.generic_interfaces,
                (*expected_source_return_hint).or(*expected_return_hint),
            )
        }
        .map_err(|error| format!("call to generic function `{callee_name}`: {error}"))?;
        if !types.contains(&HirType::Dynamic) {
            for ty in &types {
                if !(supports_generic_native_layout(ty)
                    || signature.is_extern && supports_generic_dynamic_layout(ty))
                {
                    return Err(format!(
                        "generic function `{callee_name}` cannot specialize for native layout {ty:?}"
                    ));
                }
            }
        }
        Ok(Some(types))
    }

    fn retype_packed_empty_generic_rest(
        &self,
        args: &mut [HirExpr],
        signature: &FnSignature,
        types: &[HirType],
        packed_native_rest_fixed_count: Option<usize>,
    ) -> Result<(), String> {
        if types.contains(&HirType::Dynamic) {
            return Ok(());
        }
        let Some(index) = packed_empty_native_rest_index(args, signature, packed_native_rest_fixed_count) else {
            return Ok(());
        };
        let Some(GenericTypePattern::Array(element)) = signature.generic_param_patterns.last() else {
            return Ok(());
        };
        let substitution = signature.generic_type_params.iter().cloned()
            .zip(types.iter().cloned()).collect::<HashMap<_, _>>();
        let element = instantiate_generic_pattern(element, &substitution)?;
        if self.infer_expr_type(&args[index])? == HirType::Array(Box::new(element.clone())) {
            return Ok(());
        }
        args[index] = native_rest_array(Vec::new(), &element);
        Ok(())
    }

    fn specialize_generic_native_call(
        &mut self,
        callee_name: &str,
        call: &CallExpr,
        signature: Option<&FnSignature>,
        generic_types: Option<&[HirType]>,
        packed_native_rest_fixed_count: Option<usize>,
        args: &mut Vec<HirExpr>,
    ) -> Result<String, String> {
        let Some(types) = generic_types.filter(|types| !types.contains(&HirType::Dynamic)) else {
            return Ok(callee_name.to_owned());
        };
        let signature = signature.expect("generic types require a generic signature");
        let substitution = signature
            .generic_type_params
            .iter()
            .cloned()
            .zip(types.iter().cloned())
            .collect::<HashMap<_, _>>();
        if call.type_args.is_some() {
            for (index, arg) in args.iter_mut().enumerate() {
                let Some(pattern) = generic_pattern_for_physical_argument(signature, index) else {
                    continue;
                };
                let declared = instantiate_generic_pattern(pattern, &substitution)?;
                if matches!(declared, HirType::F64 | HirType::Str)
                    && matches!(self.infer_expr_type(arg)?, HirType::Optional(payload) if *payload == declared)
                {
                    *arg = self.coerce_primitive_array_argument(arg.clone(), &declared)?;
                }
            }
        }
        // Keep `Bytes`: a buffer argument instantiates `T` as a buffer, not as `number[]`.
        let param_types = args
            .iter()
            .map(|arg| self.infer_expr_type_inner(arg))
            .collect::<Result<Vec<_>, _>>()?;
        // An object literal passed for a `Record<string, T>` parameter specializes (and is
        // coerced) as the dictionary the definition declares.
        let mut param_types = param_types;
        for (index, param_type) in param_types.iter_mut().enumerate() {
            let Some(pattern @ GenericTypePattern::Dictionary(_)) =
                generic_pattern_for_physical_argument(signature, index)
            else {
                continue;
            };
            if matches!(param_type, HirType::Object(_)) {
                let declared = instantiate_generic_pattern(pattern, &substitution)?;
                args[index] = self.coerce_to_declared(&declared, args[index].clone())?;
                *param_type = declared;
            }
        }
        let has_generic_optional = signature.generic_param_optional.iter().any(|optional| *optional);
        let specialization_params = if has_generic_optional {
            signature.generic_param_patterns.iter().enumerate()
                .map(|(index, pattern)| {
                    let ty = instantiate_generic_pattern(pattern, &substitution)?;
                    Ok(if signature.generic_param_optional[index] {
                        optional_parameter_type(ty)
                    } else { ty })
                })
                .collect::<Result<Vec<_>, String>>()?
        } else { param_types };
        if has_generic_optional {
            if let Some(supplied_fixed) = packed_native_rest_fixed_count {
                let fixed_count = specialization_params.len().saturating_sub(1);
                if supplied_fixed < fixed_count {
                    let rest_argument = args.pop();
                    for (index, expected) in specialization_params.iter().enumerate()
                        .skip(supplied_fixed).take(fixed_count - supplied_fixed)
                    {
                        if signature.generic_param_optional.get(index) == Some(&true) {
                            args.push(omitted_parameter_value(expected)?);
                        }
                    }
                    if let Some(rest_argument) = rest_argument { args.push(rest_argument); }
                }
            }
            let supplied = args.len();
            let mut values = std::mem::take(args).into_iter().enumerate();
            *args = values.by_ref().map(|(index, value)| match specialization_params.get(index) {
                Some(expected) => self.coerce_to_declared(expected, value),
                None => Ok(value),
            }).collect::<Result<Vec<_>, _>>()?;
            for expected in specialization_params.iter().skip(supplied) {
                args.push(omitted_parameter_value(expected)?);
            }
        }
        let lowered_name = specialized_generic_function_name(callee_name, &specialization_params, signature, types);
        let return_type = resolve_ts_type_with_substitution(
            signature.generic_return_type.as_ref().expect("generic return type"),
            &substitution,
            self.interfaces,
            self.generic_interfaces,
            &mut Vec::new(),
        )?;
        self.generic_call_returns.insert(lowered_name.clone(), return_type);
        Ok(lowered_name)
    }

    fn generic_callable_template(&self, name: &str) -> Option<GenericCallableTemplate> {
        let binding = self.resolve_binding(name);
        if let Some(expression) = self.generic_arrows.get(&binding) {
            return Some(GenericCallableTemplate::Arrow {
                binding,
                expression: expression.clone(),
            });
        }
        if let Some(symbol) = self.generic_named_templates.get(&binding) {
            return Some(GenericCallableTemplate::Named {
                symbol: symbol.clone(),
            });
        }
        if self.scope.contains_key(&binding) {
            return None;
        }
        self.signatures
            .get(&binding)
            .filter(|signature| !signature.generic_type_params.is_empty())
            .map(|_| GenericCallableTemplate::Named { symbol: binding })
    }
}

fn generic_argument_may_be_undefined(ty: &HirType) -> bool {
    match ty {
        HirType::Optional(_) | HirType::Nullish(_) | HirType::Undefined | HirType::Void
        | HirType::Json | HirType::Dynamic | HirType::JsValue => true,
        HirType::Union(members) => members.iter().any(generic_argument_may_be_undefined),
        _ => false,
    }
}

fn generic_arrow_parameter_is_reassigned(arrow: &swc_ecma_ast::ArrowExpr, index: usize) -> bool {
    use swc_ecma_visit::{Visit, VisitWith};

    let Some(Pat::Ident(binding)) = arrow.params.get(index) else {
        return true;
    };
    fn pattern_writes_name(pattern: &Pat, name: &str) -> bool {
        if let Pat::Expr(expression) = pattern {
            return matches!(
                expression.as_ref(),
                Expr::Ident(identifier) if identifier.sym.as_ref() == name
            );
        }
        let mut bindings = Vec::new();
        FnLowerer::collect_pattern_bindings(pattern, &mut bindings);
        bindings.iter().any(|binding| binding == name)
    }
    fn assignment_target_writes_name(target: &swc_ecma_ast::AssignTarget, name: &str) -> bool {
        match target {
            swc_ecma_ast::AssignTarget::Simple(
                swc_ecma_ast::SimpleAssignTarget::Ident(binding),
            ) => binding.id.sym.as_ref() == name,
            swc_ecma_ast::AssignTarget::Pat(pattern) => match pattern {
                swc_ecma_ast::AssignTargetPat::Array(pattern) => {
                    pattern_writes_name(&Pat::Array(pattern.clone()), name)
                }
                swc_ecma_ast::AssignTargetPat::Object(pattern) => {
                    pattern_writes_name(&Pat::Object(pattern.clone()), name)
                }
                swc_ecma_ast::AssignTargetPat::Invalid(_) => false,
            },
            _ => false,
        }
    }
    fn for_head_writes_name(head: &swc_ecma_ast::ForHead, name: &str) -> bool {
        match head {
            swc_ecma_ast::ForHead::Pat(pattern) => pattern_writes_name(pattern, name),
            swc_ecma_ast::ForHead::VarDecl(declaration) => declaration
                .decls
                .iter()
                .any(|declarator| pattern_writes_name(&declarator.name, name)),
            swc_ecma_ast::ForHead::UsingDecl(_) => false,
        }
    }
    struct AssignmentFinder<'a> {
        name: &'a str,
        assigned: bool,
    }
    impl Visit for AssignmentFinder<'_> {
        fn visit_assign_expr(&mut self, assign: &swc_ecma_ast::AssignExpr) {
            self.assigned |= assignment_target_writes_name(&assign.left, self.name);
            assign.visit_children_with(self);
        }

        fn visit_update_expr(&mut self, update: &swc_ecma_ast::UpdateExpr) {
            self.assigned |= matches!(
                update.arg.as_ref(),
                Expr::Ident(binding)
                    if binding.sym.as_ref() == self.name
            );
            update.visit_children_with(self);
        }

        fn visit_for_in_stmt(&mut self, statement: &swc_ecma_ast::ForInStmt) {
            self.assigned |= for_head_writes_name(&statement.left, self.name);
            statement.visit_children_with(self);
        }

        fn visit_for_of_stmt(&mut self, statement: &swc_ecma_ast::ForOfStmt) {
            self.assigned |= for_head_writes_name(&statement.left, self.name);
            statement.visit_children_with(self);
        }
    }

    let mut finder = AssignmentFinder {
        name: binding.id.sym.as_ref(),
        assigned: false,
    };
    arrow.visit_with(&mut finder);
    finder.assigned
}

impl<'a> FnLowerer<'a> {
    /// `n?.a.b(..)` where `n` is an `any` value: a nullish `n` ends the whole chain with
    /// `undefined`. The innermost `?.` root is evaluated once into a temporary, the chain is
    /// rewritten over the temporary, and the result is guarded. `None` when the chain has
    /// nothing after its `?.` (the plain optional read handles that), the root is not a
    /// cheap pure expression, or it is not an `any` value.
    fn lower_json_optional_chain(&mut self, expr: &Expr) -> Result<Option<HirExpr>, String> {
        fn pure_root(expr: &Expr) -> bool {
            match expr {
                Expr::Ident(_) | Expr::This(_) => true,
                Expr::Member(member) => pure_root(&member.obj) && matches!(member.prop, MemberProp::Ident(_)),
                Expr::Paren(paren) => pure_root(&paren.expr),
                _ => false,
            }
        }
        // Rewrite the spine, replacing the innermost `?.` node `root?.p` by `tmp.p`.
        fn rewrite(expr: &Expr, tmp: &Expr, root: &mut Option<Expr>) -> Option<Expr> {
            Some(match expr {
                Expr::OptChain(chain) => match chain.base.as_ref() {
                    swc_ecma_ast::OptChainBase::Member(member) => {
                        let mut member = member.clone();
                        if let Some(inner) = rewrite(&member.obj, tmp, root) {
                            member.obj = Box::new(inner);
                        } else if chain.optional && root.is_none() {
                            *root = Some(*member.obj.clone());
                            member.obj = Box::new(tmp.clone());
                        }
                        Expr::Member(member)
                    }
                    swc_ecma_ast::OptChainBase::Call(call) => {
                        if chain.optional {
                            return None;
                        }
                        let callee = rewrite(&call.callee, tmp, root)?;
                        Expr::Call(CallExpr {
                            span: call.span,
                            ctxt: call.ctxt,
                            callee: Callee::Expr(Box::new(callee)),
                            args: call.args.clone(),
                            type_args: call.type_args.clone(),
                        })
                    }
                },
                Expr::Member(member) => {
                    let inner = rewrite(&member.obj, tmp, root)?;
                    let mut member = member.clone();
                    member.obj = Box::new(inner);
                    Expr::Member(member)
                }
                Expr::Call(call) => {
                    let Callee::Expr(callee) = &call.callee else { return None };
                    let callee = rewrite(callee, tmp, root)?;
                    let mut call = call.clone();
                    call.callee = Callee::Expr(Box::new(callee));
                    Expr::Call(call)
                }
                Expr::Paren(paren) => {
                    let inner = rewrite(&paren.expr, tmp, root)?;
                    Expr::Paren(swc_ecma_ast::ParenExpr { span: paren.span, expr: Box::new(inner) })
                }
                Expr::TsNonNull(assertion) => {
                    let inner = rewrite(&assertion.expr, tmp, root)?;
                    Expr::TsNonNull(swc_ecma_ast::TsNonNullExpr { span: assertion.span, expr: Box::new(inner) })
                }
                _ => return None,
            })
        }
        let Expr::OptChain(top) = expr else { return Ok(None) };
        // The top node itself carrying the only `?.` (`n?.x`) is the plain optional read.
        if top.optional {
            return Ok(None);
        }
        let name = format!("__thaw_optional_chain_root_{}", self.next_binding);
        let tmp = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.clone().into(), swc_common::DUMMY_SP));
        let mut root = None;
        let Some(rewritten) = rewrite(expr, &tmp, &mut root) else { return Ok(None) };
        let Some(root) = root else { return Ok(None) };
        if !pure_root(&root) || !self.json_receiver_candidate(&root) {
            return Ok(None);
        }
        let Ok(root_value) = self.lower_expr(&root) else { return Ok(None) };
        if self.infer_expr_type(&root_value)? != HirType::Json {
            return Ok(None);
        }
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let result = self.lower_expr(&rewritten)?;
        let result = if self.infer_expr_type(&result)? == HirType::Void {
            let undefined = HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new());
            HirExpr::EvalThen(Box::new(result), Box::new(undefined))
        } else {
            self.coerce_to_declared(&HirType::Json, result)?
        };
        let guarded = HirExpr::Conditional(
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                vec![HirExpr::Var(name.clone())],
            )),
            Box::new(HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::JSON_UNDEFINED.into())), Vec::new())),
            Box::new(result),
            HirType::Json,
        );
        Ok(Some(self.wrap_call_argument_bindings(guarded, &[(name, HirType::Json, root_value)])?))
    }
}

struct GenericArrowThisOperation {
    receiver: (HirExpr, HirType),
    bind: bool,
    ignored: Vec<LoweredBinding>,
    prelowered: Option<Vec<HirExpr>>,
}

impl<'a> FnLowerer<'a> {
    fn lower_generic_arrow_operation(
        &mut self,
        call: &CallExpr,
        expected_source_return_hint: Option<&HirType>,
        expected_return_hint: Option<&HirType>,
    ) -> Result<Option<HirExpr>, String> {
        let Callee::Expr(callee) = &call.callee else { return Ok(None); };
        let Expr::Member(operation) = callee.as_ref() else { return Ok(None); };
        let Some(method) = member_property_name(&operation.prop) else { return Ok(None); };
        if !matches!(method.as_str(), "call" | "apply" | "bind") { return Ok(None); }
        let Expr::Ident(target) = operation.obj.as_ref() else { return Ok(None); };
        let name = self.resolve_binding(target.sym.as_ref());
        let Some(template) = self.generic_callable_template(&name) else { return Ok(None); };
        match &template {
            GenericCallableTemplate::Arrow { .. } if !self.generic_non_arrow_names.contains(&name) => return Ok(None),
            GenericCallableTemplate::Named { symbol } => {
                if method == "bind" { return Ok(None); }
                if self.signatures.get(symbol).is_some_and(|signature| signature.generic_this_pattern.is_some()) {
                    return Err(format!(
                        "generic function .{method}() cannot specialize explicit generic this for `{symbol}`"
                    ));
                }
            }
            _ => {}
        }
        let (this_value, this_type, supplied) = if let Some((this_arg, supplied)) = call.args.split_first() {
            if this_arg.spread.is_some() {
                return Err(format!("generic function .{method}() cannot spread its thisArg"));
            }
            let value = self.lower_expr(&this_arg.expr)?;
            let ty = self.infer_expr_type(&value)?;
            (value, ty, supplied)
        } else {
            (HirExpr::Lit(HirLit::Undefined), HirType::Undefined, &[][..])
        };
        let mut discarded_apply_arguments = Vec::new();
        let mut prelowered_apply_arguments = None;
        let forwarded = if method == "apply" {
            if let Some((values, extras)) = supplied.split_first() {
                if values.spread.is_some() {
                    return Err("generic function .apply() cannot spread its argument tuple".into());
                }
                let value = self.lower_expr(&values.expr)?;
                let ty = self.infer_expr_type(&value)?;
                let nullable_tuple = match &ty {
                    HirType::Optional(payload) if matches!(payload.as_ref(), HirType::Tuple(_)) =>
                        Some((payload.as_ref().clone(), 0_u8)),
                    HirType::Nullable(payload) if matches!(payload.as_ref(), HirType::Tuple(_)) =>
                        Some((payload.as_ref().clone(), 1_u8)),
                    HirType::Nullish(payload) if matches!(payload.as_ref(), HirType::Tuple(_)) =>
                        Some((payload.as_ref().clone(), 2_u8)),
                    _ => None,
                };
                if let Some((payload, absence_kind)) = nullable_tuple {
                    let this_name = format!("__thaw_apply_this_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(this_name.clone(), this_type.clone());
                    let tuple_name = format!("__thaw_apply_tuple_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(tuple_name.clone(), ty.clone());
                    let mut bindings = vec![
                        (this_name.clone(), this_type.clone(), this_value),
                        (tuple_name.clone(), ty.clone(), value),
                    ];
                    bindings.extend(self.lower_ignored_apply_extras(extras)?);
                    let tuple_var = HirExpr::Var(tuple_name.clone());
                    let missing = match absence_kind {
                        0 => HirExpr::OptionalIsNone(Box::new(tuple_var.clone()), payload.clone()),
                        1 => HirExpr::NullableIsNone(Box::new(tuple_var.clone()), payload.clone()),
                        _ => HirExpr::NullishIsNone(Box::new(tuple_var.clone()), payload.clone()),
                    };
                    let tuple = match absence_kind {
                        0 => HirExpr::OptionalValue(Box::new(tuple_var), payload.clone()),
                        1 => HirExpr::NullableValue(Box::new(tuple_var), payload.clone()),
                        _ => HirExpr::NullishValue(Box::new(tuple_var), payload.clone()),
                    };
                    let mut present_call = call.clone();
                    present_call.args = vec![swc_ecma_ast::ExprOrSpread {
                        spread: Some(call.span), expr: values.expr.clone(),
                    }];
                    let present = self.lower_generic_template_call_with_this(&template,
                        &present_call, Some(GenericArrowThisOperation {
                            receiver: (HirExpr::Var(this_name.clone()), this_type.clone()),
                            bind: false, ignored: Vec::new(), prelowered: Some(vec![tuple]),
                        }), expected_source_return_hint, expected_return_hint)?;
                    let mut absent_call = call.clone();
                    absent_call.args.clear();
                    let absent = self.lower_generic_template_call_with_this(&template,
                        &absent_call, Some(GenericArrowThisOperation {
                            receiver: (HirExpr::Var(this_name), this_type),
                            bind: false, ignored: Vec::new(), prelowered: None,
                        }), expected_source_return_hint, expected_return_hint)?;
                    let result_ty = self.infer_expr_type(&present)?;
                    if result_ty != self.infer_expr_type(&absent)? {
                        return Err("generic .apply() nullish tuple branches infer different return types".into());
                    }
                    let (absent_stmts, present_stmts) = if result_ty == HirType::Void {
                        (vec![HirStmt::Expr(absent)], vec![HirStmt::Expr(present)])
                    } else {
                        (vec![HirStmt::Return(Some(absent))],
                         vec![HirStmt::Return(Some(present))])
                    };
                    let branch = HirExpr::Block(vec![HirStmt::If(missing,
                        absent_stmts, present_stmts)]);
                    return self.wrap_call_argument_bindings(branch, &bindings).map(Some);
                }
                let forwarded = if matches!(ty, HirType::Null | HirType::Undefined) {
                    let name = format!("__thaw_unused_apply_argument_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), ty.clone());
                    discarded_apply_arguments.push((name, ty, value));
                    Vec::new()
                } else {
                    prelowered_apply_arguments = Some(vec![value]);
                    vec![swc_ecma_ast::ExprOrSpread {
                        spread: Some(call.span), expr: values.expr.clone(),
                    }]
                };
                discarded_apply_arguments.extend(self.lower_ignored_apply_extras(extras)?);
                forwarded
            } else { Vec::new() }
        } else { supplied.to_vec() };
        let mut invocation = call.clone();
        invocation.args = forwarded;
        self.lower_generic_template_call_with_this(&template, &invocation,
            Some(GenericArrowThisOperation {
                receiver: (this_value, this_type),
                bind: method == "bind",
                ignored: discarded_apply_arguments,
                prelowered: prelowered_apply_arguments,
            }), expected_source_return_hint, expected_return_hint).map(Some)
    }

    fn lower_generic_template_call_with_this(
        &mut self,
        template: &GenericCallableTemplate,
        call: &CallExpr,
        operation: Option<GenericArrowThisOperation>,
        expected_source_return_hint: Option<&HirType>,
        expected_return_hint: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        match template {
            GenericCallableTemplate::Arrow { binding, expression } => {
                self.lower_generic_arrow_call_with_this(binding, expression, call, operation)
            }
            GenericCallableTemplate::Named { symbol } => {
                let (Some((this_value, this_type)), Some(operation)) =
                    (operation.as_ref().map(|operation| operation.receiver.clone()), operation)
                else {
                    return self.lower_generic_named_call(
                        call, symbol, expected_source_return_hint, expected_return_hint,
                    );
                };
                if operation.bind {
                    return Err("named generic function .bind() is not supported in this phase".into());
                }
                let this_name = format!("__thaw_generic_named_this_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(this_name.clone(), this_type.clone());
                let mut bindings = vec![(this_name, this_type, this_value)];
                let mut forwarded = call.clone();
                if let Some(mut containers) = operation.prelowered {
                    if containers.len() != 1 {
                        return Err("generic .apply() needs one argument container".into());
                    }
                    let value = containers.pop().expect("one container");
                    let mut ty = self.infer_expr_type(&value)?;
                    if let HirExpr::ArrayLit(elements) = &value {
                        ty = HirType::Tuple(
                            elements.iter().map(|element| self.infer_expr_type(element))
                                .collect::<Result<Vec<_>, _>>()?,
                        );
                    }
                    let container_name = format!("__thaw_generic_named_container_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(container_name.clone(), ty.clone());
                    bindings.push((container_name.clone(), ty.clone(), value));
                    forwarded.args = if matches!(ty, HirType::Null | HirType::Undefined) {
                        Vec::new()
                    } else {
                        vec![swc_ecma_ast::ExprOrSpread {
                            spread: Some(call.span),
                            expr: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                                container_name.into(), call.span,
                            ))),
                        }]
                    };
                }
                bindings.extend(operation.ignored);
                let Callee::Expr(callee) = &call.callee else { return Err("generic operation target must be an identifier".into()); };
                let Expr::Member(member) = callee.as_ref() else { return Err("generic operation target must be an identifier".into()); };
                let Expr::Ident(source) = member.obj.as_ref() else { return Err("generic operation target must be an identifier".into()); };
                forwarded.callee = Callee::Expr(Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                    self.resolve_binding(source.sym.as_ref()).into(), call.span,
                ))));
                let result = self.lower_generic_named_call(
                    &forwarded, symbol, expected_source_return_hint, expected_return_hint,
                )?;
                self.wrap_call_argument_bindings(result, &bindings)
            }
        }
    }

    fn lower_ignored_apply_extras(
        &mut self,
        extras: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<Vec<LoweredBinding>, String> {
        let mut ignored = Vec::new();
        for extra in extras {
            let (values, sources) = self.lower_native_spread_values(
                std::slice::from_ref(extra), "generic function .apply() extra argument")?;
            ignored.extend(sources);
            if extra.spread.is_some() {
                for value in values {
                    let ty = self.infer_expr_type(&value)?;
                    let name = format!("__thaw_unused_apply_argument_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), ty.clone());
                    ignored.push((name, ty, value));
                }
            }
        }
        Ok(ignored)
    }

    fn lower_generic_arrow_call(
        &mut self,
        name: &str,
        arrow: &swc_ecma_ast::ArrowExpr,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        self.lower_generic_arrow_call_with_this(name, arrow, call, None)
    }

    fn lower_generic_arrow_call_with_this(
        &mut self,
        name: &str,
        arrow: &swc_ecma_ast::ArrowExpr,
        call: &CallExpr,
        operation: Option<GenericArrowThisOperation>,
    ) -> Result<HirExpr, String> {
        self.lower_generic_arrow_call_with_leading_actuals(
            name, arrow, call, operation, Vec::new(),
        )
    }

    fn lower_generic_arrow_call_with_leading_actuals(
        &mut self,
        name: &str,
        arrow: &swc_ecma_ast::ArrowExpr,
        call: &CallExpr,
        operation: Option<GenericArrowThisOperation>,
        leading_actuals: Vec<HirExpr>,
    ) -> Result<HirExpr, String> {
        let (this_argument, bind, discarded_apply_arguments, prelowered_arguments) =
            match operation {
                Some(operation) => (Some(operation.receiver), operation.bind,
                    operation.ignored, operation.prelowered),
                None => (None, false, Vec::new(), None),
            };
        let lowered = match prelowered_arguments {
            Some(values) => values,
            None => call.args.iter()
                .map(|argument| self.lower_expr(&argument.expr))
                .collect::<Result<Vec<_>, _>>()?,
        };
        let preserve_order = call.args.iter().any(|argument| argument.spread.is_some())
            || lowered.iter().any(contains_await);
        let mut bindings = Vec::new();
        let this_name = this_argument.as_ref().map(|(_, ty)| {
            let name = format!("__thaw_generic_this_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), ty.clone());
            name
        });
        if let (Some((value, ty)), Some(this_name)) = (&this_argument, &this_name) {
            bindings.push((this_name.clone(), ty.clone(), value.clone()));
        }
        let mut arguments = leading_actuals;
        let mut may_narrow_optional = vec![false; arguments.len()];
        for (source, value) in call.args.iter().zip(lowered) {
            if source.spread.is_none() && !preserve_order {
                arguments.push(value);
                may_narrow_optional.push(true);
                continue;
            }
            if source.spread.is_some() {
                if let HirExpr::ArrayLit(elements) = value {
                    for element in elements {
                        let ty = self.infer_expr_type(&element)?;
                        let temporary = format!("__thaw_generic_arrow_arg_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(temporary.clone(), ty.clone());
                        bindings.push((temporary.clone(), ty, element));
                        arguments.push(HirExpr::Var(temporary));
                        may_narrow_optional.push(false);
                    }
                    continue;
                }
                let source_type = self.infer_expr_type(&value)?;
                let HirType::Tuple(elements) = &source_type else {
                    return Err(format!(
                        "generic arrow `{name}` spread source must have a statically known tuple length, got {source_type:?}"
                    ));
                };
                let elements = elements.clone();
                may_narrow_optional.extend(std::iter::repeat_n(false, elements.len()));
                let temporary = format!("__thaw_generic_arrow_spread_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(temporary.clone(), source_type.clone());
                bindings.push((temporary.clone(), source_type, value));
                arguments.extend(elements.into_iter().enumerate().map(|(index, ty)| {
                    HirExpr::TypedIndex(
                        Box::new(HirExpr::Var(temporary.clone())),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        ty,
                    )
                }));
                continue;
            }
            let ty = self.infer_expr_type(&value)?;
            let temporary = format!("__thaw_generic_arrow_arg_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(temporary.clone(), ty.clone());
            bindings.push((temporary.clone(), ty, value));
            arguments.push(HirExpr::Var(temporary));
            may_narrow_optional.push(true);
        }
        bindings.extend(discarded_apply_arguments);
        let signature = self.generic_arrow_signature(arrow)?;
        let visible_count = signature.generic_param_patterns.len();
        let has_rest = matches!(arrow.params.last(), Some(Pat::Rest(_)));
        let fixed_count = visible_count - usize::from(has_rest);
        if (!has_rest && arguments.len() > fixed_count) || (!bind
            && (arguments.len()..fixed_count)
                .any(|index| !signature.generic_param_optional[index])) {
            return Err(format!(
                "generic arrow `{name}` expects {} argument(s), got {} after spread expansion",
                visible_count,
                arguments.len()
            ));
        }
        let parameter_types = arguments
            .iter()
            .map(|argument| self.infer_expr_type_inner(argument))
            .collect::<Result<Vec<_>, _>>()?;
        let mut inference_signature = signature.clone();
        let inference_types = parameter_types.clone();
        if has_rest {
            let Some(GenericTypePattern::Array(element)) = signature.generic_param_patterns.last() else {
                return Err("generic rest parameter needs an array type annotation".into());
            };
            inference_signature.generic_param_patterns.truncate(fixed_count);
            inference_signature.generic_param_patterns.extend(
                parameter_types.iter().skip(fixed_count).map(|_| element.as_ref().clone()));
        }
        let synthetic_receiver_pattern = match (
            self.generic_non_arrow_receiver_templates.get(name),
            this_argument.as_ref(),
        ) {
            (Some(template), Some(_)) => {
                let variables = signature
                    .generic_type_params
                    .iter()
                    .cloned()
                    .map(|name| (name.clone(), GenericTypePattern::Variable(name)))
                    .collect::<HashMap<_, _>>();
                Some(generic_type_pattern(
                    template,
                    &variables,
                    self.interfaces,
                    self.generic_interfaces,
                    &mut Vec::new(),
                )?)
            }
            _ => None,
        };
        let actuals = match (synthetic_receiver_pattern.as_ref(), this_argument.as_ref()) {
            (Some(pattern), Some((_, this_ty))) => {
                GenericMatchActuals::SyntheticReceiverAndVisible {
                    pattern,
                    receiver: this_ty,
                    visible: &inference_types,
                }
            }
            _ => GenericMatchActuals::ContextualVisible(&inference_types),
        };
        let concrete_types = if let Some(type_args) = &call.type_args {
            resolve_explicit_generic_type_tuple(
                &inference_signature,
                &type_args.params,
                actuals,
                self.interfaces,
                self.generic_interfaces,
            )
            .map_err(|error| {
                format!("cannot explicitly specialize generic arrow `{name}`: {error}")
            })?
        } else {
            infer_generic_type_tuple_for_call(
                &inference_signature,
                actuals,
                self.interfaces,
                self.generic_interfaces,
                None,
            )
            .map_err(|error| format!("cannot specialize generic arrow `{name}`: {error}"))?
        };
        let receiver = self.specialized_generic_receiver(name, &signature, &concrete_types)?;
        let concrete = signature.generic_type_params.iter().cloned()
            .zip(concrete_types.iter().cloned()).collect::<HashMap<_, _>>();
        let recursive = self.generic_arrow_self_names.get(name).cloned();
        let required_optional_parameters = signature
            .generic_param_optional
            .iter()
            .enumerate()
            .map(|(index, optional)| {
                *optional
                    && recursive.is_none()
                    && may_narrow_optional.get(index) == Some(&true)
                    && parameter_types.get(index).is_some_and(|actual| !generic_argument_may_be_undefined(actual))
                    && !generic_arrow_parameter_is_reassigned(arrow, index)
            })
            .collect::<Vec<_>>();
        let runtime_parameter_types = if bind || has_rest || signature.generic_param_optional.iter().any(|optional| *optional) {
            signature.generic_param_patterns.iter().enumerate()
                .map(|(index, pattern)| {
                    let ty = instantiate_generic_pattern(pattern, &concrete)?;
                    Ok(if signature.generic_param_optional[index] && !required_optional_parameters[index] {
                        optional_parameter_type(ty)
                    } else { ty })
                })
                .collect::<Result<Vec<_>, String>>()?
        } else { parameter_types.clone() };
        if !bind {
            let rest_values = if has_rest {
                arguments.split_off(fixed_count.min(arguments.len()))
            } else { Vec::new() };
            arguments = arguments.into_iter().zip(&runtime_parameter_types)
                .map(|(value, expected)| self.coerce_to_declared(expected, value))
                .collect::<Result<Vec<_>, _>>()?;
            for expected in runtime_parameter_types.iter().take(fixed_count).skip(arguments.len()) {
                arguments.push(omitted_parameter_value(expected)?);
            }
            if has_rest {
                let HirType::Array(element) = &runtime_parameter_types[fixed_count] else {
                    return Err("specialized generic rest parameter is not an array".into());
                };
                let rest = rest_values.into_iter()
                    .map(|value| self.coerce_to_declared(element, value))
                    .collect::<Result<Vec<_>, _>>()?;
                arguments.push(native_rest_array(rest, element));
            }
        }
        let mut recursive_state = None;
        if let Some(internal) = recursive {
            let return_type = signature.generic_return_type.as_ref().ok_or_else(|| {
                format!("recursive generic local function `{name}` needs a return annotation")
            })?;
            let substitution = signature
                .generic_type_params
                .iter()
                .cloned()
                .zip(concrete_types.iter().cloned())
                .collect::<HashMap<_, _>>();
            let return_type = resolve_ts_type_with_substitution(
                return_type,
                &substitution,
                self.interfaces,
                self.generic_interfaces,
                &mut Vec::new(),
            )?;
            let rest = has_rest.then(|| match runtime_parameter_types.last() {
                Some(HirType::Array(element)) => Box::new(element.as_ref().clone()),
                _ => Box::new(HirType::Dynamic),
            });
            let callable_fixed_count = runtime_parameter_types.len() - usize::from(has_rest);
            let callable_parameters = &runtime_parameter_types[..callable_fixed_count];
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
            recursive_state = Some((internal, self_name, self_type, saved_binding));
        }
        let substitutions = signature
            .generic_type_params
            .iter()
            .zip(&concrete_types)
            .map(|(name, ty)| Ok((name.clone(), Box::new(hir_type_as_ts_type(ty)?))))
            .collect::<Result<HashMap<_, _>, String>>()?;
        let mut specialized_arrow = arrow.clone();
        specialized_arrow.type_params = None;
        specialized_arrow.visit_mut_with(&mut GenericClassTypeSubstituter::new(&substitutions));
        for (index, parameter) in specialized_arrow.params.iter_mut().enumerate() {
            if required_optional_parameters.get(index) == Some(&true) {
                if let Pat::Ident(binding) = parameter {
                    binding.id.optional = false;
                }
            }
        }
        let previous_receiver = std::mem::replace(
            &mut self.non_arrow_receiver,
            receiver.map(|ty| (ty, "__thaw_this".into())),
        );
        let lowered =
            self.lower_contextual_arrow(&specialized_arrow, &runtime_parameter_types, None);
        self.non_arrow_receiver = previous_receiver;
        if let Some((internal, self_name, _, saved_binding)) = &recursive_state {
            self.scope.remove(self_name);
            if let Some(saved) = saved_binding {
                self.bindings.insert(internal.clone(), saved.clone());
            } else {
                self.bindings.remove(internal);
            }
        }
        let mut lambda = lowered
            .map_err(|error| format!("cannot specialize generic arrow `{name}`: {error}"))?;
        if self.generic_non_arrow_names.contains(name) {
            lambda = HirExpr::NonArrowFunction(Box::new(lambda));
        }
        if let Some((_, self_name, self_type, _)) = recursive_state {
            lambda = HirExpr::RecursiveClosure(self_name, self_type, Box::new(lambda));
        }
        let result = if let Some(this_name) = this_name {
            // A non-arrow function infers as FunctionWithThis(this, visible signature).
            let result_type = match self.infer_expr_type(&lambda)? {
                HirType::FunctionWithThis(_, visible) => *visible,
                other => other,
            };
            let return_type = match &result_type {
                HirType::Function(_, ret) | HirType::CallableFunction(_, _, _, ret) => ret.as_ref().clone(),
                other => return Err(format!("generic function has non-callable type {other:?}")),
            };
            let this_arg = Box::new(HirExpr::Var(this_name.clone()));
            if bind {
                if has_rest && arguments.len() > fixed_count {
                    let HirType::Array(element) = &runtime_parameter_types[fixed_count] else {
                        return Err("specialized generic rest parameter is not an array".into());
                    };
                    let element = element.as_ref().clone();
                    let target_name = format!("__thaw_generic_rest_target_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(target_name.clone(), result_type.clone());
                    bindings.push((target_name.clone(), result_type.clone(), lambda));
                    let mut bound_names = Vec::new();
                    for (index, value) in arguments.into_iter().enumerate() {
                        let expected = if index < fixed_count {
                            &runtime_parameter_types[index]
                        } else { &element };
                        let value = self.coerce_to_declared(expected, value)?;
                        let name = format!("__thaw_generic_rest_bound_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), expected.clone());
                        bindings.push((name.clone(), expected.clone(), value));
                        bound_names.push((name, expected.clone()));
                    }
                    let remaining_fixed = runtime_parameter_types[bound_names.len().min(fixed_count)..fixed_count].to_vec();
                    let optional = optional_parameter_mask(
                        &signature.generic_param_optional[bound_names.len().min(fixed_count)..fixed_count]);
                    let rest_name = format!("__thaw_generic_rest_invocation_{}", self.next_binding);
                    self.next_binding += 1;
                    let mut closure_params = remaining_fixed.iter().enumerate().map(|(index, ty)| HirParam {
                        name: format!("__thaw_generic_rest_param_{index}"), ty: ty.clone(),
                    }).collect::<Vec<_>>();
                    closure_params.push(HirParam {
                        name: rest_name.clone(), ty: HirType::Array(Box::new(element.clone())),
                    });
                    let mut call_args = bound_names[..fixed_count].iter()
                        .map(|(name, _)| HirExpr::Var(name.clone())).collect::<Vec<_>>();
                    call_args.extend(closure_params[..remaining_fixed.len()].iter()
                        .map(|param| HirExpr::Var(param.name.clone())));
                    call_args.push(HirExpr::ArrayConcat(vec![
                        HirExpr::ArrayLit(bound_names[fixed_count..].iter()
                            .map(|(name, _)| HirExpr::Var(name.clone())).collect()),
                        HirExpr::Var(rest_name),
                    ], element.clone()));
                    let body = HirExpr::FunctionCallWithThis(
                        Box::new(HirExpr::Var(target_name.clone())), this_arg,
                        call_args, runtime_parameter_types, return_type.clone());
                    let mut captures = vec![
                        HirParam { name: target_name, ty: result_type },
                        HirParam { name: this_name, ty: this_argument.as_ref().unwrap().1.clone() },
                    ];
                    captures.extend(bound_names.into_iter()
                        .map(|(name, ty)| HirParam { name, ty }));
                    let closure = HirExpr::Lambda(captures, closure_params,
                        return_type.clone(), Box::new(body));
                    let bound = HirExpr::TypedClosure(HirType::CallableFunction(
                        remaining_fixed, optional, Some(Box::new(element)), Box::new(return_type)),
                        Box::new(closure));
                    return self.wrap_call_argument_bindings(bound, &bindings);
                }
                let bound = arguments.into_iter().zip(&runtime_parameter_types)
                    .map(|(argument, expected)| self.coerce_to_declared(expected, argument))
                    .collect::<Result<Vec<_>, _>>()?;
                let bound_count = bound.len();
                let remaining = runtime_parameter_types[bound_count..fixed_count].to_vec();
                let optional = optional_parameter_mask(
                    &signature.generic_param_optional[bound_count..fixed_count]);
                let rest = if has_rest {
                    let HirType::Array(element) = &runtime_parameter_types[fixed_count] else { unreachable!() };
                    Some(element.clone())
                } else { None };
                HirExpr::TypedClosure(HirType::CallableFunction(remaining, optional,
                    rest, Box::new(return_type.clone())), Box::new(
                    HirExpr::FunctionBindThis(Box::new(lambda), this_arg,
                        bound, runtime_parameter_types, return_type)))
            } else {
                HirExpr::FunctionCallWithThis(Box::new(lambda), this_arg,
                    arguments, runtime_parameter_types, return_type)
            }
        } else { HirExpr::Call(Box::new(lambda), arguments) };
        self.wrap_call_argument_bindings(result, &bindings)
    }

    fn generic_arrow_signature(
        &self,
        arrow: &swc_ecma_ast::ArrowExpr,
    ) -> Result<FnSignature, String> {
        let type_params = arrow.type_params.as_ref().ok_or("arrow is not generic")?;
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
                let annotation = match parameter {
                    Pat::Ident(binding) => binding.type_ann.as_ref(),
                    Pat::Rest(rest) => rest.type_ann.as_ref(),
                    _ => return Err("generic arrows require identifier or rest parameters".into()),
                }.ok_or("generic arrow parameters need type annotations")?;
                generic_type_pattern(
                    &annotation.type_ann,
                    &substitutions,
                    self.interfaces,
                    self.generic_interfaces,
                    &mut Vec::new(),
                )
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(FnSignature {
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
                .map(|parameter| matches!(parameter, Pat::Ident(binding) if binding.id.optional))
                .collect(),
            generic_return_type: arrow
                .return_type
                .as_ref()
                .map(|annotation| annotation.type_ann.clone())
                .or_else(|| inferred_generic_arrow_return_type(arrow)),
            generic_return_pattern: None,
            source_omittable: HirOptionalMask::from_bools(
                &arrow.params.iter().map(|parameter| matches!(parameter, Pat::Ident(binding) if binding.id.optional)).collect::<Vec<_>>(),
            ),
            type_predicate: None,
        })
    }

    fn generic_callable_annotation_signature(
        &self,
        ty: &TsType,
    ) -> Result<Option<(FnSignature, Symbol)>, String> {
        let ty = strip_parenthesized_ts_type(ty);
        if let TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(function)) = ty {
            if let Some(type_params) = &function.type_params {
                let label = "inline generic function type";
                return Ok(Some((
                    self.generic_function_type_signature(
                        label,
                        type_params,
                        &function.params,
                        &function.type_ann.type_ann,
                        (function.span.lo.0, function.span.hi.0),
                    )?,
                    label.into(),
                )));
            }
        }
        let TsType::TsTypeRef(reference) = ty else {
            return Ok(None);
        };
        let swc_ecma_ast::TsEntityName::Ident(identifier) = &reference.type_name else {
            return Ok(None);
        };
        if reference.type_params.is_some() {
            return Ok(None);
        }
        let callable_name = identifier.sym.to_string();
        let mut target = callable_name.clone();
        let mut seen = BTreeSet::new();
        loop {
            if let Some(alias) = self.generic_interfaces.function_aliases.get(&target) {
                return Ok(Some((
                    self.generic_function_alias_signature(alias)?,
                    callable_name,
                )));
            }
            if let Some(interface) = self.generic_interfaces.function_interfaces.get(&target) {
                return Ok(Some((
                    self.generic_function_interface_signature(interface)?,
                    callable_name,
                )));
            }
            let Some(next) = self
                .generic_interfaces
                .function_alias_chains
                .get(&target)
                .or_else(|| {
                    self.generic_interfaces
                        .function_interface_chains
                        .get(&target)
                })
                .cloned()
            else {
                return Ok(None);
            };
            if !seen.insert(target.clone()) {
                return Err(format!(
                    "cyclic generic callable type alias `{callable_name}`"
                ));
            }
            target = next;
        }
    }

    fn generic_function_interface_signature(
        &self,
        interface: &TsInterfaceDecl,
    ) -> Result<FnSignature, String> {
        let [TsTypeElement::TsCallSignatureDecl(call)] = interface.body.body.as_slice() else {
            return Err(format!(
                "callable interface `{}` must contain exactly one call signature",
                interface.id.sym
            ));
        };
        let type_params = call.type_params.as_ref().ok_or_else(|| {
            format!(
                "callable interface `{}` does not have a generic call signature",
                interface.id.sym
            )
        })?;
        validate_trailing_type_parameter_defaults(
            "generic callable interface",
            interface.id.sym.as_ref(),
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
        let generic_param_patterns = call
            .params
            .iter()
            .map(|parameter| {
                let TsFnParam::Ident(parameter) = parameter else {
                    return Err(format!(
                        "generic callable interface `{}` requires identifier parameters",
                        interface.id.sym
                    ));
                };
                let annotation = parameter.type_ann.as_ref().ok_or_else(|| {
                    format!(
                        "generic callable interface `{}` parameter `{}` needs an annotation",
                        interface.id.sym, parameter.id.sym
                    )
                })?;
                generic_type_pattern(
                    &annotation.type_ann,
                    &substitutions,
                    self.interfaces,
                    self.generic_interfaces,
                    &mut Vec::new(),
                )
            })
            .collect::<Result<Vec<_>, String>>()?;
        let return_type = call.type_ann.as_ref().ok_or_else(|| {
            format!(
                "generic callable interface `{}` needs a return type",
                interface.id.sym
            )
        })?;
        Ok(FnSignature {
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
            source_range: (interface.span.lo.0, interface.span.hi.0),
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
            generic_param_optional: call
                .params
                .iter()
                .map(|parameter| {
                    matches!(parameter, TsFnParam::Ident(binding) if binding.id.optional)
                })
                .collect(),
            generic_return_type: Some(return_type.type_ann.clone()),
            generic_return_pattern: None,
            source_omittable: HirOptionalMask::from_bools(
                &call.params.iter().map(|parameter| matches!(parameter, TsFnParam::Ident(binding) if binding.id.optional)).collect::<Vec<_>>(),
            ),
            type_predicate: None,
        })
    }

    fn generic_function_alias_signature(
        &self,
        alias: &swc_ecma_ast::TsTypeAliasDecl,
    ) -> Result<FnSignature, String> {
        let (type_params, params, return_type) = match strip_parenthesized_ts_type(&alias.type_ann)
        {
            TsType::TsFnOrConstructorType(TsFnOrConstructorType::TsFnType(function)) => (
                function.type_params.as_ref(),
                function.params.as_slice(),
                Some(function.type_ann.type_ann.as_ref()),
            ),
            TsType::TsTypeLit(literal) => {
                let [TsTypeElement::TsCallSignatureDecl(call)] = literal.members.as_slice() else {
                    return Err(format!(
                        "type alias `{}` is not a generic callable type",
                        alias.id.sym
                    ));
                };
                (
                    call.type_params.as_ref(),
                    call.params.as_slice(),
                    call.type_ann
                        .as_ref()
                        .map(|annotation| annotation.type_ann.as_ref()),
                )
            }
            _ => {
                return Err(format!(
                    "type alias `{}` is not a generic callable type",
                    alias.id.sym
                ))
            }
        };
        let type_params = type_params
            .ok_or_else(|| format!("callable type alias `{}` is not generic", alias.id.sym))?;
        let return_type = return_type.ok_or_else(|| {
            format!(
                "generic callable type alias `{}` needs a return type",
                alias.id.sym
            )
        })?;
        self.generic_function_type_signature(
            &format!("generic function type alias `{}`", alias.id.sym),
            type_params,
            params,
            return_type,
            (alias.span.lo.0, alias.span.hi.0),
        )
    }

    fn generic_function_type_signature(
        &self,
        label: &str,
        type_params: &swc_ecma_ast::TsTypeParamDecl,
        params: &[TsFnParam],
        return_type: &TsType,
        source_range: (u32, u32),
    ) -> Result<FnSignature, String> {
        validate_trailing_type_parameter_defaults(
            label,
            label,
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
        let generic_param_patterns = params
            .iter()
            .map(|parameter| {
                let TsFnParam::Ident(parameter) = parameter else {
                    return Err(format!("{label} requires identifier parameters"));
                };
                let annotation = parameter.type_ann.as_ref().ok_or_else(|| {
                    format!("{label} parameter `{}` needs an annotation", parameter.id.sym)
                })?;
                generic_type_pattern(
                    &annotation.type_ann,
                    &substitutions,
                    self.interfaces,
                    self.generic_interfaces,
                    &mut Vec::new(),
                )
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(FnSignature {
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
            source_range,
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
            generic_param_optional: params
                .iter()
                .map(|parameter| {
                    matches!(parameter, TsFnParam::Ident(binding) if binding.id.optional)
                })
                .collect(),
            generic_return_type: Some(Box::new(return_type.clone())),
            generic_return_pattern: None,
            source_omittable: HirOptionalMask::from_bools(
                &params.iter().map(|parameter| matches!(parameter, TsFnParam::Ident(binding) if binding.id.optional)).collect::<Vec<_>>(),
            ),
            type_predicate: None,
        })
    }

    fn validate_generic_callable_shape(
        &self,
        expected: &FnSignature,
        actual: &FnSignature,
        alias_name: &str,
    ) -> Result<(), String> {
        if actual.generic_return_type.is_none() {
            return Err(format!(
                "generic callable assigned to function type alias `{alias_name}` needs an explicit return type"
            ));
        }
        if expected.generic_type_params.len() != actual.generic_type_params.len()
            || expected.generic_param_patterns.len() != actual.generic_param_patterns.len()
        {
            return Err(format!(
                "generic arrow does not match function type alias `{alias_name}` arity"
            ));
        }
        if expected.generic_param_optional != actual.generic_param_optional {
            return Err(format!(
                "generic callable optional parameters do not match function type alias `{alias_name}`"
            ));
        }
        let canonical = (0..expected.generic_type_params.len())
            .map(|index| {
                HirType::Object(vec![(format!("__generic_parameter_{index}"), HirType::F64)])
            })
            .collect::<Vec<_>>();
        let expected_substitution = expected
            .generic_type_params
            .iter()
            .cloned()
            .zip(canonical.iter().cloned())
            .collect::<HashMap<_, _>>();
        let actual_substitution = actual
            .generic_type_params
            .iter()
            .cloned()
            .zip(canonical.iter().cloned())
            .collect::<HashMap<_, _>>();
        let expected_params = expected
            .generic_param_patterns
            .iter()
            .map(|pattern| instantiate_generic_pattern(pattern, &expected_substitution))
            .collect::<Result<Vec<_>, _>>()?;
        let actual_params = actual
            .generic_param_patterns
            .iter()
            .map(|pattern| instantiate_generic_pattern(pattern, &actual_substitution))
            .collect::<Result<Vec<_>, _>>()?;
        let expected_return = resolve_ts_type_with_substitution(
            expected
                .generic_return_type
                .as_ref()
                .expect("generic alias return type"),
            &expected_substitution,
            self.interfaces,
            self.generic_interfaces,
            &mut Vec::new(),
        )?;
        let mut actual_return = resolve_ts_type_with_substitution(
            actual
                .generic_return_type
                .as_ref()
                .expect("generic callable return type was validated"),
            &actual_substitution,
            self.interfaces,
            self.generic_interfaces,
            &mut Vec::new(),
        )?;
        if actual.is_async && !matches!(actual_return, HirType::Promise(_)) {
            actual_return = HirType::Promise(Box::new(actual_return));
        }
        if expected_params != actual_params || expected_return != actual_return {
            return Err(format!(
                "generic arrow has signature {actual_params:?} -> {actual_return:?}, incompatible with function type alias `{alias_name}` {expected_params:?} -> {expected_return:?}"
            ));
        }
        for (expected_constraint, actual_constraint) in expected
            .generic_type_constraints
            .iter()
            .zip(&actual.generic_type_constraints)
        {
            let expected_constraint = expected_constraint
                .as_ref()
                .map(|constraint| {
                    resolve_ts_type_with_substitution(
                        constraint,
                        &expected_substitution,
                        self.interfaces,
                        self.generic_interfaces,
                        &mut Vec::new(),
                    )
                })
                .transpose()?;
            let actual_constraint = actual_constraint
                .as_ref()
                .map(|constraint| {
                    resolve_ts_type_with_substitution(
                        constraint,
                        &actual_substitution,
                        self.interfaces,
                        self.generic_interfaces,
                        &mut Vec::new(),
                    )
                })
                .transpose()?;
            if expected_constraint != actual_constraint {
                return Err(format!(
                    "generic arrow constraints do not match function type alias `{alias_name}`"
                ));
            }
        }
        for (expected_default, actual_default) in expected
            .generic_type_defaults
            .iter()
            .zip(&actual.generic_type_defaults)
        {
            let expected_default = expected_default
                .as_ref()
                .map(|default| {
                    resolve_ts_type_with_substitution(
                        default,
                        &expected_substitution,
                        self.interfaces,
                        self.generic_interfaces,
                        &mut Vec::new(),
                    )
                })
                .transpose()?;
            let actual_default = actual_default
                .as_ref()
                .map(|default| {
                    resolve_ts_type_with_substitution(
                        default,
                        &actual_substitution,
                        self.interfaces,
                        self.generic_interfaces,
                        &mut Vec::new(),
                    )
                })
                .transpose()?;
            if expected_default != actual_default {
                return Err(format!(
                    "generic arrow defaults do not match function type alias `{alias_name}`"
                ));
            }
        }
        Ok(())
    }

    fn lower_optional_call(&mut self, call: &swc_ecma_ast::OptCall) -> Result<HirExpr, String> {
        let optional_member = match call.callee.as_ref() {
            Expr::Member(member) => Some(member),
            Expr::OptChain(chain) => match chain.base.as_ref() {
                OptChainBase::Member(member) => Some(member),
                OptChainBase::Call(_) => None,
            },
            _ => None,
        };
        if let Some(member) = optional_member {
            let receiver = self.lower_expr(&member.obj)?;
            let receiver_type = self.infer_expr_type(&receiver)?;
            if let Some((payload, absence_kind)) = match receiver_type.clone() {
                HirType::Optional(payload) => Some((payload, 0)),
                HirType::Nullable(payload) => Some((payload, 1)),
                HirType::Nullish(payload) => Some((payload, 2)),
                _ => None,
            } {
                let name = format!("__thaw_optional_method_receiver_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), receiver_type.clone());
                match absence_kind {
                    0 => {
                        self.narrowings
                            .insert(name.clone(), payload.as_ref().clone());
                    }
                    1 => {
                        self.nullable_narrowings
                            .insert(name.clone(), payload.as_ref().clone());
                    }
                    2 => {
                        self.nullish_narrowings
                            .insert(name.clone(), payload.as_ref().clone());
                    }
                    _ => unreachable!(),
                }

                let mut rebound = member.clone();
                rebound.obj = Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                    name.clone().into(),
                    member.span,
                )));
                // `a?.f?.()`: with the receiver narrowed, the member itself may be optional.
                let mut inner = call.clone();
                *inner.callee = Expr::Member(rebound);
                let invoked = self.lower_optional_call(&inner);
                self.narrowings.remove(&name);
                self.nullable_narrowings.remove(&name);
                self.nullish_narrowings.remove(&name);
                let invoked = invoked?;
                let return_type = self.infer_expr_type(&invoked)?;
                let bound = HirExpr::Var(name.clone());
                let is_none = |bound: HirExpr| match absence_kind {
                    0 => HirExpr::OptionalIsNone(Box::new(bound), payload.as_ref().clone()),
                    1 => HirExpr::NullableIsNone(Box::new(bound), payload.as_ref().clone()),
                    2 => HirExpr::NullishIsNone(Box::new(bound), payload.as_ref().clone()),
                    _ => unreachable!(),
                };
                let result = if return_type == HirType::Void {
                    HirExpr::Block(vec![HirStmt::If(
                        is_none(bound),
                        vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Undefined)))],
                        vec![
                            HirStmt::Expr(invoked),
                            HirStmt::Return(Some(HirExpr::Lit(HirLit::Undefined))),
                        ],
                    )])
                } else {
                    let result_type = optional_parameter_type(return_type);
                    let present = self.coerce_to_declared(&result_type, invoked)?;
                    let absent = omitted_parameter_value(&result_type)?;
                    HirExpr::Block(vec![HirStmt::If(
                        is_none(bound),
                        vec![HirStmt::Return(Some(absent))],
                        vec![HirStmt::Return(Some(present))],
                    )])
                };
                return self
                    .wrap_call_argument_bindings(result, &[(name, receiver_type, receiver)]);
            }
            // The receiver is present, but the *property* itself may be an
            // optional function (`o.f?.()`). Reuse the receiver we already
            // lowered (so `new C().f?.()` constructs once) and let the
            // shared target path conditionally invoke the property value;
            // otherwise this is an ordinary member call.
            let property_name = member_property_name(&member.prop);
            // `any.m?.()`: skip the call when the dynamic member is nullish.
            if receiver_type == HirType::Json {
                if let Some(property) = property_name.clone() {
                    let name = format!("__thaw_optional_method_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), HirType::Json);
                    let mut rebound = member.clone();
                    rebound.obj = Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                        name.clone().into(),
                        member.span,
                    )));
                    let mut ordinary = CallExpr::from(call.clone());
                    ordinary.callee = Callee::Expr(Box::new(Expr::Member(rebound)));
                    let invoked = self.lower_call(&ordinary)?;
                    let invoked = self.coerce_to_declared(&HirType::Json, invoked)?;
                    let undefined =
                        self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?;
                    // `any?.m(..)` skips the call when the receiver is nullish; `any.m?.(..)` when the member is.
                    let member_value = if matches!(call.callee.as_ref(), Expr::OptChain(_)) {
                        HirExpr::Var(name.clone())
                    } else {
                        HirExpr::JsonGet(Box::new(HirExpr::Var(name.clone())), property)
                    };
                    let is_nullish = HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                        vec![member_value],
                    );
                    let result = HirExpr::Conditional(
                        Box::new(is_nullish),
                        Box::new(undefined),
                        Box::new(invoked),
                        HirType::Json,
                    );
                    return self
                        .wrap_call_argument_bindings(result, &[(name, HirType::Json, receiver)]);
                }
            }
            let property_uses_optional_target = match (&receiver_type, property_name.as_deref()) {
                (HirType::Object(fields), Some(property)) => fields
                    .iter()
                    .find(|(name, _)| name == property)
                    .is_some_and(|(_, ty)| {
                        matches!(
                            ty,
                            HirType::Function(_, _) | HirType::CallableFunction(..)
                                | HirType::Optional(_) | HirType::Nullable(_) | HirType::Nullish(_)
                        )
                    }),
                _ => false,
            };
            if property_uses_optional_target {
                let property = property_name
                    .ok_or("optional call requires a statically known property")?;
                let field_type = match &receiver_type {
                    HirType::Object(fields) => fields.iter().find(|(name, _)| name == &property)
                        .map(|(_, ty)| ty),
                    _ => None,
                };
                let method_payload = field_type.and_then(|ty| match ty {
                    HirType::Function(params, _) | HirType::CallableFunction(params, ..) => Some(params),
                    HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) =>
                        match payload.as_ref() {
                            HirType::Function(params, _) | HirType::CallableFunction(params, ..) => Some(params),
                            _ => None,
                        },
                    _ => None,
                });
                let receiver_aware = method_payload.is_some_and(|params| params.first()
                    .and_then(FnLowerer::object_method_receiver_fields).is_some());
                if receiver_aware {
                    let receiver_name = format!("__thaw_optional_method_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), receiver_type.clone());
                    let bound = HirExpr::Var(receiver_name.clone());
                    let callee = HirExpr::PropAccess(Box::new(bound.clone()), receiver_type.clone(), property);
                    let invoked = self.lower_optional_call_target(
                        callee, call, Some((bound, receiver_type.clone())))?;
                    return self.wrap_call_argument_bindings(
                        invoked, &[(receiver_name, receiver_type, receiver)],
                    );
                }
                let callee = HirExpr::PropAccess(Box::new(receiver), receiver_type, property);
                return self.lower_optional_call_target(callee, call, None);
            }
            let mut ordinary = CallExpr::from(call.clone());
            ordinary.callee = Callee::Expr(Box::new(Expr::Member(member.clone())));
            return self.lower_call(&ordinary);
        }

        let callee = self.lower_expr(&call.callee)?;
        // `anyFn?.()`: a nullish `any` callee yields undefined instead of calling handle 0.
        if matches!(call.callee.as_ref(), Expr::Ident(_)) && self.infer_expr_type(&callee)? == HirType::Json {
            let invoked = self.lower_call(&CallExpr::from(call.clone()))?;
            let invoked = self.coerce_to_declared(&HirType::Json, invoked)?;
            let undefined = self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?;
            let is_nullish = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_is_nullish".into())), vec![callee]);
            return Ok(HirExpr::Conditional(Box::new(is_nullish), Box::new(undefined), Box::new(invoked), HirType::Json));
        }
        self.lower_optional_call_target(callee, call, None)
    }

    /// Shared tail of `lower_optional_call`: given an already-lowered callee
    /// value, conditionally invoke it when it is
    /// `Optional`/`Nullable`/`Nullish` of a function, else an ordinary call.
    fn lower_optional_call_target(
        &mut self,
        callee: HirExpr,
        call: &swc_ecma_ast::OptCall,
        receiver: Option<(HirExpr, HirType)>,
    ) -> Result<HirExpr, String> {
        let callee_type = self.infer_expr_type(&callee)?;
        let (payload, absence_kind) = match callee_type.clone() {
            HirType::Optional(payload) => (payload, 0),
            HirType::Nullable(payload) => (payload, 1),
            HirType::Nullish(payload) => (payload, 2),
            ty @ (HirType::Function(_, _) | HirType::CallableFunction(..)) =>
                (Box::new(ty), 3),
            _ => return self.lower_call(&CallExpr::from(call.clone())),
        };
        let (params, optional, rest, return_type) = match payload.as_ref() {
            HirType::Function(params, ret) => (
                params.clone(),
                HirOptionalMask::default(),
                None,
                ret.as_ref().clone(),
            ),
            HirType::CallableFunction(params, optional, rest, ret) => (
                params.clone(),
                optional.clone(),
                rest.as_deref().cloned(),
                ret.as_ref().clone(),
            ),
            _ => {
                return Err(format!(
                    "optional call requires a function payload, got {payload:?}"
                ))
            }
        };
        if call.type_args.is_some() {
            return Err("optional native calls do not accept type arguments".into());
        }
        let receiver_offset = usize::from(receiver.is_some());
        let (mut arguments, mut spread_bindings) = self.lower_native_spread_values_with_expected(
            &call.args,
            "optional native call",
            &params[receiver_offset..],
            rest.as_ref(),
        )?;
        if let Some((receiver, receiver_type)) = receiver {
            let fields = Self::object_method_receiver_fields(&params[0])
                .ok_or("object method receiver has no private receiver parameter")?;
            let (this_arg, view_binding) = self.native_object_method_receiver(
                receiver.clone(), &receiver_type, fields,
            )?;
            if let Some(binding) = view_binding { spread_bindings.insert(0, binding); }
            arguments.insert(0, HirExpr::NonArrowReceiverPack {
                value: Box::new(this_arg), declared: HirType::Object(fields.to_vec()),
            });
        }
        if rest.is_none() && crate::lower::implicit_any() {
            self.drop_surplus_arguments(&mut arguments, params.len(), &mut spread_bindings)?;
        }
        if arguments.len() > params.len() && rest.is_none() {
            return Err(format!(
                "optional function accepts {} argument(s), got {}",
                params.len(),
                arguments.len()
            ));
        }
        if arguments.len() < params.len()
            && (arguments.len()..params.len())
                .any(|index| !may_omit_argument(&optional, index, &params[index]))
        {
            return Err(format!(
                "optional function requires at least {} argument(s), got {}",
                optional.first_at_or_after(0).unwrap_or(params.len()),
                arguments.len()
            ));
        }
        let rest_values = rest.as_ref().map(|element| {
            let values = if arguments.len() > params.len() {
                arguments.split_off(params.len())
            } else {
                Vec::new()
            };
            (element, values)
        });
        for parameter in params.iter().skip(arguments.len()) {
            arguments.push(omitted_parameter_value(parameter)?);
        }
        let mut arguments = arguments
            .into_iter()
            .zip(&params)
            .map(|(value, expected)| self.coerce_to_declared(expected, value))
            .collect::<Result<Vec<_>, String>>()?;
        if let Some((element, values)) = rest_values {
            let values = values
                .into_iter()
                .map(|value| self.coerce_to_declared(element, value))
                .collect::<Result<Vec<_>, _>>()?;
            arguments.push(native_rest_array(values, element));
        }

        let name = format!("__thaw_optional_callee_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), callee_type.clone());
        let bound = HirExpr::Var(name.clone());
        let function = match absence_kind {
            0 => HirExpr::OptionalValue(Box::new(bound.clone()), payload.as_ref().clone()),
            1 => HirExpr::NullableValue(Box::new(bound.clone()), payload.as_ref().clone()),
            2 => HirExpr::NullishValue(Box::new(bound.clone()), payload.as_ref().clone()),
            3 => bound.clone(),
            _ => unreachable!(),
        };
        let invoked = HirExpr::Call(Box::new(function), arguments);
        let invoked = self.wrap_call_argument_bindings(invoked, &spread_bindings)?;
        // A statically non-nullable function keeps its declared result type
        // (`callback?.(2)` is `number`); a raw undefined pointer that slipped
        // through from dynamic code throws instead of fabricating an absent
        // value the declared type cannot represent.
        if absence_kind == 3 && return_type != HirType::Void {
            let guarded = self.guard_function_value(
                bound.clone(), &callee_type, "undefined is not a function", invoked,
            )?;
            return self.wrap_call_argument_bindings(guarded, &[(name, callee_type, callee)]);
        }
        // Both an absent outer wrapper and a present wrapper carrying a raw
        // zero function are optional-call short circuits.
        let is_present = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(self.function_observable_absence(bound.clone(), &callee_type)),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
        );
        let is_none = HirExpr::Conditional(
            Box::new(is_present),
            Box::new(HirExpr::Lit(HirLit::Bool(false))),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
            HirType::Bool,
        );
        let result = if return_type == HirType::Void {
            HirExpr::Block(vec![HirStmt::If(
                is_none,
                vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Undefined)))],
                vec![
                    HirStmt::Expr(invoked),
                    HirStmt::Return(Some(HirExpr::Lit(HirLit::Undefined))),
                ],
            )])
        } else {
            let result_type = optional_parameter_type(return_type);
            let present = self.coerce_to_declared(&result_type, invoked)?;
            let absent = omitted_parameter_value(&result_type)?;
            HirExpr::Block(vec![HirStmt::If(
                is_none,
                vec![HirStmt::Return(Some(absent))],
                vec![HirStmt::Return(Some(present))],
            )])
        };
        self.wrap_call_argument_bindings(result, &[(name, callee_type, callee)])
    }
}
