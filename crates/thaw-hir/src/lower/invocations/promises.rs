fn is_untyped_promise_reject(expr: &Expr) -> bool {
    let Expr::Call(call) = expr else {
        return false;
    };
    let Callee::Expr(callee) = &call.callee else {
        return false;
    };
    let Expr::Member(member) = callee.as_ref() else {
        return false;
    };
    matches!(
        (member.obj.as_ref(), &member.prop),
        (Expr::Ident(object), MemberProp::Ident(property))
            if object.sym == *"Promise"
                && property.sym == *"reject"
                && call.type_args.is_none()
    )
}

impl<'a> FnLowerer<'a> {
    /// `Promise.resolve(arg)` as source AST, so awaiting or joining a plain value
    /// goes through the already-tested promise path.
    pub(crate) fn promise_resolve_call(span: swc_common::Span, arg: &Expr) -> CallExpr {
        CallExpr {
            span,
            ctxt: Default::default(),
            callee: Callee::Expr(Box::new(Expr::Member(swc_ecma_ast::MemberExpr {
                span,
                obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                    "Promise".into(),
                    span,
                ))),
                prop: MemberProp::Ident(swc_ecma_ast::IdentName::new("resolve".into(), span)),
            }))),
            args: vec![swc_ecma_ast::ExprOrSpread {
                spread: None,
                expr: Box::new(arg.clone()),
            }],
            type_args: None,
        }
    }

    /// Lowers a `Promise.all`/`allSettled` input; a plain primitive or `any` is joined as
    /// `Promise.resolve(value)`. (`race`/`any` keep rejecting non-promises, which a test pins.)
    fn lower_promise_input(&mut self, expr: &Expr) -> Result<HirExpr, String> {
        let value = self.lower_expr(expr)?;
        let is_async_call = matches!(&value, HirExpr::Call(callee, _)
            if matches!(callee.as_ref(), HirExpr::Var(name)
                if self.signatures.get(name).is_some_and(|signature| signature.is_async)));
        if !is_async_call
            && matches!(
                self.infer_expr_type_inner(&value)?,
                HirType::F64 | HirType::Bool | HirType::Str | HirType::StrLiteral(_) | HirType::Bytes
                    // An `any` may or may not be a thenable; `Promise.resolve` decides at run time.
                    | HirType::Json
            )
        {
            return self.lower_call(&Self::promise_resolve_call(expr.span(), expr));
        }
        // A `void` promise fulfils with `undefined`, which is an ordinary element of the joined result.
        // (`Promise.reject` never fulfils; the combinators give it no element type of its own.)
        let resolves_void = match self.infer_expr_type(&value)? {
            HirType::Promise(inner) => *inner == HirType::Void,
            returned => is_async_call && returned == HirType::Void,
        };
        if resolves_void && !is_untyped_promise_reject(expr) {
            // `any` holding `undefined`: what top-level type inference gives a `void` result.
            let undefined = self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?;
            let callback = HirExpr::Lambda(Vec::new(), Vec::new(), HirType::Json, Box::new(undefined));
            return Ok(HirExpr::PromiseThen(
                Box::new(value), Box::new(callback), HirType::Void, HirType::Json, false, false,
            ));
        }
        Ok(value)
    }

    fn lower_promise_try(&mut self, call: &CallExpr) -> Result<HirExpr, String> {
        let Some((callback_arg, argument_exprs)) = call.args.split_first() else {
            return Err("`Promise.try` expects a callback".into());
        };
        if callback_arg.spread.is_some() {
            return Err("`Promise.try` callback must not be spread".into());
        }
        let (arguments, spread_bindings) =
            self.lower_native_spread_values(argument_exprs, "Promise.try")?;
        let argument_types = arguments
            .iter()
            .map(|argument| self.infer_expr_type(argument))
            .collect::<Result<Vec<_>, _>>()?;
        let expected = match &call.type_args {
            Some(type_args) => {
                let [expected] = type_args.params.as_slice() else {
                    return Err("`Promise.try` expects at most one type argument".into());
                };
                Some(lower_ts_type(
                    expected,
                    self.interfaces,
                    self.generic_interfaces,
                )?)
            }
            None => None,
        };
        let callback = self.lower_promise_callback(
            &callback_arg.expr,
            &argument_types,
            None,
        )?;
        let HirType::Function(_, output) = self.infer_expr_type(&callback)? else {
            unreachable!("Promise.try callback was lowered as a function")
        };
        let (resolved, assimilates) = match output.as_ref() {
            HirType::Promise(inner) => (inner.as_ref().clone(), true),
            output => (output.clone(), false),
        };
        if expected.as_ref().is_some_and(|expected| expected != &resolved) {
            return Err(format!(
                "Promise.try callback resolves to {resolved:?}, expected {:?}",
                expected.unwrap()
            ));
        }
        let callback_name = format!("__thaw_promise_try_callback_{}", self.next_binding);
        self.next_binding += 1;
        let callback_type = self.infer_expr_type(&callback)?;
        self.scope
            .insert(callback_name.clone(), callback_type.clone());
        let mut bindings = vec![(callback_name.clone(), callback_type, callback)];
        bindings.extend(spread_bindings);
        let mut call_arguments = Vec::with_capacity(arguments.len());
        let mut captures = vec![HirParam {
            name: callback_name.clone(),
            ty: self.scope[&callback_name].clone(),
        }];
        for (argument, ty) in arguments.into_iter().zip(argument_types) {
            let name = format!("__thaw_promise_try_arg_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), ty.clone());
            call_arguments.push(HirExpr::Var(name.clone()));
            captures.push(HirParam {
                name: name.clone(),
                ty: ty.clone(),
            });
            bindings.push((name, ty, argument));
        }
        let resolve_name = format!("__thaw_promise_try_resolve_{}", self.next_binding);
        self.next_binding += 1;
        let resolve_params = if resolved == HirType::Void && !assimilates {
            Vec::new()
        } else {
            vec![if assimilates {
                HirType::Promise(Box::new(resolved.clone()))
            } else {
                resolved.clone()
            }]
        };
        let resolve_type = HirType::Function(resolve_params, Box::new(HirType::Void));
        let result = HirExpr::Call(
            Box::new(HirExpr::Var(callback_name)),
            call_arguments,
        );
        let body = if resolved == HirType::Void && !assimilates {
            HirExpr::Block(vec![
                HirStmt::Expr(result),
                HirStmt::Return(Some(HirExpr::Call(
                    Box::new(HirExpr::Var(resolve_name.clone())),
                    Vec::new(),
                ))),
            ])
        } else {
            HirExpr::Call(
                Box::new(HirExpr::Var(resolve_name.clone())),
                vec![result],
            )
        };
        let executor = HirExpr::Lambda(
            captures,
            vec![HirParam {
                name: resolve_name.clone(),
                ty: resolve_type,
            }],
            HirType::Void,
            Box::new(body),
        );
        self.wrap_call_argument_bindings(
            HirExpr::PromiseNew(Box::new(executor), resolved, assimilates, false),
            &bindings,
        )
    }

    fn lower_promise_with_resolvers(&mut self, call: &CallExpr) -> Result<HirExpr, String> {
        if !call.args.is_empty() {
            return Err("`Promise.withResolvers` expects no arguments".into());
        }
        let resolved = match &call.type_args {
            Some(type_args) => {
                let [resolved] = type_args.params.as_slice() else {
                    return Err("`Promise.withResolvers` expects one type argument".into());
                };
                lower_ts_type(resolved, self.interfaces, self.generic_interfaces)?
            }
            None => HirType::Json,
        };
        let resolve_params = if resolved == HirType::Void {
            Vec::new()
        } else {
            vec![resolved.clone()]
        };
        let resolve_type = HirType::Function(resolve_params, Box::new(HirType::Void));
        let reject_type = HirType::Function(vec![HirType::Str], Box::new(HirType::Void));
        let promise_type = HirType::Promise(Box::new(resolved.clone()));
        let result_type = HirType::Object(vec![
            ("promise".into(), promise_type.clone()),
            ("resolve".into(), resolve_type.clone()),
            ("reject".into(), reject_type.clone()),
        ]);
        let result_name = format!("__thaw_with_resolvers_{}", self.next_binding);
        self.next_binding += 1;
        let promise_name = format!("__thaw_with_resolvers_promise_{}", self.next_binding);
        self.next_binding += 1;
        let resolve_name = format!("__thaw_with_resolvers_resolve_{}", self.next_binding);
        self.next_binding += 1;
        let reject_name = format!("__thaw_with_resolvers_reject_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(result_name.clone(), result_type.clone());
        let _ = &promise_name;

        let assign = |field: &str, value: &str| {
            HirStmt::Expr(HirExpr::PropAssign(
                Box::new(HirExpr::Var(result_name.clone())),
                result_type.clone(),
                field.into(),
                Box::new(HirExpr::Var(value.into())),
            ))
        };
        let executor = HirExpr::Lambda(
            vec![HirParam {
                name: result_name.clone(),
                ty: result_type.clone(),
            }],
            vec![
                HirParam {
                    name: resolve_name.clone(),
                    ty: resolve_type,
                },
                HirParam {
                    name: reject_name.clone(),
                    ty: reject_type,
                },
            ],
            HirType::Void,
            Box::new(HirExpr::Block(vec![
                assign("resolve", &resolve_name),
                assign("reject", &reject_name),
                HirStmt::Return(None),
            ])),
        );
        let body = HirExpr::Block(vec![
            HirStmt::Let(
                result_name.clone(),
                result_type.clone(),
                HirExpr::ObjectAlloc(result_type.clone()),
            ),
            // The object's `promise` field takes ownership of the new Promise
            // directly: a local would release it again when this block exits.
            HirStmt::Expr(HirExpr::PropAssign(
                Box::new(HirExpr::Var(result_name.clone())),
                result_type.clone(),
                "promise".into(),
                Box::new(HirExpr::PromiseNew(Box::new(executor), resolved, false, false)),
            )),
            HirStmt::Return(Some(HirExpr::Var(result_name))),
        ]);
        Ok(HirExpr::Call(
            Box::new(HirExpr::Lambda(
                Vec::new(),
                Vec::new(),
                result_type,
                Box::new(body),
            )),
            Vec::new(),
        ))
    }

    fn lower_promise_member_call(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
                if property.sym == *"finally" {
                    let source = self.lower_expr(&member.obj)?;
                    let HirType::Promise(input) = self.infer_expr_type(&source)? else {
                        return Err("`.finally` requires a Promise receiver".into());
                    };
                    let [callback] = call.args.as_slice() else {
                        return Err("`.finally` expects exactly one callback".into());
                    };
                    let (source, callback, bindings) = if callback.spread.is_some() {
                        let source_name = format!("__thaw_promise_source_{}", self.next_binding);
                        self.next_binding += 1;
                        let source_type = HirType::Promise(input.clone());
                        self.scope
                            .insert(source_name.clone(), source_type.clone());
                        let (callbacks, mut bindings) =
                            self.lower_native_spread_values(&call.args, "Promise callback")?;
                        let [callback] = callbacks.as_slice() else {
                            return Err(
                                "`.finally` expects exactly one callback after spread expansion"
                                    .into(),
                            );
                        };
                        self.validate_promise_callback_value(callback, &[], None)?;
                        let callback = self.normalize_promise_callback(callback.clone(), &[])?;
                        bindings.insert(0, (source_name.clone(), source_type, source));
                        (HirExpr::Var(source_name), callback, bindings)
                    } else {
                        (
                            source,
                            self.lower_promise_callback(&callback.expr, &[], None)?,
                            Vec::new(),
                        )
                    };
                    let HirType::Function(_, callback_return) = self.infer_expr_type(&callback)?
                    else {
                        unreachable!()
                    };
                    let result = HirExpr::PromiseFinally(
                        Box::new(source),
                        Box::new(callback),
                        *input,
                        *callback_return,
                    );
                    return self.wrap_call_argument_bindings(result, &bindings);
                }
                if property.sym == *"then"
                    && call.args.len() == 2
                    && call.args.iter().all(|argument| argument.spread.is_none())
                {
                    // Both handlers observe the original settlement. A
                    // fulfillment callback's own failure must not enter the
                    // rejection callback supplied as the second argument.
                    let source = self.lower_expr(&member.obj)?;
                    let HirType::Promise(input) = self.infer_expr_type(&source)? else {
                        return Err("`.then` requires a Promise receiver".into());
                    };
                    let input = input.as_ref().clone();
                    let fulfilled_params = if input == HirType::Void {
                        Vec::new()
                    } else {
                        vec![input.clone()]
                    };
                    let omitted_fulfilled = matches!(
                        call.args[0].expr.as_ref(),
                        Expr::Ident(ident) if ident.sym == *"undefined"
                    ) || matches!(call.args[0].expr.as_ref(), Expr::Lit(Lit::Null(_)));
                    // A callback that always throws has no result of its own;
                    // it takes the other handler's result type.
                    let fulfilled_throws = !omitted_fulfilled
                        && ast_callback_always_throws(&call.args[0].expr);
                    let rejected_throws =
                        ast_callback_always_throws(&call.args[1].expr);
                    let mut early_rejected = None;
                    let mut fulfilled_expected = None;
                    if fulfilled_throws && !rejected_throws {
                        let on_rejected =
                            self.lower_promise_rejection_callback(&call.args[1].expr, None)?;
                        if let HirType::Function(_, rejected_output) = self.infer_expr_type(&on_rejected)? {
                            fulfilled_expected = Some(match rejected_output.as_ref() {
                                HirType::Promise(inner) => inner.as_ref().clone(),
                                other => other.clone(),
                            });
                        }
                        early_rejected = Some(on_rejected);
                    }
                    let fulfilled = if omitted_fulfilled {
                        None
                    } else {
                        let callback = self.lower_promise_callback(
                            &call.args[0].expr,
                            &fulfilled_params,
                            fulfilled_expected.as_ref(),
                        )?;
                        let HirType::Function(_, callback_output) =
                            self.infer_expr_type(&callback)?
                        else {
                            unreachable!()
                        };
                        let (output, flatten) = match callback_output.as_ref() {
                            HirType::Promise(inner) => (inner.as_ref().clone(), true),
                            other => (other.clone(), false),
                        };
                        Some((callback, output, flatten))
                    };
                    let fulfilled_output = fulfilled
                        .as_ref()
                        .map_or_else(|| input.clone(), |(_, output, _)| output.clone());
                    let rejected_expected = (rejected_throws && fulfilled.is_some())
                        .then(|| fulfilled_output.clone());
                    let on_rejected = match early_rejected {
                        Some(done) => done,
                        None => self.lower_promise_rejection_callback(
                            &call.args[1].expr,
                            rejected_expected.as_ref(),
                        )?,
                    };
                    let HirType::Function(_, rejected_output) =
                        self.infer_expr_type(&on_rejected)?
                    else {
                        unreachable!()
                    };
                    let (rejected_output, flatten_rejected) = match rejected_output.as_ref() {
                        HirType::Promise(inner) => (inner.as_ref().clone(), true),
                        other => (other.clone(), false),
                    };
                    let output = Self::promise_output_join(&fulfilled_output, &rejected_output)
                        .ok_or_else(|| format!(
                            "`.then` handlers resolve to incompatible types {fulfilled_output:?} and {rejected_output:?}"
                        ))?;
                    let fulfilled = match fulfilled {
                        Some((callback, callback_output, flatten)) => {
                            let callback = if callback_output == output {
                                callback
                            } else {
                                self.adapt_promise_callback_output(
                                    callback,
                                    &fulfilled_params,
                                    &output,
                                )?
                            };
                            Some((callback, flatten))
                        }
                        None if input != output => Some((
                            self.identity_promise_callback(&input, &output)?,
                            false,
                        )),
                        None => None,
                    };
                    let on_rejected = if rejected_output == output {
                        on_rejected
                    } else {
                        self.adapt_promise_callback_output(
                            on_rejected,
                            &[HirType::Str],
                            &output,
                        )?
                    };
                    let flatten_fulfilled = fulfilled.as_ref().is_some_and(|(_, flatten)| *flatten);
                    return Ok(HirExpr::PromiseThenBoth(
                        Box::new(source),
                        fulfilled.map(|(callback, _)| Box::new(callback)),
                        Box::new(on_rejected),
                        input,
                        output,
                        flatten_fulfilled,
                        flatten_rejected,
                    ));
                }
                if property.sym == *"then" || property.sym == *"catch" {
                    let source = self.lower_expr(&member.obj)?;
                    let HirType::Promise(input) = self.infer_expr_type(&source)? else {
                        return Err(format!("`.{}` requires a Promise receiver", property.sym));
                    };
                    let [callback] = call.args.as_slice() else {
                        return Err(format!("`.{}` expects exactly one callback", property.sym));
                    };
                    let on_rejected = property.sym == *"catch";
                    let callback_input = if on_rejected {
                        HirType::Str
                    } else {
                        input.as_ref().clone()
                    };
                    let callback_params = if !on_rejected && callback_input == HirType::Void {
                        Vec::new()
                    } else {
                        vec![callback_input]
                    };
                    let (source, callback, bindings) = if callback.spread.is_some() {
                        let source_name = format!("__thaw_promise_source_{}", self.next_binding);
                        self.next_binding += 1;
                        let source_type = HirType::Promise(input.clone());
                        self.scope
                            .insert(source_name.clone(), source_type.clone());
                        let (callbacks, mut bindings) =
                            self.lower_native_spread_values(&call.args, "Promise callback")?;
                        let [callback] = callbacks.as_slice() else {
                            return Err(format!(
                                "`.{}` expects exactly one callback after spread expansion",
                                property.sym
                            ));
                        };
                        self.validate_promise_callback_value(callback, &callback_params, None)?;
                        let callback = self.normalize_promise_callback(callback.clone(), &callback_params)?;
                        bindings.insert(0, (source_name.clone(), source_type, source));
                        (HirExpr::Var(source_name), callback, bindings)
                    } else {
                        (
                            source,
                            if on_rejected {
                                let expected = ast_callback_always_throws(&callback.expr)
                                    .then(|| input.as_ref().clone());
                                self.lower_promise_rejection_callback(&callback.expr, expected.as_ref())?
                            } else {
                                self.lower_promise_callback(
                                    &callback.expr,
                                    &callback_params,
                                    None,
                                )?
                            },
                            Vec::new(),
                        )
                    };
                    let HirType::Function(_, callback_output) = self.infer_expr_type(&callback)?
                    else {
                        return Err("a Promise callback that declares `this` is not supported".into());
                    };
                    let (output, flatten) = match callback_output.as_ref() {
                        HirType::Promise(inner) => (inner.as_ref().clone(), true),
                        output => (output.clone(), false),
                    };
                    if on_rejected && output != *input {
                        let common = Self::promise_output_join(input.as_ref(), &output)
                            .ok_or_else(|| format!(
                                "`.catch` callback resolves to {output:?}, incompatible with {:?}",
                                input
                            ))?;
                        let callback = if output == common {
                            callback
                        } else {
                            self.adapt_promise_callback_output(
                                callback,
                                &[HirType::Str],
                                &common,
                            )?
                        };
                        let fulfilled = self.identity_promise_callback(input.as_ref(), &common)?;
                        let result = HirExpr::PromiseThenBoth(
                            Box::new(source),
                            Some(Box::new(fulfilled)),
                            Box::new(callback),
                            input.as_ref().clone(),
                            common,
                            false,
                            flatten,
                        );
                        return self.wrap_call_argument_bindings(result, &bindings);
                    }
                    let result = HirExpr::PromiseThen(
                        Box::new(source),
                        Box::new(callback),
                        input.as_ref().clone(),
                        output,
                        on_rejected,
                        flatten,
                    );
                    return self.wrap_call_argument_bindings(result, &bindings);
                }
        unreachable!("promise member dispatch was checked before lowering")
    }

    /// `Promise.<method>([...])` where every element is a dynamic
    /// thenable (`Json` / `JsValue` -- a live JS engine `Promise` handle,
    /// not a native `ThawPromise`). Returns `Some` with a call to
    /// JS engine's own `Promise.<method>` over the array via
    /// `callDynamicMethod`, which settles the returned promise and hands
    /// back its resolved value as `Json`; `Expr::Await` already treats a
    /// `callDynamicMethod` result as resolved-at-the-boundary, so
    /// `await Promise.all([...])` is that `Json` directly. Returns `None`
    /// (leaving the caller's native-combinator path untouched) for an
    /// empty list, a hole, a spread, or any element that isn't dynamic.
    /// See `docs/design/dynamic-promise-combinators.md`.
    fn try_dynamic_promise_combinator(
        &mut self,
        method: &str,
        elems: &[Option<swc_ecma_ast::ExprOrSpread>],
    ) -> Result<Option<HirExpr>, String> {
        if elems.is_empty() {
            return Ok(None);
        }
        let mut lowered = Vec::with_capacity(elems.len());
        for element in elems {
            let Some(element) = element else {
                return Ok(None);
            };
            if element.spread.is_some() {
                return Ok(None);
            }
            lowered.push(self.lower_expr(&element.expr)?);
        }
        if !lowered.iter().all(|value| {
            matches!(
                self.infer_expr_type(value),
                Ok(HirType::Json | HirType::JsValue)
            )
        }) {
            return Ok(None);
        }
        let laundered = lowered
            .into_iter()
            .map(|value| self.coerce_to_declared(&HirType::Json, value))
            .collect::<Result<Vec<_>, String>>()?;
        let inner = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(laundered))?;
        Ok(Some(self.dynamic_promise_combinator(method, inner)?))
    }

    /// `Promise.<method>(value)` run by the engine, for a `value` only known at run time.
    pub(in crate::lower) fn dynamic_promise_combinator(&mut self, method: &str, value: HirExpr) -> Result<HirExpr, String> {
        let args = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(vec![value]))?;
        let promise_global = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".to_string())),
            vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::GLOBAL_PROMISE.into()))],
        );
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicMethod".to_string())),
            vec![
                promise_global,
                HirExpr::Lit(HirLit::Str(method.to_string())),
                args,
            ],
        ))
    }

    /// `await x` where `x` is `Json`/`any`: a value with a callable `then`
    /// (a user-written thenable) is adopted by `__thaw_defer_thenable`, as
    /// `Promise.resolve` does; any other value is returned as is.
    fn lower_await_json_thenable(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let name = format!("__thaw_await_json_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let ident = || Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.as_str().into(), swc_common::DUMMY_SP));
        let str_lit = |text: &str| Expr::Lit(Lit::Str(swc_ecma_ast::Str {
            span: swc_common::DUMMY_SP, value: text.into(), raw: None,
        }));
        let typeof_of = |arg: Expr| Expr::Unary(swc_ecma_ast::UnaryExpr {
            span: swc_common::DUMMY_SP, op: swc_ecma_ast::UnaryOp::TypeOf, arg: Box::new(arg),
        });
        let strictly = |left: Expr, right: Expr| Expr::Bin(swc_ecma_ast::BinExpr {
            span: swc_common::DUMMY_SP, op: swc_ecma_ast::BinaryOp::EqEqEq,
            left: Box::new(left), right: Box::new(right),
        });
        let then_member = Expr::Member(swc_ecma_ast::MemberExpr {
            span: swc_common::DUMMY_SP,
            obj: Box::new(ident()),
            prop: MemberProp::Ident(swc_ecma_ast::IdentName::new("then".into(), swc_common::DUMMY_SP)),
        });
        let is_object = strictly(typeof_of(ident()), str_lit("object"));
        let not_null = Expr::Bin(swc_ecma_ast::BinExpr {
            span: swc_common::DUMMY_SP, op: swc_ecma_ast::BinaryOp::NotEqEq,
            left: Box::new(ident()),
            right: Box::new(Expr::Lit(Lit::Null(swc_ecma_ast::Null { span: swc_common::DUMMY_SP }))),
        });
        // `then` is read once (a getter is observable) and that same function is the one called
        let then_name = format!("__thaw_await_then_{}", self.next_binding);
        self.next_binding += 1;
        let then_value = self.lower_expr(&Expr::Cond(swc_ecma_ast::CondExpr {
            span: swc_common::DUMMY_SP,
            test: Box::new(Expr::Bin(swc_ecma_ast::BinExpr {
                span: swc_common::DUMMY_SP, op: swc_ecma_ast::BinaryOp::LogicalAnd,
                left: Box::new(is_object), right: Box::new(not_null),
            })),
            cons: Box::new(then_member),
            alt: Box::new(Expr::Lit(Lit::Null(swc_ecma_ast::Null { span: swc_common::DUMMY_SP }))),
        }))?;
        let then_value = self.coerce_to_declared(&HirType::Json, then_value)?;
        self.scope.insert(then_name.clone(), HirType::Json);
        let then_ident = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(then_name.as_str().into(), swc_common::DUMMY_SP));
        let test = self.lower_expr(&strictly(typeof_of(then_ident), str_lit("function")))?;
        let argument = self.coerce_to_declared(&HirType::Json, HirExpr::Var(name.clone()))?;
        let args = self.coerce_to_declared(
            &HirType::Json,
            HirExpr::ArrayLit(vec![argument, HirExpr::Var(then_name.clone())]),
        )?;
        // the adopting promise as a handle, then a real suspension on it (S2), read back as Json
        let handle = HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicMethodHandleRaw".to_string())),
            vec![
                HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".to_string())),
                    vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::GLOBAL_THIS.into()))],
                ),
                HirExpr::Lit(HirLit::Str(crate::compiler_helpers::DEFER_THENABLE.to_string())),
                args,
            ],
        );
        let resolved = HirExpr::Call(
            Box::new(HirExpr::Var("readDynamicValue".to_string())),
            vec![HirExpr::AwaitPromise(
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_js_await_handle".to_string())),
                    vec![handle],
                )),
                HirType::JsValue,
            )],
        );
        let result = HirExpr::Conditional(
            Box::new(test),
            Box::new(resolved),
            Box::new(HirExpr::Await(Box::new(HirExpr::Var(name.clone())))),
            HirType::Json,
        );
        let result = self.wrap_call_argument_bindings(result, &[(then_name, HirType::Json, then_value)])?;
        self.wrap_call_argument_bindings(result, &[(name, HirType::Json, value)])
    }

    fn lower_promise_static_call(
        &mut self,
        callee_name: &str,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        if callee_name == "Promise.allKeyed" || callee_name == "Promise.allSettledKeyed" {
            let all_keyed = callee_name == "Promise.allKeyed";
            let [arg] = call.args.as_slice() else {
                return Err(format!("`{callee_name}` expects exactly one object argument"));
            };
            if arg.spread.is_some() {
                return Err(format!("`{callee_name}` does not support a spread argument"));
            }
            let Expr::Object(object) = arg.expr.as_ref() else {
                return Err(format!("`{callee_name}` requires an object-literal argument"));
            };
            let mut keys = Vec::new();
            let mut promises = Vec::new();
            let mut resolved_types = Vec::new();
            for property in &object.props {
                let swc_ecma_ast::PropOrSpread::Prop(property) = property else {
                    return Err(format!("`{callee_name}` properties must not spread"));
                };
                let swc_ecma_ast::Prop::KeyValue(property) = property.as_ref() else {
                    return Err(format!("`{callee_name}` requires `key: value` entries"));
                };
                let key = match &property.key {
                    swc_ecma_ast::PropName::Ident(ident) => ident.sym.to_string(),
                    swc_ecma_ast::PropName::Str(value) => {
                        value.value.to_string_lossy().into_owned()
                    }
                    _ => return Err(format!("`{callee_name}` requires literal keys")),
                };
                let value = self.lower_expr(&property.value)?;
                let resolved = match self.infer_expr_type(&value)? {
                    HirType::Promise(inner) => *inner,
                    other => other,
                };
                if resolved == HirType::Void {
                    return Err(format!("`{callee_name}` value `{key}` resolves to void"));
                }
                keys.push(key);
                promises.push(value);
                resolved_types.push(resolved);
            }
            let mut bindings = Vec::new();
            let promises = promises
                .into_iter()
                .map(|value| {
                    let ty = self.infer_expr_type(&value)?;
                    let name = format!("__thaw_promise_operand_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), ty.clone());
                    bindings.push((name.clone(), ty, value));
                    Ok(HirExpr::Var(name))
                })
                .collect::<Result<Vec<_>, String>>()?;
            let mut field_types = Vec::new();
            let mut settled_slots: Option<Vec<HirType>> = None;
            let (joined, joined_type) = if all_keyed {
                field_types = resolved_types.clone();
                let homogeneous = !resolved_types.is_empty()
                    && resolved_types.iter().all(|element| element == &resolved_types[0]);
                if homogeneous {
                    (
                        HirExpr::PromiseAll(promises, resolved_types[0].clone()),
                        HirType::Array(Box::new(resolved_types[0].clone())),
                    )
                } else {
                    (
                        HirExpr::PromiseAllTuple(promises, resolved_types.clone()),
                        HirType::Tuple(resolved_types.clone()),
                    )
                }
            } else {
                // Each value settles on its own (`Promise.allSettled([v])`),
                // so heterogeneous element types stay strictly modeled;
                // the heterogeneous settled arrays are then joined as a
                // tuple.
                let mut slots = Vec::with_capacity(promises.len());
                let mut settled_promises = Vec::with_capacity(promises.len());
                for (value, resolved) in promises.into_iter().zip(resolved_types.iter()) {
                    let settled = promise_settled_result_type(resolved.clone());
                    field_types.push(settled.clone());
                    slots.push(HirType::Array(Box::new(settled)));
                    settled_promises.push(HirExpr::PromiseAllSettled(
                        vec![value],
                        resolved.clone(),
                    ));
                }
                settled_slots = Some(slots.clone());
                (
                    HirExpr::PromiseAllTuple(settled_promises, slots.clone()),
                    HirType::Tuple(slots),
                )
            };
            let results_name = format!("__thaw_keyed_results_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(results_name.clone(), joined_type.clone());
            let slot_type = |index: usize| match &joined_type {
                HirType::Array(element) => element.as_ref().clone(),
                HirType::Tuple(elements) => elements[index].clone(),
                other => unreachable!("keyed combinator joined type {other:?}"),
            };
            let fields = keys
                .iter()
                .enumerate()
                .map(|(index, key)| {
                    let slot = slot_type(index);
                    let mut value = HirExpr::TypedIndex(
                        Box::new(HirExpr::Var(results_name.clone())),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        slot,
                    );
                    if settled_slots.is_some() {
                        // Unwrap the per-key `[settled]` array to the entry.
                        value = HirExpr::TypedIndex(
                            Box::new(value),
                            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                            field_types[index].clone(),
                        );
                    }
                    (key.clone(), value)
                })
                .collect::<Vec<_>>();
            let result_object = HirExpr::ObjectLit(fields);
            let output_type = self.infer_expr_type(&result_object)?;
            let body = HirExpr::Block(vec![HirStmt::Return(Some(result_object))]);
            let mut referenced = BTreeSet::new();
            collect_referenced_bindings(&body, &mut referenced);
            let captures = referenced
                .into_iter()
                .filter(|captured| captured != &results_name)
                .filter_map(|captured| {
                    self.scope
                        .get(&captured)
                        .cloned()
                        .map(|ty| HirParam { name: captured, ty })
                })
                .collect();
            let callback = HirExpr::Lambda(
                captures,
                vec![HirParam {
                    name: results_name,
                    ty: joined_type.clone(),
                }],
                output_type.clone(),
                Box::new(body),
            );
            return self.wrap_call_argument_bindings(
                HirExpr::PromiseThen(
                    Box::new(joined),
                    Box::new(callback),
                    joined_type,
                    output_type,
                    false,
                    false,
                ),
                &bindings,
            );
        }

        if callee_name == "Promise.all" {
            let [arg] = call.args.as_slice() else {
                return Err("`Promise.all` expects exactly one array argument".into());
            };
            if arg.spread.is_some() {
                let (arguments, bindings) =
                    self.lower_native_spread_values(&call.args, "Promise.all")?;
                let [value] = arguments.as_slice() else {
                    return Err("`Promise.all` expects exactly one array argument".into());
                };
                let result = self.lower_spread_promise_combinator(value.clone(), "all")?;
                return self.wrap_call_argument_bindings(result, &bindings);
            }
            let Expr::Array(array) = arg.expr.as_ref() else {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_spread_promise_combinator(values, "all");
            };
            if array
                .elems
                .iter()
                .flatten()
                .any(|element| element.spread.is_some())
            {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_spread_promise_combinator(values, "all");
            }
            if let Some(dynamic) = self.try_dynamic_promise_combinator("all", &array.elems)? {
                return Ok(dynamic);
            }
            let mut element_types = Vec::new();
            let promises = array
                .elems
                .iter()
                .enumerate()
                .map(|(index, element)| {
                    let Some(element) = element else {
                        return Err(format!("Promise.all element {index} is missing"));
                    };
                    if element.spread.is_some() {
                        return Err("spread elements are not supported in `Promise.all`".into());
                    }
                    let value = self.lower_promise_input(&element.expr)?;
                    let resolved = match self.infer_expr_type(&value)? {
                        HirType::Promise(inner) => *inner,
                        returned
                            if matches!(&value, HirExpr::Call(callee, _)
                                if matches!(callee.as_ref(), HirExpr::Var(name)
                                    if self.signatures.get(name).is_some_and(|signature| signature.is_async))) => returned,
                        other => Err(format!(
                            "Promise.all element {index} must be a Promise, got {other:?}"
                        ))?,
                    };
                    if resolved == HirType::Void
                        && !is_untyped_promise_reject(&element.expr)
                    {
                        return Err(format!("Promise.all element {index} resolves to void"));
                    }
                    element_types.push(resolved);
                    Ok(value)
                })
                .collect::<Result<Vec<_>, String>>()?;
            let mut bindings = Vec::new();
            let promises = promises
                .into_iter()
                .map(|value| {
                    let ty = self.infer_expr_type(&value)?;
                    let name = format!("__thaw_promise_operand_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), ty.clone());
                    bindings.push((name.clone(), ty, value));
                    Ok(HirExpr::Var(name))
                })
                .collect::<Result<Vec<_>, String>>()?;
            let first = element_types.first().cloned().unwrap_or(HirType::F64);
            let result = if element_types.iter().all(|element| element == &first) {
                HirExpr::PromiseAll(promises, first)
            } else {
                HirExpr::PromiseAllTuple(promises, element_types)
            };
            return self.wrap_call_argument_bindings(result, &bindings);
        }

        if callee_name == "Promise.allSettled" {
            let [arg] = call.args.as_slice() else {
                return Err("`Promise.allSettled` expects exactly one array argument".into());
            };
            if arg.spread.is_some() {
                let (arguments, bindings) =
                    self.lower_native_spread_values(&call.args, "Promise.allSettled")?;
                let [value] = arguments.as_slice() else {
                    return Err(
                        "`Promise.allSettled` expects exactly one array argument".into(),
                    );
                };
                let result =
                    self.lower_spread_promise_combinator(value.clone(), "allSettled")?;
                return self.wrap_call_argument_bindings(result, &bindings);
            }
            let Expr::Array(array) = arg.expr.as_ref() else {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_all_settled_array_value(values);
            };
            if array
                .elems
                .iter()
                .flatten()
                .any(|element| element.spread.is_some())
            {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_all_settled_array_value(values);
            }
            if let Some(dynamic) =
                self.try_dynamic_promise_combinator("allSettled", &array.elems)?
            {
                return Ok(dynamic);
            }
            if !array.elems.is_empty() && array.elems.iter().all(Option::is_some) {
                let mut inputs = Vec::with_capacity(array.elems.len());
                let mut keep_native_record = false;
                for element in array.elems.iter().flatten() {
                    let probe = self.lower_expr(&element.expr)?;
                    let probe_type = self.infer_expr_type(&probe)?;
                    // ponytail: a discriminated-union value cannot be read back from the
                    // Json entry (Json -> union decoding is not reliable), so such
                    // inputs keep the typed native record below.
                    keep_native_record |= matches!(&probe_type,
                        HirType::Promise(inner) if matches!(inner.as_ref(), HirType::Union(_)));
                    let is_async_call = matches!(&probe, HirExpr::Call(callee, _)
                        if matches!(callee.as_ref(), HirExpr::Var(name)
                            if self.signatures.get(name).is_some_and(|signature| signature.is_async)));
                    let void = is_untyped_promise_reject(&element.expr)
                        || matches!(&probe_type, HirType::Promise(inner) if **inner == HirType::Void);
                    // A plain value settles as fulfilled; wrap it so the wrapper awaits a Promise.
                    let plain = !matches!(probe_type, HirType::Promise(_)) && !is_async_call;
                    let input = element.expr.as_ref().clone();
                    let inline = is_untyped_promise_reject(&element.expr);
                    inputs.push((if plain { settled_ast::promise_resolve(input) } else { input }, void, inline));
                }
                if !keep_native_record {
                    return self.lower_expr(&settled_ast::settle_all_literal(inputs));
                }
            }
            let mut element_type = None;
            let promises = array
                .elems
                .iter()
                .enumerate()
                .map(|(index, element)| {
                    let Some(element) = element else {
                        return Err(format!("Promise.allSettled element {index} is missing"));
                    };
                    if element.spread.is_some() {
                        return Err(
                            "spread elements are not supported in `Promise.allSettled`".into(),
                        );
                    }
                    let value = self.lower_promise_input(&element.expr)?;
                    let resolved = match self.infer_expr_type(&value)? {
                        HirType::Promise(inner) => *inner,
                        returned
                            if matches!(&value, HirExpr::Call(callee, _)
                                if matches!(callee.as_ref(), HirExpr::Var(name)
                                    if self.signatures.get(name).is_some_and(|signature| signature.is_async))) => returned,
                        other => Err(format!(
                            "Promise.allSettled element {index} must be a Promise, got {other:?}"
                        ))?,
                    };
                    if resolved == HirType::Void {
                        if is_untyped_promise_reject(&element.expr) {
                            return Ok(value);
                        }
                        return Err(format!(
                            "Promise.allSettled element {index} resolves to void"
                        ));
                    }
                    if let Some(expected) = &element_type {
                        if expected != &resolved {
                            return Err(format!(
                                "Promise.allSettled element {index} resolves to {resolved:?}, expected {expected:?}"
                            ));
                        }
                    } else {
                        element_type = Some(resolved);
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>, String>>()?;
            let mut bindings = Vec::new();
            let promises = promises
                .into_iter()
                .map(|value| {
                    let ty = self.infer_expr_type(&value)?;
                    let name = format!("__thaw_promise_operand_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), ty.clone());
                    bindings.push((name.clone(), ty, value));
                    Ok(HirExpr::Var(name))
                })
                .collect::<Result<Vec<_>, String>>()?;
            return self.wrap_call_argument_bindings(
                HirExpr::PromiseAllSettled(promises, element_type.unwrap_or(HirType::F64)),
                &bindings,
            );
        }

        if callee_name == "Promise.race" {
            let [arg] = call.args.as_slice() else {
                return Err("`Promise.race` expects exactly one array argument".into());
            };
            if arg.spread.is_some() {
                let (arguments, bindings) =
                    self.lower_native_spread_values(&call.args, "Promise.race")?;
                let [value] = arguments.as_slice() else {
                    return Err("`Promise.race` expects exactly one array argument".into());
                };
                let result = self.lower_spread_promise_combinator(value.clone(), "race")?;
                return self.wrap_call_argument_bindings(result, &bindings);
            }
            let Expr::Array(array) = arg.expr.as_ref() else {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_spread_promise_combinator(values, "race");
            };
            if array
                .elems
                .iter()
                .flatten()
                .any(|element| element.spread.is_some())
            {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_spread_promise_combinator(values, "race");
            }
            if let Some(dynamic) = self.try_dynamic_promise_combinator("race", &array.elems)? {
                return Ok(dynamic);
            }
            let mut element_type = None;
            let promises = array
                .elems
                .iter()
                .enumerate()
                .map(|(index, element)| {
                    let Some(element) = element else {
                        return Err(format!("Promise.race element {index} is missing"));
                    };
                    if element.spread.is_some() {
                        return Err("spread elements are not supported in `Promise.race`".into());
                    }
                    let value = self.lower_promise_input(&element.expr)?;
                    let resolved = match self.infer_expr_type(&value)? {
                        HirType::Promise(inner) => *inner,
                        returned
                            if matches!(&value, HirExpr::Call(callee, _)
                                if matches!(callee.as_ref(), HirExpr::Var(name)
                                    if self.signatures.get(name).is_some_and(|signature| signature.is_async))) => returned,
                        other => Err(format!(
                            "Promise.race element {index} must be a Promise, got {other:?}"
                        ))?,
                    };
                    if resolved == HirType::Void {
                        if is_untyped_promise_reject(&element.expr) {
                            return Ok(value);
                        }
                        return Err(format!("Promise.race element {index} resolves to void"));
                    }
                    if let Some(expected) = &element_type {
                        if expected != &resolved {
                            return Err(format!(
                                "Promise.race element {index} resolves to {resolved:?}, expected {expected:?}"
                            ));
                        }
                    } else {
                        element_type = Some(resolved);
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(HirExpr::PromiseRace(
                promises,
                element_type.unwrap_or(HirType::F64),
            ));
        }

        if callee_name == "Promise.any" {
            let [arg] = call.args.as_slice() else {
                return Err("`Promise.any` expects exactly one array argument".into());
            };
            if arg.spread.is_some() {
                let (arguments, bindings) =
                    self.lower_native_spread_values(&call.args, "Promise.any")?;
                let [value] = arguments.as_slice() else {
                    return Err("`Promise.any` expects exactly one array argument".into());
                };
                let result = self.lower_spread_promise_combinator(value.clone(), "any")?;
                return self.wrap_call_argument_bindings(result, &bindings);
            }
            let Expr::Array(array) = arg.expr.as_ref() else {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_spread_promise_combinator(values, "any");
            };
            if array
                .elems
                .iter()
                .flatten()
                .any(|element| element.spread.is_some())
            {
                let values = self.lower_expr(&arg.expr)?;
                return self.lower_spread_promise_combinator(values, "any");
            }
            if let Some(dynamic) = self.try_dynamic_promise_combinator("any", &array.elems)? {
                return Ok(dynamic);
            }
            let mut element_type = None;
            let promises = array
                .elems
                .iter()
                .enumerate()
                .map(|(index, element)| {
                    let Some(element) = element else {
                        return Err(format!("Promise.any element {index} is missing"));
                    };
                    if element.spread.is_some() {
                        return Err("spread elements are not supported in `Promise.any`".into());
                    }
                    let value = self.lower_promise_input(&element.expr)?;
                    let resolved = match self.infer_expr_type(&value)? {
                        HirType::Promise(inner) => *inner,
                        returned
                            if matches!(&value, HirExpr::Call(callee, _)
                                if matches!(callee.as_ref(), HirExpr::Var(name)
                                    if self.signatures.get(name).is_some_and(|signature| signature.is_async))) => returned,
                        other => Err(format!(
                            "Promise.any element {index} must be a Promise, got {other:?}"
                        ))?,
                    };
                    if resolved == HirType::Void {
                        if is_untyped_promise_reject(&element.expr) {
                            return Ok(value);
                        }
                        return Err(format!("Promise.any element {index} resolves to void"));
                    }
                    if let Some(expected) = &element_type {
                        if expected != &resolved {
                            return Err(format!(
                                "Promise.any element {index} resolves to {resolved:?}, expected {expected:?}"
                            ));
                        }
                    } else {
                        element_type = Some(resolved);
                    }
                    Ok(value)
                })
                .collect::<Result<Vec<_>, String>>()?;
            return Ok(HirExpr::PromiseAny(
                promises,
                element_type.unwrap_or(HirType::F64),
            ));
        }
        unreachable!("promise static dispatch was checked before lowering")
    }
}

impl<'a> FnLowerer<'a> {
    /// `Promise.allSettled(values)` for an already lowered array value: a typed
    /// array settles through per-input wrappers, anything dynamic keeps the
    /// runtime combinator.
    fn lower_all_settled_array_value(&mut self, values: HirExpr) -> Result<HirExpr, String> {
        let ty = self.infer_expr_type(&values)?;
        let union_values = matches!(&ty, HirType::Array(element)
            if matches!(element.as_ref(), HirType::Promise(inner) if matches!(inner.as_ref(), HirType::Union(_))));
        if !matches!(ty, HirType::Array(_)) || union_values {
            return self.lower_spread_promise_combinator(values, "allSettled");
        }
        let name = format!("__thaw_settle_inputs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), ty.clone());
        let void = matches!(&ty, HirType::Array(element)
            if matches!(element.as_ref(), HirType::Promise(inner) if **inner == HirType::Void));
        let resolve = matches!(&ty, HirType::Array(element)
            if !matches!(element.as_ref(), HirType::Promise(_)));
        let rewritten = settled_ast::settle_all_mapped(Expr::Ident(
            swc_ecma_ast::Ident::new_no_ctxt(name.clone().into(), swc_common::DUMMY_SP),
        ), void, resolve);
        let result = self.lower_expr(&rewritten)?;
        self.wrap_call_argument_bindings(result, &[(name, ty, values)])
    }
}

// `Promise.allSettled` is lowered as `Promise.all` over one async settle
// wrapper per input, so every entry has the per-status shape of Node
// (`{status, value}` / `{status, reason}`) and `reason` is the caught value
// itself instead of its native text encoding. The wrapper is built as a
// TypeScript AST and lowered like user code:
//
//   (async (): Promise<any> => {
//     try { const value = await INPUT; return { status: 'fulfilled', value }; }
//     catch (e: any) { const r: any = e; return { status: 'rejected', reason: r }; }
//   })()
mod settled_ast {
    use swc_common::{SyntaxContext, DUMMY_SP};
    use swc_ecma_ast::*;

    fn ident(name: &str) -> Ident {
        Ident::new_no_ctxt(name.into(), DUMMY_SP)
    }

    fn any_ann() -> Box<TsTypeAnn> {
        Box::new(TsTypeAnn {
            span: DUMMY_SP,
            type_ann: Box::new(TsType::TsKeywordType(TsKeywordType {
                span: DUMMY_SP,
                kind: TsKeywordTypeKind::TsAnyKeyword,
            })),
        })
    }

    fn binding(name: &str, any: bool) -> Pat {
        Pat::Ident(BindingIdent {
            id: ident(name),
            type_ann: any.then(any_ann),
        })
    }

    fn const_decl(name: &str, any: bool, init: Expr) -> Stmt {
        Stmt::Decl(Decl::Var(Box::new(VarDecl {
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            kind: VarDeclKind::Const,
            declare: false,
            decls: vec![VarDeclarator {
                span: DUMMY_SP,
                name: binding(name, any),
                init: Some(Box::new(init)),
                definite: false,
            }],
        })))
    }

    fn key_value(key: &str, value: Expr) -> PropOrSpread {
        PropOrSpread::Prop(Box::new(Prop::KeyValue(KeyValueProp {
            key: PropName::Ident(IdentName::new(key.into(), DUMMY_SP)),
            value: Box::new(value),
        })))
    }

    fn status(text: &str) -> PropOrSpread {
        key_value(
            "status",
            Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: text.into(), raw: None })),
        )
    }

    fn returned(props: Vec<PropOrSpread>) -> Stmt {
        Stmt::Return(ReturnStmt {
            span: DUMMY_SP,
            arg: Some(Box::new(Expr::Object(ObjectLit { span: DUMMY_SP, props }))),
        })
    }

    fn block(stmts: Vec<Stmt>) -> BlockStmt {
        BlockStmt { span: DUMMY_SP, ctxt: SyntaxContext::empty(), stmts }
    }

    fn promise_any() -> Box<TsTypeAnn> {
        Box::new(TsTypeAnn {
            span: DUMMY_SP,
            type_ann: Box::new(TsType::TsTypeRef(TsTypeRef {
                span: DUMMY_SP,
                type_name: TsEntityName::Ident(ident("Promise")),
                type_params: Some(Box::new(TsTypeParamInstantiation {
                    span: DUMMY_SP,
                    params: vec![any_ann().type_ann],
                })),
            })),
        })
    }

    /// The async settle wrapper over `input`; `params` are the arrow's own
    /// parameters (empty for an immediately invoked wrapper).
    fn settle_arrow(input: Expr, params: Vec<Pat>, void: bool) -> ArrowExpr {
        let await_input = Expr::Await(AwaitExpr { span: DUMMY_SP, arg: Box::new(input) });
        let value = Expr::Ident(ident("value"));
        // A void input has no value to bind: it settles with `value: undefined`.
        let fulfilled = if void {
            vec![
                Stmt::Expr(ExprStmt { span: DUMMY_SP, expr: Box::new(await_input) }),
                returned(vec![
                    status("fulfilled"),
                    key_value("value", Expr::Ident(ident("undefined"))),
                ]),
            ]
        } else {
            vec![
                const_decl("value", false, await_input),
                returned(vec![status("fulfilled"), key_value("value", value)]),
            ]
        };
        let try_stmt = Stmt::Try(Box::new(TryStmt {
            span: DUMMY_SP,
            block: block(fulfilled),
            handler: Some(CatchClause {
                span: DUMMY_SP,
                param: Some(binding("e", true)),
                body: block(vec![
                    const_decl("r", true, Expr::Ident(ident("e"))),
                    returned(vec![
                        status("rejected"),
                        key_value("reason", Expr::Ident(ident("r"))),
                    ]),
                ]),
            }),
            finalizer: None,
        }));
        ArrowExpr {
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            params,
            body: Box::new(ArrowFunctionBody::FunctionBody(FunctionBody {
                span: DUMMY_SP,
                stmts: vec![try_stmt],
            })),
            is_async: true,
            is_generator: false,
            type_params: None,
            return_type: Some(promise_any()),
        }
    }

    fn call(callee: Expr, args: Vec<Expr>) -> Expr {
        Expr::Call(CallExpr {
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            callee: Callee::Expr(Box::new(callee)),
            args: args
                .into_iter()
                .map(|expr| ExprOrSpread { spread: None, expr: Box::new(expr) })
                .collect(),
            type_args: None,
        })
    }

    fn member(object: Expr, property: &str) -> Expr {
        Expr::Member(MemberExpr {
            span: DUMMY_SP,
            obj: Box::new(object),
            prop: MemberProp::Ident(IdentName::new(property.into(), DUMMY_SP)),
        })
    }

    /// `(async () => settle(INPUT))()`: keeps a rejection's original value (a primitive or
    /// object passed to `Promise.reject`), at the price of settling this input inline.
    fn settle_iife(input: Expr, void: bool) -> Expr {
        let arrow = settle_arrow(input, Vec::new(), void);
        call(Expr::Paren(ParenExpr { span: DUMMY_SP, expr: Box::new(Expr::Arrow(arrow)) }), Vec::new())
    }

    fn handler(param: &str, props: Vec<PropOrSpread>, takes_param: bool) -> Expr {
        Expr::Arrow(ArrowExpr {
            span: DUMMY_SP,
            ctxt: SyntaxContext::empty(),
            params: if takes_param { vec![binding(param, true)] } else { Vec::new() },
            body: Box::new(ArrowFunctionBody::Expr(Box::new(Expr::Paren(ParenExpr {
                span: DUMMY_SP,
                expr: Box::new(Expr::Object(ObjectLit { span: DUMMY_SP, props })),
            })))),
            is_async: false,
            is_generator: false,
            type_params: None,
            return_type: Some(any_ann()),
        })
    }

    /// `INPUT.then(value => ({status: 'fulfilled', value}), reason => ({status: 'rejected', reason}))`
    /// -- unlike an immediately invoked async wrapper, every input settles
    /// concurrently on the event loop.
    pub(super) fn settle_now(input: Expr, void: bool) -> Expr {
        let fulfilled = if void {
            handler("value", vec![status("fulfilled"), key_value("value", Expr::Ident(ident("undefined")))], false)
        } else {
            handler("value", vec![status("fulfilled"), key_value("value", Expr::Ident(ident("value")))], true)
        };
        let rejected = handler(
            "reason",
            vec![status("rejected"), key_value("reason", Expr::Ident(ident("reason")))],
            true,
        );
        call(member(input, "then"), vec![fulfilled, rejected])
    }

    /// `Promise.resolve(INPUT)`: a plain value settles as fulfilled.
    pub(super) fn promise_resolve(input: Expr) -> Expr {
        call(member(Expr::Ident(ident("Promise")), "resolve"), vec![input])
    }

    /// `Promise.all(ARRAY.map(async (p): Promise<any> => settle(p)))`
    pub(super) fn settle_all_mapped(array: Expr, void: bool, resolve: bool) -> Expr {
        let parameter = binding("__thaw_settle_input", false);
        let input = Expr::Ident(ident("__thaw_settle_input"));
        let input = if resolve { promise_resolve(input) } else { input };
        let arrow = settle_arrow(input, vec![parameter], void);
        let mapped = call(member(array, "map"), vec![Expr::Arrow(arrow)]);
        call(member(Expr::Ident(ident("Promise")), "all"), vec![mapped])
    }

    /// `Promise.all([settle(INPUT), ...])`
    pub(super) fn settle_all_literal(inputs: Vec<(Expr, bool, bool)>) -> Expr {
        let elems = inputs
            .into_iter()
            .map(|(input, void, inline)| {
                let settled = if inline { settle_iife(input, void) } else { settle_now(input, void) };
                Some(ExprOrSpread { spread: None, expr: Box::new(settled) })
            })
            .collect();
        call(
            member(Expr::Ident(ident("Promise")), "all"),
            vec![Expr::Array(ArrayLit { span: DUMMY_SP, elems })],
        )
    }
}
