impl<'a> FnLowerer<'a> {
    fn guard_private_json_receiver_access(
        &mut self,
        object: HirExpr,
        key: HirExpr,
        result: HirExpr,
        write: bool,
    ) -> Result<HirExpr, String> {
        let key = if self.infer_expr_type(&key)? == HirType::Symbol {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_symbol_to_string".into())),
                vec![key],
            )
        } else {
            self.coerce_primitive_to_string(key)?
        };
        let receiver = object.with_non_arrow_this_access(NonArrowThisAccess::Value);
        let is_nullish = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
            vec![receiver.clone()],
        );
        let is_null = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_is_null".into())),
            vec![receiver],
        );
        let error = |kind: &str| {
            let action = if write { "set" } else { "read" };
            let preposition = if write { "setting" } else { "reading" };
            let prefix = format!(
                "\u{1}TypeError\u{1}Cannot {action} properties of {kind} ({preposition} '"
            );
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".into())),
                vec![
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_string_concat".into())),
                        vec![HirExpr::Lit(HirLit::Str(prefix)), key.clone()],
                    ),
                    HirExpr::Lit(HirLit::Str("')".into())),
                ],
            )
        };
        Ok(HirExpr::Block(vec![
            HirStmt::If(
                is_nullish,
                vec![HirStmt::If(
                    is_null,
                    vec![HirStmt::Throw(error("null"))],
                    vec![HirStmt::Throw(error("undefined"))],
                )],
                Vec::new(),
            ),
            HirStmt::Return(Some(result)),
        ]))
    }

    /// `o.k op= r` / `o[k] ??= r` on a dynamic (`any`) target: the receiver and key are evaluated
    /// once into temporaries, then the assignment is rewritten as `t[k] = t[k] op r`
    /// (`t[k] || (t[k] = r)` for the short-circuiting forms) and lowered like any other.
    fn lower_dynamic_compound_assign(
        &mut self,
        assign: &swc_ecma_ast::AssignExpr,
        object: HirExpr,
        key: HirExpr,
        object_type: HirType,
    ) -> Result<HirExpr, String> {
        use swc_ecma_ast::{AssignExpr, BinExpr, BinaryOp, ComputedPropName, Ident, MemberExpr, MemberProp};
        let private_jsvalue = matches!(
            &object,
            HirExpr::NonArrowThis { declared: HirType::JsValue, .. }
        );
        let span = swc_common::DUMMY_SP;
        let object_name = format!("__thaw_dynamic_compound_object_{}", self.next_binding);
        self.next_binding += 1;
        let key_name = format!("__thaw_dynamic_compound_key_{}", self.next_binding);
        self.next_binding += 1;
        let key_type = self.infer_expr_type(&key)?;
        self.scope.insert(object_name.clone(), object_type.clone());
        self.scope.insert(key_name.clone(), key_type.clone());
        let member = MemberExpr {
            span,
            obj: Box::new(Expr::Ident(Ident::new_no_ctxt(object_name.clone().into(), span))),
            prop: MemberProp::Computed(ComputedPropName {
                span,
                expr: Box::new(Expr::Ident(Ident::new_no_ctxt(key_name.clone().into(), span))),
            }),
        };
        let read = Expr::Member(member.clone());
        let write = |value: Expr| {
            Expr::Assign(AssignExpr {
                span,
                op: AssignOp::Assign,
                left: AssignTarget::Simple(SimpleAssignTarget::Member(member.clone())),
                right: Box::new(value),
            })
        };
        let binary = |op: BinaryOp, left: Expr, right: Expr| {
            Expr::Bin(BinExpr { span, op, left: Box::new(left), right: Box::new(right) })
        };
        let right = assign.right.as_ref().clone();
        let rewritten = match assign.op {
            AssignOp::NullishAssign => binary(BinaryOp::NullishCoalescing, read, write(right)),
            AssignOp::OrAssign => binary(BinaryOp::LogicalOr, read, write(right)),
            AssignOp::AndAssign => binary(BinaryOp::LogicalAnd, read, write(right)),
            op => {
                let bin = match op {
                    AssignOp::AddAssign => BinaryOp::Add,
                    AssignOp::SubAssign => BinaryOp::Sub,
                    AssignOp::MulAssign => BinaryOp::Mul,
                    AssignOp::DivAssign => BinaryOp::Div,
                    AssignOp::ModAssign => BinaryOp::Mod,
                    AssignOp::ExpAssign => BinaryOp::Exp,
                    AssignOp::BitOrAssign => BinaryOp::BitOr,
                    AssignOp::BitXorAssign => BinaryOp::BitXor,
                    AssignOp::BitAndAssign => BinaryOp::BitAnd,
                    AssignOp::LShiftAssign => BinaryOp::LShift,
                    AssignOp::RShiftAssign => BinaryOp::RShift,
                    AssignOp::ZeroFillRShiftAssign => BinaryOp::ZeroFillRShift,
                    other => return Err(format!("unsupported dynamic property assignment operator {other:?}")),
                };
                write(binary(bin, read, right))
            }
        };
        let result = self.lower_expr(&rewritten)?;
        if private_jsvalue {
            let receiver = object.clone().with_non_arrow_this_access(NonArrowThisAccess::TypedValue);
            let guarded = self.guard_private_json_receiver_access(
                object,
                HirExpr::Var(key_name.clone()),
                HirExpr::Block(vec![
                    HirStmt::Let(object_name, HirType::JsValue, receiver),
                    HirStmt::Return(Some(result)),
                ]),
                false,
            )?;
            self.wrap_call_argument_bindings(guarded, &[(key_name, key_type, key)])
        } else {
            self.wrap_call_argument_bindings(
                result,
                &[(object_name, object_type, object), (key_name, key_type, key)],
            )
        }
    }

    fn lower_assignment_target_write(
        &mut self,
        target: Target,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
        self.lower_assignment_target_write_with_guard(target, value, true)
    }

    fn lower_assignment_target_write_with_guard(
        &mut self,
        target: Target,
        value: HirExpr,
        private_json_write_guard: bool,
    ) -> Result<HirExpr, String> {
        let mut bindings = Vec::new();
        // An object-literal setter stores a hidden `__thaw_setter_<field>`
        // closure; a write dispatches to it (receiver + value) instead of
        // storing the field.
        if let Target::Prop(object, HirType::Object(fields), field) = &target {
            let setter = format!("__thaw_setter_{field}");
            if let Some((_, setter_type)) = fields.iter().find(|(name, _)| name == &setter) {
                let parameter_type = match setter_type {
                    HirType::Function(params, _) => params.last().cloned(),
                    HirType::CallableFunction(params, _, _, _) => params.last().cloned(),
                    _ => None,
                }
                .ok_or_else(|| format!("object setter `{field}` has no value parameter"))?;
                let value_type = self.infer_expr_type(&value)?;
                let object_type = HirType::Object(fields.clone());
                let receiver_name = format!("__thaw_setter_receiver_{}", self.next_binding);
                self.next_binding += 1;
                let value_name = format!("__thaw_setter_value_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(receiver_name.clone(), object_type.clone());
                self.scope.insert(value_name.clone(), value_type.clone());
                let mut receiver_object = object.clone();
                let deferred_receiver = if let HirExpr::NonArrowThis { payload, .. } = &mut receiver_object {
                    if matches!(self.infer_expr_type(payload)?, HirType::NonArrowReceiver(_)) {
                        let name = format!("__thaw_setter_payload_{}", self.next_binding);
                        self.next_binding += 1;
                        let ty = self.infer_expr_type(payload)?;
                        self.scope.insert(name.clone(), ty.clone());
                        bindings.push((name.clone(), ty, (**payload).clone()));
                        **payload = HirExpr::Var(name);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if deferred_receiver {
                    bindings.push((value_name.clone(), value_type, value));
                    bindings.push((receiver_name.clone(), object_type.clone(), receiver_object));
                } else {
                    bindings.push((receiver_name.clone(), object_type.clone(), receiver_object));
                    bindings.push((value_name.clone(), value_type, value));
                }
                let receiver = HirExpr::Var(receiver_name);
                let value = HirExpr::Var(value_name);
                let argument = self.coerce_to_declared(&parameter_type, value.clone())?;
                let setter_value = HirExpr::PropAccess(
                    Box::new(receiver.clone()), object_type, setter,
                );
                let receiver_type = match setter_type {
                    HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _) => params.first().cloned(),
                    _ => None,
                }.and_then(|ty| match ty { HirType::NonArrowReceiver(inner) => Some(*inner), _ => None })
                    .ok_or("object setter has no private receiver parameter")?;
                let packed_receiver = HirExpr::NonArrowReceiverPack {
                    value: Box::new(receiver.clone()), declared: receiver_type,
                };
                let result = HirExpr::Block(vec![
                    HirStmt::Expr(HirExpr::Call(
                        Box::new(setter_value), vec![packed_receiver, argument],
                    )),
                    HirStmt::Return(Some(value)),
                ]);
                return self.wrap_call_argument_bindings(result, &bindings);
            }
        }
        let private_json_write = match &target {
            Target::Dictionary(object, key, _)
            | Target::DynamicProperty(object, key)
                if private_json_write_guard && matches!(object, HirExpr::NonArrowThis { .. }) =>
            {
                Some((object.clone(), (**key).clone()))
            }
            Target::JsonIndex(object, index)
                if private_json_write_guard && matches!(object, HirExpr::NonArrowThis { .. }) => {
                Some((object.clone(), self.coerce_primitive_to_string((**index).clone())?))
            }
            _ => None,
        };
        let target = match target {
            Target::Prop(object, object_type, field) => {
                let object = if matches!(&object, HirExpr::NonArrowThis { .. }) {
                    object.with_non_arrow_this_access(NonArrowThisAccess::Write(field.clone()))
                } else {
                    object
                };
                Target::Prop(object, object_type, field)
            }
            other => other,
        };
        // `++`/`--`/compound writes compute a bare number for a number field
        // that may be uninitialised (`Optional(F64)` storage).
        let value = match &target {
            Target::Prop(_, HirType::Object(fields), field)
                if fields.iter().any(|(name, ty)| {
                    name == field && ty == &HirType::Optional(Box::new(HirType::F64))
                }) && self.infer_expr_type(&value)? == HirType::F64 =>
            {
                HirExpr::OptionalSome(Box::new(value), HirType::F64)
            }
            _ => value,
        };
        // `this.field = v` of a class with a JS base: while `super()` is running (the base constructor called an
        // override) the host remembers the write, so a read of the field before its definition sees it (Node).
        let pre_super_write = match &target {
            Target::Prop(object, object_type @ HirType::Object(fields), field)
                if has_js_base(object_type)
                    && matches!(object, HirExpr::Var(name) if *name == self.resolve_binding("this"))
                    && fields.iter().any(|(name, _)| name == field && !name.starts_with("__thaw")) =>
            {
                Some((object.clone(), field.clone()))
            }
            _ => None,
        };
        let result = match target {
            Target::Index(array, index)
                if self.infer_expr_type_inner(&array)?.is_bytes() =>
            {
                self.lower_bytes_index_write(array, *index, value)?
            }
            Target::ErrorProp(object, key) => {
                let value_type = self.infer_expr_type(&value)?;
                self.lower_error_prop_assign(object, *key, value, value_type)?
            }
            target => build_assign(target, value),
        };
        let result = match pre_super_write {
            Some((object, field)) => {
                let mark = HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var(crate::compiler_helpers::AOT_MARK_WRITTEN.into())),
                    vec![object, HirExpr::Lit(HirLit::F64(crate::compiler_helpers::pre_super_field_key(&field)))],
                ));
                let ty = self.infer_expr_type(&result)?;
                if ty == HirType::Void {
                    HirExpr::Block(vec![HirStmt::Expr(result), mark])
                } else {
                    let temp = format!("__thaw_pre_super_write_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(temp.clone(), ty.clone());
                    HirExpr::Block(vec![
                        HirStmt::Let(temp.clone(), ty, result),
                        mark,
                        HirStmt::Return(Some(HirExpr::Var(temp))),
                    ])
                }
            }
            None => result,
        };
        let Some((object, key)) = private_json_write else {
            return Ok(result);
        };
        self.guard_private_json_receiver_access(object, key, result, true)
    }

    /// A temp that re-binds an index-assignment receiver must stay `Bytes`
    /// so the write still routes through `lower_bytes_index_write`.
    fn keep_bytes_type(&mut self, array: &HirExpr, erased: HirType) -> Result<HirType, String> {
        let ty = self.infer_expr_type_inner(array)?;
        Ok(if ty.is_bytes() { ty } else { erased })
    }

    /// `buf[i] = v` on a Buffer/Uint8Array: an out-of-range, negative or
    /// non-integer index is ignored (never grows the array), as in Node. The
    /// checked store is one intrinsic (`__thaw_bytes_set_safe`), so the write
    /// costs no closure or temporary.
    fn lower_bytes_index_write(
        &mut self,
        array: HirExpr,
        index: HirExpr,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
        if let HirType::TypedArray(kind) = self.infer_expr_type_inner(&array)? {
            if kind.is_big() {
                self.expect_type(&HirType::BigInt, &value, "typed array element")?;
            }
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var(if kind.is_big() { "__thaw_typed_set_big" } else { "__thaw_typed_set" }.into())),
                vec![array, index, value, HirExpr::Lit(HirLit::F64(kind.code()))],
            ));
        }
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bytes_set_safe".into())),
            vec![array, index, value],
        ))
    }

    fn lower_array_index_operand(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let HirExpr::TypedIndex(source, offset, element) = value else {
            return Ok(value);
        };
        if matches!(element, HirType::Optional(_) | HirType::Nullable(_) | HirType::Nullish(_) | HirType::Union(_) | HirType::Undefined) {
            return Ok(HirExpr::TypedIndex(source, offset, element));
        }
        let source_type = self.infer_expr_type(&source)?;
        if matches!(source_type, HirType::Array(_)) {
            self.lower_array_index(*source, source_type, element, *offset)
        } else {
            Ok(HirExpr::TypedIndex(source, offset, element))
        }
    }

    fn lower_assignment_target_read(&mut self, target: &Target) -> Result<HirExpr, String> {
        if let Target::Prop(object, HirType::Object(fields), property) = target {
            let object = if matches!(object, HirExpr::NonArrowThis { .. }) {
                object.clone().with_non_arrow_this_access(NonArrowThisAccess::Read(property.clone()))
            } else {
                object.clone()
            };
            let read = self.lower_fixed_object_property_read(object, fields, property)?;
            return self.lenient_uninit_read(read);
        }
        let private_json_read = match target {
            Target::Dictionary(object, key, _)
                if matches!(object, HirExpr::NonArrowThis { .. }) =>
            {
                Some((object.clone(), (**key).clone()))
            }
            Target::JsonIndex(object, index)
                if matches!(object, HirExpr::NonArrowThis { .. }) =>
            {
                Some((object.clone(), self.coerce_primitive_to_string((**index).clone())?))
            }
            _ => None,
        };
        let Target::Index(array, index) = target else {
            let read_target = match (target, private_json_read.is_some()) {
                (Target::Dictionary(object, key, element), true) => Target::Dictionary(
                    object.clone().with_non_arrow_this_access(NonArrowThisAccess::Value),
                    key.clone(),
                    element.clone(),
                ),
                (Target::JsonIndex(object, index), true) => Target::JsonIndex(
                    object.clone().with_non_arrow_this_access(NonArrowThisAccess::Value),
                    index.clone(),
                ),
                _ => target.clone(),
            };
            let read = target_to_read_expr(&read_target)?;
            let Some((object, key)) = private_json_read else {
                return Ok(read);
            };
            return self.guard_private_json_receiver_access(object, key, read, false);
        };
        let array_type = self.infer_expr_type(array)?;
        let HirType::Array(element) = &array_type else {
            return Err("index assignment target is not an array".into());
        };
        self.lower_array_index(
            array.clone(), array_type.clone(), element.as_ref().clone(), index.as_ref().clone(),
        )
    }

    fn lower_optional_index_assignment(
        &mut self,
        array: HirExpr,
        index: HirExpr,
        value: HirExpr,
        element: HirType,
    ) -> Result<HirExpr, String> {
        let array_name = format!("__thaw_assign_array_{}", self.next_binding);
        let index_name = format!("__thaw_assign_index_{}", self.next_binding);
        let value_name = format!("__thaw_assign_value_{}", self.next_binding);
        self.next_binding += 1;
        let array_type = HirType::Array(Box::new(element.clone()));
        let optional_type = HirType::Optional(Box::new(element.clone()));
        self.scope.insert(array_name.clone(), array_type.clone());
        self.scope.insert(index_name.clone(), HirType::F64);
        self.scope.insert(value_name.clone(), optional_type.clone());
        let array_var = HirExpr::Var(array_name.clone());
        let index_var = HirExpr::Var(index_name.clone());
        let value_var = HirExpr::Var(value_name.clone());
        let result = HirExpr::Block(vec![HirStmt::If(
            HirExpr::OptionalIsNone(Box::new(value_var.clone()), element.clone()),
            vec![
                HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_array_set_undefined".into())),
                    vec![array_var.clone(), index_var.clone()],
                )),
                HirStmt::Return(Some(value_var.clone())),
            ],
            vec![
                HirStmt::Expr(HirExpr::IndexAssign(
                    Box::new(array_var),
                    Box::new(index_var),
                    Box::new(HirExpr::OptionalValue(Box::new(value_var.clone()), element)),
                )),
                HirStmt::Return(Some(value_var)),
            ],
        )]);
        self.wrap_call_argument_bindings(
            result,
            &[
                (array_name, array_type, array),
                (index_name, HirType::F64, index),
                (value_name, optional_type, value),
            ],
        )
    }

    fn lower_array_length_write(
        &mut self,
        array: HirExpr,
        rhs: HirExpr,
    ) -> Result<HirExpr, String> {
        let array_type = self.infer_expr_type(&array)?;
        if let HirType::Union(members) = &array_type {
            if members.iter().all(|member| matches!(member, HirType::Array(_))) {
                let array_name = format!("__thaw_length_union_{}", self.next_binding);
                let value_name = format!("__thaw_length_union_value_{}", self.next_binding);
                self.next_binding += 1;
                let rhs_type = self.infer_expr_type(&rhs)?;
                self.scope.insert(array_name.clone(), array_type.clone());
                self.scope.insert(value_name.clone(), rhs_type.clone());
                let branches = members
                    .iter()
                    .enumerate()
                    .map(|(index, _)| {
                        self.lower_array_length_write(
                            HirExpr::UnionValue(
                                Box::new(HirExpr::Var(array_name.clone())),
                                index,
                                members.clone(),
                            ),
                            HirExpr::Var(value_name.clone()),
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut statements = Vec::new();
                for (index, branch) in branches.into_iter().enumerate() {
                    let write = HirStmt::Expr(branch);
                    if index + 1 == members.len() {
                        statements.push(write);
                    } else {
                        statements.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::UnionTag(
                                    Box::new(HirExpr::Var(array_name.clone())),
                                    members.clone(),
                                )),
                                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            ),
                            vec![
                                write,
                                HirStmt::Return(Some(HirExpr::Var(value_name.clone()))),
                            ],
                            Vec::new(),
                        ));
                    }
                }
                statements.push(HirStmt::Return(Some(HirExpr::Var(value_name.clone()))));
                return self.wrap_call_argument_bindings(
                    HirExpr::Block(statements),
                    &[
                        (array_name, array_type, array),
                        (value_name, rhs_type, rhs),
                    ],
                );
            }
        }
        let rhs_type = self.infer_expr_type(&rhs)?;
        let array_name = format!("__thaw_length_array_{}", self.next_binding);
        let value_name = format!("__thaw_length_value_{}", self.next_binding);
        let number_name = format!("__thaw_length_number_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(array_name.clone(), array_type.clone());
        self.scope.insert(value_name.clone(), rhs_type.clone());
        self.scope.insert(number_name.clone(), HirType::F64);
        let value = HirExpr::Var(value_name.clone());
        let number = HirExpr::Var(number_name.clone());
        let invalid = || HirStmt::Throw(HirExpr::Lit(HirLit::Str(
            "\u{1}RangeError\u{1}Invalid array length".into(),
        )));
        let result = HirExpr::Block(vec![
            HirStmt::If(
                HirExpr::BinOp(BinOp::Lt, Box::new(number.clone()), Box::new(HirExpr::Lit(HirLit::F64(0.0)))),
                vec![invalid()], Vec::new(),
            ),
            HirStmt::If(
                HirExpr::BinOp(BinOp::GtEq, Box::new(number.clone()), Box::new(HirExpr::Lit(HirLit::F64(4294967296.0)))),
                vec![invalid()], Vec::new(),
            ),
            HirStmt::If(
                HirExpr::BinOp(BinOp::EqEqEq, Box::new(number.clone()), Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_math_trunc".into())), vec![number.clone()],
                ))),
                Vec::new(), vec![invalid()],
            ),
            HirStmt::Expr(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_array_resize".into())),
                vec![HirExpr::Var(array_name.clone()), number],
            )),
            HirStmt::Return(Some(value)),
        ]);
        let numeric = self.coerce_primitive_to_number(HirExpr::Var(value_name.clone()))?;
        self.wrap_call_argument_bindings(result, &[
            (array_name, array_type, array),
            (value_name, rhs_type, rhs),
            (number_name, HirType::F64, numeric),
        ])
    }

    fn lower_array_length_read(
        &mut self,
        array: HirExpr,
        array_type: &HirType,
    ) -> Result<HirExpr, String> {
        match array_type {
            HirType::Array(_) => Ok(HirExpr::ArrayLen(Box::new(array))),
            HirType::Union(members)
                if members.iter().all(|member| matches!(member, HirType::Array(_))) =>
            {
                self.lower_union_array_length(array, members)
            }
            _ => Err(format!("cannot write `.length` on {array_type:?}")),
        }
    }

    fn lower_union_array_index_write(
        &mut self,
        array: HirExpr,
        members: &[HirType],
        index: HirExpr,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
        let array_type = HirType::Union(members.to_vec());
        let value_type = self.infer_expr_type(&value)?;
        let array_name = format!("__thaw_union_write_array_{}", self.next_binding);
        let index_name = format!("__thaw_union_write_index_{}", self.next_binding);
        let value_name = format!("__thaw_union_write_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(array_name.clone(), array_type.clone());
        self.scope.insert(index_name.clone(), HirType::F64);
        self.scope.insert(value_name.clone(), value_type.clone());

        let mut statements = Vec::new();
        for (member_index, member) in members.iter().enumerate() {
            let HirType::Array(element) = member else { unreachable!() };
            let stored = self
                .coerce_to_declared(element, HirExpr::Var(value_name.clone()))
                .map_err(|_| {
                    format!(
                        "cannot write {value_type:?} through union array member {member:?}; the value must be representable by every member"
                    )
                })?;
            let write = HirStmt::Expr(HirExpr::IndexAssign(
                Box::new(HirExpr::UnionValue(
                    Box::new(HirExpr::Var(array_name.clone())),
                    member_index,
                    members.to_vec(),
                )),
                Box::new(HirExpr::Var(index_name.clone())),
                Box::new(stored),
            ));
            if member_index + 1 == members.len() {
                statements.push(write);
            } else {
                statements.push(HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(
                            Box::new(HirExpr::Var(array_name.clone())),
                            members.to_vec(),
                        )),
                        Box::new(HirExpr::Lit(HirLit::F64(member_index as f64))),
                    ),
                    vec![
                        write,
                        HirStmt::Return(Some(HirExpr::Var(value_name.clone()))),
                    ],
                    Vec::new(),
                ));
            }
        }
        statements.push(HirStmt::Return(Some(HirExpr::Var(value_name.clone()))));
        self.wrap_call_argument_bindings(
            HirExpr::Block(statements),
            &[
                (array_name, array_type, array),
                (index_name, HirType::F64, index),
                (value_name, value_type, value),
            ],
        )
    }

    fn ensure_union_array_write_type(
        &mut self,
        members: &[HirType],
        value_type: &HirType,
    ) -> Result<(), String> {
        for member in members {
            let HirType::Array(element) = member else { unreachable!() };
            if self
                .coerce_to_declared(
                    element,
                    HirExpr::TypedClosure(
                        value_type.clone(),
                        Box::new(HirExpr::Lit(HirLit::Undefined)),
                    ),
                )
                .is_err()
            {
                return Err(format!(
                    "cannot write {value_type:?} through union array member {member:?}; the value must be representable by every member"
                ));
            }
        }
        Ok(())
    }

    fn lower_union_array_numeric_read(
        &mut self,
        array_name: &str,
        members: &[HirType],
        index: HirExpr,
    ) -> Result<HirExpr, String> {
        let branches = members
            .iter()
            .enumerate()
            .map(|(member_index, member)| {
                let HirType::Array(element) = member else { unreachable!() };
                let value = self.lower_array_index(
                    HirExpr::UnionValue(
                        Box::new(HirExpr::Var(array_name.into())),
                        member_index,
                        members.to_vec(),
                    ),
                    member.clone(),
                    element.as_ref().clone(),
                    index.clone(),
                )?;
                self.coerce_primitive_to_number(value)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.merge_union_array_method_branches(array_name, members, branches)
    }

    /// `__thaw_error_set_prop_value(error, "key", <Json value>)` for an already-bound error name.
    pub(crate) fn error_set_prop_call(&self, error: &str, key: &str, value: HirExpr) -> HirExpr {
        HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_set_prop_value".into())),
            vec![
                HirExpr::Var(error.to_string()),
                HirExpr::Lit(HirLit::Str(key.to_string())),
                value,
            ],
        )
    }

    /// `err.key = value` on an Error value: bind the receiver, key and value once, store the
    /// value's JSON text in the runtime side table, and throw the TypeError a plain string would.
    fn lower_error_prop_assign(
        &mut self,
        object: HirExpr,
        key: HirExpr,
        value: HirExpr,
        value_type: HirType,
    ) -> Result<HirExpr, String> {
        if let object_type @ HirType::Object(_) = self.infer_expr_type(&object)? {
            // A record without a `stack` slot (see `Target::ErrorProp` in `targets.rs`).
            if value_type != HirType::Str {
                return Err(format!("`stack` of a record must be assigned a string, got {value_type:?}"));
            }
            let object_name = format!("__thaw_stack_assign_object_{}", self.next_binding);
            self.next_binding += 1;
            let value_name = format!("__thaw_stack_assign_value_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(object_name.clone(), object_type.clone());
            self.scope.insert(value_name.clone(), HirType::Str);
            let store = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_object_stack_assign".into())),
                vec![HirExpr::Var(object_name.clone()), HirExpr::Var(value_name.clone())],
            );
            return self.wrap_call_argument_bindings(
                HirExpr::Block(vec![HirStmt::Expr(store), HirStmt::Return(Some(HirExpr::Var(value_name.clone())))]),
                &[(object_name, object_type, object), (value_name, HirType::Str, value)],
            );
        }
        let object_name = format!("__thaw_error_assign_object_{}", self.next_binding);
        self.next_binding += 1;
        let key_name = format!("__thaw_error_assign_key_{}", self.next_binding);
        self.next_binding += 1;
        let value_name = format!("__thaw_error_assign_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(object_name.clone(), HirType::Str);
        self.scope.insert(key_name.clone(), HirType::Str);
        self.scope.insert(value_name.clone(), value_type.clone());
        let json_value = self.coerce_to_declared(&HirType::Json, HirExpr::Var(value_name.clone()))?;
        let stored = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_set_prop_value".into())),
            vec![
                HirExpr::Var(object_name.clone()),
                HirExpr::Var(key_name.clone()),
                json_value,
            ],
        );
        let refused = HirStmt::If(
            stored,
            Vec::new(),
            vec![HirStmt::Throw(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".into())),
                vec![
                    HirExpr::Lit(HirLit::Str("\u{1}TypeError\u{1}Cannot create property '".into())),
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_string_concat".into())),
                        vec![
                            HirExpr::Var(key_name.clone()),
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_string_concat".into())),
                                vec![
                                    HirExpr::Lit(HirLit::Str("' on string '".into())),
                                    HirExpr::Call(
                                        Box::new(HirExpr::Var("__thaw_string_concat".into())),
                                        vec![
                                            HirExpr::Var(object_name.clone()),
                                            HirExpr::Lit(HirLit::Str("'".into())),
                                        ],
                                    ),
                                ],
                            ),
                        ],
                    ),
                ],
            ))],
        );
        self.wrap_call_argument_bindings(
            HirExpr::Block(vec![refused, HirStmt::Return(Some(HirExpr::Var(value_name.clone())))]),
            &[
                (object_name, HirType::Str, object),
                (key_name, HirType::Str, key),
                (value_name, value_type, value),
            ],
        )
    }

    fn lower_assign(&mut self, assign: &swc_ecma_ast::AssignExpr) -> Result<HirExpr, String> {
        if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
            if let Some(member) = self.inherited_member_cast(member) {
                return self.lower_assign(&swc_ecma_ast::AssignExpr {
                    left: AssignTarget::Simple(SimpleAssignTarget::Member(member)),
                    ..assign.clone()
                });
            }
            // `server.maxRequestsPerSocket = null`: Node's `number | null` server limits, where `null` means no
            // limit, which the native server record's number field spells `0`.
            if assign.op == AssignOp::Assign
                && matches!(assign.right.as_ref(), Expr::Lit(Lit::Null(_)))
                && matches!(&member.prop, MemberProp::Ident(property)
                    if matches!(property.sym.as_ref(), "maxRequestsPerSocket" | "maxHeadersCount"))
                && matches!(self.infer_member_receiver_type(&member.obj), Some(HirType::Object(fields))
                    if fields.iter().any(|(name, _)| name == "__thaw_setNumberOption"))
            {
                let mut unlimited = assign.clone();
                *unlimited.right = Expr::Lit(Lit::Num(swc_ecma_ast::Number { span: assign.span, value: 0.0, raw: None }));
                return self.lower_assign(&unlimited);
            }
            if let Some(declared) = self.index_store_dynamic_member(member) {
                // The value is evaluated once into a temporary; only declared fields it fits take part.
                let mut assign = assign.clone();
                let mut extra = Vec::new();
                let names: Vec<String> = declared.iter().map(|(name, _)| name.clone()).collect();
                let mut mismatched: Vec<String> = Vec::new();
                let mut any_right: Option<Expr> = None;
                if assign.op == AssignOp::Assign {
                    let value = self.lower_expr(&assign.right)?;
                    let value_type = self.infer_expr_type(&value)?;
                    let temp = format!("__thaw_idx_val_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(temp.clone(), value_type.clone());
                    // A field of another type than the value is written through an `any` view of the receiver,
                    // which applies the typed slot's own conversion (as `(obj as any).field = value` does).
                    mismatched = declared
                        .iter()
                        .filter(|(_, ty)| *ty != value_type && !matches!(ty, HirType::Json))
                        .map(|(name, _)| name.clone())
                        .collect();
                    *assign.right = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(temp.clone().into(), member.span));
                    extra.push((temp.clone(), value_type, value));
                    if !mismatched.is_empty() {
                        let any_temp = format!("__thaw_idx_any_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(any_temp.clone(), HirType::Json);
                        let any_value = self.coerce_to_declared(&HirType::Json, HirExpr::Var(temp))?;
                        any_right = Some(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(any_temp.clone().into(), member.span)));
                        extra.push((any_temp, HirType::Json, any_value));
                    }
                }
                return self.index_store_dispatch(member, &names, extra, &|mut rebuilt| {
                    let mut assign = assign.clone();
                    if matches!(&rebuilt.prop, MemberProp::Ident(prop) if mismatched.iter().any(|name| *name == *prop.sym)) {
                        let span = rebuilt.span;
                        // The value is viewed as `any` too, so the slot converts it itself.
                        rebuilt.obj = Box::new(Expr::Paren(swc_ecma_ast::ParenExpr {
                            span,
                            expr: Box::new(Expr::TsAs(swc_ecma_ast::TsAsExpr {
                                span,
                                expr: rebuilt.obj,
                                type_ann: Box::new(swc_ecma_ast::TsType::TsKeywordType(swc_ecma_ast::TsKeywordType {
                                    span,
                                    kind: swc_ecma_ast::TsKeywordTypeKind::TsAnyKeyword,
                                })),
                            })),
                        }));
                        if let Some(any_right) = &any_right {
                            assign.right = Box::new(any_right.clone());
                        }
                    }
                    assign.left = AssignTarget::Simple(SimpleAssignTarget::Member(rebuilt));
                    Expr::Assign(assign)
                });
            }
        }
        // `(x as K).accessor = v` on an `any` value: a dynamic write on the bound value.
        if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
            if let Some((ident, binding)) = self.rebind_any_class_cast_receiver(&member.obj)? {
                let mut rewritten = assign.clone();
                if let AssignTarget::Simple(SimpleAssignTarget::Member(rewritten_member)) = &mut rewritten.left {
                    *rewritten_member.obj = ident;
                }
                let result = self.lower_assign(&rewritten)?;
                return self.wrap_call_argument_bindings(result, &[binding]);
            }
        }
        if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
            if let Some((rebound, binding)) = self.bind_accessor_receiver(member)? {
                let mut rewritten = assign.clone();
                rewritten.left = AssignTarget::Simple(SimpleAssignTarget::Member(rebound));
                let result = self.lower_assign(&rewritten)?;
                return self.wrap_call_argument_bindings(result, &[binding]);
            }
            if let Some(expanded) = self.expand_accessor_compound_assign(member, assign)? {
                return self.lower_expr(&expanded);
            }
        }
        // `Error.stackTraceLimit = n` sets the native limit `stack` generation reads.
        if assign.op == AssignOp::Assign {
            if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
                if matches!(peel_type_wrappers(&member.obj), Expr::Ident(object) if object.sym == *"Error")
                    && member_property_name(&member.prop).as_deref() == Some("stackTraceLimit")
                    && !self.scope.contains_key("Error")
                {
                    let value = self.lower_expr(&assign.right)?;
                    let value = self.coerce_primitive_to_number(value)?;
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_error_set_stack_trace_limit".to_string())),
                        vec![value],
                    ));
                }
            }
        }
        let assigned_function_property = if assign.op == AssignOp::Assign {
            match &assign.left {
                AssignTarget::Simple(SimpleAssignTarget::Member(member)) => {
                    match (
                        self.expression_static_property_path(&member.obj),
                        member_property_name(&member.prop),
                    ) {
                        (Some((object, mut path)), Some(property)) => {
                            path.push(property);
                            Some((
                                object,
                                path,
                                self.expression_function_property_result_discriminants(
                                    &assign.right,
                                ),
                                self.expression_object_function_property_discriminants(
                                    &assign.right,
                                ),
                            ))
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        if self.unbound_this_context {
            if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
                if matches!(peel_type_wrappers(&member.obj), Expr::This(_)) {
                    let property = member_property_name(&member.prop)
                        .ok_or("unbound `this` assignment requires a statically known property")?;
                    if assign.op != AssignOp::Assign {
                        return self.lower_unbound_this_member(&property);
                    }
                    let value = self.lower_expr(&assign.right)?;
                    let value_type = self.infer_expr_type(&value)?;
                    let value_name = format!("__thaw_unbound_assignment_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(value_name.clone(), value_type.clone());
                    let result = HirExpr::ThrowValue(
                        Box::new(HirExpr::Lit(HirLit::Str(format!(
                            "\u{1}TypeError\u{1}Cannot set properties of undefined (setting '{property}')"
                        )))),
                        Box::new(HirExpr::Var(value_name.clone())),
                    );
                    return self
                        .wrap_call_argument_bindings(result, &[(value_name, value_type, value)]);
                }
            }
        }
        if self.class_static_context {
            if let AssignTarget::Simple(SimpleAssignTarget::SuperProp(member)) = &assign.left {
                let (_, _, base_name) = self
                    .super_initializer
                    .clone()
                    .ok_or("`super` property assignment is only valid in a derived class")?;
                let property = super_property_name(&member.prop)?;
                let storage = class_static_field_symbol(&base_name, &property);
                if let Some(expected) = self.scope.get(&storage).cloned() {
                    if self.immutable_bindings.contains(&storage) {
                        return Err(format!(
                            "cannot assign to readonly static member `super.{property}`"
                        ));
                    }
                    let rhs = self.lower_expr(&assign.right)?;
                    let value = if assign.op == AssignOp::Assign {
                        rhs
                    } else if let Some(operator) = compound_op(assign.op) {
                        let current = HirExpr::Var(storage.clone());
                        if assign.op == AssignOp::AddAssign
                            && (expected == HirType::Str
                                || self.infer_expr_type(&rhs)? == HirType::Str)
                        {
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                                vec![
                                    self.coerce_concat_operand_to_string(current)?,
                                    self.coerce_concat_operand_to_string(rhs)?,
                                ],
                            )
                        } else {
                            HirExpr::BinOp(operator, Box::new(current), Box::new(rhs))
                        }
                    } else {
                        return Err(format!(
                            "unsupported super static-field assignment operator {:?}",
                            assign.op
                        ));
                    };
                    let value = self.coerce_to_declared(&expected, value)?;
                    return Ok(HirExpr::Assign(storage, Box::new(value)));
                }
            }
        }
        if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
            let static_class = match peel_type_wrappers(&member.obj) {
                Expr::Ident(receiver) => Some(receiver.sym.to_string()),
                Expr::This(_) if self.class_static_context => self.class_context.clone(),
                _ => None,
            };
            if let (Some(receiver), Some(property)) =
                (static_class, member_property_name(&member.prop))
            {
                let getter = class_getter_symbol(&receiver, &property, true);
                let setter = class_setter_symbol(&receiver, &property, true);
                let has_getter = self.signatures.contains_key(&getter);
                let has_setter = self.signatures.contains_key(&setter);
                if has_getter && !has_setter {
                    return Err(format!(
                        "cannot assign to readonly static member `{}.{}`",
                        receiver, property
                    ));
                }
                if assign.op != AssignOp::Assign && has_setter {
                    let rhs = self.lower_expr(&assign.right)?;
                    let current = HirExpr::Call(Box::new(HirExpr::Var(getter)), Vec::new());
                    let value = if let Some(operator) = compound_op(assign.op) {
                        if assign.op == AssignOp::AddAssign
                            && (self.infer_expr_type(&current)? == HirType::Str
                                || self.infer_expr_type(&rhs)? == HirType::Str)
                        {
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                                vec![
                                    self.coerce_concat_operand_to_string(current)?,
                                    self.coerce_concat_operand_to_string(rhs)?,
                                ],
                            )
                        } else {
                            HirExpr::BinOp(operator, Box::new(current), Box::new(rhs))
                        }
                    } else {
                        return Err(format!(
                            "unsupported inherited static-field assignment operator {:?}",
                            assign.op
                        ));
                    };
                    return self.call_class_static_setter(setter, value);
                }
            }
        }
        if assign.op == AssignOp::Assign {
            if let AssignTarget::Simple(SimpleAssignTarget::SuperProp(member)) = &assign.left {
                let (_, base_type, base_name) = self
                    .super_initializer
                    .clone()
                    .ok_or("`super` property assignment is only valid in a derived class")?;
                let property = super_property_name(&member.prop)?;
                let owner = if self.class_static_context {
                    base_name
                } else {
                    self.class_super_instance_accessor_owner(&base_type, &property)
                        .ok_or_else(|| format!("base class `{base_name}` has no accessor `{property}`"))?
                };
                let symbol = class_setter_symbol(&owner, &property, self.class_static_context);
                let _signature = self.signatures.get(&symbol).cloned()
                    .filter(|signature| self.class_static_context || signature.accessor_owner.as_deref() == Some(owner.as_str()))
                    .ok_or_else(|| format!("base class `{owner}` has no setter `{property}`"))?;
                let rhs = self.lower_expr(&assign.right)?;
                if self.class_static_context {
                    return self.call_class_static_setter(symbol, rhs);
                }
                return self.call_class_instance_setter(
                    &owner, None, symbol, HirExpr::Var(self.resolve_binding("this")), rhs,
                );
            }
            if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
                if let (Expr::Ident(receiver), Some(property)) =
                    (peel_type_wrappers(&member.obj), member_property_name(&member.prop))
                {
                    let static_symbol = class_setter_symbol(receiver.sym.as_ref(), &property, true);
                    if self.signatures.contains_key(&static_symbol) {
                        let rhs = self.lower_expr(&assign.right)?;
                        return self.call_class_static_setter(static_symbol, rhs);
                    }
                    let binding = self.resolve_binding(receiver.sym.as_ref());
                    if let Some(owner) = self.scope.get(&binding)
                        .and_then(|ty| self.class_instance_accessor_owner(ty, &property))
                    {
                        let symbol = class_setter_symbol(&owner, &property, false);
                        if let Some(_signature) = self.signatures.get(&symbol).cloned()
                            .filter(|signature| signature.accessor_owner.as_deref() == Some(owner.as_str()))
                        {
                            let rhs = self.lower_expr(&assign.right)?;
                            return self.call_class_instance_setter(
                                &owner, Some(&property), symbol, HirExpr::Var(binding), rhs,
                            );
                        }
                        return Err(format!("cannot assign to readonly instance accessor `{owner}.{property}`"));
                    }
                }
                if let (Expr::This(_), Some(property)) =
                    (peel_type_wrappers(&member.obj), member_property_name(&member.prop))
                {
                    if self.class_static_context {
                        let class = self
                            .class_context
                            .as_deref()
                            .expect("static setter retains its class context");
                        let symbol = class_setter_symbol(class, &property, true);
                        if let Some(_signature) = self.signatures.get(&symbol).cloned() {
                            let rhs = self.lower_expr(&assign.right)?;
                            return self.call_class_static_setter(symbol, rhs);
                        }
                    }
                    let binding = self.resolve_binding("this");
                    if let Some(owner) = self.scope.get(&binding)
                        .and_then(|ty| self.class_instance_accessor_owner(ty, &property))
                    {
                        let symbol = class_setter_symbol(&owner, &property, false);
                        if let Some(_signature) = self.signatures.get(&symbol).cloned()
                            .filter(|signature| signature.accessor_owner.as_deref() == Some(owner.as_str()))
                        {
                            let rhs = self.lower_expr(&assign.right)?;
                            return self.call_class_instance_setter(
                                &owner, Some(&property), symbol, HirExpr::Var(binding), rhs,
                            );
                        }
                        return Err(format!("cannot assign to readonly instance accessor `{owner}.{property}`"));
                    }
                }
            }
        }
        if let AssignTarget::Pat(pattern) = &assign.left {
            if assign.op != AssignOp::Assign {
                return Err("destructuring only supports simple `=` assignment".into());
            }
            let pattern = match pattern {
                swc_ecma_ast::AssignTargetPat::Array(pattern) => Pat::Array(pattern.clone()),
                swc_ecma_ast::AssignTargetPat::Object(pattern) => Pat::Object(pattern.clone()),
                swc_ecma_ast::AssignTargetPat::Invalid(_) => {
                    return Err("invalid destructuring assignment target".into())
                }
            };
            let propagated_discriminants = self.expression_union_discriminants(&assign.right);
            let propagated_function_property_discriminants =
                self.expression_object_function_property_discriminants(&assign.right);
            let value = self.lower_expr(&assign.right)?;
            let ty = if matches!(pattern, Pat::Array(_)) {
                if let HirExpr::ArrayLit(elements) = &value {
                    HirType::Tuple(
                        elements
                            .iter()
                            .map(|element| self.infer_expr_type(element))
                            .collect::<Result<Vec<_>, _>>()?,
                    )
                } else {
                    self.infer_expr_type(&value)?
                }
            } else {
                self.infer_expr_type(&value)?
            };
            // `[a, b] = "hi"` iterates the string's code points.
            let (value, ty) = if ty == HirType::Str && matches!(pattern, Pat::Array(_)) {
                (
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_string_to_array".to_string())),
                        vec![value],
                    ),
                    HirType::Array(Box::new(HirType::Str)),
                )
            } else {
                (value, ty)
            };
            let destructurable_union = matches!(
                &ty,
                HirType::Union(elements)
                    if (matches!(pattern, Pat::Object(_))
                        && elements.iter().all(|element| matches!(element, HirType::Object(_))))
                        || (matches!(pattern, Pat::Array(_))
                            && elements.iter().all(|element| matches!(element, HirType::Tuple(_) | HirType::Array(_))))
            );
            let destructurable_dictionary = matches!(
                (&pattern, &ty),
                (Pat::Object(_), HirType::Dictionary(_) | HirType::Json | HirType::JsValue)
            );
            if !matches!(ty, HirType::Object(_) | HirType::Tuple(_) | HirType::Array(_))
                && !destructurable_union
                && !destructurable_dictionary
                && ty != HirType::Json
            {
                return Err(format!(
                    "destructuring assignment requires a fixed-shape object, tuple, or destructurable union, got {ty:?}"
                ));
            }
            let temporary = format!("__thaw_destructure_assign_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(temporary.clone(), ty.clone());
            if let Some(discriminants) = propagated_discriminants {
                self.union_discriminants
                    .insert(temporary.clone(), discriminants);
            }
            if let Some(discriminants) = propagated_function_property_discriminants {
                self.object_function_property_discriminants
                    .insert(temporary.clone(), discriminants);
            }
            let mut statements = Vec::new();
            // `[a, b] = anyIterable`: a live iterable or a reified generator is collected first, like `const [a, b] = ..`
            let (source, source_type) = match (&pattern, &ty) {
                (Pat::Array(array_pattern), HirType::Json) => (
                    self.normalize_dynamic_iterable(
                        array_pattern, HirExpr::Var(temporary.clone()), &ty, &mut statements)?,
                    HirType::Json,
                ),
                _ => (HirExpr::Var(temporary.clone()), ty.clone()),
            };
            self.lower_assignment_pattern(
                &pattern,
                source,
                &source_type,
                &mut statements,
            )?;
            statements.push(HirStmt::Return(Some(HirExpr::Var(temporary.clone()))));
            return self.wrap_call_argument_bindings(
                HirExpr::Block(statements),
                &[(temporary, ty, value)],
            );
        }

        if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
            if member_property_name(&member.prop).as_deref() == Some("length") {
                let array = self.lower_expr(&member.obj)?;
                let array = self.project_native_base(array)?;
                let array_type = self.infer_expr_type(&array)?;
                if matches!(&array_type, HirType::Array(_))
                    || matches!(&array_type, HirType::Union(members) if members.iter().all(|member| matches!(member, HirType::Array(_))))
                {
                    if assign.op == AssignOp::NullishAssign {
                        // `.length` is always a plain number, never
                        // null/undefined, so `??=` never assigns --
                        // matching real ECMAScript's short-circuit, this
                        // never evaluates the RHS at all (its side
                        // effects, if any, don't run).
                        return self.lower_array_length_read(array, &array_type);
                    }
                    if matches!(assign.op, AssignOp::AndAssign | AssignOp::OrAssign) {
                        let array_name = format!("__thaw_length_target_{}", self.next_binding);
                        let current_name = format!("__thaw_length_old_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(array_name.clone(), array_type.clone());
                        self.scope.insert(current_name.clone(), HirType::F64);
                        // Lowered only here, inside the branch that needs
                        // it -- matching real ECMAScript, `&&=`/`||=`
                        // evaluate the RHS only when they actually assign.
                        let rhs = self.lower_expr(&assign.right)?;
                        let assigned = self.lower_array_length_write(
                            HirExpr::Var(array_name.clone()),
                            rhs,
                        )?;
                        let current = HirExpr::Var(current_name.clone());
                        let condition = self.truthiness_expr(current.clone(), &HirType::F64)?;
                        let (then_branch, else_branch) = if assign.op == AssignOp::AndAssign {
                            (assigned, current)
                        } else {
                            (current, assigned)
                        };
                        let result = HirExpr::Block(vec![HirStmt::If(
                            condition,
                            vec![HirStmt::Return(Some(then_branch))],
                            vec![HirStmt::Return(Some(else_branch))],
                        )]);
                        let old_length = self.lower_array_length_read(
                            HirExpr::Var(array_name.clone()),
                            &array_type,
                        )?;
                        return self.wrap_call_argument_bindings(result, &[
                            (array_name, array_type, array),
                            (current_name, HirType::F64, old_length),
                        ]);
                    }
                    let rhs = self.lower_expr(&assign.right)?;
                    if assign.op == AssignOp::Assign {
                        return self.lower_array_length_write(array, rhs);
                    }
                    let Some(operator) = compound_op(assign.op) else {
                        return Err(format!("unsupported array length assignment operator {:?}", assign.op));
                    };
                    let array_name = format!("__thaw_length_target_{}", self.next_binding);
                    let current_name = format!("__thaw_length_old_{}", self.next_binding);
                    let rhs_name = format!("__thaw_length_rhs_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(array_name.clone(), array_type.clone());
                    self.scope.insert(current_name.clone(), HirType::F64);
                    let rhs_type = self.infer_expr_type(&rhs)?;
                    self.scope.insert(rhs_name.clone(), rhs_type.clone());
                    let old = HirExpr::Var(current_name.clone());
                    let value = HirExpr::Var(rhs_name.clone());
                    let updated = if assign.op == AssignOp::AddAssign && rhs_type == HirType::Str {
                        HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".into())),
                            vec![self.coerce_concat_operand_to_string(old)?, value],
                        )
                    } else {
                        HirExpr::BinOp(operator,
                            Box::new(self.coerce_primitive_to_number(old)?),
                            Box::new(self.coerce_primitive_to_number(value)?),
                        )
                    };
                    let result = self.lower_array_length_write(HirExpr::Var(array_name.clone()), updated)?;
                    let old_length = self.lower_array_length_read(
                        HirExpr::Var(array_name.clone()),
                        &array_type,
                    )?;
                    return self.wrap_call_argument_bindings(result, &[
                        (array_name, array_type, array),
                        (current_name, HirType::F64, old_length),
                        (rhs_name, rhs_type, rhs),
                    ]);
                }
            }
        }
        if let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left {
            if let MemberProp::Computed(computed) = &member.prop {
                let array = self.lower_expr(&member.obj)?;
                if let HirType::Union(members) = self.infer_expr_type(&array)? {
                    if members.iter().all(|member| matches!(member, HirType::Array(_))) {
                        let index = self.lower_expr(&computed.expr)?;
                        self.expect_type(&HirType::F64, &index, "array index")?;
                        let rhs = self.lower_expr(&assign.right)?;
                        if assign.op == AssignOp::Assign {
                            return self.lower_union_array_index_write(
                                array, &members, index, rhs,
                            );
                        }
                        let Some(operator) = compound_op(assign.op) else {
                            return Err(format!(
                                "unsupported union array index assignment operator {:?}",
                                assign.op
                            ));
                        };
                        let array_name = format!("__thaw_union_assign_array_{}", self.next_binding);
                        let index_name = format!("__thaw_union_assign_index_{}", self.next_binding);
                        let old_name = format!("__thaw_union_assign_old_{}", self.next_binding);
                        let rhs_name = format!("__thaw_union_assign_rhs_{}", self.next_binding);
                        self.next_binding += 1;
                        let union_type = HirType::Union(members.clone());
                        self.scope.insert(array_name.clone(), union_type.clone());
                        self.scope.insert(index_name.clone(), HirType::F64);
                        let current = self.lower_union_array_numeric_read(
                            &array_name,
                            &members,
                            HirExpr::Var(index_name.clone()),
                        )?;
                        let current_type = self.infer_expr_type(&current)?;
                        self.scope.insert(old_name.clone(), current_type.clone());
                        let rhs_type = self.infer_expr_type(&rhs)?;
                        self.scope.insert(rhs_name.clone(), rhs_type.clone());
                        let result_type = if assign.op == AssignOp::AddAssign
                            && members.iter().all(|member| {
                                matches!(member, HirType::Array(element) if element.as_ref() == &HirType::Str)
                            })
                            && rhs_type == HirType::Str
                        {
                            HirType::Str
                        } else {
                            HirType::F64
                        };
                        self.ensure_union_array_write_type(&members, &result_type)?;
                        let old = HirExpr::Var(old_name.clone());
                        let rhs_value = HirExpr::Var(rhs_name.clone());
                        let updated = if assign.op == AssignOp::AddAssign
                            && (current_type == HirType::Str || rhs_type == HirType::Str)
                        {
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_string_concat".into())),
                                vec![
                                    self.coerce_concat_operand_to_string(old)?,
                                    self.coerce_concat_operand_to_string(rhs_value)?,
                                ],
                            )
                        } else {
                            HirExpr::BinOp(
                                operator,
                                Box::new(self.coerce_primitive_to_number(old)?),
                                Box::new(self.coerce_primitive_to_number(rhs_value)?),
                            )
                        };
                        let write = self.lower_union_array_index_write(
                            HirExpr::Var(array_name.clone()),
                            &members,
                            HirExpr::Var(index_name.clone()),
                            updated,
                        )?;
                        return self.wrap_call_argument_bindings(
                            write,
                            &[
                                (array_name, union_type, array),
                                (index_name, HirType::F64, index),
                                (old_name, current_type, current),
                                (rhs_name, rhs_type, rhs),
                            ],
                        );
                    }
                }
            }
        }
        let mut target = self.lower_assign_target(&assign.left)?;
        let mut target_bindings = Vec::new();
        let target_object = match &mut target {
            Target::Prop(object, _, _)
            | Target::Dictionary(object, _, _)
            | Target::JsonIndex(object, _)
            | Target::DynamicProperty(object, _) => Some(object),
            _ => None,
        };
        if let Some(HirExpr::NonArrowThis { payload, .. }) = target_object {
            if matches!(self.infer_expr_type(payload)?, HirType::NonArrowReceiver(_)) {
                let name = format!("__thaw_assignment_receiver_{}", self.next_binding);
                self.next_binding += 1;
                let ty = self.infer_expr_type(payload)?;
                self.scope.insert(name.clone(), ty.clone());
                target_bindings.push((name.clone(), ty, (**payload).clone()));
                **payload = HirExpr::Var(name);
            }
        }
        let deferred_private_write = assign.op == AssignOp::Assign
            && target_object.is_some_and(|object| matches!(object, HirExpr::NonArrowThis { .. }));
        if deferred_private_write {
            let key_target = match &mut target {
                Target::Dictionary(_, key, _) | Target::DynamicProperty(_, key) => Some(key),
                Target::JsonIndex(_, index) => Some(index),
                _ => None,
            };
            if let Some(key) = key_target {
                let key_type = self.infer_expr_type(key)?;
                let key_name = format!("__thaw_assignment_key_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(key_name.clone(), key_type.clone());
                target_bindings.push((key_name.clone(), key_type, (**key).clone()));
                **key = HirExpr::Var(key_name);
            }
        }
        if let Target::Var(name) = &target {
            if self.immutable_bindings.contains(name) {
                return Err(format!("cannot assign to constant `{name}`"));
            }
        }
        let rhs = match (assign.right.as_ref(), &target) {
            (Expr::Fn(_) | Expr::Arrow(_), Target::Var(name)) => {
                let contextual = match self.scope.get(name).cloned() {
                    Some(HirType::Function(params, ret)) => Some((params, ret)),
                    Some(HirType::CallableFunction(mut params, _, rest, ret)) => {
                        if let Some(rest) = rest {
                            params.push(HirType::Array(rest));
                        }
                        Some((params, ret))
                    }
                    _ => None,
                };
                if let Some((params, ret)) = contextual {
                    let span = match assign.right.as_ref() {
                        Expr::Fn(function) => function.function.span,
                        Expr::Arrow(arrow) => arrow.span,
                        _ => unreachable!(),
                    };
                    let preserve_native_return = !is_js_function_value(span)
                        && !is_js_function_value_slot(span)
                        && !is_js_function_value_result_slot(span);
                    let previous = std::mem::replace(
                        &mut self.stored_arrow_initializer,
                        preserve_native_return,
                    );
                    let lowered = match assign.right.as_ref() {
                        Expr::Fn(function) => self
                            .lower_function_expression(function, Some((&params, Some(&ret)))),
                        Expr::Arrow(arrow) => {
                            self.lower_contextual_arrow(arrow, &params, Some(&ret))
                        }
                        _ => unreachable!(),
                    };
                    self.stored_arrow_initializer = previous;
                    lowered?
                } else {
                    self.lower_expr(&assign.right)?
                }
            }
            // `row = []` takes its element type from the declared array type.
            (Expr::Array(literal), Target::Var(name)) if literal.elems.is_empty() => {
                match self.scope.get(name).cloned().filter(|ty| matches!(ty, HirType::Array(_))) {
                    Some(expected) => HirExpr::TypedClosure(expected, Box::new(HirExpr::ArrayLit(Vec::new()))),
                    None => self.lower_expr(&assign.right)?,
                }
            }
            _ => self.lower_expr(&assign.right)?,
        };
        let rhs_type = self.infer_expr_type(&rhs)?;
        if let Target::ErrorProp(object, key) = &target {
            if assign.op != AssignOp::Assign {
                let result = self.lower_dynamic_compound_assign(assign, object.clone(), key.as_ref().clone(), HirType::Str)?;
                return self.wrap_call_argument_bindings(result, &target_bindings);
            }
            let result = self.lower_error_prop_assign(object.clone(), key.as_ref().clone(), rhs, rhs_type)?;
            return self.wrap_call_argument_bindings(result, &target_bindings);
        }
        if let Target::DynamicProperty(object, key) = &target {
            if assign.op != AssignOp::Assign {
                let result = self.lower_dynamic_compound_assign(assign, object.clone(), key.as_ref().clone(), HirType::JsValue)?;
                return self.wrap_call_argument_bindings(result, &target_bindings);
            }
            let object_name = format!("__thaw_dynamic_assign_object_{}", self.next_binding);
            self.next_binding += 1;
            let key_name = format!("__thaw_dynamic_assign_key_{}", self.next_binding);
            self.next_binding += 1;
            let value_name = format!("__thaw_dynamic_assign_value_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(object_name.clone(), HirType::JsValue);
            let key_type = self.infer_expr_type(key)?;
            // `u[i] = x`: the target stringified a numeric `i`; keep `i` in its own binding for the typed-array store.
            let numeric_index = match key.as_ref() {
                HirExpr::Call(callee, operands)
                    if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_number_to_string")
                        && operands.len() == 1
                        && self.infer_expr_type(&operands[0])? == HirType::F64 =>
                {
                    let index_name = format!("__thaw_dynamic_assign_index_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(index_name.clone(), HirType::F64);
                    Some((index_name, operands[0].clone()))
                }
                _ => None,
            };
            self.scope.insert(key_name.clone(), key_type.clone());
            self.scope.insert(value_name.clone(), rhs_type.clone());
            let encoded = self.coerce_to_declared(
                &HirType::Json,
                HirExpr::Var(value_name.clone()),
            )?;
            let private_jsvalue = matches!(
                object,
                HirExpr::NonArrowThis { declared: HirType::JsValue, .. }
            );
            let mut statements = Vec::new();
            if private_jsvalue {
                statements.push(HirStmt::Let(
                    object_name.clone(),
                    HirType::JsValue,
                    object.clone().with_non_arrow_this_access(NonArrowThisAccess::TypedValue),
                ));
            }
            let generic_write = HirStmt::Expr(HirExpr::Call(
                Box::new(HirExpr::Var("setDynamicPropertyJson".into())),
                vec![
                    HirExpr::Var(object_name.clone()),
                    HirExpr::Var(key_name.clone()),
                    encoded,
                ],
            ));
            // `u[i] = x` with numeric `i` and `x`: a typed array stores the number in place (one host call, no
            // graph wire); anything else (or an out-of-range index) takes the generic write.
            if let Some((index_name, _)) = numeric_index.as_ref().filter(|_| rhs_type == HirType::F64 && !private_jsvalue) {
                let stored = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_js_typed_element_set_number".into())),
                    vec![
                        HirExpr::Var(object_name.clone()),
                        HirExpr::Var(index_name.clone()),
                        HirExpr::Var(value_name.clone()),
                    ],
                );
                let not_stored = HirExpr::BinOp(BinOp::EqEqEq, Box::new(stored), Box::new(HirExpr::Lit(HirLit::F64(0.0))));
                statements.push(HirStmt::If(not_stored, vec![generic_write], Vec::new()));
            } else {
                statements.push(generic_write);
            }
            statements.push(HirStmt::Return(Some(HirExpr::Var(value_name.clone()))));
            let result = HirExpr::Block(statements);
            let result = if private_jsvalue {
                self.guard_private_json_receiver_access(
                    object.clone(),
                    HirExpr::Var(key_name.clone()),
                    result,
                    true,
                )?
            } else {
                result
            };
            let mut dynamic_bindings = target_bindings;
            if deferred_private_write {
                dynamic_bindings.extend([
                    (key_name, key_type, key.as_ref().clone()),
                    (value_name, rhs_type, rhs),
                ]);
                if !private_jsvalue {
                    dynamic_bindings.push((object_name, HirType::JsValue, object.clone()));
                }
            } else {
                dynamic_bindings.push((object_name, HirType::JsValue, object.clone()));
                match numeric_index.filter(|_| rhs_type == HirType::F64 && !private_jsvalue) {
                    Some((index_name, index)) => {
                        let key_text = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                            vec![HirExpr::Var(index_name.clone())],
                        );
                        dynamic_bindings.push((index_name, HirType::F64, index));
                        dynamic_bindings.push((key_name, key_type, key_text));
                    }
                    None => dynamic_bindings.push((key_name, key_type, key.as_ref().clone())),
                }
                dynamic_bindings.push((value_name, rhs_type, rhs));
            }
            return self.wrap_call_argument_bindings(result, &dynamic_bindings);
        }
        let assigned_variable = match &target {
            Target::Var(name) => Some(name.clone()),
            _ => None,
        };
        let assigned_union_path = match &assign.left {
            AssignTarget::Simple(SimpleAssignTarget::Member(member)) => {
                let expression = Expr::Member(member.clone());
                self.union_subject_path(&expression).map(|path| {
                    (path, self.union_subject_type(&expression))
                })
            }
            _ => None,
        };
        let assigned_method_value = (assign.op == AssignOp::Assign)
            .then(|| {
                self.native_instance_method_value(&assign.right)
                    .or_else(|| {
                        let Expr::Ident(identifier) = assign.right.as_ref() else {
                            return None;
                        };
                        self.native_method_values
                            .get(&self.resolve_binding(identifier.sym.as_ref()))
                            .cloned()
                    })
            })
            .flatten();
        let assigned_function_metadata =
            (assign.op == AssignOp::Assign && assigned_variable.is_some()).then(|| {
                (
                    self.expression_function_discriminants(&assign.right),
                    self.expression_function_array_discriminants(&assign.right),
                    self.expression_function_nested_array_discriminants(&assign.right),
                    self.expression_function_object_array_property_discriminants(&assign.right),
                    self.expression_function_object_function_property_discriminants(&assign.right),
                )
            });
        let mut bindings = target_bindings;
        if let Some(name) = assigned_variable.as_ref() {
            self.record_binding_write(name);
        }

        if assign.op != AssignOp::Assign {
            target = match target {
                Target::Var(name) => Target::Var(name),
                Target::Index(array, index) => {
                    let array_name = format!("__thaw_assign_array_{}", self.next_binding);
                    self.next_binding += 1;
                    let array_type = self.infer_expr_type(&array)?;
                    let array_type = self.keep_bytes_type(&array, array_type)?;
                    self.scope.insert(array_name.clone(), array_type.clone());
                    bindings.push((array_name.clone(), array_type, array));

                    let index_name = format!("__thaw_assign_index_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(index_name.clone(), HirType::F64);
                    bindings.push((index_name.clone(), HirType::F64, *index));
                    Target::Index(HirExpr::Var(array_name), Box::new(HirExpr::Var(index_name)))
                }
                Target::Prop(object, object_type, field) => {
                    let object_name = format!("__thaw_assign_object_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(object_name.clone(), object_type.clone());
                    let object = object.with_non_arrow_this_access(NonArrowThisAccess::Read(field.clone()));
                    bindings.push((object_name.clone(), object_type.clone(), object));
                    Target::Prop(HirExpr::Var(object_name), object_type, field)
                }
                Target::Dictionary(object, key, element) => {
                    let object = if matches!(object, HirExpr::NonArrowThis { .. }) {
                        object
                    } else {
                        let object_name = format!("__thaw_assign_dictionary_{}", self.next_binding);
                        self.next_binding += 1;
                        let object_type = HirType::Dictionary(Box::new(element.clone()));
                        self.scope.insert(object_name.clone(), object_type.clone());
                        bindings.push((object_name.clone(), object_type, object));
                        HirExpr::Var(object_name)
                    };

                    let key_name = format!("__thaw_assign_key_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(key_name.clone(), HirType::Str);
                    bindings.push((key_name.clone(), HirType::Str, *key));
                    Target::Dictionary(
                        object,
                        Box::new(HirExpr::Var(key_name)),
                        element,
                    )
                }
                Target::JsonIndex(object, index) => {
                    let object = if matches!(object, HirExpr::NonArrowThis { .. }) {
                        object
                    } else {
                        let object_name = format!("__thaw_assign_json_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(object_name.clone(), HirType::Json);
                        bindings.push((object_name.clone(), HirType::Json, object));
                        HirExpr::Var(object_name)
                    };

                    let index_name = format!("__thaw_assign_index_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(index_name.clone(), HirType::F64);
                    bindings.push((index_name.clone(), HirType::F64, *index));
                    Target::JsonIndex(
                        object,
                        Box::new(HirExpr::Var(index_name)),
                    )
                }
                Target::DynamicProperty(_, _) | Target::ErrorProp(..) => unreachable!(),
            };
        }

        if matches!(assign.op, AssignOp::NullishAssign | AssignOp::AndAssign | AssignOp::OrAssign)
            && matches!(&target, Target::Prop(_, HirType::Object(fields), field)
                if fields.iter().any(|(name, _)| name == &format!("__thaw_setter_{field}")))
        {
            let current = self.lower_assignment_target_read(&target)?;
            let current_type = self.infer_expr_type(&current)?;
            if matches!(current_type, HirType::Undefined | HirType::Null) {
                let current_name = format!("__thaw_setter_absent_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(current_name.clone(), current_type.clone());
                bindings.push((current_name.clone(), current_type, current));
                let result = if assign.op == AssignOp::AndAssign {
                    HirExpr::Var(current_name)
                } else {
                    self.lower_assignment_target_write(target, rhs)?
                };
                return self.wrap_call_argument_bindings(result, &bindings);
            }
        }

        if assign.op == AssignOp::NullishAssign {
            let current = self.lower_assignment_target_read(&target)?;
            let current_type = self.infer_expr_type(&current)?;
            // `x ??= y` where `x` is a dynamic (`any`-typed) target --
            // unlike `Optional`/`Nullable`/`Nullish` below, whose absent
            // state is a compile-time-known tag, a `Json` value's
            // nullish-ness is only knowable at runtime
            // (`__thaw_json_is_nullish`, the same check `??`'s own
            // lowering uses). Previously fell straight through to this
            // match's `_` arm, silently never assigning even when `x`
            // was really `null`/`undefined` (real trigger: `let m: any =
            // null; m ??= "default";` leaving `m` as `null`).
            //
            // Scoped to a plain `Json`-typed target (a variable or
            // `.field`) -- an `any[]` array element read as an
            // assignment target comes back `Optional<Json>` instead (the
            // conservative-sparse-array tagging every array read target
            // gets), a different, untagged-here combination; still
            // silently no-ops for `arr[i] ??= y`.
            if current_type == HirType::Json {
                let rhs = self.coerce_to_declared(&HirType::Json, rhs)?;
                let current_name = format!("__thaw_nullish_assign_current_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(current_name.clone(), HirType::Json);
                let rhs_name = format!("__thaw_nullish_assign_rhs_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(rhs_name.clone(), HirType::Json);
                // A `T | undefined` field whose `T` is dynamic reads as plain Json, but its slot
                // is still tagged: the store must wrap the value.
                let slot = match &target {
                    Target::Prop(_, HirType::Object(fields), field) => {
                        fields.iter().find(|(name, _)| name == field).map(|(_, ty)| ty.clone())
                    }
                    _ => None,
                };
                let stored = match slot {
                    Some(slot @ (HirType::Optional(_) | HirType::Nullable(_) | HirType::Nullish(_))) => {
                        self.coerce_to_declared(&slot, HirExpr::Var(rhs_name.clone()))?
                    }
                    _ => HirExpr::Var(rhs_name.clone()),
                };
                let assigned = HirExpr::Block(vec![
                    HirStmt::Expr(self.lower_assignment_target_write(target, stored)?),
                    HirStmt::Return(Some(HirExpr::Var(rhs_name.clone()))),
                ]);
                let assigned = self
                    .wrap_call_argument_bindings(assigned, &[(rhs_name, HirType::Json, rhs)])?;
                let current_value = HirExpr::Var(current_name.clone());
                let is_nullish = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_is_nullish".to_string())),
                    vec![current_value.clone()],
                );
                let result = HirExpr::Block(vec![HirStmt::If(
                    is_nullish,
                    vec![HirStmt::Return(Some(assigned))],
                    vec![HirStmt::Return(Some(current_value))],
                )]);
                bindings.push((current_name, HirType::Json, current));
                return self.wrap_call_argument_bindings(result, &bindings);
            }
            let (payload, absence_kind) = match current_type.clone() {
                HirType::Optional(payload) => (payload, 0),
                HirType::Nullable(payload) => (payload, 1),
                HirType::Nullish(payload) => (payload, 2),
                _ => return self.wrap_call_argument_bindings(current, &bindings),
            };
            if let Target::Index(array, index) = &target {
                if self.infer_expr_type(array)? == HirType::Array(payload.clone()) {
                    let indexed_rhs = self.lower_array_index_operand(rhs.clone())?;
                    if self.infer_expr_type(&indexed_rhs)? == current_type {
                        let current_name = format!("__thaw_nullish_assign_current_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(current_name.clone(), current_type.clone());
                        let value = HirExpr::Var(current_name.clone());
                        let assigned = self.lower_optional_index_assignment(
                            array.clone(), index.as_ref().clone(), indexed_rhs, payload.as_ref().clone(),
                        )?;
                        // A present (non-hole) `any[]` slot can itself
                        // hold a JS-nullish value (`null`/`undefined`
                        // written explicitly, not a never-set hole) --
                        // `OptionalIsNone` only sees the hole/presence
                        // bit, so `arr[i] ??= y` previously no-op'd for
                        // `arr[i] === null`. Check the loaded Json value
                        // itself too when present, same runtime check
                        // `??`'s own Json branch uses.
                        let else_branch = if payload.as_ref() == &HirType::Json {
                            let inner_nullish = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_json_is_nullish".to_string())),
                                vec![HirExpr::OptionalValue(
                                    Box::new(value.clone()),
                                    payload.as_ref().clone(),
                                )],
                            );
                            vec![HirStmt::If(
                                inner_nullish,
                                vec![HirStmt::Return(Some(assigned.clone()))],
                                vec![HirStmt::Return(Some(value.clone()))],
                            )]
                        } else {
                            vec![HirStmt::Return(Some(value.clone()))]
                        };
                        let result = HirExpr::Block(vec![HirStmt::If(
                            HirExpr::OptionalIsNone(Box::new(value), payload.as_ref().clone()),
                            vec![HirStmt::Return(Some(assigned))],
                            else_branch,
                        )]);
                        bindings.push((current_name, current_type, current));
                        return self.wrap_call_argument_bindings(result, &bindings);
                    }
                }
            }
            let rhs = self.coerce_to_declared(payload.as_ref(), rhs)?;
            let current_name = format!("__thaw_nullish_assign_current_{}", self.next_binding);
            self.next_binding += 1;
            self.scope
                .insert(current_name.clone(), current_type.clone());
            let rhs_name = format!("__thaw_nullish_assign_rhs_{}", self.next_binding);
            self.next_binding += 1;
            self.scope
                .insert(rhs_name.clone(), payload.as_ref().clone());

            let direct_index = if let Target::Index(array, _) = &target {
                self.infer_expr_type(array)? == HirType::Array(payload.clone())
            } else {
                false
            };
            let stored = if direct_index {
                HirExpr::Var(rhs_name.clone())
            } else { match absence_kind {
                0 => HirExpr::OptionalSome(
                    Box::new(HirExpr::Var(rhs_name.clone())),
                    payload.as_ref().clone(),
                ),
                1 => HirExpr::NullableSome(
                    Box::new(HirExpr::Var(rhs_name.clone())),
                    payload.as_ref().clone(),
                ),
                2 => HirExpr::NullishSome(
                    Box::new(HirExpr::Var(rhs_name.clone())),
                    payload.as_ref().clone(),
                ),
                _ => unreachable!(),
            }};
            let assigned = HirExpr::Block(vec![
                HirStmt::Expr(self.lower_assignment_target_write(target, stored)?),
                HirStmt::Return(Some(HirExpr::Var(rhs_name.clone()))),
            ]);
            let assigned = self.wrap_call_argument_bindings(
                assigned,
                &[(rhs_name, payload.as_ref().clone(), rhs)],
            )?;
            let current_value = HirExpr::Var(current_name.clone());
            let is_none = match absence_kind {
                0 => HirExpr::OptionalIsNone(
                    Box::new(current_value.clone()),
                    payload.as_ref().clone(),
                ),
                1 => HirExpr::NullableIsNone(
                    Box::new(current_value.clone()),
                    payload.as_ref().clone(),
                ),
                2 => HirExpr::NullishIsNone(
                    Box::new(current_value.clone()),
                    payload.as_ref().clone(),
                ),
                _ => unreachable!(),
            };
            let present = match absence_kind {
                0 => HirExpr::OptionalValue(Box::new(current_value), payload.as_ref().clone()),
                1 => HirExpr::NullableValue(Box::new(current_value), payload.as_ref().clone()),
                2 => HirExpr::NullishValue(Box::new(current_value), payload.as_ref().clone()),
                _ => unreachable!(),
            };
            // Same "a present slot can itself hold a nullish Json value"
            // gap as the `TypedIndex`-rhs special case above, reached
            // here for the far more common shape (`arr[i] ??= <plain
            // value>` -- `lower_array_index_operand` only transforms an
            // rhs that's itself an array read, so any other rhs, e.g. a
            // literal, falls through to this general path instead).
            let else_branch = if payload.as_ref() == &HirType::Json {
                let inner_nullish = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_is_nullish".to_string())),
                    vec![present.clone()],
                );
                vec![HirStmt::If(
                    inner_nullish,
                    vec![HirStmt::Return(Some(assigned.clone()))],
                    vec![HirStmt::Return(Some(present))],
                )]
            } else {
                vec![HirStmt::Return(Some(present))]
            };
            let result = HirExpr::Block(vec![HirStmt::If(
                is_none,
                vec![HirStmt::Return(Some(assigned))],
                else_branch,
            )]);
            bindings.push((current_name, current_type, current));
            if let Some(name) = assigned_variable {
                if absence_kind == 1 {
                    self.nullable_narrowings
                        .insert(name, payload.as_ref().clone());
                } else if absence_kind == 0 {
                    self.narrowings.insert(name, payload.as_ref().clone());
                } else if absence_kind == 2 {
                    self.nullish_narrowings
                        .insert(name, payload.as_ref().clone());
                }
            }
            return self.wrap_call_argument_bindings(result, &bindings);
        }

        if matches!(assign.op, AssignOp::AndAssign | AssignOp::OrAssign) {
            let current = self.lower_assignment_target_read(&target)?;
            let current_type = self.infer_expr_type(&current)?;
            let rhs = if matches!(target, Target::Index(_, _)) {
                self.lower_array_index_operand(rhs)?
            } else {
                rhs
            };
            let rhs = self.coerce_assigned_value(&current_type, rhs)?;
            let rhs = self.coerce_to_declared(&current_type, rhs)?;
            let current_name = format!("__thaw_logical_assign_current_{}", self.next_binding);
            self.next_binding += 1;
            self.scope
                .insert(current_name.clone(), current_type.clone());
            let rhs_name = format!("__thaw_logical_assign_rhs_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(rhs_name.clone(), current_type.clone());
            let assigned = if let Target::Index(array, index) = &target {
                let array_type = self.infer_expr_type(array)?;
                if let HirType::Array(element) = array_type {
                    if current_type == HirType::Optional(element.clone()) {
                        self.lower_optional_index_assignment(
                            array.clone(), index.as_ref().clone(),
                            HirExpr::Var(rhs_name.clone()), element.as_ref().clone(),
                        )?
                    } else {
                        HirExpr::Block(vec![
                            HirStmt::Expr(self.lower_assignment_target_write(target, HirExpr::Var(rhs_name.clone()))?),
                            HirStmt::Return(Some(HirExpr::Var(rhs_name.clone()))),
                        ])
                    }
                } else {
                    return Err("index assignment target is not an array".into());
                }
            } else {
                HirExpr::Block(vec![
                    HirStmt::Expr(self.lower_assignment_target_write(target, HirExpr::Var(rhs_name.clone()))?),
                    HirStmt::Return(Some(HirExpr::Var(rhs_name.clone()))),
                ])
            };
            let assigned = self.wrap_call_argument_bindings(
                assigned,
                &[(rhs_name, current_type.clone(), rhs)],
            )?;
            let present = HirExpr::Var(current_name.clone());
            let condition = self.truthiness_expr(present.clone(), &current_type)?;
            let (then_branch, else_branch) = if assign.op == AssignOp::AndAssign {
                (assigned, present)
            } else {
                (present, assigned)
            };
            let result = HirExpr::Block(vec![HirStmt::If(
                condition,
                vec![HirStmt::Return(Some(then_branch))],
                vec![HirStmt::Return(Some(else_branch))],
            )]);
            bindings.push((current_name, current_type, current));
            return self.wrap_call_argument_bindings(result, &bindings);
        }

        let value = if assign.op == AssignOp::Assign {
            rhs
        } else if let Some(op) = compound_op(assign.op) {
            let current = self.lower_assignment_target_read(&target)?;
            let current_type = self.infer_expr_type(&current)?;
            let rhs = if matches!(target, Target::Index(_, _)) {
                self.lower_array_index_operand(rhs)?
            } else {
                rhs
            };
            if assign.op == AssignOp::AddAssign
                && current_type == HirType::F64
                && matches!(self.infer_expr_type(&rhs)?, HirType::Json | HirType::JsValue)
            {
                self.lower_add_into_number(current, rhs)?
            } else if assign.op == AssignOp::AddAssign
                && self.infer_expr_type(&rhs)? == HirType::JsValue
                && (current_type == HirType::Json
                    || current_type == HirType::Optional(Box::new(HirType::Json)))
            {
                self.lower_add_with_live_json(current, rhs)?
            } else if assign.op == AssignOp::AddAssign
                && self.infer_expr_type(&rhs)? != HirType::JsValue
                && (current_type == HirType::Json
                    || current_type == HirType::Optional(Box::new(HirType::Json))
                    || self.infer_expr_type(&rhs)? == HirType::Json)
            {
                // the same lowering as binary `+`: an object operand needs the live `+`
                let string = [&current_type, &self.infer_expr_type(&rhs)?]
                    .iter()
                    .any(|ty| matches!(ty, HirType::Str | HirType::StrLiteral(_)));
                self.lower_add_json_guarded(current, rhs, string)?
            } else if assign.op == AssignOp::AddAssign
                && (current_type == HirType::Str
                    || current_type == HirType::Optional(Box::new(HirType::Str))
                    || self.infer_expr_type(&rhs)? == HirType::Str)
            {
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                    vec![
                        self.coerce_concat_operand_to_string(current)?,
                        self.coerce_concat_operand_to_string(rhs)?,
                    ],
                )
            } else {
                // Coerces *both* operands unconditionally, the same way
                // the ordinary (non-compound) arithmetic `BinOp` lowering
                // already does (`coerce_primitive_to_number` is a no-op
                // for an already-`F64` value) -- the previous version
                // only coerced `rhs` when `current` (the property being
                // read back) was already known to be `F64`, so a
                // `Json`-typed field (any `any`/`Json`-typed value,
                // ubiquitous in real code: `const draft: any = {...};
                // draft.count += 1`) hit "arithmetic requires F64
                // operands, got Json and F64" instead, since `current`
                // itself was the one needing conversion, not `rhs`.
                HirExpr::BinOp(
                    op,
                    Box::new(self.coerce_primitive_to_number(current)?),
                    Box::new(self.coerce_primitive_to_number(rhs)?),
                )
            }
        } else {
            return Err(format!(
                "unsupported compound assignment operator {:?}",
                assign.op
            ));
        };

        // A compound assignment to a live host value (`let q = zlib.constants.X; q += 1`) computes a native number
        // or string; it is stored back as a Json value, which converts to the variable's `JsValue`.
        let value = if assign.op != AssignOp::Assign
            && matches!(&target, Target::Var(name) if self.scope.get(name) == Some(&HirType::JsValue))
            && self.infer_expr_type(&value)? != HirType::JsValue
        {
            self.retain_native_as_js_value(value)?
        } else {
            value
        };

        if assign.op == AssignOp::Assign {
            if let Target::Index(array, index) = &target {
                self.expect_type(&HirType::F64, index, "array index")?;
                if let HirType::Array(element) = self.infer_expr_type(array)? {
                    let value = self.lower_array_index_operand(value.clone())?;
                    // An `undefined` rvalue stores a present-undefined slot: the same state a
                    // sparse read stored with `a[i] = b[j]` leaves, so it takes the same path.
                    let value = if self.infer_expr_type(&value)? == HirType::Undefined
                        && matches!(element.as_ref(), HirType::F64 | HirType::Str)
                    {
                        HirExpr::EvalThen(
                            Box::new(value),
                            Box::new(HirExpr::OptionalNone(element.as_ref().clone())),
                        )
                    } else {
                        value
                    };
                    if self.infer_expr_type(&value)? == HirType::Optional(element.clone()) {
                        return self.lower_optional_index_assignment(
                            array.clone(), index.as_ref().clone(), value, element.as_ref().clone(),
                        );
                    }
                }
            }
        }

        if let Target::Prop(_, HirType::Object(fields), field) = &target {
            if fields.iter().any(|(name, _)| name == &format!("__thaw_setter_{field}")) {
                let result = self.lower_assignment_target_write(target, value)?;
                return self.wrap_call_argument_bindings(result, &bindings);
            }
        }

        // Reorder/typecheck an object literal against the target's
        // declared shape, same as a `let`/call-argument assignment --
        // needed now that a field can itself be an object (`p.corner =
        // { y: 2, x: 1 }`), not just a plain variable.
        let slot = match &target {
            Target::Var(name) => self.scope.get(name).cloned(),
            Target::Prop(_, HirType::Object(fields), field) => fields
                .iter()
                .find(|(n, _)| n == field)
                .map(|(_, ty)| ty.clone()),
            Target::Index(array, _) => match self.infer_expr_type(array)? {
                HirType::Array(element) => Some(*element),
                _ => None,
            },
            Target::Dictionary(_, _, element) => Some(element.clone()),
            _ => None,
        };
        let value = match slot {
            Some(slot) => self.coerce_assigned_value(&slot, value)?,
            None => value,
        };

        let value = match &target {
            Target::Var(name) => match self.scope.get(name).cloned() {
                Some(ty) if assign.op == AssignOp::Assign
                    && self.is_primitive_array_index(&assign.right, &ty) => {
                    self.coerce_primitive_array_argument(value, &ty)?
                }
                Some(ty) => self.coerce_to_declared_aliasing(&ty, value)?,
                None => value,
            },
            Target::Prop(_, HirType::Object(fields), field) => {
                match fields.iter().find(|(n, _)| n == field) {
                    Some((_, ty)) if assign.op == AssignOp::Assign
                        && self.is_primitive_array_index(&assign.right, ty) => {
                        self.coerce_primitive_array_argument(value, ty)?
                    }
                    Some((_, ty)) => self.coerce_to_declared_aliasing(ty, value)?,
                    None => value,
                }
            }
            Target::Index(array, index) => {
                self.expect_type(&HirType::F64, index, "array index")?;
                let HirType::Array(element) = self.infer_expr_type(array)? else {
                    return Err("index assignment target is not an array".into());
                };
                self.coerce_to_declared(&element, value)?
            }
            Target::Dictionary(_, _, element) => self.coerce_to_declared(element, value)?,
            Target::JsonIndex(_, index) => {
                self.expect_type(&HirType::F64, index, "JSON array index")?;
                self.coerce_to_declared_aliasing(&HirType::Json, value)?
            }
            Target::DynamicProperty(_, _) | Target::ErrorProp(..) => unreachable!(),
            Target::Prop(_, other, field) => {
                return Err(format!(
                    "cannot assign to field `{field}` on value of type {other:?}"
                ));
            }
        };

        let value = if deferred_private_write {
            let value_type = self.infer_expr_type(&value)?;
            let value_name = format!("__thaw_assignment_value_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(value_name.clone(), value_type.clone());
            bindings.push((value_name.clone(), value_type, value));
            HirExpr::Var(value_name)
        } else {
            value
        };

        let target = if assign.op != AssignOp::Assign {
            match target {
                Target::Dictionary(object, key, element) => Target::Dictionary(
                    if matches!(object, HirExpr::NonArrowThis { .. }) {
                        object.with_non_arrow_this_access(NonArrowThisAccess::Value)
                    } else {
                        object
                    },
                    key,
                    element,
                ),
                Target::JsonIndex(object, index) => Target::JsonIndex(
                    if matches!(object, HirExpr::NonArrowThis { .. }) {
                        object.with_non_arrow_this_access(NonArrowThisAccess::Value)
                    } else {
                        object
                    },
                    index,
                ),
                other => other,
            }
        } else {
            target
        };
        let assigned_union_member = assigned_union_path.as_ref().and_then(
            |(_, target_type)| match (target_type.as_ref(), &value) {
                (
                    Some(HirType::Union(elements)),
                    HirExpr::UnionInject(_, index, injected),
                ) if elements == injected => Some(*index),
                _ => None,
            },
        );
        let result = self.lower_assignment_target_write_with_guard(target, value, assign.op == AssignOp::Assign)?;
        if let Some((path, target_type)) = &assigned_union_path {
            self.update_union_narrowings_for_write(
                path,
                target_type.as_ref(),
                assigned_union_member,
            );
        }
        if let Some(name) = assigned_variable.as_ref() {
            let nested_prefix = format!("{name}.");
            self.union_narrowings
                .retain(|path, _| !path.starts_with(&nested_prefix));
        }
        if let Some((object, path, value, nested)) = assigned_function_property {
            let metadata = self
                .object_function_property_discriminants
                .entry(object.clone())
                .or_default();
            metadata.retain(|existing, _| !existing.starts_with(&path));
            if let Some(value) = value {
                metadata.insert(path.clone(), value);
            }
            if let Some(nested) = nested {
                metadata.extend(nested.into_iter().map(|(suffix, discriminants)| {
                    let mut nested_path = path.clone();
                    nested_path.extend(suffix);
                    (nested_path, discriminants)
                }));
            }
            if metadata.is_empty() {
                self.object_function_property_discriminants.remove(&object);
            }
        }
        if assign.op == AssignOp::Assign {
            if let Some(name) = assigned_variable.as_ref() {
                if let Some(method) = assigned_method_value {
                    self.native_method_values.insert(name.clone(), method);
                } else {
                    self.native_method_values.remove(name);
                }
                let (value, array, nested_array, object, functions) =
                    assigned_function_metadata.expect("simple assignment metadata was collected");
                replace_metadata(&mut self.function_value_discriminants, name, value);
                replace_metadata(&mut self.function_value_array_discriminants, name, array);
                replace_metadata(
                    &mut self.function_value_nested_array_discriminants,
                    name,
                    nested_array,
                );
                replace_metadata(
                    &mut self.function_value_object_array_property_discriminants,
                    name,
                    object,
                );
                replace_metadata(
                    &mut self.function_value_object_function_property_discriminants,
                    name,
                    functions,
                );
            }
        }
        if let Some(name) = assigned_variable.as_ref() {
            self.invalidate_destructured_union_correlation(name);
        }
        if let Some(name) = assigned_variable {
            if let Some(HirType::Optional(payload)) = self.scope.get(&name) {
                if rhs_type == **payload || assign.op != AssignOp::Assign {
                    self.narrowings.insert(name, payload.as_ref().clone());
                } else {
                    self.narrowings.remove(&name);
                }
            } else if let Some(HirType::Nullable(payload)) = self.scope.get(&name) {
                if rhs_type == **payload || assign.op != AssignOp::Assign {
                    self.nullable_narrowings
                        .insert(name, payload.as_ref().clone());
                } else {
                    self.nullable_narrowings.remove(&name);
                }
            } else if let Some(HirType::Nullish(payload)) = self.scope.get(&name) {
                if rhs_type == **payload || assign.op != AssignOp::Assign {
                    self.nullish_narrowings
                        .insert(name, payload.as_ref().clone());
                } else {
                    self.nullish_narrowings.remove(&name);
                }
            } else if let Some(HirType::Union(elements)) = self.scope.get(&name) {
                if let Some(index) = elements.iter().position(|member| member == &rhs_type) {
                    self.union_narrowings
                        .insert(name, (vec![index], elements.clone()));
                } else {
                    self.union_narrowings.remove(&name);
                }
            }
        }
        self.wrap_call_argument_bindings(result, &bindings)
    }

    fn lower_assignment_pattern(
        &mut self,
        pattern: &Pat,
        value: HirExpr,
        ty: &HirType,
        statements: &mut Vec<HirStmt>,
    ) -> Result<(), String> {
        if let (Pat::Array(_), Some(base)) = (pattern, native_base_type(ty).cloned()) {
            let projected = HirExpr::PropAccess(
                Box::new(value),
                ty.clone(),
                NATIVE_BASE_FIELD.to_string(),
            );
            return self.lower_assignment_pattern(pattern, projected, &base, statements);
        }
        let value = if matches!(pattern, Pat::Object(_) | Pat::Array(_)) {
            self.bind_destructure_source_once(
                value, ty, if let Pat::Object(object) = pattern { Some(object) } else { None }, statements)
        } else {
            value
        };
        if matches!(pattern, Pat::Object(_) | Pat::Array(_)) {
            if let HirType::Optional(payload) = ty {
                statements.push(HirStmt::If(
                    HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                    vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                        "Cannot destructure undefined".into(),
                    )))],
                    Vec::new(),
                ));
                return self.lower_assignment_pattern(
                    pattern,
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                    statements,
                );
            }
        }
        match pattern {
            Pat::Ident(binding) => {
                let function = self.hir_function_property_discriminants(&value);
                let name = self.resolve_binding(binding.id.sym.as_ref());
                if self.immutable_bindings.contains(&name) {
                    return Err(format!("cannot assign to constant `{name}`"));
                }
                let expected = self
                    .scope
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| format!("assignment to unknown binding `{name}`"))?;
                // A plain `number[]`/`string[]` (no `noUncheckedIndexedAccess`)
                // types each element read as `F64`/`Str`, not `Optional<F64>`/
                // `Optional<Str>`, matching real tsc's own lax default array
                // indexing -- but `[a, b] = arr` (array-destructuring
                // *assignment*, not a fresh `const`/`let` declaration) reads
                // each position via the array-destructuring `Pat::Array` arm
                // below, whose own `array_read_type` deliberately wraps every
                // primitive element in `Optional` (an under-length array at
                // *runtime* legitimately yields `undefined` there, matching
                // real JS). `a`/`b`'s own *already-declared* type (`F64`/
                // `Str`, from wherever they were first declared) can't accept
                // that `Optional` value directly. `coerce_primitive_array_
                // argument` (`arrays/transformations.rs`) already has this
                // exact widening for the identical "declared F64/Str,
                // resolved Optional<F64>/Optional<Str>" shape at a function
                // call's own argument-marshaling site -- reused directly here
                // instead of duplicating it, a pure superset of `coerce_to_
                // declared` (every other declared type, or a non-Optional
                // source, behaves identically to before).
                let value = self.coerce_assigned_value(&expected, value)?;
                let value = self.coerce_primitive_array_argument(value, &expected)?;
                self.invalidate_destructured_union_correlation(&name);
                self.record_binding_write(&name);
                let (result, array, nested_array, object, functions) = function
                    .map(|metadata| {
                        (
                            metadata.value,
                            metadata.array,
                            (!metadata.nested_array.is_empty()).then_some(metadata.nested_array),
                            (!metadata.object.is_empty()).then_some(metadata.object),
                            (!metadata.functions.is_empty()).then_some(metadata.functions),
                        )
                    })
                    .unwrap_or_default();
                replace_metadata(&mut self.function_value_discriminants, &name, result);
                replace_metadata(&mut self.function_value_array_discriminants, &name, array);
                replace_metadata(
                    &mut self.function_value_nested_array_discriminants,
                    &name,
                    nested_array,
                );
                replace_metadata(
                    &mut self.function_value_object_array_property_discriminants,
                    &name,
                    object,
                );
                replace_metadata(
                    &mut self.function_value_object_function_property_discriminants,
                    &name,
                    functions,
                );
                statements.push(HirStmt::Expr(HirExpr::Assign(name, Box::new(value))));
                Ok(())
            }
            Pat::Object(pattern) => {
                if let HirType::Dictionary(element) = ty {
                    return self.lower_dictionary_object_assignment_pattern(
                        pattern,
                        value,
                        element,
                        statements,
                    );
                }
                if ty == &HirType::JsValue {
                    let view = self.coerce_to_declared(&HirType::Json, value)?;
                    let name = format!("__thaw_destructure_live_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), HirType::Json);
                    statements.push(HirStmt::Let(name.clone(), HirType::Json, view));
                    return self.lower_dictionary_object_assignment_pattern(
                        pattern, HirExpr::Var(name), &HirType::Json, statements,
                    );
                }
                if ty == &HirType::Json {
                    return self.lower_dictionary_object_assignment_pattern(
                        pattern,
                        value,
                        &HirType::Json,
                        statements,
                    );
                }
                if let HirType::Union(elements) = ty {
                    return self.lower_union_object_assignment_pattern(
                        pattern, value, elements, statements,
                    );
                }
                let HirType::Object(fields) = ty else {
                    return Err(format!("object pattern cannot destructure {ty:?}"));
                };
                let mut used = BTreeSet::new();
                for property in &pattern.props {
                    match property {
                        ObjectPatProp::Assign(property) => {
                            let key = property.key.id.sym.to_string();
                            let read = self.destructured_property_read(&value, ty, fields, &key)?;
                            used.insert(key.clone());
                            let (mut field_value, mut binding_type) = match read {
                                Some(read) => read,
                                None if property.value.is_some() => (HirExpr::Lit(HirLit::Undefined), HirType::Undefined),
                                None => return Err(format!("object has no field `{key}`")),
                            };
                            if let Some(default) = &property.value {
                                let default = self.lower_expr(default)?;
                                field_value = self.lower_undefined_default(field_value, default)?;
                                binding_type = self.infer_expr_type(&field_value)?;
                            }
                            self.lower_assignment_pattern(
                                &Pat::Ident(property.key.clone()),
                                field_value,
                                &binding_type,
                                statements,
                            )?;
                        }
                        ObjectPatProp::KeyValue(property) => {
                            let key = self
                                .static_object_property_name(&property.key)
                                .ok_or_else(|| "unsupported object destructuring key".to_string())?;
                            let read = self.destructured_property_read(&value, ty, fields, &key)?;
                            used.insert(key.clone());
                            let (field_value, field_type) = match read {
                                Some(read) => read,
                                None if matches!(property.value.as_ref(), Pat::Assign(_)) => {
                                    (HirExpr::Lit(HirLit::Undefined), HirType::Undefined)
                                }
                                None => return Err(format!("object has no field `{key}`")),
                            };
                            self.lower_assignment_pattern(
                                &property.value,
                                field_value,
                                &field_type,
                                statements,
                            )?;
                        }
                        ObjectPatProp::Rest(rest) => {
                            let omitted = used.iter().cloned().collect::<Vec<_>>();
                            let (rest_value, rest_type) = self.lower_fixed_object_rest_copy(
                                value.clone(), fields, &omitted,
                            )?;
                            self.lower_assignment_pattern(
                                &rest.arg,
                                rest_value,
                                &rest_type,
                                statements,
                            )?;
                        }
                    }
                }
                Ok(())
            }
            Pat::Array(pattern) => {
                if let HirType::Union(elements) = ty {
                    if elements
                        .iter()
                        .all(|element| matches!(element, HirType::Tuple(_)))
                    {
                        return self.lower_union_tuple_assignment_pattern(
                            pattern, value, elements, statements,
                        );
                    }
                    if elements
                        .iter()
                        .all(|element| matches!(element, HirType::Array(_)))
                    {
                        let (flattened, flattened_type) =
                            self.lower_union_array_sequence(value, elements)?;
                        let name = format!("__thaw_assign_union_array_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), flattened_type.clone());
                        statements.push(HirStmt::Let(name.clone(), flattened_type.clone(), flattened));
                        return self.lower_assignment_pattern(
                            &Pat::Array(pattern.clone()),
                            HirExpr::Var(name),
                            &flattened_type,
                            statements,
                        );
                    }
                }
                if let HirType::Array(element) = ty {
                    let array_type = ty.clone();
                    for (index, element_pattern) in pattern.elems.iter().enumerate() {
                        let Some(element_pattern) = element_pattern else { continue };
                        if let Pat::Rest(rest) = element_pattern {
                            let rest_value = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_array_rest".into())),
                                vec![
                                    value.clone(),
                                    HirExpr::Lit(HirLit::F64(index as f64)),
                                    HirExpr::Lit(HirLit::F64(f64::INFINITY)),
                                ],
                            );
                            self.lower_assignment_pattern(
                                &rest.arg,
                                rest_value,
                                ty,
                                statements,
                            )?;
                            break;
                        }
                        let read_type = Self::array_read_type(element);
                        let read = self.lower_array_index(
                            value.clone(),
                            array_type.clone(),
                            element.as_ref().clone(),
                            HirExpr::Lit(HirLit::F64(index as f64)),
                        )?;
                        self.lower_assignment_pattern(
                            element_pattern,
                            read,
                            &read_type,
                            statements,
                        )?;
                    }
                    return Ok(());
                }
                if *ty == HirType::Json {
                    for (index, element_pattern) in pattern.elems.iter().enumerate() {
                        let Some(element_pattern) = element_pattern else {
                            continue;
                        };
                        if let Pat::Rest(rest) = element_pattern {
                            self.lower_assignment_pattern(
                                &rest.arg,
                                HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_json_array_slice".into())),
                                    vec![
                                        value.clone(),
                                        HirExpr::Lit(HirLit::F64(index as f64)),
                                    ],
                                ),
                                &HirType::Json,
                                statements,
                            )?;
                            break;
                        }
                        self.lower_assignment_pattern(
                            element_pattern,
                            HirExpr::JsonIndex(
                                Box::new(value.clone()),
                                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            ),
                            &HirType::Json,
                            statements,
                        )?;
                    }
                    return Ok(());
                }
                let HirType::Tuple(elements) = ty else {
                    return Err(format!(
                        "array pattern requires a fixed-length tuple, got {ty:?}"
                    ));
                };
                for (index, element_pattern) in pattern.elems.iter().enumerate() {
                    let Some(element_pattern) = element_pattern else {
                        continue;
                    };
                    if let Pat::Rest(rest) = element_pattern {
                        let remaining = elements.get(index..).unwrap_or_default().to_vec();
                        let rest_value = HirExpr::ArrayLit(
                            remaining
                                .iter()
                                .enumerate()
                                .map(|(offset, element)| {
                                    HirExpr::TypedIndex(
                                        Box::new(value.clone()),
                                        Box::new(HirExpr::Lit(HirLit::F64(
                                            (index + offset) as f64,
                                        ))),
                                        element.clone(),
                                    )
                                })
                                .collect(),
                        );
                        let rest_type = if remaining.is_empty() {
                            HirType::Array(Box::new(HirType::F64))
                        } else if remaining
                            .first()
                            .is_some_and(|first| remaining.iter().all(|element| element == first))
                        {
                            HirType::Array(Box::new(
                                remaining.first().cloned().unwrap_or(HirType::F64),
                            ))
                        } else {
                            HirType::Tuple(remaining)
                        };
                        self.lower_assignment_pattern(
                            &rest.arg, rest_value, &rest_type, statements,
                        )?;
                        break;
                    }
                    let element_type = elements
                        .get(index)
                        .cloned()
                        .ok_or_else(|| format!("tuple pattern index {index} is out of bounds"))?;
                    self.lower_assignment_pattern(
                        element_pattern,
                        HirExpr::TypedIndex(
                            Box::new(value.clone()),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            element_type.clone(),
                        ),
                        &element_type,
                        statements,
                    )?;
                }
                Ok(())
            }
            Pat::Assign(assign) => {
                let default = self.lower_expr(&assign.right)?;
                let default_type = self.infer_expr_type(&default)?;
                let value = self.lower_undefined_default(value, default)?;
                let value_type = self.infer_expr_type(&value)?;
                self.lower_assignment_pattern(&assign.left, value, &value_type, statements)?;
                if let Pat::Ident(binding) = assign.left.as_ref() {
                    self.destructuring_default_types
                        .insert(self.resolve_binding(binding.id.sym.as_ref()), default_type);
                }
                Ok(())
            }
            Pat::Rest(_) => Err("rest patterns are only valid inside object/array patterns".into()),
            // `[xs[i], xs[j]] = [xs[j], xs[i]]`: park the value in a temporary and run the
            // ordinary `target = temp` assignment, so every assignable shape keeps its rules.
            Pat::Expr(target) => {
                let swc_ecma_ast::Expr::Member(member) = target.as_ref() else {
                    return Err("unsupported destructuring assignment target".into());
                };
                let (value, ty) = match ty {
                    HirType::Optional(payload)
                        if matches!(**payload, HirType::F64 | HirType::Str | HirType::Bool) =>
                    {
                        (self.coerce_primitive_array_argument(value, payload)?, payload.as_ref().clone())
                    }
                    other => (value, other.clone()),
                };
                let name = format!("__thaw_assign_target_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                statements.push(HirStmt::Let(name.clone(), ty, value));
                let assignment = Expr::Assign(swc_ecma_ast::AssignExpr {
                    span: swc_common::DUMMY_SP,
                    op: AssignOp::Assign,
                    left: swc_ecma_ast::AssignTarget::Simple(swc_ecma_ast::SimpleAssignTarget::Member(
                        member.clone(),
                    )),
                    right: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                        name.into(),
                        swc_common::DUMMY_SP,
                    ))),
                });
                let lowered = self.lower_expr(&assignment)?;
                statements.push(HirStmt::Expr(lowered));
                Ok(())
            }
            _ => Err("unsupported destructuring assignment target".into()),
        }
    }

    fn lower_dictionary_object_assignment_pattern(
        &mut self,
        pattern: &swc_ecma_ast::ObjectPat,
        value: HirExpr,
        element: &HirType,
        statements: &mut Vec<HirStmt>,
    ) -> Result<(), String> {
        let has_rest = pattern
            .props
            .iter()
            .any(|property| matches!(property, ObjectPatProp::Rest(_)));
        let mut used_keys = Vec::new();
        for property in &pattern.props {
            match property {
                ObjectPatProp::Assign(property) => {
                    let key = HirExpr::Lit(HirLit::Str(property.key.id.sym.to_string()));
                    used_keys.push(key.clone());
                    let mut field =
                        self.typed_dictionary_read(value.clone(), key.clone(), element)?;
                    if let Some(default) = &property.value {
                        let default = self.lower_expr(default)?;
                        let default = self.coerce_to_declared(element, default)?;
                        field = self.lower_dictionary_default(
                            value.clone(), key, default, element,
                        )?;
                    }
                    self.lower_assignment_pattern(
                        &Pat::Ident(property.key.clone()),
                        field,
                        element,
                        statements,
                    )?;
                }
                ObjectPatProp::KeyValue(property) => {
                    let key = match self.static_object_property_name(&property.key) {
                        Some(key) => HirExpr::Lit(HirLit::Str(key)),
                        None => {
                            let PropName::Computed(computed) = &property.key else {
                                return Err("unsupported dictionary destructuring key".into());
                            };
                            let key = self.lower_expr(&computed.expr)?;
                            self.coerce_primitive_to_string(key)?
                        }
                    };
                    let key = if has_rest
                        || matches!(property.value.as_ref(), Pat::Assign(_))
                    {
                        let name = format!("__thaw_destructure_key_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), HirType::Str);
                        statements.push(HirStmt::Let(name.clone(), HirType::Str, key));
                        HirExpr::Var(name)
                    } else {
                        key
                    };
                    used_keys.push(key.clone());
                    let mut field =
                        self.typed_dictionary_read(value.clone(), key.clone(), element)?;
                    let target = if let Pat::Assign(assign) = property.value.as_ref() {
                        let default = self.lower_expr(&assign.right)?;
                        let default = self.coerce_to_declared(element, default)?;
                        field = self.lower_dictionary_default(
                            value.clone(), key, default, element,
                        )?;
                        assign.left.as_ref()
                    } else {
                        &property.value
                    };
                    self.lower_assignment_pattern(target, field, element, statements)?;
                }
                ObjectPatProp::Rest(rest) => {
                    let rest_type = HirType::Dictionary(Box::new(element.clone()));
                    let rest_value =
                        self.lower_dictionary_object_rest(value.clone(), &rest_type, &used_keys);
                    self.lower_assignment_pattern(
                        &rest.arg,
                        rest_value,
                        &rest_type,
                        statements,
                    )?;
                }
            }
        }
        Ok(())
    }

}
