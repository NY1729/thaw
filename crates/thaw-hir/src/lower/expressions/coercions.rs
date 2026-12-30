/// Which tagged-absence wrapper `lower_absence_equality` is comparing.
#[derive(Clone, Copy)]
enum AbsenceKind {
    /// `T | undefined` (`Optional`).
    Optional,
    /// `T | null` (`Nullable`).
    Nullable,
    /// `T | null | undefined` (`Nullish`).
    Nullish,
}

impl<'a> FnLowerer<'a> {
    // Function and CallableFunction have a raw-pointer ABI. An absent
    // function value is a typed null pointer, distinct from JS `null`.
    pub(crate) fn function_pointer_is_undefined(value: HirExpr, ty: &HirType) -> HirExpr {
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(value),
            Box::new(HirExpr::OptionalValue(
                Box::new(HirExpr::OptionalNone(ty.clone())),
                ty.clone(),
            )),
        )
    }

    fn contains_function_value(ty: &HirType) -> bool {
        match ty {
            HirType::Function(_, _) | HirType::CallableFunction(..) => true,
            HirType::Optional(value) | HirType::Nullable(value) | HirType::Nullish(value) => {
                Self::contains_function_value(value)
            }
            HirType::Union(values) => values.iter().any(Self::contains_function_value),
            _ => false,
        }
    }

    fn contains_tagged_reference_value(ty: &HirType) -> bool {
        match ty {
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                Self::strict_reference_type(payload)
                    || Self::contains_tagged_reference_value(payload)
            }
            HirType::Union(values) => values.iter().any(Self::contains_tagged_reference_value),
            _ => false,
        }
    }

    fn has_tagged_identity_value(ty: &HirType) -> bool {
        Self::contains_function_value(ty) || Self::contains_tagged_reference_value(ty)
    }

    // 0 = present, 1 = undefined, 2 = null. Inspect both operands when an
    // equality pair needs tagged-presence handling: the other operand may
    // itself be absent, while present native references still compare by identity.
    pub(crate) fn function_observable_absence(&mut self, value: HirExpr, ty: &HirType) -> HirExpr {
        let number = |n| HirExpr::Lit(HirLit::F64(n));
        let choose = |test, yes, no| {
            HirExpr::Conditional(Box::new(test), Box::new(yes), Box::new(no), HirType::F64)
        };
        match ty {
            HirType::Function(_, _) | HirType::CallableFunction(..) => choose(
                Self::function_pointer_is_undefined(value, ty),
                number(1.0),
                number(0.0),
            ),
            HirType::Undefined | HirType::Void => number(1.0),
            HirType::Null => number(2.0),
            HirType::Optional(payload) => choose(
                HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                number(1.0),
                self.function_observable_absence(
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                ),
            ),
            HirType::Nullable(payload) => choose(
                HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                number(2.0),
                self.function_observable_absence(
                    HirExpr::NullableValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                ),
            ),
            HirType::Nullish(payload) => choose(
                HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone()),
                number(1.0),
                choose(
                    HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone()),
                    number(2.0),
                    self.function_observable_absence(
                        HirExpr::NullishValue(Box::new(value), payload.as_ref().clone()),
                        payload,
                    ),
                ),
            ),
            HirType::Union(elements) => {
                let mut result = number(0.0);
                for (index, member) in elements.iter().enumerate().rev() {
                    result = choose(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(value.clone()), elements.clone())),
                            Box::new(number(index as f64)),
                        ),
                        self.function_observable_absence(
                            HirExpr::UnionValue(Box::new(value.clone()), index, elements.clone()),
                            member,
                        ),
                        result,
                    );
                }
                result
            }
            HirType::Json | HirType::Dictionary(_) => choose(
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                    vec![value.clone()],
                ),
                number(1.0),
                choose(
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_is_null".into())),
                        vec![value],
                    ),
                    number(2.0),
                    number(0.0),
                ),
            ),
            HirType::JsValue => choose(
                self.dynamic_value_is_undefined(value.clone()),
                number(1.0),
                choose(self.dynamic_value_is_null(value), number(2.0), number(0.0)),
            ),
            _ => number(0.0),
        }
    }

    fn function_observable_typeof(
        &mut self,
        value: HirExpr,
        ty: &HirType,
    ) -> Result<HirExpr, String> {
        let string = |name: &str| HirExpr::Lit(HirLit::Str(name.into()));
        let choose = |test, yes, no| {
            HirExpr::Conditional(Box::new(test), Box::new(yes), Box::new(no), HirType::Str)
        };
        Ok(match ty {
            HirType::Str => choose(
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_is_null".into())),
                    vec![value],
                ),
                string("undefined"),
                string("string"),
            ),
            HirType::Function(_, _) | HirType::CallableFunction(..) => choose(
                Self::function_pointer_is_undefined(value, ty),
                string("undefined"),
                string("function"),
            ),
            HirType::Void => string("undefined"),
            HirType::Optional(payload) => choose(
                HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                string("undefined"),
                self.function_observable_typeof(
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                )?,
            ),
            HirType::Nullable(payload) => choose(
                HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                string("object"),
                self.function_observable_typeof(
                    HirExpr::NullableValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                )?,
            ),
            HirType::Nullish(payload) => choose(
                HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone()),
                string("undefined"),
                choose(
                    HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone()),
                    string("object"),
                    self.function_observable_typeof(
                        HirExpr::NullishValue(Box::new(value), payload.as_ref().clone()),
                        payload,
                    )?,
                ),
            ),
            HirType::Union(elements) => {
                let mut result = string("undefined");
                for (index, member) in elements.iter().enumerate().rev() {
                    result = choose(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(value.clone()), elements.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        ),
                        self.function_observable_typeof(
                            HirExpr::UnionValue(Box::new(value.clone()), index, elements.clone()),
                            member,
                        )?,
                        result,
                    );
                }
                result
            }
            HirType::Json | HirType::Dictionary(_) => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                vec![value],
            ),
            HirType::JsValue => {
                let callable = HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![string(crate::compiler_helpers::TYPEOF_DYNAMIC_VALUE)],
                );
                HirExpr::JsonAsString(Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("callDynamicValueWithValue".into())),
                    vec![callable, value],
                )))
            }
            _ => {
                string(native_typeof_name(ty).ok_or_else(|| {
                    format!("`typeof` union member has no runtime category: {ty:?}")
                })?)
            }
        })
    }

    fn truthiness_expr(&self, value: HirExpr, ty: &HirType) -> Result<HirExpr, String> {
        let false_lit = || HirExpr::Lit(HirLit::Bool(false));
        // A type whose truthiness is fixed still has to evaluate the operand (`if (makeObj())`).
        let constant = |value: HirExpr, truthy: bool| {
            let truthy = HirExpr::Lit(HirLit::Bool(truthy));
            match value {
                HirExpr::Var(_) | HirExpr::Lit(_) => truthy,
                value => HirExpr::EvalThen(Box::new(value), Box::new(truthy)),
            }
        };
        match ty {
            HirType::Bool => Ok(value),
            // `if (x--)`, `if (next())`: the number is tested for zero and for NaN, so a value with side effects
            // must be evaluated once (it used to be cloned three times into the test).
            HirType::F64 if !matches!(value, HirExpr::Var(_) | HirExpr::Lit(_)) => {
                let param = "__thaw_truthy_number".to_string();
                let inner = self.truthiness_expr(HirExpr::Var(param.clone()), ty)?;
                let adapter = HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam { name: param, ty: HirType::F64 }],
                    HirType::Bool,
                    Box::new(HirExpr::Block(vec![HirStmt::Return(Some(inner))])),
                );
                Ok(HirExpr::Call(Box::new(adapter), vec![value]))
            }
            HirType::F64 => {
                let is_zero = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(value.clone()),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                );
                let not_nan =
                    HirExpr::BinOp(BinOp::EqEqEq, Box::new(value.clone()), Box::new(value));
                Ok(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(is_zero),
                        Box::new(not_nan),
                    )),
                    Box::new(false_lit()),
                ))
            }
            HirType::Str => Ok(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(value),
                    Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                )),
                Box::new(false_lit()),
            )),
            HirType::BigInt => Ok(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(value),
                    Box::new(HirExpr::Lit(HirLit::BigInt("0".into()))),
                )),
                Box::new(false_lit()),
            )),
            HirType::I64 => Ok(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(value),
                    Box::new(HirExpr::Lit(HirLit::I64(0))),
                )),
                Box::new(false_lit()),
            )),
            HirType::Json => Ok(HirExpr::JsonAsBool(Box::new(value))),
            // Truthiness is asked of the live engine value: a function (or any object
            // whose JSON projection is empty) is truthy, which a JSON round trip loses.
            HirType::JsValue => Ok(HirExpr::JsonAsBool(Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("callDynamicValueWithValue".into())),
                vec![
                    HirExpr::Call(
                        Box::new(HirExpr::Var("getDynamicValue".into())),
                        vec![HirExpr::Lit(HirLit::Str(
                            crate::compiler_helpers::IS_TRUTHY_DYNAMIC_VALUE.into(),
                        ))],
                    ),
                    value,
                ],
            )))),
            HirType::Null | HirType::Undefined => Ok(constant(value, false)),
            // Only ever seen here for a still-unresolved generic type
            // parameter placeholder during signature analysis, never a
            // real runtime value inside a fully-lowered statement body --
            // matches `expect_type`'s own long-standing `actual ==
            // HirType::Dynamic` bypass (this function's callers used to
            // route through that check instead, before `if`/`while`/
            // `do`/`for` conditions started calling this directly).
            HirType::Dynamic => Ok(value),
            HirType::Array(_)
            | HirType::Tuple(_)
            | HirType::Object(_)
            | HirType::Recursive(_)
            | HirType::Dictionary(_)
            | HirType::Map(..)
            | HirType::Set(_)
            | HirType::WeakMap(..)
            | HirType::WeakSet(_)
            | HirType::Promise(_)
            | HirType::Bytes
            | HirType::TypedArray(_) => Ok(constant(value, true)),
            HirType::Function(_, _) | HirType::CallableFunction(..) => Ok(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(Self::function_pointer_is_undefined(value, ty)),
                Box::new(false_lit()),
            )),
            // `T | null` / `T | undefined` (`T | null | undefined`):
            // falsy when absent, otherwise the payload's own truthiness.
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                let param = "__thaw_truthy".to_string();
                let is_none = match ty {
                    HirType::Optional(_) => HirExpr::OptionalIsNone(
                        Box::new(HirExpr::Var(param.clone())),
                        payload.as_ref().clone(),
                    ),
                    HirType::Nullable(_) => HirExpr::NullableIsNone(
                        Box::new(HirExpr::Var(param.clone())),
                        payload.as_ref().clone(),
                    ),
                    _ => HirExpr::NullishIsNone(
                        Box::new(HirExpr::Var(param.clone())),
                        payload.as_ref().clone(),
                    ),
                };
                let payload_value = match ty {
                    HirType::Optional(_) => HirExpr::OptionalValue(
                        Box::new(HirExpr::Var(param.clone())),
                        payload.as_ref().clone(),
                    ),
                    HirType::Nullable(_) => HirExpr::NullableValue(
                        Box::new(HirExpr::Var(param.clone())),
                        payload.as_ref().clone(),
                    ),
                    _ => HirExpr::NullishValue(
                        Box::new(HirExpr::Var(param.clone())),
                        payload.as_ref().clone(),
                    ),
                };
                let payload_truthy = self.truthiness_expr(payload_value, payload)?;
                let adapter = HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam {
                        name: param,
                        ty: ty.clone(),
                    }],
                    HirType::Bool,
                    Box::new(HirExpr::Block(vec![
                        HirStmt::If(
                            is_none,
                            vec![HirStmt::Return(Some(false_lit()))],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(payload_truthy)),
                    ])),
                );
                Ok(HirExpr::Call(Box::new(adapter), vec![value]))
            }
            // A tagged union: each member contributes its own truthiness.
            HirType::Union(members) => {
                let param = "__thaw_union_truthy".to_string();
                let mut statements = Vec::with_capacity(members.len());
                for (index, member) in members.iter().enumerate() {
                    let member_truthy = self.truthiness_expr(
                        HirExpr::UnionValue(
                            Box::new(HirExpr::Var(param.clone())),
                            index,
                            members.clone(),
                        ),
                        member,
                    )?;
                    if index + 1 == members.len() {
                        statements.push(HirStmt::Return(Some(member_truthy)));
                    } else {
                        statements.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::UnionTag(
                                    Box::new(HirExpr::Var(param.clone())),
                                    members.clone(),
                                )),
                                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            ),
                            vec![HirStmt::Return(Some(member_truthy))],
                            Vec::new(),
                        ));
                    }
                }
                let adapter = HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam {
                        name: param,
                        ty: ty.clone(),
                    }],
                    HirType::Bool,
                    Box::new(HirExpr::Block(statements)),
                );
                Ok(HirExpr::Call(Box::new(adapter), vec![value]))
            }
            other => Err(format!(
                "logical truthiness is not defined for native type {other:?}"
            )),
        }
    }

    fn lower_logical_expr(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
        is_and: bool,
    ) -> Result<HirExpr, String> {
        // `cond && voidCall()`: the call's value is `undefined`.
        let mut lhs = self.void_as_undefined(lhs)?;
        let mut lhs_type = self.infer_expr_type(&lhs)?;
        let mut rhs = self.void_as_undefined(rhs)?;
        let mut rhs_type = self.infer_expr_type(&rhs)?;
        // A `Map`/`Set` is always truthy: `m || other` is `m` (never evaluating `other`),
        // `m && other` is `other`.
        if matches!(
            lhs_type,
            HirType::Map(..) | HirType::Set(_) | HirType::WeakMap(..) | HirType::WeakSet(_)
        ) {
            return Ok(if is_and {
                HirExpr::EvalThen(Box::new(lhs), Box::new(rhs))
            } else {
                lhs
            });
        }
        // A caught value has no member-wise `Json` form; read it through the carrier adapter
        // first (`catch (e) { e && e.message }`).
        let carrier = crate::caught_exception_carrier_type();
        if lhs_type == carrier {
            lhs = self.caught_carrier_as_json(lhs)?;
            lhs_type = HirType::Json;
        }
        if rhs_type == carrier {
            rhs = self.caught_carrier_as_json(rhs)?;
            rhs_type = HirType::Json;
        }
        if lhs_type == HirType::JsValue && rhs_type != HirType::JsValue {
            lhs = HirExpr::Call(
                Box::new(HirExpr::Var("readDynamicValue".to_string())),
                vec![lhs],
            );
            lhs_type = HirType::Json;
        }
        // Nullish left operands need their own result conversion, because
        // the falsy branch must return the original tagged value.
        if let HirType::Nullable(_) | HirType::Optional(_) | HirType::Nullish(_) = &lhs_type {
            return if is_and {
                self.lower_nullish_and(lhs, lhs_type, rhs, rhs_type)
            } else {
                self.lower_nullish_or(lhs, lhs_type, rhs, rhs_type)
            };
        }
        // A dynamic call (`hljs.getLanguage(lang)`, `Json`-typed) as the
        // *right* operand of `&&`/`||` -- `lang && hljs.getLanguage(lang)`,
        // real highlight.js. The result is dynamic either way (the left
        // operand when it's falsy, the dynamic value otherwise), so promote
        // the left to `Json` and let the existing `lhs_type == Json` path
        // below handle the rest. Only a `Json` *left* operand was handled
        // before, which is why this mirrored shape failed with "logical
        // operands have incompatible types Str and Json".
        if rhs_type == HirType::Json && lhs_type != HirType::Json {
            lhs = self.wrap_native_value_as_json(lhs, lhs_type.clone())?;
            lhs_type = HirType::Json;
        }
        // The mirror case: a `Json` left operand (`v || 5` with `v: any`) can
        // hold any JS value, so the result must stay dynamic. Promoting the
        // right operand keeps both branches `Json`; coercing the left to the
        // right's primitive type would turn `"abc" || 5` into `NaN`.
        if lhs_type == HirType::Json && rhs_type != HirType::Json {
            rhs = self.wrap_native_value_as_json(rhs, rhs_type.clone())?;
            rhs_type = HirType::Json;
        }
        if lhs_type != rhs_type && lhs_type != HirType::Json {
            return self.lower_mixed_logical_expr(lhs, lhs_type, rhs, rhs_type, is_and);
        }
        // Boolean logical expressions always return a boolean, so they can
        // be lowered directly to a lazy conditional. Binding the left value
        // in a temporary lambda here captures every free value in the right
        // branch, including JsValue handles that are not evaluated on the
        // short-circuit path.
        if lhs_type == HirType::Bool && rhs_type == HirType::Bool {
            let condition = self.truthiness_expr(lhs, &lhs_type)?;
            let (then_value, else_value) = if is_and {
                (rhs, HirExpr::Lit(HirLit::Bool(false)))
            } else {
                (HirExpr::Lit(HirLit::Bool(true)), rhs)
            };
            return Ok(HirExpr::Conditional(
                Box::new(condition),
                Box::new(then_value),
                Box::new(else_value),
                HirType::Bool,
            ));
        }
        // A plain variable needs no bound temporary: evaluating it twice is
        // unobservable (the branch not taken never runs the right operand),
        // and the binding lambda would capture -- and claim -- every dynamic
        // handle the right operand uses even when it is short-circuited.
        if matches!(&lhs, HirExpr::Var(_)) && lhs_type == rhs_type {
            let condition = self.truthiness_expr(lhs.clone(), &lhs_type)?;
            let (then_value, else_value) = if is_and { (rhs, lhs) } else { (lhs, rhs) };
            return Ok(HirExpr::Conditional(
                Box::new(condition),
                Box::new(then_value),
                Box::new(else_value),
                lhs_type,
            ));
        }
        let name = format!("__thaw_logical_left_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), lhs_type.clone());
        let left = HirExpr::Var(name.clone());
        let condition = self.truthiness_expr(left.clone(), &lhs_type)?;
        let (then_value, else_value) = if is_and { (rhs, left) } else { (left, rhs) };
        let result = HirExpr::Block(vec![HirStmt::If(
            condition,
            vec![HirStmt::Return(Some(then_value))],
            vec![HirStmt::Return(Some(else_value))],
        )]);
        self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])
    }

    /// `a && b` / `a || b` evaluate to one of the two operands unchanged, so
    /// operands of different static types (`flag && count`) yield the union of
    /// both types. This keeps the JS value; it does not narrow like TypeScript's
    /// `false | number`.
    fn lower_mixed_logical_expr(
        &mut self,
        lhs: HirExpr,
        lhs_type: HirType,
        rhs: HirExpr,
        rhs_type: HirType,
        is_and: bool,
    ) -> Result<HirExpr, String> {
        let mut members = Vec::new();
        for ty in [&lhs_type, &rhs_type] {
            let flat = match ty {
                HirType::Union(inner) => inner.clone(),
                other => vec![other.clone()],
            };
            for member in flat {
                if !members.contains(&member) {
                    members.push(member);
                }
            }
        }
        if members.len() < 2 {
            return Err(format!(
                "logical operands have incompatible types {lhs_type:?} and {rhs_type:?}"
            ));
        }
        let union = HirType::Union(members);
        let name = format!("__thaw_logical_left_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), lhs_type.clone());
        let left = HirExpr::Var(name.clone());
        let condition = self.truthiness_expr(left.clone(), &lhs_type)?;
        let left_value = self.coerce_to_declared(&union, left)?;
        let right_value = self.coerce_to_declared(&union, rhs)?;
        let (then_value, else_value) = if is_and {
            (right_value, left_value)
        } else {
            (left_value, right_value)
        };
        let result = HirExpr::Block(vec![HirStmt::If(
            condition,
            vec![HirStmt::Return(Some(then_value))],
            vec![HirStmt::Return(Some(else_value))],
        )]);
        self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])
    }

    /// `&&` returns its original left operand whenever it is falsy,
    /// including a present 0, false, empty string or NaN.
    fn lower_nullish_and(
        &mut self,
        lhs: HirExpr,
        lhs_type: HirType,
        rhs: HirExpr,
        rhs_type: HirType,
    ) -> Result<HirExpr, String> {
        let payload = match &lhs_type {
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                payload.as_ref().clone()
            }
            _ => unreachable!(),
        };
        let name = format!("__thaw_nullish_and_left_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), lhs_type.clone());
        let left = HirExpr::Var(name.clone());
        let condition = self.truthiness_expr(left.clone(), &lhs_type)?;
        let payload_always_truthy = matches!(
            &payload,
            HirType::Array(_)
                | HirType::Tuple(_)
                | HirType::Object(_)
                | HirType::Dictionary(_)
                | HirType::Promise(_)
        );

        fn add_member(ty: HirType, members: &mut Vec<HirType>) {
            if !members.contains(&ty) {
                members.push(ty);
            }
        }
        fn add_parts(ty: &HirType, members: &mut Vec<HirType>) {
            match ty {
                HirType::Union(parts) => {
                    for part in parts {
                        add_parts(part, members);
                    }
                }
                HirType::Optional(payload) => {
                    add_parts(payload, members);
                    add_member(HirType::Undefined, members);
                }
                HirType::Nullable(payload) => {
                    add_parts(payload, members);
                    add_member(HirType::Null, members);
                }
                HirType::Nullish(payload) => {
                    add_parts(payload, members);
                    add_member(HirType::Null, members);
                    add_member(HirType::Undefined, members);
                }
                leaf => add_member(leaf.clone(), members),
            }
        }
        let mut members = Vec::new();
        if !payload_always_truthy {
            add_parts(&payload, &mut members);
        }
        match &lhs_type {
            HirType::Optional(_) => add_member(HirType::Undefined, &mut members),
            HirType::Nullable(_) => add_member(HirType::Null, &mut members),
            HirType::Nullish(_) => {
                add_member(HirType::Null, &mut members);
                add_member(HirType::Undefined, &mut members);
            }
            _ => unreachable!(),
        }
        add_parts(&rhs_type, &mut members);
        let result_type = if members.len() == 2 && members.contains(&HirType::Undefined) {
            HirType::Optional(Box::new(
                members
                    .iter()
                    .find(|ty| **ty != HirType::Undefined)
                    .unwrap()
                    .clone(),
            ))
        } else if members.len() == 2 && members.contains(&HirType::Null) {
            HirType::Nullable(Box::new(
                members
                    .iter()
                    .find(|ty| **ty != HirType::Null)
                    .unwrap()
                    .clone(),
            ))
        } else if members.len() == 3
            && members.contains(&HirType::Null)
            && members.contains(&HirType::Undefined)
        {
            HirType::Nullish(Box::new(
                members
                    .iter()
                    .find(|ty| !matches!(ty, HirType::Null | HirType::Undefined))
                    .unwrap()
                    .clone(),
            ))
        } else if members.len() == 1 {
            members[0].clone()
        } else {
            HirType::Union(members)
        };
        let present = self.coerce_to_declared(&result_type, rhs)?;
        let falsy = if payload_always_truthy {
            // Only the absent tags can take this branch. Preserve which
            // absent tag a Nullish left operand actually carried.
            let mut absent = |kind| self.coerce_to_declared(&result_type, HirExpr::Lit(kind));
            match &lhs_type {
                HirType::Optional(_) => absent(HirLit::Undefined)?,
                HirType::Nullable(_) => absent(HirLit::Null)?,
                HirType::Nullish(_) => HirExpr::Conditional(
                    Box::new(HirExpr::NullishIsUndefined(Box::new(left), payload)),
                    Box::new(absent(HirLit::Undefined)?),
                    Box::new(absent(HirLit::Null)?),
                    result_type.clone(),
                ),
                _ => unreachable!(),
            }
        } else {
            self.coerce_to_declared(&result_type, left)?
        };
        let result = HirExpr::Block(vec![HirStmt::If(
            condition,
            vec![HirStmt::Return(Some(present))],
            vec![HirStmt::Return(Some(falsy))],
        )]);
        self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])
    }

    /// `x || rhs` for an `Optional`/`Nullable`/`Nullish` `x`: an IIFE
    /// returning `x`'s payload when `x` is present-and-truthy, else `rhs`.
    /// Result type is the payload when `rhs` has that same type,
    /// otherwise the union of the two.
    fn lower_nullish_or(
        &mut self,
        lhs: HirExpr,
        lhs_type: HirType,
        rhs: HirExpr,
        rhs_type: HirType,
    ) -> Result<HirExpr, String> {
        let payload = match &lhs_type {
            HirType::Optional(p) | HirType::Nullable(p) | HirType::Nullish(p) => p.as_ref().clone(),
            _ => unreachable!(),
        };
        let name = format!("__thaw_nullish_or_left_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), lhs_type.clone());
        let payload_value = match &lhs_type {
            HirType::Optional(_) => {
                HirExpr::OptionalValue(Box::new(HirExpr::Var(name.clone())), payload.clone())
            }
            HirType::Nullable(_) => {
                HirExpr::NullableValue(Box::new(HirExpr::Var(name.clone())), payload.clone())
            }
            _ => HirExpr::NullishValue(Box::new(HirExpr::Var(name.clone())), payload.clone()),
        };
        let condition = self.truthiness_expr(HirExpr::Var(name.clone()), &lhs_type)?;
        let result_type = if rhs_type == payload {
            payload
        } else {
            HirType::Union(vec![payload, rhs_type])
        };
        let present = self.coerce_to_declared(&result_type, payload_value)?;
        let fallback = self.coerce_to_declared(&result_type, rhs)?;
        let result = HirExpr::Block(vec![HirStmt::If(
            condition,
            vec![HirStmt::Return(Some(present))],
            vec![HirStmt::Return(Some(fallback))],
        )]);
        self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])
    }

    fn lower_undefined_default(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        self.lower_undefined_default_with_type(lhs, rhs, None, None)
    }

    fn lower_undefined_default_with_type(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
        declared_type: Option<HirType>,
        fallback_source_type: Option<HirType>,
    ) -> Result<HirExpr, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        if lhs_type == HirType::Undefined {
            let name = format!("__thaw_default_undefined_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::Undefined);
            return self.wrap_call_argument_bindings(rhs, &[(name, HirType::Undefined, lhs)]);
        }
        if let HirType::Union(elements) = &lhs_type {
            if !elements.contains(&HirType::Undefined) {
                return Ok(lhs);
            }
            let rhs_type = fallback_source_type
                .clone()
                .unwrap_or(self.infer_expr_type(&rhs)?);
            let mut result_members = elements
                .iter()
                .filter(|element| element != &&HirType::Undefined)
                .cloned()
                .collect::<Vec<_>>();
            if !result_members.contains(&rhs_type) {
                result_members.push(rhs_type);
            }
            let result_type = match result_members.as_slice() {
                [member] => member.clone(),
                members => HirType::Union(members.to_vec()),
            };
            let name = format!("__thaw_default_union_left_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), lhs_type.clone());
            let left = HirExpr::Var(name.clone());
            let mut body = Vec::new();
            for (index, element) in elements.iter().enumerate() {
                let value = if element == &HirType::Undefined {
                    self.coerce_to_declared(&result_type, rhs.clone())?
                } else {
                    self.coerce_to_declared(
                        &result_type,
                        HirExpr::UnionValue(Box::new(left.clone()), index, elements.clone()),
                    )?
                };
                if index + 1 == elements.len() {
                    body.push(HirStmt::Return(Some(value)));
                } else {
                    body.push(HirStmt::If(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(left.clone()), elements.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        ),
                        vec![HirStmt::Return(Some(value))],
                        Vec::new(),
                    ));
                }
            }
            return self
                .wrap_call_argument_bindings(HirExpr::Block(body), &[(name, lhs_type, lhs)]);
        }
        if matches!(lhs_type, HirType::Json | HirType::JsValue) {
            let name = format!("__thaw_default_dynamic_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), lhs_type.clone());
            let left = HirExpr::Var(name.clone());
            let absent = if lhs_type == HirType::Json {
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                    vec![left.clone()],
                )
            } else {
                self.dynamic_value_is_undefined(left.clone())
            };
            let rhs = self.coerce_to_declared(&lhs_type, rhs)?;
            let result = HirExpr::Block(vec![HirStmt::If(
                absent,
                vec![HirStmt::Return(Some(rhs))],
                vec![HirStmt::Return(Some(left))],
            )]);
            return self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)]);
        }
        if let Some(HirType::Optional(payload)) = declared_type.as_ref() {
            let rhs_type = fallback_source_type
                .clone()
                .unwrap_or(self.infer_expr_type(&rhs)?);
            if matches!(lhs_type, HirType::Optional(_))
                && (rhs_type == HirType::Undefined || matches!(rhs_type, HirType::Optional(_)))
            {
                let fallback = if rhs_type == HirType::Undefined {
                    HirExpr::OptionalNone(payload.as_ref().clone())
                } else {
                    self.coerce_to_declared(
                        &HirType::Optional(Box::new(payload.as_ref().clone())),
                        rhs,
                    )?
                };
                let name = format!("__thaw_default_left_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), lhs_type.clone());
                let left = HirExpr::Var(name.clone());
                let absence = self.function_observable_absence(left.clone(), &lhs_type);
                let result = HirExpr::Block(vec![HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(absence),
                        Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                    ),
                    vec![HirStmt::Return(Some(fallback))],
                    vec![HirStmt::Return(Some(HirExpr::OptionalSome(
                        Box::new(HirExpr::OptionalValue(
                            Box::new(left),
                            payload.as_ref().clone(),
                        )),
                        payload.as_ref().clone(),
                    )))],
                )]);
                return self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)]);
            }
        }
        match lhs_type.clone() {
            HirType::Optional(payload) => {
                // A strict type check here rejected a plain-typed default
                // (e.g. a `1` literal) for a `Json`-payload position --
                // real trigger: `const [a = 1] = anyArr;` where `anyArr:
                // any[]` (`array_read_type` wraps a `Json` array element
                // as `Optional<Json>` the same way it does for any other
                // element type). Coercing, not just checking, matches
                // every other "declared-type slot gets a plain value"
                // site fixed this session.
                let rhs = self.coerce_to_declared(payload.as_ref(), rhs)?;
                let name = format!("__thaw_default_left_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), lhs_type.clone());
                let left = HirExpr::Var(name.clone());
                let absence = self.function_observable_absence(left.clone(), &lhs_type);
                let result = HirExpr::Block(vec![HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(absence),
                        Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                    ),
                    vec![HirStmt::Return(Some(rhs))],
                    vec![HirStmt::Return(Some(HirExpr::OptionalValue(
                        Box::new(left),
                        payload.as_ref().clone(),
                    )))],
                )]);
                self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])
            }
            HirType::Nullish(payload) => {
                let rhs_type = fallback_source_type
                    .clone()
                    .unwrap_or(self.infer_expr_type(&rhs)?);
                let declared_result = match declared_type.as_ref() {
                    Some(HirType::Nullish(declared_payload))
                        if declared_payload.as_ref() == payload.as_ref() =>
                    {
                        Some(
                            if matches!(
                                rhs_type,
                                HirType::Undefined | HirType::Optional(_) | HirType::Nullish(_)
                            ) {
                                HirType::Nullish(payload.clone())
                            } else {
                                HirType::Nullable(payload.clone())
                            },
                        )
                    }
                    Some(HirType::Nullable(declared_payload))
                        if declared_payload.as_ref() == payload.as_ref() =>
                    {
                        Some(HirType::Nullable(payload.clone()))
                    }
                    _ => None,
                };
                if let Some(result_type) = declared_result {
                    let fallback = self.coerce_to_declared(&result_type, rhs)?;
                    let name = format!("__thaw_default_left_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), lhs_type.clone());
                    let left = HirExpr::Var(name.clone());
                    let null_value = if result_type == HirType::Nullish(payload.clone()) {
                        HirExpr::NullishNull(payload.as_ref().clone())
                    } else {
                        HirExpr::NullableNone(payload.as_ref().clone())
                    };
                    let present_value = if result_type == HirType::Nullish(payload.clone()) {
                        left.clone()
                    } else {
                        HirExpr::NullableSome(
                            Box::new(HirExpr::NullishValue(
                                Box::new(left.clone()),
                                payload.as_ref().clone(),
                            )),
                            payload.as_ref().clone(),
                        )
                    };
                    let result = HirExpr::Block(vec![
                        HirStmt::If(
                            HirExpr::NullishIsUndefined(
                                Box::new(left.clone()),
                                payload.as_ref().clone(),
                            ),
                            vec![HirStmt::Return(Some(fallback))],
                            Vec::new(),
                        ),
                        HirStmt::If(
                            HirExpr::NullishIsNull(
                                Box::new(left.clone()),
                                payload.as_ref().clone(),
                            ),
                            vec![HirStmt::Return(Some(null_value))],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(present_value)),
                    ]);
                    let result =
                        self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])?;
                    self.expect_type(&result_type, &result, "destructuring default result")?;
                    return Ok(result);
                }
                let (result_type, fallback) = if rhs_type == HirType::Null {
                    (
                        HirType::Nullable(payload.clone()),
                        HirExpr::NullableNone(payload.as_ref().clone()),
                    )
                } else if rhs_type == HirType::Undefined {
                    (
                        HirType::Nullish(payload.clone()),
                        HirExpr::NullishUndefined(payload.as_ref().clone()),
                    )
                } else {
                    (
                        HirType::Nullable(payload.clone()),
                        HirExpr::NullableSome(
                            Box::new(self.coerce_to_declared(payload.as_ref(), rhs)?),
                            payload.as_ref().clone(),
                        ),
                    )
                };
                let name = format!("__thaw_default_left_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), lhs_type.clone());
                let left = HirExpr::Var(name.clone());
                let result = HirExpr::Block(vec![
                    HirStmt::If(
                        HirExpr::NullishIsUndefined(
                            Box::new(left.clone()),
                            payload.as_ref().clone(),
                        ),
                        vec![HirStmt::Return(Some(fallback.clone()))],
                        Vec::new(),
                    ),
                    HirStmt::If(
                        HirExpr::NullishIsNull(Box::new(left.clone()), payload.as_ref().clone()),
                        vec![HirStmt::Return(Some(
                            if result_type == HirType::Nullish(payload.clone()) {
                                HirExpr::NullishNull(payload.as_ref().clone())
                            } else {
                                HirExpr::NullableNone(payload.as_ref().clone())
                            },
                        ))],
                        Vec::new(),
                    ),
                    HirStmt::Return(Some(if result_type == HirType::Nullish(payload.clone()) {
                        left
                    } else {
                        HirExpr::NullableSome(
                            Box::new(HirExpr::NullishValue(
                                Box::new(left),
                                payload.as_ref().clone(),
                            )),
                            payload.as_ref().clone(),
                        )
                    })),
                ]);
                let result = self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])?;
                self.expect_type(&result_type, &result, "destructuring default result")?;
                Ok(result)
            }
            _ => Ok(lhs),
        }
    }

    fn lower_nullish_coalescing(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        // `maybeList ?? []`: the empty default takes the list's own array type.
        let rhs = match (&rhs, &lhs_type) {
            (HirExpr::ArrayLit(items), HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload))
                if items.is_empty() && matches!(payload.as_ref(), HirType::Array(_)) =>
            {
                HirExpr::TypedClosure(payload.as_ref().clone(), Box::new(rhs))
            }
            _ => rhs,
        };
        if let HirType::Union(elements) = &lhs_type {
            if !elements
                .iter()
                .any(|element| matches!(element, HirType::Null | HirType::Undefined))
            {
                return Ok(lhs);
            }
            let rhs_type = self.infer_expr_type(&rhs)?;
            let mut result_members = elements
                .iter()
                .filter(|element| !matches!(element, HirType::Null | HirType::Undefined))
                .cloned()
                .collect::<Vec<_>>();
            if !result_members.contains(&rhs_type) {
                result_members.push(rhs_type);
            }
            let result_type = match result_members.as_slice() {
                [member] => member.clone(),
                members => HirType::Union(members.to_vec()),
            };
            let name = format!("__thaw_nullish_union_left_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), lhs_type.clone());
            let left = HirExpr::Var(name.clone());
            let mut body = Vec::new();
            for (index, element) in elements.iter().enumerate() {
                let value = if matches!(element, HirType::Null | HirType::Undefined) {
                    self.coerce_to_declared(&result_type, rhs.clone())?
                } else {
                    self.coerce_to_declared(
                        &result_type,
                        HirExpr::UnionValue(Box::new(left.clone()), index, elements.clone()),
                    )?
                };
                if index + 1 == elements.len() {
                    body.push(HirStmt::Return(Some(value)));
                } else {
                    body.push(HirStmt::If(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(left.clone()), elements.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        ),
                        vec![HirStmt::Return(Some(value))],
                        Vec::new(),
                    ));
                }
            }
            return self
                .wrap_call_argument_bindings(HirExpr::Block(body), &[(name, lhs_type, lhs)]);
        }
        // `x ?? y` where `x` is a dynamic (`any`-typed) value -- unlike
        // `Optional`/`Nullable`/`Nullish` below, whose absent/-present
        // state is a compile-time-known tag, a `Json` value's own
        // "is this null/undefined" state is only known at runtime
        // (`__thaw_json_is_nullish`, the same check `==`/`===` against a
        // bare `null`/`undefined` literal already reuses just above).
        // Previously fell through to this function's final fallback
        // (`_ => return Ok(lhs)`), silently keeping a nullish `any`
        // value instead of falling back to `y` (real trigger: `const m:
        // any = null; m ?? "default"` returning `null`, not
        // `"default"`).
        if lhs_type == HirType::JsValue {
            // A live handle (`new Uint8Array(n)[i]`): test its dynamic snapshot.
            let lhs = self.coerce_to_declared(&HirType::Json, lhs)?;
            return self.lower_nullish_coalescing(lhs, rhs);
        }
        if lhs_type == HirType::Json {
            let rhs = self.coerce_to_declared(&HirType::Json, rhs)?;
            let name = format!("__thaw_nullish_json_left_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::Json);
            let left = HirExpr::Var(name.clone());
            let is_nullish = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_nullish".to_string())),
                vec![left.clone()],
            );
            let result = HirExpr::Conditional(
                Box::new(is_nullish),
                Box::new(rhs),
                Box::new(left),
                HirType::Json,
            );
            return self.wrap_call_argument_bindings(result, &[(name, HirType::Json, lhs)]);
        }
        // A left operand that is always nullish (`undefined`, `null`) always
        // falls back to `y`; the static type is the only evidence needed.
        if matches!(lhs_type, HirType::Undefined | HirType::Null) {
            return Ok(rhs);
        }
        let (payload, is_none, value) = match lhs_type.clone() {
            HirType::Optional(payload) => {
                let is_none = HirExpr::OptionalIsNone(
                    Box::new(HirExpr::Var(String::new())),
                    payload.as_ref().clone(),
                );
                (payload, is_none, 0)
            }
            HirType::Nullable(payload) => {
                let is_none = HirExpr::NullableIsNone(
                    Box::new(HirExpr::Var(String::new())),
                    payload.as_ref().clone(),
                );
                (payload, is_none, 1)
            }
            HirType::Nullish(payload) => {
                let is_none = HirExpr::NullishIsNone(
                    Box::new(HirExpr::Var(String::new())),
                    payload.as_ref().clone(),
                );
                (payload, is_none, 2)
            }
            _ => return Ok(lhs),
        };
        self.expect_type(payload.as_ref(), &rhs, "nullish fallback")?;
        let name = format!("__thaw_nullish_left_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), lhs_type.clone());
        let left = HirExpr::Var(name.clone());
        let is_none = match is_none {
            HirExpr::OptionalIsNone(_, payload) => {
                HirExpr::OptionalIsNone(Box::new(left.clone()), payload)
            }
            HirExpr::NullableIsNone(_, payload) => {
                HirExpr::NullableIsNone(Box::new(left.clone()), payload)
            }
            HirExpr::NullishIsNone(_, payload) => {
                HirExpr::NullishIsNone(Box::new(left.clone()), payload)
            }
            _ => unreachable!(),
        };
        let present = match value {
            0 => HirExpr::OptionalValue(Box::new(left), payload.as_ref().clone()),
            1 => HirExpr::NullableValue(Box::new(left), payload.as_ref().clone()),
            2 => HirExpr::NullishValue(Box::new(left), payload.as_ref().clone()),
            _ => unreachable!(),
        };
        // an early return, then the value: the shape codegen compiles in place (`iife_body_plan`)
        let result = HirExpr::Block(vec![
            HirStmt::If(is_none, vec![HirStmt::Return(Some(rhs))], Vec::new()),
            HirStmt::Return(Some(present)),
        ]);
        self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)])
    }

    /// ToString of an operand (template substitution, implicit concatenation):
    /// unlike a property-key conversion, a Symbol operand throws a TypeError.
    fn coerce_operand_to_string(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        if self.infer_expr_type(&value)? == HirType::Symbol {
            return Ok(HirExpr::EvalThen(
                Box::new(value),
                Box::new(HirExpr::ThrowValue(
                    Box::new(HirExpr::Lit(HirLit::Str(
                        "\u{1}TypeError\u{1}Cannot convert a Symbol value to a string".into(),
                    ))),
                    Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                )),
            ));
        }
        if self.infer_expr_type(&value)? == HirType::Json {
            // An `any` holding a Symbol (its wire text) throws too, instead of printing the raw text.
            return self.json_symbol_branch(
                value,
                HirType::Str,
                |_, _| {
                    Ok(HirExpr::ThrowValue(
                        Box::new(HirExpr::Lit(HirLit::Str(
                            "\u{1}TypeError\u{1}Cannot convert a Symbol value to a string".into(),
                        ))),
                        Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                    ))
                },
                |this, bound| this.coerce_concat_operand_to_string(bound),
            );
        }
        self.coerce_concat_operand_to_string(value)
    }

    /// ToString of a user-visible `+`/template/`String()`/`toString()` operand. A `Str` that is a
    /// caught or constructed `Error`, and an Error-family record, convert to the framed wire tag, so
    /// both are rendered `Name: message` (`thaw_error_to_string` returns any untagged string
    /// unchanged after one byte check). Internal conversions (console, throw) keep the raw tag.
    pub(crate) fn coerce_concat_operand_to_string(
        &mut self,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
        let ty = self.infer_expr_type(&value)?;
        // A `Json` value can hold a framed Error string (an Error widened to `any`).
        let may_be_error = (matches!(ty, HirType::Str | HirType::Json)
            && !matches!(value, HirExpr::Lit(_))
            // a joined string is never an Error tag, and unwrapped it merges into the outer `+` chain
            && !matches!(&value, HirExpr::Call(callee, _)
                if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_string_concat")))
            || object_type_is_error_family(&ty);
        let text = self.coerce_primitive_to_string(value)?;
        Ok(if may_be_error {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_error_to_string".to_string())),
                vec![text],
            )
        } else {
            text
        })
    }

    /// `RegExp.prototype.toString()`: `"/" + source + "/" + flags`.
    pub(in crate::lower) fn regex_to_string_expr(&mut self, receiver: HirExpr) -> Result<HirExpr, String> {
        let receiver_type = regex_object_type();
        let receiver_name = format!("__thaw_regex_to_string_receiver_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(receiver_name.clone(), receiver_type.clone());
        let bound = HirExpr::Var(receiver_name.clone());
        let field = |name: &str| HirExpr::PropAccess(
            Box::new(bound.clone()), receiver_type.clone(), name.to_string(),
        );
        let concat = |a: HirExpr, b: HirExpr| HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_string_concat".into())), vec![a, b],
        );
        let slash = || HirExpr::Lit(HirLit::Str("/".to_string()));
        let result = concat(concat(concat(slash(), field("source")), slash()), field("flags"));
        self.wrap_call_argument_bindings(result, &[(receiver_name, receiver_type, receiver)])
    }

    fn coerce_primitive_to_string(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        // A `Buffer` stringifies as its UTF-8 decoding (`Buffer.prototype.toString`).
        if self.infer_expr_type_inner(&value)?.is_bytes() {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bytes_to_string".to_string())),
                vec![value, HirExpr::Lit(HirLit::Str("utf8".to_string()))],
            ));
        }
        match self.infer_expr_type(&value)? {
            HirType::Str => Ok(value),
            HirType::StrLiteral(_) => Ok(HirExpr::TypedClosure(HirType::Str, Box::new(value))),
            HirType::Symbol => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_symbol_key".to_string())),
                vec![value],
            )),
            HirType::Bool => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bool_to_string".to_string())),
                vec![value],
            )),
            HirType::F64 => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_number_to_string".to_string())),
                vec![value],
            )),
            HirType::BigInt => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_i64_to_string".to_string())),
                vec![value],
            )),
            HirType::Json | HirType::Dynamic | HirType::Dictionary(_) => {
                Ok(HirExpr::JsonAsString(Box::new(value)))
            }
            // `String(value)` performs JavaScript ToPrimitive and therefore
            // honors an opaque object's own `toString`/`valueOf`. Reading it
            // back through JSON first loses that identity (real trigger:
            // crypto-js WordArray implicitly renders as hex in `"x" + word`).
            HirType::JsValue => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_js_handle_to_string".to_string())),
                vec![value],
            )),
            // The operand is a constant, but evaluating it may still have effects.
            HirType::Null | HirType::Undefined => {
                let text = HirExpr::Lit(HirLit::Str(
                    if matches!(self.infer_expr_type(&value)?, HirType::Null) {
                        "null"
                    } else {
                        "undefined"
                    }
                    .to_string(),
                ));
                if matches!(
                    value,
                    HirExpr::Lit(_) | HirExpr::Var(_) | HirExpr::UnionValue(..)
                ) {
                    Ok(text)
                } else {
                    Ok(HirExpr::Block(vec![
                        HirStmt::Expr(value),
                        HirStmt::Return(Some(text)),
                    ]))
                }
            }
            HirType::Optional(payload) => {
                let optional_type = HirType::Optional(payload.clone());
                let name = format!("__thaw_string_optional_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), optional_type.clone());
                let bound = HirExpr::Var(name.clone());
                let present = self.coerce_primitive_to_string(HirExpr::OptionalValue(
                    Box::new(bound.clone()),
                    payload.as_ref().clone(),
                ))?;
                let result = HirExpr::Block(vec![HirStmt::If(
                    HirExpr::OptionalIsNone(Box::new(bound), payload.as_ref().clone()),
                    vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Str(
                        "undefined".to_string(),
                    ))))],
                    vec![HirStmt::Return(Some(present))],
                )]);
                self.wrap_call_argument_bindings(result, &[(name, optional_type, value)])
            }
            HirType::Nullable(payload) => {
                let nullable_type = HirType::Nullable(payload.clone());
                let name = format!("__thaw_string_nullable_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), nullable_type.clone());
                let bound = HirExpr::Var(name.clone());
                let present = self.coerce_primitive_to_string(HirExpr::NullableValue(
                    Box::new(bound.clone()),
                    payload.as_ref().clone(),
                ))?;
                let result = HirExpr::Block(vec![HirStmt::If(
                    HirExpr::NullableIsNone(Box::new(bound), payload.as_ref().clone()),
                    vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Str(
                        "null".to_string(),
                    ))))],
                    vec![HirStmt::Return(Some(present))],
                )]);
                self.wrap_call_argument_bindings(result, &[(name, nullable_type, value)])
            }
            HirType::Nullish(payload) => {
                let nullish_type = HirType::Nullish(payload.clone());
                let name = format!("__thaw_string_nullish_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), nullish_type.clone());
                let bound = HirExpr::Var(name.clone());
                let present = self.coerce_primitive_to_string(HirExpr::NullishValue(
                    Box::new(bound.clone()),
                    payload.as_ref().clone(),
                ))?;
                let result = HirExpr::Block(vec![
                    HirStmt::If(
                        HirExpr::NullishIsNull(Box::new(bound.clone()), payload.as_ref().clone()),
                        vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Str(
                            "null".to_string(),
                        ))))],
                        Vec::new(),
                    ),
                    HirStmt::If(
                        HirExpr::NullishIsUndefined(Box::new(bound), payload.as_ref().clone()),
                        vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Str(
                            "undefined".to_string(),
                        ))))],
                        vec![HirStmt::Return(Some(present))],
                    ),
                ]);
                self.wrap_call_argument_bindings(result, &[(name, nullish_type, value)])
            }
            HirType::Union(members) => {
                let union_type = HirType::Union(members.clone());
                let name = format!("__thaw_string_union_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), union_type.clone());
                let mut statements = Vec::with_capacity(members.len());
                let is_carrier =
                    HirType::Union(members.clone()) == crate::caught_exception_carrier_type();
                for index in 0..members.len() {
                    // A caught object / Json / live JS value (carrier members 6..=9): read it through
                    // the same live Json view `.message` uses, so `String(e)` / `e.toString()` of a
                    // class extending `Error` is `Name: message` rather than `[object Object]`.
                    if is_carrier && (6..=9).contains(&index) {
                        let live = self.caught_carrier_as_json(HirExpr::Var(name.clone()))?;
                        let part = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_json_error_to_string".to_string())),
                            vec![live],
                        );
                        if index + 1 == members.len() {
                            statements.push(HirStmt::Return(Some(part)));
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
                                vec![HirStmt::Return(Some(part))],
                                Vec::new(),
                            ));
                        }
                        continue;
                    }
                    let part = self.coerce_primitive_to_string(HirExpr::UnionValue(
                        Box::new(HirExpr::Var(name.clone())),
                        index,
                        members.clone(),
                    ))?;
                    // A caught `Error` travels as a framed string (carrier member 3);
                    // its string form is `Name: message`, a plain string is unchanged.
                    let part = if index == 3 && is_carrier {
                        HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_error_to_string".to_string())),
                            vec![part],
                        )
                    } else {
                        part
                    };
                    if index + 1 == members.len() {
                        statements.push(HirStmt::Return(Some(part)));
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
                            vec![HirStmt::Return(Some(part))],
                            Vec::new(),
                        ));
                    }
                }
                self.wrap_call_argument_bindings(
                    HirExpr::Block(statements),
                    &[(name, union_type, value)],
                )
            }
            HirType::Object(fields) => {
                // The private Date layout stringifies as `Date.prototype.toString`.
                if HirType::Object(fields.clone()) == date_object_type() {
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_date_to_string".to_string())),
                        vec![HirExpr::PropAccess(
                            Box::new(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_date_assert_native_identity".into())),
                                vec![value],
                            )),
                            HirType::Object(fields),
                            "timestamp".to_string(),
                        )],
                    ));
                }
                if HirType::Object(fields.clone()) == regex_object_type() {
                    return self.regex_to_string_expr(value);
                }
                if let Some(result) =
                    self.invoke_object_to_primitive(value.clone(), &fields, "string")?
                {
                    return Ok(HirExpr::JsonAsString(Box::new(result)));
                }
                if let Some(result) = self.invoke_class_to_primitive(
                    value.clone(),
                    &HirType::Object(fields.clone()),
                    "string",
                )? {
                    return Ok(HirExpr::JsonAsString(Box::new(result)));
                }
                if let Some(result) = self.invoke_object_to_string_method(value.clone(), &fields)? {
                    return Ok(HirExpr::JsonAsString(Box::new(result)));
                }
                // A class extending `Error`/`TypeError`/etc. (see
                // `lower/module/classes.rs`) is a real object with
                // inherited `message`/`name: Str` fields, not the tagged
                // string `new Error(...)` produces directly -- but
                // `throw`ing one (or any other string coercion:
                // `String(value)`, `+`, template literals) needs to
                // recover that same tagged form
                // (`\u{1}<Name>[$<AncestorName>...]\u{1}<message>\u{4}
                // <runtime name>`) so every existing exception reader
                // still understands it, instead of falling into the
                // generic `[object Object]` conversion. The identity
                // chain (`<Name>[$<AncestorName>...]`) is a *static*,
                // compile-time-derived string, used only for
                // `instanceof` matching against an intermediate
                // ancestor (`thaw_error_is_instance`); `.name`/`.stack`/
                // `.toString()` instead read the *runtime* value of the
                // object's own `name` field (a `\u{4}`-tagged override
                // segment, see `thaw_error_name` in thaw-runtime) so a
                // constructor's `this.name = "MyError"` -- or the
                // real-JS-matching default `lower/invocations/calls.rs`'s
                // `super(...)` handling already assigned -- is what
                // actually gets reported, not the (possibly compiler-
                // mangled) class identity string.
                let error_chain = object_type_is_error_family(&HirType::Object(fields.clone()))
                    .then(|| {
                        let (marker, _) = &fields[0];
                        marker
                            .strip_prefix("__thaw_class_identity_")
                            .expect("checked by object_type_is_error_family")
                            .to_string()
                    });
                match error_chain {
                    Some(chain)
                        if fields
                            .iter()
                            .any(|(field, ty)| field == "message" && *ty == HirType::Str)
                            && fields
                                .iter()
                                .any(|(field, ty)| field == "name" && *ty == HirType::Str) =>
                    {
                        let field_list = fields.clone();
                        let object_type = HirType::Object(fields);
                        let binding = format!("__thaw_error_tag_source_{}", self.next_binding);
                        let object_binding = binding.clone();
                        self.next_binding += 1;
                        self.scope.insert(binding.clone(), object_type.clone());
                        let bound = HirExpr::Var(binding.clone());
                        let message = HirExpr::PropAccess(
                            Box::new(bound.clone()),
                            object_type.clone(),
                            "message".to_string(),
                        );
                        let name = HirExpr::PropAccess(
                            Box::new(bound),
                            object_type.clone(),
                            "name".to_string(),
                        );
                        let tagged_message = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_error_frame".to_string())),
                            vec![HirExpr::Lit(HirLit::Str(chain.clone())), message],
                        );
                        let name_marker = HirExpr::Lit(HirLit::Str("\u{4}".to_string()));
                        let tagged_name = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                            vec![name_marker, name],
                        );
                        let result = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                            vec![tagged_message, tagged_name],
                        );
                        // Own fields beyond the built-in ones become properties of the framed value, so
                        // `catch (e: any) { e.status }` / `Object.keys(e)` see them. `name` is an own
                        // enumerable property only when it differs from the inherited built-in name.
                        let default_name = chain
                            .split('$')
                            .skip(1)
                            .find(|part| is_error_family_name(part))
                            .unwrap_or("Error")
                            .to_string();
                        let framed = format!("__thaw_error_throw_frame_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(framed.clone(), HirType::Str);
                        let mut statements = Vec::new();
                        for (field, _) in &field_list {
                            if field.starts_with("__")
                                || field.starts_with('#')
                                || field == "message"
                                || field == "name"
                            {
                                continue;
                            }
                            let read = HirExpr::PropAccess(
                                Box::new(HirExpr::Var(object_binding.clone())),
                                object_type.clone(),
                                field.clone(),
                            );
                            let Ok(encoded) = self.coerce_to_declared(&HirType::Json, read) else {
                                continue;
                            };
                            statements.push(HirStmt::Expr(
                                self.error_set_prop_call(&framed, field, encoded),
                            ));
                        }
                        let name_read = HirExpr::PropAccess(
                            Box::new(HirExpr::Var(object_binding.clone())),
                            object_type.clone(),
                            "name".to_string(),
                        );
                        let name_json =
                            self.coerce_to_declared(&HirType::Json, name_read.clone())?;
                        statements.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(name_read),
                                Box::new(HirExpr::Lit(HirLit::Str(default_name))),
                            ),
                            Vec::new(),
                            vec![HirStmt::Expr(
                                self.error_set_prop_call(&framed, "name", name_json),
                            )],
                        ));
                        // A stack remembered by `Error.captureStackTrace` travels with the throw.
                        let captured = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_object_stack_get".to_string())),
                            vec![
                                HirExpr::Var(object_binding.clone()),
                                HirExpr::Lit(HirLit::Str(String::new())),
                            ],
                        );
                        let captured = self.coerce_to_declared(&HirType::Json, captured)?;
                        statements.push(HirStmt::If(
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_object_stack_has".to_string())),
                                vec![HirExpr::Var(object_binding.clone())],
                            ),
                            vec![HirStmt::Expr(
                                self.error_set_prop_call(&framed, "stack", captured),
                            )],
                            Vec::new(),
                        ));
                        statements.push(HirStmt::Return(Some(HirExpr::Var(framed.clone()))));
                        let result = self.wrap_call_argument_bindings(
                            HirExpr::Block(statements),
                            &[(framed, HirType::Str, result)],
                        )?;
                        self.wrap_call_argument_bindings(
                            result,
                            &[(object_binding, object_type, value)],
                        )
                    }
                    // A plain object/class instance with no `toPrimitive`
                    // falls to real JS's `OrdinaryToPrimitive`, which tries
                    // `toString()` -- inherited from `Object.prototype`
                    // absent an override, whose own algorithm reports
                    // `"[object " + tag + "]"`, consulting the receiver's
                    // own `[Symbol.toStringTag]` getter if it has one
                    // (round32's own class-getter lookup, reused here)
                    // before falling back to the constant `"[object
                    // Object]"` (`__thaw_object_to_string`) every other
                    // class/object literal already gets.
                    _ => {
                        if let Some(result) = self.invoke_class_ordinary_to_primitive(
                            value.clone(),
                            &HirType::Object(fields.clone()),
                            "string",
                        )? {
                            return Ok(HirExpr::JsonAsString(Box::new(result)));
                        }
                        let tag_property = well_known_symbol_key("toStringTag");
                        if let Some(owner) = self.class_instance_accessor_owner(
                            &HirType::Object(fields.clone()),
                            &tag_property,
                        ) {
                            let symbol = class_getter_symbol(&owner, &tag_property, false);
                            if self.signatures.get(&symbol).is_some_and(|signature| {
                                signature.accessor_owner.as_deref() == Some(owner.as_str())
                            }) {
                                let tag = HirExpr::Call(
                                    Box::new(HirExpr::Var(symbol)),
                                    vec![self.assert_class_accessor_receiver(value, &owner)],
                                );
                                return Ok(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                                    vec![
                                        HirExpr::Lit(HirLit::Str("[object ".to_string())),
                                        HirExpr::Call(
                                            Box::new(HirExpr::Var(
                                                "__thaw_string_concat".to_string(),
                                            )),
                                            vec![tag, HirExpr::Lit(HirLit::Str("]".to_string()))],
                                        ),
                                    ],
                                ));
                            }
                        }
                        if let Some(tag) = native_base_tag(&HirType::Object(fields.clone())) {
                            if tag == "Array" {
                                // `${stack}` joins the wrapped array like `Array.prototype.toString`.
                                let projected = self.project_native_base(value)?;
                                return self.coerce_primitive_to_string(projected);
                            } else {
                                let name =
                                    format!("__thaw_native_tag_source_{}", self.next_binding);
                                self.next_binding += 1;
                                let object_type = HirType::Object(fields.clone());
                                self.scope.insert(name.clone(), object_type.clone());
                                return self.wrap_call_argument_bindings(
                                    HirExpr::Lit(HirLit::Str(format!("[object {tag}]"))),
                                    &[(name, object_type, value)],
                                );
                            }
                        }
                        Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_object_to_string".to_string())),
                            vec![value],
                        ))
                    }
                }
            }
            HirType::Array(element) if self.object_has_custom_string_conversion(&element) => {
                // `String([obj])` is `[obj].join()`, which converts each element through its own
                // `toString`.
                let name = format!("__thaw_array_to_string_source_{}", self.next_binding);
                self.next_binding += 1;
                let array_type = HirType::Array(element.clone());
                self.scope.insert(name.clone(), array_type.clone());
                let span = swc_common::DUMMY_SP;
                let join = Expr::Call(CallExpr {
                    span,
                    ctxt: Default::default(),
                    callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                        span,
                        obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.as_str().into(), span))),
                        prop: MemberProp::Ident(swc_ecma_ast::IdentName::new("join".into(), span)),
                    }))),
                    args: Vec::new(),
                    type_args: None,
                });
                let joined = self.lower_expr(&join)?;
                self.wrap_call_argument_bindings(joined, &[(name, array_type, value)])
            }
            HirType::Array(element) => {
                let builtin = match element.as_ref() {
                    HirType::BigInt => {
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_bigint_array_join".into())),
                            vec![value, HirExpr::Lit(HirLit::Str(",".into()))],
                        ));
                    }
                    HirType::F64 => "__thaw_number_array_to_string",
                    HirType::Str => "__thaw_string_array_to_string",
                    HirType::Bool => "__thaw_bool_array_to_string",
                    HirType::Object(_) => "__thaw_object_array_to_string",
                    HirType::Optional(_)
                    | HirType::Nullable(_)
                    | HirType::Nullish(_)
                    | HirType::Undefined
                    | HirType::Null
                    | HirType::Union(_) => {
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_tagged_array_join".into())),
                            vec![value, HirExpr::Lit(HirLit::Str(",".into()))],
                        ));
                    }
                    other => {
                        return Err(format!(
                            "array string conversion does not support element type {other:?}"
                        ))
                    }
                };
                Ok(HirExpr::Call(
                    Box::new(HirExpr::Var(builtin.to_string())),
                    vec![value],
                ))
            }
            HirType::Tuple(elements) => {
                let tuple_type = HirType::Tuple(elements.clone());
                let (tuple, binding) = if matches!(value, HirExpr::Var(_)) {
                    (value, None)
                } else {
                    let name = format!("__thaw_string_tuple_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), tuple_type.clone());
                    (
                        HirExpr::Var(name.clone()),
                        Some((name, tuple_type.clone(), value)),
                    )
                };
                let mut result = HirExpr::Lit(HirLit::Str(String::new()));
                for (index, element) in elements.iter().enumerate() {
                    if index != 0 {
                        result = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                            vec![result, HirExpr::Lit(HirLit::Str(",".to_string()))],
                        );
                    }
                    let part = self.coerce_join_slot_to_string(
                        HirExpr::TypedIndex(
                            Box::new(tuple.clone()),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            element.clone(),
                        ),
                        element,
                    )?;
                    result = HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                        vec![result, part],
                    );
                }
                match binding {
                    Some(binding) => self.wrap_call_argument_bindings(result, &[binding]),
                    None => Ok(result),
                }
            }
            // A caught native value (tags 20-29) carries no contents, only its
            // category: Map/Set/WeakMap/WeakSet/Promise have a fixed
            // `Object.prototype.toString` tag; Array/Bytes/Tuple would need a
            // throw-time snapshot and fail explicitly when actually reached.
            HirType::NativeException => {
                let tag_name = "__thaw_string_native_tag".to_string();
                let tag = HirExpr::Var(tag_name.clone());
                let mut body = HirExpr::ThrowValue(
                    Box::new(HirExpr::Lit(HirLit::Str(
                        "caught native value cannot be converted to a string".into(),
                    ))),
                    Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                );
                for (tag_value, text) in [
                    (29, "[object Promise]"),
                    (26, "[object WeakSet]"),
                    (25, "[object Set]"),
                    (24, "[object WeakMap]"),
                    (23, "[object Map]"),
                    (28, "function () { [native code] }"),
                ] {
                    body = HirExpr::Conditional(
                        Box::new(HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(tag.clone()),
                            Box::new(HirExpr::Lit(HirLit::I64(tag_value))),
                        )),
                        Box::new(HirExpr::Lit(HirLit::Str(text.into()))),
                        Box::new(body),
                        HirType::Str,
                    );
                }
                Ok(HirExpr::Call(
                    Box::new(HirExpr::Lambda(
                        Vec::new(),
                        vec![HirParam {
                            name: tag_name,
                            ty: HirType::I64,
                        }],
                        HirType::Str,
                        Box::new(body),
                    )),
                    vec![HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_native_exception_tag".to_string())),
                        vec![value],
                    )],
                ))
            }
            other => Err(format!(
                "string concatenation cannot convert native type {other:?}"
            )),
        }
    }

    /// Join slots use the empty string for absent elements, while
    /// ordinary `String(value)` keeps "null" and "undefined".
    fn coerce_join_slot_to_string(
        &mut self,
        value: HirExpr,
        ty: &HirType,
    ) -> Result<HirExpr, String> {
        let empty = || HirExpr::Lit(HirLit::Str(String::new()));
        match ty {
            HirType::Null | HirType::Undefined => Ok(empty()),
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                let name = format!("__thaw_join_slot_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let bound = HirExpr::Var(name.clone());
                let kind = match ty {
                    HirType::Optional(_) => AbsenceKind::Optional,
                    HirType::Nullable(_) => AbsenceKind::Nullable,
                    HirType::Nullish(_) => AbsenceKind::Nullish,
                    _ => unreachable!(),
                };
                let is_none = self.absence_is_none(kind, bound.clone(), payload.as_ref().clone());
                let present = self.absence_value(kind, bound, payload.as_ref().clone());
                let text = self.coerce_join_slot_to_string(present, payload)?;
                let result = HirExpr::Conditional(
                    Box::new(is_none),
                    Box::new(empty()),
                    Box::new(text),
                    HirType::Str,
                );
                self.wrap_call_argument_bindings(result, &[(name, ty.clone(), value)])
            }
            HirType::Union(members) => {
                let name = format!("__thaw_join_union_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let mut statements = Vec::with_capacity(members.len());
                for (index, member) in members.iter().enumerate() {
                    let part = self.coerce_join_slot_to_string(
                        HirExpr::UnionValue(
                            Box::new(HirExpr::Var(name.clone())),
                            index,
                            members.clone(),
                        ),
                        member,
                    )?;
                    if index + 1 == members.len() {
                        statements.push(HirStmt::Return(Some(part)));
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
                            vec![HirStmt::Return(Some(part))],
                            Vec::new(),
                        ));
                    }
                }
                self.wrap_call_argument_bindings(
                    HirExpr::Block(statements),
                    &[(name, ty.clone(), value)],
                )
            }
            HirType::Json | HirType::JsValue => {
                let name = format!("__thaw_join_dynamic_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let bound = HirExpr::Var(name.clone());
                let is_nullish = if *ty == HirType::Json {
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_is_nullish".to_string())),
                        vec![bound.clone()],
                    )
                } else {
                    self.dynamic_value_is_nullish(bound.clone())
                };
                let present = self.coerce_primitive_to_string(bound)?;
                let result = HirExpr::Conditional(
                    Box::new(is_nullish),
                    Box::new(empty()),
                    Box::new(present),
                    HirType::Str,
                );
                self.wrap_call_argument_bindings(result, &[(name, ty.clone(), value)])
            }
            _ => self.coerce_primitive_to_string(value),
        }
    }

    fn join_tuple(
        &mut self,
        value: HirExpr,
        elements: Vec<HirType>,
        separator: HirExpr,
    ) -> Result<HirExpr, String> {
        let tuple_type = HirType::Tuple(elements.clone());
        let tuple_name = format!("__thaw_join_tuple_{}", self.next_binding);
        self.next_binding += 1;
        let separator_name = format!("__thaw_join_separator_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(tuple_name.clone(), tuple_type.clone());
        self.scope.insert(separator_name.clone(), HirType::Str);
        let tuple = HirExpr::Var(tuple_name.clone());
        let separator_var = HirExpr::Var(separator_name.clone());
        let mut result = HirExpr::Lit(HirLit::Str(String::new()));
        for (index, element) in elements.into_iter().enumerate() {
            if index != 0 {
                result = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                    vec![result, separator_var.clone()],
                );
            }
            let part = self.coerce_join_slot_to_string(
                HirExpr::TypedIndex(
                    Box::new(tuple.clone()),
                    Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                    element.clone(),
                ),
                &element,
            )?;
            result = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                vec![result, part],
            );
        }
        self.wrap_call_argument_bindings(
            result,
            &[
                (tuple_name, tuple_type, value),
                (separator_name, HirType::Str, separator),
            ],
        )
    }

    /// Native values that cross into `any` as an interned live view, which therefore have an identity.
    fn has_live_view_identity(&mut self, ty: &HirType) -> bool {
        // The comparison coerces under an `any` slot, which is what makes a decorated class live.
        let nested = std::mem::replace(&mut self.alias_native_arrays, true);
        let live = self.has_live_view_identity_inner(ty);
        self.alias_native_arrays = nested;
        live
    }

    fn has_live_view_identity_inner(&self, ty: &HirType) -> bool {
        match ty {
            HirType::Array(_) => true,
            HirType::Map(..) | HirType::Set(_) => Self::native_collection_view_supported(ty),
            // Plain fixed objects already compare through the owner projection below.
            HirType::Object(_) => self.class_instance_supports_live_methods(ty),
            _ => false,
        }
    }

    fn coerce_live_view_operand(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let nested = std::mem::replace(&mut self.alias_native_arrays, true);
        let view = self.coerce_to_declared(&HirType::Json, value);
        self.alias_native_arrays = nested;
        view
    }

    /// Shared by ordinary strict operators and switch case tests. Both source
    /// operands are bound before any kind dispatch, including a static false.
    fn lower_strict_equality(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        // Two native byte values are the same object when they are the same view record
        // (`buf.buffer` returns one `ArrayBuffer` record per store); their array handles are fresh per read.
        if self.infer_expr_type_inner(&lhs)?.is_bytes() && self.infer_expr_type_inner(&rhs)?.is_bytes() {
            let identity = |value: HirExpr| {
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_bytes_kind".into())),
                    vec![value, HirExpr::Lit(HirLit::F64(3.0))],
                )
            };
            return Ok(HirExpr::BinOp(BinOp::EqEqEq, Box::new(identity(lhs)), Box::new(identity(rhs))));
        }
        let lhs_type = self.infer_expr_type(&lhs)?;
        let rhs_type = self.infer_expr_type(&rhs)?;
        // A caught Error keeps the framed text pointer of the thrown value. When the caught
        // string member is that same allocation, the two are the same Error, so identity holds.
        // Every other pair, including plain string equality, keeps the general comparison.
        if !self.text_identity_pending {
            let carrier = crate::caught_exception_carrier_type();
            let is_var = |value: &HirExpr| matches!(value, HirExpr::Var(_));
            let pair = (lhs_type == carrier
                && rhs_type == HirType::Str
                && is_var(&lhs)
                && is_var(&rhs))
            .then_some((lhs.clone(), rhs.clone()))
            .or_else(|| {
                (rhs_type == carrier && lhs_type == HirType::Str && is_var(&lhs) && is_var(&rhs))
                    .then_some((rhs.clone(), lhs.clone()))
            });
            if let Some((carrier_value, text_value)) = pair {
                let HirType::Union(members) = carrier.clone() else {
                    unreachable!()
                };
                let index = members
                    .iter()
                    .position(|m| m == &HirType::Str)
                    .expect("caught exception carrier has a Str member");
                self.text_identity_pending = true;
                let general = self.lower_strict_equality(lhs.clone(), rhs.clone());
                self.text_identity_pending = false;
                let general = general?;
                let active = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::UnionTag(
                        Box::new(carrier_value.clone()),
                        members.clone(),
                    )),
                    Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                );
                let text_member = HirExpr::UnionValue(Box::new(carrier_value), index, members);
                let same = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_str_pointer_same".into())),
                    vec![text_member, text_value],
                );
                let identical = HirExpr::Conditional(
                    Box::new(same),
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                    Box::new(general.clone()),
                    HirType::Bool,
                );
                return Ok(HirExpr::Conditional(
                    Box::new(active),
                    Box::new(identical),
                    Box::new(general),
                    HirType::Bool,
                ));
            }
        }
        // A `Map`/`Set`/`Array` subclass instance is the wrapped collection itself in JavaScript:
        // `const a: number[] = stack; a === stack`.
        if native_base_type(&lhs_type).is_some_and(|base| *base == rhs_type) {
            let lhs = self.project_native_base(lhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        if native_base_type(&rhs_type).is_some_and(|base| *base == lhs_type) {
            let rhs = self.project_native_base(rhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        // A dictionary shares the Json representation; `undefined` is the Json sentinel
        // (e.g. a regex result's `.groups` without named groups).
        if matches!(lhs_type, HirType::Dictionary(_)) && matches!(rhs_type, HirType::Undefined | HirType::Null) {
            return self.lower_strict_equality(HirExpr::TypedClosure(HirType::Json, Box::new(lhs)), rhs);
        }
        if matches!(rhs_type, HirType::Dictionary(_)) && matches!(lhs_type, HirType::Undefined | HirType::Null) {
            return self.lower_strict_equality(lhs, HirExpr::TypedClosure(HirType::Json, Box::new(rhs)));
        }
        // `got[1] === assert.fail`: against a dynamic value a builtin compares as the real function.
        if matches!(lhs_type, HirType::Json | HirType::JsValue) && builtin_wrapper_reference(&rhs).is_some() {
            let rhs = self.coerce_to_declared(&lhs_type, rhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        if matches!(rhs_type, HirType::Json | HirType::JsValue) && builtin_wrapper_reference(&lhs).is_some() {
            let lhs = self.coerce_to_declared(&rhs_type, lhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        // A Symbol against `any` compares as its wire text (how `any` holds a Symbol).
        if lhs_type == HirType::Symbol && rhs_type == HirType::Json {
            let lhs = self.coerce_to_declared(&HirType::Json, lhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        if rhs_type == HirType::Symbol && lhs_type == HirType::Json {
            let rhs = self.coerce_to_declared(&HirType::Json, rhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        let source_lhs_type = lhs_type.clone();
        let source_rhs_type = rhs_type.clone();
        // Two statically numeric operands compare directly: the float compare is
        // NaN-unequal and -0 == 0, exactly as Strict Equality. The general path below
        // would bind both operands into call-argument closures on every evaluation.
        if lhs_type == HirType::F64 && rhs_type == HirType::F64 {
            return Ok(HirExpr::BinOp(BinOp::EqEqEq, Box::new(lhs), Box::new(rhs)));
        }
        // An `any` operand against a native object/array it may alias: compare the live views
        // (interned per native pointer), so `view === owner` holds like in Node.
        if lhs_type == HirType::Json && self.has_live_view_identity(&rhs_type) {
            let rhs = self.coerce_live_view_operand(rhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        if rhs_type == HirType::Json && self.has_live_view_identity(&lhs_type) {
            let lhs = self.coerce_live_view_operand(lhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        // A live handle (a mutated `any` callback parameter is retyped `JsValue`) against a native
        // object/array it may alias.
        if lhs_type == HirType::JsValue && self.has_live_view_identity(&rhs_type) {
            let rhs = self.coerce_live_view_operand(rhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        if rhs_type == HirType::JsValue && self.has_live_view_identity(&lhs_type) {
            let lhs = self.coerce_live_view_operand(lhs)?;
            return self.lower_strict_equality(lhs, rhs);
        }
        // The sparse-array index check needs the original TypedIndex shape.
        // Its helper binds the index expression first and then the undefined
        // operand, so it remains a separate source-order-preserving path.
        let sparse_index = |value: &HirExpr,
                            other: &HirType,
                            this: &Self|
         -> Result<bool, String> {
            let HirExpr::TypedIndex(array, _, _) = value else {
                return Ok(false);
            };
            if *other != HirType::Undefined {
                return Ok(false);
            }
            let HirType::Array(element) = this.infer_expr_type(array)? else {
                return Ok(false);
            };
            Ok(!matches!(
                element.as_ref(),
                HirType::Optional(_) | HirType::Nullish(_) | HirType::Undefined
            ) && !matches!(element.as_ref(), HirType::Union(members) if members.contains(&HirType::Undefined)))
        };
        if sparse_index(&lhs, &rhs_type, self)? {
            if let Some(result) =
                self.lower_optional_undefined_equality(lhs.clone(), rhs.clone())?
            {
                return Ok(result);
            }
        }
        if sparse_index(&rhs, &lhs_type, self)? {
            let result = self
                .lower_optional_undefined_equality(rhs.clone(), HirExpr::Lit(HirLit::Undefined))?
                .ok_or("sparse index equality did not lower")?;
            let name = format!("__thaw_strict_undefined_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), lhs_type.clone());
            return self.wrap_call_argument_bindings(result, &[(name, lhs_type, lhs)]);
        }
        let dynamic_nullish_literal = if lhs_type == HirType::JsValue
            && matches!(&rhs, HirExpr::Lit(HirLit::Null | HirLit::Undefined))
        {
            Some(matches!(&rhs, HirExpr::Lit(HirLit::Null)))
        } else if rhs_type == HirType::JsValue
            && matches!(&lhs, HirExpr::Lit(HirLit::Null | HirLit::Undefined))
        {
            Some(matches!(&lhs, HirExpr::Lit(HirLit::Null)))
        } else {
            None
        };
        if let Some(compare_null) = dynamic_nullish_literal {
            let value = if lhs_type == HirType::JsValue {
                lhs
            } else {
                rhs
            };
            // Evaluate the live operand before the bootstrap helper's global lookup.
            let name = format!("__thaw_strict_dynamic_nullish_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::JsValue);
            let bound = HirExpr::Var(name.clone());
            let result = if compare_null {
                self.dynamic_value_is_null(bound.clone())
            } else {
                self.dynamic_value_is_undefined(bound)
            };
            return self.wrap_call_argument_bindings(result, &[(name, HirType::JsValue, value)]);
        }
        let lhs_name = format!("__thaw_strict_left_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_name = format!("__thaw_strict_right_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_name.clone(), lhs_type.clone());
        self.scope.insert(rhs_name.clone(), rhs_type.clone());
        let left = HirExpr::Var(lhs_name.clone());
        let right = HirExpr::Var(rhs_name.clone());
        let caught_identity = Self::caught_object_identity(&left, &lhs_type, &right, &rhs_type)
            .or_else(|| Self::caught_object_identity(&right, &rhs_type, &left, &lhs_type));
        let carrier_type = crate::caught_exception_carrier_type();
        let carrier_members = match &carrier_type {
            HirType::Union(members) => members.clone(),
            _ => unreachable!("caught exception carrier must remain a union"),
        };
        let native_exception_test = |value: &HirExpr, ty: &HirType| {
            (ty == &carrier_type).then(|| {
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(HirExpr::UnionTag(
                        Box::new(value.clone()),
                        carrier_members.clone(),
                    )),
                    Box::new(HirExpr::Lit(HirLit::F64(9.0))),
                )
            })
        };
        let lhs_native_test = native_exception_test(&left, &lhs_type);
        let rhs_native_test = native_exception_test(&right, &rhs_type);
        let native_exception_guard = match (lhs_native_test, rhs_native_test) {
            (Some(lhs), Some(rhs)) => {
                Some(Self::strict_if(lhs, HirExpr::Lit(HirLit::Bool(true)), rhs))
            }
            (Some(test), None) | (None, Some(test)) => Some(test),
            (None, None) => None,
        };
        // Native exception values have no general Json identity projection.
        // Keep the established native-function owner comparison for this
        // active carrier member, and make other native-vs-typed comparisons
        // false without attempting a lossy or throwing Json conversion.
        let native_exception_result = if lhs_type == carrier_type && rhs_type == carrier_type {
            // Compare both original carrier operands in the native union
            // path. Its active NativeException member reaches
            // thaw_exception_native_same, which compares provenance owner
            // identity instead of a lossy Json projection.
            Some(HirExpr::UnionIsEqual(
                Box::new(left.clone()),
                Box::new(right.clone()),
                carrier_members.clone(),
            ))
        } else if lhs_type == carrier_type && Self::contains_function_value(&rhs_type) {
            Some(self.function_present_pair(
                HirExpr::UnionValue(Box::new(left.clone()), 9, carrier_members.clone()),
                &HirType::NativeException,
                right.clone(),
                &rhs_type,
                true,
            )?)
        } else if rhs_type == carrier_type && Self::contains_function_value(&lhs_type) {
            Some(self.function_present_pair(
                left.clone(),
                &lhs_type,
                HirExpr::UnionValue(Box::new(right.clone()), 9, carrier_members.clone()),
                &HirType::NativeException,
                true,
            )?)
        } else {
            None
        };
        // Preserve the carrier's native allocation identity before adapting it.
        // All other strict comparisons must compare its active original value,
        // not the tagged carrier record itself.
        let (left, right, lhs_type, rhs_type) = if caught_identity.is_some() {
            (left, right, lhs_type, rhs_type)
        } else {
            let mut left_type = lhs_type;
            let mut right_type = rhs_type;
            let left = if left_type == carrier_type {
                left_type = HirType::Json;
                self.caught_carrier_as_json(left)?
            } else {
                left
            };
            let right = if right_type == carrier_type {
                right_type = HirType::Json;
                self.caught_carrier_as_json(right)?
            } else {
                right
            };
            (left, right, left_type, right_type)
        };
        let tagged_function_pair = Self::has_tagged_identity_value(&lhs_type)
            || Self::has_tagged_identity_value(&rhs_type);
        let left_for_observable_absence = left.clone();
        let right_for_observable_absence = right.clone();
        let base = if let Some(identity) = caught_identity {
            identity
        } else if matches!(lhs_type, HirType::Object(_) | HirType::Recursive(_))
            && matches!(rhs_type, HirType::Object(_) | HirType::Recursive(_))
            && (lhs_type.contains_recursive() || rhs_type.contains_recursive())
            && lhs_type.same_modulo_recursive(&rhs_type)
        {
            // One native layout seen at two unrolling depths (a Recursive-typed receiver's method
            // result): the same allocation compares by pointer, not through a function-field walk.
            HirExpr::BinOp(BinOp::EqEqEq, Box::new(left.clone()), Box::new(right.clone()))
        } else if lhs_type == HirType::JsValue
            && matches!(&rhs_type, HirType::Optional(p) if matches!(p.as_ref(), HirType::Str | HirType::F64 | HirType::Bool))
        {
            // A dynamic value against an optional scalar compares by value, not as a function identity.
            self.strict_handle_vs_native(left, right, &rhs_type)?
        } else if rhs_type == HirType::JsValue
            && matches!(&lhs_type, HirType::Optional(p) if matches!(p.as_ref(), HirType::Str | HirType::F64 | HirType::Bool))
        {
            self.strict_handle_vs_native(right, left, &lhs_type)?
        } else if tagged_function_pair {
            self.function_present_pair(left.clone(), &lhs_type, right.clone(), &rhs_type, true)?
        } else if let Some(result) =
            self.strict_optional_json_pair(left.clone(), &lhs_type, right.clone(), &rhs_type)?
        {
            result
        } else if let Some(result) =
            self.lower_optional_undefined_equality(left.clone(), right.clone())?
        {
            result
        } else if let Some(result) =
            self.lower_scalar_union_pair(left.clone(), &lhs_type, right.clone(), &rhs_type, false)?
        {
            result
        } else if lhs_type == HirType::Json && rhs_type == HirType::Json {
            self.strict_json_pair(left, right)?
        } else if lhs_type == HirType::JsValue && rhs_type == HirType::JsValue {
            self.call_dynamic_strict_comparator(
                crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
                Vec::new(),
                vec![left, right],
            )?
        } else if lhs_type == HirType::JsValue {
            self.strict_handle_vs_native(left, right, &rhs_type)?
        } else if rhs_type == HirType::JsValue {
            self.strict_handle_vs_native(right, left, &lhs_type)?
        } else if lhs_type == HirType::Json {
            self.strict_json_vs_native(left, right, &rhs_type)?
        } else if rhs_type == HirType::Json {
            self.strict_json_vs_native(right, left, &lhs_type)?
        } else if matches!(
            (&lhs_type, &rhs_type),
            (HirType::StrLiteral(_), HirType::Str)
                | (HirType::Str, HirType::StrLiteral(_))
                | (HirType::StrLiteral(_), HirType::StrLiteral(_))
        ) {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::TypedClosure(HirType::Str, Box::new(left))),
                Box::new(HirExpr::TypedClosure(HirType::Str, Box::new(right))),
            )
        } else if matches!(
            &lhs_type,
            HirType::Function(_, _)
                | HirType::CallableFunction(..)
                | HirType::OverloadedFunction(..)
        ) && rhs_type == HirType::Undefined
        {
            Self::function_pointer_is_undefined(left, &lhs_type)
        } else if matches!(
            &rhs_type,
            HirType::Function(_, _)
                | HirType::CallableFunction(..)
                | HirType::OverloadedFunction(..)
        ) && lhs_type == HirType::Undefined
        {
            Self::function_pointer_is_undefined(right, &rhs_type)
        } else if lhs_type == rhs_type
            || Self::strict_reference_type(&lhs_type) && Self::strict_reference_type(&rhs_type)
        {
            HirExpr::BinOp(BinOp::EqEqEq, Box::new(left), Box::new(right))
        } else {
            HirExpr::Lit(HirLit::Bool(false))
        };
        let result = if Self::has_tagged_identity_value(&lhs_type)
            || Self::has_tagged_identity_value(&rhs_type)
        {
            let left_status_name = format!("__thaw_strict_left_status_{}", self.next_binding);
            self.next_binding += 1;
            let right_status_name = format!("__thaw_strict_right_status_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(left_status_name.clone(), HirType::F64);
            self.scope.insert(right_status_name.clone(), HirType::F64);
            let left_status = HirExpr::Var(left_status_name.clone());
            let right_status = HirExpr::Var(right_status_name.clone());
            let zero = || HirExpr::Lit(HirLit::F64(0.0));
            let both_present = HirExpr::Conditional(
                Box::new(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(left_status.clone()),
                    Box::new(zero()),
                )),
                Box::new(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(right_status.clone()),
                    Box::new(zero()),
                )),
                Box::new(HirExpr::Lit(HirLit::Bool(false))),
                HirType::Bool,
            );
            let left_status_expr =
                self.function_observable_absence(left_for_observable_absence, &lhs_type);
            let right_status_expr =
                self.function_observable_absence(right_for_observable_absence, &rhs_type);
            self.wrap_call_argument_bindings(
                HirExpr::Conditional(
                    Box::new(both_present),
                    Box::new(base),
                    Box::new(HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(left_status),
                        Box::new(right_status),
                    )),
                    HirType::Bool,
                ),
                &[
                    (left_status_name, HirType::F64, left_status_expr),
                    (right_status_name, HirType::F64, right_status_expr),
                ],
            )?
        } else {
            base
        };
        // Keep native-exception dispatch outside observable-absence checks too:
        // those checks may inspect the Json projection of the normal branch.
        let result = if let Some(guard) = native_exception_guard {
            Self::strict_if(
                guard,
                native_exception_result.unwrap_or(HirExpr::Lit(HirLit::Bool(false))),
                result,
            )
        } else {
            result
        };
        self.wrap_call_argument_bindings(
            result,
            &[
                (lhs_name, source_lhs_type, lhs),
                (rhs_name, source_rhs_type, rhs),
            ],
        )
    }

    /// Compare an exact Optional<Json> only after checking presence. Map.get
    /// uses this representation to distinguish a missing key from a stored
    /// Json undefined while preserving the existing Json/live comparison for
    /// the present payload.
    fn strict_optional_json_pair(
        &mut self,
        left: HirExpr,
        left_type: &HirType,
        right: HirExpr,
        right_type: &HirType,
    ) -> Result<Option<HirExpr>, String> {
        if matches!(left_type, HirType::Optional(payload) if payload.as_ref() == &HirType::Json) {
            let present = self.lower_strict_equality(
                HirExpr::OptionalValue(Box::new(left.clone()), HirType::Json),
                right.clone(),
            )?;
            let absent = self.lower_strict_equality(HirExpr::Lit(HirLit::Undefined), right)?;
            return Ok(Some(Self::strict_if(
                HirExpr::OptionalIsNone(Box::new(left), HirType::Json),
                absent,
                present,
            )));
        }
        if matches!(right_type, HirType::Optional(payload) if payload.as_ref() == &HirType::Json) {
            let present = self.lower_strict_equality(
                left.clone(),
                HirExpr::OptionalValue(Box::new(right.clone()), HirType::Json),
            )?;
            let absent = self.lower_strict_equality(left, HirExpr::Lit(HirLit::Undefined))?;
            return Ok(Some(Self::strict_if(
                HirExpr::OptionalIsNone(Box::new(right), HirType::Json),
                absent,
                present,
            )));
        }
        Ok(None)
    }

    /// `caught === original` for a thrown native object: the carrier keeps the owner pointer of the
    /// original (member 6), so identity is the active tag plus pointer equality with that object.
    fn caught_object_identity(
        carrier: &HirExpr,
        carrier_type: &HirType,
        object: &HirExpr,
        object_type: &HirType,
    ) -> Option<HirExpr> {
        let carrier_members = match carrier_type {
            HirType::Union(members) if *carrier_type == crate::caught_exception_carrier_type() => {
                members
            }
            _ => return None,
        };
        if !matches!(object_type, HirType::Object(fields) if !fields.is_empty()) {
            return None;
        }
        Some(Self::strict_if(
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::UnionTag(
                    Box::new(carrier.clone()),
                    carrier_members.clone(),
                )),
                Box::new(HirExpr::Lit(HirLit::F64(6.0))),
            ),
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::UnionValue(
                    Box::new(carrier.clone()),
                    6,
                    carrier_members.clone(),
                )),
                Box::new(object.clone()),
            ),
            HirExpr::Lit(HirLit::Bool(false)),
        ))
    }

    fn strict_if(condition: HirExpr, yes: HirExpr, no: HirExpr) -> HirExpr {
        HirExpr::Conditional(
            Box::new(condition),
            Box::new(yes),
            Box::new(no),
            HirType::Bool,
        )
    }

    fn strict_json_handle(json: HirExpr) -> HirExpr {
        HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_borrowed_handle_id".into())),
            vec![json],
        )
    }

    fn strict_has_handle(handle: HirExpr) -> HirExpr {
        Self::strict_if(
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(handle),
                Box::new(HirExpr::Lit(HirLit::I64(0))),
            ),
            HirExpr::Lit(HirLit::Bool(false)),
            HirExpr::Lit(HirLit::Bool(true)),
        )
    }

    fn strict_handle_value(handle: HirExpr) -> HirExpr {
        HirExpr::TypedClosure(HirType::JsValue, Box::new(handle))
    }

    fn strict_json_pair(&mut self, left: HirExpr, right: HirExpr) -> Result<HirExpr, String> {
        let left_handle = Self::strict_json_handle(left.clone());
        let right_handle = Self::strict_json_handle(right.clone());
        let both_handles = self.call_dynamic_strict_comparator(
            crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
            Vec::new(),
            vec![
                Self::strict_handle_value(left_handle.clone()),
                Self::strict_handle_value(right_handle.clone()),
            ],
        )?;
        let left_to_right = self.strict_handle_vs_json(
            Self::strict_handle_value(left_handle.clone()),
            right.clone(),
        )?;
        let right_to_left = self.strict_handle_vs_json(
            Self::strict_handle_value(right_handle.clone()),
            left.clone(),
        )?;
        let native = HirExpr::BinOp(BinOp::EqEqEq, Box::new(left), Box::new(right));
        Ok(Self::strict_if(
            Self::strict_has_handle(left_handle),
            Self::strict_if(
                Self::strict_has_handle(right_handle.clone()),
                both_handles,
                left_to_right,
            ),
            Self::strict_if(Self::strict_has_handle(right_handle), right_to_left, native),
        ))
    }

    fn strict_json_vs_native(
        &mut self,
        json: HirExpr,
        native: HirExpr,
        ty: &HirType,
    ) -> Result<HirExpr, String> {
        // `any === (string | undefined)`: absent compares as `undefined`, present as the payload.
        if let HirType::Optional(payload) = ty {
            let present = self.strict_json_vs_native(
                json.clone(),
                HirExpr::OptionalValue(Box::new(native.clone()), payload.as_ref().clone()),
                payload,
            )?;
            let absent = self.lower_strict_equality(json, HirExpr::Lit(HirLit::Undefined))?;
            return Ok(Self::strict_if(
                HirExpr::OptionalIsNone(Box::new(native), payload.as_ref().clone()),
                absent,
                present,
            ));
        }
        if matches!(ty, HirType::Object(fields)
            if !fields.iter().any(|(name, _)| name.starts_with("__thaw_class_identity_\u{1e}"))
                && Self::fixed_object_supports_live_projection(ty))
        {
            let projected = self.coerce_to_declared(&HirType::Json, native)?;
            return self.strict_json_pair(json, projected);
        }
        let handle = Self::strict_json_handle(json.clone());
        let live = self.strict_handle_vs_native(
            Self::strict_handle_value(handle.clone()),
            native.clone(),
            ty,
        )?;
        let plain = match ty {
            HirType::Dictionary(_) => HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(json),
                Box::new(HirExpr::TypedClosure(HirType::Json, Box::new(native))),
            ),
            HirType::BigInt => HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(json),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_receiver_bigint".into())),
                    vec![native],
                )),
            ),
            HirType::StrLiteral(_) => {
                let boxed = self.wrap_native_value_as_json(
                    HirExpr::TypedClosure(HirType::Str, Box::new(native)),
                    HirType::Str,
                )?;
                HirExpr::BinOp(BinOp::EqEqEq, Box::new(json), Box::new(boxed))
            }
            HirType::F64 | HirType::Str | HirType::Bool | HirType::Null | HirType::Undefined => {
                let boxed = self.wrap_native_value_as_json(native, ty.clone())?;
                HirExpr::BinOp(BinOp::EqEqEq, Box::new(json), Box::new(boxed))
            }
            _ => HirExpr::Lit(HirLit::Bool(false)),
        };
        Ok(Self::strict_if(
            Self::strict_has_handle(handle),
            live,
            plain,
        ))
    }

    fn strict_handle_vs_json(&mut self, handle: HirExpr, json: HirExpr) -> Result<HirExpr, String> {
        let borrowed = Self::strict_json_handle(json.clone());
        let both_handles = self.call_dynamic_strict_comparator(
            crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
            Vec::new(),
            vec![handle.clone(), Self::strict_handle_value(borrowed.clone())],
        )?;
        let kind = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_typeof".into())),
            vec![json.clone()],
        );
        let test_kind = |name: &str| {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(kind.clone()),
                Box::new(HirExpr::Lit(HirLit::Str(name.into()))),
            )
        };
        let string = self.call_dynamic_strict_comparator(
            crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
            vec![json.clone()],
            vec![handle.clone()],
        )?;
        let number = self.strict_handle_vs_native(
            handle.clone(),
            HirExpr::JsonAsNumber(Box::new(json.clone())),
            &HirType::F64,
        )?;
        let boolean = self.call_dynamic_strict_comparator(
            crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
            vec![json.clone()],
            vec![handle.clone()],
        )?;
        let bigint_digits = self.coerce_to_declared(
            &HirType::Json,
            HirExpr::JsonAsString(Box::new(json.clone())),
        )?;
        let bigint = self.call_dynamic_strict_comparator(
            "__thaw_strict_equal_bigint_dynamic",
            vec![bigint_digits],
            vec![handle.clone()],
        )?;
        let undefined = self.call_dynamic_strict_comparator(
            "__thaw_strict_equal_undefined_dynamic",
            Vec::new(),
            vec![handle.clone()],
        )?;
        let null = self.call_dynamic_strict_comparator(
            "__thaw_strict_equal_null_dynamic",
            Vec::new(),
            vec![handle.clone()],
        )?;
        // A native container reaches the JS realm as a shadow tagged with its origin serial, so a
        // live JS object is `===` to it exactly when it is that container's shadow.
        let identity = self.call_dynamic_strict_comparator(
            crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
            vec![json.clone()],
            vec![handle],
        )?;
        let object = Self::strict_if(
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_null".into())),
                vec![json],
            ),
            null,
            identity,
        );
        let native = Self::strict_if(
            test_kind("string"),
            string,
            Self::strict_if(
                test_kind("number"),
                number,
                Self::strict_if(
                    test_kind("boolean"),
                    boolean,
                    Self::strict_if(
                        test_kind("bigint"),
                        bigint,
                        Self::strict_if(test_kind("undefined"), undefined, object),
                    ),
                ),
            ),
        );
        Ok(Self::strict_if(
            Self::strict_has_handle(borrowed),
            both_handles,
            native,
        ))
    }

    fn strict_handle_vs_native(
        &mut self,
        handle: HirExpr,
        native: HirExpr,
        ty: &HirType,
    ) -> Result<HirExpr, String> {
        // A dynamic value against `T | undefined`: absent compares as `undefined`, present as the payload.
        if let HirType::Optional(payload) = ty {
            let present = self.strict_handle_vs_native(
                handle.clone(),
                HirExpr::OptionalValue(Box::new(native.clone()), payload.as_ref().clone()),
                payload,
            )?;
            let absent = self.lower_strict_equality(handle, HirExpr::Lit(HirLit::Undefined))?;
            return Ok(Self::strict_if(
                HirExpr::OptionalIsNone(Box::new(native), payload.as_ref().clone()),
                absent,
                present,
            ));
        }
        let (helper, json) = match ty {
            HirType::F64 => {
                let text = self.coerce_primitive_to_string(native)?;
                let json = self.coerce_to_declared(&HirType::Json, text)?;
                ("__thaw_strict_equal_number_dynamic", vec![json])
            }
            HirType::BigInt => {
                let text = self.bigint_decimal_string(native, ty)?;
                let json = self.coerce_to_declared(&HirType::Json, text)?;
                ("__thaw_strict_equal_bigint_dynamic", vec![json])
            }
            HirType::Str => (
                crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
                vec![self.coerce_to_declared(&HirType::Json, native)?],
            ),
            HirType::StrLiteral(_) => (
                crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
                vec![self.coerce_to_declared(
                    &HirType::Json,
                    HirExpr::TypedClosure(HirType::Str, Box::new(native)),
                )?],
            ),
            HirType::Bool => (
                crate::compiler_helpers::STRICT_EQUAL_DYNAMIC,
                vec![self.coerce_to_declared(&HirType::Json, native)?],
            ),
            HirType::Null => ("__thaw_strict_equal_null_dynamic", Vec::new()),
            HirType::Undefined => ("__thaw_strict_equal_undefined_dynamic", Vec::new()),
            HirType::Json => return self.strict_handle_vs_json(handle, native),
            HirType::Dictionary(_) => {
                return self.strict_handle_vs_json(
                    handle,
                    HirExpr::TypedClosure(HirType::Json, Box::new(native)),
                )
            }
            _ => return Ok(HirExpr::Lit(HirLit::Bool(false))),
        };
        self.call_dynamic_strict_comparator(helper, json, vec![handle])
    }

    fn strict_reference_type(ty: &HirType) -> bool {
        matches!(
            ty,
            HirType::Object(_)
                | HirType::Dictionary(_)
                | HirType::Array(_)
                | HirType::Tuple(_)
                | HirType::Bytes
                | HirType::Map(_, _)
                | HirType::WeakMap(_, _)
                | HirType::Set(_)
                | HirType::WeakSet(_)
                | HirType::Promise(_)
                | HirType::Function(_, _)
                | HirType::CallableFunction(..)
        )
    }

    fn call_dynamic_strict_comparator(
        &mut self,
        name: &str,
        json_values: Vec<HirExpr>,
        handles: Vec<HirExpr>,
    ) -> Result<HirExpr, String> {
        let json_args = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(json_values),
            HirType::Array(Box::new(HirType::Json)),
        )?;
        let callable = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(name.into()))],
        );
        Ok(HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixed".into())),
            vec![callable, json_args, HirExpr::ArrayLit(handles)],
        ))))
    }

    // The two original operands have already been bound. Keep both as
    // positional graph arguments: the JS engine bridge appends handle-array
    // arguments after JSON arguments, which would reverse ToPrimitive order.
    fn function_loose_dynamic_value(
        &mut self,
        value: HirExpr,
        ty: &HirType,
    ) -> Result<(HirExpr, f64), String> {
        let (value, kind) = match ty {
            HirType::Function(_, _) | HirType::CallableFunction(..) => (value, 3.0),
            HirType::BigInt => (self.bigint_decimal_string(value, ty)?, 1.0),
            HirType::Symbol => (HirExpr::TypedClosure(HirType::Str, Box::new(value)), 2.0),
            HirType::StrLiteral(_) => (HirExpr::TypedClosure(HirType::Str, Box::new(value)), 0.0),
            HirType::Dictionary(_) => (HirExpr::TypedClosure(HirType::Json, Box::new(value)), 0.0),
            _ => (value, 0.0),
        };
        Ok((self.coerce_to_declared(&HirType::Json, value)?, kind))
    }

    fn function_dynamic_pair(
        &mut self,
        lhs: HirExpr,
        lhs_ty: &HirType,
        rhs: HirExpr,
        rhs_ty: &HirType,
        strict: bool,
    ) -> Result<HirExpr, String> {
        // A Symbol held in `any` is its wire text, so against a `Json` operand it compares as that text.
        let as_wire = |value: HirExpr, ty: &HirType, other: &HirType| match (ty, other) {
            (HirType::Symbol, HirType::Json) => (HirExpr::TypedClosure(HirType::Str, Box::new(value)), HirType::Str),
            _ => (value, ty.clone()),
        };
        let (lhs, lhs_ty) = as_wire(lhs, lhs_ty, rhs_ty);
        let (rhs, rhs_ty) = as_wire(rhs, rhs_ty, &lhs_ty);
        let (lhs_ty, rhs_ty) = (&lhs_ty, &rhs_ty);
        let (left, left_kind) = self.function_loose_dynamic_value(lhs, lhs_ty)?;
        let (right, right_kind) = self.function_loose_dynamic_value(rhs, rhs_ty)?;
        let left_flag =
            self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::F64(left_kind)))?;
        let right_flag =
            self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::F64(right_kind)))?;
        let arguments = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(vec![left, right, left_flag, right_flag]),
            HirType::Array(Box::new(HirType::Json)),
        )?;
        let callable = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(
                if strict {
                    crate::compiler_helpers::STRICT_EQUAL_DYNAMIC
                } else {
                    crate::compiler_helpers::NATIVE_LOOSE_EQUAL
                }
                .into(),
            ))],
        );
        Ok(HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixed".into())),
            vec![callable, arguments, HirExpr::ArrayLit(Vec::new())],
        ))))
    }

    fn function_present_pair(
        &mut self,
        lhs: HirExpr,
        lhs_ty: &HirType,
        rhs: HirExpr,
        rhs_ty: &HirType,
        strict: bool,
    ) -> Result<HirExpr, String> {
        let choose = |test, yes, no| {
            HirExpr::Conditional(Box::new(test), Box::new(yes), Box::new(no), HirType::Bool)
        };
        match lhs_ty {
            HirType::Optional(payload) => {
                return self.function_present_pair(
                    HirExpr::OptionalValue(Box::new(lhs), payload.as_ref().clone()),
                    payload,
                    rhs,
                    rhs_ty,
                    strict,
                )
            }
            HirType::Nullable(payload) => {
                return self.function_present_pair(
                    HirExpr::NullableValue(Box::new(lhs), payload.as_ref().clone()),
                    payload,
                    rhs,
                    rhs_ty,
                    strict,
                )
            }
            HirType::Nullish(payload) => {
                return self.function_present_pair(
                    HirExpr::NullishValue(Box::new(lhs), payload.as_ref().clone()),
                    payload,
                    rhs,
                    rhs_ty,
                    strict,
                )
            }
            HirType::Union(members) => {
                let mut result = HirExpr::Lit(HirLit::Bool(false));
                for (index, member) in members.iter().enumerate().rev() {
                    let active = HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(Box::new(lhs.clone()), members.clone())),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                    );
                    result = choose(
                        active,
                        self.function_present_pair(
                            HirExpr::UnionValue(Box::new(lhs.clone()), index, members.clone()),
                            member,
                            rhs.clone(),
                            rhs_ty,
                            strict,
                        )?,
                        result,
                    );
                }
                return Ok(result);
            }
            _ => {}
        }
        match rhs_ty {
            HirType::Optional(payload) => {
                return self.function_present_pair(
                    lhs,
                    lhs_ty,
                    HirExpr::OptionalValue(Box::new(rhs), payload.as_ref().clone()),
                    payload,
                    strict,
                )
            }
            HirType::Nullable(payload) => {
                return self.function_present_pair(
                    lhs,
                    lhs_ty,
                    HirExpr::NullableValue(Box::new(rhs), payload.as_ref().clone()),
                    payload,
                    strict,
                )
            }
            HirType::Nullish(payload) => {
                return self.function_present_pair(
                    lhs,
                    lhs_ty,
                    HirExpr::NullishValue(Box::new(rhs), payload.as_ref().clone()),
                    payload,
                    strict,
                )
            }
            HirType::Union(members) => {
                let mut result = HirExpr::Lit(HirLit::Bool(false));
                for (index, member) in members.iter().enumerate().rev() {
                    let active = HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(Box::new(rhs.clone()), members.clone())),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                    );
                    result = choose(
                        active,
                        self.function_present_pair(
                            lhs.clone(),
                            lhs_ty,
                            HirExpr::UnionValue(Box::new(rhs.clone()), index, members.clone()),
                            member,
                            strict,
                        )?,
                        result,
                    );
                }
                return Ok(result);
            }
            _ => {}
        }
        let left_fn = matches!(
            lhs_ty,
            HirType::Function(_, _)
                | HirType::CallableFunction(..)
                | HirType::OverloadedFunction(..)
        );
        let right_fn = matches!(
            rhs_ty,
            HirType::Function(_, _)
                | HirType::CallableFunction(..)
                | HirType::OverloadedFunction(..)
        );
        if left_fn && right_fn {
            return Ok(HirExpr::BinOp(BinOp::EqEqEq, Box::new(lhs), Box::new(rhs)));
        }
        if left_fn || right_fn {
            let other = if left_fn { rhs_ty } else { lhs_ty };
            // A caught native function keeps its original owner in the exception descriptor;
            // identity is the checked projection back to that owner.
            if strict && matches!(other, HirType::NativeException) {
                let (descriptor, function, function_ty) = if left_fn {
                    (rhs, lhs, lhs_ty)
                } else {
                    (lhs, rhs, rhs_ty)
                };
                let tag = crate::native_exception_tag(function_ty)
                    .ok_or("function exception has no native category")?;
                let layout = crate::native_exception_layout_token(function_ty)
                    .ok_or("function exception has no layout token")?;
                let owner = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_native_exception_owner".into())),
                    vec![
                        descriptor,
                        HirExpr::Lit(HirLit::I64(tag as i64)),
                        HirExpr::Lit(HirLit::Str(layout)),
                    ],
                );
                let present = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_native_exception_owner_present".into())),
                    vec![owner.clone()],
                );
                return Ok(choose(
                    present,
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::TypedClosure(function_ty.clone(), Box::new(owner))),
                        Box::new(function),
                    ),
                    HirExpr::Lit(HirLit::Bool(false)),
                ));
            }
            if strict {
                return if matches!(
                    other,
                    HirType::Json | HirType::JsValue | HirType::Dictionary(_)
                ) {
                    self.function_dynamic_pair(lhs, lhs_ty, rhs, rhs_ty, true)
                } else {
                    Ok(HirExpr::Lit(HirLit::Bool(false)))
                };
            }
            // Both native reference values are distinct allocations. JS `==`
            // between references does not invoke ToPrimitive. Live host objects
            // remain JsValue/Json and take the graph bridge below.
            if matches!(
                other,
                HirType::Object(_)
                    | HirType::Array(_)
                    | HirType::Tuple(_)
                    | HirType::Bytes
                    | HirType::Map(_, _)
                    | HirType::WeakMap(_, _)
                    | HirType::Set(_)
                    | HirType::WeakSet(_)
                    | HirType::Promise(_)
            ) {
                return Ok(HirExpr::Lit(HirLit::Bool(false)));
            }
            if matches!(other, HirType::Void | HirType::Undefined | HirType::Null) {
                return Ok(HirExpr::Lit(HirLit::Bool(false)));
            }
            return self.function_dynamic_pair(lhs, lhs_ty, rhs, rhs_ty, strict);
        }
        if strict {
            return self.lower_strict_equality(lhs, rhs);
        }
        // These leaves are reached only through an active tagged member.
        // Keep the established native coercion for source-supported pairs;
        // native Symbol/I64/JsValue/Json use the exact graph bridge instead.
        if matches!(lhs_ty, HirType::F64 | HirType::Str | HirType::Bool)
            && matches!(rhs_ty, HirType::F64 | HirType::Str | HirType::Bool)
        {
            return self.lower_loose_equality_base(lhs, rhs);
        }
        if matches!(
            lhs_ty,
            HirType::F64
                | HirType::Str
                | HirType::StrLiteral(_)
                | HirType::Bool
                | HirType::I64 | HirType::BigInt
                | HirType::Symbol
                | HirType::Json
                | HirType::JsValue
                | HirType::Dictionary(_)
        ) && matches!(
            rhs_ty,
            HirType::F64
                | HirType::Str
                | HirType::StrLiteral(_)
                | HirType::Bool
                | HirType::I64 | HirType::BigInt
                | HirType::Symbol
                | HirType::Json
                | HirType::JsValue
                | HirType::Dictionary(_)
        ) {
            return self.function_dynamic_pair(lhs, lhs_ty, rhs, rhs_ty, strict);
        }
        self.lower_loose_equality_base(lhs, rhs)
    }

    fn lower_loose_equality(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        let rhs_type = self.infer_expr_type(&rhs)?;
        if !Self::contains_function_value(&lhs_type) && !Self::contains_function_value(&rhs_type) {
            return self.lower_loose_equality_base(lhs, rhs);
        }
        let lhs_name = format!("__thaw_loose_left_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_name = format!("__thaw_loose_right_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_name.clone(), lhs_type.clone());
        self.scope.insert(rhs_name.clone(), rhs_type.clone());
        let left = HirExpr::Var(lhs_name.clone());
        let right = HirExpr::Var(rhs_name.clone());
        let base =
            self.function_present_pair(left.clone(), &lhs_type, right.clone(), &rhs_type, false)?;
        let lhs_status_name = format!("__thaw_loose_left_status_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_status_name = format!("__thaw_loose_right_status_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_status_name.clone(), HirType::F64);
        self.scope.insert(rhs_status_name.clone(), HirType::F64);
        let lhs_status = HirExpr::Var(lhs_status_name.clone());
        let rhs_status = HirExpr::Var(rhs_status_name.clone());
        let is_absent = |value: HirExpr| {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(value),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                )),
                Box::new(HirExpr::Lit(HirLit::Bool(false))),
            )
        };
        let left_absent = is_absent(lhs_status.clone());
        let right_absent = is_absent(rhs_status.clone());
        let result = HirExpr::Conditional(
            Box::new(left_absent.clone()),
            Box::new(right_absent.clone()),
            Box::new(HirExpr::Conditional(
                Box::new(right_absent),
                Box::new(HirExpr::Lit(HirLit::Bool(false))),
                Box::new(base),
                HirType::Bool,
            )),
            HirType::Bool,
        );
        let lhs_status_expr = self.function_observable_absence(left, &lhs_type);
        let rhs_status_expr = self.function_observable_absence(right, &rhs_type);
        let result = self.wrap_call_argument_bindings(
            result,
            &[
                (lhs_status_name, HirType::F64, lhs_status_expr),
                (rhs_status_name, HirType::F64, rhs_status_expr),
            ],
        )?;
        self.wrap_call_argument_bindings(
            result,
            &[(lhs_name, lhs_type, lhs), (rhs_name, rhs_type, rhs)],
        )
    }

    fn lower_loose_equality_base(
        &mut self,
        mut lhs: HirExpr,
        mut rhs: HirExpr,
    ) -> Result<HirExpr, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        let rhs_type = self.infer_expr_type(&rhs)?;
        // `string | null` (or `| undefined`, `| null | undefined`) against a plain value of the same
        // scalar: the absent members never equal it, and a same-kind scalar compares as `===`.
        let absent_scalar_pair = |absent: &HirType, value: &HirType| match absent {
            HirType::Nullable(p) | HirType::Nullish(p) | HirType::Optional(p) => {
                p.as_ref() == value && Self::absence_scalar_payload(value)
            }
            _ => false,
        };
        if absent_scalar_pair(&lhs_type, &rhs_type) || absent_scalar_pair(&rhs_type, &lhs_type) {
            return self.lower_strict_equality(lhs, rhs);
        }
        if let Some(result) =
            self.lower_scalar_union_pair(lhs.clone(), &lhs_type, rhs.clone(), &rhs_type, true)?
        {
            return Ok(result);
        }
        if lhs_type == HirType::Json && rhs_type == HirType::Json {
            // Two dynamic values may hold different primitive kinds, so `==`
            // is not `===`: nullish pairs are equal and a string, number or
            // boolean compares numerically against a different kind.
            let left_name = format!("__thaw_loose_json_left_{}", self.next_binding);
            let right_name = format!("__thaw_loose_json_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(left_name.clone(), HirType::Json);
            self.scope.insert(right_name.clone(), HirType::Json);
            let left = HirExpr::Var(left_name.clone());
            let right = HirExpr::Var(right_name.clone());
            let typeof_of = |value: &HirExpr| {
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                    vec![value.clone()],
                )
            };
            let is_kind = |value: &HirExpr, kind: &str| {
                HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(typeof_of(value)),
                    Box::new(HirExpr::Lit(HirLit::Str(kind.into()))),
                )
            };
            let strict = HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(left.clone()),
                Box::new(right.clone()),
            );
            let nullish = |value: &HirExpr| {
                HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                    vec![value.clone()],
                )
            };
            let both_nullish = self.lower_logical_expr(nullish(&left), nullish(&right), true)?;
            let mut primitive_pairs: Option<HirExpr> = None;
            for (a, b) in [
                ("string", "number"),
                ("number", "string"),
                ("boolean", "number"),
                ("number", "boolean"),
                ("boolean", "string"),
                ("string", "boolean"),
            ] {
                let pair = self.lower_logical_expr(is_kind(&left, a), is_kind(&right, b), true)?;
                primitive_pairs = Some(match primitive_pairs {
                    None => pair,
                    Some(previous) => self.lower_logical_expr(previous, pair, false)?,
                });
            }
            let numeric_equal = HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(self.coerce_primitive_to_number(left.clone())?),
                Box::new(self.coerce_primitive_to_number(right.clone())?),
            );
            let mixed =
                self.lower_logical_expr(primitive_pairs.expect("pairs"), numeric_equal, true)?;
            let equal = self.lower_logical_expr(strict, both_nullish, false)?;
            let equal = self.lower_logical_expr(equal, mixed, false)?;
            // An object/array against a primitive: ToPrimitive (its string form) first, then
            // the string or numeric comparison (`[] == 0`, `[0] == "0"`).
            let mut object_pairs = equal;
            for (object, other) in [(&left, &right), (&right, &left)] {
                let non_null_object = {
                    let not_nullish = HirExpr::Conditional(
                        Box::new(nullish(object)),
                        Box::new(HirExpr::Lit(HirLit::Bool(false))),
                        Box::new(HirExpr::Lit(HirLit::Bool(true))),
                        HirType::Bool,
                    );
                    self.lower_logical_expr(is_kind(object, "object"), not_nullish, true)?
                };
                let object_text = HirExpr::JsonAsString(Box::new(object.clone()));
                let string_case = self.lower_logical_expr(
                    non_null_object.clone(),
                    is_kind(other, "string"),
                    true,
                )?;
                let string_equal = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(object_text.clone()),
                    Box::new(HirExpr::JsonAsString(Box::new(other.clone()))),
                );
                let string_hit = self.lower_logical_expr(string_case, string_equal, true)?;
                let numeric_kind = self.lower_logical_expr(
                    is_kind(other, "number"),
                    is_kind(other, "boolean"),
                    false,
                )?;
                let number_case = self.lower_logical_expr(non_null_object, numeric_kind, true)?;
                let number_equal = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(self.coerce_primitive_to_number(object_text)?),
                    Box::new(self.coerce_primitive_to_number(other.clone())?),
                );
                let number_hit = self.lower_logical_expr(number_case, number_equal, true)?;
                let hit = self.lower_logical_expr(string_hit, number_hit, false)?;
                object_pairs = self.lower_logical_expr(object_pairs, hit, false)?;
            }
            let equal = object_pairs;
            return self.wrap_call_argument_bindings(
                equal,
                &[
                    (left_name, HirType::Json, lhs),
                    (right_name, HirType::Json, rhs),
                ],
            );
        }
        if lhs_type == rhs_type {
            return Ok(HirExpr::BinOp(BinOp::EqEqEq, Box::new(lhs), Box::new(rhs)));
        }
        // A Symbol is only loosely equal to itself: compare it with an `any` by identity (an `any` holds its wire text).
        if matches!((&lhs_type, &rhs_type), (HirType::Json, HirType::Symbol) | (HirType::Symbol, HirType::Json)) {
            let lhs = self.coerce_to_declared(&HirType::Json, lhs)?;
            let rhs = self.coerce_to_declared(&HirType::Json, rhs)?;
            return Ok(HirExpr::BinOp(BinOp::EqEqEq, Box::new(lhs), Box::new(rhs)));
        }
        // A raw-null Function is JavaScript `undefined`, so it loosely
        // equals both `undefined` and `null`. Bind both operands first to
        // preserve their effects and order, even when one is statically nullish.
        let nullish_function = match (&lhs_type, &rhs_type) {
            (
                ty @ (HirType::Function(_, _)
                | HirType::CallableFunction(..)
                | HirType::OverloadedFunction(..)),
                HirType::Null | HirType::Undefined,
            ) => Some((true, (*ty).clone())),
            (
                HirType::Null | HirType::Undefined,
                ty @ (HirType::Function(_, _)
                | HirType::CallableFunction(..)
                | HirType::OverloadedFunction(..)),
            ) => Some((false, (*ty).clone())),
            _ => None,
        };
        if let Some((function_left, function_type)) = nullish_function {
            let left_name = format!("__thaw_loose_function_left_{}", self.next_binding);
            self.next_binding += 1;
            let right_name = format!("__thaw_loose_function_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(left_name.clone(), lhs_type.clone());
            self.scope.insert(right_name.clone(), rhs_type.clone());
            let function = HirExpr::Var(if function_left {
                left_name.clone()
            } else {
                right_name.clone()
            });
            return self.wrap_call_argument_bindings(
                Self::function_pointer_is_undefined(function, &function_type),
                &[(left_name, lhs_type, lhs), (right_name, rhs_type, rhs)],
            );
        }
        // A native `bigint` against a beyond-`i64` one (a live handle):
        // equal exactly when their decimal digits agree.
        if matches!(
            (&lhs_type, &rhs_type),
            (HirType::JsValue, HirType::BigInt) | (HirType::BigInt, HirType::JsValue)
        ) {
            let left = self.bigint_decimal_string(lhs, &lhs_type)?;
            let right = self.bigint_decimal_string(rhs, &rhs_type)?;
            let comparison = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bigint_decimal_cmp".into())),
                vec![left, right],
            );
            return Ok(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(comparison),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            ));
        }
        let nullish_check =
            match (&lhs_type, &rhs_type) {
                (HirType::Optional(payload), HirType::Null)
                | (HirType::Optional(payload), HirType::Undefined) => Some(
                    HirExpr::OptionalIsNone(Box::new(lhs.clone()), payload.as_ref().clone()),
                ),
                (HirType::Null, HirType::Optional(payload))
                | (HirType::Undefined, HirType::Optional(payload)) => Some(
                    HirExpr::OptionalIsNone(Box::new(rhs.clone()), payload.as_ref().clone()),
                ),
                (HirType::Nullable(payload), HirType::Null)
                | (HirType::Nullable(payload), HirType::Undefined) => Some(
                    HirExpr::NullableIsNone(Box::new(lhs.clone()), payload.as_ref().clone()),
                ),
                (HirType::Null, HirType::Nullable(payload))
                | (HirType::Undefined, HirType::Nullable(payload)) => Some(
                    HirExpr::NullableIsNone(Box::new(rhs.clone()), payload.as_ref().clone()),
                ),
                (HirType::Nullish(payload), HirType::Null)
                | (HirType::Nullish(payload), HirType::Undefined) => Some(HirExpr::NullishIsNone(
                    Box::new(lhs.clone()),
                    payload.as_ref().clone(),
                )),
                (HirType::Null, HirType::Nullish(payload))
                | (HirType::Undefined, HirType::Nullish(payload)) => Some(HirExpr::NullishIsNone(
                    Box::new(rhs.clone()),
                    payload.as_ref().clone(),
                )),
                // `x == undefined`/`x == null` (either operand order) for
                // a plain `Json`/`JsValue` value -- real JS's loose-
                // equality-against-`null`-or-`undefined` rule: true iff
                // the value itself is nullish, no other coercion applies.
                // Before this arm, both fell through to this function's
                // final fallback (`coerce_primitive_to_number` on both
                // operands), which has no case for a bare `HirType::
                // Undefined`/`Null` literal operand and errors outright
                // ("numeric conversion is not defined for native type
                // Undefined") -- a real, empirically-confirmed build-time
                // crash for e.g. `JSON.parse('{}').missingKey ==
                // undefined`, not just a wrong runtime answer.
                (HirType::Json, HirType::Null) | (HirType::Json, HirType::Undefined) => {
                    Some(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                        vec![lhs.clone()],
                    ))
                }
                (HirType::Null, HirType::Json) | (HirType::Undefined, HirType::Json) => {
                    Some(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                        vec![rhs.clone()],
                    ))
                }
                (HirType::JsValue, HirType::Null) | (HirType::JsValue, HirType::Undefined) => {
                    Some(self.dynamic_value_is_nullish(lhs.clone()))
                }
                (HirType::Null, HirType::JsValue) | (HirType::Undefined, HirType::JsValue) => {
                    Some(self.dynamic_value_is_nullish(rhs.clone()))
                }
                _ => None,
            };
        if let Some(check) = nullish_check {
            return Ok(check);
        }
        if matches!(
            (&lhs_type, &rhs_type),
            (HirType::Null, HirType::Undefined) | (HirType::Undefined, HirType::Null)
        ) {
            let lhs_name = format!("__thaw_loose_nullish_left_{}", self.next_binding);
            self.next_binding += 1;
            let rhs_name = format!("__thaw_loose_nullish_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(lhs_name.clone(), lhs_type.clone());
            self.scope.insert(rhs_name.clone(), rhs_type.clone());
            return self.wrap_call_argument_bindings(
                HirExpr::Lit(HirLit::Bool(true)),
                &[(lhs_name, lhs_type, lhs), (rhs_name, rhs_type, rhs)],
            );
        }
        let union = match (&lhs_type, &rhs_type) {
            (HirType::Union(members), HirType::Null | HirType::Undefined) => {
                Some((members.clone(), true))
            }
            (HirType::Null | HirType::Undefined, HirType::Union(members)) => {
                Some((members.clone(), false))
            }
            _ => None,
        };
        if let Some((members, union_left)) = union {
            let left_name = format!("__thaw_loose_union_left_{}", self.next_binding);
            self.next_binding += 1;
            let right_name = format!("__thaw_loose_union_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(left_name.clone(), lhs_type.clone());
            self.scope.insert(right_name.clone(), rhs_type.clone());
            let union_name = if union_left { &left_name } else { &right_name };
            let mut result = HirExpr::Lit(HirLit::Bool(false));
            for (index, member) in members.iter().enumerate() {
                if matches!(member, HirType::Null | HirType::Undefined) {
                    result = self.lower_logical_expr(
                        result,
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(
                                Box::new(HirExpr::Var(union_name.clone())),
                                members.clone(),
                            )),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        ),
                        false,
                    )?;
                }
            }
            return self.wrap_call_argument_bindings(
                result,
                &[(left_name, lhs_type, lhs), (right_name, rhs_type, rhs)],
            );
        }
        if matches!(lhs_type, HirType::Null | HirType::Undefined)
            || matches!(rhs_type, HirType::Null | HirType::Undefined)
        {
            let left_name = format!("__thaw_loose_non_nullish_left_{}", self.next_binding);
            self.next_binding += 1;
            let right_name = format!("__thaw_loose_non_nullish_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(left_name.clone(), lhs_type.clone());
            self.scope.insert(right_name.clone(), rhs_type.clone());
            return self.wrap_call_argument_bindings(
                HirExpr::Lit(HirLit::Bool(false)),
                &[(left_name, lhs_type, lhs), (right_name, rhs_type, rhs)],
            );
        }
        // `Object == primitive`: the object converts with ToPrimitive hint
        // "default" (not the numeric hint `ToNumber` would use), then the two
        // values compare as dynamic `Json`.
        let is_primitive = |ty: &HirType| {
            matches!(
                ty,
                HirType::F64 | HirType::Str | HirType::StrLiteral(_) | HirType::Bool
            )
        };
        let object_left = matches!(lhs_type, HirType::Object(_)) && is_primitive(&rhs_type);
        let object_right = matches!(rhs_type, HirType::Object(_)) && is_primitive(&lhs_type);
        if object_left || object_right {
            let object_ty = if object_left {
                lhs_type.clone()
            } else {
                rhs_type.clone()
            };
            let HirType::Object(fields) = &object_ty else {
                unreachable!("object operand")
            };
            let lhs_name = format!("__thaw_loose_object_left_{}", self.next_binding);
            self.next_binding += 1;
            let rhs_name = format!("__thaw_loose_object_right_{}", self.next_binding);
            self.next_binding += 1;
            let prim_name = format!("__thaw_loose_object_prim_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(lhs_name.clone(), lhs_type.clone());
            self.scope.insert(rhs_name.clone(), rhs_type.clone());
            self.scope.insert(prim_name.clone(), HirType::Json);
            let (object_name, other_name) = if object_left {
                (lhs_name.clone(), rhs_name.clone())
            } else {
                (rhs_name.clone(), lhs_name.clone())
            };
            let object = HirExpr::Var(object_name.clone());
            let primitive =
                match self.object_default_to_primitive(object.clone(), fields, &object_ty)? {
                    Some(result) => result,
                    None => self.coerce_primitive_to_string(object)?,
                };
            let primitive = self.coerce_to_declared(&HirType::Json, primitive)?;
            let other = self.coerce_to_declared(&HirType::Json, HirExpr::Var(other_name))?;
            let compared =
                self.lower_loose_equality_base(HirExpr::Var(prim_name.clone()), other)?;
            let compared = self
                .wrap_call_argument_bindings(compared, &[(prim_name, HirType::Json, primitive)])?;
            return self.wrap_call_argument_bindings(
                compared,
                &[(lhs_name, lhs_type, lhs), (rhs_name, rhs_type, rhs)],
            );
        }
        // `Array == primitive/dynamic`: the array converts through its
        // `join(",")` text first (`[1,2] == "1,2"`, `[1] == 1`), then the
        // ordinary string or numeric comparison applies.
        let is_array = |ty: &HirType| matches!(ty, HirType::Array(_) | HirType::Tuple(_));
        let is_comparable =
            |ty: &HirType| is_primitive(ty) || matches!(ty, HirType::Json | HirType::JsValue);
        if (is_array(&lhs_type) && is_comparable(&rhs_type))
            || (is_comparable(&lhs_type) && is_array(&rhs_type))
        {
            let lhs_name = format!("__thaw_loose_array_left_{}", self.next_binding);
            self.next_binding += 1;
            let rhs_name = format!("__thaw_loose_array_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(lhs_name.clone(), lhs_type.clone());
            self.scope.insert(rhs_name.clone(), rhs_type.clone());
            let array_left = is_array(&lhs_type);
            let array_name = if array_left { &lhs_name } else { &rhs_name };
            let array_text = self.coerce_primitive_to_string(HirExpr::Var(array_name.clone()))?;
            let text_name = format!("__thaw_loose_array_text_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(text_name.clone(), HirType::Str);
            let text = HirExpr::Var(text_name.clone());
            let compared = if array_left {
                self.lower_loose_equality_base(text, HirExpr::Var(rhs_name.clone()))?
            } else {
                self.lower_loose_equality_base(HirExpr::Var(lhs_name.clone()), text)?
            };
            let compared =
                self.wrap_call_argument_bindings(compared, &[(text_name, HirType::Str, array_text)])?;
            return self.wrap_call_argument_bindings(
                compared,
                &[(lhs_name, lhs_type, lhs), (rhs_name, rhs_type, rhs)],
            );
        }
        // A live host handle (or Json) against a primitive: `==` must apply
        // ToPrimitive with hint "default", which only the realm's own `==`
        // does; numeric coercion below would use the "number" hint.
        let is_dynamic = |ty: &HirType| matches!(ty, HirType::Json | HirType::JsValue);
        let is_primitive = |ty: &HirType| {
            matches!(
                ty,
                HirType::F64 | HirType::Str | HirType::StrLiteral(_) | HirType::Bool
            )
        };
        if (is_dynamic(&lhs_type) && is_primitive(&rhs_type))
            || (is_primitive(&lhs_type) && is_dynamic(&rhs_type))
        {
            if lhs_type == HirType::JsValue || rhs_type == HirType::JsValue {
                return self.function_dynamic_pair(lhs, &lhs_type, rhs, &rhs_type, false);
            }
            // A plain Json number/string keeps the numeric tail below; only an
            // object-like Json value (a live handle) uses the native `==`.
            let lhs_name = format!("__thaw_loose_guard_lhs_{}", self.next_binding);
            self.next_binding += 1;
            let rhs_name = format!("__thaw_loose_guard_rhs_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(lhs_name.clone(), lhs_type.clone());
            self.scope.insert(rhs_name.clone(), rhs_type.clone());
            let left = HirExpr::Var(lhs_name.clone());
            let right = HirExpr::Var(rhs_name.clone());
            let (dynamic, dynamic_ty) = if is_dynamic(&lhs_type) {
                (left.clone(), lhs_type.clone())
            } else {
                (right.clone(), rhs_type.clone())
            };
            let live = self.function_dynamic_pair(
                left.clone(),
                &lhs_type,
                right.clone(),
                &rhs_type,
                false,
            )?;
            let native = HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(self.coerce_primitive_to_number(left)?),
                Box::new(self.coerce_primitive_to_number(right)?),
            );
            let guard = self.json_operand_is_object_like(dynamic, &dynamic_ty)?;
            let result = HirExpr::Conditional(
                Box::new(guard),
                Box::new(live),
                Box::new(native),
                HirType::Bool,
            );
            return self.wrap_call_argument_bindings(
                result,
                &[(lhs_name, lhs_type, lhs), (rhs_name, rhs_type, rhs)],
            );
        }
        if let Some(exact) = self.bigint_number_comparison(BinOp::EqEqEq, &lhs, &rhs)? {
            return Ok(exact);
        }
        lhs = self.coerce_primitive_to_number(self.bigint_to_number(lhs)?)?;
        rhs = self.coerce_primitive_to_number(self.bigint_to_number(rhs)?)?;
        Ok(HirExpr::BinOp(BinOp::EqEqEq, Box::new(lhs), Box::new(rhs)))
    }

    fn coerce_primitive_to_number(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        self.coerce_primitive_to_number_impl(value, false)
    }

    fn dynamic_value_to_number(
        &mut self,
        value: HirExpr,
        helper_name: &str,
    ) -> Result<HirExpr, String> {
        if helper_name == crate::compiler_helpers::UNARY_PLUS {
            if let Some(fused) = self.fused_typed_array_number_read(&value, helper_name)? {
                return Ok(fused);
            }
        }
        self.dynamic_value_to_number_handle(value, helper_name)
    }

    /// `+u[i]` / `+u.length` on a live value that may be a typed array: one host call reads the element (or the length)
    /// as a number without creating a handle; any other value takes the generic property read.
    fn fused_typed_array_number_read(&mut self, value: &HirExpr, helper_name: &str) -> Result<Option<HirExpr>, String> {
        let HirExpr::Call(callee, args) = value else { return Ok(None) };
        let [receiver, key] = args.as_slice() else { return Ok(None) };
        if !matches!(callee.as_ref(), HirExpr::Var(name) if name == "getDynamicProperty")
            || self.infer_expr_type(receiver)? != HirType::JsValue
        {
            return Ok(None);
        }
        let call = |helper: &str, operands: Vec<HirExpr>| HirExpr::Call(Box::new(HirExpr::Var(helper.into())), operands);
        let receiver_name = format!("__thaw_js_typed_receiver_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(receiver_name.clone(), HirType::JsValue);
        let receiver_var = HirExpr::Var(receiver_name.clone());
        let slow_read = |key: HirExpr| call("getDynamicProperty", vec![receiver_var.clone(), key]);
        let mut bindings = vec![(receiver_name.clone(), HirType::JsValue, receiver.clone())];
        let result = match key {
            HirExpr::Call(to_string, operands)
                if matches!(to_string.as_ref(), HirExpr::Var(name) if name == "__thaw_number_to_string") && operands.len() == 1 && self.infer_expr_type(&operands[0])? == HirType::F64 =>
            {
                let index_name = format!("__thaw_js_typed_index_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(index_name.clone(), HirType::F64);
                let index_var = HirExpr::Var(index_name.clone());
                bindings.push((index_name, HirType::F64, operands[0].clone()));
                let slow = self.dynamic_value_to_number_handle(
                    slow_read(call("__thaw_number_to_string", vec![index_var.clone()])),
                    helper_name,
                )?;
                let is_number = HirExpr::BinOp(
                    BinOp::EqEqEq,
                    Box::new(call("__thaw_js_typed_element_is_number", vec![receiver_var.clone(), index_var.clone()])),
                    Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                );
                HirExpr::Conditional(
                    Box::new(is_number),
                    Box::new(call("__thaw_js_typed_element_number", vec![receiver_var.clone(), index_var])),
                    Box::new(slow),
                    HirType::F64,
                )
            }
            HirExpr::Lit(HirLit::Str(name)) if name == "length" => {
                let length_name = format!("__thaw_js_typed_length_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(length_name.clone(), HirType::F64);
                let length_var = HirExpr::Var(length_name.clone());
                bindings.push((length_name, HirType::F64, call("__thaw_js_typed_length", vec![receiver_var.clone()])));
                let slow = self.dynamic_value_to_number_handle(slow_read(HirExpr::Lit(HirLit::Str("length".into()))), helper_name)?;
                HirExpr::Conditional(
                    Box::new(HirExpr::BinOp(BinOp::GtEq, Box::new(length_var.clone()), Box::new(HirExpr::Lit(HirLit::F64(0.0))))),
                    Box::new(length_var),
                    Box::new(slow),
                    HirType::F64,
                )
            }
            _ => return Ok(None),
        };
        self.wrap_call_argument_bindings(result, &bindings).map(Some)
    }

    fn dynamic_value_to_number_handle(
        &mut self,
        value: HirExpr,
        helper_name: &str,
    ) -> Result<HirExpr, String> {
        // A live value that already holds a primitive number (an element read of a typed array, a counter) is its own
        // `+v`: read it straight from the handle instead of calling `__thaw_unary_plus` through the graph wire.
        if helper_name == crate::compiler_helpers::UNARY_PLUS && self.infer_expr_type(&value)? == HirType::JsValue {
            let name = format!("__thaw_js_number_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::JsValue);
            let var = HirExpr::Var(name.clone());
            let call = |helper: &str| HirExpr::Call(Box::new(HirExpr::Var(helper.into())), vec![var.clone()]);
            let is_number = HirExpr::BinOp(BinOp::EqEqEq, Box::new(call("__thaw_js_is_number")), Box::new(HirExpr::Lit(HirLit::F64(1.0))));
            let slow = self.dynamic_value_to_number_slow(var.clone(), helper_name)?;
            let result = HirExpr::Conditional(Box::new(is_number), Box::new(call("__thaw_js_number_value")), Box::new(slow), HirType::F64);
            return self.wrap_call_argument_bindings(result, &[(name, HirType::JsValue, value)]);
        }
        self.dynamic_value_to_number_slow(value, helper_name)
    }

    fn dynamic_value_to_number_slow(
        &mut self,
        value: HirExpr,
        helper_name: &str,
    ) -> Result<HirExpr, String> {
        // Keep numeric conversion on the live JS engine value: JSON graph
        // projection drops symbol-keyed Symbol.toPrimitive methods.
        let value = self.coerce_to_declared(&HirType::Json, value)?;
        let argument = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(vec![value]))?;
        let helper = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(helper_name.into()))],
        );
        let result = HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValue".into())),
            vec![helper, argument],
        );
        Ok(HirExpr::JsonAsNumber(Box::new(result)))
    }

    // Binary `+` needs to build its numeric branch even when a different
    // runtime branch concatenates a string. Keep BigInt/Symbol failures local
    // to that branch; ordinary numeric coercions retain their existing ABI.
    fn coerce_primitive_to_number_for_add(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        self.coerce_primitive_to_number_impl(value, true)
    }

    /// `ToNumber` of an `any`. A number field of an object is read straight from it, without boxing it.
    fn json_to_number_expr(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let Some((object, peek_name, field, guards)) = Self::peekable_read(&value) else {
            return Ok(HirExpr::JsonAsNumber(Box::new(value)));
        };
        let name = format!("__thaw_field_number_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let receiver = HirExpr::Var(name.clone());
        let peek = HirExpr::Call(
            Box::new(HirExpr::Var(peek_name.into())),
            vec![receiver.clone(), HirExpr::Lit(HirLit::Str(field))],
        );
        let result = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(peek.clone()), Box::new(peek.clone()))),
            Box::new(peek),
            Box::new(HirExpr::JsonAsNumber(Box::new(
                guards.into_iter().fold(receiver, |read, guard| HirExpr::Call(Box::new(guard), vec![read])),
            ))),
            HirType::F64,
        );
        self.wrap_call_argument_bindings(result, &[(name, HirType::Json, object)])
    }

    fn coerce_primitive_to_number_impl(
        &mut self,
        value: HirExpr,
        for_add: bool,
    ) -> Result<HirExpr, String> {
        match self.infer_expr_type(&value)? {
            HirType::BigInt if for_add => Ok(HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(
                    "\u{1}TypeError\u{1}Cannot mix BigInt and other types, use explicit conversions".into(),
                ))),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            )),
            // Arithmetic between two bigints stays bigint; the operator type check rejects a mix.
            HirType::BigInt => Ok(value),
            HirType::Symbol if for_add => Ok(HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(
                    "\u{1}TypeError\u{1}Cannot convert a Symbol value to a number".into(),
                ))),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            )),
            HirType::F64 => Ok(value),
            HirType::Bool => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bool_to_number".to_string())),
                vec![value],
            )),
            HirType::Str => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_to_number".to_string())),
                vec![value],
            )),
            HirType::StrLiteral(_) => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_to_number".to_string())),
                vec![HirExpr::TypedClosure(HirType::Str, Box::new(value))],
            )),
            HirType::Json => self.json_to_number_expr(value),
            HirType::JsValue => self.dynamic_value_to_number(value, crate::compiler_helpers::UNARY_PLUS),
            HirType::Object(fields) => {
                // Only the private Date layout follows Date valueOf
                // semantics. A user object with a timestamp property
                // must use ordinary object-to-primitive conversion.
                if HirType::Object(fields.clone()) == date_object_type() {
                    return Ok(HirExpr::PropAccess(
                        Box::new(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_date_assert_native_identity".into())),
                            vec![value],
                        )),
                        HirType::Object(fields),
                        "timestamp".to_string(),
                    ));
                }
                if let Some(result) =
                    self.invoke_object_to_primitive(value.clone(), &fields, "number")?
                {
                    return Ok(HirExpr::JsonAsNumber(Box::new(result)));
                }
                if let Some(result) = self.invoke_class_to_primitive(
                    value.clone(),
                    &HirType::Object(fields.clone()),
                    "number",
                )? {
                    return Ok(HirExpr::JsonAsNumber(Box::new(result)));
                }
                // `OrdinaryToPrimitive` with hint "number": a user `valueOf` runs first.
                let object_type = HirType::Object(fields.clone());
                if class_name_from_type(&object_type)
                    .is_some_and(|class| self.signatures.contains_key(&class_method_symbol(class, "valueOf")))
                {
                    if let Some(result) = self.invoke_class_ordinary_to_primitive(
                        value.clone(), &object_type, "number",
                    )? {
                        return Ok(HirExpr::JsonAsNumber(Box::new(result)));
                    }
                }
                if fields.iter().any(|(name, ty)| name == "valueOf" && matches!(ty, HirType::Function(_, ret) if matches!(**ret, HirType::F64 | HirType::Json))) {
                    if let Some(result) = self.invoke_object_conversion_method(
                        value.clone(), &fields, "valueOf".to_string(), None,
                    )? {
                        return Ok(HirExpr::JsonAsNumber(Box::new(result)));
                    }
                }
                let string = self.coerce_primitive_to_string(value)?;
                Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_to_number".to_string())),
                    vec![string],
                ))
            }
            HirType::Array(_) | HirType::Tuple(_) => {
                let string = self.coerce_primitive_to_string(value)?;
                Ok(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_to_number".to_string())),
                    vec![string],
                ))
            }
            // Real JS's own `ToNumber`: `Number(null) === 0`,
            // `Number(undefined) === NaN` -- these differ from each
            // other, so a shared fallback can't collapse them. Without
            // these two arms, any context that reaches this function
            // with a bare `Null`/`Undefined`-typed operand (relational
            // comparison, `new Date(...)`'s argument coercion, ...)
            // crashed outright at build time instead of just answering
            // per real JS semantics -- confirmed empirically for `5 <
            // undefined`. `value` itself is still evaluated (via
            // `wrap_call_argument_bindings`) rather than discarded
            // outright, preserving any side effect a statically
            // `Null`/`Undefined`-typed expression might still have
            // (e.g. a function call whose declared return type is
            // `null`).
            HirType::Null => {
                let name = format!("__thaw_number_coerce_null_{}", self.next_binding);
                self.next_binding += 1;
                self.wrap_call_argument_bindings(
                    HirExpr::Lit(HirLit::F64(0.0)),
                    &[(name, HirType::Null, value)],
                )
            }
            HirType::Undefined => {
                let name = format!("__thaw_number_coerce_undefined_{}", self.next_binding);
                self.next_binding += 1;
                self.wrap_call_argument_bindings(
                    HirExpr::Lit(HirLit::F64(f64::NAN)),
                    &[(name, HirType::Undefined, value)],
                )
            }
            // An in-bounds array read is `Some(x)` on one branch and `undefined` (NaN once read as a number) on the others:
            // read the number directly instead of boxing the optional.
            HirType::Optional(payload) if payload.as_ref() == &HirType::F64 && unboxed_optional_number(&value).is_some() => {
                Ok(unboxed_optional_number(&value).unwrap_or(value))
            }
            HirType::Optional(payload) => {
                let optional_type = HirType::Optional(payload.clone());
                let name = format!("__thaw_number_optional_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), optional_type.clone());
                let bound = HirExpr::Var(name.clone());
                let present = self.coerce_primitive_to_number_impl(
                    HirExpr::OptionalValue(Box::new(bound.clone()), payload.as_ref().clone()),
                    for_add,
                )?;
                // `undefined` against a bigint operand is a TypeError, not NaN.
                let absent = if payload.as_ref() == &HirType::BigInt {
                    HirExpr::ThrowValue(
                        Box::new(HirExpr::Lit(HirLit::Str(
                            "\u{1}TypeError\u{1}Cannot mix BigInt and other types, use explicit conversions".into(),
                        ))),
                        Box::new(HirExpr::Lit(HirLit::BigInt("0".into()))),
                    )
                } else {
                    HirExpr::Lit(HirLit::F64(f64::NAN))
                };
                let result = if payload.as_ref() == &HirType::BigInt {
                    HirExpr::Conditional(
                        Box::new(HirExpr::OptionalIsNone(Box::new(bound), payload.as_ref().clone())),
                        Box::new(absent),
                        Box::new(present),
                        HirType::BigInt,
                    )
                } else {
                    HirExpr::Block(vec![HirStmt::If(
                        HirExpr::OptionalIsNone(Box::new(bound), payload.as_ref().clone()),
                        vec![HirStmt::Return(Some(absent))],
                        vec![HirStmt::Return(Some(present))],
                    )])
                };
                self.wrap_call_argument_bindings(result, &[(name, optional_type, value)])
            }
            HirType::Nullable(payload) => {
                let ty = HirType::Nullable(payload.clone());
                let name = format!("__thaw_number_nullable_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let bound = HirExpr::Var(name.clone());
                let present = self.coerce_primitive_to_number_impl(
                    HirExpr::NullableValue(Box::new(bound.clone()), payload.as_ref().clone()),
                    for_add,
                )?;
                let result = HirExpr::Block(vec![HirStmt::If(
                    HirExpr::NullableIsNone(Box::new(bound), payload.as_ref().clone()),
                    vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::F64(0.0))))],
                    vec![HirStmt::Return(Some(present))],
                )]);
                self.wrap_call_argument_bindings(result, &[(name, ty, value)])
            }
            HirType::Nullish(payload) => {
                let ty = HirType::Nullish(payload.clone());
                let name = format!("__thaw_number_nullish_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let bound = HirExpr::Var(name.clone());
                let present = self.coerce_primitive_to_number_impl(
                    HirExpr::NullishValue(Box::new(bound.clone()), payload.as_ref().clone()),
                    for_add,
                )?;
                let result = HirExpr::Block(vec![
                    HirStmt::If(
                        HirExpr::NullishIsNull(Box::new(bound.clone()), payload.as_ref().clone()),
                        vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::F64(0.0))))],
                        Vec::new(),
                    ),
                    HirStmt::If(
                        HirExpr::NullishIsUndefined(Box::new(bound), payload.as_ref().clone()),
                        vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::F64(f64::NAN))))],
                        vec![HirStmt::Return(Some(present))],
                    ),
                ]);
                self.wrap_call_argument_bindings(result, &[(name, ty, value)])
            }
            HirType::Union(members) => {
                let ty = HirType::Union(members.clone());
                let name = format!("__thaw_number_union_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(name.clone(), ty.clone());
                let mut statements = Vec::with_capacity(members.len());
                for index in 0..members.len() {
                    let part = self.coerce_primitive_to_number_impl(
                        HirExpr::UnionValue(
                            Box::new(HirExpr::Var(name.clone())),
                            index,
                            members.clone(),
                        ),
                        for_add,
                    )?;
                    if index + 1 == members.len() {
                        statements.push(HirStmt::Return(Some(part)));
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
                            vec![HirStmt::Return(Some(part))],
                            Vec::new(),
                        ));
                    }
                }
                self.wrap_call_argument_bindings(HirExpr::Block(statements), &[(name, ty, value)])
            }
            other => Err(format!(
                "numeric conversion is not defined for native type {other:?}"
            )),
        }
    }

    // The graph encoder has no native I64 field. Reconstruct a BigInt
    // primitive from its exact decimal digits using the already-registered
    // host constructor, then let the host `+` operator add two BigInts.
    fn add_bigint_live_handle(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let decimal = self.coerce_primitive_to_string(value)?;
        let arguments = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(vec![decimal]),
            HirType::Array(Box::new(HirType::Str)),
        )?;
        Ok(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueHandle".into())),
            vec![
                HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::GLOBAL_BIGINT.into()))],
                ),
                arguments,
            ],
        ))
    }

    fn add_bigint_pair_as_json(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        let lhs_handle = format!("__thaw_add_bigint_lhs_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_handle = format!("__thaw_add_bigint_rhs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_handle.clone(), HirType::JsValue);
        self.scope.insert(rhs_handle.clone(), HirType::JsValue);
        let empty_arguments = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(Vec::new()),
            HirType::Array(Box::new(HirType::Json)),
        )?;
        // A compiled-result read (`readDynamicValue`) refuses a BigInt like
        // `JSON.stringify`; the host-lease wrapping keeps it a Json BigInt.
        let result = HirExpr::JsValueAsJson(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixedHandle".into())),
            vec![
                HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::DYNAMIC_ADD.into()))],
                ),
                empty_arguments,
                HirExpr::ArrayLit(vec![
                    HirExpr::Var(lhs_handle.clone()),
                    HirExpr::Var(rhs_handle.clone()),
                ]),
            ],
        )));
        let lhs_live = self.add_bigint_live_handle(lhs)?;
        let rhs_live = self.add_bigint_live_handle(rhs)?;
        self.wrap_call_argument_bindings(
            result,
            &[
                (lhs_handle, HirType::JsValue, lhs_live),
                (rhs_handle, HirType::JsValue, rhs_live),
            ],
        )
    }

    /// `ECMA-262`'s own `ToPrimitive(value)` (no hint override -- the
    /// default the spec's `+` operator itself uses) for a single binary
    /// `+` operand: an `Object`-typed operand with a `[Symbol.toPrimitive]`
    /// method is called *once*, with hint `"default"`, producing a `Json`
    /// value; anything else is already primitive and passed through
    /// unchanged. Errors for an `Object`-typed operand with no such method
    /// -- `OrdinaryToPrimitive`'s `valueOf`/`toString` fallback chain isn't
    /// implemented, matching this compiler's existing, narrower scope
    /// (round28/30 only ever added the explicit `Symbol.toPrimitive` path).
    fn add_operand_to_primitive(&mut self, value: HirExpr) -> Result<(HirExpr, HirType), String> {
        let ty = self.infer_expr_type(&value)?;
        // `any` fields normalized from constructor-function statics are
        // Optional<Json>.  Convert the optional tag to the existing JSON
        // undefined sentinel before the shared runtime string/number test.
        if matches!(&ty, HirType::Optional(inner) | HirType::Nullable(inner)
            | HirType::Nullish(inner) if inner.as_ref() == &HirType::Json)
        {
            let json = self.coerce_to_declared(&HirType::Json, value)?;
            return Ok((json, HirType::Json));
        }
        let HirType::Object(fields) = &ty else {
            return Ok((value, ty));
        };
        if let Some(result) = self.object_default_to_primitive(value.clone(), fields, &ty)? {
            return Ok((result, HirType::Json));
        }
        // A Date's default hint is "string" (`Date.prototype[Symbol.toPrimitive]`).
        if ty == date_object_type() {
            return Ok((self.coerce_primitive_to_string(value)?, HirType::Str));
        }
        // An Error-family record has no `valueOf`: `OrdinaryToPrimitive` falls to its `toString`.
        if object_type_is_error_family(&ty) {
            return Ok((self.coerce_primitive_to_string(value)?, HirType::Str));
        }
        // `extends Map`/`Set`/`Array` inherit `Object.prototype.toString` / `Array.prototype.toString`.
        if native_base_tag(&ty).is_some() {
            return Ok((self.coerce_primitive_to_string(value)?, HirType::Str));
        }
        Err(format!(
            "binary `+` on an object requires a `[Symbol.toPrimitive]` method, got {ty:?}"
        ))
    }

    /// Binary `+` when at least one operand is a statically `Object`-typed
    /// value with its own `[Symbol.toPrimitive]` (a class instance or
    /// object literal) -- unlike unary `+`/string coercion (each with one
    /// *fixed*, compile-time-known hint), `+`'s own algorithm calls
    /// `ToPrimitive` with hint `"default"` *once* per operand, then decides
    /// string-concat vs. numeric-add from the *actual runtime type* of
    /// each result. A statically `Str` operand also selects concat when
    /// this helper is reached from a Json-backed compound assignment.
    /// A class can legitimately return a different value
    /// for `"default"` than for `"string"`/`"number"` (confirmed real
    /// trigger: a `Money` class's `toPrimitive` returns the formatted
    /// `` `Money(${amount})` `` string for `"default"` alone). Builds the
    /// real spec dispatch: if either resulting primitive is a string
    /// (including a present optional string or a literal-typed string),
    /// stringify-and-concat both; otherwise numeric-add both (with two
    /// BigInts delegated to the existing host operator). Both branches reuse the existing, generic
    /// `coerce_primitive_to_string`/`coerce_primitive_to_number` (already
    /// handling a `Json` result via a plain decode, no second `ToPrimitive`
    /// call).
    /// A dynamic (Json-backed) operand, which may be a live JS engine handle.
    fn add_operand_is_json(ty: &HirType) -> bool {
        matches!(ty, HirType::Json) || *ty == HirType::Optional(Box::new(HirType::Json))
    }

    /// Runtime guard for the JS engine default-hint path: true when a dynamic
    /// operand is an object or function, the only kinds that can be a live
    /// handle with its own `Symbol.toPrimitive`. Plain numbers and strings
    /// fail it and keep the native coercion.
    pub(crate) fn json_operand_is_object_like(
        &mut self,
        value: HirExpr,
        ty: &HirType,
    ) -> Result<HirExpr, String> {
        if *ty == HirType::JsValue {
            return Ok(HirExpr::Lit(HirLit::Bool(true)));
        }
        if !Self::add_operand_is_json(ty) {
            return Ok(HirExpr::Lit(HirLit::Bool(false)));
        }
        let json = self.coerce_to_declared(&HirType::Json, value)?;
        let typeof_of = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_typeof".into())),
            vec![json],
        );
        let is_object = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(typeof_of.clone()),
            Box::new(HirExpr::Lit(HirLit::Str("object".into()))),
        );
        let is_function = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(typeof_of),
            Box::new(HirExpr::Lit(HirLit::Str("function".into()))),
        );
        self.lower_logical_expr(is_object, is_function, false)
    }

    /// `+` with a dynamic operand: an object-like operand takes the JS engine
    /// default-hint `+`; otherwise the native ToPrimitive path (unchanged).
    fn lower_add_json_general(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
        guaranteed_string: bool,
    ) -> Result<HirExpr, String> {
        let lhs_ty = self.infer_expr_type(&lhs)?;
        let rhs_ty = self.infer_expr_type(&rhs)?;
        // Only operands that already coerce to Json take the guard; anything
        // else (Symbol, BigInt, unions, ...) keeps its native lowering, which
        // owns those TypeError/BigInt rules.
        let json_compatible = |ty: &HirType| {
            Self::add_operand_is_json(ty)
                || matches!(
                    ty,
                    HirType::JsValue
                        | HirType::F64
                        | HirType::Str
                        | HirType::StrLiteral(_)
                        | HirType::Bool
                )
        };
        if !(json_compatible(&lhs_ty) && json_compatible(&rhs_ty)) {
            return self.lower_add_with_to_primitive(lhs, rhs);
        }
        let lhs_name = format!("__thaw_add_guard_lhs_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_name = format!("__thaw_add_guard_rhs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_name.clone(), lhs_ty.clone());
        self.scope.insert(rhs_name.clone(), rhs_ty.clone());
        let left = HirExpr::Var(lhs_name.clone());
        let right = HirExpr::Var(rhs_name.clone());
        let live = self.lower_add_with_live_json(left.clone(), right.clone())?;
        let live = if guaranteed_string {
            self.coerce_to_declared(&HirType::Str, live)?
        } else {
            live
        };
        let native = self.lower_add_with_to_primitive(left.clone(), right.clone())?;
        let left_guard = self.json_operand_is_object_like(left, &lhs_ty)?;
        let right_guard = self.json_operand_is_object_like(right, &rhs_ty)?;
        let guard = self.lower_logical_expr(left_guard, right_guard, false)?;
        // Marks the live-engine branch so codegen can drop it (and its thaw-js dependency) when the
        // program holds no live handles.
        let guard = HirExpr::Call(Box::new(HirExpr::Var("__thaw_live_add_guard".into())), vec![guard]);
        let result_ty = if guaranteed_string {
            HirType::Str
        } else {
            HirType::Json
        };
        let mut result =
            HirExpr::Conditional(Box::new(guard), Box::new(live), Box::new(native), result_ty.clone());
        // `number + any` holding a number: add directly, skipping the `typeof` tests and string forms
        let number_and_json = match (&lhs_ty, &rhs_ty) {
            (HirType::F64, HirType::Json) => Some((&lhs_name, &rhs_name)),
            (HirType::Json, HirType::F64) => Some((&rhs_name, &lhs_name)),
            _ => None,
        };
        if let Some((number, json)) = number_and_json.filter(|_| !guaranteed_string) {
            let peek = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_peek_number".into())),
                vec![HirExpr::Var(json.clone())],
            );
            let sum = HirExpr::BinOp(
                BinOp::Add,
                Box::new(HirExpr::Var(number.clone())),
                Box::new(peek.clone()),
            );
            let sum = self.coerce_to_declared(&HirType::Json, sum)?;
            result = HirExpr::Conditional(
                Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(peek.clone()), Box::new(peek))),
                Box::new(sum),
                Box::new(result),
                result_ty,
            );
        }
        self.wrap_call_argument_bindings(
            result,
            &[(lhs_name, lhs_ty, lhs), (rhs_name, rhs_ty, rhs)],
        )
    }

    /// Operators whose `any` operands may be BigInts at run time (`+` has its own guard).
    pub(super) fn bigint_dispatch_op(op: BinaryOp) -> bool {
        matches!(
            op,
            BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div
                | BinaryOp::Mod
                | BinaryOp::Exp
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::BitAnd
                | BinaryOp::LShift
                | BinaryOp::RShift
                | BinaryOp::Lt
                | BinaryOp::Gt
                | BinaryOp::LtEq
                | BinaryOp::GtEq
        )
    }

    /// One operand is `any` and the other is `any` or a static BigInt: a BigInt may flow through.
    pub(super) fn json_bigint_pair(&mut self, lhs: &HirExpr, rhs: &HirExpr) -> Result<bool, String> {
        if !PROGRAM_USES_BIGINT.with(Cell::get) {
            return Ok(false);
        }
        let (l, r) = (self.infer_expr_type(lhs)?, self.infer_expr_type(rhs)?);
        let bigint = |ty: &HirType| matches!(ty, HirType::I64 | HirType::BigInt);
        Ok((l == HirType::Json && (r == HirType::Json || bigint(&r))) || (r == HirType::Json && bigint(&l)))
    }

    /// `a op b` where an `any` operand may hold a BigInt: both BigInt (or one static BigInt) runs
    /// the exact BigInt operation, otherwise the number operation. The result is `any` for the
    /// arithmetic operators, `boolean` for the comparisons.
    pub(super) fn lower_json_bigint_binary(
        &mut self,
        op: BinaryOp,
        lhs: HirExpr,
        rhs: HirExpr,
    ) -> Result<HirExpr, String> {
        let (lhs_ty, rhs_ty) = (self.infer_expr_type(&lhs)?, self.infer_expr_type(&rhs)?);
        // An operand that is already a variable is read directly (no closure per operation).
        let simple = |expr: &HirExpr| matches!(expr, HirExpr::Var(_));
        let (ln, rn) = (
            format!("__thaw_bigint_lhs_{}", self.next_binding),
            format!("__thaw_bigint_rhs_{}", self.next_binding),
        );
        self.next_binding += 1;
        let (bind_l, bind_r) = (!simple(&lhs), !simple(&rhs));
        let l = if bind_l { self.scope.insert(ln.clone(), lhs_ty.clone()); HirExpr::Var(ln.clone()) } else { lhs.clone() };
        let r = if bind_r { self.scope.insert(rn.clone(), rhs_ty.clone()); HirExpr::Var(rn.clone()) } else { rhs.clone() };
        let is_bigint = |value: &HirExpr, ty: &HirType| {
            if *ty == HirType::Json {
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_is_bigint".into())), vec![value.clone()])
            } else {
                HirExpr::Lit(HirLit::Bool(true))
            }
        };
        let compare = matches!(op, BinaryOp::Lt | BinaryOp::Gt | BinaryOp::LtEq | BinaryOp::GtEq);
        let bin_op = match op {
            BinaryOp::Lt => BinOp::Lt,
            BinaryOp::Gt => BinOp::Gt,
            BinaryOp::LtEq => BinOp::LtEq,
            BinaryOp::GtEq => BinOp::GtEq,
            other => lower_bin_op(other)?,
        };
        // A static BigInt operand stays as is; an `any` one is checked and read exactly.
        let as_bigint = |value: &HirExpr, ty: &HirType| {
            if *ty == HirType::Json {
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_as_bigint_i64".into())), vec![value.clone()])
            } else {
                value.clone()
            }
        };
        // Bound to BigInt-typed locals so codegen picks the BigInt operators.
        let (bl, br) = (format!("__thaw_bigint_val_l_{}", self.next_binding), format!("__thaw_bigint_val_r_{}", self.next_binding));
        self.next_binding += 1;
        self.scope.insert(bl.clone(), HirType::BigInt);
        self.scope.insert(br.clone(), HirType::BigInt);
        let big_l = as_bigint(&l, &lhs_ty);
        let big_r = as_bigint(&r, &rhs_ty);
        let big = HirExpr::BinOp(bin_op, Box::new(HirExpr::Var(bl.clone())), Box::new(HirExpr::Var(br.clone())));
        let result_ty = if compare { HirType::Bool } else { HirType::Json };
        let big = if compare { big } else { self.coerce_to_declared(&HirType::Json, big)? };
        let big = self.wrap_call_argument_bindings(
            big,
            &[(bl, HirType::BigInt, big_l), (br, HirType::BigInt, big_r)],
        )?;
        let mix_error = || -> Result<HirExpr, String> {
            Ok(HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(
                    "\u{1}TypeError\u{1}Cannot mix BigInt and other types, use explicit conversions".into(),
                ))),
                Box::new(Self::unreachable_value(&result_ty)?),
            ))
        };
        let both = |l: &HirExpr, r: &HirExpr| {
            HirExpr::Conditional(
                Box::new(is_bigint(l, &lhs_ty)),
                Box::new(is_bigint(r, &rhs_ty)),
                Box::new(HirExpr::Lit(HirLit::Bool(false))),
                HirType::Bool,
            )
        };
        // Both operands must be BigInts once either is.
        let big = HirExpr::Conditional(Box::new(both(&l, &r)), Box::new(big), Box::new(mix_error()?), result_ty.clone());
        let result = if lhs_ty != HirType::Json || rhs_ty != HirType::Json {
            big
        } else {
            let number = if compare {
                self.lower_relational(l.clone(), r.clone(), bin_op)?
            } else {
                let number = HirExpr::BinOp(
                    bin_op,
                    Box::new(self.coerce_primitive_to_number(l.clone())?),
                    Box::new(self.coerce_primitive_to_number(r.clone())?),
                );
                self.coerce_to_declared(&HirType::Json, number)?
            };
            let either = HirExpr::Conditional(
                Box::new(is_bigint(&l, &lhs_ty)),
                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                Box::new(is_bigint(&r, &rhs_ty)),
                HirType::Bool,
            );
            HirExpr::Conditional(Box::new(either), Box::new(big), Box::new(number), result_ty)
        };
        let mut bindings = Vec::new();
        if bind_l {
            bindings.push((ln, lhs_ty, lhs));
        }
        if bind_r {
            bindings.push((rn, rhs_ty, rhs));
        }
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `any + <static BigInt>` (either order): the generic `+` reads the BigInt through a number.
    pub(super) fn json_static_bigint_pair(&mut self, lhs: &HirExpr, rhs: &HirExpr) -> Result<bool, String> {
        if !PROGRAM_USES_BIGINT.with(Cell::get) {
            return Ok(false);
        }
        let (l, r) = (self.infer_expr_type(lhs)?, self.infer_expr_type(rhs)?);
        let bigint = |ty: &HirType| matches!(ty, HirType::I64 | HirType::BigInt);
        Ok((l == HirType::Json && bigint(&r)) || (r == HirType::Json && bigint(&l)))
    }

    /// `any + <static BigInt>`: the exact BigInt sum when the `any` holds a BigInt, else the generic
    /// `+` (string concatenation, TypeError for a number).
    pub(super) fn lower_json_bigint_add(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        let (lhs_ty, rhs_ty) = (self.infer_expr_type(&lhs)?, self.infer_expr_type(&rhs)?);
        let id = self.next_binding;
        self.next_binding += 1;
        let (ln, rn) = (format!("__thaw_bigint_add_l_{id}"), format!("__thaw_bigint_add_r_{id}"));
        let simple = |expr: &HirExpr| matches!(expr, HirExpr::Var(_));
        let (bind_l, bind_r) = (!simple(&lhs), !simple(&rhs));
        let l = if bind_l { self.scope.insert(ln.clone(), lhs_ty.clone()); HirExpr::Var(ln.clone()) } else { lhs.clone() };
        let r = if bind_r { self.scope.insert(rn.clone(), rhs_ty.clone()); HirExpr::Var(rn.clone()) } else { rhs.clone() };
        let (json_side, json_ty) = if lhs_ty == HirType::Json { (&l, &lhs_ty) } else { (&r, &rhs_ty) };
        let _ = json_ty;
        let is_bigint = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_is_bigint".into())), vec![json_side.clone()]);
        let (bl, br) = (format!("__thaw_bigint_add_val_l_{id}"), format!("__thaw_bigint_add_val_r_{id}"));
        self.scope.insert(bl.clone(), HirType::BigInt);
        self.scope.insert(br.clone(), HirType::BigInt);
        let as_bigint = |value: &HirExpr, ty: &HirType| {
            if *ty == HirType::Json {
                HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_as_bigint_i64".into())), vec![value.clone()])
            } else {
                value.clone()
            }
        };
        let sum = HirExpr::BinOp(BinOp::Add, Box::new(HirExpr::Var(bl.clone())), Box::new(HirExpr::Var(br.clone())));
        let sum = self.coerce_to_declared(&HirType::Json, sum)?;
        let sum = self.wrap_call_argument_bindings(
            sum,
            &[(bl, HirType::BigInt, as_bigint(&l, &lhs_ty)), (br, HirType::BigInt, as_bigint(&r, &rhs_ty))],
        )?;
        let generic = self.lower_add_with_to_primitive(l, r)?;
        let generic = self.coerce_to_declared(&HirType::Json, generic)?;
        let result = HirExpr::Conditional(Box::new(is_bigint), Box::new(sum), Box::new(generic), HirType::Json);
        let mut bindings = Vec::new();
        if bind_l {
            bindings.push((ln, lhs_ty, lhs));
        }
        if bind_r {
            bindings.push((rn, rhs_ty, rhs));
        }
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// `-x` on an `any`: the exact BigInt negation for a bigint, else the number negation. The result is `any`.
    /// A unary operator on a live engine value: the engine applies it, so a Number stays a Number and a BigInt a BigInt.
    pub(super) fn js_unary_operator(&mut self, value: HirExpr, helper: &str) -> Result<HirExpr, String> {
        let value = self.coerce_to_declared(&HirType::Json, value)?;
        let arguments = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(vec![value]))?;
        let helper = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(helper.into()))],
        );
        Ok(HirExpr::Call(Box::new(HirExpr::Var("callDynamicValueHandle".into())), vec![helper, arguments]))
    }

    pub(super) fn lower_json_negate(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        if !PROGRAM_USES_BIGINT.with(Cell::get) {
            let number = self.coerce_primitive_to_number(value)?;
            return Ok(HirExpr::Call(Box::new(HirExpr::Var("__thaw_number_neg".into())), vec![number]));
        }
        let name = format!("__thaw_negate_{}", self.next_binding);
        let big = format!("__thaw_negate_big_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        self.scope.insert(big.clone(), HirType::BigInt);
        let var = HirExpr::Var(name.clone());
        let is_bigint = HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_is_bigint".into())), vec![var.clone()]);
        let negated = HirExpr::BinOp(
            BinOp::Sub,
            Box::new(HirExpr::Lit(HirLit::BigInt("0".into()))),
            Box::new(HirExpr::Var(big.clone())),
        );
        let negated = self.coerce_to_declared(&HirType::Json, negated)?;
        let negated = self.wrap_call_argument_bindings(
            negated,
            &[(big, HirType::BigInt, HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_as_bigint_i64".into())), vec![var.clone()]))],
        )?;
        let number = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_number_neg".into())),
            vec![self.coerce_primitive_to_number(var)?],
        );
        let number = self.coerce_to_declared(&HirType::Json, number)?;
        let result = HirExpr::Conditional(Box::new(is_bigint), Box::new(negated), Box::new(number), HirType::Json);
        self.wrap_call_argument_bindings(result, &[(name, HirType::Json, value)])
    }

    fn add_operand_may_be_string(ty: &HirType) -> bool {
        match ty {
            HirType::Str | HirType::StrLiteral(_) => true,
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                Self::add_operand_may_be_string(payload)
            }
            HirType::Union(members) => members.iter().any(Self::add_operand_may_be_string),
            _ => false,
        }
    }

    fn add_operand_may_be_bigint(ty: &HirType) -> bool {
        match ty {
            HirType::I64 | HirType::BigInt | HirType::Json => true,
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                Self::add_operand_may_be_bigint(payload)
            }
            HirType::Union(members) => members.iter().any(Self::add_operand_may_be_bigint),
            _ => false,
        }
    }

    /// An `any` value that is a Symbol (its wire text, `typeof` "symbol") takes `on_symbol`, which gets the text as
    /// a native `Symbol`; anything else takes `otherwise`. `value` is evaluated once.
    pub(in crate::lower) fn json_symbol_branch(
        &mut self,
        value: HirExpr,
        result_type: HirType,
        on_symbol: impl FnOnce(&mut Self, HirExpr) -> Result<HirExpr, String>,
        otherwise: impl FnOnce(&mut Self, HirExpr) -> Result<HirExpr, String>,
    ) -> Result<HirExpr, String> {
        let name = format!("__thaw_json_symbol_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let bound = HirExpr::Var(name.clone());
        let is_symbol = self.add_operand_has_primitive_type(bound.clone(), &HirType::Json, "symbol");
        let symbol = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_symbol_from_text".into())),
            vec![HirExpr::JsonAsString(Box::new(bound.clone()))],
        );
        let yes = on_symbol(self, symbol)?;
        let no = otherwise(self, bound)?;
        let branch = HirExpr::Conditional(Box::new(is_symbol), Box::new(yes), Box::new(no), result_type);
        self.wrap_call_argument_bindings(branch, &[(name, HirType::Json, value)])
    }

    // The native `+` decision is made after both operand values have been
    // evaluated and each has undergone ToPrimitive in left-to-right order.
    // Tagged string wrappers are only strings when their payload is present.
    fn add_operand_has_primitive_type(
        &mut self,
        value: HirExpr,
        ty: &HirType,
        primitive: &str,
    ) -> HirExpr {
        let bool_lit = |value| HirExpr::Lit(HirLit::Bool(value));
        let choose = |test, yes, no| {
            HirExpr::Conditional(Box::new(test), Box::new(yes), Box::new(no), HirType::Bool)
        };
        match ty {
            HirType::Str | HirType::StrLiteral(_) => bool_lit(primitive == "string"),
            HirType::Symbol => bool_lit(primitive == "symbol"),
            HirType::BigInt => bool_lit(primitive == "bigint"),
            HirType::Json => HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                    vec![value],
                )),
                Box::new(HirExpr::Lit(HirLit::Str(primitive.into()))),
            ),
            HirType::Optional(payload) => choose(
                HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                bool_lit(false),
                self.add_operand_has_primitive_type(
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                    primitive,
                ),
            ),
            HirType::Nullable(payload) => choose(
                HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                bool_lit(false),
                self.add_operand_has_primitive_type(
                    HirExpr::NullableValue(Box::new(value), payload.as_ref().clone()),
                    payload,
                    primitive,
                ),
            ),
            HirType::Nullish(payload) => choose(
                HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone()),
                bool_lit(false),
                choose(
                    HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone()),
                    bool_lit(false),
                    self.add_operand_has_primitive_type(
                        HirExpr::NullishValue(Box::new(value), payload.as_ref().clone()),
                        payload,
                        primitive,
                    ),
                ),
            ),
            HirType::Union(members) => {
                let mut result = bool_lit(false);
                for (index, member) in members.iter().enumerate().rev() {
                    result = choose(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(value.clone()), members.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        ),
                        self.add_operand_has_primitive_type(
                            HirExpr::UnionValue(Box::new(value.clone()), index, members.clone()),
                            member,
                            primitive,
                        ),
                        result,
                    );
                }
                result
            }
            _ => bool_lit(false),
        }
    }

    fn lower_add_with_to_primitive(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
    ) -> Result<HirExpr, String> {
        // A `Buffer` operand concatenates as its UTF-8 text (`Buffer.prototype.toString`).
        let lhs = self.bytes_operand_as_text(lhs)?;
        let rhs = self.bytes_operand_as_text(rhs)?;
        // The value of each operand precedes *both* ToPrimitive calls. In
        // particular, a left Symbol.toPrimitive hook must not run before a
        // right-hand call expression has completed.
        let lhs_raw_ty = self.infer_expr_type(&lhs)?;
        let rhs_raw_ty = self.infer_expr_type(&rhs)?;
        // Strings and numbers have no ToPrimitive step: join the operands directly, so a chain is one allocation.
        let text = |ty: &HirType| matches!(ty, HirType::Str | HirType::StrLiteral(_));
        if (text(&lhs_raw_ty) || text(&rhs_raw_ty))
            && [&lhs_raw_ty, &rhs_raw_ty].iter().all(|ty| text(ty) || **ty == HirType::F64)
        {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_concat".into())),
                vec![
                    self.coerce_concat_operand_to_string(lhs)?,
                    self.coerce_concat_operand_to_string(rhs)?,
                ],
            ));
        }
        let lhs_raw_name = format!("__thaw_add_raw_lhs_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_raw_name = format!("__thaw_add_raw_rhs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_raw_name.clone(), lhs_raw_ty.clone());
        self.scope.insert(rhs_raw_name.clone(), rhs_raw_ty.clone());
        let (lhs_prim, lhs_ty) =
            self.add_operand_to_primitive(HirExpr::Var(lhs_raw_name.clone()))?;
        let (rhs_prim, rhs_ty) =
            self.add_operand_to_primitive(HirExpr::Var(rhs_raw_name.clone()))?;
        let lhs_name = format!("__thaw_add_to_primitive_lhs_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_name = format!("__thaw_add_to_primitive_rhs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_name.clone(), lhs_ty.clone());
        self.scope.insert(rhs_name.clone(), rhs_ty.clone());
        let guaranteed_string = matches!(&lhs_raw_ty, HirType::Str | HirType::StrLiteral(_))
            || matches!(&rhs_raw_ty, HirType::Str | HirType::StrLiteral(_));
        let concat = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_string_concat".into())),
            vec![
                self.coerce_concat_operand_to_string(HirExpr::Var(lhs_name.clone()))?,
                self.coerce_concat_operand_to_string(HirExpr::Var(rhs_name.clone()))?,
            ],
        );
        let result = if guaranteed_string {
            // A guaranteed string cannot need numeric conversion (including
            // BigInt), but implicit `+` still throws on a Symbol operand.
            let lhs_symbol = self.add_operand_has_primitive_type(
                HirExpr::Var(lhs_name.clone()),
                &lhs_ty,
                "symbol",
            );
            let rhs_symbol = self.add_operand_has_primitive_type(
                HirExpr::Var(rhs_name.clone()),
                &rhs_ty,
                "symbol",
            );
            let symbol = self.lower_logical_expr(lhs_symbol, rhs_symbol, false)?;
            let invalid_symbol = HirExpr::ThrowValue(
                Box::new(HirExpr::Lit(HirLit::Str(
                    "\u{1}TypeError\u{1}Cannot convert a Symbol value to a string".into(),
                ))),
                Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
            );
            // Operands whose types cannot be a Symbol (strings, numbers) give a constant-false test: leave the
            // throw out, so the chain stays a plain value and its binding lambdas inline instead of allocating.
            let never_symbol = |test: &HirExpr| match test {
                HirExpr::Lit(HirLit::Bool(false)) => true,
                HirExpr::Conditional(cond, _, alt, _) => {
                    matches!(cond.as_ref(), HirExpr::Lit(HirLit::Bool(false)))
                        && matches!(alt.as_ref(), HirExpr::Lit(HirLit::Bool(false)))
                }
                _ => false,
            };
            if never_symbol(&symbol) {
                concat
            } else {
                HirExpr::Conditional(
                    Box::new(symbol),
                    Box::new(invalid_symbol),
                    Box::new(concat),
                    HirType::Str,
                )
            }
        } else {
            let lhs_is_string = self.add_operand_has_primitive_type(
                HirExpr::Var(lhs_name.clone()),
                &lhs_ty,
                "string",
            );
            let rhs_is_string = self.add_operand_has_primitive_type(
                HirExpr::Var(rhs_name.clone()),
                &rhs_ty,
                "string",
            );
            let either_is_string = self.lower_logical_expr(lhs_is_string, rhs_is_string, false)?;
            let numeric = HirExpr::BinOp(
                BinOp::Add,
                Box::new(self.coerce_primitive_to_number_for_add(HirExpr::Var(lhs_name.clone()))?),
                Box::new(self.coerce_primitive_to_number_for_add(HirExpr::Var(rhs_name.clone()))?),
            );
            let concat = self.coerce_to_declared(&HirType::Json, concat)?;
            let numeric = self.coerce_to_declared(&HirType::Json, numeric)?;
            let lhs_bigint = self.add_operand_has_primitive_type(
                HirExpr::Var(lhs_name.clone()),
                &lhs_ty,
                "bigint",
            );
            let rhs_bigint = self.add_operand_has_primitive_type(
                HirExpr::Var(rhs_name.clone()),
                &rhs_ty,
                "bigint",
            );
            let either_bigint = self.lower_logical_expr(lhs_bigint, rhs_bigint, false)?;
            let numeric = HirExpr::Conditional(
                Box::new(either_bigint),
                Box::new(HirExpr::ThrowValue(
                    Box::new(HirExpr::Lit(HirLit::Str(
                        "\u{1}TypeError\u{1}Cannot mix BigInt and other types, use explicit conversions".into(),
                    ))),
                    Box::new(Self::unreachable_value(&HirType::Json)?),
                )),
                Box::new(numeric),
                HirType::Json,
            );
            // Building the host arm at all makes an otherwise native-only
            // module depend on JS engine. Only two bigint-capable static types
            // can ever reach this path at runtime.
            let numeric = if Self::add_operand_may_be_bigint(&lhs_ty)
                && Self::add_operand_may_be_bigint(&rhs_ty)
            {
                let lhs_bigint = self.add_operand_has_primitive_type(
                    HirExpr::Var(lhs_name.clone()),
                    &lhs_ty,
                    "bigint",
                );
                let rhs_bigint = self.add_operand_has_primitive_type(
                    HirExpr::Var(rhs_name.clone()),
                    &rhs_ty,
                    "bigint",
                );
                let both_bigint = self.lower_logical_expr(lhs_bigint, rhs_bigint, true)?;
                let bigint_sum = self.add_bigint_pair_as_json(
                    HirExpr::Var(lhs_name.clone()),
                    HirExpr::Var(rhs_name.clone()),
                )?;
                HirExpr::Conditional(
                    Box::new(both_bigint),
                    Box::new(bigint_sum),
                    Box::new(numeric),
                    HirType::Json,
                )
            } else {
                numeric
            };
            let selected = HirExpr::Conditional(
                Box::new(either_is_string),
                Box::new(concat),
                Box::new(numeric),
                HirType::Json,
            );
            // `String(Symbol)` is legal, but implicit `+` never uses that
            // conversion, including when its other operand is a string.
            let lhs_symbol = self.add_operand_has_primitive_type(
                HirExpr::Var(lhs_name.clone()),
                &lhs_ty,
                "symbol",
            );
            let rhs_symbol = self.add_operand_has_primitive_type(
                HirExpr::Var(rhs_name.clone()),
                &rhs_ty,
                "symbol",
            );
            let symbol = self.lower_logical_expr(lhs_symbol, rhs_symbol, false)?;
            HirExpr::Conditional(
                Box::new(symbol),
                Box::new(HirExpr::ThrowValue(
                    Box::new(HirExpr::Lit(HirLit::Str(
                        "\u{1}TypeError\u{1}Cannot convert a Symbol value to a string".into(),
                    ))),
                    Box::new(Self::unreachable_value(&HirType::Json)?),
                )),
                Box::new(selected),
                HirType::Json,
            )
        };
        let after_values = self.wrap_call_argument_bindings(
            result,
            &[(lhs_name, lhs_ty, lhs_prim), (rhs_name, rhs_ty, rhs_prim)],
        )?;
        self.wrap_call_argument_bindings(
            after_values,
            &[
                (lhs_raw_name, lhs_raw_ty, lhs),
                (rhs_raw_name, rhs_raw_ty, rhs),
            ],
        )
    }

    /// A Json-backed value plus a live JS value must execute `+` in that
    /// JS realm. Both operands stay in their original graph positions: the
    /// mixed-call ABI appends separate handle arguments after JSON arguments,
    /// which would reverse ToPrimitive order for a live left operand.
    /// `number += any`: the sum may be a string (`0 + "x"`), which a number binding cannot hold.
    /// Throw then, rather than store the `NaN` a numeric coercion would make of it.
    fn lower_add_into_number(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        if self.infer_expr_type(&rhs)? != HirType::Json {
            return self.lower_add_into_number_general(lhs, rhs);
        }
        // a stored number is added directly, without a boxed sum or a `typeof` test. A field read is peeked in
        // its object, or in its array for `items[i].field`, so no box is made for the value either.
        let lhs_name = format!("__thaw_add_number_lhs_{}", self.next_binding);
        self.next_binding += 1;
        if let Some(sum) = Self::stored_sum(&rhs) {
            return self.lower_add_stored_sum_into_number(lhs_name, lhs, rhs, sum);
        }
        // `object.field` (bare, or in its null/undefined guard): `(object, peek, field, guards)`
        let read = match &rhs {
            HirExpr::JsonGet(object, field) => {
                Some(((**object).clone(), "__thaw_json_own_number", field.clone(), Vec::new()))
            }
            _ => Self::peekable_read(&rhs),
        };
        // what the right operand is read from, evaluated after the left one
        let mut operands = Vec::new();
        if let Some((HirExpr::JsonIndex(array, index), "__thaw_json_own_number", ..)) = &read {
            // only what can be read again in the slow path without being observed
            if matches!(**array, HirExpr::Var(_))
                && matches!(**index, HirExpr::Var(_) | HirExpr::Lit(_))
                && self.infer_expr_type(array)? == HirType::Json
                && self.infer_expr_type(index)? == HirType::F64
            {
                operands = vec![(HirType::Json, (**array).clone()), (HirType::F64, (**index).clone())];
            }
        }
        let element = !operands.is_empty();
        if !element {
            let bound = read.as_ref().map_or_else(|| rhs.clone(), |read| read.0.clone());
            operands.push((HirType::Json, bound));
        }
        // the general `+` takes its operands as parameters of one function: capturing them would give the fast
        // path the cost of a shared, rooted box too
        let mut fast = vec![HirParam { name: lhs_name.clone(), ty: HirType::F64 }];
        let mut slow = vec![HirParam { name: format!("__thaw_add_slow_{}", self.next_binding), ty: HirType::F64 }];
        for (ty, _) in &operands {
            self.next_binding += 1;
            fast.push(HirParam { name: format!("__thaw_add_number_rhs_{}", self.next_binding), ty: ty.clone() });
            slow.push(HirParam { name: format!("__thaw_add_slow_{}", self.next_binding), ty: ty.clone() });
        }
        self.next_binding += 1;
        for param in fast.iter().chain(&slow) {
            self.scope.insert(param.name.clone(), param.ty.clone());
        }
        let var = |param: &HirParam| HirExpr::Var(param.name.clone());
        let call = |name: &str, arguments| HirExpr::Call(Box::new(HirExpr::Var(name.into())), arguments);
        let slow_source = if element {
            HirExpr::JsonIndex(Box::new(var(&slow[1])), Box::new(var(&slow[2])))
        } else {
            var(&slow[1])
        };
        let (peek, value) = match read {
            Some((_, peek, field, guards)) => {
                let key = HirExpr::Lit(HirLit::Str(field.clone()));
                let mut arguments: Vec<_> = fast[1..].iter().map(var).collect();
                arguments.push(key);
                let value = if guards.is_empty() {
                    HirExpr::JsonGet(Box::new(slow_source), field)
                } else {
                    guards.into_iter().fold(slow_source, |read, guard| HirExpr::Call(Box::new(guard), vec![read]))
                };
                (call(if element { "__thaw_json_element_number" } else { peek }, arguments), value)
            }
            None => (call("__thaw_json_peek_number", vec![var(&fast[1])]), slow_source),
        };
        let general = self.lower_add_into_number_general(var(&slow[0]), value)?;
        let general_type = self.infer_expr_type_inner(&general)?;
        let general = HirExpr::Call(
            Box::new(HirExpr::Lambda(Vec::new(), slow, general_type, Box::new(general))),
            fast.iter().map(var).collect(),
        );
        let result = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(peek.clone()), Box::new(peek.clone()))),
            Box::new(HirExpr::BinOp(BinOp::Add, Box::new(var(&fast[0])), Box::new(peek))),
            Box::new(general),
            HirType::F64,
        );
        let mut arguments = vec![lhs];
        arguments.extend(operands.into_iter().map(|(_, source)| source));
        Ok(HirExpr::Call(
            Box::new(HirExpr::Lambda(Vec::new(), fast, HirType::F64, Box::new(result))),
            arguments,
        ))
    }

    /// `number += a.b + c.d.length + ...`: no operand or partial sum is boxed when all are stored numbers. The
    /// right side is evaluated as written otherwise, so it is captured, not copied.
    fn lower_add_stored_sum_into_number(
        &mut self,
        lhs_name: String,
        lhs: HirExpr,
        rhs: HirExpr,
        sum: HirExpr,
    ) -> Result<HirExpr, String> {
        self.scope.insert(lhs_name.clone(), HirType::F64);
        let left = HirExpr::Var(lhs_name.clone());
        let general = self.lower_add_into_number_general(left.clone(), rhs)?;
        // a `const` cannot change while the right side runs, so it is passed, not captured: a capture makes a
        // shared, rooted copy of a Json box, even one only the slow path reads
        let mut referenced = BTreeSet::new();
        collect_referenced_bindings(&general, &mut referenced);
        collect_referenced_bindings(&sum, &mut referenced);
        let mut params = vec![HirParam { name: lhs_name.clone(), ty: HirType::F64 }];
        let mut captures = Vec::new();
        for name in referenced.into_iter().filter(|name| *name != lhs_name) {
            let Some(ty) = self.scope.get(&name).cloned() else {
                continue;
            };
            let param = HirParam { name: name.clone(), ty };
            if param.ty == HirType::Json && self.immutable_bindings.contains(&name) {
                params.push(param);
            } else {
                captures.push(param);
            }
        }
        let mut arguments: Vec<_> = params.iter().map(|param| HirExpr::Var(param.name.clone())).collect();
        let lambda = |body, arguments| {
            let lambda = HirExpr::Lambda(captures.clone(), params.clone(), HirType::F64, Box::new(body));
            HirExpr::Call(Box::new(lambda), arguments)
        };
        let result = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(sum.clone()), Box::new(sum.clone()))),
            Box::new(HirExpr::BinOp(BinOp::Add, Box::new(left), Box::new(sum))),
            Box::new(lambda(general, arguments.clone())),
            HirType::F64,
        );
        arguments[0] = lhs;
        Ok(lambda(result, arguments))
    }

    /// The number a `lower_add_json_guarded` result would have when all its operands are stored numbers: an
    /// expression of peeks only (NaN otherwise), over variables. `None` for every other shape.
    fn stored_sum(value: &HirExpr) -> Option<HirExpr> {
        let HirExpr::Call(callee, arguments) = value else {
            return None;
        };
        let (HirExpr::Lambda(_, params, _, body), [bound]) = (callee.as_ref(), arguments.as_slice()) else {
            return None;
        };
        let ([param], HirExpr::Conditional(test, ..)) = (params.as_slice(), body.as_ref()) else {
            return None;
        };
        let HirExpr::BinOp(BinOp::EqEqEq, sum, _) = test.as_ref() else {
            return None;
        };
        let HirExpr::BinOp(BinOp::Add, left, right) = sum.as_ref() else {
            return None;
        };
        if !param.name.starts_with("__thaw_add_stored_lhs_") {
            return None;
        }
        let HirExpr::Call(peek, operands) = left.as_ref() else {
            return None;
        };
        let left = match bound {
            HirExpr::Var(_) => {
                let mut operands = operands.clone();
                operands[0] = bound.clone();
                HirExpr::Call(peek.clone(), operands)
            }
            // a nested sum, which the left peek reads as a plain value
            _ if operands.len() == 1 => Self::stored_sum(bound)?,
            _ => return None,
        };
        Some(HirExpr::BinOp(BinOp::Add, Box::new(left), right.clone()))
    }

    /// `any + any`: two stored numbers are added directly. The right operand must be a variable or a field read
    /// of one, so that reading it early or twice cannot be observed; everything else takes the general `+`.
    pub(super) fn lower_add_json_guarded(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
        guaranteed_string: bool,
    ) -> Result<HirExpr, String> {
        if guaranteed_string
            || self.infer_expr_type(&lhs)? != HirType::Json
            || self.infer_expr_type(&rhs)? != HirType::Json
        {
            return self.lower_add_json_general(lhs, rhs, guaranteed_string);
        }
        let right = match Self::peekable_read(&rhs) {
            Some((HirExpr::Var(name), peek, key, _)) => {
                Some((peek, vec![HirExpr::Var(name), HirExpr::Lit(HirLit::Str(key))]))
            }
            None if matches!(rhs, HirExpr::Var(_)) => Some(("__thaw_json_peek_number", vec![rhs.clone()])),
            _ => None,
        };
        let Some((right_peek, right_arguments)) = right else {
            return self.lower_add_json_general(lhs, rhs, false);
        };
        let name = format!("__thaw_add_stored_lhs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let receiver = HirExpr::Var(name.clone());
        let (bound, left_peek, left_arguments, left) = match Self::peekable_read(&lhs) {
            Some((object, peek, key, guards)) => {
                let read = guards
                    .into_iter()
                    .fold(receiver.clone(), |read, guard| HirExpr::Call(Box::new(guard), vec![read]));
                (object, peek, vec![receiver, HirExpr::Lit(HirLit::Str(key))], read)
            }
            None => (lhs, "__thaw_json_peek_number", vec![receiver.clone()], receiver),
        };
        let peek = |name: &str, arguments| HirExpr::Call(Box::new(HirExpr::Var(name.into())), arguments);
        // a NaN peek (not a stored number) makes the sum NaN; so does `Infinity + -Infinity`, which the
        // general `+` then answers the same way
        let sum = HirExpr::BinOp(
            BinOp::Add,
            Box::new(peek(left_peek, left_arguments)),
            Box::new(peek(right_peek, right_arguments)),
        );
        let fast = self.coerce_to_declared(&HirType::Json, sum.clone())?;
        let general = self.lower_add_json_general(left, rhs, false)?;
        let general = self.coerce_to_declared(&HirType::Json, general)?;
        let result = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(sum.clone()), Box::new(sum))),
            Box::new(fast),
            Box::new(general),
            HirType::Json,
        );
        self.wrap_call_argument_bindings(result, &[(name, HirType::Json, bound)])
    }

    /// A guarded field read whose number can be peeked without boxing it: `(object, peek, key, guards)`. Applying
    /// the guards to the object, innermost first, gives the read back. `x.field.length` peeks in `x`.
    fn peekable_read(value: &HirExpr) -> Option<(HirExpr, &'static str, String, Vec<HirExpr>)> {
        let guarded = |value: &HirExpr| match value {
            HirExpr::Call(callee, arguments) => match (callee.as_ref(), arguments.as_slice()) {
                (HirExpr::Lambda(captures, params, _, body), [object]) if captures.is_empty() => {
                    Self::guarded_read_field(params, body).map(|field| (object.clone(), field, callee.clone()))
                }
                _ => None,
            },
            _ => None,
        };
        let (object, field, guard) = guarded(value)?;
        if field == "length" {
            if let Some((outer, inner, inner_guard)) = guarded(&object) {
                if inner != "length" {
                    return Some((outer, "__thaw_json_field_length", inner, vec![*inner_guard, *guard]));
                }
            }
        }
        Some((object, "__thaw_json_own_number", field, vec![*guard]))
    }

    /// The field a `JsonGet` behind its null/undefined guard reads from the guard's one parameter.
    fn guarded_read_field(params: &[HirParam], body: &HirExpr) -> Option<String> {
        let ([param], HirExpr::Block(statements)) = (params, body) else {
            return None;
        };
        let [HirStmt::If(..), HirStmt::Return(Some(HirExpr::JsonGet(object, field)))] = statements.as_slice() else {
            return None;
        };
        matches!(object.as_ref(), HirExpr::Var(name) if *name == param.name).then(|| field.clone())
    }

    fn lower_add_into_number_general(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        let sum = if self.infer_expr_type(&rhs)? == HirType::JsValue {
            self.lower_add_with_live_json(lhs, rhs)?
        } else {
            self.lower_add_with_to_primitive(lhs, rhs)?
        };
        let sum = self.coerce_to_declared(&HirType::Json, sum)?;
        let name = format!("__thaw_add_number_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let is_number = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                vec![HirExpr::Var(name.clone())],
            )),
            Box::new(HirExpr::Lit(HirLit::Str("number".into()))),
        );
        let number = self.coerce_primitive_to_number(HirExpr::Var(name.clone()))?;
        let checked = HirExpr::Block(vec![
            HirStmt::If(
                is_number,
                vec![HirStmt::Return(Some(number))],
                vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                    "`+=` made a string, which a `number` variable cannot hold".into(),
                )))],
            ),
        ]);
        self.wrap_call_argument_bindings(checked, &[(name, HirType::Json, sum)])
    }

    /// An `any` value flowing into a `number` slot (declaration, assignment, argument or return):
    /// JavaScript stores the value itself, so a string, boolean, object or function throws here instead
    /// of becoming the `NaN` (or `1`) a numeric coercion makes of it. A string that already is the number's
    /// own spelling (`"72"`, what a `number` parameter handed an `any` argument holds) still converts.
    // ponytail: `undefined`/`null` still become `NaN`/`0`; keeping them needs a wider slot type.
    pub(in crate::lower) fn coerce_assigned_value(&mut self, slot: &HirType, value: HirExpr) -> Result<HirExpr, String> {
        if *slot != HirType::F64
            || !matches!(self.infer_expr_type(&value)?, HirType::Json | HirType::JsValue)
        {
            return Ok(value);
        }
        // Read a live handle as the `number` conversion always has: wrapped as JSON it can be an engine
        // marker object (inside a thaw-js call's arguments) rather than the value it holds.
        let value = match value {
            HirExpr::JsValueAsJson(handle) => HirExpr::Call(Box::new(HirExpr::Var("readDynamicValue".into())), vec![*handle]),
            value if self.infer_expr_type(&value)? == HirType::JsValue => {
                HirExpr::Call(Box::new(HirExpr::Var("readDynamicValue".into())), vec![value])
            }
            value => value,
        };
        // A number field of an object is read straight from it; only a non-number takes the check.
        if let Some((object, peek_name, field, guards)) = Self::peekable_read(&value) {
            let name = format!("__thaw_field_number_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::Json);
            let receiver = HirExpr::Var(name.clone());
            let peek = HirExpr::Call(
                Box::new(HirExpr::Var(peek_name.into())),
                vec![receiver.clone(), HirExpr::Lit(HirLit::Str(field))],
            );
            let read = guards.into_iter().fold(receiver, |read, guard| HirExpr::Call(Box::new(guard), vec![read]));
            let checked = self.checked_number(read)?;
            let result = HirExpr::Conditional(
                Box::new(HirExpr::BinOp(BinOp::EqEqEq, Box::new(peek.clone()), Box::new(peek.clone()))),
                Box::new(peek),
                Box::new(checked),
                HirType::F64,
            );
            return self.wrap_call_argument_bindings(result, &[(name, HirType::Json, object)]);
        }
        self.checked_number(value)
    }

    /// `coerce_assigned_value` for a slot whose declaration is at `position`: only the user's own
    /// declarations are checked.
    pub(in crate::lower) fn coerce_user_value(&mut self, slot: &HirType, value: HirExpr, position: swc_common::BytePos) -> Result<HirExpr, String> {
        if !crate::lower::is_user_source(position.0) {
            return Ok(value);
        }
        self.coerce_assigned_value(slot, value)
    }

    /// The `number` an `any` holds, or a run-time error when it holds something else.
    fn checked_number(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        let name = format!("__thaw_assign_number_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let stored = HirExpr::Var(name.clone());
        let kind_is = |kind: &str| {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_json_typeof".into())),
                    vec![stored.clone()],
                )),
                Box::new(HirExpr::Lit(HirLit::Str(kind.into()))),
            )
        };
        let number = self.coerce_primitive_to_number(stored.clone())?;
        let accept = || vec![HirStmt::Return(Some(number.clone()))];
        let falsy = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::JsonAsBool(Box::new(stored.clone()))),
            Box::new(HirExpr::Lit(HirLit::Bool(false))),
        );
        let spelled_as_number = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                vec![number.clone()],
            )),
            Box::new(HirExpr::JsonAsString(Box::new(stored.clone()))),
        );
        let checked = HirExpr::Block(vec![
            HirStmt::If(kind_is("number"), accept(), Vec::new()),
            HirStmt::If(
                kind_is("string"),
                vec![HirStmt::If(spelled_as_number, accept(), Vec::new())],
                Vec::new(),
            ),
            HirStmt::If(kind_is("undefined"), accept(), Vec::new()),
            // `null` is the only falsy object.
            HirStmt::If(
                falsy,
                vec![HirStmt::If(kind_is("object"), accept(), Vec::new())],
                Vec::new(),
            ),
            HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                "a `number` slot cannot hold a non-number `any` value".into(),
            ))),
        ]);
        self.wrap_call_argument_bindings(checked, &[(name, HirType::Json, value)])
    }

    fn lower_add_with_live_json(&mut self, lhs: HirExpr, rhs: HirExpr) -> Result<HirExpr, String> {
        let lhs_ty = self.infer_expr_type(&lhs)?;
        let rhs_ty = self.infer_expr_type(&rhs)?;
        let lhs_name = format!("__thaw_add_live_lhs_{}", self.next_binding);
        self.next_binding += 1;
        let rhs_name = format!("__thaw_add_live_rhs_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(lhs_name.clone(), lhs_ty.clone());
        self.scope.insert(rhs_name.clone(), rhs_ty.clone());
        let left = if matches!(&lhs_ty, HirType::StrLiteral(_)) {
            HirExpr::TypedClosure(HirType::Str, Box::new(HirExpr::Var(lhs_name.clone())))
        } else {
            HirExpr::Var(lhs_name.clone())
        };
        let right = if matches!(&rhs_ty, HirType::StrLiteral(_)) {
            HirExpr::TypedClosure(HirType::Str, Box::new(HirExpr::Var(rhs_name.clone())))
        } else {
            HirExpr::Var(rhs_name.clone())
        };
        let left = self.coerce_to_declared(&HirType::Json, left)?;
        let right = self.coerce_to_declared(&HirType::Json, right)?;
        let arguments = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(vec![left, right]),
            HirType::Array(Box::new(HirType::Json)),
        )?;
        let callable = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::DYNAMIC_ADD.into()))],
        );
        let result = HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixed".into())),
            vec![callable, arguments, HirExpr::ArrayLit(Vec::new())],
        );
        self.wrap_call_argument_bindings(
            result,
            &[(lhs_name, lhs_ty, lhs), (rhs_name, rhs_ty, rhs)],
        )
    }

    /// The decimal digits of a `bigint`-like operand: a native `i64` via
    /// `thaw_i64_to_string`, or a live `JsValue` (a `bigint` beyond `i64`,
    /// kept as a handle) via its own `toString()`. Used to compare a
    /// fixed-width native `bigint` against one outside its range.
    fn bigint_decimal_string(&mut self, value: HirExpr, ty: &HirType) -> Result<HirExpr, String> {
        match ty {
            HirType::BigInt => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_i64_to_string".into())),
                vec![value],
            )),
            HirType::JsValue => {
                let no_args =
                    self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(Vec::new()))?;
                let call = HirExpr::Call(
                    Box::new(HirExpr::Var("callDynamicMethod".into())),
                    vec![value, HirExpr::Lit(HirLit::Str("toString".into())), no_args],
                );
                Ok(HirExpr::JsonAsString(Box::new(call)))
            }
            other => Err(format!(
                "a bigint comparison needs a native `bigint` or a dynamic bigint, got {other:?}"
            )),
        }
    }

    /// `+`/`-`/`*`/`/`/`%` between a native `bigint` and a beyond-`i64` one
    /// (a live handle), which the ordinary numeric path rejects. Both
    /// sides become decimal strings, the operation runs in the runtime
    /// (arbitrary precision), and the digits are wrapped back into a real
    /// BigInt handle so chained arithmetic keeps working.
    fn lower_bigint_arithmetic(
        &mut self,
        lhs: &HirExpr,
        rhs: &HirExpr,
        op: BinaryOp,
    ) -> Result<Option<HirExpr>, String> {
        let intrinsic = match op {
            BinaryOp::Add => "__thaw_bigint_decimal_add",
            BinaryOp::Sub => "__thaw_bigint_decimal_sub",
            BinaryOp::Mul => "__thaw_bigint_decimal_mul",
            BinaryOp::Div => "__thaw_bigint_decimal_div",
            BinaryOp::Mod => "__thaw_bigint_decimal_mod",
            BinaryOp::BitAnd => "__thaw_bigint_decimal_and",
            BinaryOp::BitOr => "__thaw_bigint_decimal_or",
            BinaryOp::BitXor => "__thaw_bigint_decimal_xor",
            BinaryOp::LShift => "__thaw_bigint_decimal_shl",
            BinaryOp::RShift => "__thaw_bigint_decimal_shr",
            _ => return Ok(None),
        };
        let lhs_type = self.infer_expr_type(lhs)?;
        let rhs_type = self.infer_expr_type(rhs)?;
        let mixed = matches!(
            (&lhs_type, &rhs_type),
            (HirType::JsValue, HirType::BigInt) | (HirType::BigInt, HirType::JsValue)
        );
        // Two beyond-`i64` handles (e.g. two large literals) only for the
        // operations the ordinary path rejects outright; `+` between two
        // dynamic values keeps its existing string-concatenation behavior
        // (thaw can't tell a dynamic bigint from a dynamic string).
        let both_dynamic =
            lhs_type == HirType::JsValue && rhs_type == HirType::JsValue && op != BinaryOp::Add;
        if !mixed && !both_dynamic {
            return Ok(None);
        }
        if both_dynamic {
            // Two live values may be numbers or bigints: let JS's own operator decide.
            let symbol = match op {
                BinaryOp::Sub => "-",
                BinaryOp::Mul => "*",
                BinaryOp::Div => "/",
                BinaryOp::Mod => "%",
                BinaryOp::BitAnd => "&",
                BinaryOp::BitOr => "|",
                BinaryOp::BitXor => "^",
                BinaryOp::LShift => "<<",
                _ => ">>",
            };
            let callable = HirExpr::Call(
                Box::new(HirExpr::Var("getDynamicValue".into())),
                vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::DYNAMIC_BINARY.into()))],
            );
            let operator = self.wrap_native_value_as_json(
                HirExpr::ArrayLit(vec![HirExpr::Lit(HirLit::Str(symbol.into()))]),
                HirType::Array(Box::new(HirType::Str)),
            )?;
            let call = HirExpr::Call(
                Box::new(HirExpr::Var("callDynamicValueMixedHandle".into())),
                vec![callable, operator, HirExpr::ArrayLit(vec![lhs.clone(), rhs.clone()])],
            );
            let name = format!("__thaw_dynamic_binary_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(name.clone(), HirType::JsValue);
            return Ok(Some(self.wrap_call_argument_bindings(
                HirExpr::Var(name.clone()),
                &[(name, HirType::JsValue, call)],
            )?));
        }
        let left = self.bigint_decimal_string(lhs.clone(), &lhs_type)?;
        let right = self.bigint_decimal_string(rhs.clone(), &rhs_type)?;
        let digits = HirExpr::Call(Box::new(HirExpr::Var(intrinsic.into())), vec![left, right]);
        let constructor = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::GLOBAL_BIGINT.into()))],
        );
        let arguments = self.coerce_to_declared(&HirType::Json, HirExpr::ArrayLit(vec![digits]))?;
        Ok(Some(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueHandle".into())),
            vec![constructor, arguments],
        )))
    }

    /// Strict equality between a native `bigint` and a beyond-`i64` one
    /// (a live handle), which `coerce_strict_equality_operands` would
    /// reject as incompatible: equal exactly when their decimal digits
    /// agree.
    #[allow(dead_code)]
    fn lower_mixed_bigint_equality(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
    ) -> Result<Option<HirExpr>, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        let rhs_type = self.infer_expr_type(&rhs)?;
        if !matches!(
            (&lhs_type, &rhs_type),
            (HirType::JsValue, HirType::BigInt) | (HirType::BigInt, HirType::JsValue)
        ) {
            return Ok(None);
        }
        let left = self.bigint_decimal_string(lhs, &lhs_type)?;
        let right = self.bigint_decimal_string(rhs, &rhs_type)?;
        let comparison = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bigint_decimal_cmp".into())),
            vec![left, right],
        );
        Ok(Some(HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(comparison),
            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
        )))
    }

    fn lower_relational(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
        op: BinOp,
    ) -> Result<HirExpr, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        let rhs_type = self.infer_expr_type(&rhs)?;
        if matches!((&lhs_type, &rhs_type), (HirType::I64, HirType::I64) | (HirType::BigInt, HirType::BigInt)) {
            return Ok(HirExpr::BinOp(op, Box::new(lhs), Box::new(rhs)));
        }
        // A native `bigint` against a beyond-`i64` one (a live handle):
        // compare their decimal digits, which orders integers exactly.
        if matches!(
            (&lhs_type, &rhs_type),
            (HirType::JsValue, HirType::BigInt) | (HirType::BigInt, HirType::JsValue)
        ) {
            let left = self.bigint_decimal_string(lhs, &lhs_type)?;
            let right = self.bigint_decimal_string(rhs, &rhs_type)?;
            let comparison = HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_bigint_decimal_cmp".into())),
                vec![left, right],
            );
            return Ok(HirExpr::BinOp(
                op,
                Box::new(comparison),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
            ));
        }
        if self.infer_expr_type(&lhs)? == HirType::Str
            && self.infer_expr_type(&rhs)? == HirType::Str
        {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var(
                    match op {
                        BinOp::Lt => "__thaw_string_lt",
                        BinOp::Gt => "__thaw_string_gt",
                        BinOp::LtEq => "__thaw_string_lte",
                        BinOp::GtEq => "__thaw_string_gte",
                        _ => unreachable!(),
                    }
                    .to_string(),
                )),
                vec![lhs, rhs],
            ));
        }
        // A live host value (`a.name` of a host object in a sort comparator) is read as `Json`
        // first so the string/number runtime dispatch below applies to it too.
        if (lhs_type == HirType::JsValue || rhs_type == HirType::JsValue)
            && matches!(lhs_type, HirType::JsValue | HirType::Json | HirType::Str)
            && matches!(rhs_type, HirType::JsValue | HirType::Json | HirType::Str)
        {
            let lhs = if lhs_type == HirType::JsValue { self.coerce_to_declared(&HirType::Json, lhs)? } else { lhs };
            let rhs = if rhs_type == HirType::JsValue { self.coerce_to_declared(&HirType::Json, rhs)? } else { rhs };
            if self.infer_expr_type(&lhs)? != HirType::JsValue && self.infer_expr_type(&rhs)? != HirType::JsValue {
                return self.lower_relational(lhs, rhs, op);
            }
            return Ok(HirExpr::BinOp(
                op,
                Box::new(self.coerce_primitive_to_number(lhs)?),
                Box::new(self.coerce_primitive_to_number(rhs)?),
            ));
        }
        // Dynamic operands compare as strings when both runtime values are
        // strings (code-unit order) and numerically otherwise.
        let string_or_json = |ty: &HirType| matches!(ty, HirType::Str | HirType::Json);
        if (lhs_type == HirType::Json || rhs_type == HirType::Json)
            && string_or_json(&lhs_type)
            && string_or_json(&rhs_type)
        {
            let left_name = format!("__thaw_relational_left_{}", self.next_binding);
            let right_name = format!("__thaw_relational_right_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(left_name.clone(), lhs_type.clone());
            self.scope.insert(right_name.clone(), rhs_type.clone());
            let left = HirExpr::Var(left_name.clone());
            let right = HirExpr::Var(right_name.clone());
            let both_strings = {
                let left_is =
                    self.add_operand_has_primitive_type(left.clone(), &lhs_type, "string");
                let right_is =
                    self.add_operand_has_primitive_type(right.clone(), &rhs_type, "string");
                self.lower_logical_expr(left_is, right_is, true)?
            };
            let text = |value: HirExpr, ty: &HirType| {
                if *ty == HirType::Json {
                    HirExpr::JsonAsString(Box::new(value))
                } else {
                    value
                }
            };
            let string_compare = HirExpr::Call(
                Box::new(HirExpr::Var(
                    match op {
                        BinOp::Lt => "__thaw_string_lt",
                        BinOp::Gt => "__thaw_string_gt",
                        BinOp::LtEq => "__thaw_string_lte",
                        BinOp::GtEq => "__thaw_string_gte",
                        _ => unreachable!(),
                    }
                    .to_string(),
                )),
                vec![
                    text(left.clone(), &lhs_type),
                    text(right.clone(), &rhs_type),
                ],
            );
            let numeric = HirExpr::BinOp(
                op,
                Box::new(self.coerce_primitive_to_number(left)?),
                Box::new(self.coerce_primitive_to_number(right)?),
            );
            let result = HirExpr::Conditional(
                Box::new(both_strings),
                Box::new(string_compare),
                Box::new(numeric),
                HirType::Bool,
            );
            return self.wrap_call_argument_bindings(
                result,
                &[(left_name, lhs_type, lhs), (right_name, rhs_type, rhs)],
            );
        }
        if let Some(exact) = self.bigint_number_comparison(op, &lhs, &rhs)? {
            return Ok(exact);
        }
        let lhs = self.bigint_to_number(lhs)?;
        let rhs = self.bigint_to_number(rhs)?;
        Ok(HirExpr::BinOp(
            op,
            Box::new(self.coerce_primitive_to_number(lhs)?),
            Box::new(self.coerce_primitive_to_number(rhs)?),
        ))
    }

    /// Exact `bigint <op> number` (no rounding of the bigint to a double): the runtime orders the
    /// two as `-1/0/1` (`NaN` when the number is `NaN`, so every comparison is false) and the
    /// operator is applied to that order against zero. `None` unless exactly one side is a `bigint`
    /// and the other a plain `number`.
    fn bigint_number_comparison(&self, op: BinOp, lhs: &HirExpr, rhs: &HirExpr) -> Result<Option<HirExpr>, String> {
        let (lhs_type, rhs_type) = (self.infer_expr_type(lhs)?, self.infer_expr_type(rhs)?);
        let (big, number, big_on_left) = match (lhs_type, rhs_type) {
            (HirType::BigInt, HirType::F64) => (lhs, rhs, true),
            (HirType::F64, HirType::BigInt) => (rhs, lhs, false),
            _ => return Ok(None),
        };
        let order = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_bigint_cmp_number".to_string())),
            vec![big.clone(), number.clone()],
        );
        let zero = HirExpr::Lit(HirLit::F64(0.0));
        // `order` is big-versus-number, so a number on the left mirrors the operands.
        let (a, b) = if big_on_left { (order, zero) } else { (zero, order) };
        Ok(Some(HirExpr::BinOp(op, Box::new(a), Box::new(b))))
    }

    /// A native `bigint` compared with a `number` (`1n < 2`, `3n == 3`) is compared as a
    /// number; exact within 2^53. Arithmetic still rejects the mix, as JS throws there.
    pub(crate) fn bigint_to_number(&self, value: HirExpr) -> Result<HirExpr, String> {
        Ok(if self.infer_expr_type(&value)? == HirType::BigInt {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_i64_to_number".to_string())),
                vec![value],
            )
        } else {
            value
        })
    }

    fn lower_optional_undefined_equality(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
    ) -> Result<Option<HirExpr>, String> {
        let lhs_type = self.infer_expr_type(&lhs)?;
        let rhs_type = self.infer_expr_type(&rhs)?;
        if rhs_type == HirType::Undefined {
            if let HirExpr::TypedIndex(array, index, _) = &lhs {
                if let HirType::Array(element) = self.infer_expr_type(array)? {
                    if !matches!(
                        element.as_ref(),
                        HirType::Optional(_) | HirType::Nullish(_) | HirType::Undefined
                    ) && !matches!(element.as_ref(), HirType::Union(members) if members.contains(&HirType::Undefined))
                    {
                        let is_json_element = *element == HirType::Json;
                        let has_function_element = Self::contains_function_value(&element);
                        let element_type = element.as_ref().clone();
                        let array_expr = array.as_ref().clone();
                        let index_expr = index.as_ref().clone();
                        let array_name = format!("__thaw_index_array_{}", self.next_binding);
                        self.next_binding += 1;
                        let index_name = format!("__thaw_index_value_{}", self.next_binding);
                        self.next_binding += 1;
                        let array_type = HirType::Array(element);
                        self.scope.insert(array_name.clone(), array_type.clone());
                        self.scope.insert(index_name.clone(), HirType::F64);
                        let array = HirExpr::Var(array_name.clone());
                        let index = HirExpr::Var(index_name.clone());
                        let in_bounds = self.lower_logical_expr(
                            HirExpr::BinOp(
                                BinOp::GtEq,
                                Box::new(index.clone()),
                                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                            ),
                            HirExpr::BinOp(
                                BinOp::Lt,
                                Box::new(index.clone()),
                                Box::new(HirExpr::ArrayLen(Box::new(array.clone()))),
                            ),
                            true,
                        )?;
                        let integer_index = self.lower_logical_expr(
                            in_bounds,
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(index.clone()),
                                Box::new(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_math_trunc".into())),
                                    vec![index.clone()],
                                )),
                            ),
                            true,
                        )?;
                        let present = self.lower_logical_expr(
                            integer_index,
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_array_index_state".into())),
                                    vec![array.clone(), index.clone()],
                                )),
                                Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                            ),
                            true,
                        )?;
                        let missing = HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(present),
                            Box::new(HirExpr::Lit(HirLit::Bool(false))),
                        );
                        // A present (state `1`, not the `2` a literal/
                        // `OptionalNone(Json)` write marks) slot can still
                        // *hold* the real `Json` "undefined" sentinel
                        // (`thaw_json_undefined`) -- e.g. `.map()`'s generic
                        // `IndexAssign` write path (`lower_array_map`'s
                        // "callback type already matches element type" fast
                        // path) marks state `1` unconditionally, with no
                        // concept of "the value I'm storing happens to be
                        // undefined". The presence-state check above can't
                        // see that; also check the loaded value itself for a
                        // `Json` element, so `mapped[i] === undefined` agrees
                        // with `typeof mapped[i] === "undefined"` regardless
                        // of which write path produced the slot.
                        let missing = if is_json_element || has_function_element {
                            let loaded = HirExpr::TypedIndex(
                                Box::new(array),
                                Box::new(index),
                                element_type.clone(),
                            );
                            let value_is_undefined = if is_json_element {
                                HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                                    vec![loaded],
                                )
                            } else {
                                HirExpr::BinOp(
                                    BinOp::EqEqEq,
                                    Box::new(
                                        self.function_observable_absence(loaded, &element_type),
                                    ),
                                    Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                                )
                            };
                            self.lower_logical_expr(missing, value_is_undefined, false)?
                        } else {
                            missing
                        };
                        let undefined_name =
                            format!("__thaw_index_undefined_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope
                            .insert(undefined_name.clone(), HirType::Undefined);
                        let snapshot_name = format!("__thaw_index_missing_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(snapshot_name.clone(), HirType::Bool);
                        return self
                            .wrap_call_argument_bindings(
                                HirExpr::Var(snapshot_name.clone()),
                                &[
                                    (array_name, array_type, array_expr),
                                    (index_name, HirType::F64, index_expr),
                                    (snapshot_name, HirType::Bool, missing),
                                    (undefined_name, HirType::Undefined, rhs),
                                ],
                            )
                            .map(Some);
                    }
                }
            }
        }
        if lhs_type == HirType::Undefined && matches!(rhs, HirExpr::TypedIndex(_, _, _)) {
            return self.lower_optional_undefined_equality(rhs, lhs);
        }
        let result = match (&lhs_type, &rhs_type) {
            (HirType::Optional(payload), HirType::Undefined) => Some(HirExpr::OptionalIsNone(
                Box::new(lhs),
                payload.as_ref().clone(),
            )),
            (HirType::Undefined, HirType::Optional(payload)) => Some(HirExpr::OptionalIsNone(
                Box::new(rhs),
                payload.as_ref().clone(),
            )),
            (HirType::Optional(payload), other) if payload.as_ref() == other => {
                let left_name = format!("__thaw_optional_equality_left_{}", self.next_binding);
                self.next_binding += 1;
                let right_name = format!("__thaw_optional_equality_right_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(left_name.clone(), lhs_type.clone());
                self.scope.insert(right_name.clone(), rhs_type.clone());
                let left = HirExpr::Var(left_name.clone());
                let result = HirExpr::Block(vec![HirStmt::If(
                    HirExpr::OptionalIsNone(Box::new(left.clone()), other.clone()),
                    vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Bool(false))))],
                    vec![HirStmt::Return(Some(HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::OptionalValue(Box::new(left), other.clone())),
                        Box::new(HirExpr::Var(right_name.clone())),
                    )))],
                )]);
                Some(self.wrap_call_argument_bindings(
                    result,
                    &[
                        (left_name, lhs_type.clone(), lhs),
                        (right_name, rhs_type.clone(), rhs),
                    ],
                )?)
            }
            (other, HirType::Optional(payload)) if payload.as_ref() == other => {
                return self.lower_optional_undefined_equality(rhs, lhs);
            }
            // `string | null` / `number | null | undefined` / `bigint | null` ... against the same
            // scalar: absent is never equal, a present payload compares by value.
            (HirType::Nullable(payload) | HirType::Nullish(payload), other)
                if payload.as_ref() == other && Self::absence_scalar_payload(other) =>
            {
                let kind = if matches!(lhs_type, HirType::Nullable(_)) {
                    AbsenceKind::Nullable
                } else {
                    AbsenceKind::Nullish
                };
                let left_name = format!("__thaw_absence_equality_left_{}", self.next_binding);
                self.next_binding += 1;
                let right_name = format!("__thaw_absence_equality_right_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(left_name.clone(), lhs_type.clone());
                self.scope.insert(right_name.clone(), rhs_type.clone());
                let left = HirExpr::Var(left_name.clone());
                let result = HirExpr::Block(vec![HirStmt::If(
                    self.absence_is_none(kind, left.clone(), other.clone()),
                    vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Bool(false))))],
                    vec![HirStmt::Return(Some(HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(self.absence_value(kind, left, other.clone())),
                        Box::new(HirExpr::Var(right_name.clone())),
                    )))],
                )]);
                Some(self.wrap_call_argument_bindings(
                    result,
                    &[(left_name, lhs_type.clone(), lhs), (right_name, rhs_type.clone(), rhs)],
                )?)
            }
            (other, HirType::Nullable(payload) | HirType::Nullish(payload))
                if payload.as_ref() == other && Self::absence_scalar_payload(other) =>
            {
                return self.lower_optional_undefined_equality(rhs, lhs);
            }
            (HirType::Optional(left), HirType::Optional(right)) if left == right => {
                Some(self.lower_absence_equality(
                    lhs,
                    rhs,
                    lhs_type.clone(),
                    rhs_type.clone(),
                    left.as_ref().clone(),
                    AbsenceKind::Optional,
                )?)
            }
            (HirType::Nullable(left), HirType::Nullable(right)) if left == right => {
                Some(self.lower_absence_equality(
                    lhs,
                    rhs,
                    lhs_type.clone(),
                    rhs_type.clone(),
                    left.as_ref().clone(),
                    AbsenceKind::Nullable,
                )?)
            }
            (HirType::Nullish(left), HirType::Nullish(right)) if left == right => {
                Some(self.lower_absence_equality(
                    lhs,
                    rhs,
                    lhs_type.clone(),
                    rhs_type.clone(),
                    left.as_ref().clone(),
                    AbsenceKind::Nullish,
                )?)
            }
            (HirType::Json, HirType::Null) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_null".into())),
                vec![lhs],
            )),
            (HirType::Null, HirType::Json) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_null".into())),
                vec![rhs],
            )),
            (HirType::Json, HirType::Undefined) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                vec![lhs],
            )),
            (HirType::Undefined, HirType::Json) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                vec![rhs],
            )),
            // A live `JsValue` (a real JS engine handle, e.g. `const x:
            // JsValue = someDynamicCall()`) has no equivalent of the
            // `Json` case above's `$__thaw_napi_undefined$` sentinel
            // tag to check locally -- there's no local representation
            // of "undefined" to compare against at all, only the live
            // handle itself. Ask the engine directly instead, the same
            // way `typeof` on a `JsValue` already does
            // (`__thaw_typeof_dynamic_value`, just above in this same
            // file's `UnaryOp::TypeOf` handling): round-trip through a
            // tiny bootstrap-registered JS function
            // (`__thaw_is_undefined_dynamic_value`) via
            // `callDynamicValueWithValue`, decoding its boolean result.
            // Without this arm, the call fell through to the catch-all
            // `(_, HirType::Undefined) => false` below -- unconditionally
            // wrong for a live value that genuinely is `undefined` (real
            // trigger: joi's `schema.validate(...)` result, whose
            // `.error` field on a valid input is a real absent/
            // `undefined` property read off a live handle).
            (HirType::JsValue, HirType::Undefined) => Some(self.dynamic_value_is_undefined(lhs)),
            (HirType::Undefined, HirType::JsValue) => Some(self.dynamic_value_is_undefined(rhs)),
            // Same story as the `Undefined` case just above, for
            // `null` instead: a live value that's genuinely `null`
            // otherwise fell through to the blanket `(HirType::Null,
            // _) | (_, HirType::Null) => false` catch-all further
            // down, unconditionally wrong.
            (HirType::JsValue, HirType::Null) => Some(self.dynamic_value_is_null(lhs)),
            (HirType::Null, HirType::JsValue) => Some(self.dynamic_value_is_null(rhs)),
            (HirType::Nullable(payload), HirType::Null) => Some(HirExpr::NullableIsNone(
                Box::new(lhs),
                payload.as_ref().clone(),
            )),
            (HirType::Null, HirType::Nullable(payload)) => Some(HirExpr::NullableIsNone(
                Box::new(rhs),
                payload.as_ref().clone(),
            )),
            (HirType::Nullish(payload), HirType::Null) => Some(HirExpr::NullishIsNull(
                Box::new(lhs),
                payload.as_ref().clone(),
            )),
            (HirType::Null, HirType::Nullish(payload)) => Some(HirExpr::NullishIsNull(
                Box::new(rhs),
                payload.as_ref().clone(),
            )),
            (HirType::Nullish(payload), HirType::Undefined) => Some(HirExpr::NullishIsUndefined(
                Box::new(lhs),
                payload.as_ref().clone(),
            )),
            (HirType::Undefined, HirType::Nullish(payload)) => Some(HirExpr::NullishIsUndefined(
                Box::new(rhs),
                payload.as_ref().clone(),
            )),
            (HirType::Union(left), HirType::Union(right)) if left == right => Some(
                HirExpr::UnionIsEqual(Box::new(lhs), Box::new(rhs), left.clone()),
            ),
            (HirType::Union(left), HirType::Union(right))
                if equivalent_union_members(left, right) =>
            {
                let rhs = self.coerce_to_declared(&HirType::Union(left.clone()), rhs)?;
                Some(HirExpr::UnionIsEqual(
                    Box::new(lhs),
                    Box::new(rhs),
                    left.clone(),
                ))
            }
            (HirType::Union(elements), member) => elements
                .iter()
                .position(|element| element == member)
                .map(|index| {
                    HirExpr::UnionMemberIsEqual(
                        Box::new(lhs),
                        Box::new(rhs),
                        index,
                        elements.clone(),
                    )
                }),
            (member, HirType::Union(elements)) => elements
                .iter()
                .position(|element| element == member)
                .map(|index| {
                    HirExpr::UnionMemberIsEqual(
                        Box::new(rhs),
                        Box::new(lhs),
                        index,
                        elements.clone(),
                    )
                }),
            (HirType::Null, HirType::Null) => Some(HirExpr::Lit(HirLit::Bool(true))),
            (HirType::Null, _) | (_, HirType::Null) => Some(HirExpr::Lit(HirLit::Bool(false))),
            (HirType::Undefined, HirType::Undefined) => Some(HirExpr::Lit(HirLit::Bool(true))),
            // A `string` can still hold the null pointer (a tagged template's
            // invalid-escape cooked entry), so compare honestly.
            (HirType::Str, HirType::Undefined) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_is_null".into())),
                vec![lhs],
            )),
            (HirType::Undefined, HirType::Str) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_string_is_null".into())),
                vec![rhs],
            )),
            (HirType::Undefined, _) | (_, HirType::Undefined) => {
                Some(HirExpr::Lit(HirLit::Bool(false)))
            }
            _ => None,
        };
        Ok(result)
    }

    /// `===` between two values of the same tagged-absence wrapper type
    /// (`Optional`/`Nullable`/`Nullish`). Both absent compare equal, except
    /// for a `Nullish` only when the absence *kind* also matches (`null !==
    /// undefined`); a value present on one side is never equal to an absent
    /// one; two present values compare by their payload's own `===`.
    fn lower_absence_equality(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
        lhs_type: HirType,
        rhs_type: HirType,
        payload: HirType,
        kind: AbsenceKind,
    ) -> Result<HirExpr, String> {
        let left_name = format!("__thaw_absence_equality_left_{}", self.next_binding);
        self.next_binding += 1;
        let right_name = format!("__thaw_absence_equality_right_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(left_name.clone(), lhs_type.clone());
        self.scope.insert(right_name.clone(), rhs_type.clone());
        let left = HirExpr::Var(left_name.clone());
        let right = HirExpr::Var(right_name.clone());

        let none_left = self.absence_is_none(kind, left.clone(), payload.clone());
        let none_right = self.absence_is_none(kind, right.clone(), payload.clone());
        let some_equality = self.lower_absence_payload_equality(
            self.absence_value(kind, left.clone(), payload.clone()),
            self.absence_value(kind, right.clone(), payload.clone()),
        )?;

        let mut stmts = Vec::new();
        match kind {
            AbsenceKind::Nullish => stmts.push(HirStmt::If(
                none_left,
                vec![HirStmt::If(
                    HirExpr::NullishIsNull(Box::new(left.clone()), payload.clone()),
                    vec![HirStmt::Return(Some(HirExpr::NullishIsNull(
                        Box::new(right.clone()),
                        payload.clone(),
                    )))],
                    vec![HirStmt::Return(Some(HirExpr::NullishIsUndefined(
                        Box::new(right.clone()),
                        payload.clone(),
                    )))],
                )],
                Vec::new(),
            )),
            _ => stmts.push(HirStmt::If(
                none_left,
                vec![HirStmt::Return(Some(none_right.clone()))],
                Vec::new(),
            )),
        }
        stmts.push(HirStmt::If(
            none_right,
            vec![HirStmt::Return(Some(HirExpr::Lit(HirLit::Bool(false))))],
            Vec::new(),
        ));
        stmts.push(HirStmt::Return(Some(some_equality)));

        self.wrap_call_argument_bindings(
            HirExpr::Block(stmts),
            &[(left_name, lhs_type, lhs), (right_name, rhs_type, rhs)],
        )
    }

    /// Payloads whose `===` against a present value is a plain scalar compare, so the absence
    /// arms can compare the unwrapped value directly.
    fn absence_scalar_payload(ty: &HirType) -> bool {
        matches!(ty, HirType::Str | HirType::F64 | HirType::Bool | HirType::BigInt)
    }

    /// Members of a union whose members are all scalars or absent (`string | number`,
    /// `string | null`, `number | undefined`, ...), or None for any other type.
    fn scalar_union_members(ty: &HirType) -> Option<Vec<HirType>> {
        let members = match ty {
            HirType::Union(members) => members.clone(),
            HirType::Optional(payload) => vec![payload.as_ref().clone(), HirType::Undefined],
            HirType::Nullable(payload) => vec![payload.as_ref().clone(), HirType::Null],
            HirType::Nullish(payload) => {
                vec![payload.as_ref().clone(), HirType::Null, HirType::Undefined]
            }
            _ => return None,
        };
        members
            .iter()
            .all(|member| {
                matches!(
                    member,
                    HirType::Str
                        | HirType::StrLiteral(_)
                        | HirType::F64
                        | HirType::Bool
                        | HirType::Null
                        | HirType::Undefined
                )
            })
            .then_some(members)
    }

    /// `union` against `other` when one side is a scalar union and the other is a scalar or
    /// another scalar union: the union is tested one member at a time, and each member compares
    /// with `other` under the same operator, so every member keeps its own rule. Both operands
    /// are bound once, before any member test reads them.
    fn lower_scalar_union_expansion(
        &mut self,
        union: HirExpr,
        union_type: &HirType,
        other: HirExpr,
        other_type: &HirType,
        union_left: bool,
        loose: bool,
    ) -> Result<HirExpr, String> {
        let members = Self::scalar_union_members(union_type)
            .ok_or("scalar union expansion needs a scalar union operand")?;
        let union_ty = HirType::Union(members.clone());
        let union_value = self.coerce_to_declared(&union_ty, union)?;
        let union_name = format!("__thaw_scalar_union_{}", self.next_binding);
        self.next_binding += 1;
        let other_name = format!("__thaw_scalar_union_other_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(union_name.clone(), union_ty.clone());
        self.scope.insert(other_name.clone(), other_type.clone());
        let union_var = HirExpr::Var(union_name.clone());
        let other_var = HirExpr::Var(other_name.clone());
        let mut result = HirExpr::Lit(HirLit::Bool(false));
        for index in 0..members.len() {
            let member_value =
                HirExpr::UnionValue(Box::new(union_var.clone()), index, members.clone());
            let compare = match (union_left, loose) {
                (true, false) => self.lower_strict_equality(member_value, other_var.clone())?,
                (false, false) => self.lower_strict_equality(other_var.clone(), member_value)?,
                (true, true) => self.lower_loose_equality(member_value, other_var.clone())?,
                (false, true) => self.lower_loose_equality(other_var.clone(), member_value)?,
            };
            let is_member = HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::UnionTag(Box::new(union_var.clone()), members.clone())),
                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
            );
            let hit = self.lower_logical_expr(is_member, compare, true)?;
            result = self.lower_logical_expr(result, hit, false)?;
        }
        let union_binding = (union_name, union_ty, union_value);
        let other_binding = (other_name, other_type.clone(), other);
        let bindings = if union_left {
            [union_binding, other_binding]
        } else {
            [other_binding, union_binding]
        };
        self.wrap_call_argument_bindings(result, &bindings)
    }

    /// Routes a scalar-union operand pair to `lower_scalar_union_expansion`; None when neither
    /// side is a scalar union paired with a scalar or another scalar union.
    fn lower_scalar_union_pair(
        &mut self,
        lhs: HirExpr,
        lhs_type: &HirType,
        rhs: HirExpr,
        rhs_type: &HirType,
        loose: bool,
    ) -> Result<Option<HirExpr>, String> {
        let is_scalar =
            |ty: &HirType| matches!(ty, HirType::Str | HirType::StrLiteral(_) | HirType::F64 | HirType::Bool);
        let lhs_union = Self::scalar_union_members(lhs_type).is_some();
        let rhs_union = Self::scalar_union_members(rhs_type).is_some();
        if lhs_union && (rhs_union || is_scalar(rhs_type)) {
            return self
                .lower_scalar_union_expansion(lhs, lhs_type, rhs, rhs_type, true, loose)
                .map(Some);
        }
        if rhs_union && is_scalar(lhs_type) {
            return self
                .lower_scalar_union_expansion(rhs, rhs_type, lhs, lhs_type, false, loose)
                .map(Some);
        }
        Ok(None)
    }

    fn absence_is_none(&self, kind: AbsenceKind, value: HirExpr, payload: HirType) -> HirExpr {
        match kind {
            AbsenceKind::Optional => HirExpr::OptionalIsNone(Box::new(value), payload),
            AbsenceKind::Nullable => HirExpr::NullableIsNone(Box::new(value), payload),
            AbsenceKind::Nullish => HirExpr::NullishIsNone(Box::new(value), payload),
        }
    }

    fn absence_value(&self, kind: AbsenceKind, value: HirExpr, payload: HirType) -> HirExpr {
        match kind {
            AbsenceKind::Optional => HirExpr::OptionalValue(Box::new(value), payload),
            AbsenceKind::Nullable => HirExpr::NullableValue(Box::new(value), payload),
            AbsenceKind::Nullish => HirExpr::NullishValue(Box::new(value), payload),
        }
    }

    fn lower_absence_payload_equality(
        &mut self,
        lhs: HirExpr,
        rhs: HirExpr,
    ) -> Result<HirExpr, String> {
        Ok(
            match self.lower_optional_undefined_equality(lhs.clone(), rhs.clone())? {
                Some(expr) => expr,
                None => HirExpr::BinOp(BinOp::EqEqEq, Box::new(lhs), Box::new(rhs)),
            },
        )
    }

    /// Asks the live JS engine engine a yes/no question about a `JsValue`
    /// by calling one of the small bootstrap-registered globals
    /// (`__thaw_typeof_dynamic_value`'s siblings), the same way `typeof`
    /// on a `JsValue` already does. Shared by `dynamic_value_is_undefined`/
    /// `dynamic_value_is_null`/`dynamic_value_is_nullish` below -- see
    /// their call sites (`lower_optional_undefined_equality`/
    /// `lower_loose_equality`) for why each is needed.
    fn dynamic_value_check(&mut self, global: &str, value: HirExpr) -> HirExpr {
        let callable = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(global.into()))],
        );
        HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueWithValue".into())),
            vec![callable, value],
        )))
    }

    /// `value instanceof <arbitrary named global>` for a live `JsValue`
    /// receiver against a class name this compiler has no dedicated
    /// native representation or hardcoded dynamic-value global for
    /// (`ArrayBuffer`, `DataView`, `Headers`, `ReadableStream`, ... --
    /// anything not in `native_builtin_instanceof_dynamic_global`'s own
    /// fixed table). Generalizes that whole mechanism: rather than
    /// adding one more hardcoded `value => value instanceof X` global
    /// per class name, this passes the name itself across the boundary
    /// and looks it up as `globalThis[name]` on the JS side
    /// (`__thaw_instanceof_dynamic_value_by_name`, `platform_globals/
    /// runtime.js`) -- safe for any string (a non-existent or non-
    /// callable name just answers `false`, not a thrown error), so it
    /// covers every real JS/Node global uniformly with no further table
    /// maintenance. Uses `callDynamicValueMixed` (like `dynamic_value_
    /// instanceof` above) rather than `dynamic_value_check`'s simpler
    /// one-handle call, since this needs *two* arguments of different
    /// kinds: `class_name` (positional JSON) and `value` (a live
    /// handle) -- `invoke_mixed` appends
    /// JSON-parsed positional arguments before handle arguments, so the
    /// JS side's own parameter order is `(name, value)`.
    fn dynamic_value_check_by_name(
        &mut self,
        class_name: &str,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
        // A module class reached through its namespace (`net.Socket`) is the typed wrapper whose name encodes
        // `module::Class`: the realm matches the class by its simple name.
        let decoded = module_class_simple_name(class_name);
        let class_name = decoded.as_deref().unwrap_or(class_name);
        let callable = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(
                crate::compiler_helpers::INSTANCEOF_DYNAMIC_VALUE_BY_NAME.into(),
            ))],
        );
        let json_args = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(vec![HirExpr::Lit(HirLit::Str(class_name.to_string()))]),
            HirType::Array(Box::new(HirType::Str)),
        )?;
        Ok(HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixed".into())),
            vec![callable, json_args, HirExpr::ArrayLit(vec![value])],
        ))))
    }

    /// `value instanceof <imported class>` for an `any` (`Json`) left operand: the realm walks the value's
    /// constructor-name chain for `class_name` (the same helper as `dynamic_value_check_by_name`), the value
    /// travelling as a Json argument that decodes back to the live object (a plain Json value never matches).
    fn json_value_instanceof_by_name(&mut self, class_name: &str, value: HirExpr) -> Result<HirExpr, String> {
        // A module class reached through its namespace (`net.Socket`) is the typed wrapper whose name encodes
        // `module::Class`: the realm matches the class by its simple name.
        let decoded = module_class_simple_name(class_name);
        let class_name = decoded.as_deref().unwrap_or(class_name);
        let name = format!("__thaw_json_instanceof_left_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let json_arguments = self.coerce_to_declared(
            &HirType::Json,
            HirExpr::ArrayLit(vec![
                HirExpr::Lit(HirLit::Str(class_name.to_string())),
                HirExpr::Var(name.clone()),
            ]),
        )?;
        let result = HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixedExact".into())),
            vec![
                HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(
                        crate::compiler_helpers::INSTANCEOF_DYNAMIC_VALUE_BY_NAME.into(),
                    ))],
                ),
                json_arguments,
                HirExpr::ArrayLit(Vec::new()),
            ],
        )));
        self.wrap_call_argument_bindings(result, &[(name, HirType::Json, value)])
    }

    /// `value instanceof target` for two live `JsValue` handles -- a real
    /// runtime `instanceof` between a dynamic result and a class's own
    /// decorator "class token". Used when the left operand is a `JsValue`
    /// and the right names a decorated local class: the compile-time
    /// `class_type_has_identity` check has no native layout to compare
    /// (the value is an opaque live object), so this asks the live engine
    /// instead, exactly as `dynamic_value_check`'s one-argument calls do.
    /// `callDynamicValueMixed` is the existing two-handle invocation
    /// (`json_args` carries no positional JSON here, so an empty array);
    /// its JSON result is a real boolean.
    fn dynamic_value_instanceof(
        &mut self,
        value: HirExpr,
        target: HirExpr,
    ) -> Result<HirExpr, String> {
        let callable = HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(
                crate::compiler_helpers::INSTANCEOF_DYNAMIC_VALUE.into(),
            ))],
        );
        let empty_arguments = self.wrap_native_value_as_json(
            HirExpr::ArrayLit(Vec::new()),
            HirType::Array(Box::new(HirType::Json)),
        )?;
        Ok(HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixed".into())),
            vec![
                callable,
                empty_arguments,
                HirExpr::ArrayLit(vec![value, target]),
            ],
        ))))
    }

    /// `value instanceof class` for a live `JsValue` handle: the realm answers, through the class token
    /// when it has one.
    fn lower_live_handle_instanceof(
        &mut self,
        value: HirExpr,
        class: &str,
    ) -> Result<HirExpr, String> {
        let name = format!("__thaw_live_instanceof_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::JsValue);
        let fallback = match self.decorator_class_token(class) {
            Some(token) => {
                self.dynamic_value_instanceof(HirExpr::Var(name.clone()), HirExpr::Var(token))?
            }
            // A class exported by a thaw-js package (`net.Socket`): the generated wrapper's name encodes
            // `module::Export`; compare against that live export, not a global of that name.
            None if class.starts_with("__thaw_typed_wrapper_tjs_")
                || class.starts_with("__thaw_typed_tjs_")
                || crate::lower::imported_class_key(class).is_some() =>
            {
                let hex: String = class
                    .trim_start_matches("__thaw_typed_wrapper_tjs_")
                    .trim_start_matches("__thaw_typed_tjs_")
                    .chars()
                    .take_while(char::is_ascii_hexdigit)
                    .collect();
                let bytes: Vec<u8> = (0..hex.len() / 2)
                    .filter_map(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok())
                    .collect();
                let export = String::from_utf8_lossy(&bytes).into_owned();
                // A constructor wrapper is a factory, not the class: compare against the live class itself.
                let export = crate::lower::imported_class_key(class).unwrap_or(export);
                let target = HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(export))],
                );
                self.dynamic_value_instanceof(HirExpr::Var(name.clone()), target)?
            }
            // A module class value held in a live handle (`http.Server`): the realm's own `instanceof` against it.
            None if class.starts_with("__thaw_value_")
                && self.scope.get(&self.resolve_binding(class)) == Some(&HirType::JsValue) =>
            {
                self.dynamic_value_instanceof(HirExpr::Var(name.clone()), HirExpr::Var(class.to_string()))?
            }
            // An imported JS-realm class used as a value (`Readable`): compare against the live class value.
            None if crate::lower::js_class_value_key(class).is_some() => {
                let key = crate::lower::js_class_value_key(class).unwrap_or_default();
                let target = HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(key))],
                );
                // A global of that name (`Buffer`) answers first; the module's class value covers the rest.
                let by_name = self.dynamic_value_check_by_name(class, HirExpr::Var(name.clone()))?;
                let by_value = self.dynamic_value_instanceof(HirExpr::Var(name.clone()), target)?;
                HirExpr::Conditional(
                    Box::new(by_name),
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                    Box::new(by_value),
                    HirType::Bool,
                )
            }
            None => self.dynamic_value_check_by_name(class, HirExpr::Var(name.clone()))?,
        };
        // A thaw-js handle never aliases a native owner (no interned native views), so the realm
        // question is the whole answer.
        self.wrap_call_argument_bindings(fallback, &[(name, HirType::JsValue, value)])
    }

    /// `left instanceof right` where `right` is a class value held in a variable, array element or property.
    /// A native class instance never inherits from the JavaScript class value, so the realm's own `instanceof`
    /// answers false for it; the class value is one of the program's class tokens, so it is compared with each
    /// of them (`right === C`) and the matching class decides by the instance's allocation identity. Any other
    /// right operand (a JavaScript class, `Object`) keeps the realm's answer.
    fn lower_instanceof_class_value(
        &mut self,
        left: HirExpr,
        left_type: HirType,
        right: HirExpr,
        right_type: HirType,
    ) -> Result<HirExpr, String> {
        let mut candidates: Vec<String> = Vec::new();
        if class_name_from_type(&left_type).is_some()
            && matches!(right_type, HirType::Json | HirType::JsValue | HirType::Dynamic)
        {
            VALUE_REFERENCED_CLASSES.with(|classes| {
                candidates.extend(classes.borrow().iter().filter(|name| {
                    self.interfaces
                        .get(name.as_str())
                        .is_some_and(|ty| class_name_from_type(ty) == Some(name.as_str()))
                        && self.signatures.contains_key(&class_constructor_symbol(name))
                }).cloned());
            });
            candidates.sort();
        }
        if candidates.is_empty() {
            return self.lower_host_instanceof(left, left_type, right, right_type);
        }
        let id = self.next_binding;
        self.next_binding += 1;
        let (subject, constructor) = (format!("__thaw_class_value_left_{id}"), format!("__thaw_class_value_right_{id}"));
        self.scope.insert(subject.clone(), left_type.clone());
        self.scope.insert(constructor.clone(), right_type.clone());
        let mut result = self.lower_host_instanceof(
            HirExpr::Var(subject.clone()),
            left_type.clone(),
            HirExpr::Var(constructor.clone()),
            right_type.clone(),
        )?;
        for class in candidates.iter().rev() {
            let same = self.lower_expr(&capture_snippet_expr(&format!("{constructor} === {class}")))?;
            let is_instance = self.lower_expr(&capture_snippet_expr(&format!("{subject} instanceof {class}")))?;
            result = HirExpr::Conditional(Box::new(same), Box::new(is_instance), Box::new(result), HirType::Bool);
        }
        self.wrap_call_argument_bindings(result, &[(subject, left_type, left), (constructor, right_type, right)])
    }

    /// `left instanceof right` through the realm's own `instanceof` (custom
    /// `@@hasInstance` included) for operands that are not statically native.
    fn lower_host_instanceof(
        &mut self,
        left: HirExpr,
        left_type: HirType,
        right: HirExpr,
        right_type: HirType,
    ) -> Result<HirExpr, String> {
        // An AOT object with a JS base is, to the realm, its base instance (it crosses into JS as that).
        let (left, left_type) = if has_js_base(&left_type) {
            (
                HirExpr::Call(Box::new(HirExpr::Var(crate::compiler_helpers::AOT_BASE_HANDLE.into())), vec![left]),
                HirType::JsValue,
            )
        } else {
            (left, left_type)
        };
        // Each operand is read once, left then right, by the array literal. A live
        // `JsValue` operand is converted explicitly: the Json takes its own lease, so
        // the operand local stays borrowed (`release_locals` can free it at scope end).
        let operand = |expr: HirExpr, ty: &HirType| {
            if *ty == HirType::JsValue {
                HirExpr::JsValueAsJson(Box::new(expr))
            } else if *ty == crate::caught_exception_carrier_type() {
                // A caught exception (the carrier union) crosses as the same Json a `catch (e: any)` binds.
                HirExpr::Call(Box::new(crate::caught_exception_json_adapter()), vec![expr])
            } else {
                expr
            }
        };
        let json_arguments = self.coerce_to_declared(
            &HirType::Json,
            HirExpr::ArrayLit(vec![
                operand(left, &left_type),
                operand(right, &right_type),
            ]),
        )?;
        let result = HirExpr::JsonAsBool(Box::new(HirExpr::Call(
            Box::new(HirExpr::Var("callDynamicValueMixedExact".into())),
            vec![
                HirExpr::Call(
                    Box::new(HirExpr::Var("getDynamicValue".into())),
                    vec![HirExpr::Lit(HirLit::Str(
                        crate::compiler_helpers::JSON_HOST_INSTANCEOF.into(),
                    ))],
                ),
                json_arguments,
                HirExpr::ArrayLit(Vec::new()),
            ],
        )));
        Ok(result)
    }

    /// The live "class token" `JsValue` symbol a decorated class's bare
    /// reference resolves to (see `DECORATOR_CLASS_TOKENS` /
    /// `lower_class_decorator_tokens`), if this class has one. The token is
    /// keyed by the class layout's own identity marker (its first field).
    fn decorator_class_token(&self, class_name: &str) -> Option<Symbol> {
        let HirType::Object(fields) = self.interfaces.get(class_name)? else {
            return None;
        };
        let marker = fields.first()?.0.as_str();
        DECORATOR_CLASS_TOKENS.with(|tokens| tokens.borrow().get(marker).cloned())
    }

    /// `value === undefined`/`undefined === value` for a live `JsValue`.
    /// See the call site's comment (`lower_optional_undefined_equality`).
    fn dynamic_value_is_undefined(&mut self, value: HirExpr) -> HirExpr {
        self.dynamic_value_check("__thaw_is_undefined_dynamic_value", value)
    }

    /// `value === null`/`null === value` for a live `JsValue`. Sibling
    /// gap to `dynamic_value_is_undefined`, found while fixing the
    /// `Json`-side missing-key-vs-null distinction: `cb423ffb` added a
    /// `(JsValue, Undefined)` arm but no `(JsValue, Null)` one, so a
    /// live value that's genuinely `null` still fell through to the
    /// blanket "an operand's type is `Null` and nothing more specific
    /// matched -> `false`" catch-all.
    fn dynamic_value_is_null(&mut self, value: HirExpr) -> HirExpr {
        self.dynamic_value_check("__thaw_is_null_dynamic_value", value)
    }

    /// `value == undefined`/`value == null` (either order) for a live
    /// `JsValue` -- real JS's own loose-equality-against-`null`-or-
    /// `undefined` rule ("nullish", full stop, no other coercion
    /// applies). See `lower_loose_equality`'s call site.
    fn dynamic_value_is_nullish(&mut self, value: HirExpr) -> HirExpr {
        self.dynamic_value_check("__thaw_is_nullish_dynamic_value", value)
    }
}


