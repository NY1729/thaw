impl<'a> FnLowerer<'a> {
    /// `get`/`set`/`has`/`delete`/`add`/`clear` are common enough method
    /// names that a user's own class/object could plausibly define them
    /// too (unlike e.g. `charCodeAt`), so unlike every other native
    /// instance builtin, these can't be claimed by property name alone --
    /// `is_native_instance_builtin` doesn't see the receiver. This reads
    /// the receiver's type via already-established scope/interface data
    /// with no lowering (and so no risk of double-evaluating a
    /// side-effecting receiver expression like a function call), so a
    /// `Map`/`Set` variable, `this.field`, or a nested `a.b.c` member
    /// chain is recognized; anything else (for example a receiver that is
    /// itself a call, like `getMap().get(x)`) safely falls through to
    /// ordinary property/method-call handling instead.
    ///
    /// Checks `self.narrowings`/`nullable_narrowings`/`nullish_narrowings`
    /// before falling back to `self.scope`'s declared type, matching the
    /// same priority order this file's own generic method-call resolution
    /// already uses for an identifier receiver. Needed once this
    /// function's own caller started using it to gate a *dynamic*-value
    /// fallback path too (`calls.rs`'s Date-method dispatch): a `typeof
    /// value === "string"` guard narrows an `unknown` parameter (declared
    /// `JsValue`) to `Str` for its `if` branch, and skipping narrowing
    /// here made a real, statically-known-safe `value.toUpperCase()`
    /// call inside that branch wrongly look dynamic, since `self.scope`
    /// alone still reported the parameter's original, un-narrowed type.
    fn peek_type_without_lowering(&self, expr: &Expr) -> Option<HirType> {
        match expr {
            // A closure read of a binding declared later is `flag ? name : <ReferenceError>`
            // (`closure_tdz_flags`): its type is the name's.
            Expr::Cond(cond) if matches!(cond.alt.as_ref(), Expr::Call(call)
                if matches!(&call.callee, swc_ecma_ast::Callee::Expr(callee)
                    if matches!(callee.as_ref(), Expr::Ident(name) if name.sym == "@@thaw_tdz_throw"))) =>
            {
                self.peek_type_without_lowering(&cond.cons)
            }
            Expr::Ident(ident) => {
                let resolved = self.resolve_binding(ident.sym.as_ref());
                // A union narrowed to one native collection member is that collection.
                if let (Some(HirType::Union(_)), Some((allowed, elements))) =
                    (self.scope.get(&resolved), self.union_narrowings.get(&resolved))
                {
                    if let [index] = allowed.as_slice() {
                        if matches!(&elements[*index], HirType::Map(..) | HirType::Set(_) | HirType::Array(_)) {
                            return Some(elements[*index].clone());
                        }
                    }
                }
                self.narrowings
                    .get(&resolved)
                    .or_else(|| self.nullable_narrowings.get(&resolved))
                    .or_else(|| self.nullish_narrowings.get(&resolved))
                    // `typeof value === "string"` on an `unknown`
                    // (`HirType::Json`) parameter narrows through this
                    // separate map, not `self.narrowings` -- see
                    // `json_typeof_narrowing`.
                    .or_else(|| self.json_narrowings.get(&resolved))
                    .cloned()
                    .or_else(|| self.partial_nullable_narrowings.get(&resolved)
                        .map(|payload| HirType::Nullable(Box::new(payload.clone()))))
                    .or_else(|| self.scope.get(&resolved).cloned())
            }
            Expr::This(_) => {
                let resolved = self.resolve_binding("this");
                self.scope.get(&resolved).cloned()
            }
            Expr::Paren(paren) => self.peek_type_without_lowering(&paren.expr),
            Expr::TsNonNull(assertion) => self.peek_type_without_lowering(&assertion.expr),
            // `(x as any).list.push(..)`: an `any` assertion makes the operand a dynamic value.
            Expr::TsAs(assertion) if matches!(assertion.type_ann.as_ref(),
                TsType::TsKeywordType(keyword) if keyword.kind == TsKeywordTypeKind::TsAnyKeyword) =>
                Some(HirType::Json),
            Expr::TsTypeAssertion(assertion) if matches!(assertion.type_ann.as_ref(),
                TsType::TsKeywordType(keyword) if keyword.kind == TsKeywordTypeKind::TsAnyKeyword) =>
                Some(HirType::Json),
            Expr::Member(member) => {
                if let MemberProp::Computed(_) = &member.prop {
                    return match self.peek_type_without_lowering(&member.obj)? {
                        HirType::Array(element) => Some(*element),
                        // An element of a dynamic value is itself dynamic.
                        dynamic @ (HirType::JsValue | HirType::Json) => Some(dynamic),
                        _ => None,
                    };
                }
                let MemberProp::Ident(field) = &member.prop else {
                    return None;
                };
                let base_type = self.peek_type_without_lowering(&member.obj)?;
                // A property read off an already-dynamic value stays
                // dynamic itself, regardless of which property -- there
                // is no fixed field list to consult. Needed so a
                // multi-hop dynamic chain (`load(...).d`, `load(...)` in
                // turn typed `any` and so `JsValue`/`Json` itself) is
                // still recognized as dynamic by this function's own
                // caller (`is_native_instance_builtin`'s dispatch gate),
                // not just a single-hop `let x: JsValue = ...; x.d`.
                if matches!(base_type, HirType::JsValue | HirType::Json) {
                    return Some(base_type);
                }
                // `error.cause` is `unknown`: a Json value.
                if base_type == HirType::Str && field.sym == *"cause" {
                    return Some(HirType::Json);
                }
                if let Some(owner) = self.class_instance_accessor_owner(&base_type, field.sym.as_ref()) {
                    if let Some(signature) = self.signatures.get(&class_getter_symbol(&owner, field.sym.as_ref(), false)) {
                        return Some(signature.ret.clone());
                    }
                }
                let HirType::Object(fields) = base_type else {
                    return None;
                };
                if is_dynamic_read(member.span)
                    && (is_uninit_class_field(&fields, field.sym.as_ref())
                        || is_unset_number_field(&fields, field.sym.as_ref()))
                {
                    return Some(HirType::Json);
                }
                if is_observed_member(member.span) && is_unset_number_field(&fields, field.sym.as_ref()) {
                    return Some(HirType::Optional(Box::new(HirType::F64)));
                }
                let found = fields
                    .iter()
                    .find(|(name, _)| name == field.sym.as_ref())
                    .map(|(_, ty)| ty.clone());
                // A maybe-uninitialised field read outside an observing
                // position is lowered leniently (`lenient_uninit_read`): its
                // value has the declared type, not the widened `Optional`.
                if is_uninit_class_field(&fields, field.sym.as_ref()) {
                    match found {
                        Some(HirType::Optional(payload)) if payload.as_ref() == &HirType::Json => return Some(*payload),
                        _ if is_observed_member(member.span) => {}
                        Some(HirType::Optional(payload)) => return Some(*payload),
                        Some(HirType::Nullish(payload)) => return Some(HirType::Nullable(payload)),
                        _ => {}
                    }
                }
                found
            }
            // `map.set(k, v).set(k2, v2)`/`set.add(a).add(b)`: `set`/`add`
            // return the receiver itself for chaining, so a call to either
            // one has the same type as ITS OWN receiver -- recurse without
            // looking at the call's arguments (irrelevant to the type, and
            // this must stay lowering-free).
            Expr::Call(call) => {
                let Callee::Expr(callee) = &call.callee else {
                    return None;
                };
                let Expr::Member(member) = callee.as_ref() else {
                    return None;
                };
                let MemberProp::Ident(property) = &member.prop else {
                    return None;
                };
                let receiver_type = self.peek_type_without_lowering(&member.obj)?;
                if matches!(property.sym.as_ref(), "set" | "add") && matches!(
                    &receiver_type,
                    HirType::Map(_, _)
                        | HirType::WeakMap(_, _)
                        | HirType::Set(_)
                        | HirType::WeakSet(_)
                ) { return Some(receiver_type); }
                let HirType::Object(fields) = &receiver_type else { return None };
                fields.iter().find_map(|(name, ty)| {
                    if name != property.sym.as_ref() { return None; }
                    let (params, ret) = match ty {
                        HirType::Function(params, ret) | HirType::CallableFunction(params, _, _, ret) => (params, ret),
                        _ => return None,
                    };
                    let returns_receiver = params.first().and_then(FnLowerer::object_method_receiver_fields)
                        .is_some_and(|receiver| **ret == HirType::Object(receiver.to_vec()));
                    Some(if returns_receiver { receiver_type.clone() } else { ret.as_ref().clone() })
                })
            }
            _ => None,
        }
    }

    /// Like `receiver_is_map_or_set` for a `Buffer`/`Uint8Array` receiver: a call such as
    /// `receiver().set(..)` is lowered (purely, then discarded) and its un-erased type read.
    fn receiver_is_bytes(&mut self, expr: &Expr) -> bool {
        match self.peek_type_without_lowering(expr) {
            Some(ty) => ty.is_bytes(),
            None => self.lower_expr(expr).is_ok_and(|value| {
                self.infer_expr_type_inner(&value).is_ok_and(|ty| ty.is_bytes())
            }),
        }
    }

    fn receiver_is_map_or_set(&mut self, expr: &Expr) -> bool {
        // `peek_type_without_lowering` only recognizes a simple binding; a
        // receiver that's itself a call/new (`new Map([...]).get(...)`) or a
        // member chain is lowered (purely) and inferred instead, so the
        // result can still dispatch to the native Map/Set path. Lowering a
        // non-Map receiver here is discarded, not emitted, so the ordinary
        // path re-lowering it below is safe.
        let ty = match self.peek_type_without_lowering(expr) {
            Some(ty) => ty,
            None => match self.lower_expr(expr) {
                Ok(value) => match self.infer_expr_type(&value) {
                    Ok(ty) => ty,
                    Err(_) => return false,
                },
                Err(_) => return false,
            },
        };
        matches!(
            ty,
            HirType::Map(_, _)
                | HirType::WeakMap(_, _)
                | HirType::Set(_)
                | HirType::WeakSet(_)
        )
    }

    /// Prepares a `Map`/`Set` key/element value for the native intrinsic
    /// `map_key_intrinsic_suffix` selected: `number`/`string` keys coerce
    /// the way every other native method's arguments do, but a reference
    /// key (an object, array, function, ...) is never coerced -- only
    /// exact-type-matched, since coercing would silently change *which*
    /// object the key names.
    fn coerce_map_key(&mut self, key_type: &HirType, key: HirExpr) -> Result<HirExpr, String> {
        match key_type {
            HirType::F64 => self.coerce_primitive_to_number(key),
            HirType::Str => self.coerce_primitive_to_string(key),
            // `Symbol.iterator` &c. lower to their `\u{1f}@@name` sentinel string literal, which is the symbol.
            HirType::Symbol if matches!(&key, HirExpr::Lit(HirLit::Str(text)) if text.starts_with('\u{1f}')) => Ok(key),
            // `Map<any, V>`/`Set<any>` -- a literal argument
            // (`s.add(1)`) needs the same declared-type coercion an
            // ordinary call argument gets, same as the `F64`/`Str`
            // cases above; safe now that `AnyKey` (thaw-runtime's
            // `maps.rs`) hashes/compares a primitive by value, not by
            // its own fresh pointer.
            // A Map/Set used as a key stays one object (live view), so `s.add(s); s.has(s)` holds.
            HirType::Json if self.infer_expr_type(&key).is_ok_and(|ty| matches!(ty, HirType::Map(..) | HirType::Set(_))) => {
                self.coerce_to_declared_aliasing(&HirType::Json, key)
            }
            HirType::Json => self.coerce_to_declared(&HirType::Json, key),
            HirType::Function(_, _) | HirType::CallableFunction(_, _, _, _) => {
                self.expect_type(key_type, &key, "Map/Set key")?;
                Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_closure_resolve".into())),
                    vec![key],
                ))
            }
            _ => {
                self.expect_type(key_type, &key, "Map/Set key")?;
                Ok(key)
            }
        }
    }

    /// ES2024 `Set.prototype.union`/`.intersection`/`.difference`. Builds a
    /// fresh `Set` the same way `structuredClone`'s `Map`/`Set` cloning
    /// does (`__thaw_map_new` plus the `.add()`/`.set()` intrinsic), fed by
    /// `__thaw_map_snapshot_keys` snapshots of the receiver and/or `other`
    /// rather than a live iterator -- consistent with every other Map/Set
    /// method here, none of which expose real iterator objects.
    fn lower_set_combine(
        &mut self,
        receiver: HirExpr,
        other: HirExpr,
        element_type: HirType,
        other_type: HirType,
        op: &str,
        extra_bindings: Vec<LoweredBinding>,
    ) -> Result<HirExpr, String> {
        let key_suffix = map_key_intrinsic_suffix(&element_type)?;
        let set_type = HirType::Set(Box::new(element_type.clone()));
        let elements_type = HirType::Array(Box::new(element_type.clone()));
        let has_intrinsic = format!("__thaw_map_{key_suffix}_has");
        let set_intrinsic = format!("__thaw_map_{key_suffix}_set");
        let snapshot_intrinsic = "__thaw_map_snapshot_keys".to_string();

        let receiver_name = format!("__thaw_set_combine_receiver_{}", self.next_binding);
        self.next_binding += 1;
        let other_name = format!("__thaw_set_combine_other_{}", self.next_binding);
        self.next_binding += 1;
        let elements_name = format!("__thaw_set_combine_elements_{}", self.next_binding);
        self.next_binding += 1;
        let length_name = format!("__thaw_set_combine_length_{}", self.next_binding);
        self.next_binding += 1;
        let result_name = format!("__thaw_set_combine_result_{}", self.next_binding);
        self.next_binding += 1;
        let index_name = format!("__thaw_set_combine_index_{}", self.next_binding);
        self.next_binding += 1;
        let element_name = format!("__thaw_set_combine_element_{}", self.next_binding);
        self.next_binding += 1;

        self.scope.insert(receiver_name.clone(), set_type.clone());
        self.scope.insert(other_name.clone(), other_type.clone());
        self.scope
            .insert(elements_name.clone(), elements_type.clone());
        self.scope.insert(length_name.clone(), HirType::F64);
        self.scope.insert(result_name.clone(), set_type.clone());
        self.scope.insert(index_name.clone(), HirType::F64);
        self.scope
            .insert(element_name.clone(), element_type.clone());

        let var = |name: &str| HirExpr::Var(name.to_string());
        let snapshot = |source_name: &str| {
            HirExpr::TypedClosure(
                elements_type.clone(),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var(snapshot_intrinsic.clone())),
                    vec![var(source_name)],
                )),
            )
        };
        let insert_element = HirStmt::Expr(HirExpr::Call(
            Box::new(HirExpr::Var(set_intrinsic)),
            vec![
                var(&result_name),
                var(&element_name),
                HirExpr::Lit(HirLit::F64(0.0)),
            ],
        ));
        let advance_index = HirStmt::Expr(HirExpr::Assign(
            index_name.clone(),
            Box::new(HirExpr::BinOp(
                BinOp::Add,
                Box::new(var(&index_name)),
                Box::new(HirExpr::Lit(HirLit::F64(1.0))),
            )),
        ));
        let load_element = HirStmt::Let(
            element_name.clone(),
            element_type.clone(),
            HirExpr::TypedIndex(
                Box::new(var(&elements_name)),
                Box::new(var(&index_name)),
                element_type.clone(),
            ),
        );
        let loop_condition = || {
            HirExpr::BinOp(
                BinOp::Lt,
                Box::new(var(&index_name)),
                Box::new(var(&length_name)),
            )
        };

        let scan_other_name = format!("__thaw_set_combine_scan_other_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(scan_other_name.clone(), HirType::Bool);
        let size = |name: &str| HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_map_size".into())),
            vec![var(name)],
        );
        let scan_other = if op == "intersection" {
            HirExpr::BinOp(BinOp::Gt, Box::new(size(&receiver_name)), Box::new(size(&other_name)))
        } else {
            HirExpr::Lit(HirLit::Bool(false))
        };
        let initial_snapshot = if op == "intersection" {
            HirExpr::Conditional(
                Box::new(var(&scan_other_name)),
                Box::new(snapshot(&other_name)),
                Box::new(snapshot(&receiver_name)),
                elements_type.clone(),
            )
        } else {
            snapshot(&receiver_name)
        };
        let mut body_stmts = vec![
            HirStmt::Let(scan_other_name.clone(), HirType::Bool, scan_other),
            HirStmt::Let(
                elements_name.clone(),
                elements_type.clone(),
                initial_snapshot,
            ),
            HirStmt::Let(
                length_name.clone(),
                HirType::F64,
                HirExpr::ArrayLen(Box::new(var(&elements_name))),
            ),
            HirStmt::Let(
                result_name.clone(),
                set_type.clone(),
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_map_new".to_string())),
                    Vec::new(),
                ),
            ),
            HirStmt::Let(
                index_name.clone(),
                HirType::F64,
                HirExpr::Lit(HirLit::F64(0.0)),
            ),
        ];
        // `union` passes over both operands unconditionally. `symmetric-
        // Difference` passes over both too, but on each pass keeps an
        // element only when the *other* operand doesn't also have it (so a
        // value present in both is dropped from both passes).
        // Intersection scans the smaller operand (receiver on a tie).
        // Difference scans the receiver.
        if op == "union" || op == "symmetricDifference" {
            let keep_if_other_lacks = op == "symmetricDifference";
            let guarded_insert = |other_name: &str| {
                if keep_if_other_lacks {
                    let membership = HirExpr::Call(
                        Box::new(HirExpr::Var(has_intrinsic.clone())),
                        vec![var(other_name), var(&element_name)],
                    );
                    vec![HirStmt::If(membership, Vec::new(), vec![insert_element.clone()])]
                } else {
                    vec![insert_element.clone()]
                }
            };
            let mut first_pass = vec![load_element.clone()];
            first_pass.extend(guarded_insert(&other_name));
            first_pass.push(advance_index.clone());
            body_stmts.push(HirStmt::While(loop_condition(), first_pass));

            body_stmts.push(HirStmt::Let(
                elements_name.clone(),
                elements_type.clone(),
                snapshot(&other_name),
            ));
            body_stmts.push(HirStmt::Let(
                length_name.clone(),
                HirType::F64,
                HirExpr::ArrayLen(Box::new(var(&elements_name))),
            ));
            body_stmts.push(HirStmt::Expr(HirExpr::Assign(
                index_name.clone(),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            )));
            let mut second_pass = vec![load_element.clone()];
            second_pass.extend(guarded_insert(&receiver_name));
            second_pass.push(advance_index.clone());
            body_stmts.push(HirStmt::While(loop_condition(), second_pass));
        } else {
            let has = |name: &str| HirExpr::Call(
                Box::new(HirExpr::Var(has_intrinsic.clone())),
                vec![var(name), var(&element_name)],
            );
            let membership = if op == "intersection" {
                HirExpr::Conditional(
                    Box::new(var(&scan_other_name)),
                    Box::new(has(&receiver_name)),
                    Box::new(has(&other_name)),
                    HirType::Bool,
                )
            } else {
                has(&other_name)
            };
            let (then_branch, else_branch) = if op == "intersection" {
                (vec![insert_element], Vec::new())
            } else {
                (Vec::new(), vec![insert_element])
            };
            body_stmts.push(HirStmt::While(
                loop_condition(),
                vec![
                    load_element,
                    HirStmt::If(membership, then_branch, else_branch),
                    advance_index,
                ],
            ));
        }
        body_stmts.push(HirStmt::Return(Some(var(&result_name))));
        let body = HirExpr::Block(body_stmts);

        let mut bindings = vec![(receiver_name, set_type.clone(), receiver)];
        bindings.extend(extra_bindings);
        bindings.push((other_name, other_type, other));
        self.wrap_call_argument_bindings(body, &bindings)
    }

    /// ES2024 `Set.prototype.isSubsetOf`/`.isSupersetOf`/`.isDisjointFrom`,
    /// sharing `lower_set_combine`'s snapshot/intrinsic shape but returning
    /// a boolean via a single short-circuiting scan instead of building a
    /// new `Set`. `scan_side`/`target_side` each name which operand
    /// (`"receiver"` or `"other"`) to iterate and to `.has()`-test against:
    /// `isSubsetOf` scans the receiver and tests the argument (every
    /// receiver element must be present in it); `isSupersetOf(other)` is
    /// exactly `other.isSubsetOf(receiver)`, so it swaps which side plays
    /// each role instead of duplicating the scan; `isDisjointFrom` scans
    /// the receiver too but asks the opposite question -- every element
    /// must be *absent* from the argument (`expect_present: false`).
    #[allow(clippy::too_many_arguments)]
    fn lower_set_predicate(
        &mut self,
        receiver: HirExpr,
        other: HirExpr,
        element_type: HirType,
        other_type: HirType,
        scan_side: &str,
        target_side: &str,
        expect_present: bool,
        extra_bindings: Vec<LoweredBinding>,
    ) -> Result<HirExpr, String> {
        let key_suffix = map_key_intrinsic_suffix(&element_type)?;
        let set_type = HirType::Set(Box::new(element_type.clone()));
        let elements_type = HirType::Array(Box::new(element_type.clone()));
        let has_intrinsic = format!("__thaw_map_{key_suffix}_has");

        let receiver_name = format!("__thaw_set_predicate_receiver_{}", self.next_binding);
        self.next_binding += 1;
        let other_name = format!("__thaw_set_predicate_other_{}", self.next_binding);
        self.next_binding += 1;
        let elements_name = format!("__thaw_set_predicate_elements_{}", self.next_binding);
        self.next_binding += 1;
        let length_name = format!("__thaw_set_predicate_length_{}", self.next_binding);
        self.next_binding += 1;
        let index_name = format!("__thaw_set_predicate_index_{}", self.next_binding);
        self.next_binding += 1;
        let element_name = format!("__thaw_set_predicate_element_{}", self.next_binding);
        self.next_binding += 1;

        self.scope.insert(receiver_name.clone(), set_type.clone());
        self.scope.insert(other_name.clone(), other_type.clone());
        self.scope
            .insert(elements_name.clone(), elements_type.clone());
        self.scope.insert(length_name.clone(), HirType::F64);
        self.scope.insert(index_name.clone(), HirType::F64);
        self.scope
            .insert(element_name.clone(), element_type.clone());

        let var = |name: &str| HirExpr::Var(name.to_string());
        let scan_name = if scan_side == "receiver" {
            receiver_name.clone()
        } else {
            other_name.clone()
        };
        let target_name = if target_side == "receiver" {
            receiver_name.clone()
        } else {
            other_name.clone()
        };

        let membership = HirExpr::Call(
            Box::new(HirExpr::Var(has_intrinsic)),
            vec![var(&target_name), var(&element_name)],
        );
        let mismatch = if expect_present {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(membership),
                Box::new(HirExpr::Lit(HirLit::Bool(false))),
            )
        } else {
            membership
        };

        let body = HirExpr::Block(vec![
            HirStmt::Let(
                elements_name.clone(),
                elements_type.clone(),
                HirExpr::TypedClosure(
                    elements_type,
                    Box::new(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_map_snapshot_keys".to_string())),
                        vec![var(&scan_name)],
                    )),
                ),
            ),
            HirStmt::Let(
                length_name.clone(),
                HirType::F64,
                HirExpr::ArrayLen(Box::new(var(&elements_name))),
            ),
            HirStmt::Let(
                index_name.clone(),
                HirType::F64,
                HirExpr::Lit(HirLit::F64(0.0)),
            ),
            HirStmt::While(
                HirExpr::BinOp(
                    BinOp::Lt,
                    Box::new(var(&index_name)),
                    Box::new(var(&length_name)),
                ),
                vec![
                    HirStmt::Let(
                        element_name.clone(),
                        element_type.clone(),
                        HirExpr::TypedIndex(
                            Box::new(var(&elements_name)),
                            Box::new(var(&index_name)),
                            element_type,
                        ),
                    ),
                    HirStmt::If(
                        mismatch,
                        vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Bool(false))))],
                        Vec::new(),
                    ),
                    HirStmt::Expr(HirExpr::Assign(
                        index_name.clone(),
                        Box::new(HirExpr::BinOp(
                            BinOp::Add,
                            Box::new(var(&index_name)),
                            Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                        )),
                    )),
                ],
            ),
            HirStmt::Return(Some(HirExpr::Lit(HirLit::Bool(true)))),
        ]);

        let mut bindings = vec![(receiver_name, set_type.clone(), receiver)];
        bindings.extend(extra_bindings);
        bindings.push((other_name, other_type, other));
        self.wrap_call_argument_bindings(body, &bindings)
    }

    /// `Map.groupBy(items, keyfn)`, built entirely from the same generic
    /// primitives `.get()`/`.set()`/`.push()` already lower to (an
    /// intrinsic call per operation, plus `__thaw_map_new` for an empty
    /// map and `ArrayAlloc`/`ArrayLen`/`TypedIndex` for the source array),
    /// the same "no new codegen" approach `lower_array_from_length` used
    /// for `Array.from({ length })`. `keyfn` receives `(item, index)`,
    /// matching the specification (unlike `Array`'s `map`/`forEach`/etc,
    /// this one has no third "receiver array" parameter to offer). Each
    /// bucket starts as a fresh empty array and is grown in place with
    /// `.push()`'s own handle-mutation, so repeated keys accumulate
    /// correctly without re-inserting into the map on every match.
    fn lower_group_by(
        &mut self,
        items: HirExpr,
        item_type: HirType,
        key_fn: HirExpr,
        object_result: bool,
        live_length: bool,
    ) -> Result<HirExpr, String> {
        let HirType::Function(_, key_type) = self.infer_expr_type(&key_fn)? else {
            unreachable!("Map.groupBy key function was validated as a function")
        };
        // `Object.groupBy` turns any key into a property key.
        let returned_type = key_type.as_ref().clone();
        let key_type = if object_result { HirType::Str } else { returned_type.clone() };
        let key_suffix = map_key_intrinsic_suffix(&key_type)?;
        let (value_suffix, needs_type_wrap) =
            map_value_get_suffix(&HirType::Array(Box::new(item_type.clone())))?;
        let items_name = format!("__thaw_group_by_items_{}", self.next_binding);
        self.next_binding += 1;
        let key_fn_name = format!("__thaw_group_by_key_fn_{}", self.next_binding);
        self.next_binding += 1;
        let items_type = HirType::Array(Box::new(item_type.clone()));
        let key_fn_type = HirType::Function(
            vec![item_type.clone(), HirType::F64],
            Box::new(returned_type.clone()),
        );
        self.scope.insert(items_name.clone(), items_type.clone());
        self.scope.insert(key_fn_name.clone(), key_fn_type.clone());
        let length_name = format!("__thaw_group_by_length_{}", self.next_binding);
        self.next_binding += 1;
        let result_name = format!("__thaw_group_by_result_{}", self.next_binding);
        self.next_binding += 1;
        let index_name = format!("__thaw_group_by_index_{}", self.next_binding);
        self.next_binding += 1;
        let item_name = format!("__thaw_group_by_item_{}", self.next_binding);
        self.next_binding += 1;
        let key_name = format!("__thaw_group_by_key_{}", self.next_binding);
        self.next_binding += 1;
        let bucket_name = format!("__thaw_group_by_bucket_{}", self.next_binding);
        self.next_binding += 1;
        let result_type = if object_result {
            HirType::Dictionary(Box::new(items_type.clone()))
        } else {
            HirType::Map(Box::new(key_type.clone()), Box::new(items_type.clone()))
        };
        let bucket_type = items_type.clone();
        if !live_length {
            self.scope.insert(length_name.clone(), HirType::F64);
        }
        self.scope.insert(result_name.clone(), result_type.clone());
        self.scope.insert(index_name.clone(), HirType::F64);
        self.scope.insert(item_name.clone(), item_type.clone());
        self.scope.insert(key_name.clone(), key_type.clone());
        self.scope.insert(bucket_name.clone(), bucket_type.clone());
        let var = |name: &str| HirExpr::Var(name.to_string());
        let raw_get = if object_result {
            HirExpr::JsonKey(Box::new(var(&result_name)), Box::new(var(&key_name)))
        } else {
            HirExpr::Call(
                Box::new(HirExpr::Var(format!(
                    "__thaw_map_{key_suffix}_get_{value_suffix}"
                ))),
                vec![var(&result_name), var(&key_name)],
            )
        };
        let bucket_value = if object_result {
            HirExpr::JsonAsNative(Box::new(raw_get), bucket_type.clone())
        } else if needs_type_wrap {
            HirExpr::TypedClosure(bucket_type.clone(), Box::new(raw_get))
        } else {
            raw_get
        };
        let empty_bucket = HirExpr::ArrayAlloc(
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            item_type.clone(),
        );
        let insert_bucket = if object_result {
            HirExpr::JsonSet(
                Box::new(var(&result_name)),
                Box::new(var(&key_name)),
                Box::new(empty_bucket),
                bucket_type.clone(),
                false,
            )
        } else {
            HirExpr::Call(
                Box::new(HirExpr::Var(format!("__thaw_map_{key_suffix}_set"))),
                vec![var(&result_name), var(&key_name), empty_bucket],
            )
        };
        let has_bucket = if object_result {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_has_own".into())),
                vec![var(&result_name), var(&key_name)],
            )
        } else {
            HirExpr::Call(
                Box::new(HirExpr::Var(format!("__thaw_map_{key_suffix}_has"))),
                vec![var(&result_name), var(&key_name)],
            )
        };
        let persist_bucket = if object_result {
            HirExpr::JsonSet(
                Box::new(var(&result_name)),
                Box::new(var(&key_name)),
                Box::new(var(&bucket_name)),
                bucket_type.clone(),
                false,
            )
        } else {
            HirExpr::Lit(HirLit::Bool(true))
        };
        let mut key_call = HirExpr::Call(
            Box::new(var(&key_fn_name)),
            vec![var(&item_name), var(&index_name)],
        );
        if object_result && returned_type != HirType::Str {
            key_call = self.coerce_concat_operand_to_string(key_call)?;
        }
        let mut statements = Vec::new();
        if !live_length {
            statements.push(HirStmt::Let(
                length_name.clone(),
                HirType::F64,
                HirExpr::ArrayLen(Box::new(var(&items_name))),
            ));
        }
        statements.extend([
            HirStmt::Let(
                result_name.clone(),
                result_type,
                if object_result {
                    // `Object.groupBy` returns a null-prototype object.
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_set_prototype".to_string())),
                        vec![
                            HirExpr::JsonObjectLit(Vec::new(), bucket_type.clone()),
                            self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Null))?,
                        ],
                    )
                } else {
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_map_new".to_string())),
                        Vec::new(),
                    )
                },
            ),
            HirStmt::Let(index_name.clone(), HirType::F64, HirExpr::Lit(HirLit::F64(0.0))),
            HirStmt::While(
                HirExpr::BinOp(
                    BinOp::Lt,
                    Box::new(var(&index_name)),
                    Box::new(if live_length {
                        HirExpr::ArrayLen(Box::new(var(&items_name)))
                    } else {
                        var(&length_name)
                    }),
                ),
                vec![
                    HirStmt::Let(
                        item_name.clone(),
                        item_type.clone(),
                        HirExpr::TypedIndex(
                            Box::new(var(&items_name)),
                            Box::new(var(&index_name)),
                            item_type.clone(),
                        ),
                    ),
                    HirStmt::Let(
                        key_name.clone(),
                        key_type.clone(),
                        key_call,
                    ),
                    HirStmt::If(
                        has_bucket,
                        Vec::new(),
                        vec![HirStmt::Expr(insert_bucket)],
                    ),
                    HirStmt::Let(bucket_name.clone(), bucket_type, bucket_value),
                    HirStmt::Expr(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_array_push".to_string())),
                        vec![var(&bucket_name), var(&item_name)],
                    )),
                    HirStmt::Expr(persist_bucket),
                    HirStmt::Expr(HirExpr::Assign(
                        index_name.clone(),
                        Box::new(HirExpr::BinOp(
                            BinOp::Add,
                            Box::new(var(&index_name)),
                            Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                        )),
                    )),
                ],
            ),
            HirStmt::Return(Some(var(&result_name))),
        ]);
        let body = HirExpr::Block(statements);
        self.wrap_call_argument_bindings(
            body,
            &[
                (items_name, items_type, items),
                (key_fn_name, key_fn_type, key_fn),
            ],
        )
    }

    /// `Array.prototype.group(keyFn)` / `groupToMap(keyFn)` -- the
    /// instance-method spellings the older proposal shipped under (the
    /// standardized names are the static `Object.groupBy`/`Map.groupBy`).
    /// `group` returns a plain object (string keys only), `groupToMap` a
    /// `Map` (any key), exactly like their static counterparts, so both
    /// reuse `lower_group_by`.
    fn lower_native_array_group(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let object_result = property.sym == *"group";
        let mut items = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
        let mut items_type = self.infer_expr_type(&items)?;
        if let HirType::Union(members) = &items_type {
            if members.iter().all(|member| matches!(member, HirType::Array(_))) {
                (items, items_type) = self.lower_union_array_sequence(items, members)?;
            }
        }
        let HirType::Array(item_type) = &items_type else {
            return Err(format!(
                "`.{}()` requires a homogeneous array, got {items_type:?}",
                property.sym
            ));
        };
        let item_type = item_type.as_ref().clone();
        let [callback] = call.args.as_slice() else {
            return Err(format!(
                "`.{}()` expects exactly one callback argument",
                property.sym
            ));
        };
        if callback.spread.is_some() {
            return Err(format!(
                "`.{}()` does not support a spread callback",
                property.sym
            ));
        }
        let key_fn = self.lower_array_from_callback(&callback.expr, &item_type)?;
        self.lower_group_by(items, item_type, key_fn, object_result, false)
    }

}

/// Whether a `Set` composition/predicate argument is usable: either the
/// same `Set<T>` element type as the receiver, or a `Map<T, _>` whose keys
/// act as the set-like membership set (both share the same native hash
/// table, so `has`/`set`/key-snapshot intrinsics apply unchanged).
fn set_argument_is_compatible(other: &HirType, element_type: &HirType) -> bool {
    match other {
        HirType::Set(element) => element.as_ref() == element_type,
        HirType::Map(key, _) => key.as_ref() == element_type,
        _ => false,
    }
}
