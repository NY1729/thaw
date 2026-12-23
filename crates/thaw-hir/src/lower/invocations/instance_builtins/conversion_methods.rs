impl<'a> FnLowerer<'a> {
    // The argument has already been bound by lower_native_spread_values. Keep
    // this check on that binding so a formatting method can decide whether
    // to use its omitted-argument branch before running ToNumber.
    fn number_format_is_undefined(&mut self, value: HirExpr, ty: &HirType) -> HirExpr {
        let boolean = |value| HirExpr::Lit(HirLit::Bool(value));
        match ty {
            HirType::Undefined => boolean(true),
            HirType::Json => HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                vec![value],
            ),
            HirType::JsValue => self.dynamic_value_is_undefined(value),
            HirType::Optional(payload) => {
                let absent = HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone());
                HirExpr::Conditional(
                    Box::new(absent),
                    Box::new(boolean(true)),
                    Box::new(self.number_format_is_undefined(
                        HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()),
                        payload,
                    )),
                    HirType::Bool,
                )
            }
            HirType::Nullable(payload) => {
                let absent = HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone());
                HirExpr::Conditional(
                    Box::new(absent),
                    Box::new(boolean(false)),
                    Box::new(self.number_format_is_undefined(
                        HirExpr::NullableValue(Box::new(value), payload.as_ref().clone()),
                        payload,
                    )),
                    HirType::Bool,
                )
            }
            HirType::Nullish(payload) => {
                let undefined = HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone());
                let null = HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone());
                HirExpr::Conditional(
                    Box::new(undefined),
                    Box::new(boolean(true)),
                    Box::new(HirExpr::Conditional(
                        Box::new(null),
                        Box::new(boolean(false)),
                        Box::new(self.number_format_is_undefined(
                            HirExpr::NullishValue(Box::new(value), payload.as_ref().clone()),
                            payload,
                        )),
                        HirType::Bool,
                    )),
                    HirType::Bool,
                )
            }
            HirType::Union(members) => {
                let mut result = boolean(false);
                for (index, member) in members.iter().enumerate().rev() {
                    result = HirExpr::Conditional(
                        Box::new(HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(value.clone()), members.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        )),
                        Box::new(self.number_format_is_undefined(
                            HirExpr::UnionValue(Box::new(value.clone()), index, members.clone()),
                            member,
                        )),
                        Box::new(result),
                        HirType::Bool,
                    );
                }
                result
            }
            _ => boolean(false),
        }
    }

    // Coerce only after the missing check. Projection is needed because the
    // existing primitive coercer does not accept an unprojected general union.
    fn number_format_to_number(&mut self, value: HirExpr, ty: &HirType) -> Result<HirExpr, String> {
        match ty {
            HirType::Union(members) => {
                let mut branches = Vec::with_capacity(members.len());
                for (index, member) in members.iter().enumerate() {
                    branches.push(self.number_format_to_number(
                        HirExpr::UnionValue(Box::new(value.clone()), index, members.clone()),
                        member,
                    )?);
                }
                let mut result = branches.pop().ok_or("numeric format argument union is empty")?;
                for index in (0..branches.len()).rev() {
                    result = HirExpr::Conditional(
                        Box::new(HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::UnionTag(Box::new(value.clone()), members.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                        )),
                        Box::new(branches[index].clone()),
                        Box::new(result),
                        HirType::F64,
                    );
                }
                Ok(result)
            }
            HirType::Undefined => Ok(HirExpr::Lit(HirLit::F64(f64::NAN))),
            HirType::Null => Ok(HirExpr::Lit(HirLit::F64(0.0))),
            HirType::Optional(payload) => Ok(HirExpr::Conditional(
                Box::new(HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone())),
                Box::new(HirExpr::Lit(HirLit::F64(f64::NAN))),
                Box::new(self.number_format_to_number(
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()), payload,
                )?),
                HirType::F64,
            )),
            HirType::Nullable(payload) => Ok(HirExpr::Conditional(
                Box::new(HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone())),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                Box::new(self.number_format_to_number(
                    HirExpr::NullableValue(Box::new(value), payload.as_ref().clone()), payload,
                )?),
                HirType::F64,
            )),
            HirType::Nullish(payload) => Ok(HirExpr::Conditional(
                Box::new(HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone())),
                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                Box::new(HirExpr::Conditional(
                    Box::new(HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone())),
                    Box::new(HirExpr::Lit(HirLit::F64(f64::NAN))),
                    Box::new(self.number_format_to_number(
                        HirExpr::NullishValue(Box::new(value), payload.as_ref().clone()), payload,
                    )?),
                    HirType::F64,
                )),
                HirType::F64,
            )),
            _ => self.coerce_primitive_to_number(value),
        }
    }

    fn number_format_end_or_infinity(&mut self, value: Option<&HirExpr>) -> Result<HirExpr, String> {
        let Some(value) = value else {
            return Ok(HirExpr::Lit(HirLit::F64(f64::INFINITY)));
        };
        let ty = self.infer_expr_type(value)?;
        let is_undefined = self.number_format_is_undefined(value.clone(), &ty);
        let number = self.number_format_to_number(value.clone(), &ty)?;
        Ok(HirExpr::Conditional(
            Box::new(is_undefined),
            Box::new(HirExpr::Lit(HirLit::F64(f64::INFINITY))),
            Box::new(number),
            HirType::F64,
        ))
    }

    fn lower_native_conversion_method(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
                if property.sym == *"toJSON" {
                    if !call.args.is_empty() {
                        return Err("native `.toJSON()` expects no arguments".into());
                    }
                    if self.receiver_is_bytes(&member.obj) {
                        // Lowered as the literal `{ type: "Buffer", data: Array.from(recv) }`
                        // that Node returns; the receiver appears once, so it is evaluated once.
                        let span = swc_common::DUMMY_SP;
                        let ident = |name: &str| {
                            swc_ecma_ast::Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.into(), span))
                        };
                        let array_from = swc_ecma_ast::Expr::Call(swc_ecma_ast::CallExpr {
                            span,
                            ctxt: Default::default(),
                            callee: swc_ecma_ast::Callee::Expr(Box::new(swc_ecma_ast::Expr::Member(
                                swc_ecma_ast::MemberExpr {
                                    span,
                                    obj: Box::new(ident("Array")),
                                    prop: swc_ecma_ast::MemberProp::Ident(
                                        swc_ecma_ast::IdentName::new("from".into(), span),
                                    ),
                                },
                            ))),
                            args: vec![swc_ecma_ast::ExprOrSpread {
                                spread: None,
                                expr: member.obj.clone(),
                            }],
                            type_args: None,
                        });
                        let key = |name: &str| {
                            swc_ecma_ast::PropName::Ident(swc_ecma_ast::IdentName::new(name.into(), span))
                        };
                        let props = vec![
                            swc_ecma_ast::PropOrSpread::Prop(Box::new(swc_ecma_ast::Prop::KeyValue(
                                swc_ecma_ast::KeyValueProp {
                                    key: key("type"),
                                    value: Box::new(swc_ecma_ast::Expr::Lit(swc_ecma_ast::Lit::Str(
                                        swc_ecma_ast::Str { span, value: "Buffer".into(), raw: None },
                                    ))),
                                },
                            ))),
                            swc_ecma_ast::PropOrSpread::Prop(Box::new(swc_ecma_ast::Prop::KeyValue(
                                swc_ecma_ast::KeyValueProp { key: key("data"), value: Box::new(array_from) },
                            ))),
                        ];
                        let literal = swc_ecma_ast::Expr::Object(swc_ecma_ast::ObjectLit { span, props });
                        return self.lower_expr_with_expected_type(&literal, Some(&HirType::Json));
                    }
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    let date_type = date_object_type();
                    self.expect_type(&date_type, &receiver, "Date.toJSON receiver")?;
                    let receiver_name = format!("__thaw_date_json_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    let raw_name = format!("__thaw_date_json_raw_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), date_type.clone());
                    self.scope.insert(raw_name.clone(), HirType::Str);
                    let var = |name: &str| HirExpr::Var(name.into());
                    let timestamp = HirExpr::PropAccess(
                        Box::new(var(&receiver_name)),
                        date_type.clone(),
                        "timestamp".to_string(),
                    );
                    let body = HirExpr::Block(vec![
                        HirStmt::Let(
                            raw_name.clone(),
                            HirType::Str,
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_date_to_iso_string".into())),
                                vec![timestamp],
                            ),
                        ),
                        HirStmt::If(
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_string_is_null".into())),
                                vec![var(&raw_name)],
                            ),
                            vec![HirStmt::Return(Some(HirExpr::NullableNone(HirType::Str)))],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(HirExpr::NullableSome(
                            Box::new(var(&raw_name)),
                            HirType::Str,
                        ))),
                    ]);
                    let result_type = HirType::Nullable(Box::new(HirType::Str));
                    let mut referenced = BTreeSet::new();
                    collect_referenced_bindings(&body, &mut referenced);
                    let captures = referenced
                        .into_iter()
                        .filter_map(|captured| {
                            self.scope
                                .get(&captured)
                                .cloned()
                                .map(|ty| HirParam { name: captured, ty })
                        })
                        .collect();
                    let result = HirExpr::Call(
                        Box::new(HirExpr::Lambda(
                            captures,
                            Vec::new(),
                            result_type,
                            Box::new(body),
                        )),
                        Vec::new(),
                    );
                    let bindings = vec![(receiver_name, date_type, receiver)];
                    return self.wrap_call_argument_bindings(result, &bindings);
                }
                if matches!(
                    property.sym.as_ref(),
                    "toDateString" | "toTimeString" | "toUTCString"
                ) {
                    if !call.args.is_empty() {
                        return Err(format!("native `.{}()` expects no arguments", property.sym));
                    }
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    let date_type = date_object_type();
                    self.expect_type(
                        &date_type,
                        &receiver,
                        &format!("Date.{} receiver", property.sym),
                    )?;
                    let intrinsic = match property.sym.as_ref() {
                        "toDateString" => "__thaw_date_to_date_string",
                        "toTimeString" => "__thaw_date_to_time_string",
                        "toUTCString" => "__thaw_date_to_utc_string",
                        _ => unreachable!(),
                    };
                    let timestamp = HirExpr::PropAccess(
                        Box::new(receiver),
                        date_type,
                        "timestamp".to_string(),
                    );
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var(intrinsic.to_string())),
                        vec![timestamp],
                    ));
                }
                if property.sym == *"equals" {
                    // `a.equals(b)` -- byte-for-byte equality, Buffer only
                    // (a plain array uses `===` / a loop). Both sides are
                    // read as raw byte arrays in the runtime.
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    if !self.infer_expr_type_inner(&receiver)?.is_bytes() {
                        return Err(
                            "`.equals()` is only supported on a Buffer / Uint8Array".into(),
                        );
                    }
                    let [argument] = call.args.as_slice() else {
                        return Err("`Buffer.prototype.equals` expects exactly one argument".into());
                    };
                    let other = self.lower_expr(&argument.expr)?;
                    // A live typed array / ArrayBuffer is read once as a byte view over the engine's store (no copy).
                    let other = self.live_bytes_argument(other, "otherBuffer")?;
                    if let Some(thrown) = self.bytes_invalid_arg_type("otherBuffer", "an instance of Buffer or Uint8Array", &other)? {
                        // (a `boolean`-typed throw: the unreachable fallback is `false`)
                        let HirExpr::ThrowValue(message, _) = thrown else { unreachable!("bytes_error_throw builds a ThrowValue") };
                        return Ok(HirExpr::ThrowValue(message, Box::new(HirExpr::Lit(HirLit::Bool(false)))));
                    }
                    self.expect_type(
                        &HirType::Array(Box::new(HirType::F64)),
                        &other,
                        "`.equals()` argument",
                    )?;
                    let other = self.as_bytes_value(other)?;
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_bytes_equals".to_string())),
                        vec![receiver, other],
                    ));
                }
                if matches!(
                    property.sym.as_ref(),
                    "toLocaleString" | "toLocaleDateString" | "toLocaleTimeString" | "__thawNumberParts"
                ) {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    let receiver_type = self.infer_expr_type(&receiver)?;
                    if receiver_type == date_object_type() {
                        let timestamp = HirExpr::PropAccess(
                            Box::new(receiver),
                            receiver_type,
                            "timestamp".to_string(),
                        );
                        let kind = match property.sym.as_ref() {
                            "toLocaleDateString" => 1.0,
                            "toLocaleTimeString" => 2.0,
                            _ => 0.0,
                        };
                        let label = format!(".{}()", property.sym);
                        let (locales, options) =
                            self.lower_intl_arguments(&call.args, INTL_DATE_OPTIONS, &label)?;
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_intl_date".to_string())),
                            vec![timestamp, locales, options, HirExpr::Lit(HirLit::F64(kind))],
                        ));
                    }
                    // A dynamic (`any`/Json) receiver: a number or a Date (recognised by its Json shape) formats through
                    // the same native path as a statically typed one, anything else keeps its plain string form.
                    if receiver_type == HirType::Json && property.sym != *"__thawNumberParts" {
                        use swc_common::DUMMY_SP;
                        use swc_ecma_ast::*;
                        let name = format!("__thaw_locale_dynamic_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), receiver_type.clone());
                        let label = format!(".{}()", property.sym);
                        let plain = self.coerce_primitive_to_string(HirExpr::Var(name.clone()))?;
                        let mut result = plain;
                        // Date: the `{"timestamp": N}` shape a Date takes in a Json value
                        let date_arguments = self.lower_intl_arguments(&call.args, INTL_DATE_OPTIONS, &label);
                        let number_arguments = if property.sym == *"toLocaleString" {
                            Some(self.lower_intl_arguments(&call.args, INTL_NUMBER_OPTIONS, &label))
                        } else {
                            None
                        };
                        // options neither formatter takes: the engine formats them (the whole program reroutes), never
                        // a silently plain string
                        if let (Err(reason), Some(Err(_))) = (&date_arguments, &number_arguments) {
                            if self.intl_invalid_literal_unit(&call.args).is_none() {
                                return Err(reason.clone());
                            }
                        }
                        // a Date's own options (`timeZone`, `dateStyle`, ..) are ignored by a number receiver, which
                        // then formats with the locale alone
                        let number_arguments = match number_arguments {
                            Some(Err(_)) if date_arguments.is_ok() && call.args.len() > 1 => {
                                Some(self.lower_intl_arguments(&call.args[..1], INTL_NUMBER_OPTIONS, &label))
                            }
                            other => other,
                        };
                        let throw_unsupported = |reason: &str| {
                            HirExpr::ThrowValue(
                                Box::new(HirExpr::Lit(HirLit::Str(format!("\u{1}TypeError\u{1}unsupported on thaw-js: {reason}")))),
                                Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                            )
                        };
                        if let Err(reason) = &date_arguments {
                            if property.sym == *"toLocaleString" {
                                let is_date = HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_json_is_date_shape".to_string())),
                                    vec![HirExpr::Var(name.clone())],
                                );
                                result = HirExpr::Conditional(
                                    Box::new(is_date),
                                    Box::new(throw_unsupported(reason)),
                                    Box::new(result),
                                    HirType::Str,
                                );
                            }
                        }
                        if let Ok((locales, options)) = date_arguments {
                            let kind = match property.sym.as_ref() {
                                "toLocaleDateString" => 1.0,
                                "toLocaleTimeString" => 2.0,
                                _ => 0.0,
                            };
                            let timestamp = self.lower_expr(&Expr::Member(MemberExpr {
                                span: DUMMY_SP,
                                obj: Box::new(Expr::Ident(Ident::new_no_ctxt(name.clone().into(), DUMMY_SP))),
                                prop: MemberProp::Ident(IdentName::new("timestamp".into(), DUMMY_SP)),
                            }))?;
                            let timestamp = self.coerce_primitive_to_number(timestamp)?;
                            let formatted = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_intl_date".to_string())),
                                vec![timestamp, locales, options, HirExpr::Lit(HirLit::F64(kind))],
                            );
                            let is_date = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_json_is_date_shape".to_string())),
                                vec![HirExpr::Var(name.clone())],
                            );
                            result = HirExpr::Conditional(Box::new(is_date), Box::new(formatted), Box::new(result), HirType::Str);
                        } else if property.sym != *"toLocaleString" {
                            return Err(format!("native `.{}()` is only supported on a Date", property.sym));
                        }
                        if property.sym == *"toLocaleString" {
                            let is_number = self.lower_expr(&Expr::Bin(BinExpr {
                                span: DUMMY_SP,
                                op: BinaryOp::EqEqEq,
                                left: Box::new(Expr::Unary(UnaryExpr {
                                    span: DUMMY_SP,
                                    op: UnaryOp::TypeOf,
                                    arg: Box::new(Expr::Ident(Ident::new_no_ctxt(name.clone().into(), DUMMY_SP))),
                                })),
                                right: Box::new(Expr::Lit(Lit::Str(Str { span: DUMMY_SP, value: "number".into(), raw: None }))),
                            }))?;
                            // options the number formatter does not take keep what the Date branch (or the plain
                            // string form) does
                            let number_error = match &number_arguments {
                                Some(Err(reason)) => Some(reason.clone()),
                                _ => None,
                            };
                            if let Some(Ok((locales, options))) = number_arguments {
                                let number = self.coerce_primitive_to_number(HirExpr::Var(name.clone()))?;
                                let formatted = HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_intl_number".to_string())),
                                    vec![number, locales, options],
                                );
                                result = HirExpr::Conditional(Box::new(is_number), Box::new(formatted), Box::new(result), HirType::Str);
                            } else if let Some(unit) = self.intl_invalid_literal_unit(&call.args) {
                                // a number receiver throws Node's RangeError for a unit that is not sanctioned
                                let thrown = HirExpr::ThrowValue(
                                    Box::new(HirExpr::Lit(HirLit::Str(format!(
                                        "\u{1}RangeError\u{1}Invalid unit argument for Number.prototype.toLocaleString() '{unit}'"
                                    )))),
                                    Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                                );
                                result = HirExpr::Conditional(Box::new(is_number), Box::new(thrown), Box::new(result), HirType::Str);
                            } else if let Some(reason) = number_error {
                                result = HirExpr::Conditional(
                                    Box::new(is_number),
                                    Box::new(throw_unsupported(&reason)),
                                    Box::new(result),
                                    HirType::Str,
                                );
                            }
                        }
                        return self.wrap_call_argument_bindings(result, &[(name, receiver_type.clone(), receiver)]);
                    }
                    if property.sym != *"toLocaleString" && property.sym != *"__thawNumberParts" {
                        return Err(format!(
                            "native `.{}()` is only supported on a Date",
                            property.sym
                        ));
                    }
                    if receiver_type == HirType::BigInt && property.sym == *"toLocaleString" {
                        // the BigInt's own decimal digits, so nothing rounds beyond 2^53
                        let digits = self.coerce_primitive_to_string(receiver)?;
                        let (locales, options) =
                            self.lower_intl_arguments(&call.args, INTL_NUMBER_OPTIONS, ".toLocaleString()")?;
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_intl_number_text".to_string())),
                            vec![digits, locales, options],
                        ));
                    }
                    if receiver_type == HirType::BigInt {
                        return Err("native `.__thawNumberParts()` does not take a BigInt".to_string());
                    }
                    if receiver_type == HirType::F64 {
                        if let (true, Some(unit)) = (property.sym == *"toLocaleString", self.intl_invalid_literal_unit(&call.args)) {
                            // Node's RangeError for a unit that is not sanctioned, thrown where the call runs
                            return Ok(HirExpr::ThrowValue(
                                Box::new(HirExpr::Lit(HirLit::Str(format!(
                                    "\u{1}RangeError\u{1}Invalid unit argument for Number.prototype.toLocaleString() '{unit}'"
                                )))),
                                Box::new(HirExpr::Lit(HirLit::Str(String::new()))),
                            ));
                        }
                        let (locales, options) =
                            self.lower_intl_arguments(&call.args, INTL_NUMBER_OPTIONS, ".toLocaleString()")?;
                        // `__thawNumberParts` is the synthetic method behind a native Intl.NumberFormat's formatToParts.
                        let native = if property.sym == *"__thawNumberParts" { "__thaw_intl_number_parts" } else { "__thaw_intl_number" };
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var(native.to_string())),
                            vec![receiver, locales, options],
                        ));
                    }
                    // A number or Date array formats each element with the same
                    // arguments, then joins with ",": `arr.map(x => x.toLocaleString(..)).join(",")`.
                    // `infer_expr_type` normalizes `Bytes` to `Array(F64)`, so a
                    // Buffer must be excluded here (it falls through to the utf8 decode).
                    let is_bytes = self.infer_expr_type_inner(&receiver)?.is_bytes();
                    if let HirType::Array(element) = &receiver_type {
                        if !is_bytes && (matches!(element.as_ref(), HirType::F64) || **element == date_object_type()) {
                            use swc_common::DUMMY_SP;
                            use swc_ecma_ast::*;
                            let name = format!("__thaw_locale_array_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(name.clone(), receiver_type.clone());
                            let item = "__thaw_locale_item";
                            let member = |obj: Expr, prop: &str| {
                                Expr::Member(MemberExpr {
                                    span: DUMMY_SP,
                                    obj: Box::new(obj),
                                    prop: MemberProp::Ident(IdentName::new(prop.into(), DUMMY_SP)),
                                })
                            };
                            let argument = |expr: Expr| ExprOrSpread {
                                spread: None,
                                expr: Box::new(expr),
                            };
                            let format_item = Expr::Call(CallExpr {
                                span: DUMMY_SP,
                                ctxt: Default::default(),
                                callee: Callee::Expr(Box::new(member(
                                    Expr::Ident(Ident::new_no_ctxt(item.into(), DUMMY_SP)),
                                    "toLocaleString",
                                ))),
                                args: call.args.clone(),
                                type_args: None,
                            });
                            let format_arrow = Expr::Arrow(ArrowExpr {
                                span: DUMMY_SP,
                                ctxt: Default::default(),
                                params: vec![Pat::Ident(BindingIdent {
                                    id: Ident::new_no_ctxt(item.into(), DUMMY_SP),
                                    type_ann: None,
                                })],
                                body: Box::new(ArrowFunctionBody::Expr(Box::new(format_item))),
                                is_async: false,
                                is_generator: false,
                                type_params: None,
                                return_type: None,
                            });
                            let mapped = Expr::Call(CallExpr {
                                span: DUMMY_SP,
                                ctxt: Default::default(),
                                callee: Callee::Expr(Box::new(member(
                                    Expr::Ident(Ident::new_no_ctxt(name.clone().into(), DUMMY_SP)),
                                    "map",
                                ))),
                                args: vec![argument(format_arrow)],
                                type_args: None,
                            });
                            let joined = Expr::Call(CallExpr {
                                span: DUMMY_SP,
                                ctxt: Default::default(),
                                callee: Callee::Expr(Box::new(member(mapped, "join"))),
                                args: vec![argument(Expr::Lit(Lit::Str(Str {
                                    span: DUMMY_SP,
                                    value: ",".into(),
                                    raw: None,
                                })))],
                                type_args: None,
                            });
                            let lowered = self.lower_expr(&joined)?;
                            return self.wrap_call_argument_bindings(
                                lowered,
                                &[(name, receiver_type.clone(), receiver)],
                            );
                        }
                    }
                    // String/Number/Boolean/Array: approximate locale
                    // formatting with the locale-independent string form (no
                    // thousands separators or locale digits).
                    return self.coerce_primitive_to_string(receiver);
                }
                if property.sym == *"toString" {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    // A byte buffer decodes (`buf.toString("hex")`, default
                    // `utf8`) instead of comma-joining like a plain number
                    // array. `infer_expr_type` normalizes `Bytes` away, so
                    // ask for the un-normalized receiver type.
                    if self.infer_expr_type_inner(&receiver)?.is_bytes() {
                        // `buf.toString(encoding, start, end)`: decode only the
                        // `[start, end)` byte range (copied out first).
                        if call.args.len() >= 2 && call.args.iter().all(|argument| argument.spread.is_none()) {
                            let (arguments, mut bindings) =
                                self.lower_native_spread_values(&call.args, "Buffer.toString")?;
                            let receiver = self.bind_native_bytes_receiver(receiver, &mut bindings);
                            // A negative offset clamps to 0 (it does not count from the end like `subarray`).
                            let clamp = |value: HirExpr| {
                                HirExpr::Conditional(
                                    Box::new(HirExpr::BinOp(
                                        BinOp::Lt,
                                        Box::new(value.clone()),
                                        Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                    )),
                                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                    Box::new(value),
                                    HirType::F64,
                                )
                            };
                            let start = clamp(self.coerce_primitive_to_number(arguments[1].clone())?);
                            let end = clamp(self.number_format_end_or_infinity(arguments.get(2))?);
                            let range = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_bytes_subarray".to_string())),
                                vec![receiver, start, end],
                            );
                            let result = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_bytes_to_string".to_string())),
                                vec![range, self.checked_buffer_encoding_argument(arguments[0].clone(), true)?],
                            );
                            return self.wrap_call_argument_bindings(result, &bindings);
                        }
                        let encoding = match call.args.first() {
                            Some(argument) => {
                                // `toString("bogus" as any)`: the literal is checked whatever its cast type.
                                let mut literal = argument.expr.as_ref();
                                while let Expr::TsAs(inner) = literal {
                                    literal = inner.expr.as_ref();
                                }
                                let encoding = match literal {
                                    Expr::Lit(swc_ecma_ast::Lit::Str(text)) => {
                                        HirExpr::Lit(HirLit::Str(text.value.to_string_lossy().into_owned()))
                                    }
                                    _ => self.lower_expr(&argument.expr)?,
                                };
                                self.checked_buffer_encoding_argument(encoding, true)?
                            }
                            None => HirExpr::Lit(HirLit::Str("utf8".to_string())),
                        };
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_bytes_to_string".to_string())),
                            vec![receiver, encoding],
                        ));
                    }
                    let receiver_type = self.infer_expr_type(&receiver)?;
                    // `RegExp.prototype.toString()` is `"/" + source + "/" +
                    // flags`, not the generic `[object Object]` an object
                    // receiver otherwise coerces to.
                    if receiver_type == regex_object_type() {
                        if !call.args.is_empty() {
                            return Err("native `.toString()` expects no arguments".into());
                        }
                        return self.regex_to_string_expr(receiver);
                    }
                    // `Symbol.prototype.toString()` is `Symbol(description)`.
                    // `coerce_primitive_to_string`'s `Symbol` arm is
                    // deliberately identity (a symbol used as an object key
                    // needs its raw representation), so a *method call* needs
                    // the dedicated rendering instead.
                    if receiver_type == HirType::Symbol {
                        if !call.args.is_empty() {
                            return Err("native `.toString()` expects no arguments".into());
                        }
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_symbol_to_string".to_string())),
                            vec![receiver],
                        ));
                    }
                    if receiver_type == HirType::Array(Box::new(HirType::F64))
                        && call.args.len() == 1
                    {
                        let encoding = self.lower_expr(&call.args[0].expr)?;
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_bytes_to_string".to_string())),
                            vec![receiver, encoding],
                        ));
                    }
                    if receiver_type == HirType::F64 && !call.args.is_empty() {
                        let (arguments, spread_bindings) =
                            self.lower_native_spread_values(&call.args, "Number.toString")?;
                        if arguments.is_empty() {
                            let receiver_name =
                                format!("__thaw_to_string_receiver_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(receiver_name.clone(), HirType::F64);
                            let mut bindings = vec![(receiver_name.clone(), HirType::F64, receiver)];
                            bindings.extend(spread_bindings);
                            let result = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                                vec![HirExpr::Var(receiver_name)],
                            );
                            return self.wrap_call_argument_bindings(result, &bindings);
                        }
                        let [radix] = arguments.as_slice() else {
                            return Err("native `.toString()` expects zero or one argument".into());
                        };
                        let radix_type = self.infer_expr_type(radix)?;
                        let missing = self.number_format_is_undefined(radix.clone(), &radix_type);
                        let radix = self.number_format_to_number(radix.clone(), &radix_type)?;
                        let receiver_name =
                            format!("__thaw_to_string_radix_receiver_{}", self.next_binding);
                        self.next_binding += 1;
                        let radix_name =
                            format!("__thaw_to_string_radix_value_{}", self.next_binding);
                        self.next_binding += 1;
                        let normalized_name =
                            format!("__thaw_to_string_radix_normalized_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(receiver_name.clone(), HirType::F64);
                        self.scope.insert(radix_name.clone(), HirType::F64);
                        self.scope.insert(normalized_name.clone(), HirType::F64);
                        let number = |value| HirExpr::Lit(HirLit::F64(value));
                        let var = |name: &str| HirExpr::Var(name.into());
                        let assign = |value| {
                            HirStmt::Expr(HirExpr::Assign(normalized_name.clone(), Box::new(value)))
                        };
                        let range_error = || {
                            HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                                "\u{1}RangeError\u{1}toString() radix argument must be between 2 and 36".into(),
                            )))
                        };
                        let body = HirExpr::Block(vec![
                            HirStmt::If(
                                missing,
                                vec![HirStmt::Return(Some(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                                    vec![var(&receiver_name)],
                                )))],
                                Vec::new(),
                            ),
                            HirStmt::Let(radix_name.clone(), HirType::F64, radix),
                            HirStmt::Let(normalized_name.clone(), HirType::F64, var(&radix_name)),
                            HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::EqEqEq,
                                    Box::new(var(&normalized_name)),
                                    Box::new(var(&normalized_name)),
                                ),
                                Vec::new(),
                                vec![assign(number(0.0))],
                            ),
                            assign(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_math_trunc".into())),
                                vec![var(&normalized_name)],
                            )),
                            HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::Lt,
                                    Box::new(var(&normalized_name)),
                                    Box::new(number(2.0)),
                                ),
                                vec![range_error()],
                                Vec::new(),
                            ),
                            HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::Gt,
                                    Box::new(var(&normalized_name)),
                                    Box::new(number(36.0)),
                                ),
                                vec![range_error()],
                                Vec::new(),
                            ),
                            HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::EqEqEq,
                                    Box::new(var(&normalized_name)),
                                    Box::new(number(10.0)),
                                ),
                                vec![HirStmt::Return(Some(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                                    vec![var(&receiver_name)],
                                )))],
                                Vec::new(),
                            ),
                            HirStmt::Return(Some(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_to_radix_string".into())),
                                vec![var(&receiver_name), var(&normalized_name)],
                            ))),
                        ]);
                        let mut referenced = BTreeSet::new();
                        collect_referenced_bindings(&body, &mut referenced);
                        let captures = referenced
                            .into_iter()
                            .filter_map(|captured| {
                                self.scope
                                    .get(&captured)
                                    .cloned()
                                    .map(|ty| HirParam { name: captured, ty })
                            })
                            .collect();
                        let result = HirExpr::Call(
                            Box::new(HirExpr::Lambda(
                                captures,
                                Vec::new(),
                                HirType::Str,
                                Box::new(body),
                            )),
                            Vec::new(),
                        );
                        let mut bindings = vec![(receiver_name, HirType::F64, receiver)];
                        bindings.extend(spread_bindings);
                        return self.wrap_call_argument_bindings(result, &bindings);
                    }
                    if receiver_type == HirType::BigInt && !call.args.is_empty() {
                        let (arguments, spread_bindings) =
                            self.lower_native_spread_values(&call.args, "BigInt.toString")?;
                        let [radix] = arguments.as_slice() else {
                            return Err("native `.toString()` expects zero or one argument".into());
                        };
                        // Explicit undefined selects radix 10. Preserve the raw argument
                        // binding (including its side effects) before numeric coercion.
                        let radix_type = self.infer_expr_type(radix)?;
                        let missing = match &radix_type {
                            HirType::Undefined => Some(HirExpr::Lit(HirLit::Bool(true))),
                            HirType::Json => Some(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                                vec![radix.clone()],
                            )),
                            HirType::JsValue => Some(self.dynamic_value_is_undefined(radix.clone())),
                            HirType::Optional(payload) => Some(HirExpr::OptionalIsNone(
                                Box::new(radix.clone()), payload.as_ref().clone(),
                            )),
                            HirType::Nullish(payload) => Some(HirExpr::NullishIsUndefined(
                                Box::new(radix.clone()), payload.as_ref().clone(),
                            )),
                            _ => None,
                        };
                        let radix = if let HirType::Union(members) = &radix_type {
                            // A general union keeps its member tag. Project exactly
                            // the selected member; only undefined gets the default.
                            let mut branches = Vec::with_capacity(members.len());
                            for (index, member) in members.iter().enumerate() {
                                let selected = HirExpr::UnionValue(
                                    Box::new(radix.clone()), index, members.clone(),
                                );
                                branches.push(if *member == HirType::Undefined {
                                    HirExpr::Lit(HirLit::F64(10.0))
                                } else {
                                    self.coerce_primitive_to_number(selected)?
                                });
                            }
                            let mut result = branches.pop().expect("union has members");
                            for index in (0..branches.len()).rev() {
                                result = HirExpr::Conditional(
                                    Box::new(HirExpr::BinOp(
                                        BinOp::EqEqEq,
                                        Box::new(HirExpr::UnionTag(
                                            Box::new(radix.clone()), members.clone(),
                                        )),
                                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                                    )),
                                    Box::new(branches[index].clone()),
                                    Box::new(result),
                                    HirType::F64,
                                );
                            }
                            result
                        } else {
                            let converted = self.coerce_primitive_to_number(radix.clone())?;
                            if let Some(missing) = missing {
                                HirExpr::Conditional(
                                    Box::new(missing),
                                    Box::new(HirExpr::Lit(HirLit::F64(10.0))),
                                    Box::new(converted),
                                    HirType::F64,
                                )
                            } else {
                                converted
                            }
                        };
                        let receiver_name = format!("__thaw_bigint_radix_receiver_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(receiver_name.clone(), HirType::BigInt);
                        let result = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_i64_to_radix_string".into())),
                            vec![HirExpr::Var(receiver_name.clone()), radix],
                        );
                        let mut bindings = vec![(receiver_name, HirType::BigInt, receiver)];
                        bindings.extend(spread_bindings);
                        return self.wrap_call_argument_bindings(result, &bindings);
                    }
                    if !call.args.is_empty() {
                        return Err("native `.toString()` does not accept arguments yet".into());
                    }
                    let date_type = date_object_type();
                    if receiver_type == date_type {
                        let timestamp = HirExpr::PropAccess(
                            Box::new(receiver),
                            date_type,
                            "timestamp".to_string(),
                        );
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_date_to_string".to_string())),
                            vec![timestamp],
                        ));
                    }
                    // `coerce_primitive_to_string`'s own `HirType::Str`
                    // case is plain identity (correct for ordinary
                    // string coercion, e.g. `"" + str`, which must never
                    // rewrite an already-`Str` value) -- but a *method
                    // call* `.toString()` needs the error-aware
                    // rendering real JS gives every `Error.prototype.
                    // toString()` (`"Name: message"` for a tagged value,
                    // an untagged plain string unchanged), the same
                    // rendering `String(value)`'s own `HirType::Str`
                    // special case already applies (see
                    // `lower/invocations/calls.rs`) -- without this,
                    // `e.toString()` and `String(e)` would disagree,
                    // even though real JS guarantees they're identical.
                    if receiver_type == HirType::Str {
                        return Ok(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_error_to_string".to_string())),
                            vec![receiver],
                        ));
                    }
                    return self.coerce_concat_operand_to_string(receiver);
                }
                if property.sym == *"valueOf" {
                    if !call.args.is_empty() {
                        return Err("native `.valueOf()` expects no arguments".into());
                    }
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    let receiver_type = self.infer_expr_type(&receiver)?;
                    if receiver_type == date_object_type() {
                        return Ok(HirExpr::PropAccess(
                            Box::new(receiver),
                            receiver_type,
                            "timestamp".to_string(),
                        ));
                    }
                    if matches!(receiver_type, HirType::Array(_))
                        || matches!(&receiver_type, HirType::Union(members) if members.iter().all(|member| matches!(member, HirType::Array(_))))
                    {
                        return Ok(receiver);
                    }
                    if !matches!(receiver_type, HirType::F64 | HirType::Str | HirType::Bool | HirType::BigInt) {
                        return Err(format!(
                            "native `.valueOf()` requires a primitive or array receiver, got {receiver_type:?}"
                        ));
                    }
                    return Ok(receiver);
                }
        unreachable!("instance builtin category was checked before lowering")
    }

    /// `obj.hasOwnProperty(key)` -- the instance-method spelling of
    /// `Object.hasOwn` (which static_builtins.rs already lowers the same
    /// way): a fixed native object compares the key against its known
    /// field names, while a `Json`/dictionary object defers to
    /// `__thaw_json_has_own` at runtime.
    fn lower_native_has_own_property(
        &mut self,
        member: &MemberExpr,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
        let (arguments, bindings) =
            self.lower_native_spread_values(&call.args, "hasOwnProperty")?;
        let [key_value] = arguments.as_slice() else {
            return Err("`hasOwnProperty` expects exactly one argument".into());
        };
        let mut receiver = self.lower_required_member_receiver(&member.obj, "hasOwnProperty")?;
        let mut receiver_type = self.infer_expr_type(&receiver)?;
        if let HirType::Union(members) = &receiver_type {
            if members.iter().all(|member| matches!(member, HirType::Array(_))) {
                (receiver, receiver_type) = self.lower_union_array_sequence(receiver, members)?;
            }
        }
        // Bind the receiver before spread argument bindings, as a member call
        // evaluates its base before any argument. The predicates below only
        // inspect descriptors; they never get the property value.
        let receiver_name = format!("__thaw_own_receiver_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(receiver_name.clone(), receiver_type.clone());
        let source = HirExpr::Var(receiver_name.clone());
        let enumerable = matches!(&member.prop, MemberProp::Ident(property)
            if property.sym == "propertyIsEnumerable");
        let result = if enumerable && matches!(&receiver_type, HirType::Array(_)) {
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_array_property_is_enumerable".into())),
                vec![source, self.coerce_primitive_to_string(key_value.clone())?],
            )
        } else if enumerable {
            self.lower_property_is_enumerable_value(source, key_value.clone())?
        } else {
            self.lower_has_own_value(source, key_value.clone())?
        };
        let result = self.wrap_call_argument_bindings(result, &bindings)?;
        self.wrap_call_argument_bindings(
            result,
            &[(receiver_name, receiver_type, receiver)],
        )
    }

    /// Test membership first (including the physical full-layout alias),
    /// then consult the original owner's enumerable descriptor bit.
    fn lower_property_is_enumerable_value(
        &mut self,
        receiver: HirExpr,
        key_value: HirExpr,
    ) -> Result<HirExpr, String> {
        let receiver_type = self.infer_expr_type(&receiver)?;
        let key_value = self.coerce_primitive_to_string(key_value)?;
        if matches!(&receiver_type, HirType::Json | HirType::Dictionary(_)) {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_property_is_enumerable".into())),
                vec![receiver, key_value],
            ));
        }
        // A string primitive owns enumerable index keys; the Json inspector
        // already knows the string rules.
        if matches!(&receiver_type, HirType::Str | HirType::StrLiteral(_)) {
            let json = self.wrap_native_value_as_json(receiver, receiver_type)?;
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_property_is_enumerable".into())),
                vec![json, key_value],
            ));
        }
        if !matches!(&receiver_type, HirType::Object(_)) {
            return Err(format!(
                "`propertyIsEnumerable` currently requires a fixed object or dictionary, got {receiver_type:?}"
            ));
        }
        let object_name = format!("__thaw_enumerable_object_{}", self.next_binding);
        self.next_binding += 1;
        let key_name = format!("__thaw_enumerable_key_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(object_name.clone(), receiver_type.clone());
        self.scope.insert(key_name.clone(), HirType::Str);
        let object = HirExpr::Var(object_name.clone());
        let key = HirExpr::Var(key_name.clone());
        let present = self.lower_has_own_value(object.clone(), key.clone())?;
        let flags = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_object_property_flags".into())),
            vec![object, key],
        );
        let enumerable = HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::BinOp(
                BinOp::BitAnd,
                Box::new(flags),
                Box::new(HirExpr::Lit(HirLit::F64(2.0))),
            )),
            Box::new(HirExpr::Lit(HirLit::F64(2.0))),
        );
        let result = HirExpr::Conditional(
            Box::new(present),
            Box::new(enumerable),
            Box::new(HirExpr::Lit(HirLit::Bool(false))),
            HirType::Bool,
        );
        self.wrap_call_argument_bindings(
            result,
            &[
                (object_name, receiver_type, receiver),
                (key_name, HirType::Str, key_value),
            ],
        )
    }

    /// Whether `receiver` has `key` as an own property. A fixed native
    /// object compares the key against its known field names; a
    /// `Json`/dictionary object defers to `__thaw_json_has_own`. Shared by
    /// `obj.hasOwnProperty(key)`, static `Object.hasOwn`, and
    /// `Reflect.has`.
    fn lower_has_own_value(
        &mut self,
        receiver: HirExpr,
        key_value: HirExpr,
    ) -> Result<HirExpr, String> {
        let key_value = self.coerce_primitive_to_string(key_value)?;
        let mut receiver = self.index_store_json_view(receiver)?;
        let mut receiver_type = self.infer_expr_type(&receiver)?;
        if let HirType::Union(members) = &receiver_type {
            if members.iter().all(|member| matches!(member, HirType::Array(_))) {
                (receiver, receiver_type) = self.lower_union_array_sequence(receiver, members)?;
            }
        }
        // A function value's own properties are on its JS wrapper, which a Json view asks.
        if is_function_value_type(&receiver_type) {
            let wrapper = self.coerce_to_declared(&HirType::JsValue, receiver)?;
            receiver = self.coerce_to_declared(&HirType::Json, wrapper)?;
            receiver_type = HirType::Json;
        }
        if matches!(receiver_type, HirType::Array(_)) {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_array_has_own".into())),
                vec![receiver, key_value],
            ));
        }
        if matches!(receiver_type, HirType::Json | HirType::Dictionary(_)) {
            return Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_has_own".to_string())),
                vec![receiver, key_value],
            ));
        }
        let HirType::Object(fields) = &receiver_type else {
            return Err(format!(
                "`hasOwn` currently requires a fixed object or dictionary, got {receiver_type:?}"
            ));
        };
        let field_names = ecmascript_field_order(fields)
            .into_iter()
            .map(|index| fields[index].0.clone())
            .collect::<Vec<_>>();
        let object_name = format!("__thaw_has_own_object_{}", self.next_binding);
        self.next_binding += 1;
        let key_name = format!("__thaw_has_own_key_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(object_name.clone(), receiver_type.clone());
        self.scope.insert(key_name.clone(), HirType::Str);
        let mut comparisons = field_names.into_iter().map(|field| {
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Var(key_name.clone())),
                Box::new(HirExpr::Lit(HirLit::Str(field))),
            )
        });
        let mut result = comparisons
            .next()
            .unwrap_or(HirExpr::Lit(HirLit::Bool(false)));
        for comparison in comparisons {
            result = self.lower_logical_expr(result, comparison, false)?;
        }
        let hidden = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_object_marker_hidden".into())),
            vec![HirExpr::Var(object_name.clone()), HirExpr::Var(key_name.clone())],
        );
        let result = HirExpr::Conditional(
            Box::new(hidden),
            Box::new(HirExpr::Lit(HirLit::Bool(false))),
            Box::new(result),
            HirType::Bool,
        );
        let object = HirExpr::Var(object_name.clone());
        let key = HirExpr::Var(key_name.clone());
        let result = HirExpr::Conditional(
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_object_has_full_layout".into())),
                vec![object.clone()],
            )),
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_object_full_has_own".into())),
                vec![object, key],
            )),
            Box::new(result),
            HirType::Bool,
        );
        let result = self.class_extras_dispatch(
            HirExpr::Var(object_name.clone()),
            &receiver_type,
            result,
            &HirType::Bool,
            |_, json| Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_has_own".to_string())),
                vec![json, HirExpr::Var(key_name.clone())],
            )),
        )?;
        self.wrap_call_argument_bindings(
            result,
            &[
                (object_name, receiver_type, receiver),
                (key_name, HirType::Str, key_value),
            ],
        )
    }
}
