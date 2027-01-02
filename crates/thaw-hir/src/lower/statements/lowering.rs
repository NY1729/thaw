type GeneratorYieldEmission = (Vec<HirStmt>, Option<(HirExpr, HirType)>);

/// Reads the `value`/`done` field off a `next()` result. A single object
/// shape uses a plain `PropAccess`; a `Union` of object shapes (TypeScript's
/// own discriminated `IteratorResult<T>`, reachable now that an unannotated
/// function's divergent `return`s infer a union) goes through
/// `lower_union_property_read`, which dispatches on the runtime tag.
fn read_iterator_result_field(
    lowerer: &mut FnLowerer<'_>,
    result_name: &Symbol,
    result_type: &HirType,
    union_elements: &Option<Vec<HirType>>,
    field: &str,
) -> Option<HirExpr> {
    match union_elements {
        Some(elements) => lowerer
            .lower_union_property_read(HirExpr::Var(result_name.clone()), elements, field)
            .ok(),
        None => Some(HirExpr::PropAccess(
            Box::new(HirExpr::Var(result_name.clone())),
            result_type.clone(),
            field.to_string(),
        )),
    }
}

fn iterator_object_adapter(
    lowerer: &mut FnLowerer<'_>,
    iterator: HirExpr,
    iterator_type: &HirType,
    iterator_name: Symbol,
    capture_completion: bool,
) -> Option<(HirExpr, HirType)> {
    let HirType::Object(fields) = iterator_type else {
        return None;
    };
    let HirType::Function(params, result_type) = fields
        .iter()
        .find_map(|(name, ty)| (name == "next").then_some(ty))?
    else {
        return None;
    };
    if !params.is_empty() {
        return None;
    }
    // Accept either a single `{ value, done }` object result or a union of
    // them (a discriminated `IteratorResult<T>`): every member must expose a
    // `value` field and a boolean `done`, and the yielded element type is the
    // union of every member's `value` type.
    let union_elements = match result_type.as_ref() {
        HirType::Union(elements) if !elements.is_empty() => Some(elements.clone()),
        _ => None,
    };
    let members: Vec<&HirType> = match &union_elements {
        Some(elements) => elements.iter().collect(),
        None => vec![result_type.as_ref()],
    };
    let mut value_types = Vec::new();
    for member in members {
        let HirType::Object(result_fields) = member else {
            return None;
        };
        let value = result_fields
            .iter()
            .find_map(|(name, ty)| (name == "value").then_some(ty))?
            .clone();
        if result_fields
            .iter()
            .find_map(|(name, ty)| (name == "done").then_some(ty))
            != Some(&HirType::Bool)
        {
            return None;
        }
        if !value_types.contains(&value) {
            value_types.push(value);
        }
    }
    let value_type = match value_types.as_slice() {
        [single] => single.clone(),
        _ => HirType::Union(value_types),
    };
    let result_name = format!("{iterator_name}_result");
    let control = format!("{iterator_name}_control");
    let error = format!("{iterator_name}_error");
    let returns = format!("{iterator_name}_returns");
    let return_request = format!("{iterator_name}_return_request");
    let forced_return = format!("{iterator_name}_forced_return");
    let channel = HirType::Array(Box::new(value_type.clone()));
    let producer_type = generator_function_type(
        false,
        value_type.clone(),
        value_type.clone(),
        HirType::Undefined,
    );
    let call_method = |name: &str, args: Vec<HirExpr>| {
        HirExpr::Call(
            Box::new(HirExpr::PropAccess(
                Box::new(HirExpr::Var(iterator_name.clone())),
                iterator_type.clone(),
                name.into(),
            )),
            args,
        )
    };
    let result_statements =
        |lowerer: &mut FnLowerer<'_>, name: Symbol, call: HirExpr| -> Option<Vec<HirStmt>> {
            let done = read_iterator_result_field(
                lowerer,
                &name,
                result_type.as_ref(),
                &union_elements,
                "done",
            )?;
            let value = read_iterator_result_field(
                lowerer,
                &name,
                result_type.as_ref(),
                &union_elements,
                "value",
            )?;
            Some(vec![
                HirStmt::Let(name.clone(), result_type.as_ref().clone(), call),
                HirStmt::If(
                    done,
                    if capture_completion {
                        vec![
                            HirStmt::Expr(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_array_push".into())),
                                vec![HirExpr::Var(returns.clone()), value.clone()],
                            )),
                            HirStmt::Return(Some(HirExpr::ArrayLit(Vec::new()))),
                        ]
                    } else {
                        vec![HirStmt::Return(Some(HirExpr::ArrayLit(Vec::new())))]
                    },
                    Vec::new(),
                ),
                HirStmt::Return(Some(HirExpr::ArrayLit(vec![value]))),
            ])
        };
    let return_method = fields.iter().any(|(name, ty)| {
        name == "return"
            && matches!(ty, HirType::Function(params, result) if params.is_empty() && result.as_ref() == result_type.as_ref())
    });
    let throw_method = fields.iter().any(|(name, ty)| {
        name == "throw"
            && matches!(ty, HirType::Function(params, result) if params == &[HirType::Str] && result.as_ref() == result_type.as_ref())
    });
    let mut producer_body = Vec::new();
    producer_body.push(HirStmt::If(
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Var(control.clone())),
            Box::new(HirExpr::Lit(HirLit::I64(2))),
        ),
        if throw_method {
            // The thrown value is carried as Json; a string-typed `throw` must
            // receive its text (JsonAsString), not a Json-to-Str reinterpretation.
            let thrown = HirExpr::JsonAsString(Box::new(HirExpr::Var(error.clone())));
            result_statements(
                lowerer,
                format!("{result_name}_throw"),
                call_method("throw", vec![thrown]),
            )?
        } else {
            vec![HirStmt::Throw(HirExpr::Var(error.clone()))]
        },
        Vec::new(),
    ));
    let mut return_body = Vec::new();
    if return_method {
        let name = format!("{result_name}_return");
        let done = read_iterator_result_field(
            lowerer,
            &name,
            result_type.as_ref(),
            &union_elements,
            "done",
        )?;
        let value = read_iterator_result_field(
            lowerer,
            &name,
            result_type.as_ref(),
            &union_elements,
            "value",
        )?;
        return_body.extend([
            HirStmt::Let(
                name.clone(),
                result_type.as_ref().clone(),
                call_method("return", Vec::new()),
            ),
            HirStmt::If(
                done,
                vec![
                    HirStmt::Expr(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_array_push".into())),
                        vec![HirExpr::Var(returns.clone()), value.clone()],
                    )),
                    HirStmt::Return(Some(HirExpr::ArrayLit(Vec::new()))),
                ],
                Vec::new(),
            ),
            HirStmt::Return(Some(HirExpr::ArrayLit(vec![value]))),
        ]);
    }
    return_body.push(HirStmt::Return(Some(HirExpr::ArrayLit(Vec::new()))));
    producer_body.push(HirStmt::If(
        HirExpr::BinOp(
            BinOp::EqEqEq,
            Box::new(HirExpr::Var(control.clone())),
            Box::new(HirExpr::Lit(HirLit::I64(1))),
        ),
        return_body,
        Vec::new(),
    ));
    producer_body.extend(result_statements(
        lowerer,
        result_name,
        call_method("next", Vec::new()),
    )?);
    let producer = HirExpr::Lambda(
        vec![HirParam {
            name: iterator_name.clone(),
            ty: iterator_type.clone(),
        }],
        vec![
            HirParam {
                name: control.clone(),
                ty: HirType::I64,
            },
            HirParam {
                name: error.clone(),
                ty: HirType::Str,
            },
            HirParam {
                name: format!("{iterator_name}_input"),
                ty: HirType::Undefined,
            },
            HirParam {
                name: returns,
                ty: channel.clone(),
            },
            HirParam {
                name: return_request,
                ty: channel.clone(),
            },
            HirParam {
                name: forced_return,
                ty: channel.clone(),
            },
        ],
        channel.clone(),
        Box::new(HirExpr::Block(producer_body)),
    );
    Some((
        HirExpr::Call(
            Box::new(HirExpr::Lambda(
                Vec::new(),
                vec![HirParam {
                    name: iterator_name,
                    ty: iterator_type.clone(),
                }],
                producer_type.clone(),
                Box::new(HirExpr::Block(vec![HirStmt::Return(Some(producer))])),
            )),
            vec![iterator],
        ),
        producer_type,
    ))
}

impl<'a> FnLowerer<'a> {
    /// Publish a value's active exception member, then throw its trusted
    /// display text through the legacy pointer ABI with a marker that also
    /// identifies the fresh tuple. Generated cleanup catches use this as
    /// well as source `throw`, so their rethrow keeps identity.
    pub(crate) fn lower_throw_value_statements(
        &mut self, value: HirExpr, value_type: HirType,
    ) -> Result<Vec<HirStmt>, String> {
        let name = format!("__thaw_thrown_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), value_type.clone());
        let original = HirExpr::Var(name.clone());
        let outer = std::mem::replace(&mut self.keep_error_record_live, true);
        let setters = self.rejection_provenance_statements(original.clone(), &value_type);
        let display = self.rejection_display_without_user_coercion(original.clone(), &value_type);
        self.keep_error_record_live = outer;
        let (setters, display) = (setters?, display?);
        let mut statements = vec![
            HirStmt::Let(name, value_type.clone(), value),
        ];
        statements.push(HirStmt::Expr(HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_clear_pending_exception_provenance".into())),
            Vec::new(),
        )));
        statements.extend(setters);
        statements.push(HirStmt::Throw(HirExpr::Call(
            Box::new(HirExpr::Var("@@thaw_published_exception_text".into())),
            vec![display],
        )));
        Ok(statements)
    }

