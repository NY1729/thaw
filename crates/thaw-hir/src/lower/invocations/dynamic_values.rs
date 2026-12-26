impl<'a> FnLowerer<'a> {
    /// Marshals a dynamic call's raw AST arguments into the one JSON array
    /// `callDynamicValue`/`callDynamicValueHandle` both expect. Shared by
    /// `lower_dynamic_value_call` (callee is a named `JsValue` binding) and
    /// `lower_dynamic_value_call_on` (callee is an arbitrary already-lowered
    /// `HirExpr`, e.g. the result of `make(x)` where `make` returns a live
    /// callable value rather than a native function).
    fn dynamic_call_args_json(
        &mut self,
        args: &[swc_ecma_ast::ExprOrSpread],
        native_views_from: Option<usize>,
    ) -> Result<HirExpr, String> {
        if args.iter().any(|argument| argument.spread.is_some()) {
            // `f(a, ...xs)`: the argument list is the array literal `[a, ...xs]`.
            let span = args.first().map_or(swc_common::DUMMY_SP, |argument| argument.expr.span());
            let list = Expr::Array(swc_ecma_ast::ArrayLit {
                span,
                elems: args.iter().cloned().map(Some).collect(),
            });
            let value = self.lower_expr_with_expected_type(&list, Some(&HirType::Json))?;
            return self.coerce_to_declared(&HirType::Json, value);
        }
        let values = args
            .iter()
            .enumerate()
            .map(|(index, argument)| {
                if native_views_from.is_some_and(|start| index >= start) {
                    return self.lower_timer_argument_json(&argument.expr);
                }
                let value = if let Some(value) =
                    self.ambient_js_export_argument(&argument.expr, argument.spread.is_some())
                {
                    value
                } else {
                    match argument.expr.as_ref() {
                        Expr::Arrow(arrow) => self.lower_contextual_arrow(
                            arrow,
                            &vec![HirType::JsValue; arrow.params.len()],
                            None,
                        )?,
                        _ => self.lower_expr_with_expected_type(
                            &argument.expr,
                            Some(&HirType::JsValue),
                        )?,
                    }
                };
                let timer_callback = native_views_from.is_some()
                    && index == 0
                    && matches!(
                        self.infer_expr_type(&value)?,
                        HirType::Function(..)
                            | HirType::CallableFunction(..)
                            | HirType::FunctionWithThis(..)
                    );
                let value = if timer_callback {
                    // Timer callback arguments need graph handles to keep native collection views live.
                    let value = self.coerce_to_declared(&HirType::JsValue, value)?;
                    match value {
                        HirExpr::Call(callee, args)
                            if matches!(callee.as_ref(), HirExpr::Var(name) if name == "registerNativeCallback") =>
                        {
                            // The registration is a fresh lease: hand it to the Json argument instead of leaving a
                            // borrowed copy for the arena (which an async loop never resets).
                            return Ok(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_json_from_consumed_dynamic".into())),
                                vec![HirExpr::Call(
                                    Box::new(HirExpr::Var("registerNativeCallbackGraph".into())),
                                    args,
                                )],
                            ));
                        }
                        other => other,
                    }
                } else {
                    value
                };
                self.coerce_to_declared(&HirType::Json, value)
            })
            .collect::<Result<Vec<_>, String>>()?;
        // A fresh consumed projection (a native array/collection view handed to a timer) is an owned Box that the
        // generated `Array<Json>` wrapper would leave to the arena: it holds a Host lease until the arena resets,
        // which an async loop never reaches. The owned argument array destroys each Box once it is cloned in.
        if values.iter().any(Self::is_owned_consumed_dynamic_json) {
            return Ok(HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_argument_array".into())), values));
        }
        self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(values))
    }

    fn lower_timer_argument_json(&mut self, expr: &swc_ecma_ast::Expr) -> Result<HirExpr, String> {
        if let Some(value) = self.ambient_js_export_argument(expr, false) {
            return self.coerce_to_declared(&HirType::Json, value);
        }
        let value = match expr {
            swc_ecma_ast::Expr::Arrow(arrow) => self.lower_contextual_arrow(
                arrow,
                &vec![HirType::JsValue; arrow.params.len()],
                None,
            )?,
            _ => self.lower_expr(expr)?,
        };
        let actual = self.infer_expr_type(&value)?;
        let is_bytes = self.infer_expr_type_inner(&value)?.is_bytes();
        // Timer records retain their JS arguments after this call returns. Send native
        // collections through their existing owner-backed views instead of JSON snapshots.
        let view = if is_bytes {
            None
        } else {
            match &actual {
                HirType::Array(element) => self.lower_native_array_as_dynamic_view(value.clone(), element).ok(),
                HirType::Map(..) | HirType::Set(_) if Self::native_collection_view_supported(&actual) => {
                    self.lower_native_collection_as_dynamic_view(value.clone(), &actual).ok()
                }
                _ => None,
            }
        };
        if let Some(view) = view {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_from_consumed_dynamic".into())),
                vec![view],
            ));
        }
        self.coerce_to_declared(&HirType::Json, value)
    }

    fn lower_dynamic_value_call_on(
        &mut self,
        callee: HirExpr,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<HirExpr, String> {
        let values = self.dynamic_call_args_json(args, None)?;
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueHandle".into())),
            vec![callee, values],
        ))
    }

    fn lower_dynamic_value_call(
        &mut self,
        callee: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
        expected: Option<&HirType>,
        native_views_from: Option<usize>,
    ) -> Result<HirExpr, String> {
        self.lower_dynamic_value_call_expr(HirExpr::Var(callee.into()), args, expected, native_views_from)
    }

    /// Like `lower_dynamic_value_call` with an arbitrary callee expression: an inline `getDynamicValue(..)` callee
    /// is a fresh lease that the call releases itself (`compile_with_owned_inline_dynamic_callee`).
    pub(in crate::lower) fn lower_dynamic_value_call_expr(
        &mut self,
        callee: HirExpr,
        args: &[swc_ecma_ast::ExprOrSpread],
        expected: Option<&HirType>,
        native_views_from: Option<usize>,
    ) -> Result<HirExpr, String> {
        let values = self.dynamic_call_args_json(args, native_views_from)?;
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var(
                if matches!(expected, None | Some(HirType::Json | HirType::JsValue | HirType::Dynamic)) {
                    "callDynamicValueHandle"
                } else {
                    "callDynamicValue"
                }
                .into(),
            )),
            vec![callee, values],
        ))
    }

    pub(in crate::lower) fn wrap_call_argument_bindings(
        &mut self,
        mut result: HirExpr,
        bindings: &[(Symbol, HirType, HirExpr)],
    ) -> Result<HirExpr, String> {
        if bindings.is_empty() {
            return Ok(result);
        }
        // `_inner`, not the normalizing `infer_expr_type`, so a
        // `Bytes`-typed call (`Buffer.from(x)`, `buf.slice(...)`) keeps
        // its byte-buffer identity through the binding wrapper -- the
        // Lambda's declared return type is what a chained
        // `.toString("hex")` later reads to decide whether to decode.
        // `bytes_erasure` rewrites it to `Array(F64)` before codegen.
        let result_type = self.infer_expr_type_inner(&result)?;
        // The binding of a byte buffer keeps `Bytes` (also in `scope`, which later
        // captures read) so erasure can route its element accesses to the byte view
        // (an erased `number[]` would not be).
        let mut bytes_bindings = HashSet::new();
        for (name, ty, source) in bindings {
            if matches!(ty, HirType::Array(element) if **element == HirType::F64)
                && self.infer_expr_type_inner(source).is_ok_and(|inner| inner.is_bytes())
            {
                self.scope.insert(name.clone(), HirType::Bytes);
                bytes_bindings.insert(name.clone());
            }
        }
        for index in (0..bindings.len()).rev() {
            let (name, ty, source) = &bindings[index];
            let body = if result_type == HirType::Void {
                if matches!(&result, HirExpr::Block(_)) {
                    result
                } else {
                    HirExpr::Block(vec![HirStmt::Expr(result)])
                }
            } else {
                result
            };
            let mut referenced = BTreeSet::new();
            collect_referenced_bindings(&body, &mut referenced);
            let captures = referenced
                .into_iter()
                .filter(|referenced| referenced != name)
                .filter(|referenced| {
                    bindings
                        .iter()
                        .position(|(binding, _, _)| binding == referenced)
                        .is_none_or(|position| position < index)
                })
                .filter_map(|referenced| {
                    self.scope.get(&referenced).cloned().map(|ty| HirParam {
                        name: referenced,
                        ty,
                    })
                })
                .collect();
            let ty = if bytes_bindings.contains(name) { HirType::Bytes } else { ty.clone() };
            result = HirExpr::Call(
                Box::new(HirExpr::Lambda(
                    captures,
                    vec![HirParam {
                        name: name.clone(),
                        ty,
                    }],
                    result_type.clone(),
                    Box::new(body),
                )),
                vec![source.clone()],
            );
        }
        Ok(result)
    }

    /// Lowers `receiver.property(args...)` where `receiver`'s own type is
    /// `HirType::JsValue` -- an opaque handle with no compiled class/method
    /// table -- into a call to `callDynamicMethod` (or its sibling
    /// `callDynamicMethodHandle`, see below), existing low-level
    /// intrinsics (`getDynamicValue`/`callDynamicValueHandle`'s siblings)
    /// that call a named method on a retained JS value by hex-decoding
    /// nothing at all: they just take the handle, the method name, and a
    /// JSON-encoded argument array (see `compile_call_dynamic_method`/
    /// `compile_call_dynamic_method_handle` in thaw-llvm's
    /// `dynamic_host.rs`). Building that argument array reuses
    /// `coerce_to_declared`'s existing native-value-to-`Json` laundering
    /// twice: once per argument (so a `JsValue` argument -- e.g. passing
    /// one schema into another's method -- flows through the same
    /// handle-id placeholder this session's earlier fix already wired
    /// up), then once more over the whole homogeneous-`Json` array
    /// literal (so it becomes one real JSON array value, not a native
    /// Thaw array of boxed `Json` pointers).
    ///
    /// A dynamic method's own result could itself be plain data (real
    /// example: zod's `schema.safeParse({ name: "Alice", age: 30 })`,
    /// returning `{ success, data/error }`) or another live `JsValue`
    /// (a hypothetical chained schema-builder method returning another
    /// schema instance) -- thaw has no compiled knowledge of a dynamic
    /// method's real shape either way, so it can't tell which just from
    /// the call site. Resolved the same way an ambiguous `let`/`const`
    /// declaration's own initializer already is elsewhere: `expected`,
    /// this call's own expected-type hint (`None` unless the immediate
    /// enclosing declaration carries an explicit `: JsValue` annotation),
    /// picks `callDynamicMethodHandle` when it says so and
    /// `callDynamicMethod` (the JSON-returning default, matching every
    /// caller before this existed) otherwise.
    /// Infers a member-call receiver's static type well enough to pick a
    /// dispatch strategy (a known native class's method table, a
    /// dynamic-`JsValue` method call, or neither) -- extracted out of
    /// `lower_call`'s own member-call branch so the `Expr::Call` arm
    /// below can recurse into itself for a receiver that's *itself* a
    /// chained method call (see that arm's own doc comment).
    fn infer_member_receiver_type(&self, expr: &Expr) -> Option<HirType> {
        match expr {
            Expr::Ident(receiver) => {
                let name = self.resolve_binding(receiver.sym.as_ref());
                if self.deferred_generic_binds.contains_key(&name) {
                    return None;
                }
                // A union narrowed to one native collection member (`typeof x !== "string"`,
                // `x instanceof Map`) is that collection.
                if let (Some(HirType::Union(_)), Some((allowed, elements))) =
                    (self.scope.get(&name), self.union_narrowings.get(&name))
                {
                    if let [index] = allowed.as_slice() {
                        if matches!(
                            &elements[*index],
                            HirType::Map(..) | HirType::Set(_) | HirType::Array(_)
                        ) {
                            return Some(elements[*index].clone());
                        }
                    }
                }
                // A narrowed optional `extends Array/Map/Set` instance is that instance.
                if let Some(payload) = self
                    .narrowings
                    .get(&name)
                    .or_else(|| self.nullable_narrowings.get(&name))
                    .or_else(|| self.nullish_narrowings.get(&name))
                {
                    if native_base_type(payload).is_some() || class_name_from_type(payload).is_some() {
                        return Some(payload.clone());
                    }
                }
                self.native_class_aliases
                    .get(&name)
                    .cloned()
                    .or_else(|| {
                        self.scope
                    .get(&name)
                    .map(|ty| {
                        if *ty == HirType::Dynamic {
                            HirType::JsValue
                        } else {
                            ty.clone()
                        }
                    })
                    })
                    .or_else(|| {
                        matches!(
                            receiver.sym.as_ref(),
                            "Atomics" | "crypto" | "process" | "AbortSignal"
                        )
                        .then_some(HirType::JsValue)
                    })
            }
            Expr::New(construction) => construction
                .callee
                .as_ident()
                .and_then(|class| self.interfaces.get(class.sym.as_ref()).cloned()),
            Expr::This(_) => self.scope.get(&self.resolve_binding("this")).cloned(),
            Expr::Member(member) => infer_generic_constructor_expr_type(
                expr,
                self.interfaces,
                self.generic_interfaces,
                std::slice::from_ref(&self.scope),
                &self.generic_call_returns,
            )
            .ok()
            .or_else(|| match self.infer_member_receiver_type(&member.obj) {
                Some(HirType::JsValue) => Some(HirType::JsValue),
                // `this.field.method()`: `this` is not in the generic
                // inference scopes, so read the field off its object type.
                Some(HirType::Object(fields)) => match &member.prop {
                    MemberProp::Ident(property) => fields
                        .iter()
                        .find_map(|(name, ty)| (name == property.sym.as_ref()).then(|| ty.clone())),
                    _ => None,
                },
                _ => None,
            }),
            Expr::Paren(_) | Expr::TsAs(_) | Expr::TsTypeAssertion(_) => {
                infer_generic_constructor_expr_type(
                    expr,
                    self.interfaces,
                    self.generic_interfaces,
                    std::slice::from_ref(&self.scope),
                    &self.generic_call_returns,
                )
                .ok()
            }
            // A call chained directly off another call's return value
            // (`dayjs("2024-01-15").format(...)`, no `const` binding in
            // between) -- the receiver's real type isn't recovered from
            // `self.scope` the way a bound variable's is, since there's
            // no variable at all. Only the *type* is inspected here, via
            // the plain AST node -- the receiver itself is lowered and
            // evaluated exactly once, further down, when it's spliced
            // into the synthesized call (or, for the dynamic-`JsValue`
            // path, re-lowered through `lower_expr_with_expected_type`).
            Expr::Call(inner) => match &inner.callee {
                // The callee is an ordinary top-level function/ambient
                // declaration (`dayjs(...)`, `z.string()` after import
                // rewriting) -- looks up its own *declared* (not
                // per-call-site-substituted) return type directly.
                // Correct for a non-generic declaration; a genuinely
                // generic callee's `ret` here is still its own
                // unsubstituted placeholder shape, so those are excluded
                // -- *unless* that unsubstituted shape is already
                // `JsValue`, which is safe regardless of substitution:
                // `JsValue` means the declared return type (`ZodObject<T>`,
                // an unresolved interface reference) could never resolve
                // to anything JSON-representable no matter what `T`
                // becomes, since the problem is structural (the interface
                // itself is unknown), not `T`-dependent. Only a return
                // type that genuinely varies with `T` (`F64`/`Array(T)`/
                // etc., or `T` itself, e.g. a hypothetical `identity<T>(x:
                // T): T`) stays excluded. Real example: zod's own
                // `object<T extends ...>(shape: T): ZodObject<T>` --
                // without this, `z.object({...}).refine(...)` (no
                // intermediate `const` at all) failed outright
                // ("unsupported member call target"), even though the
                // exact same expression bound to an explicitly annotated
                // `const obj: JsValue = z.object({...})` already worked.
                Callee::Expr(callee) if matches!(callee.as_ref(), Expr::Ident(_)) => {
                    let Expr::Ident(identifier) = callee.as_ref() else {
                        unreachable!()
                    };
                    self.signatures
                        .get(identifier.sym.as_ref())
                        .filter(|signature| {
                            signature.generic_type_params.is_empty()
                                || signature.ret == HirType::JsValue
                        })
                        .map(|signature| signature.ret.clone())
                        .or_else(|| {
                            // Not a declared top-level function -- maybe a
                            // local variable holding a callable dynamic
                            // value instead (real example: cheerio's
                            // `const $ = cheerio.load(html)`, whose `$` is
                            // itself both callable -- `$("li")` -- and
                            // property-bearing, so it collapses to a
                            // `JsValue` like any other Fallback value with
                            // no single compiled shape). By the same
                            // "calling/chaining a `JsValue` yields another
                            // `JsValue`" convention the sibling arm below
                            // already uses for member-call chains.
                            let name = self.resolve_binding(identifier.sym.as_ref());
                            (self.scope.get(&name) == Some(&HirType::JsValue))
                                .then_some(HirType::JsValue)
                        })
                }
                // The callee is itself a member expression -- this call
                // is a chained method call (`z.string().min(2)`, itself
                // the receiver of a further `.max(10)`). A dynamic
                // method's real return type has no declared shape to
                // look up at all (see `lower_dynamic_value_method_call`'s
                // own doc comment) -- but by the same convention its
                // *runtime* dispatch already uses (a chained receiver
                // unconditionally needs a real handle), a method invoked
                // on a `JsValue` receiver is assumed to also yield
                // another `JsValue` for chaining purposes: real
                // zod/dayjs-style builder chains almost universally keep
                // returning "more of the same" object. Recurses into the
                // *inner* member's own object so an arbitrarily long
                // chain (`.a().b().c()`) resolves correctly at every
                // link.
                Callee::Expr(callee) => match callee.as_ref() {
                    Expr::Member(inner_member) => {
                        if matches!(inner_member.obj.as_ref(), Expr::Ident(object) if object.sym == *"Iterator")
                            && member_property_name(&inner_member.prop).as_deref() == Some("from")
                        {
                            return Some(HirType::JsValue);
                        }
                        // A chained *native class* method call
                        // (`cart.add(1).add(2)`, no `const` in between) has
                        // a declared method return type to look up, exactly
                        // like the `Ident` arm above does for a top-level
                        // function. Real example: a fluent
                        // `add(...): this { ...; return this; }`, whose
                        // return is the class itself.
                        if let (Some(method), Some(receiver)) = (
                            member_property_name(&inner_member.prop),
                            self.infer_member_receiver_type(&inner_member.obj),
                        ) {
                            if let Some(class_name) = class_name_from_type(&receiver) {
                                if let Some(signature) = self
                                    .signatures
                                    .get(&class_method_symbol(class_name, &method))
                                {
                                    return Some(signature.ret.clone());
                                }
                            }
                        }
                        // A non-builtin method call on a `Json`/`any` receiver is routed to the
                        // live object like a `JsValue` receiver (see the Json arm in
                        // `lower_call`), so a call chained off it is also a dynamic value:
                        // `app.use(a).use(b)` with `app: any` is as chainable as with a
                        // `JsValue` `app`.
                        let receiver = self.infer_member_receiver_type(&inner_member.obj);
                        // `x.toString()` on a live value is its string form, not another handle.
                        if receiver == Some(HirType::JsValue)
                            && member_property_name(&inner_member.prop).as_deref() == Some("toString")
                        {
                            return Some(HirType::Str);
                        }
                        let live_json_method = receiver == Some(HirType::Json)
                            && member_property_name(&inner_member.prop)
                                .is_some_and(|method| !Self::is_native_instance_builtin(&method));
                        (receiver == Some(HirType::JsValue) || live_json_method)
                            .then_some(HirType::JsValue)
                    }
                    _ => None,
                },
                Callee::Super(_) | Callee::Import(_) => None,
            },
            _ => None,
        }
    }

    fn lower_dynamic_value_method_call(
        &mut self,
        receiver_expr: &Expr,
        property: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
        expected: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        self.lower_dynamic_value_method_call_named(receiver_expr, property, None, args, expected)
    }

    /// `name_expr` is a run-time string key (`o[key](..)`); `property` then only labels errors.
    fn lower_dynamic_value_method_call_named(
        &mut self,
        receiver_expr: &Expr,
        property: &str,
        name_expr: Option<HirExpr>,
        args: &[swc_ecma_ast::ExprOrSpread],
        expected: Option<&HirType>,
    ) -> Result<HirExpr, String> {
        let spread_arguments = args.iter().any(|argument| argument.spread.is_some());
        let intrinsic = match (property, expected) {
            ("toString", _) => "__thaw_call_selected_dynamic_method",
            (_, Some(HirType::Dynamic)) => "__thaw_call_selected_dynamic_method_raw",
            (_, Some(HirType::JsValue)) => crate::compiler_helpers::CALL_SELECTED_DYNAMIC_METHOD_HANDLE,
            // A union with a live-value member (`function f() { if (x) return; return v.m(); }`) holds the handle;
            // a decoded `Json` result is no member of it.
            (_, Some(HirType::Union(members)))
                if members.contains(&HirType::JsValue) && !members.contains(&HirType::Json) =>
            {
                crate::compiler_helpers::CALL_SELECTED_DYNAMIC_METHOD_HANDLE
            }
            _ => "__thaw_call_selected_dynamic_method",
        };
        // The receiver must always come back as a genuine handle here,
        // never a JSON-decoded snapshot -- it's about to be fed straight
        // into `callDynamicMethod`/`callDynamicMethodHandle`, which needs
        // the real handle id, not a value. Unlike *this* call's own
        // `expected` (only `Some(JsValue)` when an outer `let`/`const`
        // annotation or a further chained call asked for it), the
        // receiver's need for a real handle is unconditional -- so this
        // is a second, always-on user of `lower_expr_with_expected_type`'s
        // one-shot hint (see its own doc comment), not a reuse of
        // `expected`. Real example: `z.string().min(2).max(10)` -- `.max`'s
        // receiver is itself the *method call* `z.string().min(2)`, which
        // needs this same hint recursively for its own receiver in turn.
        let private_receiver = matches!(
            self.infer_member_receiver_type(receiver_expr),
            Some(HirType::NonArrowReceiver(_))
        );
        // A typed byte buffer called by a run-time name is held dynamically: the `any` view aliases its store.
        let bytes_receiver = property == "<computed>"
            && self.peek_type_without_lowering(receiver_expr).is_some_and(|ty| ty.is_bytes());
        let mut receiver = if bytes_receiver {
            let bytes = self.lower_expr(receiver_expr)?;
            self.coerce_to_declared(&HirType::Json, bytes)?
        } else {
            self.lower_expr_with_expected_type(receiver_expr, Some(&HirType::JsValue))?
        };
        // A receiver only known to be a byte buffer once lowered (`Buffer.alloc(1)[name](..)`) is held dynamically the same way.
        let lifted_bytes = !bytes_receiver && self.infer_expr_type_inner(&receiver)?.is_bytes();
        if lifted_bytes {
            receiver = self.coerce_to_declared(&HirType::Json, receiver)?;
        }
        receiver = self.function_value_as_js_value(receiver)?;
        if let HirType::NonArrowReceiver(inner) = self.infer_expr_type(&receiver)? {
            receiver = HirExpr::NonArrowThis {
                payload: Box::new(receiver),
                declared: *inner,
                access: crate::NonArrowThisAccess::Value,
            };
        }
        // A class instance cast to `any` (`(b as any).on(..)`) is held like an `any` variable: the live wrapper
        // yields the host handle (of the JS base, for a class extending a JS-realm class).
        if matches!(self.infer_expr_type(&receiver)?, HirType::Object(fields)
            if fields.first().is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_\u{1e}")))
        {
            receiver = self.coerce_to_declared(&HirType::Json, receiver)?;
        }
        let mut private_receiver_binding = None;
        // A `Json` receiver (a live native-owner wrapper) yields its host handle.
        let receiver = if self.infer_expr_type(&receiver)? == HirType::Json {
            if private_receiver {
                let name = format!("__thaw_private_method_receiver_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), HirType::Json);
                private_receiver_binding = Some((name.clone(), receiver));
                HirExpr::Call(
                    Box::new(HirExpr::Var("retainDynamicJson".into())),
                    vec![HirExpr::Var(name)],
                )
            } else if property == "<computed>" || lifted_bytes {
                // A run-time method name: a plain decoded value (a Buffer's bytes view, a string) is lifted
                // into a live value so the named method runs on it; a live wrapper yields its own handle.
                let name = format!("__thaw_computed_json_receiver_{}", self.next_binding);
                let handle_name = format!("__thaw_computed_json_handle_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), HirType::Json);
                self.scope.insert(handle_name.clone(), HirType::I64);
                let json = HirExpr::Var(name.clone());
                let live = HirExpr::Conditional(
                    Box::new(HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::Var(handle_name.clone())),
                        Box::new(HirExpr::Lit(HirLit::I64(0))),
                    )),
                    Box::new(HirExpr::Call(Box::new(HirExpr::Var("retainDynamicJson".into())), vec![json.clone()])),
                    Box::new(HirExpr::JsonAsNative(Box::new(json.clone()), HirType::JsValue)),
                    HirType::JsValue,
                );
                let borrowed = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_borrowed_handle_id".into())),
                    vec![json],
                );
                self.wrap_call_argument_bindings(
                    live,
                    &[(name, HirType::Json, receiver), (handle_name, HirType::I64, borrowed)],
                )?
            } else {
                self.coerce_to_declared(&HirType::JsValue, receiver)?
            }
        } else if let ty @ (HirType::Undefined | HirType::Null) = self.infer_expr_type(&receiver)? {
            // `(undefined as any).m()`: the call is a TypeError before any argument is read.
            let what = if ty == HirType::Null { "null" } else { "undefined" };
            let absent = self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?;
            let thrown = HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(format!(
                    "\u{1}TypeError\u{1}Cannot read properties of {what} (reading '{property}')"
                )))),
                Box::new(absent),
            );
            return if expected == Some(&HirType::JsValue) {
                self.coerce_to_declared(&HirType::JsValue, thrown)
            } else {
                Ok(thrown)
            };
        } else {
            receiver
        };
        // Each argument gets the same one-shot `JsValue` hint the receiver
        // just did, for the identical reason: an argument that's itself a
        // method call chained off a `JsValue` receiver (`z.string().pipe(
        // z.string().min(3))`, real zod) would otherwise lower with no
        // hint at all, defaulting to the JSON-decoding snapshot behavior
        // (a content-free `{}`, the same failure mode `lower_object_lit_
        // field_value` was fixed for -- an object-literal field, not a
        // method-call argument, a different sink point for the identical
        // bug). A no-op for any argument that isn't itself a call
        // (`lower_expr_with_expected_type` only sets the hint for
        // `Expr::Call`, consumed and cleared the moment that call is
        // lowered), so this can't affect an ordinary literal/variable
        // argument.
        // `x.push(...a, b)`: the argument list is the spread array literal `[...a, b]`.
        let spread_list = if spread_arguments {
            let literal = Expr::Array(swc_ecma_ast::ArrayLit {
                span: swc_common::DUMMY_SP,
                elems: args.iter().cloned().map(Some).collect(),
            });
            let lowered = self.lower_expr(&literal)?;
            Some(self.coerce_to_declared(&HirType::Json, lowered)?)
        } else {
            None
        };
        let json_args = args
            .iter()
            .filter(|_| !spread_arguments)
            .map(|argument| {
                // An ambient JS engine export passed by name keeps its real JS identity (`e.on('x', assert.fail)`).
                if let Some(value) = self.ambient_js_export_argument(&argument.expr, false) {
                    return self.coerce_to_declared(&HirType::Json, value);
                }
                let value = match argument.expr.as_ref() {
                    // Preserve a fixed native object until the Json coercion
                    // can mark its acquired live projection as owned. Forcing
                    // JsValue here first would route through the generic
                    // borrowed-handle wrapper and erase that provenance.
                    Expr::Object(_) => {
                        // A literal passed to a dynamic receiver: its unannotated callbacks are
                        // contextually `any` (noImplicitAny off), as for an `any`-expected literal.
                        let saved = std::mem::replace(&mut self.implicit_any_callbacks, true);
                        let lowered = self.lower_expr(&argument.expr);
                        self.implicit_any_callbacks = saved;
                        lowered?
                    }
                    Expr::Array(array) if Self::is_promise_input_array(array) => {
                        self.lower_dynamic_promise_input_array(array)?
                    }
                    Expr::Arrow(arrow) => {
                        // Only a call result in return position has to stay a live handle; a
                        // returned parameter or literal keeps the value's own (`any`) type.
                        let expected_return = if !arrow_returns_call_result(arrow) {
                            None
                        } else if arrow.is_async {
                            Some(HirType::Promise(Box::new(HirType::JsValue)))
                        } else {
                            Some(HirType::JsValue)
                        };
                        let parameter = self
                            .dynamic_callback_parameter
                            .take()
                            .unwrap_or(HirType::JsValue);
                        self.lower_contextual_arrow(
                            arrow,
                            &vec![parameter; arrow.params.len()],
                            expected_return.as_ref(),
                        )?
                    }
                    _ => self.lower_expr_with_expected_type(
                        &argument.expr,
                        Some(&HirType::JsValue),
                    )?,
                };
                self.coerce_to_declared(&HirType::Json, value)
            })
            .collect::<Result<Vec<_>, String>>()?;
        // Preserve the exact owned producer at this ABI boundary. The
        // generated Array<Json> wrapper otherwise hides which temporary Box
        // must be dropped after cloning into the call graph.
        let array = if let Some(list) = spread_list {
            list
        } else if json_args.iter().any(Self::is_owned_consumed_dynamic_json) {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_argument_array".into())),
                json_args,
            )
        } else {
            self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(json_args))?
        };
        let call = HirExpr::Call(
            Box::new(HirExpr::Var(intrinsic.to_string())),
            vec![receiver, name_expr.unwrap_or_else(|| HirExpr::Lit(HirLit::Str(property.to_string()))), array],
        );
        let call = if property == "toString" {
            HirExpr::JsonAsString(Box::new(call))
        } else {
            call
        };
        if let Some((name, receiver)) = private_receiver_binding {
            let receiver_var = HirExpr::Var(name.clone());
            let is_nullish = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                vec![receiver_var.clone()],
            );
            let is_null = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_null".into())),
                vec![receiver_var],
            );
            let error = |kind: &str| HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".into())),
                vec![
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_string_concat".into())),
                        vec![
                            HirExpr::Lit(HirLit::Str(format!("\u{1}TypeError\u{1}Cannot read properties of {kind} (reading '"))),
                            HirExpr::Lit(HirLit::Str(property.to_string())),
                        ],
                    ),
                    HirExpr::Lit(HirLit::Str("')".into())),
                ],
            );
            let result = HirExpr::Block(vec![
                HirStmt::If(
                    is_nullish,
                    vec![HirStmt::If(
                        is_null,
                        vec![HirStmt::Throw(error("null"))],
                        vec![HirStmt::Throw(error("undefined"))],
                    )],
                    Vec::new(),
                ),
                HirStmt::Return(Some(call)),
            ]);
            self.wrap_call_argument_bindings(
                result,
                &[(name, HirType::Json, receiver)],
            )
        } else {
            Ok(call)
        }
    }

    /// An array literal argument with no holes or spreads that holds at least one call
    /// (`P.any([P.reject(1), P.resolve(2)])`): its calls are promise inputs of the callee.
    fn is_promise_input_array(array: &swc_ecma_ast::ArrayLit) -> bool {
        array.elems.iter().all(|element| matches!(element, Some(e) if e.spread.is_none()))
            && array.elems.iter().flatten().any(|e| matches!(e.expr.as_ref(), Expr::Call(_)))
    }

    /// Lowers each call element of a promise-input array as a live handle that is not settled at
    /// its own return. A plain `callDynamicMethodHandle` settles a Promise result (for
    /// `P.reject(1)` that throws before the combinator sees it); the `Raw` intrinsics keep it, the
    /// same chain-link mode a receiver uses. The handle then goes into the argument as a placeholder.
    fn lower_dynamic_promise_input_array(
        &mut self,
        array: &swc_ecma_ast::ArrayLit,
    ) -> Result<HirExpr, String> {
        let mut elements = Vec::with_capacity(array.elems.len());
        for element in array.elems.iter().flatten() {
            let value = match element.expr.as_ref() {
                Expr::Call(_) => {
                    let lowered = self.lower_expr_with_expected_type(&element.expr, Some(&HirType::JsValue))?;
                    match lowered {
                        HirExpr::Call(callee, args) => match callee.as_ref() {
                            HirExpr::Var(name) if name == "__thaw_call_selected_dynamic_method_handle" => {
                                HirExpr::Call(Box::new(HirExpr::Var("__thaw_call_selected_dynamic_method_raw".into())), args)
                            }
                            HirExpr::Var(name) if name == "callDynamicMethodHandle" => {
                                HirExpr::Call(Box::new(HirExpr::Var("callDynamicMethodHandleRaw".into())), args)
                            }
                            _ => HirExpr::Call(callee, args),
                        },
                        other => other,
                    }
                }
                _ => self.lower_expr(&element.expr)?,
            };
            elements.push(self.coerce_to_declared(&HirType::Json, value)?);
        }
        Ok(HirExpr::ArrayLit(elements))
    }

    fn is_owned_consumed_dynamic_json(expr: &HirExpr) -> bool {
        matches!(expr,
            HirExpr::Call(callee, args)
                if matches!(callee.as_ref(), HirExpr::Var(name)
                    if name == "__thaw_json_from_consumed_dynamic")
                    && args.len() == 1
        )
    }

    /// Lowers `receiver.property` (a plain property *read*, no call at
    /// all) where `receiver` (already lowered by the caller -- see its
    /// own doc comment for why re-lowering it here would risk double-
    /// evaluating a side-effecting receiver expression) is already known
    /// to be `HirType::JsValue`-typed. Reuses the existing
    /// `getDynamicProperty` intrinsic (`thaw_js_get_property_result`),
    /// previously only a manual escape hatch nobody
    /// actually wired up to ordinary `.property` syntax, the same way
    /// `callDynamicMethod` was before it got wired up to `.method()`.
    /// Reads the property by plain lookup, not by enumeration --
    /// correctly finds a non-enumerable own property real zod's own
    /// `ZodError.issues` deliberately is (an *unannotated* method call's
    /// own default JSON-snapshot behavior, by contrast, would silently
    /// lose it, since a JSON encode can only ever capture enumerable
    /// properties).
    ///
    /// Unlike a method call, `getDynamicProperty` always hands back a
    /// real handle -- there's no JSON-decoding sibling to choose between
    /// based on an expected-type hint, so this doesn't need one either.
    /// A chained property read off *this* one (`bad.error.issues`)
    /// recurses back into this same lowering for free, since the result
    /// here is already `JsValue`-typed.
    fn lower_dynamic_value_property_read(
        &mut self,
        receiver: HirExpr,
        property: HirExpr,
    ) -> Result<HirExpr, String> {
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicProperty".to_string())),
            vec![receiver, property],
        ))
    }

    fn lower_primitive_conversion(
        &mut self,
        callee_name: &str,
        value: HirExpr,
        bindings: Vec<LoweredBinding>,
    ) -> Result<HirExpr, String> {
        let result = self.lower_primitive_conversion_value(callee_name, value)?;
        self.wrap_call_argument_bindings(result, &bindings)
    }

    fn lower_primitive_conversion_value(
        &mut self,
        callee_name: &str,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
            let value = if callee_name != "BigInt" {
                self.lower_primitive_array_operand(value)?
            } else {
                value
            };
            let ty = self.infer_expr_type(&value)?;
            if callee_name == "String" && ty == HirType::Str {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_error_to_string".to_string())),
                    vec![value],
                ));
            }
            if callee_name == "String" && ty == HirType::Bool {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bool_to_string".to_string())),
                    vec![value],
                ));
            }
            if callee_name == "String" && ty == HirType::F64 {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_number_to_string".to_string())),
                    vec![value],
                ));
            }
            if callee_name == "String" && ty == HirType::BigInt {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_i64_to_string".to_string())),
                    vec![value],
                ));
            }
            if callee_name == "String" && ty == HirType::Symbol {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_symbol_to_string".into())),
                    vec![value],
                ));
            }
            if callee_name == "String" && ty == HirType::JsValue {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_js_handle_to_string".into())),
                    vec![value],
                ));
            }
            if callee_name == "String"
                && matches!(
                    ty,
                    HirType::Array(_)
                        | HirType::Tuple(_)
                        | HirType::Object(_)
                        | HirType::Optional(_)
                        | HirType::Nullable(_)
                        | HirType::Nullish(_)
                        | HirType::Union(_)
                        | HirType::Null
                        | HirType::Undefined
                )
            {
                return self.coerce_concat_operand_to_string(value);
            }
            if callee_name == "Boolean" && ty != HirType::Json {
                let name = format!("__thaw_boolean_value_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let converted = self.truthiness_expr(HirExpr::Var(name.clone()), &ty)?;
                return self.wrap_call_argument_bindings(converted, &[(name, ty, value)]);
            }
            if callee_name == "Number" && ty == HirType::F64 {
                return Ok(value);
            }
            if callee_name == "Number" && ty == HirType::BigInt {
                return self.bigint_to_number(value);
            }
            if callee_name == "Number" && ty == HirType::Bool {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bool_to_number".to_string())),
                    vec![value],
                ));
            }
            if callee_name == "Number" && ty == HirType::Str {
                return Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_to_number".to_string())),
                    vec![value],
                ));
            }
            if callee_name == "Number" && ty == HirType::JsValue {
                return self.dynamic_value_to_number(value, crate::compiler_helpers::NUMBER_CONSTRUCTOR);
            }
            if callee_name == "Number"
                && matches!(ty, HirType::Optional(_) | HirType::Nullable(_) | HirType::Nullish(_)
                    | HirType::Undefined | HirType::Null)
            {
                return self.coerce_primitive_to_number(value);
            }
            // A union of plain primitives is converted member by member below.
            let primitive_union = matches!(&ty, HirType::Union(members)
                if members.iter().all(|m| matches!(m, HirType::F64 | HirType::I64 | HirType::BigInt | HirType::Bool | HirType::Str)));
            if callee_name == "Number"
                && !primitive_union
                && matches!(
                    ty,
                    HirType::Array(_) | HirType::Tuple(_) | HirType::Object(_) | HirType::Union(_)
                )
            {
                return self.coerce_primitive_to_number(value);
            }
            if callee_name == "BigInt" {
                // `BigInt(string)`: StringToBigInt natively (arbitrary precision,
                // SyntaxError on invalid text); the runtime validates.
                if ty == HirType::Str {
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_i64_from_string".to_string())),
                        vec![value],
                    ));
                }
                return match ty {
                    HirType::BigInt => Ok(value),
                    // Real `BigInt(number)` (`NumberToBigInt`) requires an
                    // *integral* number -- `NaN`/`Infinity`/a fractional
                    // value all throw `RangeError`, matching `.length =`'s
                    // own `RangeError`s elsewhere in this file. Previously
                    // `__thaw_i64_from_number` silently truncated/saturated
                    // instead (`BigInt(5.5)` gave `5n`, not a thrown error).
                    HirType::F64 => {
                        let value_name =
                            format!("__thaw_bigint_from_number_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(value_name.clone(), HirType::F64);
                        let is_integer = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_is_integer".to_string())),
                            vec![HirExpr::Var(value_name.clone())],
                        );
                        let shown = self.coerce_primitive_to_string(HirExpr::Var(value_name.clone()))?;
                        let concat = |left: HirExpr, right: HirExpr| HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                            vec![left, right],
                        );
                        let message = concat(
                            concat(
                                HirExpr::Lit(HirLit::Str("\u{1}RangeError\u{1}The number ".into())),
                                shown,
                            ),
                            HirExpr::Lit(HirLit::Str(
                                " cannot be converted to a BigInt because it is not an integer".into(),
                            )),
                        );
                        let body = HirExpr::Block(vec![
                            HirStmt::If(
                                is_integer,
                                Vec::new(),
                                vec![HirStmt::Throw(message)],
                            ),
                            HirStmt::Return(Some(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_i64_from_number".to_string())),
                                vec![HirExpr::Var(value_name.clone())],
                            ))),
                        ]);
                        return self.wrap_call_argument_bindings(
                            body,
                            &[(value_name, HirType::F64, value)],
                        );
                    }
                    HirType::Bool => Ok(HirExpr::Conditional(
                        Box::new(value),
                        Box::new(HirExpr::Lit(HirLit::BigInt("1".into()))),
                        Box::new(HirExpr::Lit(HirLit::BigInt("0".into()))),
                        HirType::BigInt,
                    )),
                    other => Err(format!("`BigInt` cannot convert a value of type {other:?}")),
                };
            }
            // `number | bigint`, `string | number`, ...: convert the active member.
            if let HirType::Union(members) = &ty {
                if members.iter().all(|m| matches!(m, HirType::F64 | HirType::I64 | HirType::BigInt | HirType::Bool | HirType::Str)) {
                    let name = format!("__thaw_union_convert_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), ty.clone());
                    let mut statements = Vec::new();
                    for index in 0..members.len() {
                        let active = HirExpr::UnionValue(
                            Box::new(HirExpr::Var(name.clone())),
                            index,
                            members.clone(),
                        );
                        let converted = self.lower_primitive_conversion_value(callee_name, active)?;
                        if index + 1 == members.len() {
                            statements.push(HirStmt::Return(Some(converted)));
                        } else {
                            statements.push(HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::EqEqEq,
                                    Box::new(HirExpr::UnionTag(
                                        Box::new(HirExpr::Var(name.clone())),
                                        members.clone(),
                                    )),
                                    Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                                ),
                                vec![HirStmt::Return(Some(converted))],
                                Vec::new(),
                            ));
                        }
                    }
                    return self.wrap_call_argument_bindings(
                        HirExpr::Block(statements),
                        &[(name, ty, value)],
                    );
                }
            }
            if ty != HirType::Json {
                return Err(format!(
                    "`{callee_name}(...)` is only supported on a JSON value for now (got {ty:?})"
                ));
            }
            Ok(match callee_name {
                "Number" => HirExpr::JsonAsNumber(Box::new(value)),
                // A framed Error held by an `any` renders as `Name: message`, a Symbol (its wire text) as
                // `Symbol(description)` (both in `thaw_error_to_string`); any other string is unchanged.
                "String" => HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_error_to_string".to_string())),
                    vec![HirExpr::JsonAsString(Box::new(value))],
                ),
                _ => HirExpr::JsonAsBool(Box::new(value)),
            })
    }

}

