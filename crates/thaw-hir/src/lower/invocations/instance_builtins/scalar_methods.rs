impl<'a> FnLowerer<'a> {
    /// Whether `[].concat(args)` needs an `any[]` receiver: some argument is neither a number nor an array of numbers.
    fn concat_arguments_need_dynamic_elements(&mut self, args: &[swc_ecma_ast::ExprOrSpread]) -> bool {
        let saved_next = self.next_binding;
        let needs = args.iter().any(|argument| {
            if argument.spread.is_some() {
                return true;
            }
            match self.lower_expr(&argument.expr).and_then(|value| self.infer_expr_type(&value)) {
                Ok(HirType::F64) => false,
                Ok(HirType::Array(element)) => *element != HirType::F64,
                _ => true,
            }
        });
        self.next_binding = saved_next;
        needs
    }

    fn lower_native_scalar_method(
        &mut self,
        member: &MemberExpr,
        property: &swc_ecma_ast::IdentName,
        call: &CallExpr,
    ) -> Result<HirExpr, String> {
                if property.sym == *"codePointAt" {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::Str, &receiver, "codePointAt receiver")?;
                    let (arguments, spread_bindings) =
                        self.lower_native_spread_values(&call.args, "String.codePointAt")?;
                    if arguments.len() > 1 {
                        return Err("native `.codePointAt()` expects zero or one argument".into());
                    }
                    let index = if let Some(argument) = arguments.first() {
                        self.coerce_primitive_to_number(argument.clone())?
                    } else {
                        HirExpr::Lit(HirLit::F64(0.0))
                    };
                    let receiver_name =
                        format!("__thaw_code_point_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    let index_name = format!("__thaw_code_point_index_{}", self.next_binding);
                    self.next_binding += 1;
                    let normalized_name =
                        format!("__thaw_code_point_normalized_{}", self.next_binding);
                    self.next_binding += 1;
                    let raw_name = format!("__thaw_code_point_raw_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::Str);
                    self.scope.insert(index_name.clone(), HirType::F64);
                    self.scope.insert(normalized_name.clone(), HirType::F64);
                    self.scope.insert(raw_name.clone(), HirType::F64);
                    let number = |value| HirExpr::Lit(HirLit::F64(value));
                    let var = |name: &str| HirExpr::Var(name.into());
                    let assign = |name: String, value| {
                        HirStmt::Expr(HirExpr::Assign(name, Box::new(value)))
                    };
                    let body = HirExpr::Block(vec![
                        HirStmt::Let(normalized_name.clone(), HirType::F64, var(&index_name)),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(var(&normalized_name)),
                                Box::new(var(&normalized_name)),
                            ),
                            Vec::new(),
                            vec![assign(normalized_name.clone(), number(0.0))],
                        ),
                        assign(
                            normalized_name.clone(),
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_math_trunc".into())),
                                vec![var(&normalized_name)],
                            ),
                        ),
                        HirStmt::Let(
                            raw_name.clone(),
                            HirType::F64,
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_string_code_point_at".into())),
                                vec![var(&receiver_name), var(&normalized_name)],
                            ),
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Lt,
                                Box::new(var(&raw_name)),
                                Box::new(number(0.0)),
                            ),
                            vec![HirStmt::Return(Some(HirExpr::OptionalNone(HirType::F64)))],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(HirExpr::OptionalSome(
                            Box::new(var(&raw_name)),
                            HirType::F64,
                        ))),
                    ]);
                    let result_type = HirType::Optional(Box::new(HirType::F64));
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
                    let mut bindings = vec![(receiver_name, HirType::Str, receiver)];
                    bindings.extend(spread_bindings);
                    bindings.push((index_name, HirType::F64, index));
                    return self.wrap_call_argument_bindings(result, &bindings);
                }
                if property.sym == *"concat" {
                    // `[].concat(rows)`: an empty array literal has no element type of its own, so it takes the
                    // arguments' (an `any[]` when they are arrays of arrays or dynamic values) instead of `number[]`.
                    let empty_literal_receiver =
                        matches!(member.obj.as_ref(), Expr::Array(literal) if literal.elems.is_empty());
                    let dynamic_empty =
                        empty_literal_receiver && self.concat_arguments_need_dynamic_elements(&call.args);
                    let receiver = if dynamic_empty {
                        self.lower_native_array_literal(Vec::new(), HirType::Json)?
                    } else {
                        self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?
                    };
                    // An empty literal infers `number[]` whatever element type it was built with.
                    let receiver_type = if dynamic_empty {
                        HirType::Array(Box::new(HirType::Json))
                    } else {
                        self.infer_expr_type(&receiver)?
                    };
                    let union_arrays = matches!(
                        &receiver_type,
                        HirType::Union(members)
                            if members.iter().all(|member| matches!(member, HirType::Array(_)))
                    );
                    let (arguments, spread_bindings) = if matches!(receiver_type, HirType::Array(_)) || union_arrays {
                        self.lower_native_spread_array_values(&call.args, "native concat")?
                    } else {
                        self.lower_native_spread_values(&call.args, "native concat")?
                    };
                    if let HirType::Union(members) = &receiver_type {
                        if union_arrays {
                            let receiver_name = format!("__thaw_union_concat_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(receiver_name.clone(), receiver_type.clone());
                            let mut bindings = vec![(receiver_name.clone(), receiver_type.clone(), receiver)];
                            bindings.extend(spread_bindings);
                            let mut values = Vec::with_capacity(arguments.len());
                            for (position, value) in arguments.into_iter().enumerate() {
                                let ty = self.infer_expr_type(&value)?;
                                let name = format!("__thaw_concat_arg_{}_{}", position, self.next_binding);
                                self.next_binding += 1;
                                self.scope.insert(name.clone(), ty.clone());
                                bindings.push((name.clone(), ty, value));
                                values.push(HirExpr::Var(name));
                            }
                            let mut branches = Vec::with_capacity(members.len());
                            for (index, member) in members.iter().enumerate() {
                                let HirType::Array(element) = member else { unreachable!() };
                                let mut parts = vec![HirExpr::UnionValue(
                                    Box::new(HirExpr::Var(receiver_name.clone())),
                                    index,
                                    members.clone(),
                                )];
                                for value in &values {
                                    let actual = self.infer_expr_type(value)?;
                                    if actual == *member {
                                        parts.push(value.clone());
                                    } else {
                                        let value = self.coerce_array_insert_value(value.clone(), element)
                                            .map_err(|_| format!(
                                                "array concat argument has type {actual:?}, which is not safely representable by every union receiver member"
                                            ))?;
                                        parts.push(self.lower_native_array_literal(
                                            vec![value],
                                            element.as_ref().clone(),
                                        )?);
                                    }
                                }
                                branches.push(HirExpr::ArrayConcat(parts, element.as_ref().clone()));
                            }
                            let result = self.merge_union_array_method_branches(
                                &receiver_name,
                                members,
                                branches,
                            )?;
                            return self.wrap_call_argument_bindings(result, &bindings);
                        }
                    }
                    if let HirType::Array(element) = receiver_type {
                        let element = element.as_ref().clone();
                        let array_type = HirType::Array(Box::new(element.clone()));
                        let receiver_name = format!("__thaw_concat_part_0_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope
                            .insert(receiver_name.clone(), array_type.clone());
                        let mut bindings = vec![(receiver_name.clone(), array_type, receiver)];
                        bindings.extend(spread_bindings);
                        let mut ordered = vec![HirExpr::Var(receiver_name)];
                        for (position, value) in arguments.into_iter().enumerate() {
                            // `a.concat(stack)` spreads an `extends Array` instance.
                            let value = self.project_native_base(value)?;
                            let actual = self.infer_expr_type(&value)?;
                            let spreads_json = element == HirType::Json
                                && (actual == HirType::Json || matches!(actual, HirType::Array(_)))
                                && actual != HirType::Array(Box::new(element.clone()));
                            let part = if actual == HirType::Array(Box::new(element.clone())) {
                                value
                            } else if element == HirType::Json && matches!(actual, HirType::Array(_)) {
                                // An array argument is spread into an `any[]` receiver.
                                let as_json = self.coerce_to_declared(&HirType::Json, value)?;
                                let typed_name = format!("__thaw_concat_typed_{}", self.next_binding);
                                self.next_binding += 1;
                                self.scope.insert(typed_name.clone(), HirType::Json);
                                let decoded = self.coerce_to_declared(
                                    &array_type_for_json_spread(),
                                    HirExpr::Var(typed_name.clone()),
                                )?;
                                self.wrap_call_argument_bindings(decoded, &[(typed_name, HirType::Json, as_json)])?
                            } else if element == HirType::Json && actual == HirType::Json {
                                // A dynamic argument is spread when it is an array at run time.
                                let dynamic_name = format!("__thaw_concat_dynamic_{}", self.next_binding);
                                self.next_binding += 1;
                                self.scope.insert(dynamic_name.clone(), HirType::Json);
                                let spread = self.coerce_to_declared(
                                    &array_type_for_json_spread(),
                                    HirExpr::Var(dynamic_name.clone()),
                                )?;
                                let single = self.lower_native_array_literal(
                                    vec![HirExpr::Var(dynamic_name.clone())],
                                    HirType::Json,
                                )?;
                                let is_array = HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_json_is_array".into())),
                                    vec![HirExpr::Var(dynamic_name.clone())],
                                );
                                let chosen = HirExpr::Conditional(
                                    Box::new(is_array),
                                    Box::new(spread),
                                    Box::new(single),
                                    array_type_for_json_spread(),
                                );
                                self.wrap_call_argument_bindings(chosen, &[(dynamic_name, HirType::Json, value)])?
                            } else {
                                let value = self.coerce_array_insert_value(value, &element)
                                    .map_err(|_| format!(
                                        "array concat argument has type {actual:?}, expected {element:?} or an array of it"
                                    ))?;
                                self.lower_native_array_literal(vec![value], element.clone())?
                            };
                            let ty = if spreads_json {
                                array_type_for_json_spread()
                            } else {
                                self.infer_expr_type(&part)?
                            };
                            let name = format!(
                                "__thaw_concat_part_{}_{}",
                                position + 1,
                                self.next_binding
                            );
                            self.next_binding += 1;
                            self.scope.insert(name.clone(), ty.clone());
                            bindings.push((name.clone(), ty, part));
                            ordered.push(HirExpr::Var(name));
                        }
                        return self.wrap_call_argument_bindings(
                            HirExpr::ArrayConcat(ordered, element),
                            &bindings,
                        );
                    }
                    self.expect_type(&HirType::Str, &receiver, "string concat receiver")?;
                    let receiver_name =
                        format!("__thaw_string_concat_part_0_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::Str);
                    let mut bindings =
                        vec![(receiver_name.clone(), HirType::Str, receiver)];
                    bindings.extend(spread_bindings);
                    let mut values = vec![HirExpr::Var(receiver_name)];
                    for (position, source) in arguments.into_iter().enumerate() {
                        let source = self.coerce_primitive_to_string(source)?;
                        let name = format!(
                            "__thaw_string_concat_part_{}_{}",
                            position + 1,
                            self.next_binding
                        );
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), HirType::Str);
                        bindings.push((name.clone(), HirType::Str, source));
                        values.push(HirExpr::Var(name));
                    }
                    let mut values = values.into_iter();
                    let mut result = values.next().expect("concat always has a receiver");
                    for value in values {
                        result = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".to_string())),
                            vec![result, value],
                        );
                    }
                    return self.wrap_call_argument_bindings(result, &bindings);
                }
                if matches!(property.sym.as_ref(), "trim" | "trimStart" | "trimEnd" | "trimLeft" | "trimRight") {
                    if !call.args.is_empty() {
                        return Err(format!("native `.{}()` expects no arguments", property.sym));
                    }
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::Str, &receiver, "string trim receiver")?;
                    let suffix = match property.sym.as_ref() {
                        "trim" => "trim",
                        "trimStart" | "trimLeft" => "trim_start",
                        "trimEnd" | "trimRight" => "trim_end",
                        _ => unreachable!(),
                    };
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var(format!("__thaw_string_{suffix}"))),
                        vec![receiver],
                    ));
                }
                if property.sym == *"repeat" {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::Str, &receiver, "string repeat receiver")?;
                    let (arguments, spread_bindings) =
                        self.lower_native_spread_values(&call.args, "String.repeat")?;
                    let [count] = arguments.as_slice() else {
                        return Err("native `.repeat()` expects exactly one count".into());
                    };
                    let count = self.coerce_primitive_to_number(count.clone())?;
                    let receiver_name = format!("__thaw_repeat_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    let count_name = format!("__thaw_repeat_count_{}", self.next_binding);
                    self.next_binding += 1;
                    let normalized_name = format!("__thaw_repeat_normalized_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::Str);
                    self.scope.insert(count_name.clone(), HirType::F64);
                    self.scope.insert(normalized_name.clone(), HirType::F64);
                    let number = |value| HirExpr::Lit(HirLit::F64(value));
                    let var = |name: &str| HirExpr::Var(name.into());
                    let assign = |value| {
                        HirStmt::Expr(HirExpr::Assign(normalized_name.clone(), Box::new(value)))
                    };
                    let range_error = || {
                        let concat = |a, b| HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_concat".into())), vec![a, b],
                        );
                        HirStmt::Throw(concat(
                            HirExpr::Lit(HirLit::Str("\u{1}RangeError\u{1}Invalid count value: ".into())),
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                                vec![var(&count_name)],
                            ),
                        ))
                    };
                    let body = HirExpr::Block(vec![
                        HirStmt::Let(normalized_name.clone(), HirType::F64, var(&count_name)),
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
                                Box::new(number(0.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(var(&normalized_name)),
                                Box::new(number(f64::INFINITY)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        // V8's String::kMaxLength: a longer result is a RangeError, not an allocation.
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Gt,
                                Box::new(HirExpr::BinOp(
                                    BinOp::Mul,
                                    Box::new(HirExpr::Call(
                                        Box::new(HirExpr::Var("__thaw_string_length".into())),
                                        vec![var(&receiver_name)],
                                    )),
                                    Box::new(var(&normalized_name)),
                                )),
                                Box::new(number(536_870_888.0)),
                            ),
                            vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                                "\u{1}RangeError\u{1}Invalid string length".into(),
                            )))],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_repeat".into())),
                            vec![var(&receiver_name), var(&normalized_name)],
                        ))),
                    ]);
                    let mut bindings = vec![(receiver_name, HirType::Str, receiver)];
                    bindings.extend(spread_bindings);
                    bindings.push((count_name, HirType::F64, count));
                    return self.wrap_call_argument_bindings(body, &bindings);
                }
                if matches!(property.sym.as_ref(), "padStart" | "padEnd") {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::Str, &receiver, "string pad receiver")?;
                    let (arguments, spread_bindings) =
                        self.lower_native_spread_values(&call.args, "String.padStart/padEnd")?;
                    if arguments.is_empty() || arguments.len() > 2 {
                        return Err(format!(
                            "native `.{}()` expects one or two arguments",
                            property.sym
                        ));
                    }
                    let target_length = self.coerce_primitive_to_number(arguments[0].clone())?;
                    let pad = match arguments.get(1) {
                        Some(pad) => {
                            let ty = self.infer_expr_type(pad)?;
                            let missing = self.number_format_is_undefined(pad.clone(), &ty);
                            HirExpr::Conditional(
                                Box::new(missing),
                                Box::new(HirExpr::Lit(HirLit::Str(" ".into()))),
                                Box::new(self.coerce_primitive_to_string(pad.clone())?),
                                HirType::Str,
                            )
                        },
                        None => HirExpr::Lit(HirLit::Str(" ".into())),
                    };
                    let suffix = if property.sym == *"padStart" {
                        "pad_start"
                    } else {
                        "pad_end"
                    };
                    let receiver_name = format!("__thaw_pad_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    let length_name = format!("__thaw_pad_length_{}", self.next_binding);
                    self.next_binding += 1;
                    let pad_name = format!("__thaw_pad_value_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::Str);
                    self.scope.insert(length_name.clone(), HirType::F64);
                    self.scope.insert(pad_name.clone(), HirType::Str);
                    let result = HirExpr::Call(
                        Box::new(HirExpr::Var(format!("__thaw_string_{suffix}"))),
                        vec![
                            HirExpr::Var(receiver_name.clone()),
                            HirExpr::Var(pad_name.clone()),
                            HirExpr::Var(length_name.clone()),
                        ],
                    );
                    let mut bindings = vec![(receiver_name, HirType::Str, receiver)];
                    bindings.extend(spread_bindings);
                    bindings.push((length_name, HirType::F64, target_length));
                    bindings.push((pad_name, HirType::Str, pad));
                    return self.wrap_call_argument_bindings(result, &bindings);
                }
                if property.sym == *"toFixed" {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::F64, &receiver, "toFixed receiver")?;
                    let (arguments, spread_bindings) =
                        self.lower_native_spread_values(&call.args, "Number.toFixed")?;
                    if arguments.len() > 1 {
                        return Err("native `.toFixed()` expects zero or one argument".into());
                    }
                    let digits = if let Some(argument) = arguments.first() {
                        self.coerce_primitive_to_number(argument.clone())?
                    } else {
                        HirExpr::Lit(HirLit::F64(0.0))
                    };
                    let receiver_name = format!("__thaw_to_fixed_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    let digits_name = format!("__thaw_to_fixed_digits_{}", self.next_binding);
                    self.next_binding += 1;
                    let normalized_name =
                        format!("__thaw_to_fixed_normalized_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::F64);
                    self.scope.insert(digits_name.clone(), HirType::F64);
                    self.scope.insert(normalized_name.clone(), HirType::F64);
                    let number = |value| HirExpr::Lit(HirLit::F64(value));
                    let var = |name: &str| HirExpr::Var(name.into());
                    let assign = |value| {
                        HirStmt::Expr(HirExpr::Assign(normalized_name.clone(), Box::new(value)))
                    };
                    let range_error = || {
                        HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                            "\u{1}RangeError\u{1}toFixed() digits argument must be between 0 and 100".into(),
                        )))
                    };
                    let body = HirExpr::Block(vec![
                        HirStmt::Let(normalized_name.clone(), HirType::F64, var(&digits_name)),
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
                                Box::new(number(0.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Gt,
                                Box::new(var(&normalized_name)),
                                Box::new(number(100.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_to_fixed".into())),
                            vec![var(&receiver_name), var(&normalized_name)],
                        ))),
                    ]);
                    let mut bindings = vec![(receiver_name, HirType::F64, receiver)];
                    bindings.extend(spread_bindings);
                    bindings.push((digits_name, HirType::F64, digits));
                    return self.wrap_call_argument_bindings(body, &bindings);
                }
                if property.sym == *"toPrecision" {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::F64, &receiver, "toPrecision receiver")?;
                    let (arguments, spread_bindings) =
                        self.lower_native_spread_values(&call.args, "Number.toPrecision")?;
                    if arguments.len() > 1 {
                        return Err("native `.toPrecision()` expects zero or one argument".into());
                    }
                    let receiver_name =
                        format!("__thaw_to_precision_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::F64);
                    let var = |name: &str| HirExpr::Var(name.into());
                    let Some(argument) = arguments.first() else {
                        let mut bindings = vec![(receiver_name.clone(), HirType::F64, receiver)];
                        bindings.extend(spread_bindings);
                        let result = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                            vec![var(&receiver_name)],
                        );
                        return self.wrap_call_argument_bindings(result, &bindings);
                    };
                    let argument_type = self.infer_expr_type(argument)?;
                    let missing = self.number_format_is_undefined(argument.clone(), &argument_type);
                    let precision = self.number_format_to_number(argument.clone(), &argument_type)?;
                    let precision_name =
                        format!("__thaw_to_precision_digits_{}", self.next_binding);
                    self.next_binding += 1;
                    let normalized_name =
                        format!("__thaw_to_precision_normalized_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(precision_name.clone(), HirType::F64);
                    self.scope.insert(normalized_name.clone(), HirType::F64);
                    let number = |value| HirExpr::Lit(HirLit::F64(value));
                    let assign = |value| {
                        HirStmt::Expr(HirExpr::Assign(normalized_name.clone(), Box::new(value)))
                    };
                    let range_error = || {
                        HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                            "\u{1}RangeError\u{1}toPrecision() argument must be between 1 and 100".into(),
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
                        HirStmt::Let(precision_name.clone(), HirType::F64, precision),
                        HirStmt::Let(normalized_name.clone(), HirType::F64, var(&precision_name)),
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
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_is_finite".into())),
                                vec![var(&receiver_name)],
                            ),
                            Vec::new(),
                            vec![HirStmt::Return(Some(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                                vec![var(&receiver_name)],
                            )))],
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Lt,
                                Box::new(var(&normalized_name)),
                                Box::new(number(1.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Gt,
                                Box::new(var(&normalized_name)),
                                Box::new(number(100.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_to_precision".into())),
                            vec![var(&receiver_name), var(&normalized_name)],
                        ))),
                    ]);
                    let mut bindings = vec![(receiver_name, HirType::F64, receiver)];
                    bindings.extend(spread_bindings);
                    return self.wrap_call_argument_bindings(body, &bindings);
                }
                if property.sym == *"toExponential" {
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::F64, &receiver, "toExponential receiver")?;
                    let (arguments, spread_bindings) =
                        self.lower_native_spread_values(&call.args, "Number.toExponential")?;
                    if arguments.len() > 1 {
                        return Err("native `.toExponential()` expects zero or one argument".into());
                    }
                    let receiver_name =
                        format!("__thaw_to_exponential_receiver_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(receiver_name.clone(), HirType::F64);
                    let var = |name: &str| HirExpr::Var(name.into());
                    // Omitted argument: the runtime's `-1` sentinel selects
                    // the shortest round-trippable representation, exactly
                    // like `Number.prototype.toExponential()` with no
                    // argument.
                    let Some(argument) = arguments.first() else {
                        let mut bindings = vec![(receiver_name.clone(), HirType::F64, receiver)];
                        bindings.extend(spread_bindings);
                        let result = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_to_exponential".into())),
                            vec![var(&receiver_name), HirExpr::Lit(HirLit::F64(-1.0))],
                        );
                        return self.wrap_call_argument_bindings(result, &bindings);
                    };
                    let argument_type = self.infer_expr_type(argument)?;
                    let missing = self.number_format_is_undefined(argument.clone(), &argument_type);
                    let digits = self.number_format_to_number(argument.clone(), &argument_type)?;
                    let digits_name = format!("__thaw_to_exponential_digits_{}", self.next_binding);
                    self.next_binding += 1;
                    let normalized_name =
                        format!("__thaw_to_exponential_normalized_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(digits_name.clone(), HirType::F64);
                    self.scope.insert(normalized_name.clone(), HirType::F64);
                    let number = |value| HirExpr::Lit(HirLit::F64(value));
                    let assign = |value| {
                        HirStmt::Expr(HirExpr::Assign(normalized_name.clone(), Box::new(value)))
                    };
                    let range_error = || {
                        HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                            "\u{1}RangeError\u{1}toExponential() argument must be between 0 and 100".into(),
                        )))
                    };
                    let body = HirExpr::Block(vec![
                        HirStmt::If(
                            missing,
                            vec![HirStmt::Return(Some(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_to_exponential".into())),
                                vec![var(&receiver_name), HirExpr::Lit(HirLit::F64(-1.0))],
                            )))],
                            Vec::new(),
                        ),
                        HirStmt::Let(digits_name.clone(), HirType::F64, digits),
                        HirStmt::Let(normalized_name.clone(), HirType::F64, var(&digits_name)),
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
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_is_finite".into())),
                                vec![var(&receiver_name)],
                            ),
                            Vec::new(),
                            vec![HirStmt::Return(Some(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_number_to_string".into())),
                                vec![var(&receiver_name)],
                            )))],
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Lt,
                                Box::new(var(&normalized_name)),
                                Box::new(number(0.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::Gt,
                                Box::new(var(&normalized_name)),
                                Box::new(number(100.0)),
                            ),
                            vec![range_error()],
                            Vec::new(),
                        ),
                        HirStmt::Return(Some(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_number_to_exponential".into())),
                            vec![var(&receiver_name), var(&normalized_name)],
                        ))),
                    ]);
                    let mut bindings = vec![(receiver_name, HirType::F64, receiver)];
                    bindings.extend(spread_bindings);
                    return self.wrap_call_argument_bindings(body, &bindings);
                }
                if matches!(
                    property.sym.as_ref(),
                    "toLowerCase" | "toUpperCase" | "toLocaleLowerCase" | "toLocaleUpperCase"
                ) {
                    let locale = matches!(
                        property.sym.as_ref(),
                        "toLocaleLowerCase" | "toLocaleUpperCase"
                    );
                    if call.args.len() > usize::from(locale) {
                        return Err(format!("native `.{}()` expects no arguments", property.sym));
                    }
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(&HirType::Str, &receiver, "string case receiver")?;
                    let lower = matches!(
                        property.sym.as_ref(),
                        "toLowerCase" | "toLocaleLowerCase"
                    );
                    let suffix = if locale && lower {
                        "to_locale_lower_case"
                    } else if locale {
                        "to_locale_upper_case"
                    } else if lower {
                        "to_lower_case"
                    } else {
                        "to_upper_case"
                    };
                    let mut arguments = vec![receiver];
                    if locale {
                        arguments.push(if let Some(argument) = call.args.first() {
                            if argument.spread.is_some() {
                                return Err(format!(
                                    "native `.{}()` does not support spread arguments",
                                    property.sym
                                ));
                            }
                            let argument = self.lower_expr(&argument.expr)?;
                            self.coerce_primitive_to_string(argument)?
                        } else {
                            HirExpr::Lit(HirLit::Str(String::new()))
                        });
                    }
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var(format!("__thaw_string_{suffix}"))),
                        arguments,
                    ));
                }
                if matches!(property.sym.as_ref(), "isWellFormed" | "toWellFormed") {
                    if !call.args.is_empty() {
                        return Err(format!("native `.{}()` expects no arguments", property.sym));
                    }
                    let receiver = self.lower_required_member_receiver(&member.obj, property.sym.as_ref())?;
                    self.expect_type(
                        &HirType::Str,
                        &receiver,
                        &format!("string {} receiver", property.sym),
                    )?;
                    // Real WTF-8-aware runtime checks: `isWellFormed`
                    // detects a lone surrogate; `toWellFormed` replaces it
                    // with U+FFFD (it used to be a no-op because literals
                    // were already lossily replaced at parse time).
                    let intrinsic = if property.sym == *"toWellFormed" {
                        "__thaw_string_to_well_formed"
                    } else {
                        "__thaw_string_is_well_formed"
                    };
                    return Ok(HirExpr::Call(
                        Box::new(HirExpr::Var(intrinsic.to_string())),
                        vec![receiver],
                    ));
                }
        unreachable!("instance builtin category was checked before lowering")
    }
}

fn array_type_for_json_spread() -> HirType {
    HirType::Array(Box::new(HirType::Json))
}