    /// `__thaw_error_register_owner_props(error, JSON)` for a thrown Error-family record: its own
    /// enumerable props (`message` is never one, `name` only when it differs from the inherited
    /// name), so a catch can enumerate them without the record's fixed layout.
    fn error_owner_props_call(
        &mut self,
        value: &HirExpr,
        fields: &[(Symbol, HirType)],
    ) -> Result<Option<HirExpr>, String> {
        let Some(text) = self.error_owner_props_text(value, fields)? else {
            return Ok(None);
        };
        Ok(Some(HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_register_owner_props".into())),
            vec![value.clone(), text],
        )))
    }

    /// The JSON text of a thrown Error-family record's own props (see `error_owner_props_call`).
    fn error_owner_props_text(
        &mut self,
        value: &HirExpr,
        fields: &[(Symbol, HirType)],
    ) -> Result<Option<HirExpr>, String> {
        let Some(default_name) = Self::error_family_default_name(fields) else {
            return Ok(None);
        };
        let mut entries = Vec::new();
        for index in ecmascript_field_order(fields) {
            let name = &fields[index].0;
            if name.starts_with("__")
                || name.starts_with('#')
                || name == "message"
                || name == "name"
                || Self::error_record_hidden_fields(fields).contains(&name.as_str())
            {
                continue;
            }
            let read = self.lower_fixed_object_property_read(value.clone(), fields, name)?;
            if let Ok(json) = self.coerce_to_declared(&HirType::Json, read) {
                entries.push((name.clone(), json));
            }
        }
        let name_read = self.lower_fixed_object_property_read(value.clone(), fields, "name")?;
        let name_json = self.coerce_to_declared(&HirType::Json, name_read.clone())?;
        let mut with_name = entries.clone();
        with_name.push(("name".to_string(), name_json));
        let object = HirExpr::Conditional(
            Box::new(HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(name_read),
                Box::new(HirExpr::Lit(HirLit::Str(default_name))),
            )),
            Box::new(HirExpr::JsonObjectLit(entries, HirType::Json)),
            Box::new(HirExpr::JsonObjectLit(with_name, HirType::Json)),
            HirType::Json,
        );
        Ok(Some(HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_encode".into())), vec![object])))
    }

    /// Build the tagged, owned provenance tuple for a source throw or
    /// Promise rejection. Union payload reads stay inside their matching arm.
    pub(crate) fn rejection_provenance_statements(
        &mut self,
        value: HirExpr,
        ty: &HirType,
    ) -> Result<Vec<HirStmt>, String> {
        let call = |name: &str, args: Vec<HirExpr>| HirStmt::Expr(HirExpr::Call(
            Box::new(HirExpr::Var(name.into())), args));
        let tag = |value| call("__thaw_set_pending_exception_tag", vec![HirExpr::Lit(HirLit::I64(value))]);
        let mut out = Vec::new();
        match ty {
            HirType::F64 => out.push(call("__thaw_set_pending_exception_f64", vec![value])),
            HirType::BigInt => out.push(call("__thaw_set_pending_exception_i64", vec![value])),
            HirType::Bool => out.push(call("__thaw_set_pending_exception_bool", vec![value])),
            HirType::Str | HirType::StrLiteral(_) => out.push(tag(4)),
            HirType::Undefined | HirType::Void => out.push(tag(5)),
            HirType::Null => out.push(tag(6)),
            // An Error-family record has no live projection (class instances
            // are excluded), so a catch could not read it. Register a
            // `() -> Json` describer on the record; the catch reads through it
            // lazily, and the record itself (identity) stays the carrier.
            HirType::Object(fields) if matches!(&value, HirExpr::Var(_))
                && fields.iter().any(|(name, _)|
                    name.starts_with("__thaw_class_identity_\u{1e}")
                        && name.rsplit('\u{1f}').next().is_some_and(is_error_family_name)) => {
                let HirExpr::Var(owner) = &value else { unreachable!() };
                let snapshot = self.coerce_to_declared(&HirType::Json, value.clone())?;
                // `catch (e: any)` reads the snapshot: tell it which class it stands for.
                let frame = self.coerce_primitive_to_string(value.clone())?;
                let view = format!("__thaw_error_view_{}", self.next_binding);
                self.next_binding += 1;
                self.scope.insert(view.clone(), HirType::Json);
                let arguments = self.coerce_to_declared(
                    &HirType::Json,
                    HirExpr::ArrayLit(vec![HirExpr::Var(view.clone())]),
                )?;
                let shape = HirExpr::Call(
                    Box::new(HirExpr::Var("callDynamicValueMixedExact".into())),
                    vec![
                        HirExpr::Call(
                            Box::new(HirExpr::Var("getDynamicValue".into())),
                            vec![HirExpr::Lit(HirLit::Str(crate::compiler_helpers::ERROR_VIEW.into()))],
                        ),
                        arguments,
                        HirExpr::ArrayLit(Vec::new()),
                    ],
                );
                let snapshot = HirExpr::Block(vec![
                    HirStmt::Let(view.clone(), HirType::Json, snapshot),
                    HirStmt::Expr(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_json_mark_error_projection".into())),
                        vec![HirExpr::Var(view.clone()), frame],
                    )),
                    HirStmt::Expr(shape),
                    HirStmt::Return(Some(HirExpr::Var(view))),
                ]);
                let describer = HirExpr::Lambda(
                    vec![HirParam { name: owner.clone(), ty: ty.clone() }],
                    Vec::new(), HirType::Json, Box::new(snapshot),
                );
                // The first registered view is the physical layout; a later
                // rethrow through the carrier's empty layout must not become it.
                out.push(call("__thaw_register_native_object_layout", vec![
                    value.clone(), HirExpr::Lit(HirLit::Bool(false)),
                ]));
                out.push(call("__thaw_register_native_exception_describer", vec![value.clone(), describer]));
                if let Some(register) = self.error_owner_props_call(&value, fields)? {
                    out.push(HirStmt::Expr(register));
                }
                out.push(call("__thaw_set_pending_exception_object", vec![value]));
            }
            HirType::Object(fields) => {
                if Self::fixed_object_supports_live_projection(ty) {
                    out.push(HirStmt::Expr(self.retain_full_native_object_projection(
                        value.clone(), fields, false,
                    )?));
                }
                // Like an Error record, let a catch read the object lazily as Json
                // (printing, JSON.stringify); the object itself stays the carrier.
                if let HirExpr::Var(owner) = &value {
                    if let Ok(snapshot) = self.coerce_to_declared(&HirType::Json, value.clone()) {
                        let describer = HirExpr::Lambda(
                            vec![HirParam { name: owner.clone(), ty: ty.clone() }],
                            Vec::new(), HirType::Json, Box::new(snapshot),
                        );
                        out.push(call("__thaw_register_native_exception_describer", vec![value.clone(), describer]));
                    }
                }
                out.push(call("__thaw_set_pending_exception_object", vec![value]));
            }
            HirType::Json | HirType::Dictionary(_) => out.push(call("__thaw_set_pending_exception_json", vec![value])),
            HirType::JsValue => {
                let captured = HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_capture_exception_js_value".into())),
                    vec![value],
                );
                out.push(call("__thaw_set_pending_exception_json", vec![captured]));
            }
            HirType::NativeException => {
                out.push(call("__thaw_set_pending_exception_native_value", vec![value]));
            }
            native if crate::native_exception_tag(native).is_some() => {
                let tag = crate::native_exception_tag(native).unwrap();
                let layout = crate::native_exception_layout_token(native).unwrap();
                out.push(call("__thaw_set_pending_exception_native", vec![
                    value,
                    HirExpr::Lit(HirLit::I64(tag as i64)),
                    HirExpr::Lit(HirLit::Str(layout)),
                ]));
            }
            HirType::Union(members) => {
                if members.is_empty() {
                    return Err("cannot publish provenance for an empty union".into());
                }
                for (index, member) in members.iter().enumerate() {
                    let active = HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(Box::new(value.clone()), members.clone())),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                    );
                    let member_value = HirExpr::UnionValue(
                        Box::new(value.clone()), index, members.clone(),
                    );
                    let arm = self.rejection_provenance_statements(member_value, member)?;
                    out.push(HirStmt::If(active, arm, Vec::new()));
                }
            }
            HirType::Optional(payload) => {
                let none = HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone());
                let present = self.rejection_provenance_statements(
                    HirExpr::OptionalValue(Box::new(value.clone()), payload.as_ref().clone()), payload,
                )?;
                out.push(HirStmt::If(none, vec![tag(5)], present));
            }
            HirType::Nullable(payload) => {
                let none = HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone());
                let present = self.rejection_provenance_statements(
                    HirExpr::NullableValue(Box::new(value.clone()), payload.as_ref().clone()), payload,
                )?;
                out.push(HirStmt::If(none, vec![tag(6)], present));
            }
            HirType::Nullish(payload) => {
                let is_null = HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone());
                let is_undefined = HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone());
                let present = self.rejection_provenance_statements(
                    HirExpr::NullishValue(Box::new(value.clone()), payload.as_ref().clone()), payload,
                )?;
                out.push(HirStmt::If(is_null, vec![tag(6)], vec![HirStmt::If(
                    is_undefined, vec![tag(5)], present,
                )]));
            }
            // The current caught carrier has no member for these distinct
            // native layouts. Do not reinterpret their pointer bits as Object.
            _ => return Err(format!("exception provenance is unavailable for {ty:?}")),
        }
        Ok(out)
    }

    /// Exception transport must not invoke an opaque value's valueOf or
    /// toString. Keep scalar diagnostics useful and use a fixed description
    /// for payloads whose formatting could execute user code.
    pub(crate) fn rejection_display_without_user_coercion(
        &mut self,
        value: HirExpr,
        ty: &HirType,
    ) -> Result<HirExpr, String> {
        match ty {
            HirType::F64 | HirType::I64 | HirType::BigInt | HirType::Bool | HirType::Str
            | HirType::StrLiteral(_) | HirType::Null | HirType::Undefined => {
                self.coerce_primitive_to_string(value)
            }
            HirType::Void => Ok(HirExpr::Lit(HirLit::Str("undefined".into()))),
            HirType::Json | HirType::Dictionary(_) => self.inspect_rejection_value(value),
            // A rethrown JsValue member keeps its real text: capture the exact
            // handle as Json (same as the provenance arm) and inspect it.
            HirType::JsValue => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_console_inspect_text".into())),
                vec![HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_capture_exception_js_value".into())),
                    vec![value],
                )],
            )),
            HirType::Union(members) => {
                let mut result = HirExpr::Lit(HirLit::Str("[exception value]".into()));
                for (index, member) in members.iter().enumerate().rev() {
                    let condition = HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(Box::new(value.clone()), members.clone())),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                    );
                    let member_value = HirExpr::UnionValue(
                        Box::new(value.clone()), index, members.clone(),
                    );
                    let display = self.rejection_display_without_user_coercion(member_value, member)?;
                    result = HirExpr::Conditional(
                        Box::new(condition), Box::new(display), Box::new(result), HirType::Str,
                    );
                }
                Ok(result)
            }
            HirType::Optional(payload) => {
                let is_none = HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone());
                let present = self.rejection_display_without_user_coercion(
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()), payload,
                )?;
                Ok(HirExpr::Conditional(
                    Box::new(is_none),
                    Box::new(HirExpr::Lit(HirLit::Str("undefined".into()))),
                    Box::new(present), HirType::Str,
                ))
            }
            HirType::Nullable(payload) => {
                let is_none = HirExpr::NullableIsNone(Box::new(value.clone()), payload.as_ref().clone());
                let present = self.rejection_display_without_user_coercion(
                    HirExpr::NullableValue(Box::new(value), payload.as_ref().clone()), payload,
                )?;
                Ok(HirExpr::Conditional(
                    Box::new(is_none),
                    Box::new(HirExpr::Lit(HirLit::Str("null".into()))),
                    Box::new(present), HirType::Str,
                ))
            }
            HirType::Nullish(payload) => {
                let is_null = HirExpr::NullishIsNull(Box::new(value.clone()), payload.as_ref().clone());
                let is_undefined = HirExpr::NullishIsUndefined(Box::new(value.clone()), payload.as_ref().clone());
                let present = self.rejection_display_without_user_coercion(
                    HirExpr::NullishValue(Box::new(value), payload.as_ref().clone()), payload,
                )?;
                Ok(HirExpr::Conditional(
                    Box::new(is_null),
                    Box::new(HirExpr::Lit(HirLit::Str("null".into()))),
                    Box::new(HirExpr::Conditional(
                        Box::new(is_undefined),
                        Box::new(HirExpr::Lit(HirLit::Str("undefined".into()))),
                        Box::new(present), HirType::Str,
                    )), HirType::Str,
                ))
            }
            // An uncaught Error record reports `name: message` (own fields,
            // no user code runs).
            HirType::Object(fields) if fields.iter().any(|(name, _)|
                name.starts_with("__thaw_class_identity_\u{1e}")
                    && name.rsplit('\u{1f}').next().is_some_and(is_error_family_name))
                && fields.iter().any(|(name, ty)| name == "message" && *ty == HirType::Str)
                && fields.iter().any(|(name, ty)| name == "name" && *ty == HirType::Str) => {
                let field = |name: &str| HirExpr::PropAccess(
                    Box::new(value.clone()), ty.clone(), name.to_string());
                let concat = |left, right| HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_string_concat".into())), vec![left, right]);
                // Framed like a thrown Error (`\u{1}Name\u{1}message`) so reporters print it as one.
                let framed = concat(HirExpr::Lit(HirLit::Str("\u{1}".into())), field("name"));
                let text = concat(concat(framed, HirExpr::Lit(HirLit::Str("\u{1}".into()))), field("message"));
                // Own props ride in the frame's `\u{5}` bag so the uncaught report prints them like Node.
                match self.error_owner_props_text(&value, fields)? {
                    Some(props) => Ok(concat(text, concat(HirExpr::Lit(HirLit::Str("\u{5}".into())), props))),
                    None => Ok(text),
                }
            }
            // Plain (non-Error) aggregates print like console.log, from the
            // materialized Json copy made at throw time.
            HirType::Object(fields) if !fields.iter().any(|(name, _)|
                name.starts_with("__thaw_class_identity_\u{1e}")
                    && name.rsplit('\u{1f}').next().is_some_and(is_error_family_name)) => {
                self.inspect_rejection_value(value)
            }
            HirType::Array(_) | HirType::Tuple(_) => self.inspect_rejection_value(value),
            _ => Ok(HirExpr::Lit(HirLit::Str("[exception value]".into()))),
        }
    }

    /// Run-time console-style text for a thrown aggregate: convert it to
    /// Json and format it with the same helper `console.log` uses. Falls
    /// back to the fixed placeholder when no Json projection exists.
    fn inspect_rejection_value(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        match self.coerce_to_declared_aliasing(&HirType::Json, value) {
            Ok(json) => Ok(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_console_inspect_text".into())),
                vec![json],
            )),
            Err(_) => Ok(HirExpr::Lit(HirLit::Str("[exception value]".into()))),
        }
    }
    /// The `HirType::JsValue` sibling of `iterator_object_adapter` above --
    /// same job (adapt something following the JS iterator protocol into
    /// thaw's own generator-producer ABI, so `Stmt::ForOf`'s existing
    /// `HirType::Function(...)` recognition and its whole batching/close-
    /// on-exit machinery picks it up unchanged), but for a receiver with
    /// no static shape at all -- real trigger: a real npm class's method
    /// documented `Generator<T>`/`IterableIterator<T>` in its `.d.ts`
    /// (e.g. `lru-cache`'s `LRUCache.keys()`), which thaw-bridge's own
    /// `.d.ts` classifier (unlike `thaw-hir`'s `lower_ts_type`) has no
    /// `Generator`/`IterableIterator` case for at all, so it falls back
    /// to the generic dynamic escape hatch, `HirType::JsValue`.
    ///
    /// Unlike `iterator_object_adapter`, this always succeeds (there's no
    /// static shape to fail to match) and needs `&mut self` (`coerce_to_
    /// declared`, to marshal call arguments into `Json` the same way an
    /// ordinary `.method()` call on a `JsValue` receiver already does --
    /// see `lower_dynamic_value_method_call`, `invocations/dynamic_
    /// values.rs`). `next`/`return`/`throw` are called unconditionally,
    /// with no static existence check possible for a fully dynamic
    /// value: every real `Generator` object -- the only shape a real
    /// `.d.ts` ever declares this way -- is spec-guaranteed to have all
    /// three. A hand-rolled plain iterable *without* `.return`/`.throw`,
    /// reached this dynamically, would throw a dynamic "not a function"
    /// error, but only if the consuming loop exits early.
    pub(in crate::lower) fn dynamic_iterator_adapter(
        &mut self,
        iterator: HirExpr,
        iterator_name: Symbol,
        value_type: HirType,
        capture_completion: bool,
        asynchronous: bool,
        native_json: bool,
    ) -> Result<(HirExpr, HirType), String> {
        let iterator_type = if native_json { HirType::Json } else { HirType::JsValue };
        let result_name = format!("{iterator_name}_result");
        let control = format!("{iterator_name}_control");
        let error = format!("{iterator_name}_error");
        let returns = format!("{iterator_name}_returns");
        let return_request = format!("{iterator_name}_return_request");
        let forced_return = format!("{iterator_name}_forced_return");
        let channel = HirType::Array(Box::new(value_type.clone()));
        let producer_type = generator_function_type(
            asynchronous && !native_json,
            value_type.clone(),
            value_type.clone(),
            HirType::Undefined,
        );
        // `coerce_to_declared` (used below, to marshal `error` into the
        // dynamic `throw()` call's Json argument array) infers its
        // input's type from `self.scope` -- unlike `iterator_object_
        // adapter`'s static `PropAccess`-only construction, which never
        // needs a type lookup at all, so this hand-built producer's own
        // synthetic parameters need registering here first. Restored
        // below: these names are scoped only to this producer's own
        // body, not the surrounding function actually being lowered.
        let saved_scope = self.scope.clone();
        self.scope.insert(iterator_name.clone(), iterator_type.clone());
        self.scope.insert(control.clone(), HirType::I64);
        self.scope.insert(error.clone(), HirType::Str);
        // A native `any` generator (protocol object of closures) is stepped by
        // ordinary Json method calls instead of the JS host helper.
        let native_calls = if native_json {
            let lower_step = |this: &mut Self, method: &str, with_error: bool| {
                let args = if with_error {
                    vec![swc_ecma_ast::ExprOrSpread {
                        spread: None,
                        expr: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                            error.as_str().into(), swc_common::DUMMY_SP))),
                    }]
                } else { Vec::new() };
                this.lower_call(&CallExpr {
                    span: swc_common::DUMMY_SP,
                    ctxt: Default::default(),
                    callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                        span: swc_common::DUMMY_SP,
                        obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                            iterator_name.as_str().into(), swc_common::DUMMY_SP))),
                        prop: MemberProp::Ident(swc_ecma_ast::IdentName::new(
                            method.into(), swc_common::DUMMY_SP)),
                    }))),
                    args,
                    type_args: None,
                })
            };
            Some([
                lower_step(self, "next", false)?,
                lower_step(self, "return", false)?,
                lower_step(self, "throw", true)?,
            ])
        } else { None };
        // The iterator result is an ordinary JS object. Reading it through
        // callDynamicMethod would assimilate a Promise/thenable and snapshot
        // its value before the protocol's done/value property reads.
        // `for await` steps suspend the frame: the step Promise comes back from the host unawaited, the
        // producer awaits it (so native timers and IO run meanwhile) and a second host call reads `done`/`value`.
        let suspending = asynchronous && native_calls.is_none();
        let call_method = |name: &str| if let Some(calls) = &native_calls {
            calls[match name { "next" => 0, "return" => 1, _ => 2 }].clone()
        } else {
            let base = match name { "next" => 0, "return" => 1, "throw" => 2, _ => unreachable!() }
                + if capture_completion { 3 } else { 0 };
            let step = |mode: i64, receiver: HirExpr, function: &str| HirExpr::Call(
                Box::new(HirExpr::Var(function.into())),
                vec![receiver, HirExpr::Lit(HirLit::I64(mode)), HirExpr::Var(error.clone())],
            );
            if suspending {
                let begun = step(base + 12, HirExpr::Var(iterator_name.clone()),
                    "__thaw_dynamic_iterator_step_begin");
                let awaited = HirExpr::AwaitPromise(Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_js_await_handle".into())), vec![begun])),
                    HirType::JsValue);
                step(base + 18, awaited, "__thaw_dynamic_iterator_step_exact")
            } else {
                step(base + if asynchronous { 6 } else { 0 },
                    HirExpr::Var(iterator_name.clone()), "__thaw_dynamic_iterator_step_exact")
            }
        };
        let result_statements = |lowerer: &mut FnLowerer<'_>, name: Symbol, call: HirExpr|
            -> Result<Vec<HirStmt>, String> {
            let result = HirExpr::Var(name.clone());
            let done = HirExpr::JsonAsBool(Box::new(HirExpr::JsonGet(
                Box::new(result.clone()),
                "done".into(),
            )));
            let yielded_value = lowerer.coerce_to_declared(
                &value_type,
                HirExpr::JsonGet(Box::new(result.clone()), "value".into()),
            )?;
            let completed = if capture_completion {
                let completed_value = lowerer.coerce_to_declared(
                    &value_type,
                    HirExpr::JsonGet(Box::new(result), "value".into()),
                )?;
                vec![
                    HirStmt::Expr(HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_array_push".into())),
                        vec![HirExpr::Var(returns.clone()), completed_value],
                    )),
                    HirStmt::Return(Some(HirExpr::ArrayLit(Vec::new()))),
                ]
            } else {
                vec![HirStmt::Return(Some(HirExpr::ArrayLit(Vec::new())))]
            };
            Ok(vec![
                HirStmt::Let(name, HirType::Json, call),
                HirStmt::If(done, completed, Vec::new()),
                HirStmt::Return(Some(HirExpr::ArrayLit(vec![yielded_value]))),
            ])
        };
        let mut producer_body = Vec::new();
        let throw_call = call_method("throw");
        producer_body.push(HirStmt::If(
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Var(control.clone())),
                Box::new(HirExpr::Lit(HirLit::I64(2))),
            ),
            result_statements(self, format!("{result_name}_throw"), throw_call)?,
            Vec::new(),
        ));
        let return_call = call_method("return");
        producer_body.push(HirStmt::If(
            HirExpr::BinOp(
                BinOp::EqEqEq,
                Box::new(HirExpr::Var(control.clone())),
                Box::new(HirExpr::Lit(HirLit::I64(1))),
            ),
            result_statements(self, format!("{result_name}_return"), return_call)?,
            Vec::new(),
        ));
        let next_call = call_method("next");
        producer_body.extend(result_statements(self, result_name, next_call)?);
        let producer = HirExpr::Lambda(
            vec![HirParam {
                name: iterator_name.clone(),
                ty: iterator_type.clone(),
            }],
            vec![
                HirParam {
                    name: control.clone(),
                    ty: HirType::I64,
                },
                HirParam {
                    name: error.clone(),
                    ty: HirType::Str,
                },
                HirParam {
                    name: format!("{iterator_name}_input"),
                    ty: HirType::Undefined,
                },
                HirParam {
                    name: returns,
                    ty: channel.clone(),
                },
                HirParam {
                    name: return_request,
                    ty: channel.clone(),
                },
                HirParam {
                    name: forced_return,
                    ty: channel.clone(),
                },
            ],
            if suspending { HirType::Promise(Box::new(channel.clone())) } else { channel.clone() },
            Box::new(HirExpr::Block(producer_body)),
        );
        self.scope = saved_scope;
        Ok((
            HirExpr::Call(
                Box::new(HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam {
                        name: iterator_name,
                        ty: iterator_type,
                    }],
                    producer_type.clone(),
                    Box::new(HirExpr::Block(vec![HirStmt::Return(Some(producer))])),
                )),
                vec![iterator],
            ),
            producer_type,
        ))
    }

    fn collect_pattern_bindings(pattern: &Pat, names: &mut Vec<String>) {
        match pattern {
            Pat::Ident(binding) => names.push(binding.id.sym.to_string()),
            Pat::Array(array) => {
                for element in array.elems.iter().flatten() {
                    Self::collect_pattern_bindings(element, names);
                }
            }
            Pat::Object(object) => {
                for property in &object.props {
                    match property {
                        ObjectPatProp::KeyValue(property) => {
                            Self::collect_pattern_bindings(&property.value, names)
                        }
                        ObjectPatProp::Assign(property) => {
                            names.push(property.key.id.sym.to_string())
                        }
                        ObjectPatProp::Rest(rest) => {
                            Self::collect_pattern_bindings(&rest.arg, names)
                        }
                    }
                }
            }
            Pat::Assign(assignment) => {
                Self::collect_pattern_bindings(&assignment.left, names)
            }
            Pat::Rest(rest) => Self::collect_pattern_bindings(&rest.arg, names),
            Pat::Expr(_) | Pat::Invalid(_) => {}
        }
    }

    #[allow(clippy::borrowed_box)]
    fn loop_closure_references(
        stmt: &Stmt,
        test: Option<&Box<Expr>>,
        update: Option<&Box<Expr>>,
        name: &str,
    ) -> bool {
        struct Finder<'a> {
            name: &'a str,
            closure_depth: usize,
            found: bool,
        }

        impl Visit for Finder<'_> {
            fn visit_arrow_expr(&mut self, arrow: &swc_ecma_ast::ArrowExpr) {
                self.closure_depth += 1;
                arrow.visit_children_with(self);
                self.closure_depth -= 1;
            }

            fn visit_function(&mut self, function: &swc_ecma_ast::Function) {
                self.closure_depth += 1;
                function.visit_children_with(self);
                self.closure_depth -= 1;
            }

            fn visit_ident(&mut self, identifier: &swc_ecma_ast::Ident) {
                self.found |= self.closure_depth > 0 && identifier.sym == self.name;
            }
        }

        let mut finder = Finder {
            name,
            closure_depth: 0,
            found: false,
        };
        stmt.visit_with(&mut finder);
        if let Some(test) = test {
            test.visit_with(&mut finder);
        }
        if let Some(update) = update {
            update.visit_with(&mut finder);
        }
        finder.found
    }

    /// Lowers a control-flow condition (`if`/`while`/`do`/`for`) with the
    /// same truthiness coercion JS itself applies there -- any value is
    /// a valid condition, not just a literal `boolean` (`truthiness_expr`
    /// already backs `!x`, `Boolean(x)`, and `console.assert(x)`; these
    /// four control-flow conditions just never routed through it, always
    /// requiring an exact `Bool` instead). Real example: `if (result.
    /// success)` against a dynamic-call result's own `Json`-typed
    /// `.success` field (`schema.safeParse(...).success`, real zod) --
    /// used to fail outright ("if condition has type Json, expected
    /// Bool") even though the exact same value printed or compared fine.
    fn lower_condition_expr(&mut self, expr: &Expr) -> Result<HirExpr, String> {
        let cond = self.lower_expr(expr)?;
        let cond = self.lower_primitive_array_operand(cond)?;
        let ty = self.infer_expr_type(&cond)?;
        self.truthiness_expr(cond, &ty)
    }

    fn lower_generator_yield_emission(
        &mut self,
        yield_expr: &swc_ecma_ast::YieldExpr,
        values: &str,
        element: &HirType,
        input: &str,
        returns: &str,
    ) -> Result<GeneratorYieldEmission, String> {
        if yield_expr.delegate {
            let value = yield_expr
                .arg
                .as_ref()
                .ok_or("generator `yield*` requires a value")?;
            let expected_array_type = HirType::Array(Box::new(element.clone()));
            let source = value.as_ref();
            let mut value = self.lower_expr(source)?;
            let mut value_type = self.infer_expr_type(&value)?;
            if let HirType::Union(members) = &value_type {
                if members.iter().all(|member| matches!(member, HirType::Array(_))) {
                    (value, value_type) = self.lower_union_array_sequence(value, members)?;
                }
            }
            if value_type == HirType::Str && matches!(element, HirType::Str | HirType::Dynamic) {
                return Ok((
                    vec![HirStmt::Expr(HirExpr::Assign(
                        values.into(),
                        Box::new(HirExpr::ArrayConcat(
                            vec![
                                HirExpr::Var(values.into()),
                                HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_string_to_array".into())),
                                    vec![value],
                                ),
                            ],
                            HirType::Str,
                        )),
                    ))],
                    Some((HirExpr::Lit(HirLit::Undefined), HirType::Undefined)),
                ));
            }
            if let HirType::Array(actual_element) = &value_type {
                if element == &HirType::Dynamic || actual_element.as_ref() == element {
                    let concat_element = actual_element.as_ref().clone();
                    return Ok((
                        vec![HirStmt::Expr(HirExpr::Assign(
                            values.into(),
                            Box::new(HirExpr::ArrayConcat(
                                vec![HirExpr::Var(values.into()), value],
                                concat_element,
                            )),
                        ))],
                        Some((HirExpr::Lit(HirLit::Undefined), HirType::Undefined)),
                    ));
                }
            }
            // An array of a union member (`yield* [1, 2]` in a generator that
            // also yields strings) widens element-wise to the generator's type.
            if matches!(&value_type, HirType::Array(actual)
                if matches!(element, HirType::Union(members) if members.contains(actual)))
            {
                value = HirExpr::JsonAsNative(
                    Box::new(self.coerce_to_declared(&HirType::Json, value)?),
                    expected_array_type.clone(),
                );
                value_type = expected_array_type.clone();
            }
            if value_type == expected_array_type {
                return Ok((
                    vec![HirStmt::Expr(HirExpr::Assign(
                        values.into(),
                        Box::new(HirExpr::ArrayConcat(
                            vec![HirExpr::Var(values.into()), value],
                            element.clone(),
                        )),
                    ))],
                    Some((HirExpr::Lit(HirLit::Undefined), HirType::Undefined)),
                ));
            }
            if matches!(value_type, HirType::Object(_)) {
                let iterator = Expr::Call(CallExpr {
                    span: swc_common::DUMMY_SP,
                    ctxt: Default::default(),
                    callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                        span: swc_common::DUMMY_SP,
                        obj: Box::new(source.clone()),
                        prop: MemberProp::Ident(swc_ecma_ast::IdentName::new(
                            "__thaw_symbol_iterator".into(),
                            swc_common::DUMMY_SP,
                        )),
                    }))),
                    args: Vec::new(),
                    type_args: None,
                });
                value = self.lower_expr(&iterator)?;
                value_type = self.infer_expr_type(&value)?;
            }
            if matches!(value_type, HirType::Object(_)) {
                let name = format!("__thaw_iterator_{}", self.next_binding);
                self.next_binding += 1;
                if let Some((producer, producer_type)) =
                    iterator_object_adapter(self, value.clone(), &value_type, name, true)
                {
                    value = producer;
                    value_type = producer_type;
                }
            } else if value_type == HirType::Json {
                // An `any` generator: step its next/return/throw closures.
                let name = format!("__thaw_iterator_{}", self.next_binding);
                self.next_binding += 1;
                let (producer, producer_type) =
                    self.dynamic_iterator_adapter(value, name, element.clone(), true, false, true)?;
                value = producer;
                value_type = producer_type;
            } else if value_type == HirType::JsValue {
                let iterator = HirExpr::Call(
                    Box::new(HirExpr::Var(crate::compiler_helpers::TO_ITERATOR_EXACT.into())),
                    vec![value],
                );
                let name = format!("__thaw_iterator_{}", self.next_binding);
                self.next_binding += 1;
                let (producer, producer_type) =
                    self.dynamic_iterator_adapter(iterator, name, element.clone(), true, false, false)?;
                value = producer;
                value_type = producer_type;
            }
            let HirType::Function(params, result) = &value_type else {
                return Err(format!(
                    "`yield*` requires an array or generator, got {value_type:?}"
                ));
            };
            let [
                HirType::I64,
                HirType::Json,
                input_type,
                return_channel @ HirType::Array(return_type),
                HirType::Array(_return_request),
                HirType::Array(_forced_return),
            ] = params.as_slice()
            else {
                return Err(format!("`yield*` requires a generator, got {value_type:?}"));
            };
            let generated = match result.as_ref() {
                HirType::Array(_) => result.as_ref(),
                HirType::Promise(generated) => generated.as_ref(),
                _ => result.as_ref(),
            };
            let HirType::Array(delegate_element) = generated else {
                return Err(format!("`yield*` requires a generator, got {value_type:?}"));
            };
            let array_type = HirType::Array(Box::new(delegate_element.as_ref().clone()));
            let async_delegate = matches!(result.as_ref(), HirType::Promise(inner) if inner.as_ref() == &array_type);
            let widened_delegate = !async_delegate
                && matches!(element, HirType::Union(members) if members.contains(delegate_element.as_ref()));
            if element != &HirType::Dynamic
                && !widened_delegate
                && result.as_ref() != &expected_array_type
                && !matches!(result.as_ref(), HirType::Promise(inner) if inner.as_ref() == &expected_array_type)
            {
                return Err(format!(
                    "delegated generator yields {:?}, expected {element:?}",
                    result.as_ref()
                ));
            }
            if async_delegate
                && !matches!(
                    &self.ret_type,
                    HirType::Function(_, result)
                        if matches!(result.as_ref(), HirType::Promise(_))
                )
            {
                return Err("a synchronous generator cannot delegate to an async generator".into());
            }
            let input = if input_type == &HirType::Undefined {
                HirExpr::Lit(HirLit::Undefined)
            } else {
                self.coerce_to_declared(input_type, HirExpr::Var(input.into()))?
            };
            // The delegate's error channel is typed by the producer; a string
            // channel (user iterator protocol) receives the converted text.
            // The thrown-value binding is typed `Json` for the duration of this
            // conversion only; leaving it in scope would make it a closure capture.
            self.scope.insert("__thaw_generator_error".into(), HirType::Json);
            // The thrown value is in scope only while converting it to the producer's
            // error channel: leaving it registered would make it a closure capture.
            self.scope.insert("__thaw_generator_error".into(), HirType::Json);
            let error_channel = if params[1] == HirType::Str {
                self.coerce_primitive_to_string(HirExpr::Var("__thaw_generator_error".into()))
            } else {
                self.coerce_to_declared(&params[1].clone(), HirExpr::Var("__thaw_generator_error".into()))
            };
            self.scope.remove("__thaw_generator_error");
            let error_channel = error_channel?;
            let producer = format!("__thaw_yield_delegate_{}", self.next_binding);
            self.next_binding += 1;
            let chunk = format!("__thaw_yield_delegate_chunk_{}", self.next_binding);
            self.next_binding += 1;
            let completion = format!("__thaw_yield_delegate_return_{}", self.next_binding);
            self.next_binding += 1;
            let returning = format!("__thaw_yield_delegate_returning_{}", self.next_binding);
            self.next_binding += 1;
            let producer_array = HirType::Array(Box::new(value_type.clone()));
            self.scope.insert(producer.clone(), producer_array.clone());
            self.scope.insert(chunk.clone(), array_type.clone());
            self.scope
                .insert(completion.clone(), return_channel.clone());
            self.scope.insert(returning.clone(), HirType::Bool);
            let fallback = generator_placeholder(return_type).ok_or_else(|| {
                format!("generator return type {return_type:?} has no default value")
            })?;
            let completed = HirExpr::Conditional(
                Box::new(HirExpr::BinOp(
                    BinOp::Gt,
                    Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                        completion.clone(),
                    )))),
                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                )),
                Box::new(HirExpr::Call(
                    Box::new(HirExpr::Var("__thaw_array_shift".into())),
                    vec![HirExpr::Var(completion.clone())],
                )),
                Box::new(fallback),
                return_type.as_ref().clone(),
            );
            return Ok((vec![
                HirStmt::Let(producer.clone(), producer_array, HirExpr::ArrayLit(vec![value])),
                HirStmt::Let(
                    completion.clone(),
                    return_channel.clone(),
                    HirExpr::ArrayLit(Vec::new()),
                ),
                HirStmt::Let(
                    returning.clone(),
                    HirType::Bool,
                    HirExpr::Lit(HirLit::Bool(false)),
                ),
                HirStmt::While(
                    HirExpr::Lit(HirLit::Bool(true)),
                    vec![
                        HirStmt::Let(
                            chunk.clone(),
                            array_type.clone(),
                            if async_delegate {
                                HirExpr::AwaitPromise(
                                    Box::new(HirExpr::Call(
                                        Box::new(HirExpr::TypedIndex(
                                            Box::new(HirExpr::Var(producer)),
                                            Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                            value_type.clone(),
                                        )),
                                        vec![
                                            HirExpr::Var("__thaw_generator_control".into()),
                                            error_channel.clone(),
                                            input.clone(),
                                            HirExpr::Var(completion.clone()),
                                            HirExpr::Var(
                                                "__thaw_generator_return_request".into(),
                                            ),
                                            HirExpr::Var(
                                                "__thaw_generator_forced_return".into(),
                                            ),
                                        ],
                                    )),
                                    array_type.clone(),
                                )
                            } else {
                                HirExpr::Call(
                                Box::new(HirExpr::TypedIndex(
                                    Box::new(HirExpr::Var(producer)),
                                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                    value_type.clone(),
                                )),
                                vec![
                                    HirExpr::Var("__thaw_generator_control".into()),
                                    error_channel.clone(),
                                    input.clone(),
                                    HirExpr::Var(completion.clone()),
                                    HirExpr::Var("__thaw_generator_return_request".into()),
                                    HirExpr::Var("__thaw_generator_forced_return".into()),
                                ],
                                )
                            },
                        ),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Var("__thaw_generator_control".into())),
                                Box::new(HirExpr::Lit(HirLit::I64(1))),
                            ),
                            vec![HirStmt::Expr(HirExpr::Assign(
                                returning.clone(),
                                Box::new(HirExpr::Lit(HirLit::Bool(true))),
                            ))],
                            Vec::new(),
                        ),
                        HirStmt::Expr(HirExpr::Assign(
                            "__thaw_generator_control".into(),
                            Box::new(HirExpr::Lit(HirLit::I64(0))),
                        )),
                        HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                                    chunk.clone(),
                                )))),
                                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                            ),
                            vec![
                                HirStmt::If(
                                    HirExpr::Var(returning.clone()),
                                    vec![
                                        HirStmt::If(
                                            HirExpr::BinOp(
                                                BinOp::Gt,
                                                Box::new(HirExpr::ArrayLen(Box::new(
                                                    HirExpr::Var(completion.clone()),
                                                ))),
                                                Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                            ),
                                            vec![HirStmt::Expr(HirExpr::Call(
                                                Box::new(HirExpr::Var(
                                                    "__thaw_array_push".into(),
                                                )),
                                                vec![
                                                    HirExpr::Var(returns.into()),
                                                    HirExpr::Call(
                                                        Box::new(HirExpr::Var(
                                                            "__thaw_array_shift".into(),
                                                        )),
                                                        vec![HirExpr::Var(completion.clone())],
                                                    ),
                                                ],
                                            ))],
                                            Vec::new(),
                                        ),
                                        HirStmt::Expr(HirExpr::Assign(
                                            "__thaw_generator_control".into(),
                                            Box::new(HirExpr::Lit(HirLit::I64(1))),
                                        )),
                                    ],
                                    Vec::new(),
                                ),
                                HirStmt::Break,
                            ],
                            Vec::new(),
                        ),
                        HirStmt::Expr(HirExpr::Assign(
                            values.into(),
                            Box::new(HirExpr::ArrayConcat(
                                vec![
                                    HirExpr::Var(values.into()),
                                    if widened_delegate {
                                        HirExpr::JsonAsNative(
                                            Box::new(self.coerce_to_declared(
                                                &HirType::Json,
                                                HirExpr::Var(chunk.clone()),
                                            )?),
                                            expected_array_type.clone(),
                                        )
                                    } else {
                                        HirExpr::Var(chunk.clone())
                                    },
                                ],
                                if widened_delegate {
                                    element.clone()
                                } else {
                                    delegate_element.as_ref().clone()
                                },
                            )),
                        )),
                        HirStmt::Expr(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_array_shift".into())),
                            vec![HirExpr::Var(chunk)],
                        )),
                    ],
                ),
            ], Some((completed, return_type.as_ref().clone()))));
        }
        let value = match &yield_expr.arg {
            Some(value) => self.lower_expr_with_expected_type(value, Some(element))?,
            None => HirExpr::Lit(HirLit::Undefined),
        };
        let value = self.coerce_to_declared(element, value)?;
        Ok((
            vec![HirStmt::Expr(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_array_push".into())),
                vec![HirExpr::Var(values.into()), value],
            ))],
            None,
        ))
    }

    fn bind_generator_assignment_reference(
        &mut self,
        statements: &mut Vec<HirStmt>,
        value: HirExpr,
    ) -> Result<HirExpr, String> {
        let ty = self.infer_expr_type(&value)?;
        let name = format!("__thaw_generator_reference_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), ty.clone());
        statements.push(HirStmt::Let(name.clone(), ty, value));
        Ok(HirExpr::Var(name))
    }

    #[allow(clippy::type_complexity)]
    fn lower_generator_class_setter_assignment(
        &mut self,
        target: &AssignTarget,
        value: HirExpr,
    ) -> Result<Option<(Vec<HirStmt>, Vec<HirStmt>)>, String> {
        if let AssignTarget::Simple(SimpleAssignTarget::SuperProp(member)) = target {
            let (_, base_type, base_name) = self.super_initializer.clone()
                .ok_or("`super` property assignment is only valid in a derived class")?;
            let property = super_property_name(&member.prop)?;
            let owner = if self.class_static_context {
                base_name
            } else {
                let Some(owner) = self.class_super_instance_accessor_owner(&base_type, &property)
                else { return Ok(None) };
                owner
            };
            let symbol = class_setter_symbol(&owner, &property, self.class_static_context);
            if self.signatures.get(&symbol)
                .filter(|signature| self.class_static_context
                    || signature.accessor_owner.as_deref() == Some(owner.as_str()))
                .is_none() {
                if self.signatures.contains_key(&class_getter_symbol(
                    &owner, &property, self.class_static_context,
                )) {
                    return Err(format!("cannot assign to readonly super accessor `{owner}.{property}`"));
                }
                return Ok(None);
            }
            let write = if self.class_static_context {
                self.call_class_static_setter(symbol, value)?
            } else {
                self.call_class_instance_setter(
                    &owner, None, symbol, HirExpr::Var(self.resolve_binding("this")), value,
                )?
            };
            return Ok(Some((Vec::new(), vec![HirStmt::Expr(write)])));
        }
        let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = target else {
            return Ok(None);
        };
        let Some(property) = member_property_name(&member.prop) else {
            return Ok(None);
        };
        if let Expr::Ident(receiver) = member.obj.as_ref() {
            let static_symbol = class_setter_symbol(receiver.sym.as_ref(), &property, true);
            if self.is_unshadowed_class_identifier(receiver.sym.as_ref()) {
                if self.signatures.contains_key(&static_symbol) {
                    let write = self.call_class_static_setter(static_symbol, value)?;
                    return Ok(Some((Vec::new(), vec![HirStmt::Expr(write)])));
                }
                if self.scope.contains_key(&class_static_field_symbol(receiver.sym.as_ref(), &property)) {
                    return Ok(None);
                }
            }
        }
        if matches!(member.obj.as_ref(), Expr::This(_)) && self.class_static_context {
            let class = self.class_context.as_deref()
                .expect("static setter retains its class context");
            let symbol = class_setter_symbol(class, &property, true);
            if self.signatures.contains_key(&symbol) {
                let write = self.call_class_static_setter(symbol, value)?;
                return Ok(Some((Vec::new(), vec![HirStmt::Expr(write)])));
            }
            if self.scope.contains_key(&class_static_field_symbol(class, &property)) {
                return Ok(None);
            }
        }
        let receiver = self.lower_expr(&member.obj)?;
        let receiver_type = self.infer_expr_type(&receiver)?;
        let Some(owner) = self.class_instance_accessor_owner(&receiver_type, &property)
        else {
            // Reuse the already lowered receiver in the generic target path.
            // Lowering a call twice can consume its expected-return hint.
            let target = self.lower_member_target_from_receiver(member, receiver, receiver_type)?;
            return Ok(Some(self.lower_generator_resume_target(target, value)?));
        };
        let symbol = class_setter_symbol(&owner, &property, false);
        self.signatures.get(&symbol)
            .filter(|signature| signature.accessor_owner.as_deref() == Some(owner.as_str()))
            .ok_or_else(|| format!("cannot assign to readonly instance accessor `{owner}.{property}`"))?;
        let mut before_yield = Vec::new();
        let receiver = self.bind_generator_assignment_reference(
            &mut before_yield, receiver,
        )?;
        let write = self.call_class_instance_setter(&owner, Some(&property), symbol, receiver, value)?;
        Ok(Some((before_yield, vec![HirStmt::Expr(write)])))
    }

    fn lower_generator_resume_assignment(
        &mut self,
        target: &AssignTarget,
        value: HirExpr,
    ) -> Result<(Vec<HirStmt>, Vec<HirStmt>), String> {
        if let AssignTarget::Pat(pattern) = target {
            let pattern = match pattern {
                swc_ecma_ast::AssignTargetPat::Array(pattern) => Pat::Array(pattern.clone()),
                swc_ecma_ast::AssignTargetPat::Object(pattern) => Pat::Object(pattern.clone()),
                swc_ecma_ast::AssignTargetPat::Invalid(_) => {
                    return Err("invalid generator destructuring assignment target".into())
                }
            };
            let ty = self.infer_expr_type(&value)?;
            let temporary = format!("__thaw_generator_resume_{}", self.next_binding);
            self.next_binding += 1;
            self.scope.insert(temporary.clone(), ty.clone());
            let mut statements = vec![HirStmt::Let(
                temporary.clone(),
                ty.clone(),
                value,
            )];
            self.lower_assignment_pattern(
                &pattern,
                HirExpr::Var(temporary),
                &ty,
                &mut statements,
            )?;
            return Ok((Vec::new(), statements));
        }

        if let Some(class_setter) =
            self.lower_generator_class_setter_assignment(target, value.clone())?
        {
            return Ok(class_setter);
        }

        let target = self.lower_assign_target(target)?;
        self.lower_generator_resume_target(target, value)
    }

    fn lower_generator_resume_target(
        &mut self,
        target: Target,
        value: HirExpr,
    ) -> Result<(Vec<HirStmt>, Vec<HirStmt>), String> {
        // A property assignment resolves its receiver and computed key before
        // evaluating the RHS. The suspended `yield` is the RHS here, so keep
        // that reference across the suspension instead of reevaluating it on
        // resume. A variable target has no reference expression to capture.
        let mut before_yield = Vec::new();
        let target = match target {
            Target::Var(name) => Target::Var(name),
            Target::Prop(object, ty, field) => Target::Prop(
                self.bind_generator_assignment_reference(&mut before_yield, object)?,
                ty,
                field,
            ),
            Target::Index(object, key) => Target::Index(
                self.bind_generator_assignment_reference(&mut before_yield, object)?,
                Box::new(self.bind_generator_assignment_reference(&mut before_yield, *key)?),
            ),
            Target::Dictionary(object, key, element) => Target::Dictionary(
                self.bind_generator_assignment_reference(&mut before_yield, object)?,
                Box::new(self.bind_generator_assignment_reference(&mut before_yield, *key)?),
                element,
            ),
            Target::JsonIndex(object, key) => Target::JsonIndex(
                self.bind_generator_assignment_reference(&mut before_yield, object)?,
                Box::new(self.bind_generator_assignment_reference(&mut before_yield, *key)?),
            ),
            Target::DynamicProperty(object, key) => Target::DynamicProperty(
                self.bind_generator_assignment_reference(&mut before_yield, object)?,
                Box::new(self.bind_generator_assignment_reference(&mut before_yield, *key)?),
            ),
            Target::ErrorProp(..) => {
                return Err("`yield` assigned to an Error property is not supported yet".into())
            }
        };
        if let Target::Var(name) = &target {
            if self.immutable_bindings.contains(name) {
                return Err(format!("cannot assign to constant `{name}`"));
            }
        }
        if let Target::Prop(_, HirType::Object(fields), field) = &target {
            if fields.iter().any(|(name, _)| name == &format!("__thaw_setter_{field}")) {
                return Ok((before_yield, vec![HirStmt::Expr(
                    self.lower_assignment_target_write(target, value)?,
                )]));
            }
        }
        let value = match &target {
            Target::Var(name) => match self.scope.get(name).cloned() {
                Some(ty) => self.coerce_to_declared_aliasing(&ty, value)?,
                None => value,
            },
            Target::Prop(_, HirType::Object(fields), field) => {
                let ty = fields
                    .iter()
                    .find(|(name, _)| name == field)
                    .map(|(_, ty)| ty.clone())
                    .ok_or_else(|| format!("object has no field `{field}`"))?;
                self.coerce_to_declared(&ty, value)?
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
                self.coerce_to_declared(&HirType::Json, value)?
            }
            Target::DynamicProperty(object, key) => {
                let value = self.coerce_to_declared(&HirType::Json, value)?;
                return Ok((before_yield, vec![HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var("setDynamicPropertyJson".into())),
                    vec![object.clone(), key.as_ref().clone(), value],
                ))]));
            }
            Target::Prop(_, other, field) => {
                return Err(format!(
                    "cannot assign to field `{field}` on value of type {other:?}"
                ))
            }
            Target::ErrorProp(..) => unreachable!("rejected while binding the yield reference"),
        };
        if let Target::Var(name) = &target {
            self.record_binding_write(name);
        }
        Ok((before_yield, vec![HirStmt::Expr(
            self.lower_assignment_target_write(target, value)?,
        )]))
    }

    fn lower_stmt_seq(&mut self, stmt: &Stmt) -> Result<Vec<HirStmt>, String> {
        match stmt {
            // Empty statements have no runtime effect. `debugger` only has an
            // observable effect when a JavaScript debugger is attached; a
            // native Thaw executable therefore treats it as a no-op.
            Stmt::Empty(_) | Stmt::Debugger(_) => Ok(Vec::new()),
            Stmt::Return(ret) => {
                if let Some((values, _, _, _, returns, return_type)) =
                    self.generator_yields.clone()
                {
                    let mut statements = Vec::new();
                    if let Some(value) = &ret.arg {
                        let value =
                            self.lower_expr_with_expected_type(value, Some(&return_type))?;
                        let value = self.coerce_to_declared(&return_type, value)?;
                        statements.push(HirStmt::Expr(HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_array_push".into())),
                            vec![HirExpr::Var(returns), value],
                        )));
                    }
                    statements.push(HirStmt::Return(Some(HirExpr::Var(values))));
                    return Ok(statements);
                }
                if let Some(arg) = &ret.arg {
                    if self.expression_never_returns(arg) {
                        let call = self.lower_expr(arg)?;
                        return Ok(vec![
                            HirStmt::Expr(call),
                            HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                                "a function declared as `never` returned".into(),
                            ))),
                        ]);
                    }
                }
                let value = match &ret.arg {
                    Some(arg) => {
                        // Hint the declared return type through, mirroring
                        // `lower_expr_with_expected_type`'s other sink
                        // points (a `let`/`const` annotation, `await`) --
                        // without it, `return c.text(...)` inside an arrow
                        // typed `(c: JsValue): JsValue => ...` (real hono
                        // handler) lowered its dynamic method call with no
                        // hint at all, defaulting to the untyped/JSON
                        // dispatch and silently snapshotting the live
                        // `Response` into JSON instead of returning it live.
                        let ret_type = self.ret_type.clone();
                        if let Some(source) = self.source_ret_type.clone().filter(|source| *source != ret_type) {
                            self.validate_storage_source(arg, &source)?;
                        }
                        // A function literal returned where a function type is declared keeps that
                        // type's exact result (`(): () => Error`), as a stored initializer does.
                        let literal_for_function_type = matches!(arg.as_ref(), Expr::Arrow(_) | Expr::Fn(_))
                            && matches!(ret_type, HirType::Function(..));
                        self.stored_arrow_initializer |= literal_for_function_type;
                        let value = self.lower_expr_with_expected_type(arg, Some(&ret_type));
                        if literal_for_function_type {
                            self.stored_arrow_initializer = false;
                        }
                        let value = value?;
                        // `return voidCall()` in a function whose result is inferred is `voidCall(); return;`,
                        // so it does not mix with the other paths' bare/implicit returns.
                        if ret_type == HirType::Dynamic && self.infer_expr_type(&value)? == HirType::Void {
                            return Ok(vec![HirStmt::Expr(value), HirStmt::Return(None)]);
                        }
                        // An async function with an inferred result adopts a returned
                        // promise (`return p` behaves as `return await p`).
                        if self.async_return && ret_type == HirType::Dynamic {
                            if let HirType::Promise(inner) = self.infer_expr_type(&value)? {
                                let inner = *inner;
                                let awaited = HirExpr::AwaitPromise(Box::new(value), inner.clone());
                                return Ok(if inner == HirType::Void {
                                    vec![HirStmt::Expr(awaited), HirStmt::Return(None)]
                                } else {
                                    vec![HirStmt::Return(Some(awaited))]
                                });
                            }
                        }
                        if self.ret_type == HirType::Void {
                            let value_type = self.infer_expr_type(&value)?;
                            // `return promise` of a `Promise<void>` from an async function
                            // settles after the promise does (as `return await promise`).
                            if self.async_return
                                && matches!(&value_type, HirType::Promise(inner) if **inner == HirType::Void)
                            {
                                return Ok(vec![
                                    HirStmt::Expr(HirExpr::AwaitPromise(Box::new(value), HirType::Void)),
                                    HirStmt::Return(None),
                                ]);
                            }
                            // `return voidCall()` is `voidCall(); return;`, so it does not mix with bare returns.
                            return Ok(vec![
                                HirStmt::Expr(value),
                                HirStmt::Return(None),
                            ]);
                        } else {
                            // A `for...of` element of an array that may be sparse reads as
                            // `Optional<T>`; a native `number`/`string` return takes it the
                            // way a call argument does (`undefined` becomes NaN / "undefined").
                            // ponytail: a declared `T | undefined` parameter stays a type
                            // error (checked via `strict_nullable_bindings`); a local with
                            // an explicit `T | undefined` annotation is not distinguished
                            // from a sparse for-of element yet.
                            // `return promise` from an `async` function settles with the
                            // promise's value (as `return await promise`).
                            // A promise of a sparse-array element (`Promise<number | undefined>`,
                            // e.g. `return Promise.resolve(x)` for a `for...of` element) settles
                            // the same way; the Optional is then coerced like any other return.
                            let value = match self.infer_expr_type(&value)? {
                                HirType::Promise(inner)
                                    if *inner != HirType::Void
                                        && (*inner == self.ret_type
                                            || matches!(inner.as_ref(), HirType::Optional(t)
                                                if **t == self.ret_type)) =>
                                {
                                    HirExpr::AwaitPromise(Box::new(value), *inner)
                                }
                                _ => value,
                            };
                            let strict = matches!(&value, HirExpr::Var(name)
                                if self.strict_nullable_bindings.contains(name));
                            let ret_type = self.ret_type.clone();
                            let value = self.coerce_user_value(&ret_type, value, ret.span.lo)?;
                            Some(if strict {
                                self.coerce_to_declared(&ret_type, value)?
                            } else {
                                self.coerce_primitive_array_argument_aliasing(value, &ret_type)?
                            })
                        }
                    }
                    // `return;` in an `any`-returning function yields `undefined`.
                    None if self.ret_type == HirType::Json => {
                        Some(self.coerce_to_declared(&HirType::Json, HirExpr::Lit(HirLit::Undefined))?)
                    }
                    None => {
                        if !matches!(
                            self.ret_type,
                            HirType::Void | HirType::Dynamic | HirType::JsValue
                        ) {
                            return Err(format!(
                                "bare `return` is not valid for return type {:?}",
                                self.ret_type
                            ));
                        }
                        None
                    }
                };
                // `return await <JsValue>` (possibly coerced): the await suspends the frame, so it is bound to a
                // temporary first, like `const t = await x; return t`, which the frame planner handles.
                if let Some(value) = value {
                    let name = format!("__thaw_return_await_{}", self.next_binding);
                    let (hoisted, value) = hoist_js_await(value, &name);
                    if let Some(awaited) = hoisted {
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), HirType::JsValue);
                        return Ok(vec![
                            HirStmt::Let(name.as_str().into(), HirType::JsValue, awaited),
                            HirStmt::Return(Some(value)),
                        ]);
                    }
                    return Ok(vec![HirStmt::Return(Some(value))]);
                }
                Ok(vec![HirStmt::Return(value)])
            }
            Stmt::Expr(expr_stmt) => {
                // `setTimeout(function again() { ...again... }, 1);`: a recursive named function expression passed
                // as an argument is bound as a block-scoped `const` first, which the recursive-binding path lowers.
                if let Some(rewritten) = recursive_function_argument_block(expr_stmt) {
                    return self.lower_stmt_seq(&rewritten);
                }
                let assignment = match expr_stmt.expr.as_ref() {
                    Expr::Assign(assign) => Some(assign),
                    Expr::Paren(paren) => match paren.expr.as_ref() {
                        Expr::Assign(assign) => Some(assign),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(assign) = assignment {
                    if assign.op == AssignOp::Assign {
                        if let Expr::Yield(yield_expr) = assign.right.as_ref() {
                    let Some((values, element, input, _, returns, _)) =
                        self.generator_yields.clone()
                    else {
                        return Err("`yield` is only valid inside a generator function".into());
                    };
                            let (emission, delegated) = self.lower_generator_yield_emission(
                                yield_expr, &values, &element, &input, &returns,
                            )?;
                            let resumed = delegated
                                .map(|(value, _)| value)
                                .unwrap_or_else(|| HirExpr::Var(input));
                            let (mut statements, resumed_assignment) =
                                self.lower_generator_resume_assignment(&assign.left, resumed)?;
                            // A compiler-selected static-super base is a retained
                            // handle. Its reference survives the yield, and the
                            // generator plan must release it on resume, throw,
                            // return, or cancellation rather than at the yield.
                            let selected_base = statements.iter().find_map(|statement| {
                                let HirStmt::Expr(HirExpr::Assign(name, value)) = statement
                                    else { return None };
                                let HirExpr::Call(callee, _) = value.as_ref() else { return None };
                                matches!(callee.as_ref(), HirExpr::Var(marker)
                                    if marker == "__thaw_track_generator_super_base")
                                    .then_some(name.clone())
                            });
                            let mut continuation = emission;
                            continuation.extend(resumed_assignment);
                            if let Some(base) = selected_base {
                                let cleanup = vec![HirStmt::Expr(HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_release_generator_super_base".into())),
                                    vec![HirExpr::Var(base)],
                                ))];
                                let guarded = self.inject_finally_before_exits(
                                    continuation, &cleanup, false, 1)?;
                                let failure = self.bind_local("__thaw_generator_super_failure", HirType::Str);
                                // Generator cancellation skips ordinary catch
                                // execution. Its plan consults this table to
                                // run the same release before dropping a
                                // suspended selected reference.
                                self.generator_finalizers.insert(failure.clone(), cleanup.clone());
                                let (mut captured, original) = self.capture_finally_throw(
                                    HirExpr::Var(failure.clone()))?;
                                captured.push(HirStmt::Finally(cleanup.clone(), 0));
                                captured.push(HirStmt::Throw(original));
                                statements.push(HirStmt::Try(guarded, failure.clone(), captured, Some(failure)));
                                statements.push(HirStmt::Finally(cleanup, 0));
                            } else {
                                statements.extend(continuation);
                            }
                            return Ok(statements);
                    }
                    }
                }
                if let Expr::Yield(yield_expr) = expr_stmt.expr.as_ref() {
                    let Some((values, element, input, _, returns, _)) =
                        self.generator_yields.clone()
                    else {
                        return Err("`yield` is only valid inside a generator function".into());
                    };
                    return self
                        .lower_generator_yield_emission(
                            yield_expr,
                            &values,
                            &element,
                            &input,
                            &returns,
                        )
                        .map(|(statements, _)| statements);
                }
                let discarded_dynamic_call = |expr: &Expr| {
                    matches!(
                        expr,
                        Expr::Call(call)
                            if matches!(
                                &call.callee,
                                Callee::Expr(callee)
                                    if matches!(
                                        callee.as_ref(),
                                        Expr::Member(member)
                                            if self.infer_member_receiver_type(&member.obj)
                                                == Some(HirType::JsValue)
                                    )
                            )
                    )
                };
                let discarded_dynamic_result = discarded_dynamic_call(&expr_stmt.expr);
                let discarded_dynamic_await = matches!(
                        expr_stmt.expr.as_ref(),
                        Expr::Await(awaited) if discarded_dynamic_call(&awaited.arg)
                    );
                let value = if discarded_dynamic_result {
                    self.lower_expr_with_expected_type(&expr_stmt.expr, Some(&HirType::Dynamic))?
                } else if discarded_dynamic_await {
                    self.lower_expr_with_expected_type(&expr_stmt.expr, Some(&HirType::JsValue))?
                } else {
                    self.lower_expr(&expr_stmt.expr)?
                };
                let value = if matches!(self.infer_expr_type(&value)?, HirType::Promise(_)) {
                    HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_detach_rejection".into())),
                        vec![value],
                    )
                } else {
                    value
                };
                Ok(vec![HirStmt::Expr(value)])
            }
            Stmt::Block(block) => self.lower_scoped_stmts(&block.stmts),
            Stmt::Decl(Decl::Var(var_decl)) => {
                let lowered = self.lower_var_decl(var_decl)?;
                for declarator in &var_decl.decls {
                    if let (Pat::Ident(binding), Some(Expr::Fn(function))) =
                        (&declarator.name, declarator.init.as_deref())
                    {
                        let local = self.resolve_binding(binding.id.sym.as_ref());
                        self.note_declared_function(&function.function, &local);
                    }
                }
                Ok(lowered)
            }
            Stmt::Decl(Decl::Using(using_decl)) => self.lower_using_decl(using_decl),
            // A nested `function name(...) {...}` declaration. Top-level ones
            // are hoisted into the module's function table; an inner one is
            // lowered in place as a local closure, capturing the enclosing
            // scope the same way `let name = function name(...) {...}` does
            // (reusing the recursive/named function-expression path).
            Stmt::Decl(Decl::Fn(fn_decl)) => {
                let name = fn_decl.ident.sym.to_string();
                let expression = swc_ecma_ast::FnExpr {
                    ident: Some(fn_decl.ident.clone()),
                    function: fn_decl.function.clone(),
                };
                // A generic one is a template specialized at each call, like `const f = function <T>..`.
                if fn_decl.function.type_params.is_some() {
                    let sp = fn_decl.function.span;
                    return self.lower_var_decl(&VarDecl {
                        span: sp,
                        ctxt: swc_common::SyntaxContext::empty(),
                        kind: VarDeclKind::Const,
                        declare: false,
                        decls: vec![swc_ecma_ast::VarDeclarator {
                            span: sp,
                            name: Pat::Ident(swc_ecma_ast::BindingIdent { id: fn_decl.ident.clone(), type_ann: None }),
                            init: Some(Box::new(Expr::Fn(expression))),
                            definite: false,
                        }],
                    });
                }
                if let Some((hir_name, ty, value)) =
                    self.lower_recursive_function_expression(&name, &expression, None, false)?
                {
                    self.note_declared_function(&fn_decl.function, &hir_name);
                    return Ok(vec![HirStmt::Let(hir_name, ty, value)]);
                }
                // A declared function is a stored value like `const f = (x: any) => ..`.
                self.stored_arrow_initializer = true;
                let value = self.lower_expr(&Expr::Fn(expression));
                self.stored_arrow_initializer = false;
                let value = value?;
                let ty = self.infer_expr_type(&value)?;
                let hir_name = self.bind_local(&name, ty.clone());
                self.note_declared_function(&fn_decl.function, &hir_name);
                Ok(vec![HirStmt::Let(hir_name, ty, value)])
            }

            Stmt::If(if_stmt) => {
                let narrowing = self.optional_undefined_narrowing(&if_stmt.test);
                let union_narrowing = self.union_narrowing(&if_stmt.test);
                let json_narrowing = self.json_typeof_narrowing(&if_stmt.test);
                let exception_narrowing =
                    self.exception_instanceof_narrowing(&if_stmt.test);
                let condition_versions = self.narrowing_write_versions.clone();
                let cond = self.lower_condition_expr(&if_stmt.test)?;
                let narrowing = narrowing.filter(|(name, _, _, _)| {
                    condition_versions.get(name) == self.narrowing_write_versions.get(name)
                });
                let then_narrowing = narrowing
                    .as_ref()
                    .filter(|(_, _, present, _)| *present)
                    .map(|(name, payload, _, nullable)| {
                        (name.clone(), payload.clone(), *nullable)
                    });
                let else_narrowing = narrowing
                    .as_ref()
                    .filter(|(_, _, present, _)| !*present)
                    .map(|(name, payload, _, nullable)| {
                        (name.clone(), payload.clone(), *nullable)
                    });
                let branch_union = |truth: bool| {
                    union_narrowing.as_ref().map(|(targets, equal, complement)| {
                        targets
                            .iter()
                            .map(|target| UnionNarrowingTarget {
                                name: target.name.clone(),
                                matching: if truth == *equal {
                                    target.matching.clone()
                                } else if !complement {
                                    target.allowed.clone()
                                } else {
                                    target
                                        .allowed
                                        .iter()
                                        .filter(|index| !target.matching.contains(index))
                                        .copied()
                                        .collect()
                                },
                                allowed: target.allowed.clone(),
                                elements: target.elements.clone(),
                            })
                            .collect::<Vec<_>>()
                    })
                };
                let then_union = branch_union(true);
                let else_union = branch_union(false);
                let then_json = json_narrowing.as_ref().and_then(|(name, then_type, _)| {
                    then_type
                        .as_ref()
                        .map(|ty| (name.clone(), ty.clone()))
                });
                let else_json = json_narrowing.as_ref().and_then(|(name, _, else_type)| {
                    else_type
                        .as_ref()
                        .map(|ty| (name.clone(), ty.clone()))
                });
                let saved_narrowings = self.save_narrowings();
                let downcast = self.class_downcast_narrowing(&if_stmt.test)
                    .map(|narrowing| (narrowing.0.clone(), self.begin_class_downcast(&narrowing)));
                let then_branch = self
                    .lower_body_with_union_narrowing(
                        &if_stmt.cons,
                        then_union.as_deref(),
                        then_narrowing.as_ref(),
                        then_json.as_ref(),
                        exception_narrowing.as_ref(),
                    );
                let then_branch = match downcast {
                    Some((source, (_, prelude))) => {
                        self.end_class_downcast(&source);
                        then_branch.map(|mut body| { body.insert(0, prelude); body })
                    }
                    None => then_branch,
                }?;
                self.restore_narrowings_for_sibling(&saved_narrowings);
                let else_branch = match &if_stmt.alt {
                    Some(alt) => self.lower_body_with_union_narrowing(
                        alt,
                        else_union.as_deref(),
                        else_narrowing.as_ref(),
                        else_json.as_ref(),
                            None,
                        )?,
                    None => Vec::new(),
                };
                self.restore_narrowings(saved_narrowings);
                self.last_if_condition_narrowing = narrowing;
                Ok(vec![HirStmt::If(cond, then_branch, else_branch)])
            }

            Stmt::While(while_stmt) => {
                let cond = self.lower_condition_expr(&while_stmt.test)?;
                let body = self.lower_loop_body(&while_stmt.body)?;
                Ok(vec![HirStmt::While(cond, body)])
            }

            Stmt::DoWhile(do_while) => {
                let cond = self.lower_condition_expr(&do_while.test)?;
                let guard = HirStmt::If(cond.clone(), Vec::new(), vec![HirStmt::Break]);
                let mut body = self.lower_loop_body(&do_while.body)?;
                // `do { } while (true)` has no exit test, so the loop only ends by `break`.
                if !matches!(cond, HirExpr::Lit(HirLit::Bool(true))) {
                    body = inject_do_while_guard_before_continue(body, &cond);
                    body.push(guard);
                }
                Ok(vec![HirStmt::While(
                    HirExpr::Lit(HirLit::Bool(true)),
                    body,
                )])
            }

            Stmt::Break(break_stmt) => {
                if let Some(label) = &break_stmt.label {
                    let name = label.sym.as_ref();
                    let (_, target_depth, _) = self
                        .labels
                        .iter()
                        .rev()
                        .find(|(candidate, _, _)| candidate == name)
                        .ok_or_else(|| format!("unknown break label `{name}`"))?;
                    return Ok(vec![HirStmt::BreakDepth(self.loop_depth - target_depth)]);
                }
                let target_depth = *self.source_break_depths.last()
                    .ok_or("`break` used outside a loop or switch")?;
                let depth = self.loop_depth - target_depth;
                Ok(vec![if depth == 0 {
                    HirStmt::Break
                } else {
                    HirStmt::BreakDepth(depth)
                }])
            }

            Stmt::Continue(continue_stmt) => {
                if let Some(label) = &continue_stmt.label {
                    let name = label.sym.as_ref();
                    let (_, target_depth, continuable) = self
                        .labels
                        .iter()
                        .rev()
                        .find(|(candidate, _, _)| candidate == name)
                        .ok_or_else(|| format!("unknown continue label `{name}`"))?;
                    if !continuable {
                        return Err(format!("continue label `{name}` does not name a loop"));
                    }
                    return Ok(vec![HirStmt::ContinueDepth(
                        self.loop_depth - target_depth,
                    )]);
                }
                let target_depth = *self.source_continue_depths.last()
                    .ok_or("`continue` used outside a loop")?;
                let depth = self.loop_depth - target_depth;
                Ok(vec![if depth == 0 {
                    HirStmt::Continue
                } else {
                    HirStmt::ContinueDepth(depth)
                }])
            }

            Stmt::Labeled(labeled) => {
                let name = labeled.label.sym.to_string();
                if self.labels.iter().any(|(candidate, _, _)| candidate == &name) {
                    return Err(format!("duplicate active label `{name}`"));
                }
                let is_loop = Self::stmt_is_iteration(&labeled.body);
                let target_depth = self.loop_depth + 1;
                self.labels.push((name, target_depth, is_loop));
                let lowered = if is_loop {
                    self.lower_stmt_seq(&labeled.body)
                } else {
                    self.loop_depth += 1;
                    let body_result = self.lower_body(&labeled.body);
                    self.loop_depth -= 1;
                    body_result.map(|mut body| {
                        body.push(HirStmt::Break);
                        vec![HirStmt::While(HirExpr::Lit(HirLit::Bool(true)), body)]
                    })
                };
                self.labels.pop();
                lowered
            }

            Stmt::For(for_stmt) => {
                let saved = self.bindings.clone();
                let lowered = (|| -> Result<Vec<HirStmt>, String> {
                    let mut out = Vec::new();
                    if let Some(init) = &for_stmt.init {
                        match init {
                            VarDeclOrExpr::VarDecl(var_decl) => {
                                out.extend(self.lower_var_decl(var_decl)?)
                            }
                            VarDeclOrExpr::Expr(expr) => {
                                out.push(HirStmt::Expr(self.lower_expr(expr)?))
                            }
                        }
                    }

                    let iteration_sources = match &for_stmt.init {
                        Some(VarDeclOrExpr::VarDecl(declaration))
                            if declaration.kind != VarDeclKind::Var =>
                        {
                            let mut names = Vec::new();
                            for declarator in &declaration.decls {
                                Self::collect_pattern_bindings(&declarator.name, &mut names);
                            }
                            names
                                .into_iter()
                                .filter(|name| Self::loop_closure_references(
                                    &for_stmt.body,
                                    for_stmt.test.as_ref(),
                                    for_stmt.update.as_ref(),
                                    name,
                                ))
                                .collect::<Vec<_>>()
                        }
                        _ => Vec::new(),
                    };

                    let loop_bindings = self.bindings.clone();
                    let mut iteration_bindings = Vec::new();
                    for source in iteration_sources {
                        let outer = self.resolve_binding(&source);
                        let ty = self.scope.get(&outer).cloned().ok_or_else(|| {
                            format!("unknown `for` iteration binding `{source}`")
                        })?;
                        let inner = self.bind_for_iteration_local(&source, ty.clone());
                        iteration_bindings.push((outer, inner, ty));
                    }
                    let cond = match &for_stmt.test {
                        Some(test) => self.lower_condition_expr(test)?,
                        None => HirExpr::Lit(HirLit::Bool(true)),
                    };
                    let mut body = self.lower_loop_body(&for_stmt.body)?;
                    let update = for_stmt.update.as_ref().map(|expr| self.lower_expr(expr)).transpose()?;
                    self.bindings = loop_bindings;
                    let prefix = iteration_bindings
                        .iter()
                        .map(|(outer, inner, ty)| {
                            HirStmt::Let(inner.clone(), ty.clone(), HirExpr::Var(outer.clone()))
                        })
                        .collect::<Vec<_>>();
                    let advance = iteration_bindings
                        .iter()
                        .map(|(outer, inner, _)| {
                            HirStmt::Expr(HirExpr::Assign(
                                outer.clone(),
                                Box::new(HirExpr::Var(inner.clone())),
                            ))
                        })
                        .collect::<Vec<_>>();
                    if iteration_bindings.is_empty() {
                        let mut advance = advance;
                        if let Some(update) = update {
                            advance.push(HirStmt::Expr(update));
                        }
                        if !advance.is_empty() {
                            body = inject_for_advance_before_continue(body, &advance);
                            body.extend(advance);
                        }
                        out.push(HirStmt::While(cond, body));
                    } else {
                        // The first environment exists before the first test. Each
                        // following environment is copied from the preceding body's
                        // final values before update, then retained by that test and
                        // body (including closures created in either expression).
                        let first = format!("@@thaw_for_first_{}", self.next_binding);
                        self.next_binding += 1;
                        out.push(HirStmt::Let(first.clone(), HirType::Bool,
                            HirExpr::Lit(HirLit::Bool(true))));
                        let mut next = prefix;
                        let mut update_branch = Vec::new();
                        if let Some(update) = update {
                            update_branch.push(HirStmt::Expr(update));
                        }
                        next.push(HirStmt::If(
                            HirExpr::Var(first.clone()),
                            vec![HirStmt::Expr(HirExpr::Assign(first,
                                Box::new(HirExpr::Lit(HirLit::Bool(false)))))],
                            update_branch,
                        ));
                        next.push(HirStmt::If(cond, Vec::new(), vec![HirStmt::Break]));
                        body = inject_for_advance_before_continue(body, &advance);
                        next.extend(body);
                        next.extend(advance);
                        out.push(HirStmt::While(HirExpr::Lit(HirLit::Bool(true)), next));
                    }
                    Ok(out)
                })();
                self.bindings = saved;
                lowered
            }

            Stmt::ForOf(for_of) => {
                // `for await (const chunk of req)` over a native `http.IncomingMessage`: its body is read
                // synchronously (`__thaw_bodyBytes()`), so iterate the one-chunk (or empty) array of it.
                if let (true, Expr::Ident(request)) = (for_of.is_await, for_of.right.as_ref()) {
                    if matches!(self.peek_type_without_lowering(&for_of.right), Some(HirType::Object(fields))
                        if ["__thaw_bodyBytes", "__thaw_bodyHex", "__thaw_getHeader"].iter().all(|name| fields.iter().any(|(field, _)| field == name)))
                    {
                        let name = request.sym.to_string();
                        let snippet = format!(
                            "const __thaw_chunks = [{name}.__thaw_bodyBytes()].filter((chunk) => chunk.length > 0);"
                        );
                        if let Ok(module) = thaw_parser::parse_typescript(&snippet) {
                            if let Some(ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration)))) = module.body.first() {
                                if let Some(init) = declaration.decls.first().and_then(|d| d.init.clone()) {
                                    let mut rewritten = for_of.clone();
                                    rewritten.is_await = false;
                                    rewritten.right = init;
                                    return self.lower_stmt_seq(&Stmt::ForOf(rewritten));
                                }
                            }
                        }
                    }
                }
                // A `Json` iterable may be a plain array or a live JS object that
                // implements `[Symbol.iterator]()`; only the runtime knows which.
                // Evaluate the iterable once and lower the loop for both cases, picking
                // the live-iterable protocol (`__thaw_to_iterator_exact`, which keeps
                // thrown JS values intact) when the value is a non-array host object.
                // ponytail: the body is lowered twice per `Json` loop, so nested
                // `Json` loops grow 2^depth; hoist the body into a closure if that bites.
                if self.for_of_json_mode.is_none()
                    && self.for_of_prelowered.is_none()
                {
                    let expected = (self.infer_member_receiver_type(&for_of.right)
                        == Some(HirType::JsValue))
                    .then_some(HirType::JsValue);
                    let right = self
                        .lower_expr_with_expected_type(&for_of.right, expected.as_ref())?;
                    if self.infer_expr_type(&right)? == HirType::Json {
                        let source = format!("__thaw_for_of_source_{}", self.next_binding);
                        self.next_binding += 1;
                        let saved_scope = self.scope.clone();
                        self.scope.insert(source.clone(), HirType::Json);
                        let mut branches = Vec::new();
                        for dynamic in [true, false, true] {
                            self.for_of_native_iterator = branches.len() == 2;
                            self.for_of_json_mode = Some(dynamic);
                            self.for_of_prelowered = Some(HirExpr::Var(source.clone()));
                            let lowered = self.lower_stmt_seq(stmt);
                            self.for_of_json_mode = None;
                            self.for_of_prelowered = None;
                            self.for_of_native_iterator = false;
                            branches.push(lowered?);
                        }
                        self.scope = saved_scope;
                        let native_loop = branches.pop().unwrap();
                        let array_loop = branches.pop().unwrap();
                        let live_loop = branches.pop().unwrap();
                        // A value that is neither an array, a string, a live
                        // iterable nor a Map/Set carrier throws, as `for...of` does.
                        let not_iterable = HirStmt::If(
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_json_is_not_iterable".into())),
                                vec![HirExpr::Var(source.clone())],
                            ),
                            vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                                "\u{1}TypeError\u{1}value is not iterable".into(),
                            )))],
                            Vec::new(),
                        );
                        let mut array_loop = array_loop;
                        array_loop.insert(0, not_iterable);
                        return Ok(vec![
                            HirStmt::Let(source.clone(), HirType::Json, right),
                            HirStmt::If(
                                HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_json_is_native_iterator".into())),
                                    vec![HirExpr::Var(source.clone())],
                                ),
                                native_loop,
                                vec![HirStmt::If(
                                    HirExpr::Call(
                                        Box::new(HirExpr::Var("__thaw_json_is_live_iterable".into())),
                                        vec![HirExpr::Var(source)],
                                    ),
                                    live_loop,
                                    array_loop,
                                )],
                            ),
                        ]);
                    }
                    self.for_of_prelowered = Some(right);
                }
                let json_mode = self.for_of_json_mode;
                let saved = self.bindings.clone();
                let mut saved_scope = self.scope.clone();
                let saved_correlations = self.destructured_union_correlations.clone();
                let lowered = (|| -> Result<Vec<HirStmt>, String> {
                    let item_discriminants =
                        self.expression_array_element_discriminants(&for_of.right);
                    let expected = (self.infer_member_receiver_type(&for_of.right)
                        == Some(HirType::JsValue))
                    .then_some(HirType::JsValue);
                    let mut values = match self.for_of_prelowered.take() {
                        Some(values) => values,
                        None => self
                            .lower_expr_with_expected_type(&for_of.right, expected.as_ref())?,
                    };
                    values = self.project_native_base(values)?;
                    values = self.bytes_to_f64_array(values)?;
                    let mut values_type = self.infer_expr_type(&values)?;
                    let array_holes_possible =
                        self.expression_may_be_sparse_array(&for_of.right);
                    let mut generator_producer = None;
                    if values_type == HirType::Str {
                        values = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_string_to_array".into())),
                            vec![values],
                        );
                        values_type = HirType::Array(Box::new(HirType::Str));
                    }
                    // Reuse the live cursor used by Map/Set `.entries()` and
                    // `.values()`: each resume checks current entries, so
                    // additions and deletions during the body are visible.
                    let collection_item = match &values_type {
                        HirType::Map(key, value) => Some((HirType::Tuple(vec![
                            key.as_ref().clone(), value.as_ref().clone(),
                        ]), 2.0)),
                        HirType::Set(element) => Some((element.as_ref().clone(), 0.0)),
                        _ => None,
                    };
                    if let Some((item_type, mode)) = collection_item {
                        values = self.lower_map_iterator(values, values_type.clone(), item_type, mode)?;
                        values_type = self.infer_expr_type(&values)?;
                    }
                    if matches!(values_type, HirType::Object(_)) {
                        // The iterable is evaluated once: a non-identifier operand
                        // (`new Range()`, `makeRange()`) is bound to a temporary
                        // that the synthesized `[Symbol.iterator]()` call reads.
                        let (receiver, bound) = if matches!(for_of.right.as_ref(), Expr::Ident(_)) {
                            (for_of.right.as_ref().clone(), None)
                        } else {
                            let source_name = format!("__thaw_for_of_iterable_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(source_name.clone(), values_type.clone());
                            self.bindings
                                .entry(source_name.clone())
                                .or_default()
                                .push(source_name.clone());
                            let ident = Expr::Ident(swc_ecma_ast::Ident::new(
                                source_name.as_str().into(),
                                swc_common::DUMMY_SP,
                                Default::default(),
                            ));
                            (ident, Some((source_name, values.clone())))
                        };
                        let iterator = Expr::Call(CallExpr {
                            span: swc_common::DUMMY_SP,
                            ctxt: Default::default(),
                            callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                                span: swc_common::DUMMY_SP,
                                obj: Box::new(receiver),
                                prop: MemberProp::Ident(swc_ecma_ast::IdentName::new(
                                    "__thaw_symbol_iterator".into(),
                                    swc_common::DUMMY_SP,
                                )),
                            }))),
                            args: Vec::new(),
                            type_args: None,
                        });
                        let call = self.lower_expr(&iterator)?;
                        values = match bound {
                            None => call,
                            Some((name, source)) => {
                                let source_type = self.infer_expr_type(&source)?;
                                self.bindings.entry(name.clone()).or_default().pop();
                                HirExpr::Block(vec![
                                    HirStmt::Let(name, source_type, source),
                                    HirStmt::Return(Some(call)),
                                ])
                            }
                        };
                        values_type = self.infer_expr_type(&values)?;
                    }
                    if matches!(values_type, HirType::Object(_)) {
                        let name = format!("__thaw_iterator_{}", self.next_binding);
                        self.next_binding += 1;
                        if let Some((producer, producer_type)) =
                            iterator_object_adapter(self, values.clone(), &values_type, name, false)
                        {
                            values = producer;
                            values_type = producer_type;
                        }
                    }
                    if self.for_of_native_iterator && values_type == HirType::Json {
                        let name = format!("__thaw_iterator_{}", self.next_binding);
                        self.next_binding += 1;
                        let (producer, producer_type) = self.dynamic_iterator_adapter(
                            values.clone(), name, HirType::Json, false, false, true)?;
                        values = producer;
                        values_type = producer_type;
                    } else if json_mode == Some(true) && values_type == HirType::Json {
                        values = HirExpr::JsonAsNative(Box::new(values), HirType::JsValue);
                        values_type = HirType::JsValue;
                    }
                    if values_type == HirType::JsValue {
                        // `for await` takes Symbol.asyncIterator first and awaits each step.
                        values = HirExpr::Call(
                            Box::new(HirExpr::Var(if for_of.is_await {
                                "__thaw_to_async_iterator_exact"
                            } else {
                                crate::compiler_helpers::TO_ITERATOR_EXACT
                            }.into())),
                            vec![values.clone()],
                        );
                        let name = format!("__thaw_iterator_{}", self.next_binding);
                        self.next_binding += 1;
                        let (producer, producer_type) =
                            self.dynamic_iterator_adapter(
                                values.clone(),
                                name,
                                HirType::Json,
                                false,
                                for_of.is_await,
                                false,
                            )?;
                        values = producer;
                        values_type = producer_type;
                    }
                    if let HirType::Function(_, result) = &values_type {
                        let (result, async_generator) = match result.as_ref() {
                            HirType::Array(_) => (Some(result.as_ref().clone()), false),
                            HirType::Promise(result)
                                if for_of.is_await
                                    && matches!(result.as_ref(), HirType::Array(_)) =>
                            {
                                (Some(result.as_ref().clone()), true)
                            }
                            _ => (None, false),
                        };
                        if let Some(result) =
                            result.filter(|_| is_generator_producer_type(&values_type))
                        {
                            let producer_type = values_type.clone();
                            let producer =
                                format!("__thaw_generator_producer_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(producer.clone(), producer_type.clone());
                            generator_producer =
                                Some((producer, producer_type, values, async_generator));
                            values_type = result;
                            values = HirExpr::ArrayLit(Vec::new());
                        }
                    }
                    // A heterogeneous array literal (closures, mixed primitives) is typed as
                    // a `Tuple`; iterate it as an array of the members' common element type.
                    // Coercion failure falls through to the error below. `for await` over a
                    // Promise member would need per-element awaiting of a union, so it stays there.
                    let literal_element = match &values_type {
                        HirType::Tuple(elements)
                            if matches!(values, HirExpr::ArrayLit(_))
                                && !elements.iter().all(Self::spread_json_encodable_type)
                                && !(for_of.is_await
                                    && elements.iter().any(|ty| matches!(ty, HirType::Promise(_)))) =>
                        {
                            for_of_literal_element_type(elements)
                        }
                        _ => None,
                    };
                    if let Some(element) = literal_element {
                        let array = HirType::Array(Box::new(element.clone()));
                        if let Ok(coerced) =
                            self.coerce_literal_array_for_iteration(&element, values.clone())
                        {
                            values = coerced;
                            values_type = array;
                        }
                    }
                    // A tuple remains an ordinary iterable array at runtime.
                    // Its declared prefix can be shorter than a reflected
                    // owner array, so read the canonical Json array rather
                    // than indexing only the tuple's typed native prefix.
                    if matches!(&values_type, HirType::Tuple(elements)
                        if elements.iter().all(Self::iteration_json_encodable_type))
                    {
                        values = self.coerce_to_declared(&HirType::Json, values)?;
                        values_type = HirType::Json;
                    }
                    // A `Map`/`Set` value stored in `any` is wrapped as
                    // `{"__thaw_map_entries__"/"__thaw_set_values__":
                    // [...]}` (`coerce_to_declared`, `inference/
                    // coercions.rs`) -- unwrap it to the plain JSON
                    // array underneath before falling into the
                    // existing bare-JSON-array `for...of` case just
                    // below, matching its own default iterator (`Map`
                    // yields `[key, value]` pairs, already this array's
                    // own shape; `Set` yields its values, likewise).
                    // A no-op for anything that isn't one of those two
                    // sentinel shapes (returns the value unchanged).
                    if values_type == HirType::Json {
                        values = HirExpr::Call(
                            Box::new(HirExpr::Var(
                                if may_change_an_array(&for_of.body) {
                                    "__thaw_json_for_of_values"
                                } else {
                                    "__thaw_json_map_or_set_entries"
                                }
                                .to_string(),
                            )),
                            vec![values],
                        );
                    }
                    let (element, json_array) = match &values_type {
                        HirType::Array(element) => (element.as_ref().clone(), false),
                        HirType::Union(members)
                            if members.iter().all(|member| matches!(member, HirType::Array(_))) =>
                        {
                            let mut elements = Vec::new();
                            for member in members {
                                let HirType::Array(element) = member else { unreachable!() };
                                Self::flatten_property_union_members(element, &mut elements)?;
                            }
                            let element = match elements.as_slice() {
                                [element] => element.clone(),
                                _ => HirType::Union(elements),
                            };
                            (element, false)
                        }
                        HirType::Json => (HirType::Json, true),
                        other => {
                            return Err(format!(
                                "`for...of` currently requires a typed array, got {other:?}"
                            ))
                        }
                    };
                    let (mut item_type, await_item) = if for_of.is_await {
                        match &element {
                            HirType::Promise(resolved) => (resolved.as_ref().clone(), true),
                            synchronous => (synchronous.clone(), false),
                        }
                    } else {
                        (element.clone(), false)
                    };
                    // a `Json` item is read with `JsonIndex`, which already answers `undefined` for a hole
                    if array_holes_possible && !await_item && !json_array {
                        item_type = HirType::Optional(Box::new(item_type));
                    }
                    let values_name = format!("__thaw_for_of_values_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope
                        .insert(values_name.clone(), values_type.clone());
                    let index_name = format!("__thaw_for_of_index_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(index_name.clone(), HirType::F64);
                    let array_item_value = if let HirType::Union(members) = &values_type {
                        Some(self.lower_union_array_index(
                            HirExpr::Var(values_name.clone()),
                            members,
                            HirExpr::Var(index_name.clone()),
                            array_holes_possible,
                            false,
                        )?)
                    } else if array_holes_possible
                        && !await_item
                        && generator_producer.is_none()
                        && !json_array
                    {
                        Some(self.lower_array_at(
                            HirExpr::Var(values_name.clone()),
                            values_type.clone(),
                            element.clone(),
                            HirExpr::Var(index_name.clone()),
                        )?)
                    } else {
                        None
                    };
                    if let Some(value) = &array_item_value {
                        item_type = self.infer_expr_type(value)?;
                    }
                    let item_value = || {
                        let indexed = if let Some(value) = &array_item_value {
                            value.clone()
                        } else if generator_producer.is_some() {
                            HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_array_shift".into())),
                                vec![HirExpr::Var(values_name.clone())],
                            )
                        } else if json_array {
                            HirExpr::JsonIndex(
                                Box::new(HirExpr::Var(values_name.clone())),
                                Box::new(HirExpr::Var(index_name.clone())),
                            )
                        } else {
                            HirExpr::TypedIndex(
                                Box::new(HirExpr::Var(values_name.clone())),
                                Box::new(HirExpr::Var(index_name.clone())),
                                element.clone(),
                            )
                        };
                        if await_item {
                            HirExpr::AwaitPromise(Box::new(indexed), item_type.clone())
                        } else {
                            indexed
                        }
                    };
                    let mut iteration_disposals = Vec::new();
                    let mut iteration_using_flags = Vec::new();
                    let item_stmts = match &for_of.left {
                        ForHead::VarDecl(decl)
                            if decl.decls.len() == 1
                                && self.reusable_var_binding(decl, &decl.decls[0].name).is_some()
                                && decl.decls[0].init.is_none() =>
                        {
                            // `for (var x of ...)` over a `var x` already declared in this
                            // function assigns to that variable instead of shadowing it.
                            let item_name = self
                                .reusable_var_binding(decl, &decl.decls[0].name)
                                .expect("checked above");
                            let item_ty = self.scope.get(&item_name).cloned().ok_or("unknown `var` binding")?;
                            if item_ty != item_type {
                                return Err(format!(
                                    "`for...of` var binding has type {item_ty:?}, expected {item_type:?}"
                                ));
                            }
                            self.record_binding_write(&item_name);
                            vec![HirStmt::Expr(HirExpr::Assign(
                                item_name,
                                Box::new(item_value()),
                            ))]
                        }
                        ForHead::VarDecl(decl) => {
                            let [declarator] = decl.decls.as_slice() else {
                                return Err("`for...of` requires exactly one loop binding".into());
                            };
                            if declarator.init.is_some() {
                                return Err(
                                    "`for...of` loop bindings cannot have an initializer".into(),
                                );
                            }
                            if let Pat::Ident(binding) = &declarator.name {
                                let item_ty = match &binding.type_ann {
                                    Some(annotation) => {
                                        let declared = lower_ts_type(
                                            &annotation.type_ann,
                                            self.interfaces,
                                            self.generic_interfaces,
                                        )?;
                                        if declared != item_type {
                                            return Err(format!(
                                                "`for...of` binding has type {declared:?}, expected {:?}",
                                                item_type
                                            ));
                                        }
                                        declared
                                    }
                                    None => item_type.clone(),
                                };
                                let source_name = binding.id.sym.to_string();
                                let item_name =
                                    format!("{source_name}__thaw_{}", self.next_binding);
                                self.next_binding += 1;
                                self.scope.insert(item_name.clone(), item_ty.clone());
                                // Optional only for a possible hole: a `number`/`string` slot takes the
                                // value, as it does for `const v = xs[i]`.
                                if array_holes_possible && matches!(item_ty, HirType::Optional(_)) {
                                    self.index_read_bindings.insert(item_name.clone());
                                }
                                self.bindings
                                    .entry(source_name)
                                    .or_default()
                                    .push(item_name.clone());
                                if decl.kind == VarDeclKind::Const {
                                    self.immutable_bindings.insert(item_name.clone());
                                }
                                let declared_discriminants = binding.type_ann.as_ref().map(
                                    |annotation| {
                                        object_union_discriminants(
                                            &annotation.type_ann,
                                            self.generic_interfaces,
                                        )
                                    },
                                );
                                let discriminants = declared_discriminants
                                    .filter(|metadata| !metadata.is_empty())
                                    .or_else(|| item_discriminants.clone());
                                if let Some(mut discriminants) = discriminants {
                                    if let HirType::Union(members) = &item_ty {
                                        for values in discriminants.values_mut() {
                                            values.resize(members.len(), None);
                                        }
                                    }
                                    self.union_discriminants
                                        .insert(item_name.clone(), discriminants);
                                }
                                vec![HirStmt::Let(item_name, item_ty, item_value())]
                            } else if matches!(declarator.name, Pat::Object(_) | Pat::Array(_)) {
                                let temporary =
                                    format!("__thaw_for_of_item_{}", self.next_binding);
                                self.next_binding += 1;
                                self.scope.insert(temporary.clone(), item_type.clone());
                                let annotation = match &declarator.name {
                                    Pat::Object(pattern) => pattern.type_ann.as_ref(),
                                    Pat::Array(pattern) => pattern.type_ann.as_ref(),
                                    _ => None,
                                };
                                let declared_discriminants = annotation.map(|annotation| {
                                    object_union_discriminants(
                                        &annotation.type_ann,
                                        self.generic_interfaces,
                                    )
                                });
                                let discriminants = declared_discriminants
                                    .filter(|metadata| !metadata.is_empty())
                                    .or_else(|| item_discriminants.clone());
                                if let Some(mut discriminants) = discriminants {
                                    if let HirType::Union(members) = &item_type {
                                        for values in discriminants.values_mut() {
                                            values.resize(members.len(), None);
                                        }
                                    }
                                    self.union_discriminants
                                        .insert(temporary.clone(), discriminants);
                                }
                                let mut statements = vec![HirStmt::Let(
                                    temporary.clone(),
                                    item_type.clone(),
                                    item_value(),
                                )];
                                self.lower_binding_pattern(
                                    &declarator.name,
                                    HirExpr::Var(temporary),
                                    &item_type,
                                    &mut statements,
                                )?;
                                statements
                            } else {
                                return Err("unsupported `for...of` binding pattern".into());
                            }
                        }
                        ForHead::Pat(pattern) => {
                            if let Pat::Ident(binding) = pattern.as_ref() {
                                let item_name = self.resolve_binding(binding.id.sym.as_ref());
                                let item_ty = self.scope.get(&item_name).cloned().ok_or_else(|| {
                                    format!("unknown `for...of` assignment target `{item_name}`")
                                })?;
                                // An `any` / wider target (`let b; for (b of buffer)`) takes the item through the usual coercion.
                                let value = if item_ty == item_type {
                                    item_value()
                                } else {
                                    self.coerce_to_declared(&item_ty, item_value()).map_err(|_| {
                                        format!(
                                            "`for...of` assignment target has type {item_ty:?}, expected {:?}",
                                            item_type
                                        )
                                    })?
                                };
                                self.record_binding_write(&item_name);
                                vec![HirStmt::Expr(HirExpr::Assign(
                                    item_name,
                                    Box::new(value),
                                ))]
                            } else if matches!(pattern.as_ref(), Pat::Object(_) | Pat::Array(_)) {
                                let temporary =
                                    format!("__thaw_for_of_item_{}", self.next_binding);
                                self.next_binding += 1;
                                self.scope.insert(temporary.clone(), item_type.clone());
                                if let Some(mut discriminants) = item_discriminants.clone() {
                                    if let HirType::Union(members) = &item_type {
                                        for values in discriminants.values_mut() {
                                            values.resize(members.len(), None);
                                        }
                                    }
                                    self.union_discriminants
                                        .insert(temporary.clone(), discriminants);
                                }
                                let mut statements = vec![HirStmt::Let(
                                    temporary.clone(),
                                    item_type.clone(),
                                    item_value(),
                                )];
                                self.lower_assignment_pattern(
                                    pattern,
                                    HirExpr::Var(temporary),
                                    &item_type,
                                    &mut statements,
                                )?;
                                statements
                            } else {
                                return Err("unsupported `for...of` assignment pattern".into());
                            }
                        }
                        ForHead::UsingDecl(using_decl) => {
                            let [declarator] = using_decl.decls.as_slice() else {
                                return Err("`for...of` requires exactly one `using` binding".into());
                            };
                            if declarator.init.is_some() {
                                return Err("`for...of` `using` bindings cannot have an initializer".into());
                            }
                            let Pat::Ident(binding) = &declarator.name else {
                                return Err("`for...of` `using` requires an identifier binding".into());
                            };
                            let item_ty = match &binding.type_ann {
                                Some(annotation) => {
                                    let declared = lower_ts_type(
                                        &annotation.type_ann,
                                        self.interfaces,
                                        self.generic_interfaces,
                                    )?;
                                    if declared != item_type {
                                        return Err(format!(
                                            "`for...of` `using` binding has type {declared:?}, expected {:?}",
                                            item_type
                                        ));
                                    }
                                    declared
                                }
                                None => item_type.clone(),
                            };
                            let source_name = binding.id.sym.to_string();
                            let item_name = format!("{source_name}__thaw_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(item_name.clone(), item_ty.clone());
                            self.bindings
                                .entry(source_name.clone())
                                .or_default()
                                .push(item_name.clone());
                            let flag = self.bind_local("__thaw_using_acquired", HirType::Bool);
                            iteration_using_flags.push(HirStmt::Let(flag.clone(), HirType::Bool,
                                HirExpr::Lit(HirLit::Bool(false))));
                            let disposal = self.lower_using_disposal(
                                &source_name,
                                using_decl.is_await,
                            )?;
                            iteration_disposals.push(Self::guard_using_disposal(flag.clone(), disposal));
                            vec![HirStmt::Let(item_name, item_ty, item_value()),
                                HirStmt::Expr(HirExpr::Assign(flag,
                                    Box::new(HirExpr::Lit(HirLit::Bool(true)))))]
                        }
                    };
                    let resume_generator = |control| -> Result<HirExpr, String> {
                        let Some((producer, producer_type, _, async_generator)) =
                            &generator_producer
                        else {
                            return Err("missing generator producer".into());
                        };
                        let HirType::Function(params, _) = producer_type else {
                            unreachable!("generator producer type was checked above");
                        };
                        let call = HirExpr::Call(
                            Box::new(HirExpr::Var(producer.clone())),
                            vec![
                                HirExpr::Lit(HirLit::I64(control)),
                                HirExpr::Lit(HirLit::Str(String::new())),
                                generator_placeholder(&params[2]).ok_or_else(|| {
                                    format!(
                                        "generator input type {:?} has no default value",
                                        params[2]
                                    )
                                })?,
                                HirExpr::TypedClosure(
                                    params[3].clone(),
                                    Box::new(HirExpr::ArrayLit(Vec::new())),
                                ),
                                HirExpr::TypedClosure(
                                    params[4].clone(),
                                    Box::new(HirExpr::ArrayLit(Vec::new())),
                                ),
                                HirExpr::TypedClosure(
                                    params[5].clone(),
                                    Box::new(HirExpr::ArrayLit(Vec::new())),
                                ),
                            ],
                        );
                        Ok(if *async_generator {
                            HirExpr::AwaitPromise(Box::new(call), values_type.clone())
                        } else {
                            call
                        })
                    };
                    // IteratorClose runs only for an abrupt exit; an exhausted
                    // iterator (`done: true`) is never asked to `return()`.
                    let exhausted_name = format!("__thaw_for_of_exhausted_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(exhausted_name.clone(), HirType::Bool);
                    let mut body = Vec::new();
                    if generator_producer.is_some() {
                        body.extend([
                            HirStmt::Expr(HirExpr::Assign(
                                values_name.clone(),
                                Box::new(resume_generator(0)?),
                            )),
                            HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::EqEqEq,
                                    Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(
                                        values_name.clone(),
                                    )))),
                                    Box::new(HirExpr::Lit(HirLit::F64(0.0))),
                                ),
                                vec![
                                    HirStmt::Expr(HirExpr::Assign(
                                        exhausted_name.clone(),
                                        Box::new(HirExpr::Lit(HirLit::Bool(true))),
                                    )),
                                    HirStmt::Break,
                                ],
                                Vec::new(),
                            ),
                        ]);
                    }
                    if let swc_ecma_ast::ForHead::VarDecl(head) = &for_of.left {
                        if head.kind == VarDeclKind::Var {
                            body.extend(self.var_binding_marker(std::slice::from_ref(head.as_ref())));
                        }
                    }
                    body.extend(item_stmts);
                    body.extend(self.lower_loop_body(&for_of.body)?);
                    body = self.lower_using_scope(body, iteration_disposals, iteration_using_flags, vec![0])?;
                    if generator_producer.is_none() {
                        let update = HirExpr::Assign(
                            index_name.clone(),
                            Box::new(HirExpr::BinOp(
                                BinOp::Add,
                                Box::new(HirExpr::Var(index_name.clone())),
                                Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                            )),
                        );
                        body = inject_for_update_before_continue(body, &update);
                        body.push(HirStmt::Expr(update));
                    }
                    let condition = if generator_producer.is_some() {
                        HirExpr::Lit(HirLit::Bool(true))
                    } else {
                        HirExpr::BinOp(
                            BinOp::Lt,
                            Box::new(HirExpr::Var(index_name.clone())),
                            Box::new(if json_array {
                                HirExpr::JsonAsNumber(Box::new(HirExpr::JsonGet(
                                    Box::new(HirExpr::Var(values_name.clone())),
                                    "length".into(),
                                )))
                            } else {
                                self.lower_array_length_read(
                                    HirExpr::Var(values_name.clone()),
                                    &values_type,
                                )?
                            }),
                        )
                    };
                    let loop_stmt = HirStmt::While(condition, body);
                    let mut exception_prelude = None;
                    let mut close_prelude = None;
                    let loop_stmt = if generator_producer.is_some() {
                        let close = HirStmt::Expr(resume_generator(1)?);
                        let exception = self.bind_local(
                            "__thaw_for_of_exception",
                            crate::caught_exception_carrier_type(),
                        );
                        exception_prelude = Some(crate::caught_exception_carrier_prelude(
                            exception.clone(),
                        ));
                        // The body's own exception wins over one thrown by `return()`.
                        let swallowed = self.bind_local(
                            "__thaw_for_of_close_exception",
                            crate::caught_exception_carrier_type(),
                        );
                        close_prelude = Some(crate::caught_exception_carrier_prelude(
                            swallowed.clone(),
                        ));
                        let mut failure_body = vec![HirStmt::Try(
                            vec![close.clone()],
                            swallowed,
                            Vec::new(),
                            None,
                        )];
                        failure_body.extend(self.lower_throw_value_statements(
                            HirExpr::Var(exception.clone()), crate::caught_exception_carrier_type(),
                        )?);
                        HirStmt::Try(
                            self.inject_finally_before_exits(vec![loop_stmt], std::slice::from_ref(&close), false, 1)?,
                            exception.clone(),
                            failure_body,
                            None,
                        )
                    } else {
                        loop_stmt
                    };
                    let mut statements = vec![
                        HirStmt::Let(values_name, values_type.clone(), values),
                        HirStmt::Let(
                            index_name,
                            HirType::F64,
                            HirExpr::Lit(HirLit::F64(0.0)),
                        ),
                    ];
                    if let Some(prelude) = exception_prelude { statements.push(prelude); }
                    if let Some(prelude) = close_prelude { statements.push(prelude); }
                    if generator_producer.is_some() {
                        statements.insert(0, HirStmt::Let(
                            exhausted_name.clone(),
                            HirType::Bool,
                            HirExpr::Lit(HirLit::Bool(false)),
                        ));
                    }
                    statements.push(loop_stmt);
                    if generator_producer.is_some() {
                        statements.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Var(exhausted_name)),
                                Box::new(HirExpr::Lit(HirLit::Bool(false))),
                            ),
                            vec![HirStmt::Expr(resume_generator(1)?)],
                            Vec::new(),
                        ));
                    }
                    let Some((producer, producer_type, init, _)) = generator_producer else {
                        return Ok(statements);
                    };
                    // `return` inside the loop must leave the enclosing function,
                    // not just this synthetic Void lambda: route it through a
                    // captured flag (+ value slot) and re-issue it after the call.
                    let mut escape = Vec::new();
                    let mut after_call = Vec::new();
                    if statements_contain_return(&statements) {
                        let flag = format!("__thaw_loop_returned_{}", self.next_binding);
                        self.next_binding += 1;
                        saved_scope.insert(flag.clone(), HirType::Bool);
                        self.scope.insert(flag.clone(), HirType::Bool);
                        escape.push(HirStmt::Let(
                            flag.clone(),
                            HirType::Bool,
                            HirExpr::Lit(HirLit::Bool(false)),
                        ));
                        let mut ret_type = self.ret_type.clone();
                        // A closure whose result type is still being inferred (`Dynamic`) leaves a dynamic
                        // loop through an `any` slot; every value returned from the loop is `any`.
                        if ret_type == HirType::Dynamic {
                            ret_type = HirType::Json;
                            self.coerce_loop_returns_to_json(&mut statements)?;
                        }
                        let slot = if ret_type == HirType::Void {
                            None
                        } else {
                            let slot = format!("__thaw_loop_return_{}", self.next_binding);
                            self.next_binding += 1;
                            saved_scope.insert(slot.clone(), ret_type.clone());
                            self.scope.insert(slot.clone(), ret_type.clone());
                            escape.push(HirStmt::Let(
                                slot.clone(),
                                ret_type.clone(),
                                generator_placeholder(&ret_type).ok_or_else(|| {
                                    format!("return type {ret_type:?} has no default value")
                                })?,
                            ));
                            Some(slot)
                        };
                        redirect_returns(&mut statements, &flag, slot.as_deref());
                        after_call.push(HirStmt::If(
                            HirExpr::Var(flag),
                            vec![HirStmt::Return(slot.map(HirExpr::Var))],
                            Vec::new(),
                        ));
                    }
                    // `break label` / `continue label` of a loop outside the lambda leaves the same way.
                    let exit = format!("__thaw_loop_exit_{}", self.next_binding);
                    self.next_binding += 1;
                    let mut exits = BTreeSet::new();
                    redirect_labeled_exits(&mut statements, &exit, 0, &mut exits);
                    if !exits.is_empty() {
                        saved_scope.insert(exit.clone(), HirType::F64);
                        self.scope.insert(exit.clone(), HirType::F64);
                        escape.push(HirStmt::Let(exit.clone(), HirType::F64, HirExpr::Lit(HirLit::F64(0.0))));
                        for (depth, is_continue) in exits {
                            after_call.push(HirStmt::If(
                                HirExpr::BinOp(
                                    BinOp::EqEqEq,
                                    Box::new(HirExpr::Var(exit.clone())),
                                    Box::new(HirExpr::Lit(HirLit::F64(labeled_exit_code(depth, is_continue)))),
                                ),
                                vec![if is_continue {
                                    HirStmt::ContinueDepth(depth)
                                } else {
                                    HirStmt::BreakDepth(depth)
                                }],
                                Vec::new(),
                            ));
                        }
                    }
                    statements.push(HirStmt::Return(None));
                    let lambda_body = HirExpr::Block(statements);
                    let mut referenced = BTreeSet::new();
                    collect_referenced_bindings(&lambda_body, &mut referenced);
                    let captures = referenced
                        .into_iter()
                        .filter_map(|name| {
                            saved_scope
                                .get(&name)
                                .cloned()
                                .map(|ty| HirParam { name, ty })
                        })
                        .collect();
                    // A body that awaits must be an async lambda the enclosing
                    // frame awaits as a real suspension point; as a sync lambda its
                    // awaits would block-spin the event loop and re-enter the
                    // suspended generator frames (segfault on `for await` + timers).
                    let suspends = contains_await(&lambda_body);
                    let call = HirExpr::Call(
                        Box::new(HirExpr::Lambda(
                            captures,
                            vec![HirParam {
                                name: producer,
                                ty: producer_type,
                            }],
                            if suspends {
                                HirType::Promise(Box::new(HirType::Void))
                            } else {
                                HirType::Void
                            },
                            Box::new(lambda_body),
                        )),
                        vec![init],
                    );
                    escape.push(HirStmt::Expr(if suspends {
                        HirExpr::AwaitPromise(Box::new(call), HirType::Void)
                    } else {
                        call
                    }));
                    escape.extend(after_call);
                    Ok(escape)
                })();
                self.for_of_prelowered = None;
                self.bindings = saved;
                self.scope = saved_scope;
                self.destructured_union_correlations = saved_correlations;
                lowered
            }

            Stmt::ForIn(for_in) => {
                let saved = self.bindings.clone();
                let saved_scope = self.scope.clone();
                let lowered = (|| -> Result<Vec<HirStmt>, String> {
                    let object = self.lower_expr(&for_in.right)?;
                    let object = self.index_store_json_view(object)?;
                    let object_type = self.infer_expr_type(&object)?;
                    let keys = match &object_type {
                        HirType::Object(fields) => enumerable_field_order(fields)
                            .into_iter()
                            .filter(|&index| !fields[index].0.starts_with("__thaw_class_identity_\u{1e}"))
                            .map(|index| HirExpr::Lit(HirLit::Str(fields[index].0.clone())))
                            .collect::<Vec<_>>(),
                        HirType::Json | HirType::Dictionary(_) => Vec::new(),
                        _ => {
                            return Err(
                                "`for...in` requires an object, dictionary, or JSON value".into(),
                            )
                        }
                    };
                    let object_name = format!("__thaw_for_in_object_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope
                        .insert(object_name.clone(), object_type.clone());
                    let keys_name = format!("__thaw_for_in_keys_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(
                        keys_name.clone(),
                        HirType::Array(Box::new(HirType::Str)),
                    );
                    let keys = if matches!(native_base_type(&object_type), Some(HirType::Array(_))) {
                        // An `extends Array` instance: its index keys, then its own fields.
                        self.lower_array_subclass_keys(
                            HirExpr::Var(object_name.clone()),
                            &object_type,
                            false,
                        )?
                    } else if matches!(object_type, HirType::Json | HirType::Dictionary(_)) {
                        HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_json_for_in_keys".into())),
                            vec![HirExpr::Var(object_name.clone())],
                        )
                    } else {
                        // Keys an `any` alias added to a class instance are enumerable too.
                        self.class_extras_dispatch(
                            HirExpr::Var(object_name.clone()),
                            &object_type,
                            HirExpr::ArrayLit(keys),
                            &HirType::Array(Box::new(HirType::Str)),
                            |_, json| Ok(HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_json_for_in_keys".into())),
                                vec![json],
                            )),
                        )?
                    };
                    let index_name = format!("__thaw_for_in_index_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(index_name.clone(), HirType::F64);
                    let key_value = || {
                        HirExpr::TypedIndex(
                            Box::new(HirExpr::Var(keys_name.clone())),
                            Box::new(HirExpr::Var(index_name.clone())),
                            HirType::Str,
                        )
                    };
                    let binding_stmt = match &for_in.left {
                        ForHead::VarDecl(decl)
                            if decl.decls.len() == 1
                                && self.reusable_var_binding(decl, &decl.decls[0].name).is_some()
                                && decl.decls[0].init.is_none() =>
                        {
                            let binding_name = self
                                .reusable_var_binding(decl, &decl.decls[0].name)
                                .expect("checked above");
                            if self.scope.get(&binding_name) != Some(&HirType::Str) {
                                return Err("`for...in` var binding must be Str".into());
                            }
                            self.record_binding_write(&binding_name);
                            HirStmt::Expr(HirExpr::Assign(binding_name, Box::new(key_value())))
                        }
                        ForHead::VarDecl(decl) => {
                            let [declarator] = decl.decls.as_slice() else {
                                return Err("`for...in` requires exactly one loop binding".into());
                            };
                            if declarator.init.is_some() {
                                return Err(
                                    "`for...in` loop bindings cannot have an initializer".into(),
                                );
                            }
                            let Pat::Ident(binding) = &declarator.name else {
                                return Err(
                                    "`for...in` requires an identifier loop binding".into(),
                                );
                            };
                            if let Some(annotation) = &binding.type_ann {
                                let declared = lower_ts_type(
                                    &annotation.type_ann,
                                    self.interfaces,
                                    self.generic_interfaces,
                                )?;
                                if declared != HirType::Str {
                                    return Err(format!(
                                        "`for...in` binding must be Str, got {declared:?}"
                                    ));
                                }
                            }
                            let source_name = binding.id.sym.to_string();
                            let binding_name =
                                format!("{source_name}__thaw_{}", self.next_binding);
                            self.next_binding += 1;
                            self.scope.insert(binding_name.clone(), HirType::Str);
                            self.bindings
                                .entry(source_name)
                                .or_default()
                                .push(binding_name.clone());
                            if decl.kind == VarDeclKind::Const {
                                self.immutable_bindings.insert(binding_name.clone());
                            }
                            HirStmt::Let(binding_name, HirType::Str, key_value())
                        }
                        ForHead::Pat(pattern) => {
                            let Pat::Ident(binding) = pattern.as_ref() else {
                                return Err(
                                    "`for...in` assignment requires an identifier target".into(),
                                );
                            };
                            let binding_name = self.resolve_binding(binding.id.sym.as_ref());
                            let binding_type = self.scope.get(&binding_name).cloned().ok_or_else(|| {
                                format!("unknown `for...in` assignment target `{binding_name}`")
                            })?;
                            // An `any` target (`let key; for (key in o)`) takes the key through the usual coercion.
                            let key = if binding_type == HirType::Str {
                                key_value()
                            } else {
                                self.coerce_to_declared(&binding_type, key_value()).map_err(|_| {
                                    format!("`for...in` assignment target must be Str, got {binding_type:?}")
                                })?
                            };
                            self.record_binding_write(&binding_name);
                            HirStmt::Expr(HirExpr::Assign(binding_name, Box::new(key)))
                        }
                        ForHead::UsingDecl(_) => {
                            return Err("`using` bindings in `for...in` are not supported".into())
                        }
                    };
                    let update = HirExpr::Assign(
                        index_name.clone(),
                        Box::new(HirExpr::BinOp(
                            BinOp::Add,
                            Box::new(HirExpr::Var(index_name.clone())),
                            Box::new(HirExpr::Lit(HirLit::F64(1.0))),
                        )),
                    );
                    let mut body = Vec::new();
                    if let ForHead::VarDecl(head) = &for_in.left {
                        if head.kind == VarDeclKind::Var {
                            body.extend(self.var_binding_marker(std::slice::from_ref(head.as_ref())));
                        }
                    }
                    body.push(binding_stmt);
                    let loop_body = self.lower_loop_body(&for_in.body)?;
                    if matches!(object_type, HirType::Json | HirType::Dictionary(_)) {
                        // A key deleted before it is reached is not visited.
                        let still_present = HirExpr::Call(
                            Box::new(HirExpr::Var("__thaw_json_has".into())),
                            vec![HirExpr::Var(object_name.clone()), key_value()],
                        );
                        body.push(HirStmt::If(still_present, loop_body, Vec::new()));
                    } else {
                        body.extend(loop_body);
                    }
                    body = inject_for_update_before_continue(body, &update);
                    body.push(HirStmt::Expr(update));
                    Ok(vec![
                        HirStmt::Let(object_name, object_type, object),
                        HirStmt::Let(
                            keys_name.clone(),
                            HirType::Array(Box::new(HirType::Str)),
                            keys,
                        ),
                        HirStmt::Let(
                            index_name.clone(),
                            HirType::F64,
                            HirExpr::Lit(HirLit::F64(0.0)),
                        ),
                        HirStmt::While(
                            HirExpr::BinOp(
                                BinOp::Lt,
                                Box::new(HirExpr::Var(index_name)),
                                Box::new(HirExpr::ArrayLen(Box::new(HirExpr::Var(keys_name)))),
                            ),
                            body,
                        ),
                    ])
                })();
                self.bindings = saved;
                self.scope = saved_scope;
                lowered
            }

            Stmt::Switch(switch_stmt) => {
                self.loop_depth += 1;
                self.source_break_depths.push(self.loop_depth);
                let saved = self.bindings.clone();
                let saved_scope = self.scope.clone();
                let lowered = (|| -> Result<Vec<HirStmt>, String> {
                    let discriminant = self.lower_expr(&switch_stmt.discriminant)?;
                    let discriminant_type = self.infer_expr_type(&discriminant)?;
                    let value_name = format!("__thaw_switch_value_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope
                        .insert(value_name.clone(), discriminant_type.clone());
                    let selected_name = format!("__thaw_switch_selected_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(selected_name.clone(), HirType::F64);
                    let none = HirExpr::Lit(HirLit::F64(-1.0));
                    let case_count = switch_stmt.cases.len();
                    let default_index = switch_stmt
                        .cases
                        .iter()
                        .position(|case| case.test.is_none())
                        .unwrap_or(case_count);
                    let mut out = vec![
                        HirStmt::Let(value_name.clone(), discriminant_type.clone(), discriminant),
                        HirStmt::Let(selected_name.clone(), HirType::F64, none.clone()),
                    ];

                    for (index, case) in switch_stmt.cases.iter().enumerate() {
                        let Some(test) = &case.test else {
                            continue;
                        };
                        let test = self.lower_expr(test)?;
                        let equality = self.lower_strict_equality(
                            HirExpr::Var(value_name.clone()), test,
                        ).map_err(|error| format!("switch case: {error}"))?;
                        out.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Var(selected_name.clone())),
                                Box::new(none.clone()),
                            ),
                            vec![HirStmt::If(
                                equality,
                                vec![HirStmt::Expr(HirExpr::Assign(
                                    selected_name.clone(),
                                    Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                                ))],
                                Vec::new(),
                            )],
                            Vec::new(),
                        ));
                    }
                    out.push(HirStmt::If(
                        HirExpr::BinOp(
                            BinOp::EqEqEq,
                            Box::new(HirExpr::Var(selected_name.clone())),
                            Box::new(none),
                        ),
                        vec![HirStmt::Expr(HirExpr::Assign(
                            selected_name.clone(),
                            Box::new(HirExpr::Lit(HirLit::F64(default_index as f64))),
                        ))],
                        Vec::new(),
                    ));

                    // A case body is entered either by a jump from the dispatch (so only the
                    // narrowings that held before the switch apply) or by falling through; guards
                    // established inside another case must not leak into it, nor past the switch.
                    let switch_narrowings = self.save_narrowings();
                    for (index, case) in switch_stmt.cases.iter().enumerate() {
                        self.restore_narrowings(switch_narrowings.clone());
                        let isolated_entry = index == 0
                            || Self::switch_case_prevents_fallthrough(
                                &switch_stmt.cases[index - 1].cons,
                            );
                        let case_union = if isolated_entry {
                            if let Some(test) = &case.test {
                                self.union_narrowing(&Expr::Bin(swc_ecma_ast::BinExpr {
                                    span: switch_stmt.span,
                                    op: BinaryOp::EqEqEq,
                                    left: switch_stmt.discriminant.clone(),
                                    right: test.clone(),
                                }))
                                .map(|(targets, equal, complement)| {
                                    targets
                                        .into_iter()
                                        .map(|target| UnionNarrowingTarget {
                                            matching: if equal {
                                                target.matching.clone()
                                            } else if complement {
                                                target
                                                    .allowed
                                                    .iter()
                                                    .filter(|member| {
                                                        !target.matching.contains(member)
                                                    })
                                                    .copied()
                                                    .collect()
                                            } else {
                                                target.allowed.clone()
                                            },
                                            ..target
                                        })
                                        .collect::<Vec<_>>()
                                })
                            } else {
                                let mut excluded = HashMap::<
                                    Symbol,
                                    (Vec<usize>, Vec<usize>, Vec<HirType>),
                                >::new();
                                for tested_case in &switch_stmt.cases {
                                    let Some(test) = &tested_case.test else {
                                        continue;
                                    };
                                    let Some((targets, equal, _)) = self.union_narrowing(
                                        &Expr::Bin(swc_ecma_ast::BinExpr {
                                            span: switch_stmt.span,
                                            op: BinaryOp::EqEqEq,
                                            left: switch_stmt.discriminant.clone(),
                                            right: test.clone(),
                                        }),
                                    ) else {
                                        continue;
                                    };
                                    if !equal {
                                        continue;
                                    }
                                    for target in targets {
                                        let entry = excluded.entry(target.name).or_insert_with(|| {
                                            (Vec::new(), target.allowed, target.elements)
                                        });
                                        for member in target.matching {
                                            if !entry.0.contains(&member) {
                                                entry.0.push(member);
                                            }
                                        }
                                    }
                                }
                                let targets = excluded
                                    .into_iter()
                                    .filter_map(|(name, (excluded, allowed, elements))| {
                                        let matching = allowed
                                            .iter()
                                            .filter(|member| !excluded.contains(member))
                                            .copied()
                                            .collect::<Vec<_>>();
                                        (!matching.is_empty()).then_some(UnionNarrowingTarget {
                                            name,
                                            matching,
                                            allowed,
                                            elements,
                                        })
                                    })
                                    .collect::<Vec<_>>();
                                (!targets.is_empty()).then_some(targets)
                            }
                        } else {
                            None
                        };
                        let saved_union_narrowings = self.union_narrowings.clone();
                        if let Some(targets) = &case_union {
                            for target in targets {
                                self.union_narrowings.insert(
                                    target.name.clone(),
                                    (target.matching.clone(), target.elements.clone()),
                                );
                            }
                        }
                        let lowered_case = self.lower_stmts(&case.cons);
                        self.union_narrowings = saved_union_narrowings;
                        let mut body = lowered_case?;
                        body.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Var(selected_name.clone())),
                                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            ),
                            vec![HirStmt::Expr(HirExpr::Assign(
                                selected_name.clone(),
                                Box::new(HirExpr::Lit(HirLit::F64((index + 1) as f64))),
                            ))],
                            Vec::new(),
                        ));
                        out.push(HirStmt::If(
                            HirExpr::BinOp(
                                BinOp::EqEqEq,
                                Box::new(HirExpr::Var(selected_name.clone())),
                                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            ),
                            body,
                            Vec::new(),
                        ));
                    }
                    self.restore_narrowings(switch_narrowings);
                    let exhaustive = default_index < case_count
                        && switch_stmt.cases.iter().enumerate().all(|(index, case)| {
                            // An empty case (`case 1: case 2: ...`) falls into the next one.
                            case.cons.last().map_or(index + 1 < case_count, Self::stmt_definitely_exits)
                        });
                    let unreachable = HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                        "unreachable exhaustive switch".into(),
                    )));
                    out.push(HirStmt::Break);
                    let mut statements = vec![HirStmt::While(
                        HirExpr::Lit(HirLit::Bool(true)), out,
                    )];
                    // Keep the enclosing-list exit signal: LLVM treats every While as possibly exiting.
                    if exhaustive {
                        statements.push(unreachable);
                    }
                    Ok(statements)
                })();
                self.source_break_depths.pop();
                self.loop_depth -= 1;
                self.bindings = saved;
                // Block-scoped locals of the case bodies keep their (unique) scope entries so
                // the enclosing function's return-type inference can still type `return x`.
                let inner_scope = std::mem::replace(&mut self.scope, saved_scope);
                if lowered.is_ok() {
                    for (name, ty) in inner_scope {
                        self.scope.entry(name).or_insert(ty);
                    }
                }
                lowered
            }

            Stmt::Throw(throw_stmt) => {
                let promise_rethrow = throw_stmt.arg.as_ident().is_some_and(|ident| {
                    let name = self.resolve_binding(ident.sym.as_ref());
                    self.promise_catch_bindings.contains(&name)
                        || self
                            .promise_catch_parameter
                            .as_deref()
                            .is_some_and(|parameter| self.resolve_binding(parameter) == name)
                });
                // Publish provenance for the current typed value separately from
                // display text; Promise callback rethrows retain their snapshot route.
                let value = self.lower_expr(&throw_stmt.arg)?;
                let value_type = self.infer_expr_type(&value)?;
                if promise_rethrow {
                    let binding = throw_stmt.arg.as_ident()
                        .map(|ident| self.resolve_binding(ident.sym.as_ref()))
                        .ok_or("Promise rejection rethrow needs a binding")?;
                    let mut args = vec![value];
                    for field in ["original", "native_text", "aggregate", "tag", "f64", "i64", "bool", "object", "native"] {
                        args.push(HirExpr::Var(Self::promise_rejection_snapshot_name(&binding, field)));
                    }
                    return Ok(vec![HirStmt::Throw(HirExpr::Call(
                        Box::new(HirExpr::Var("@@thaw_rethrow_pending_exception".to_string())),
                        args,
                    ))]);
                }
                // One ordinary carrier path handles direct throws and throws
                // of caught aliases.  The pending tuple remains the ABI to
                // the nearest catch, while the visible catch binding itself
                // will hold the original tagged value.
                self.lower_throw_value_statements(value, value_type)
            }

            Stmt::Try(try_stmt) => {
                if try_stmt.handler.is_none() && try_stmt.finalizer.is_none() {
                    return Err("`try` needs a `catch` or `finally` block".into());
                }

                let mut body = self.lower_scoped_stmts(&try_stmt.block.stmts)?;
                let (catch_name, mut catch_body) = match &try_stmt.handler {
                    Some(handler) => {
                        let source_name = match &handler.param {
                            Some(Pat::Ident(binding)) => binding.id.sym.to_string(),
                            Some(_) => {
                                return Err(
                                    "only a simple identifier catch binding is supported".into(),
                                )
                            }
                            None => {
                                // An optional catch binding is anonymous: it must not shadow a
                                // user binding named `_`.
                                self.next_binding += 1;
                                format!("@@thaw_anonymous_catch_{}", self.next_binding)
                            }
                        };
                        let saved = self.bindings.clone();
                        let catch_name = self.bind_local(
                            &source_name, crate::caught_exception_carrier_type(),
                        );
                        self.catch_bindings.insert(catch_name.clone());
                        let mut catch_body = self.lower_stmts(&handler.body.stmts)?;
                        self.bindings = saved;
                        // The throw writes the `Try` name itself, so one cell would serve every
                        // iteration of a loop. A captured binding is declared from it instead,
                        // which gets the per-iteration cell any other `let` does.
                        let captured = crate::closure_captured_names_in_while(
                            &HirExpr::Lit(HirLit::Bool(true)), &catch_body,
                        );
                        if self.loop_depth > 0 && captured.contains(&catch_name) {
                            let carrier = crate::caught_exception_carrier_type();
                            let thrown = self.bind_local(
                                &format!("{catch_name}__thaw_thrown"), carrier.clone(),
                            );
                            catch_body.insert(0, HirStmt::Let(
                                catch_name, carrier, HirExpr::Var(thrown.clone()),
                            ));
                            (thrown, catch_body)
                        } else {
                            (catch_name, catch_body)
                        }
                    }
                    None => {
                        let mut name = "__thaw_finally_exception".to_string();
                        while self.scope.contains_key(&name) {
                            name.push('_');
                        }
                        let name = self.bind_local(
                            &name, crate::caught_exception_carrier_type(),
                        );
                        let rethrow = self.lower_throw_value_statements(
                            HirExpr::Var(name.clone()), crate::caught_exception_carrier_type(),
                        )?;
                        (name, rethrow)
                    }
                };

                let mut after_try = Vec::new();
                if let Some(finalizer) = &try_stmt.finalizer {
                    let finalizer = self.lower_scoped_stmts(&finalizer.stmts)?;
                    self.generator_finalizers
                        .insert(catch_name.clone(), finalizer.clone());
                    body = self.inject_finally_before_exits(body, &finalizer, false, 1)?;
                    let source_catch = try_stmt.handler.is_some();
                    catch_body = self.inject_finally_before_exits(
                        catch_body, &finalizer, true, usize::from(source_catch),
                    )?;
                    if source_catch {
                        // Calls, initializers, conditions, and awaits in a
                        // source catch can fail without an explicit Throw.
                        // Protect that entire body. Exit finalizers and their
                        // terminal rethrows skip this guard after running once.
                        let failure = self.bind_local("__thaw_finally_catch_failure", HirType::Str);
                        let (captures, rethrow) =
                            self.capture_finally_throw(HirExpr::Var(failure.clone()))?;
                        let mut exceptional = captures;
                        exceptional.push(HirStmt::Finally(finalizer.clone(), 0));
                        exceptional.push(HirStmt::Throw(rethrow));
                        catch_body = vec![HirStmt::Try(
                            catch_body, failure.clone(), exceptional, Some(failure),
                        )];
                    }
                    after_try = finalizer;
                }
                let mut lowered = vec![crate::caught_exception_carrier_prelude(
                    catch_name.clone(),
                ), HirStmt::Try(
                    body,
                    catch_name.clone(),
                    catch_body,
                    None,
                )];
                lowered.extend(after_try);
                Ok(lowered)
            }

            other => Err(format!(
                "unsupported statement {other:?} (Phase 0/1/2 support return/expr/let/if/while/for/throw/try)"
            )),
        }
    }

}