/// Whether an arrow's returned expression is a call, `new` or `await`: these
/// forms may need the `JsValue` return hint to stay a live handle.
fn arrow_returns_call_result(arrow: &swc_ecma_ast::ArrowExpr) -> bool {
    fn returned_expression(expr: &Expr) -> bool {
        match expr {
            Expr::Call(_) | Expr::New(_) | Expr::Await(_) => true,
            Expr::Paren(expr) => returned_expression(&expr.expr),
            Expr::TsAs(expr) => returned_expression(&expr.expr),
            Expr::TsTypeAssertion(expr) => returned_expression(&expr.expr),
            Expr::TsNonNull(expr) => returned_expression(&expr.expr),
            Expr::TsSatisfies(expr) => returned_expression(&expr.expr),
            Expr::Cond(expr) => {
                returned_expression(&expr.cons) || returned_expression(&expr.alt)
            }
            Expr::Seq(expr) => expr.exprs.last().is_some_and(|expr| returned_expression(expr)),
            _ => false,
        }
    }

    match arrow.body.as_ref() {
        swc_ecma_ast::ArrowFunctionBody::Expr(expr) => returned_expression(expr),
        swc_ecma_ast::ArrowFunctionBody::FunctionBody(body) => {
            struct ReturnFinder(bool);
            impl Visit for ReturnFinder {
                fn visit_return_stmt(&mut self, statement: &swc_ecma_ast::ReturnStmt) {
                    if statement
                        .arg
                        .as_deref()
                        .is_some_and(returned_expression)
                    {
                        self.0 = true;
                    }
                }

                fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}
                fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}
                fn visit_class(&mut self, _: &swc_ecma_ast::Class) {}
            }
            let mut finder = ReturnFinder(false);
            body.visit_with(&mut finder);
            finder.0
        }
    }
}

impl<'a> FnLowerer<'a> {
    /// An ambient JS engine/thaw-js export passed by bare name as a value argument
    /// (`promisify(execFile)`) is the package's real JS function, fetched by its
    /// registry key, so `promisify.custom` and identity survive. Any other use of
    /// the name keeps the typed stub. thaw-js method/class symbols (`$`-prefixed)
    /// keep the typed stub.
    pub(super) fn ambient_js_export_argument(
        &mut self,
        expr: &swc_ecma_ast::Expr,
        spread: bool,
    ) -> Option<HirExpr> {
        let swc_ecma_ast::Expr::Ident(ident) = expr else { return None };
        if spread {
            return None;
        }
        let name = self.resolve_binding(ident.sym.as_ref());
        if self.scope.contains_key(&name) {
            return None;
        }
        match crate::lower::dynamic_or_wrapper_symbol(&name) {
            Some((DynamicBackend::ThawJs, symbol)) if !symbol.starts_with('$') => {
                Some(HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(symbol))],
                ))
            }
            _ => None,
        }
    }
}
