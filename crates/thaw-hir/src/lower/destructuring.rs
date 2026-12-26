impl<'a> FnLowerer<'a> {
    /// Collects the first `n` items an array pattern reads from an iterable (all for a
    /// rest element) with a `for...of` that `break`s, so `return()` runs like in JS.
    fn collect_iterable_prefix(
        &mut self,
        pattern: &swc_ecma_ast::ArrayPat,
        value: HirExpr,
        ty: &HirType,
        element: &HirType,
        statements: &mut Vec<HirStmt>,
    ) -> Result<HirExpr, String> {
        let id = self.next_binding;
        self.next_binding += 1;
        let (source, items) = (format!("__thaw_iter_src_{id}"), format!("__thaw_iter_items_{id}"));
        let array_type = HirType::Array(Box::new(element.clone()));
        for (name, ty) in [(&source, ty), (&items, &array_type)] {
            self.scope.insert(name.clone(), ty.clone());
            self.bindings.entry(name.clone()).or_default().push(name.clone());
        }
        statements.push(HirStmt::Let(source.clone(), ty.clone(), value));
        statements.push(HirStmt::Let(items.clone(), array_type.clone(), HirExpr::ArrayLit(Vec::new())));
        let limit = if pattern.elems.iter().any(|e| matches!(e, Some(Pat::Rest(_)))) {
            String::new()
        } else {
            format!("if ({items}.length >= {}) break;", pattern.elems.len())
        };
        let guard = if pattern.elems.is_empty() { "break;" } else { "" };
        let text = format!("for (const __e of {source}) {{ {guard} {items}.push(__e); {limit} }}");
        let module = thaw_parser::parse_typescript(&text)?;
        let Some(swc_ecma_ast::ModuleItem::Stmt(looped)) = module.body.into_iter().next() else {
            return Err("iterable destructuring loop did not parse".into());
        };
        statements.extend(self.lower_stmt_seq(&looped)?);
        Ok(HirExpr::Var(items))
    }
    /// The item type an array pattern pulls from a class instance whose `[Symbol.iterator]` is a method (a generator
    /// or one returning an iterator object), through the method's declared result.
    pub(super) fn class_iterable_element_type(&self, ty: &HirType) -> Option<HirType> {
        let class = class_name_from_type(ty)?;
        let signature = self.signatures.get(&class_method_symbol(class, "__thaw_symbol_iterator"))?;
        iterable_element_type(&signature.ret)
    }

    /// `__thaw_top_array(source, count, hasRest)`, the source of a top-level array pattern (which is expanded into
    /// index reads before types are known): once the source type is known, a Map/Set becomes its entries, an iterable,
    /// a generator, a class with a `[Symbol.iterator]` method or a dynamic value has the pattern's prefix collected
    /// into an array, and anything else (arrays, tuples, strings) is returned unchanged.
    pub(super) fn lower_top_level_array_source(&mut self, call: &swc_ecma_ast::CallExpr) -> Result<HirExpr, String> {
        let number = |index: usize| match call.args.get(index).map(|argument| argument.expr.as_ref()) {
            Some(Expr::Lit(swc_ecma_ast::Lit::Num(number))) => Ok(number.value as usize),
            _ => Err("array pattern source expects a source, a count and a rest flag".to_string()),
        };
        let (count, has_rest) = (number(1)?, number(2)? != 0);
        let value = self.lower_expr(&call.args[0].expr)?;
        let ty = self.infer_expr_type(&value)?;
        let mut elems: Vec<Option<Pat>> = vec![None; count];
        if has_rest {
            if let Some(last) = elems.last_mut() {
                *last = Some(Pat::Rest(swc_ecma_ast::RestPat {
                    span: Default::default(),
                    dot3_token: Default::default(),
                    arg: Box::new(Pat::Ident(swc_ecma_ast::BindingIdent {
                        id: swc_ecma_ast::Ident::new_no_ctxt("_".into(), Default::default()),
                        type_ann: None,
                    })),
                    type_ann: None,
                }));
            }
        }
        let pattern = swc_ecma_ast::ArrayPat { span: Default::default(), elems, optional: false, type_ann: None };
        if matches!(ty, HirType::Map(..) | HirType::Set(_)) {
            return self.native_collection_entries(value);
        }
        let dynamic = matches!(ty, HirType::Json | HirType::JsValue);
        let element = iterable_element_type(&ty).or_else(|| self.class_iterable_element_type(&ty));
        if !dynamic && element.is_none() {
            return Ok(value);
        }
        // The source is evaluated once, as the parameter of an immediately called lambda that runs the collection.
        let parameter = format!("__thaw_top_src_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(parameter.clone(), ty.clone());
        let mut statements = Vec::new();
        let (result, result_type) = if dynamic {
            let normalized = self.normalize_dynamic_iterable(
                &pattern, HirExpr::Var(parameter.clone()), &ty, &mut statements)?;
            (normalized, HirType::Json)
        } else {
            let element = element.expect("checked above");
            let collected = self.collect_iterable_prefix(
                &pattern, HirExpr::Var(parameter.clone()), &ty, &element, &mut statements)?;
            (collected, HirType::Array(Box::new(element)))
        };
        statements.push(HirStmt::Return(Some(result)));
        Ok(HirExpr::Call(
            Box::new(HirExpr::Lambda(
                Vec::new(),
                vec![HirParam { name: parameter, ty }],
                result_type,
                Box::new(HirExpr::Block(statements)),
            )),
            vec![value],
        ))
    }

    /// A dynamic (`Json` / `JsValue`) array-pattern source as a Json array: a live thaw-js iterable or a reified
    /// compiled generator (`__thawNativeIterator`) has its needed prefix collected, anything else is left as is.
    /// Returns the bound normalized source.
    pub(super) fn normalize_dynamic_iterable(
        &mut self,
        array_pattern: &swc_ecma_ast::ArrayPat,
        value: HirExpr,
        ty: &HirType,
        statements: &mut Vec<HirStmt>,
    ) -> Result<HirExpr, String> {
        let value = self.bind_destructure_source_once(value, ty, None, statements);
        let json = if *ty == HirType::JsValue {
            self.coerce_to_declared(&HirType::Json, value)?
        } else {
            value
        };
        let source = format!("__thaw_iter_norm_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(source.clone(), HirType::Json);
        statements.push(HirStmt::Let(source.clone(), HirType::Json, json));
        let mut collect = Vec::new();
        let items = self.collect_iterable_prefix(
            array_pattern, HirExpr::Var(source.clone()), &HirType::Json, &HirType::Json, &mut collect)?;
        collect.push(HirStmt::Return(Some(
            self.coerce_to_declared(&HirType::Json, items)?,
        )));
        let is_iterable = HirExpr::Conditional(
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_live_iterable".into())),
                vec![HirExpr::Var(source.clone())],
            )),
            Box::new(HirExpr::Lit(HirLit::Bool(true))),
            Box::new(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_native_iterator".into())),
                vec![HirExpr::Var(source.clone())],
            )),
            HirType::Bool,
        );
        let normalized = HirExpr::Conditional(
            Box::new(is_iterable),
            Box::new(HirExpr::Block(collect)),
            Box::new(HirExpr::Var(source)),
            HirType::Json,
        );
        let norm = format!("__thaw_iter_norm_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(norm.clone(), HirType::Json);
        statements.push(HirStmt::Let(norm.clone(), HirType::Json, normalized));
        Ok(HirExpr::Var(norm))
    }

    /// A `= default` on a destructured field: an empty array literal takes the field's array
    /// type (`{ list = [] }` over `list?: string[]` is a `string[]`, not `number[]`).
    fn lower_field_default(&mut self, default: &Expr, field_type: &HirType) -> Result<HirExpr, String> {
        let expected = match field_type {
            HirType::Optional(inner) | HirType::Nullable(inner) | HirType::Nullish(inner) => inner.as_ref(),
            other => other,
        };
        let lowered = self.lower_expr(default)?;
        if matches!(expected, HirType::Array(_))
            && matches!(&lowered, HirExpr::ArrayLit(elements) if elements.is_empty())
        {
            return Ok(HirExpr::TypedClosure(expected.clone(), Box::new(lowered)));
        }
        Ok(lowered)
    }

    // A recursive object/array pattern can read several children from one
    // parent expression. Bind that expression before the first child read so
    // an accessor, array index, or default is evaluated only once.
    fn bind_destructure_source_once(
        &mut self,
        value: HirExpr,
        ty: &HirType,
        object_pattern: Option<&swc_ecma_ast::ObjectPat>,
        statements: &mut Vec<HirStmt>,
    ) -> HirExpr {
        // V8 names the destructured source when it is a plain binding.
        let label = match &value {
            HirExpr::Var(name) => self.destructure_labels.get(name).cloned(),
            _ => None,
        };
        let union = match &value {
            HirExpr::Var(name) => self.union_discriminants.get(name).cloned(),
            _ => None,
        };
        // Preserve the same nested array/function metadata a named binding
        // carries. The recursive pattern reads child properties from this
        // Var, so metadata tied to the original PropAccess must follow it.
        let array = self.hir_array_element_discriminants(&value);
        let object_array = self.hir_object_array_property_discriminants(&value);
        let function = self.hir_function_property_discriminants(&value);
        let object_function = self.hir_object_function_property_discriminants(&value);
        let name = format!("__thaw_destructure_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), ty.clone());
        if let Some(metadata) = union {
            self.union_discriminants.insert(name.clone(), metadata);
        }
        if let Some(metadata) = array {
            self.array_element_discriminants.insert(name.clone(), metadata);
        }
        if let Some(metadata) = object_array {
            self.object_array_property_discriminants.insert(name.clone(), metadata);
        }
        if let Some(metadata) = function {
            if let Some(value) = metadata.value {
                self.function_value_discriminants.insert(name.clone(), value);
            }
            if let Some(array) = metadata.array {
                self.function_value_array_discriminants.insert(name.clone(), array);
            }
            if !metadata.nested_array.is_empty() {
                self.function_value_nested_array_discriminants
                    .insert(name.clone(), metadata.nested_array);
            }
            if !metadata.object.is_empty() {
                self.function_value_object_array_property_discriminants
                    .insert(name.clone(), metadata.object);
            }
            if !metadata.functions.is_empty() {
                self.function_value_object_function_property_discriminants
                    .insert(name.clone(), metadata.functions);
            }
        }
        if let Some(metadata) = object_function {
            self.object_function_property_discriminants.insert(name.clone(), metadata);
        }
        statements.push(HirStmt::Let(name.clone(), ty.clone(), value));
        let source = HirExpr::Var(name);
        let nullish = match ty {
            HirType::Json | HirType::Dictionary(_) => Some(HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_nullish".into())),
                vec![source.clone()],
            )),
            HirType::JsValue => Some(self.dynamic_value_is_nullish(source.clone())),
            _ => None,
        };
        if let Some(nullish) = nullish {
            let is_null = match ty {
                HirType::JsValue => self.dynamic_value_is_null(source.clone()),
                _ => HirExpr::Call(Box::new(HirExpr::Var("__thaw_json_is_null".into())), vec![source.clone()]),
            };
            let first_key = object_pattern.and_then(|pattern| match pattern.props.first()? {
                swc_ecma_ast::ObjectPatProp::KeyValue(entry) => match &entry.key {
                    swc_ecma_ast::PropName::Ident(ident) => Some(ident.sym.to_string()),
                    swc_ecma_ast::PropName::Str(text) => Some(text.value.to_string_lossy().into_owned()),
                    _ => None,
                },
                swc_ecma_ast::ObjectPatProp::Assign(entry) => Some(entry.key.sym.to_string()),
                swc_ecma_ast::ObjectPatProp::Rest(_) => None,
            });
            let message = |kind: &str| {
                let text = if object_pattern.is_none() {
                    match &label {
                        Some(label) => format!("{label} is not iterable"),
                        None if kind == "null" => "object null is not iterable (cannot read property Symbol(Symbol.iterator))".to_string(),
                        None => "undefined is not iterable (cannot read property Symbol(Symbol.iterator))".to_string(),
                    }
                } else {
                    let shown = label.as_deref().unwrap_or(kind);
                    match &first_key {
                        Some(key) => format!("Cannot destructure property '{key}' of '{shown}' as it is {kind}."),
                        None => format!("Cannot destructure '{shown}' as it is {kind}."),
                    }
                };
                HirStmt::Throw(HirExpr::Lit(HirLit::Str(format!("\u{1}TypeError\u{1}{text}"))))
            };
            statements.push(HirStmt::If(
                nullish,
                vec![HirStmt::If(is_null, vec![message("null")], vec![message("undefined")])],
                Vec::new(),
            ));
        }
        source
    }

    /// `value.key` and its type for an object pattern: a field, else a class getter. `None` when the
    /// object has neither.
    fn destructured_property_read(
        &mut self,
        value: &HirExpr,
        ty: &HirType,
        fields: &[(Symbol, HirType)],
        key: &str,
    ) -> Result<Option<(HirExpr, HirType)>, String> {
        if let Ok(field_type) = Self::fixed_object_property_read_type(fields, key) {
            let read = self.lower_fixed_object_property_read(value.clone(), fields, key)?;
            return Ok(Some((read, field_type)));
        }
        let Some(read) = self.read_class_getter(value, ty, key)? else { return Ok(None) };
        let read_type = self.infer_expr_type(&read)?;
        Ok(Some((read, read_type)))
    }

    fn lower_binding_pattern(
        &mut self, pattern: &Pat, value: HirExpr, ty: &HirType,
        statements: &mut Vec<HirStmt>,
    ) -> Result<(), String> {
        self.lower_binding_pattern_impl(pattern, value, ty, statements, false)
    }

    fn lower_binding_pattern_impl(
        &mut self,
        pattern: &Pat,
        value: HirExpr,
        ty: &HirType,
        statements: &mut Vec<HirStmt>,
        immutable: bool,
    ) -> Result<(), String> {
        // `const [a, ...rest] = stack`: destructure the wrapped array.
        if let (Pat::Array(_), Some(base)) = (pattern, native_base_type(ty).cloned()) {
            let projected = HirExpr::PropAccess(
                Box::new(value),
                ty.clone(),
                NATIVE_BASE_FIELD.to_string(),
            );
            return self.lower_binding_pattern_impl(pattern, projected, &base, statements, immutable);
        }
        if matches!(pattern, Pat::Array(_)) && matches!(ty, HirType::Map(..) | HirType::Set(_)) {
            let entries = self.native_collection_entries(value)?;
            let entries_type = self.infer_expr_type(&entries)?;
            return self.lower_binding_pattern_impl(pattern, entries, &entries_type, statements, immutable);
        }
        if let Pat::Array(array_pattern) = pattern {
            // A dynamic value may be a live iterable instead of an array: collect its prefix
            // into a Json array, then destructure that like any other Json array.
            if matches!(ty, HirType::Json | HirType::JsValue)
                && !matches!(&value, HirExpr::Var(name) if name.starts_with("__thaw_iter_norm_"))
            {
                let norm = self.normalize_dynamic_iterable(array_pattern, value, ty, statements)?;
                return self.lower_binding_pattern_impl(
                    pattern, norm, &HirType::Json, statements, immutable);
            }
        }
        // `const [a, b] = buffer`: the elements are read from a widened copy.
        let value = if matches!(pattern, Pat::Array(_)) { self.bytes_to_f64_array(value)? } else { value };
        let value = if matches!(pattern, Pat::Object(_) | Pat::Array(_)) {
            self.bind_destructure_source_once(
                value, ty, if let Pat::Object(object) = pattern { Some(object) } else { None }, statements)
        } else {
            value
        };
        // `const [a, b] = iterable|generator`: step the iterator only as far as the
        // pattern needs (closing it afterwards), then destructure the collected prefix.
        if let Pat::Array(array_pattern) = pattern {
            if let Some(element) = iterable_element_type(ty).or_else(|| self.class_iterable_element_type(ty)) {
                let collected =
                    self.collect_iterable_prefix(array_pattern, value, ty, &element, statements)?;
                let collected_type = HirType::Array(Box::new(element));
                return self.lower_binding_pattern_impl(
                    pattern, collected, &collected_type, statements, immutable);
            }
        }
        if matches!(pattern, Pat::Object(_) | Pat::Array(_)) {
            if let HirType::Optional(payload) = ty {
                let discriminants = match &value {
                    HirExpr::Var(name) => self.union_discriminants.get(name).cloned(),
                    _ => None,
                };
                statements.push(HirStmt::If(
                    HirExpr::OptionalIsNone(Box::new(value.clone()), payload.as_ref().clone()),
                    vec![HirStmt::Throw(HirExpr::Lit(HirLit::Str(
                        "Cannot destructure undefined".into(),
                    )))],
                    Vec::new(),
                ));
                let unwrapped = format!("__thaw_destructure_optional_{}", self.next_binding);
                self.next_binding += 1;
                self.scope
                    .insert(unwrapped.clone(), payload.as_ref().clone());
                if let Some(discriminants) = discriminants {
                    self.union_discriminants
                        .insert(unwrapped.clone(), discriminants);
                }
                statements.push(HirStmt::Let(
                    unwrapped.clone(),
                    payload.as_ref().clone(),
                    HirExpr::OptionalValue(Box::new(value), payload.as_ref().clone()),
                ));
                return self.lower_binding_pattern_impl(
                    pattern,
                    HirExpr::Var(unwrapped),
                    payload,
                    statements, immutable);
            }
        }
        if ty == &HirType::Str {
            match pattern {
                // `const [a, b] = "hi"`: iterate the string's code points.
                Pat::Array(_) => {
                    let chars = HirExpr::Call(
                        Box::new(HirExpr::Var("__thaw_string_to_array".to_string())),
                        vec![value],
                    );
                    let array_type = HirType::Array(Box::new(HirType::Str));
                    return self.lower_binding_pattern_impl(
                        pattern, chars, &array_type, statements, immutable);
                }
                // `const { length } = "abc"`: each property is an ordinary
                // member read on the (once-bound) string.
                Pat::Object(object) => {
                    let HirExpr::Var(source) = &value else {
                        return Err("string destructuring source must be bound".into());
                    };
                    let source = source.clone();
                    for property in &object.props {
                        let (key, target, default) = match property {
                            ObjectPatProp::Assign(property) => (
                                property.key.id.sym.to_string(),
                                Pat::Ident(property.key.clone()),
                                property.value.as_deref().cloned(),
                            ),
                            ObjectPatProp::KeyValue(property) => {
                                let key = self
                                    .static_object_property_name(&property.key)
                                    .ok_or_else(|| "unsupported object destructuring key".to_string())?;
                                match property.value.as_ref() {
                                    Pat::Assign(with_default) => (
                                        key,
                                        with_default.left.as_ref().clone(),
                                        Some(with_default.right.as_ref().clone()),
                                    ),
                                    other => (key, other.clone(), None),
                                }
                            }
                            ObjectPatProp::Rest(_) => {
                                return Err("object rest cannot destructure a string".into())
                            }
                        };
                        if default.is_some() {
                            return Err("defaults cannot destructure a string".into());
                        }
                        let read = self.lower_expr(&Expr::Member(MemberExpr {
                            span: object.span,
                            obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                                source.clone().into(),
                                object.span,
                            ))),
                            prop: MemberProp::Ident(swc_ecma_ast::IdentName::new(
                                key.into(),
                                object.span,
                            )),
                        }))?;
                        let read_type = self.infer_expr_type(&read)?;
                        self.lower_binding_pattern_impl(
                            &target, read, &read_type, statements, immutable)?;
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        match pattern {
            Pat::Ident(binding) => {
                let array_discriminants = self.hir_array_element_discriminants(&value);
                let property_discriminants = self.hir_object_array_property_discriminants(&value);
                let function_discriminants = self.hir_function_property_discriminants(&value);
                let object_function_discriminants =
                    self.hir_object_function_property_discriminants(&value);
                // A dynamic (`any`) value bound to an annotated native binding is unboxed, like `const s: string = anyValue`
                // (a callback default parameter inferred as `string` over a dynamic regex group).
                let value = match &binding.type_ann {
                    Some(annotation)
                        if matches!(self.infer_expr_type(&value)?, HirType::Json | HirType::JsValue) =>
                    {
                        let annotated =
                            lower_ts_type(&annotation.type_ann, self.interfaces, self.generic_interfaces)?;
                        if annotated == HirType::Json {
                            value
                        } else {
                            self.coerce_to_declared(&annotated, value)?
                        }
                    }
                    _ => value,
                };
                let binding_type = if let Some(annotation) = &binding.type_ann {
                    let annotated = lower_ts_type(
                        &annotation.type_ann,
                        self.interfaces,
                        self.generic_interfaces,
                    )?;
                    self.expect_type(&annotated, &value, "destructured binding")?;
                    annotated
                } else {
                    ty.clone()
                };
                let name = self.bind_decl_local(binding.id.sym.as_ref(), binding_type.clone(), immutable);
                if let Some(discriminants) = array_discriminants {
                    self.array_element_discriminants
                        .insert(name.clone(), discriminants);
                }
                if let Some(discriminants) = property_discriminants {
                    self.object_array_property_discriminants
                        .insert(name.clone(), discriminants);
                }
                if let Some(discriminants) = function_discriminants {
                    if let Some(value) = discriminants.value {
                        self.function_value_discriminants
                            .insert(name.clone(), value);
                    }
                    if let Some(array) = discriminants.array {
                        self.function_value_array_discriminants
                            .insert(name.clone(), array);
                    }
                    if !discriminants.nested_array.is_empty() {
                        self.function_value_nested_array_discriminants
                            .insert(name.clone(), discriminants.nested_array);
                    }
                    if !discriminants.object.is_empty() {
                        self.function_value_object_array_property_discriminants
                            .insert(name.clone(), discriminants.object);
                    }
                    if !discriminants.functions.is_empty() {
                        self.function_value_object_function_property_discriminants
                            .insert(name.clone(), discriminants.functions);
                    }
                }
                if let Some(discriminants) = object_function_discriminants {
                    self.object_function_property_discriminants
                        .insert(name.clone(), discriminants);
                }
                statements.push(HirStmt::Let(name, binding_type, value));
                Ok(())
            }
            Pat::Object(pattern) => {
                if let HirType::Dictionary(element) = ty {
                    return self.lower_dictionary_object_binding_pattern(
                        pattern,
                        value,
                        element,
                        statements, immutable);
                }
                // A live object is destructured through its `any` view, which reads its properties.
                if ty == &HirType::JsValue {
                    let view = self.coerce_to_declared(&HirType::Json, value)?;
                    let name = format!("__thaw_destructure_live_{}", self.next_binding);
                    self.next_binding += 1;
                    self.scope.insert(name.clone(), HirType::Json);
                    statements.push(HirStmt::Let(name.clone(), HirType::Json, view));
                    return self.lower_dictionary_object_binding_pattern(
                        pattern, HirExpr::Var(name), &HirType::Json, statements, immutable);
                }
                if ty == &HirType::Json {
                    // A `Json`-typed (`any`) object has no compile-time-
                    // known field set, same as `Dictionary(Json)` --
                    // "every property, whatever its key, reads back as
                    // `Json`" is exactly what `Dictionary`'s own
                    // machinery already implements (dynamic `JsonKey`
                    // reads, `__thaw_json_has_own`-checked defaults, the
                    // same runtime representation), so reuse it directly
                    // rather than duplicating it. Previously errored
                    // outright ("object pattern cannot destructure
                    // Json") even for the simplest case, `const {a} =
                    // someAnyValue`.
                    return self.lower_dictionary_object_binding_pattern(
                        pattern,
                        value,
                        &HirType::Json,
                        statements, immutable);
                }
                if let HirType::Union(elements) = ty {
                    return self
                        .lower_union_object_binding_pattern(pattern, value, elements, statements, immutable);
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
                            if read.is_none() {
                                let default = property
                                    .value
                                    .as_ref()
                                    .ok_or_else(|| format!("object has no field `{key}`"))?;
                                let default = self.lower_expr(default)?;
                                let default_type = self.infer_expr_type(&default)?;
                                self.lower_binding_pattern_impl(
                                    &Pat::Ident(property.key.clone()),
                                    default,
                                    &default_type,
                                    statements, immutable)?;
                                continue;
                            }
                            let (mut field_value, field_type) = read.expect("missing field handled above");
                            let mut binding_type = field_type.clone();
                            if let Some(default) = &property.value {
                                let default = self.lower_field_default(default, &field_type)?;
                                field_value = self.lower_undefined_default(field_value, default)?;
                                binding_type = self.infer_expr_type(&field_value)?;
                            }
                            self.lower_binding_pattern_impl(
                                &Pat::Ident(property.key.clone()),
                                field_value,
                                &binding_type,
                                statements, immutable)?;
                        }
                        ObjectPatProp::KeyValue(property) => {
                            let key = self
                                .static_object_property_name(&property.key)
                                .ok_or_else(|| "unsupported object destructuring key".to_string())?;
                            let read = self.destructured_property_read(&value, ty, fields, &key)?;
                            used.insert(key.clone());
                            if read.is_none() {
                                let Pat::Assign(default) = property.value.as_ref() else {
                                    return Err(format!("object has no field `{key}`"));
                                };
                                let value = self.lower_expr(&default.right)?;
                                let value_type = self.infer_expr_type(&value)?;
                                self.lower_binding_pattern_impl(
                                    &default.left,
                                    value,
                                    &value_type,
                                    statements, immutable)?;
                                continue;
                            }
                            let (field_value, field_type) = read.expect("missing field handled above");
                            self.lower_binding_pattern_impl(
                                &property.value,
                                field_value,
                                &field_type,
                                statements, immutable)?;
                        }
                        ObjectPatProp::Rest(rest) => {
                            let omitted = used.iter().cloned().collect::<Vec<_>>();
                            let (rest_value, rest_type) = self.lower_fixed_object_rest_copy(
                                value.clone(), fields, &omitted,
                            )?;
                            self.lower_binding_pattern_impl(
                                &rest.arg,
                                rest_value,
                                &rest_type,
                                statements, immutable)?;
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
                        return self.lower_union_tuple_binding_pattern(
                            pattern, value, elements, statements, immutable);
                    }
                    if elements
                        .iter()
                        .all(|element| matches!(element, HirType::Array(_)))
                    {
                        let (flattened, flattened_type) =
                            self.lower_union_array_sequence(value, elements)?;
                        let name = format!("__thaw_destructure_union_array_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), flattened_type.clone());
                        statements.push(HirStmt::Let(name.clone(), flattened_type.clone(), flattened));
                        return self.lower_binding_pattern_impl(
                            &Pat::Array(pattern.clone()),
                            HirExpr::Var(name),
                            &flattened_type,
                            statements, immutable);
                    }
                }
                if let HirType::Array(element) = ty {
                    // Unlike `HirType::Tuple` below (a fixed, compile-
                    // time-known arity), a homogeneous `T[]` has no
                    // statically-known length -- `const [a, b, c] = arr;`
                    // destructuring more positions than `arr` actually
                    // has at runtime previously read raw, unchecked
                    // memory past the array's own allocation via a bare
                    // `TypedIndex` (real, reproducible: reads garbage,
                    // not `undefined`, and can segfault) instead of the
                    // real spec answer, `undefined`. `lower_array_index`
                    // (already used for an ordinary possibly-sparse
                    // `arr[i]` read elsewhere) is the same bounds/
                    // presence-checked read, wrapping the result in
                    // `array_read_type(element)` (`Optional`/`Nullable`/
                    // `Nullish`/a `T | undefined` union, whichever
                    // already fits `element`) so a missing position
                    // reads as real `undefined` and a `= default`
                    // pattern (`Pat::Assign`, handled by the recursive
                    // call below) applies correctly.
                    let array_type = ty.clone();
                    for (index, element_pattern) in pattern.elems.iter().enumerate() {
                        let Some(element_pattern) = element_pattern else {
                            continue;
                        };
                        if let Pat::Rest(rest) = element_pattern {
                            let rest_value = HirExpr::Call(
                                Box::new(HirExpr::Var("__thaw_array_rest".into())),
                                vec![
                                    value.clone(),
                                    HirExpr::Lit(HirLit::F64(index as f64)),
                                    HirExpr::Lit(HirLit::F64(f64::INFINITY)),
                                ],
                            );
                            self.lower_binding_pattern_impl(
                                &rest.arg,
                                rest_value,
                                ty,
                                statements, immutable)?;
                            break;
                        }
                        let read_type = Self::array_read_type(element);
                        let read = self.lower_array_index(
                            value.clone(),
                            array_type.clone(),
                            element.as_ref().clone(),
                            HirExpr::Lit(HirLit::F64(index as f64)),
                        )?;
                        self.lower_binding_pattern_impl(
                            element_pattern,
                            read,
                            &read_type,
                            statements, immutable)?;
                    }
                    return Ok(());
                }
                if *ty == HirType::Json {
                    for (index, element_pattern) in pattern.elems.iter().enumerate() {
                        let Some(element_pattern) = element_pattern else {
                            continue;
                        };
                        if let Pat::Rest(rest) = element_pattern {
                            self.lower_binding_pattern_impl(
                                &rest.arg,
                                HirExpr::Call(
                                    Box::new(HirExpr::Var("__thaw_json_array_slice".into())),
                                    vec![
                                        value.clone(),
                                        HirExpr::Lit(HirLit::F64(index as f64)),
                                    ],
                                ),
                                &HirType::Json,
                                statements, immutable)?;
                            break;
                        }
                        self.lower_binding_pattern_impl(
                            element_pattern,
                            HirExpr::JsonIndex(
                                Box::new(value.clone()),
                                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            ),
                            &HirType::Json,
                            statements, immutable)?;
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
                        self.lower_binding_pattern_impl(&rest.arg, rest_value, &rest_type, statements, immutable)?;
                        break;
                    }
                    let element_type = elements
                        .get(index)
                        .cloned()
                        .ok_or_else(|| format!("tuple pattern index {index} is out of bounds"))?;
                    self.lower_binding_pattern_impl(
                        element_pattern,
                        HirExpr::TypedIndex(
                            Box::new(value.clone()),
                            Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                            element_type.clone(),
                        ),
                        &element_type,
                        statements, immutable)?;
                }
                Ok(())
            }
            Pat::Assign(assign) => {
                let declared_type = if parameter_has_explicit_type_annotation(&assign.left) {
                    Some(
                        lower_param(
                            &assign.left,
                            self.interfaces,
                            self.generic_interfaces,
                            false,
                            &HashMap::new(),
                        )?
                        .ty,
                    )
                } else {
                    None
                };
                let contextual_type = declared_type.as_ref().map(|ty| {
                    if matches!(&*assign.right, Expr::Array(_)) {
                        match ty {
                            HirType::Optional(inner)
                            | HirType::Nullable(inner)
                            | HirType::Nullish(inner) => inner.as_ref(),
                            _ => ty,
                        }
                    } else {
                        ty
                    }
                });
                let mut default = self.lower_expr_with_expected_type(&assign.right, contextual_type)?;
                let fallback_source_type = self.infer_expr_type(&default)?;
                let value_context = match (declared_type.as_ref(), &fallback_source_type) {
                    (Some(HirType::Optional(payload)), HirType::Undefined | HirType::Optional(_) | HirType::Nullish(_)) => {
                        Some(HirType::Optional(payload.clone()))
                    }
                    (Some(HirType::Optional(payload)), _) => Some(payload.as_ref().clone()),
                    (Some(HirType::Nullish(payload)), HirType::Undefined | HirType::Optional(_) | HirType::Nullish(_)) => {
                        Some(HirType::Nullish(payload.clone()))
                    }
                    (Some(HirType::Nullish(payload)), _) => Some(HirType::Nullable(payload.clone())),
                    _ => contextual_type.cloned(),
                };
                if let Some(value_context) = value_context.as_ref() {
                    if !matches!(fallback_source_type, HirType::Null | HirType::Undefined) {
                        default = self.coerce_to_declared(value_context, default)?;
                    }
                    if matches!(value_context, HirType::Tuple(_)) {
                        default = HirExpr::TypedClosure(value_context.clone(), Box::new(default));
                    }
                }
                let default_type = self.infer_expr_type(&default)?;
                let value = self.lower_undefined_default_with_type(
                    value,
                    default,
                    declared_type.clone(),
                    Some(fallback_source_type),
                )?;
                let value_type = self.infer_expr_type(&value)?;
                let mut binding_pattern = assign.left.as_ref().clone();
                let narrowed_annotation = match declared_type.as_ref() {
                    Some(HirType::Optional(payload)) => value_type == **payload,
                    Some(HirType::Nullish(payload)) => matches!(
                        &value_type,
                        HirType::Nullable(result_payload) | HirType::Optional(result_payload)
                            if result_payload == payload
                    ) || value_type == **payload,
                    _ => false,
                };
                if narrowed_annotation {
                    if let Pat::Ident(binding) = &mut binding_pattern {
                        binding.type_ann = None;
                    }
                }
                self.lower_binding_pattern_impl(&binding_pattern, value, &value_type, statements, immutable)?;
                if let Pat::Ident(binding) = assign.left.as_ref() {
                    self.destructuring_default_types
                        .insert(self.resolve_binding(binding.id.sym.as_ref()), default_type);
                }
                Ok(())
            }
            Pat::Rest(_) => Err("rest patterns are only valid inside object/array patterns".into()),
            _ => Err("unsupported destructuring binding pattern".into()),
        }
    }

    fn lower_union_object_binding_pattern(
        &mut self,
        pattern: &swc_ecma_ast::ObjectPat,
        value: HirExpr,
        elements: &[HirType],
        statements: &mut Vec<HirStmt>,
        immutable: bool,
    ) -> Result<(), String> {
        let discriminants = match &value {
            HirExpr::Var(name) => self.union_discriminants.get(name).cloned(),
            _ => None,
        };
        let mut extracted = Vec::new();
        let mut discriminant_bindings = Vec::new();
        let mut used = BTreeSet::new();
        for property in &pattern.props {
            match property {
                ObjectPatProp::Assign(property) => {
                    let key = property.key.id.sym.to_string();
                    let mut source_types =
                        Self::union_destructured_property_source_types(elements, &key)?;
                    let mut field_value =
                        self.lower_union_property_read(value.clone(), elements, &key)?;
                    let mut field_type = self.infer_expr_type(&field_value)?;
                    used.insert(key.clone());
                    if let Some(default) = &property.value {
                        let default = self.lower_field_default(default, &field_type)?;
                        let default_type = self.infer_expr_type(&default)?;
                        field_value = self.lower_undefined_default(field_value, default)?;
                        field_type = self.infer_expr_type(&field_value)?;
                        source_types = Self::defaulted_destructured_source_types(
                            &source_types,
                            &default_type,
                        )?;
                    }
                    self.lower_binding_pattern_impl(
                        &Pat::Ident(property.key.clone()),
                        field_value,
                        &field_type,
                        statements, immutable)?;
                    if property.value.is_none() {
                        let name = self.resolve_binding(property.key.id.sym.as_ref());
                        discriminant_bindings.push((key, name.clone()));
                    }
                    extracted.push(CorrelatedDestructuredBinding {
                        name: self.resolve_binding(property.key.id.sym.as_ref()),
                        ty: field_type,
                        source_types,
                    });
                }
                ObjectPatProp::KeyValue(property) => {
                    let key = self
                        .static_object_property_name(&property.key)
                        .ok_or_else(|| "unsupported object destructuring key".to_string())?;
                    let source_types =
                        Self::union_destructured_property_source_types(elements, &key)?;
                    let field_value =
                        self.lower_union_property_read(value.clone(), elements, &key)?;
                    let field_type = self.infer_expr_type(&field_value)?;
                    used.insert(key.clone());
                    self.lower_binding_pattern_impl(
                        &property.value,
                        field_value,
                        &field_type,
                        statements, immutable)?;
                    if let Pat::Ident(binding) = property.value.as_ref() {
                        discriminant_bindings
                            .push((key.clone(), self.resolve_binding(binding.id.sym.as_ref())));
                    }
                    self.collect_correlated_destructured_bindings(
                        &property.value,
                        &source_types,
                        &mut extracted,
                    )?;
                }
                ObjectPatProp::Rest(rest) => {
                    let source_types = Self::union_destructured_rest_source_types(elements, &used)?;
                    let (rest_value, rest_type) =
                        self.lower_union_object_rest(value.clone(), elements, &used)?;
                    self.lower_binding_pattern_impl(&rest.arg, rest_value, &rest_type, statements, immutable)?;
                    self.collect_correlated_destructured_bindings(
                        &rest.arg,
                        &source_types,
                        &mut extracted,
                    )?;
                }
            }
        }
        if let Some(discriminants) = discriminants {
            self.register_destructured_union_correlations(
                elements,
                &discriminants,
                &discriminant_bindings,
                &extracted,
            )?;
        }
        Ok(())
    }

    fn lower_union_tuple_binding_pattern(
        &mut self,
        pattern: &swc_ecma_ast::ArrayPat,
        value: HirExpr,
        elements: &[HirType],
        statements: &mut Vec<HirStmt>,
        immutable: bool,
    ) -> Result<(), String> {
        for (index, element_pattern) in pattern.elems.iter().enumerate() {
            let Some(element_pattern) = element_pattern else {
                continue;
            };
            if let Pat::Rest(rest) = element_pattern {
                let (rest_value, rest_type) =
                    self.lower_union_tuple_rest(value.clone(), elements, index)?;
                self.lower_binding_pattern_impl(&rest.arg, rest_value, &rest_type, statements, immutable)?;
                break;
            }
            let element_value =
                self.lower_union_tuple_index_read(value.clone(), elements, index)?;
            let element_type = self.infer_expr_type(&element_value)?;
            self.lower_binding_pattern_impl(element_pattern, element_value, &element_type, statements, immutable)?;
        }
        Ok(())
    }

    fn lower_union_object_assignment_pattern(
        &mut self,
        pattern: &swc_ecma_ast::ObjectPat,
        value: HirExpr,
        elements: &[HirType],
        statements: &mut Vec<HirStmt>,
    ) -> Result<(), String> {
        let discriminants = match &value {
            HirExpr::Var(name) => self.union_discriminants.get(name).cloned(),
            _ => None,
        };
        let mut discriminant_bindings = Vec::new();
        let mut used = BTreeSet::new();
        for property in &pattern.props {
            match property {
                ObjectPatProp::Assign(property) => {
                    let key = property.key.id.sym.to_string();
                    let mut field_value =
                        self.lower_union_property_read(value.clone(), elements, &key)?;
                    let mut field_type = self.infer_expr_type(&field_value)?;
                    used.insert(key.clone());
                    if let Some(default) = &property.value {
                        let default = self.lower_field_default(default, &field_type)?;
                        field_value = self.lower_undefined_default(field_value, default)?;
                        field_type = self.infer_expr_type(&field_value)?;
                    }
                    self.lower_assignment_pattern(
                        &Pat::Ident(property.key.clone()),
                        field_value,
                        &field_type,
                        statements,
                    )?;
                    if property.value.is_none() {
                        discriminant_bindings
                            .push((key, self.resolve_binding(property.key.id.sym.as_ref())));
                    }
                }
                ObjectPatProp::KeyValue(property) => {
                    let key = self
                        .static_object_property_name(&property.key)
                        .ok_or_else(|| "unsupported object destructuring key".to_string())?;
                    let field_value =
                        self.lower_union_property_read(value.clone(), elements, &key)?;
                    let field_type = self.infer_expr_type(&field_value)?;
                    used.insert(key.clone());
                    self.lower_assignment_pattern(
                        &property.value,
                        field_value,
                        &field_type,
                        statements,
                    )?;
                    if let Pat::Ident(binding) = property.value.as_ref() {
                        discriminant_bindings
                            .push((key, self.resolve_binding(binding.id.sym.as_ref())));
                    }
                }
                ObjectPatProp::Rest(rest) => {
                    let (rest_value, rest_type) =
                        self.lower_union_object_rest(value.clone(), elements, &used)?;
                    self.lower_assignment_pattern(&rest.arg, rest_value, &rest_type, statements)?;
                }
            }
        }
        if let Some(discriminants) = discriminants {
            let source_types = elements
                .iter()
                .cloned()
                .map(|element| vec![element])
                .collect::<Vec<_>>();
            let mut extracted = Vec::new();
            self.collect_correlated_destructured_bindings(
                &Pat::Object(pattern.clone()),
                &source_types,
                &mut extracted,
            )?;
            self.register_destructured_union_correlations(
                elements,
                &discriminants,
                &discriminant_bindings,
                &extracted,
            )?;
        }
        Ok(())
    }

    fn lower_union_tuple_assignment_pattern(
        &mut self,
        pattern: &swc_ecma_ast::ArrayPat,
        value: HirExpr,
        elements: &[HirType],
        statements: &mut Vec<HirStmt>,
    ) -> Result<(), String> {
        for (index, element_pattern) in pattern.elems.iter().enumerate() {
            let Some(element_pattern) = element_pattern else {
                continue;
            };
            if let Pat::Rest(rest) = element_pattern {
                let (rest_value, rest_type) =
                    self.lower_union_tuple_rest(value.clone(), elements, index)?;
                self.lower_assignment_pattern(&rest.arg, rest_value, &rest_type, statements)?;
                break;
            }
            let element_value =
                self.lower_union_tuple_index_read(value.clone(), elements, index)?;
            let element_type = self.infer_expr_type(&element_value)?;
            self.lower_assignment_pattern(
                element_pattern,
                element_value,
                &element_type,
                statements,
            )?;
        }
        Ok(())
    }

    fn lower_union_tuple_index_read(
        &mut self,
        value: HirExpr,
        elements: &[HirType],
        index: usize,
    ) -> Result<HirExpr, String> {
        let mut element_types = Vec::new();
        for element in elements {
            let HirType::Tuple(tuple) = element else {
                return Err("union array pattern requires tuple members".into());
            };
            let element_type = tuple
                .get(index)
                .cloned()
                .ok_or_else(|| format!("tuple pattern index {index} is out of bounds"))?;
            if !element_types.contains(&element_type) {
                element_types.push(element_type);
            }
        }
        let result_type = match element_types.as_slice() {
            [element] => element.clone(),
            element_types => {
                let mut members = Vec::new();
                for element_type in element_types {
                    Self::flatten_property_union_members(element_type, &mut members)?;
                }
                match members.as_slice() {
                    [member] => member.clone(),
                    _ => HirType::Union(members),
                }
            }
        };
        let parameter = "__thaw_union_tuple_value".to_string();
        let mut body = Vec::new();
        for (source_index, element) in elements.iter().enumerate() {
            let HirType::Tuple(tuple) = element else {
                unreachable!()
            };
            let element_type = tuple[index].clone();
            let item = HirExpr::TypedIndex(
                Box::new(HirExpr::UnionValue(
                    Box::new(HirExpr::Var(parameter.clone())),
                    source_index,
                    elements.to_vec(),
                )),
                Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                element_type.clone(),
            );
            let returns = if element_types.len() == 1 {
                vec![HirStmt::Return(Some(item))]
            } else {
                self.lower_flattened_property_return(item, &element_type, &result_type)?
            };
            if source_index + 1 == elements.len() {
                body.extend(returns);
            } else {
                body.push(HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(
                            Box::new(HirExpr::Var(parameter.clone())),
                            elements.to_vec(),
                        )),
                        Box::new(HirExpr::Lit(HirLit::F64(source_index as f64))),
                    ),
                    returns,
                    Vec::new(),
                ));
            }
        }
        Ok(HirExpr::Call(
            Box::new(HirExpr::Lambda(
                Vec::new(),
                vec![HirParam {
                    name: parameter,
                    ty: HirType::Union(elements.to_vec()),
                }],
                result_type,
                Box::new(HirExpr::Block(body)),
            )),
            vec![value],
        ))
    }

    fn lower_union_tuple_rest(
        &mut self,
        value: HirExpr,
        elements: &[HirType],
        start: usize,
    ) -> Result<(HirExpr, HirType), String> {
        let mut rest_types = Vec::new();
        for element in elements {
            let HirType::Tuple(tuple) = element else {
                return Err("union array rest requires tuple members".into());
            };
            let remaining = tuple.get(start..).unwrap_or_default().to_vec();
            let rest_type = if remaining.is_empty() {
                HirType::Array(Box::new(HirType::F64))
            } else if remaining
                .first()
                .is_some_and(|first| remaining.iter().all(|element| element == first))
            {
                HirType::Array(Box::new(remaining.first().cloned().unwrap_or(HirType::F64)))
            } else {
                HirType::Tuple(remaining)
            };
            if !rest_types.contains(&rest_type) {
                rest_types.push(rest_type);
            }
        }
        let result_type = match rest_types.as_slice() {
            [rest] => rest.clone(),
            rests => HirType::Union(rests.to_vec()),
        };
        let parameter = "__thaw_union_tuple_rest_value".to_string();
        let mut body = Vec::new();
        for (source_index, element) in elements.iter().enumerate() {
            let HirType::Tuple(tuple) = element else {
                unreachable!()
            };
            let member = HirExpr::UnionValue(
                Box::new(HirExpr::Var(parameter.clone())),
                source_index,
                elements.to_vec(),
            );
            let rest = HirExpr::ArrayLit(
                tuple.get(start..).unwrap_or_default()
                    .iter()
                    .enumerate()
                    .map(|(offset, ty)| {
                        HirExpr::TypedIndex(
                            Box::new(member.clone()),
                            Box::new(HirExpr::Lit(HirLit::F64((start + offset) as f64))),
                            ty.clone(),
                        )
                    })
                    .collect(),
            );
            let rest = self.coerce_to_declared(&result_type, rest)?;
            if source_index + 1 == elements.len() {
                body.push(HirStmt::Return(Some(rest)));
            } else {
                body.push(HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(
                            Box::new(HirExpr::Var(parameter.clone())),
                            elements.to_vec(),
                        )),
                        Box::new(HirExpr::Lit(HirLit::F64(source_index as f64))),
                    ),
                    vec![HirStmt::Return(Some(rest))],
                    Vec::new(),
                ));
            }
        }
        Ok((
            HirExpr::Call(
                Box::new(HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam {
                        name: parameter,
                        ty: HirType::Union(elements.to_vec()),
                    }],
                    result_type.clone(),
                    Box::new(HirExpr::Block(body)),
                )),
                vec![value],
            ),
            result_type,
        ))
    }

    fn union_destructured_property_source_types(
        elements: &[HirType],
        property: &str,
    ) -> Result<Vec<Vec<HirType>>, String> {
        elements
            .iter()
            .map(|element| {
                if *element == HirType::Undefined {
                    return Ok(Vec::new());
                }
                let HirType::Object(fields) = element else {
                    return Err("correlated destructuring requires object members".into());
                };
                fields
                    .iter()
                    .find(|(name, _)| name == property)
                    .map(|(_, ty)| vec![ty.clone()])
                    .ok_or_else(|| format!("object has no field `{property}`"))
            })
            .collect()
    }

    fn union_destructured_rest_source_types(
        elements: &[HirType],
        used: &BTreeSet<Symbol>,
    ) -> Result<Vec<Vec<HirType>>, String> {
        elements
            .iter()
            .map(|element| {
                let HirType::Object(fields) = element else {
                    return Err("correlated destructuring requires object members".into());
                };
                Ok(vec![HirType::Object(
                    fields
                        .iter()
                        .filter(|(name, _)| !used.contains(name))
                        .cloned()
                        .collect(),
                )])
            })
            .collect()
    }

    fn defaulted_destructured_source_types(
        source_types: &[Vec<HirType>],
        default_type: &HirType,
    ) -> Result<Vec<Vec<HirType>>, String> {
        let mut default_members = Vec::new();
        Self::flatten_property_union_members(default_type, &mut default_members)?;
        source_types
            .iter()
            .map(|source_group| {
                let mut input_members = Vec::new();
                for source_type in source_group {
                    Self::flatten_property_union_members(source_type, &mut input_members)?;
                }
                let mut output = Vec::new();
                for member in input_members {
                    if member == HirType::Undefined {
                        for default in &default_members {
                            if !output.contains(default) {
                                output.push(default.clone());
                            }
                        }
                    } else if !output.contains(&member) {
                        output.push(member);
                    }
                }
                Ok(output)
            })
            .collect()
    }

    fn nested_destructured_property_source_types(
        source_types: &[Vec<HirType>],
        property: &str,
    ) -> Result<Vec<Vec<HirType>>, String> {
        source_types
            .iter()
            .map(|source_group| {
                let mut fields_for_source = Vec::new();
                for source in source_group {
                    let options = match source {
                        HirType::Union(elements)
                            if elements
                                .iter()
                                .all(|element| matches!(element, HirType::Object(_))) =>
                        {
                            elements.as_slice()
                        }
                        other => std::slice::from_ref(other),
                    };
                    for option in options {
                        let HirType::Object(fields) = option else {
                            return Err(format!(
                                "nested object pattern cannot destructure {option:?}"
                            ));
                        };
                        let field = fields
                            .iter()
                            .find(|(name, _)| name == property)
                            .map(|(_, ty)| ty.clone())
                            .ok_or_else(|| format!("object has no field `{property}`"))?;
                        if !fields_for_source.contains(&field) {
                            fields_for_source.push(field);
                        }
                    }
                }
                Ok(fields_for_source)
            })
            .collect()
    }

    fn nested_destructured_rest_source_types(
        source_types: &[Vec<HirType>],
        used: &BTreeSet<Symbol>,
    ) -> Result<Vec<Vec<HirType>>, String> {
        source_types
            .iter()
            .map(|source_group| {
                let mut rests = Vec::new();
                for source in source_group {
                    let options = match source {
                        HirType::Union(elements)
                            if elements
                                .iter()
                                .all(|element| matches!(element, HirType::Object(_))) =>
                        {
                            elements.as_slice()
                        }
                        other => std::slice::from_ref(other),
                    };
                    for option in options {
                        let HirType::Object(fields) = option else {
                            return Err(format!(
                                "nested object rest cannot destructure {option:?}"
                            ));
                        };
                        let rest = HirType::Object(
                            fields
                                .iter()
                                .filter(|(name, _)| !used.contains(name))
                                .cloned()
                                .collect(),
                        );
                        if !rests.contains(&rest) {
                            rests.push(rest);
                        }
                    }
                }
                Ok(rests)
            })
            .collect()
    }

    fn nested_destructured_index_source_types(
        source_types: &[Vec<HirType>],
        index: usize,
    ) -> Result<Vec<Vec<HirType>>, String> {
        source_types
            .iter()
            .map(|source_group| {
                let mut values = Vec::new();
                for source in source_group {
                    let options = match source {
                        HirType::Union(elements)
                            if elements
                                .iter()
                                .all(|element| matches!(element, HirType::Tuple(_))) =>
                        {
                            elements.as_slice()
                        }
                        other => std::slice::from_ref(other),
                    };
                    for option in options {
                        let HirType::Tuple(tuple) = option else {
                            return Err(format!(
                                "nested array pattern cannot destructure {option:?}"
                            ));
                        };
                        let value = tuple.get(index).cloned().ok_or_else(|| {
                            format!("tuple pattern index {index} is out of bounds")
                        })?;
                        if !values.contains(&value) {
                            values.push(value);
                        }
                    }
                }
                Ok(values)
            })
            .collect()
    }

    fn nested_destructured_tuple_rest_source_types(
        source_types: &[Vec<HirType>],
        start: usize,
    ) -> Result<Vec<Vec<HirType>>, String> {
        source_types
            .iter()
            .map(|source_group| {
                let mut rests = Vec::new();
                for source in source_group {
                    let options = match source {
                        HirType::Union(elements)
                            if elements
                                .iter()
                                .all(|element| matches!(element, HirType::Tuple(_))) =>
                        {
                            elements.as_slice()
                        }
                        other => std::slice::from_ref(other),
                    };
                    for option in options {
                        let HirType::Tuple(tuple) = option else {
                            return Err(format!("nested array rest cannot destructure {option:?}"));
                        };
                        let remaining = tuple.get(start..).unwrap_or_default().to_vec();
                        let rest = if remaining.is_empty() {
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
                        if !rests.contains(&rest) {
                            rests.push(rest);
                        }
                    }
                }
                Ok(rests)
            })
            .collect()
    }

    fn collect_correlated_destructured_bindings(
        &self,
        pattern: &Pat,
        source_types: &[Vec<HirType>],
        bindings: &mut Vec<CorrelatedDestructuredBinding>,
    ) -> Result<(), String> {
        match pattern {
            Pat::Ident(binding) => {
                let name = self.resolve_binding(binding.id.sym.as_ref());
                let ty = self
                    .scope
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| format!("unknown destructured binding `{name}`"))?;
                bindings.push(CorrelatedDestructuredBinding {
                    name,
                    ty,
                    source_types: source_types.to_vec(),
                });
            }
            Pat::Object(pattern) => {
                let mut used = BTreeSet::new();
                for property in &pattern.props {
                    match property {
                        ObjectPatProp::Assign(property) => {
                            let key = property.key.id.sym.to_string();
                            used.insert(key.clone());
                            if property.value.is_none() {
                                let nested = Self::nested_destructured_property_source_types(
                                    source_types,
                                    &key,
                                )?;
                                self.collect_correlated_destructured_bindings(
                                    &Pat::Ident(property.key.clone()),
                                    &nested,
                                    bindings,
                                )?;
                            }
                        }
                        ObjectPatProp::KeyValue(property) => {
                            let key = match &property.key {
                                PropName::Ident(key) => key.sym.to_string(),
                                PropName::Str(key) => key.value.to_string_lossy().into_owned(),
                                PropName::Computed(computed) => match computed.expr.as_ref() {
                                    Expr::Lit(Lit::Str(key)) => {
                                        key.value.to_string_lossy().into_owned()
                                    }
                                    _ => return Ok(()),
                                },
                                _ => return Ok(()),
                            };
                            used.insert(key.clone());
                            let nested = Self::nested_destructured_property_source_types(
                                source_types,
                                &key,
                            )?;
                            self.collect_correlated_destructured_bindings(
                                &property.value,
                                &nested,
                                bindings,
                            )?;
                        }
                        ObjectPatProp::Rest(rest) => {
                            let nested =
                                Self::nested_destructured_rest_source_types(source_types, &used)?;
                            self.collect_correlated_destructured_bindings(
                                &rest.arg, &nested, bindings,
                            )?;
                        }
                    }
                }
            }
            Pat::Array(pattern) => {
                for (index, element) in pattern.elems.iter().enumerate() {
                    let Some(element) = element else { continue };
                    if let Pat::Rest(rest) = element {
                        let nested =
                            Self::nested_destructured_tuple_rest_source_types(source_types, index)?;
                        self.collect_correlated_destructured_bindings(
                            &rest.arg, &nested, bindings,
                        )?;
                        break;
                    }
                    let nested = Self::nested_destructured_index_source_types(source_types, index)?;
                    self.collect_correlated_destructured_bindings(element, &nested, bindings)?;
                }
            }
            Pat::Assign(assign) => {
                let default_type = match assign.left.as_ref() {
                    Pat::Ident(binding) => self
                        .destructuring_default_types
                        .get(&self.resolve_binding(binding.id.sym.as_ref())),
                    _ => None,
                };
                if let Some(default_type) = default_type {
                    let transformed =
                        Self::defaulted_destructured_source_types(source_types, default_type)?;
                    self.collect_correlated_destructured_bindings(
                        &assign.left,
                        &transformed,
                        bindings,
                    )?;
                }
            }
            Pat::Rest(_) => {}
            _ => {}
        }
        Ok(())
    }

    fn register_destructured_union_correlations(
        &mut self,
        source_elements: &[HirType],
        discriminants: &HashMap<Symbol, Vec<Option<HirLit>>>,
        discriminant_bindings: &[(Symbol, Symbol)],
        extracted: &[CorrelatedDestructuredBinding],
    ) -> Result<(), String> {
        let targets = extracted
            .iter()
            .filter_map(|binding| {
                let HirType::Union(result_elements) = &binding.ty else {
                    return None;
                };
                let source_members = binding
                    .source_types
                    .iter()
                    .map(|source_types| {
                        let mut flattened = Vec::new();
                        for source_type in source_types {
                            Self::flatten_property_union_members(source_type, &mut flattened)?;
                        }
                        flattened
                            .iter()
                            .map(|member| {
                                result_elements
                                    .iter()
                                    .position(|result| result == member)
                                    .ok_or_else(|| {
                                        format!(
                                            "correlated binding `{}` lost union member {member:?}",
                                            binding.name
                                        )
                                    })
                            })
                            .collect::<Result<Vec<_>, String>>()
                    })
                    .collect::<Result<Vec<_>, String>>();
                Some(source_members.map(|source_members| CorrelatedUnionTarget {
                    name: binding.name.clone(),
                    elements: result_elements.clone(),
                    source_members,
                }))
            })
            .collect::<Result<Vec<_>, String>>()?;
        if targets.is_empty() {
            return Ok(());
        }
        for (property, name) in discriminant_bindings {
            let Some(literals) = discriminants.get(property) else {
                continue;
            };
            if literals.len() == source_elements.len()
                && literals.iter().zip(source_elements).all(|(value, element)| {
                    value.is_some() || *element == HirType::Undefined
                })
                && literals
                    .iter()
                    .skip(1)
                    .any(|literal| literal != &literals[0])
            {
                self.destructured_union_correlations.insert(
                    name.clone(),
                    DestructuredUnionCorrelation {
                        literals: literals.clone(),
                        targets: targets.clone(),
                    },
                );
            }
        }
        Ok(())
    }

    fn invalidate_destructured_union_correlation(&mut self, name: &str) {
        self.destructured_union_correlations.remove(name);
        for correlation in self.destructured_union_correlations.values_mut() {
            correlation.targets.retain(|target| target.name != name);
        }
    }

    fn propagate_destructured_union_alias(&mut self, source: &str, alias: &str) {
        if let Some(correlation) = self.destructured_union_correlations.get(source).cloned() {
            self.destructured_union_correlations
                .insert(alias.to_string(), correlation);
        }
        for correlation in self.destructured_union_correlations.values_mut() {
            let Some(source_target) = correlation
                .targets
                .iter()
                .find(|target| target.name == source)
                .cloned()
            else {
                continue;
            };
            if correlation
                .targets
                .iter()
                .any(|target| target.name == alias)
            {
                continue;
            }
            let Some(HirType::Union(alias_elements)) = self.scope.get(alias) else {
                continue;
            };
            let mut source_members = Vec::with_capacity(source_target.source_members.len());
            let mut compatible = true;
            for source_group in &source_target.source_members {
                let mut aliases = Vec::new();
                for source_index in source_group {
                    let source_type = &source_target.elements[*source_index];
                    let Some(alias_index) = alias_elements
                        .iter()
                        .position(|alias_type| alias_type == source_type)
                    else {
                        compatible = false;
                        break;
                    };
                    if !aliases.contains(&alias_index) {
                        aliases.push(alias_index);
                    }
                }
                source_members.push(aliases);
            }
            if compatible {
                correlation.targets.push(CorrelatedUnionTarget {
                    name: alias.to_string(),
                    elements: alias_elements.clone(),
                    source_members,
                });
            }
        }
    }

    fn lower_union_object_rest(
        &mut self,
        value: HirExpr,
        elements: &[HirType],
        used: &BTreeSet<Symbol>,
    ) -> Result<(HirExpr, HirType), String> {
        let mut rest_types = Vec::new();
        for element in elements {
            let HirType::Object(fields) = element else {
                return Err("object union rest requires object members".into());
            };
            let rest = HirType::Object(
                ecmascript_field_order(fields)
                    .into_iter()
                    .filter_map(|index| {
                        let (name, _) = &fields[index];
                        (!used.contains(name)).then(|| {
                            Ok((
                                name.clone(),
                                Self::fixed_object_property_read_type(fields, name)?,
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
            );
            if !rest_types.contains(&rest) {
                rest_types.push(rest);
            }
        }
        let result_type = match rest_types.as_slice() {
            [rest] => rest.clone(),
            rests => HirType::Union(rests.to_vec()),
        };
        let parameter = "__thaw_union_rest_value".to_string();
        let mut body = Vec::new();
        let omitted = used.iter().cloned().collect::<Vec<_>>();
        for (index, element) in elements.iter().enumerate() {
            let HirType::Object(fields) = element else {
                unreachable!()
            };
            let member = HirExpr::UnionValue(
                Box::new(HirExpr::Var(parameter.clone())),
                index,
                elements.to_vec(),
            );
            let (rest, _) = self.lower_fixed_object_rest_copy(member, fields, &omitted)?;
            let rest = self.coerce_to_declared(&result_type, rest)?;
            if index + 1 == elements.len() {
                body.push(HirStmt::Return(Some(rest)));
            } else {
                body.push(HirStmt::If(
                    HirExpr::BinOp(
                        BinOp::EqEqEq,
                        Box::new(HirExpr::UnionTag(
                            Box::new(HirExpr::Var(parameter.clone())),
                            elements.to_vec(),
                        )),
                        Box::new(HirExpr::Lit(HirLit::F64(index as f64))),
                    ),
                    vec![HirStmt::Return(Some(rest))],
                    Vec::new(),
                ));
            }
        }
        Ok((
            HirExpr::Call(
                Box::new(HirExpr::Lambda(
                    Vec::new(),
                    vec![HirParam {
                        name: parameter,
                        ty: HirType::Union(elements.to_vec()),
                    }],
                    result_type.clone(),
                    Box::new(HirExpr::Block(body)),
                )),
                vec![value],
            ),
            result_type,
        ))
    }

    fn lower_dictionary_object_binding_pattern(
        &mut self,
        pattern: &swc_ecma_ast::ObjectPat,
        value: HirExpr,
        element: &HirType,
        statements: &mut Vec<HirStmt>,
        immutable: bool,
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
                    self.lower_binding_pattern_impl(
                        &Pat::Ident(property.key.clone()),
                        field,
                        element,
                        statements, immutable)?;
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
                    let key = if has_rest {
                        let name = format!("__thaw_destructure_key_{}", self.next_binding);
                        self.next_binding += 1;
                        self.scope.insert(name.clone(), HirType::Str);
                        statements.push(HirStmt::Let(name.clone(), HirType::Str, key));
                        HirExpr::Var(name)
                    } else {
                        key
                    };
                    used_keys.push(key.clone());
                    let field = self.typed_dictionary_read(value.clone(), key, element)?;
                    self.lower_binding_pattern_impl(
                        &property.value,
                        field,
                        element,
                        statements, immutable)?;
                }
                ObjectPatProp::Rest(rest) => {
                    let rest_type = HirType::Dictionary(Box::new(element.clone()));
                    let rest_value = self.lower_dictionary_object_rest(
                        value.clone(),
                        &rest_type,
                        &used_keys,
                    );
                    self.lower_binding_pattern_impl(
                        &rest.arg,
                        rest_value,
                        &rest_type,
                        statements, immutable)?;
                }
            }
        }
        Ok(())
    }

    fn lower_dictionary_default(
        &mut self,
        object: HirExpr,
        key: HirExpr,
        default: HirExpr,
        result_type: &HirType,
    ) -> Result<HirExpr, String> {
        let name = format!("__thaw_dictionary_default_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Json);
        let raw = HirExpr::Var(name.clone());
        let present = match result_type {
            HirType::Optional(payload) => HirExpr::OptionalSome(
                Box::new(Self::dictionary_value_from_json(raw.clone(), payload)?),
                payload.as_ref().clone(),
            ),
            HirType::Nullable(payload) => Self::lower_nullable_dictionary_value(
                raw.clone(), payload, false,
            )?,
            HirType::Nullish(payload) => Self::lower_nullable_dictionary_value(
                raw.clone(), payload, true,
            )?,
            _ => Self::dictionary_value_from_json(raw.clone(), result_type)?,
        };
        let result = HirExpr::Block(vec![HirStmt::If(
            HirExpr::Call(
                Box::new(HirExpr::Var("__thaw_json_is_undefined".into())),
                vec![raw],
            ),
            vec![HirStmt::Return(Some(default))],
            vec![HirStmt::Return(Some(present))],
        )]);
        self.wrap_call_argument_bindings(result, &[(
            name, HirType::Json, HirExpr::JsonKey(Box::new(object), Box::new(key)),
        )])
    }

    fn lower_dictionary_object_rest(
        &mut self,
        value: HirExpr,
        dictionary_type: &HirType,
        keys: &[HirExpr],
    ) -> HirExpr {
        let HirType::Dictionary(element) = dictionary_type else {
            unreachable!()
        };
        let copy = HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_json_object_assign".into())),
            vec![
                HirExpr::JsonObjectLit(Vec::new(), element.as_ref().clone()),
                value,
            ],
        );
        let copy_name = format!("__thaw_object_rest_copy_{}", self.next_binding);
        self.next_binding += 1;
        let mut parameters = vec![HirParam {
            name: copy_name.clone(),
            ty: dictionary_type.clone(),
        }];
        let mut arguments = vec![copy];
        let mut body = Vec::with_capacity(keys.len() + 1);
        for key in keys {
            let key_name = format!("__thaw_object_rest_key_{}", self.next_binding);
            self.next_binding += 1;
            parameters.push(HirParam {
                name: key_name.clone(),
                ty: HirType::Str,
            });
            arguments.push(key.clone());
            body.push(HirStmt::Expr(HirExpr::JsonDelete(
                Box::new(HirExpr::Var(copy_name.clone())),
                Box::new(HirExpr::Var(key_name)),
            )));
        }
        body.push(HirStmt::Return(Some(HirExpr::Var(copy_name))));
        HirExpr::Call(
            Box::new(HirExpr::Lambda(
                Vec::new(),
                parameters,
                dictionary_type.clone(),
                Box::new(HirExpr::Block(body)),
            )),
            arguments,
        )
    }

}

/// The item type an array pattern can pull from a generator producer or an object
/// implementing `[Symbol.iterator]`.
fn iterable_element_type(ty: &HirType) -> Option<HirType> {
    match ty {
        HirType::Function(_, result) if is_generator_producer_type(ty) => match result.as_ref() {
            HirType::Array(item) => Some(item.as_ref().clone()),
            _ => None,
        },
        HirType::Object(fields) => {
            let HirType::Function(_, iterator) =
                fields.iter().find(|(name, _)| name == "__thaw_symbol_iterator").map(|(_, ty)| ty)?
            else {
                return None;
            };
            let HirType::Object(iterator) = iterator.as_ref() else { return None };
            let HirType::Function(_, step) = iterator.iter().find(|(name, _)| name == "next").map(|(_, ty)| ty)? else {
                return None;
            };
            // The `next()` result is one `{ value, done }` shape or a union of them.
            let members = match step.as_ref() {
                HirType::Union(members) if !members.is_empty() => members.clone(),
                other => vec![other.clone()],
            };
            let mut values: Vec<HirType> = Vec::new();
            for member in &members {
                let HirType::Object(step) = member else { return None };
                if step.iter().find(|(name, _)| name == "done").map(|(_, ty)| ty) != Some(&HirType::Bool) {
                    return None;
                }
                let value = step.iter().find(|(name, _)| name == "value").map(|(_, ty)| ty.clone())?;
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            Some(match values.as_slice() {
                [single] => single.clone(),
                _ => HirType::Union(values),
            })
        }
        _ => None,
    }
}