/// Common element type of a heterogeneous array literal for `for...of`: members that are
/// all functions with the same parameters share one signature (results merge to `Json` when
/// they differ); otherwise the deduplicated members form a union.
fn for_of_literal_element_type(elements: &[HirType]) -> Option<HirType> {
    if elements.is_empty() {
        return None;
    }
    let functions: Option<Vec<(&Vec<HirType>, &HirType)>> = elements
        .iter()
        .map(|element| match element {
            HirType::Function(params, result) => Some((params, result.as_ref())),
            _ => None,
        })
        .collect();
    if let Some(functions) = functions {
        let (params, first_result) = functions[0];
        if functions.iter().any(|(member, _)| *member != params) {
            return None;
        }
        let result = if functions.iter().all(|(_, result)| *result == first_result) {
            first_result.clone()
        } else {
            HirType::Json
        };
        return Some(HirType::Function(params.clone(), Box::new(result)));
    }
    let mut members: Vec<HirType> = Vec::new();
    for element in elements {
        if !members.contains(element) {
            members.push(element.clone());
        }
    }
    Some(match members.as_slice() {
        [only] => only.clone(),
        _ => HirType::Union(members),
    })
}

/// Whether a `return` occurs at statement level (nested lambdas keep their own).
fn statements_contain_return(stmts: &[HirStmt]) -> bool {
    stmts.iter().any(|stmt| match stmt {
        HirStmt::Return(_) => true,
        HirStmt::If(_, then_body, else_body) => {
            statements_contain_return(then_body) || statements_contain_return(else_body)
        }
        HirStmt::While(_, body) | HirStmt::Finally(body, _) => statements_contain_return(body),
        HirStmt::Try(body, _, catch_body, _) => {
            statements_contain_return(body) || statements_contain_return(catch_body)
        }
        _ => false,
    })
}

