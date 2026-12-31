impl<'a> FnLowerer<'a> {
    fn array_from_source_may_be_sparse(&self, args: &[swc_ecma_ast::ExprOrSpread]) -> bool {
        let Some(first) = args.first() else {
            return false;
        };
        let source = if first.spread.is_some() {
            let Expr::Array(elements) = first.expr.as_ref() else {
                return false;
            };
            let Some(Some(first)) = elements.elems.first() else {
                return false;
            };
            first.expr.as_ref()
        } else {
            first.expr.as_ref()
        };
        self.expression_may_be_sparse_array(source)
    }

    fn expression_never_returns(&self, expr: &Expr) -> bool {
        let Expr::Call(call) = expr else {
            return false;
        };
        let Callee::Expr(callee) = &call.callee else {
            return false;
        };
        let Expr::Ident(callee) = callee.as_ref() else {
            return false;
        };
        self.signatures
            .get(&self.resolve_binding(callee.sym.as_ref()))
            .and_then(|signature| signature.generic_return_type.as_deref())
            .is_some_and(|ty| {
                matches!(
                    ty,
                    TsType::TsKeywordType(keyword)
                        if keyword.kind == swc_ecma_ast::TsKeywordTypeKind::TsNeverKeyword
                )
            })
    }

    fn stmt_is_iteration(stmt: &Stmt) -> bool {
        match stmt {
            Stmt::While(_) | Stmt::DoWhile(_) | Stmt::For(_) | Stmt::ForIn(_) | Stmt::ForOf(_) => {
                true
            }
            Stmt::Labeled(labeled) => Self::stmt_is_iteration(&labeled.body),
            _ => false,
        }
    }

    fn new(
        signatures: &'a HashMap<Symbol, FnSignature>,
        interfaces: &'a HashMap<Symbol, HirType>,
        generic_interfaces: &'a GenericInterfaces<'a>,
        enum_values: &'a EnumValues,
        enum_reverse_values: &'a EnumReverseValues,
        ret_type: HirType,
        call_constraints: Option<&'a RefCell<Vec<CallConstraint>>>,
    ) -> Self {
        Self {
            scope: HashMap::new(),
            source_scope: HashMap::new(),
            source_ret_type: None,
            immutable_bindings: HashSet::new(),
            function_var_names: HashMap::new(),
            strict_nullable_bindings: HashSet::new(),
            static_string_bindings: HashMap::new(),
            narrowings: HashMap::new(),
            nullable_narrowings: HashMap::new(),
            nullish_narrowings: HashMap::new(),
            partial_nullable_narrowings: HashMap::new(),
            narrowing_write_versions: HashMap::new(),
            last_if_condition_narrowing: None,
            json_narrowings: HashMap::new(),
            exception_object_narrowings: HashMap::new(),
            union_narrowings: HashMap::new(),
            union_discriminants: HashMap::new(),
            destructure_labels: HashMap::new(),
            array_element_discriminants: HashMap::new(),
            nested_array_discriminants: HashMap::new(),
            object_array_property_discriminants: HashMap::new(),
            object_function_property_discriminants: HashMap::new(),
            destructured_union_correlations: HashMap::new(),
            for_of_json_mode: None,
            for_of_native_iterator: false,
            for_of_prelowered: None,
            destructuring_default_types: HashMap::new(),
            function_value_discriminants: HashMap::new(),
            function_value_array_discriminants: HashMap::new(),
            function_value_nested_array_discriminants: HashMap::new(),
            function_value_object_array_property_discriminants: HashMap::new(),
            function_value_object_function_property_discriminants: HashMap::new(),
            bindings: HashMap::new(),
            used_hir_bindings: HashSet::new(),
            sparse_arrays: HashSet::new(),
            fresh_object_bindings: HashSet::new(),
            index_read_bindings: HashSet::new(),
            alias_native_arrays: false,
            alias_arrays_only: false,
            keep_error_record_live: false,
            live_owner_constructor_token: false,
            symbol_event_names: false,
            keep_async_callbacks: false,
            projecting_class_methods: Vec::new(),
            dynamic_callback_parameter: None,
            text_identity_pending: false,
            lowering_native_projection_factory: false,
            conservative_sparse_arrays: HashSet::new(),
            sparse_array_functions: HashSet::new(),
            own_function_names: HashMap::new(),
            next_binding: 0,
            executor_rejects: Vec::new(),
            executor_reject_typed: false,
            signatures,
            interfaces,
            generic_interfaces,
            enum_values,
            enum_reverse_values,
            ret_type,
            async_return: false,
            call_constraints,
            generic_call_returns: HashMap::new(),
            generic_arrows: HashMap::new(),
            generic_non_arrow_names: HashSet::new(),
            generic_non_arrow_receivers: HashMap::new(),
            generic_non_arrow_receiver_templates: HashMap::new(),
            generic_arrow_self_names: HashMap::new(),
            generic_named_templates: HashMap::new(),
            deferred_generic_binds: HashMap::new(),
            native_method_values: HashMap::new(),
            native_class_aliases: HashMap::new(),
            class_method_view_made: false,
            accessor_projection_depth: 0,
            omit_view_writers: false,
            any_predicate_source: None,
            member_receiver_bindings: HashSet::new(),
            called_bindings: HashSet::new(),
            assigned_later: HashSet::new(),
            recursive_type_hints: HashMap::new(),
            awaited_bindings: HashSet::new(),
            member_assignments: HashSet::new(),
            catch_bindings: HashSet::new(),
            promise_catch_bindings: HashSet::new(),
            promise_catch_parameter: None,
            loop_depth: 0,
            source_break_depths: Vec::new(),
            source_continue_depths: Vec::new(),
            labels: Vec::new(),
            super_initializer: None,
            native_base_type_args: None,
            class_static_context: false,
            class_context: None,
            unbound_this_context: false,
            non_arrow_receiver: None,
            active_non_arrow_this: None,
            expected_return_hint: None,
            expected_source_return_hint: None,
            expected_arrow_return_hint: None,
            expected_collection_hint: None,
            native_u8_args: HashSet::new(),
            any_object_literal: false,
            native_iteration_callback: false,
            stored_arrow_initializer: false,
            implicit_any_callbacks: false,
            sparse_mapping_result: false,
            generator_yields: None,
            generator_finalizers: HashMap::new(),
            proxy_target_live_handles: HashMap::new(),
            declared_function_locals: HashSet::new(),
        }
    }

    fn resolve_binding(&self, source_name: &str) -> Symbol {
        self.bindings
            .get(source_name)
            .and_then(|names| names.last())
            .cloned()
            .unwrap_or_else(|| source_name.to_string())
    }

    fn static_property_name(&self, expression: &Expr) -> Option<String> {
        static_class_member_name(expression, &|name| {
            self.static_string_bindings
                .get(&self.resolve_binding(name))
                .cloned()
        })
    }

    fn is_primitive_array_index(&self, expr: &Expr, element: &HirType) -> bool {
        let Expr::Member(member) = expr else { return false };
        // Any computed read (`xs[i]`, `dictionary[key][i]`) of a primitive slot: an absent value
        // widens the way a sparse element does.
        matches!(element, HirType::F64 | HirType::Str) && matches!(member.prop, MemberProp::Computed(_))
    }

    /// Records a declared parameter whose type includes `undefined`/`null` (see
    /// `strict_nullable_bindings`).
    fn mark_declared_nullable_parameter(&mut self, name: &str, ty: &HirType) {
        if matches!(ty, HirType::Optional(_) | HirType::Nullable(_) | HirType::Nullish(_)) {
            self.strict_nullable_bindings.insert(name.to_string());
        }
    }

    /// Whether a property read on `receiver` must be rejected when its type is not narrowed.
    fn receiver_requires_narrowing(&self, receiver: &Expr) -> bool {
        matches!(receiver, Expr::Ident(ident)
            if self.strict_nullable_bindings.contains(&self.resolve_binding(ident.sym.as_ref())))
    }

    fn mark_array_parameter(&mut self, name: &str, ty: &HirType) {
        if matches!(ty, HirType::Array(_)) {
            self.sparse_arrays.insert(name.to_string());
            self.conservative_sparse_arrays.insert(name.to_string());
        }
        if matches!(
            ty,
            HirType::Function(_, result) | HirType::CallableFunction(_, _, _, result)
                if matches!(result.as_ref(), HirType::Array(_))
        ) {
            self.sparse_array_functions.insert(name.to_string());
        }
    }

    fn callable_may_return_sparse_array(&self, expression: &Expr) -> bool {
        match expression {
            Expr::Arrow(arrow) => match arrow.body.as_ref() {
                ArrowFunctionBody::Expr(body) => self.expression_may_be_sparse_array(body),
                ArrowFunctionBody::FunctionBody(_) => arrow_returns_sparse_array(arrow),
            },
            Expr::Fn(function) => function_returns_sparse_array(&function.function),
            Expr::Ident(identifier) => {
                let resolved = self.resolve_binding(identifier.sym.as_ref());
                self.sparse_array_functions.contains(&resolved)
                    || self
                        .signatures
                        .get(identifier.sym.as_ref())
                        .is_some_and(|signature| signature.returns_sparse_array)
            }
            _ => false,
        }
    }

    fn expression_may_be_sparse_array(&self, expression: &Expr) -> bool {
        match expression {
            Expr::Array(array) => array.elems.iter().any(|element| {
                element.as_ref().is_none_or(|element| {
                    element.spread.is_some()
                        && self.expression_may_be_sparse_array(&element.expr)
                })
            }),
            Expr::Ident(ident) => {
                let resolved = self.resolve_binding(ident.sym.as_ref());
                // Elements with methods (class instances, interfaces) cannot be called through an
                // `Optional`: a hole there is outside what the declared element type allows.
                let method_elements = matches!(self.scope.get(&resolved),
                    Some(HirType::Array(element)) if matches!(element.as_ref(), HirType::Object(fields)
                        if class_name_from_type(element).is_some()
                            || fields.iter().any(|(_, field)| matches!(field, HirType::Function(..) | HirType::CallableFunction(..)))));
                !method_elements && self.sparse_arrays.contains(&resolved)
            }
            Expr::Call(call) => match call.callee.as_expr().map(Box::as_ref) {
                // `__thaw_top_array(source, ..)` is the source itself, or its collected prefix (never holey).
                Some(Expr::Ident(callee)) if callee.sym == *"__thaw_top_array" => call
                    .args
                    .first()
                    .is_some_and(|argument| self.expression_may_be_sparse_array(&argument.expr)),
                Some(Expr::Member(member))
                    if matches!(
                        (member.obj.as_ref(), &member.prop),
                        (Expr::Ident(object), MemberProp::Ident(property))
                            if object.sym == "Array" && property.sym == "from"
                    ) && call.args.len() == 1 => self.array_from_source_may_be_sparse(&call.args),
                Some(Expr::Member(member))
                    if matches!(
                        (member.obj.as_ref(), &member.prop),
                        (Expr::Ident(object), MemberProp::Ident(property))
                            if object.sym == "Promise" && property.sym == "resolve"
                    ) => call.args.first().is_some_and(|argument| {
                        self.expression_may_be_sparse_array(&argument.expr)
                    }),
                Some(Expr::Member(member))
                    if matches!(
                        &member.prop,
                        MemberProp::Ident(property) if property.sym == "then"
                    ) => call.args.first().is_some_and(|argument| {
                        self.callable_may_return_sparse_array(&argument.expr)
                    }),
                Some(Expr::Member(member))
                    if matches!(
                        &member.prop,
                        MemberProp::Ident(property) if property.sym == "catch"
                    ) => {
                        self.expression_may_be_sparse_array(&member.obj)
                            || call.args.first().is_some_and(|argument| {
                                self.callable_may_return_sparse_array(&argument.expr)
                            })
                    }
                Some(Expr::Member(member))
                    if matches!(
                        &member.prop,
                        MemberProp::Ident(property) if property.sym == "finally"
                    ) => self.expression_may_be_sparse_array(&member.obj),
                Some(Expr::Member(member))
                    if matches!(&member.prop, MemberProp::Ident(property) if property.sym == "flat") => true,
                Some(Expr::Member(member))
                    if matches!(&member.prop, MemberProp::Ident(property) if property.sym == "flatMap") =>
                {
                    call.args.first().is_some_and(|argument| {
                        self.callable_may_return_sparse_array(&argument.expr)
                    })
                }
                Some(Expr::Member(member))
                    if matches!(
                        &member.prop,
                        MemberProp::Ident(property)
                            if matches!(
                                property.sym.as_ref(),
                                "slice"
                                    | "concat"
                                    | "map"
                                    | "filter"
                                    | "toReversed"
                                    | "toSorted"
                                    | "toSpliced"
                                    | "with"
                                    | "reverse"
                                    | "sort"
                                    | "copyWithin"
                                    | "fill"
                                    | "splice"
                            )
                    ) => self.expression_may_be_sparse_array(&member.obj),
                Some(Expr::Member(member)) => member_property_name(&member.prop).is_some_and(|method| {
                    let instance_symbol = || {
                        let receiver_type = self.infer_member_receiver_type(&member.obj)?;
                        class_name_from_type(&receiver_type)
                            .map(|class| class_method_symbol(class, &method))
                    };
                    let symbol = match member.obj.as_ref() {
                        Expr::Ident(class) => {
                            let static_symbol = class_static_method_symbol(class.sym.as_ref(), &method);
                            if self.signatures.contains_key(&static_symbol) {
                                Some(static_symbol)
                            } else {
                                instance_symbol()
                            }
                        }
                        _ => instance_symbol(),
                    };
                    let Some(symbol) = symbol else { return false };
                    self.signatures
                        .get(&symbol)
                        .is_some_and(|signature| signature.returns_sparse_array)
                }),
                Some(callee @ Expr::Ident(_)) => self.callable_may_return_sparse_array(callee),
                _ => false,
            },
            Expr::Await(awaited) => self.expression_may_be_sparse_array(&awaited.arg),
            Expr::Paren(paren) => self.expression_may_be_sparse_array(&paren.expr),
            Expr::TsAs(assertion) => self.expression_may_be_sparse_array(&assertion.expr),
            Expr::TsSatisfies(assertion) => self.expression_may_be_sparse_array(&assertion.expr),
            Expr::TsNonNull(assertion) => self.expression_may_be_sparse_array(&assertion.expr),
            _ => false,
        }
    }
}

include!("../flow_metadata.rs");