/// `expr` (an `Optional(f64)` array-read tree of conditionals and immediately applied lambdas whose leaves are
/// `Some(x)` / `None`) rewritten to produce the number itself, `None` becoming NaN (what `undefined` converts to).
/// The simple class name (`Socket`) behind an identifier that stands for a module class read as a value: the typed
/// wrapper `__thaw_typed_wrapper_tjs_<hex of "pkg::Class">`, the dispatcher `__thaw_class_ctor_<hex>`, or the module
/// value alias `__thaw_value_<pkg>_<Class>`.
fn module_class_simple_name(ident: &str) -> Option<String> {
    let key = match ident.strip_prefix("__thaw_typed_wrapper_tjs_") {
        Some(hex) => {
            let bytes: Vec<u8> = (0..hex.len() / 2)
                .filter_map(|index| u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok())
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        None => crate::lower::imported_class_key(ident)?,
    };
    key.rsplit_once("::").map(|(_, simple)| simple.to_string())
}

fn unboxed_optional_number(expr: &HirExpr) -> Option<HirExpr> {
    let optional_f64 = |ty: &HirType| matches!(ty, HirType::Optional(payload) if payload.as_ref() == &HirType::F64);
    match expr {
        HirExpr::OptionalSome(value, ty) if ty == &HirType::F64 => Some(value.as_ref().clone()),
        HirExpr::OptionalNone(ty) if ty == &HirType::F64 => Some(HirExpr::Lit(HirLit::F64(f64::NAN))),
        HirExpr::Conditional(test, then, other, ty) if optional_f64(ty) => Some(HirExpr::Conditional(
            test.clone(),
            Box::new(unboxed_optional_number(then)?),
            Box::new(unboxed_optional_number(other)?),
            HirType::F64,
        )),
        HirExpr::Call(callee, args) => match callee.as_ref() {
            HirExpr::Lambda(captures, params, ret, body) if optional_f64(ret) => Some(HirExpr::Call(
                Box::new(HirExpr::Lambda(captures.clone(), params.clone(), HirType::F64, Box::new(unboxed_optional_number(body)?))),
                args.clone(),
            )),
            _ => None,
        },
        _ => None,
    }
}