/// Rewrite statement-level `return [v]` into "record, flag, leave the lambda".
impl<'a> FnLowerer<'a> {
    /// Converts the operand of every `return` in `stmts` (nested control flow included) to `any`.
    fn coerce_loop_returns_to_json(&mut self, stmts: &mut [HirStmt]) -> Result<(), String> {
        for stmt in stmts.iter_mut() {
            match stmt {
                HirStmt::Return(Some(value)) => {
                    let taken = std::mem::replace(value, HirExpr::Lit(HirLit::Null));
                    *value = self.coerce_to_declared(&HirType::Json, taken)?;
                }
                HirStmt::If(_, then_body, else_body) => {
                    self.coerce_loop_returns_to_json(then_body)?;
                    self.coerce_loop_returns_to_json(else_body)?;
                }
                HirStmt::While(_, body) | HirStmt::Finally(body, _) => self.coerce_loop_returns_to_json(body)?,
                HirStmt::Try(body, _, catch_body, _) => {
                    self.coerce_loop_returns_to_json(body)?;
                    self.coerce_loop_returns_to_json(catch_body)?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn labeled_exit_code(depth: usize, is_continue: bool) -> f64 {
    (2 * depth + usize::from(is_continue) + 1) as f64
}

/// Turns each labeled exit that targets a loop outside `stmts` (`loops` counts the ones entered
/// inside) into `exit = code; return`, and collects the `(depth outside, is continue)` targets.
fn redirect_labeled_exits(
    stmts: &mut Vec<HirStmt>,
    exit: &str,
    loops: usize,
    found: &mut BTreeSet<(usize, bool)>,
) {
    let mut rewritten = Vec::with_capacity(stmts.len());
    for mut stmt in std::mem::take(stmts) {
        match &mut stmt {
            HirStmt::BreakDepth(depth) | HirStmt::ContinueDepth(depth) if *depth >= loops => {
                let depth = *depth - loops;
                let is_continue = matches!(stmt, HirStmt::ContinueDepth(_));
                found.insert((depth, is_continue));
                rewritten.push(HirStmt::Expr(HirExpr::Assign(
                    exit.to_string(),
                    Box::new(HirExpr::Lit(HirLit::F64(labeled_exit_code(depth, is_continue)))),
                )));
                rewritten.push(HirStmt::Return(None));
                continue;
            }
            HirStmt::If(_, then_body, else_body) => {
                redirect_labeled_exits(then_body, exit, loops, found);
                redirect_labeled_exits(else_body, exit, loops, found);
            }
            HirStmt::While(_, body) => redirect_labeled_exits(body, exit, loops + 1, found),
            HirStmt::Finally(body, _) => redirect_labeled_exits(body, exit, loops, found),
            HirStmt::Try(body, _, catch_body, _) => {
                redirect_labeled_exits(body, exit, loops, found);
                redirect_labeled_exits(catch_body, exit, loops, found);
            }
            _ => {}
        }
        rewritten.push(stmt);
    }
    *stmts = rewritten;
}

fn redirect_returns(stmts: &mut Vec<HirStmt>, flag: &str, slot: Option<&str>) {
    let mut rewritten = Vec::with_capacity(stmts.len());
    for stmt in std::mem::take(stmts) {
        match stmt {
            HirStmt::Return(value) => {
                if let (Some(slot), Some(value)) = (slot, value) {
                    rewritten.push(HirStmt::Expr(HirExpr::Assign(slot.to_string(), Box::new(value))));
                }
                rewritten.push(HirStmt::Expr(HirExpr::Assign(
                    flag.to_string(),
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                )));
                rewritten.push(HirStmt::Return(None));
            }
            HirStmt::If(cond, mut then_body, mut else_body) => {
                redirect_returns(&mut then_body, flag, slot);
                redirect_returns(&mut else_body, flag, slot);
                rewritten.push(HirStmt::If(cond, then_body, else_body));
            }
            HirStmt::While(cond, mut body) => {
                redirect_returns(&mut body, flag, slot);
                rewritten.push(HirStmt::While(cond, body));
            }
            HirStmt::Finally(mut body, skipped) => {
                redirect_returns(&mut body, flag, slot);
                rewritten.push(HirStmt::Finally(body, skipped));
            }
            HirStmt::Try(mut body, name, mut catch_body, hidden) => {
                redirect_returns(&mut body, flag, slot);
                redirect_returns(&mut catch_body, flag, slot);
                rewritten.push(HirStmt::Try(body, name, catch_body, hidden));
            }
            other => rewritten.push(other),
        }
    }
    *stmts = rewritten;
}

/// Moves the `await <JsValue>` of a returned expression (itself, or an argument of a coercion call) out as
/// the returned `(await, rewritten expression)`; the rewritten expression reads it from `name`.
fn hoist_js_await(value: HirExpr, name: &str) -> (Option<HirExpr>, HirExpr) {
    fn is_js_await(inner: &HirExpr) -> bool {
        matches!(inner, HirExpr::Call(callee, _)
            if matches!(callee.as_ref(), HirExpr::Var(v) if v == "__thaw_js_await_handle"))
    }
    match value {
        HirExpr::AwaitPromise(inner, HirType::JsValue) if is_js_await(&inner) => (
            Some(HirExpr::AwaitPromise(inner, HirType::JsValue)),
            HirExpr::Var(name.to_string()),
        ),
        HirExpr::Call(callee, args) => {
            let mut hoisted = None;
            let mut rewritten = Vec::with_capacity(args.len());
            for arg in args {
                if hoisted.is_none() {
                    let (found, arg) = hoist_js_await(arg, name);
                    hoisted = found;
                    rewritten.push(arg);
                } else {
                    rewritten.push(arg);
                }
            }
            (hoisted, HirExpr::Call(callee, rewritten))
        }
        other => (None, other),
    }
}

/// `call(.., function name() { ..name.. }, ..)` as an expression statement becomes
/// `{ const name = function name() {..}; call(.., name, ..); }` (a function expression has no side effects, so
/// creating it before the other arguments is unobservable).
fn recursive_function_argument_block(statement: &swc_ecma_ast::ExprStmt) -> Option<Stmt> {
    let Expr::Call(call) = statement.expr.as_ref() else {
        return None;
    };
    let mut declarations = Vec::new();
    let mut rewritten = call.clone();
    for argument in &mut rewritten.args {
        let Expr::Fn(function) = argument.expr.as_ref() else {
            continue;
        };
        let Some(ident) = function.ident.as_ref().filter(|_| named_function_is_recursive(function)) else {
            continue;
        };
        declarations.push(Stmt::Decl(Decl::Var(Box::new(VarDecl {
            span: statement.span,
            ctxt: Default::default(),
            kind: VarDeclKind::Const,
            declare: false,
            decls: vec![swc_ecma_ast::VarDeclarator {
                span: statement.span,
                name: Pat::Ident(swc_ecma_ast::BindingIdent { id: ident.clone(), type_ann: None }),
                init: Some(argument.expr.clone()),
                definite: false,
            }],
        }))));
        *argument.expr = Expr::Ident(ident.clone());
    }
    if declarations.is_empty() {
        return None;
    }
    declarations.push(Stmt::Expr(swc_ecma_ast::ExprStmt { span: statement.span, expr: Box::new(Expr::Call(rewritten)) }));
    Some(Stmt::Block(swc_ecma_ast::BlockStmt { span: statement.span, ctxt: Default::default(), stmts: declarations }))
}

/// Whether a loop body could change an array, the iterated one included: any call other than `console.*`
/// and `Math.*`, a write to a member, `delete`, `new`, `await`, `yield`. Such a `for...of` reads a live
/// engine array element by element; the others copy it once, which is much faster.
// ponytail: a getter or `valueOf` that writes to the array is not seen; make every loop live if one matters.
fn may_change_an_array(body: &Stmt) -> bool {
    use swc_ecma_visit::{Visit, VisitWith};
    struct Finder(bool);
    impl Visit for Finder {
        fn visit_call_expr(&mut self, call: &swc_ecma_ast::CallExpr) {
            let builtin = matches!(&call.callee, swc_ecma_ast::Callee::Expr(callee)
                if matches!(callee.as_ref(), swc_ecma_ast::Expr::Member(member)
                    if matches!(member.obj.as_ref(), swc_ecma_ast::Expr::Ident(object)
                        if object.sym == *"console" || object.sym == *"Math")));
            self.0 |= !builtin;
            call.visit_children_with(self);
        }
        fn visit_assign_expr(&mut self, assign: &swc_ecma_ast::AssignExpr) {
            self.0 |= !matches!(assign.left, swc_ecma_ast::AssignTarget::Simple(swc_ecma_ast::SimpleAssignTarget::Ident(_)));
            assign.visit_children_with(self);
        }
        fn visit_update_expr(&mut self, update: &swc_ecma_ast::UpdateExpr) {
            self.0 |= !matches!(update.arg.as_ref(), swc_ecma_ast::Expr::Ident(_));
            update.visit_children_with(self);
        }
        fn visit_unary_expr(&mut self, unary: &swc_ecma_ast::UnaryExpr) {
            self.0 |= unary.op == swc_ecma_ast::UnaryOp::Delete;
            unary.visit_children_with(self);
        }
        fn visit_new_expr(&mut self, _: &swc_ecma_ast::NewExpr) {
            self.0 = true;
        }
        fn visit_await_expr(&mut self, _: &swc_ecma_ast::AwaitExpr) {
            self.0 = true;
        }
        fn visit_yield_expr(&mut self, _: &swc_ecma_ast::YieldExpr) {
            self.0 = true;
        }
        fn visit_tagged_tpl(&mut self, _: &swc_ecma_ast::TaggedTpl) {
            self.0 = true;
        }
    }
    let mut finder = Finder(false);
    body.visit_with(&mut finder);
    finder.0
}
