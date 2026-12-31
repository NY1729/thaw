impl<'ctx> HirCompiler<'ctx> {
    pub(super) fn resolve_closure_alias(
        &mut self,
        pointer: inkwell::values::PointerValue<'ctx>,
    ) -> Result<inkwell::values::PointerValue<'ctx>, String> {
        let pointer = self.builder.build_pointer_cast(
            pointer,
            self.context.ptr_type(AddressSpace::default()),
            "closure_alias_pointer",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_closure_alias_resolve").unwrap(),
            &[pointer.into()],
            "closure_alias_resolved",
        ).map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("closure alias resolve returned no pointer")
            .map(BasicValueEnum::into_pointer_value)
            .map_err(str::to_string)
    }

    /// `process.env.NAME`, via libc `getenv`, as `string | undefined`. An unset
    /// variable is `undefined` (tag false); the payload is a valid empty C string
    /// so Str consumers that do not check the tag still see a safe pointer.
    fn compile_env_var(&mut self, name: &str) -> Result<BasicValueEnum<'ctx>, String> {
        let name_global = self.intern_string(name, "envname")
            .map_err(|e| e.to_string())?;
        let getenv_fn = self.module.get_function("getenv").unwrap();
        let call = self
            .builder
            .build_call(
                getenv_fn,
                &[name_global.as_pointer_value().into()],
                "getenv_call",
            )
            .map_err(|e| e.to_string())?;
        let raw_ptr = call
            .try_as_basic_value()
            .basic()
            .ok_or("getenv did not return a value")?
            .into_pointer_value();

        let function = self.current_function();
        let null_bb = self.context.append_basic_block(function, "envnull");
        let notnull_bb = self.context.append_basic_block(function, "envnotnull");
        let merge_bb = self.context.append_basic_block(function, "envmerge");

        let is_null = self
            .builder
            .build_is_null(raw_ptr, "is_null")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_conditional_branch(is_null, null_bb, notnull_bb)
            .map_err(|e| e.to_string())?;

        self.builder.position_at_end(null_bb);
        let empty = self.intern_string("", "envempty")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_unconditional_branch(merge_bb)
            .map_err(|e| e.to_string())?;

        self.builder.position_at_end(notnull_bb);
        self.builder
            .build_unconditional_branch(merge_bb)
            .map_err(|e| e.to_string())?;

        self.builder.position_at_end(merge_bb);
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let phi = self
            .builder
            .build_phi(ptr_ty, "envval")
            .map_err(|e| e.to_string())?;
        phi.add_incoming(&[(&empty.as_pointer_value(), null_bb), (&raw_ptr, notnull_bb)]);
        // `string | undefined`: the presence tag is "variable is set", the payload
        // is the value (or the empty placeholder when unset, which is never read).
        let present = self
            .builder
            .build_not(is_null, "env_present")
            .map_err(|e| e.to_string())?;
        let optional_type = self
            .basic_type(&HirType::Optional(Box::new(HirType::Str)))?
            .into_struct_type();
        let tagged = self
            .builder
            .build_insert_value(optional_type.get_undef(), present, 0, "env_optional_tag")
            .map_err(|e| e.to_string())?
            .into_struct_value();
        self.builder
            .build_insert_value(tagged, phi.as_basic_value(), 1, "env_optional_value")
            .map(|value| value.into_struct_value().into())
            .map_err(|e| e.to_string())
    }

    fn expr_is_string(&self, expr: &HirExpr) -> bool {
        self.expr_hir_type(expr) == Some(HirType::Str)
    }

    fn expr_hir_type(&self, expr: &HirExpr) -> Option<HirType> {
        match expr {
            HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_object_copy_class_identity") => Some(HirType::Bool),
            HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_is_unset_number") => Some(HirType::Bool),
            // `thaw_json_typeof` returns a pointer into the runtime's own rodata; comparing it with a
            // literal must be by content (pointer identity only held when the linker merged both).
            HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_json_typeof" || name == "__thaw_json_object_tag") => Some(HirType::Str),
            HirExpr::Call(callee, args) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_native_subclass_mark") => {
                args.first().and_then(|base| self.expr_hir_type(base))
            }
            HirExpr::Call(callee, args) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_named_function") => {
                args.first().and_then(|closure| self.expr_hir_type(closure))
            }
            HirExpr::Call(callee, args) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_json_decode_native_argument") => {
                match args.as_slice() { [HirExpr::TypedClosure(target, _)] => Some(target.clone()), _ => None }
            }

            HirExpr::Lit(HirLit::F64(_)) => Some(HirType::F64),
            HirExpr::Lit(HirLit::I64(_)) => Some(HirType::I64),
            HirExpr::Lit(HirLit::BigInt(_)) => Some(HirType::BigInt),
            HirExpr::Lit(HirLit::Str(_) | HirLit::Wtf8(_))
            | HirExpr::JsonAsString(_) => Some(HirType::Str),
            HirExpr::EnvVar(_) => Some(HirType::Optional(Box::new(HirType::Str))),
            HirExpr::Lit(HirLit::Bool(_)) => Some(HirType::Bool),
            HirExpr::Lit(HirLit::Undefined | HirLit::ArrayHole) => Some(HirType::Undefined),
            HirExpr::Lit(HirLit::Null) => Some(HirType::Null),
            HirExpr::Var(name) => self
                .variable_hir_types
                .get(name)
                .cloned()
                .or_else(|| self.planning_var_types.borrow().get(name).cloned()),
            HirExpr::NonArrowThis { declared, access, .. } => Some(match access {
                NonArrowThisAccess::Value => HirType::Json,
                NonArrowThisAccess::TypedValue => declared.clone(),
                NonArrowThisAccess::Read(_) | NonArrowThisAccess::Write(_) => declared.clone(),
            }),
            HirExpr::Assign(_, value)
            | HirExpr::IndexAssign(_, _, value)
            | HirExpr::PropAssign(_, _, _, value) => self.expr_hir_type(value),
            HirExpr::Block(statements) => match statements.last() {
                Some(HirStmt::Return(Some(value))) => self.expr_hir_type(value),
                _ => None,
            },
            HirExpr::EvalThen(_, second) => self.expr_hir_type(second),
            HirExpr::PostfixUpdate(_, _) => Some(HirType::F64),
            HirExpr::OptionalSome(_, payload) | HirExpr::OptionalNone(payload) => {
                Some(HirType::Optional(Box::new(payload.clone())))
            }
            HirExpr::OptionalIsNone(_, _) => Some(HirType::Bool),
            HirExpr::OptionalValue(_, payload) => Some(payload.clone()),
            HirExpr::NullableSome(_, payload) | HirExpr::NullableNone(payload) => {
                Some(HirType::Nullable(Box::new(payload.clone())))
            }
            HirExpr::NullableIsNone(_, _) => Some(HirType::Bool),
            HirExpr::NullableValue(_, payload) => Some(payload.clone()),
            HirExpr::NullishSome(_, payload)
            | HirExpr::NullishNull(payload)
            | HirExpr::NullishUndefined(payload) => {
                Some(HirType::Nullish(Box::new(payload.clone())))
            }
            HirExpr::NullishIsNull(_, _)
            | HirExpr::NullishIsUndefined(_, _)
            | HirExpr::NullishIsNone(_, _) => Some(HirType::Bool),
            HirExpr::NullishValue(_, payload) => Some(payload.clone()),
            HirExpr::UnionInject(_, _, elements) => Some(HirType::Union(elements.clone())),
            HirExpr::UnionTag(_, _) => Some(HirType::F64),
            HirExpr::UnionValue(_, index, elements) => elements.get(*index).cloned(),
            HirExpr::UnionMemberIsEqual(..) | HirExpr::UnionIsEqual(..) => Some(HirType::Bool),
            HirExpr::TypedIndex(_, _, element) => Some(element.clone()),
            HirExpr::PropAccess(_, HirType::Object(fields), field) => fields
                .iter()
                .find(|(name, _)| name == field)
                .map(|(_, ty)| ty.clone()),
            HirExpr::DynamicPropAccess(_, _, _, result) => Some(result.clone()),
            HirExpr::JsonObjectLit(_, element) => {
                Some(HirType::Dictionary(Box::new(element.clone())))
            }
            HirExpr::JsonKey(_, _) | HirExpr::JsonGet(_, _) | HirExpr::JsonIndex(_, _) => {
                Some(HirType::Json)
            }
            HirExpr::JsonSet(_, _, _, element, _) => Some(element.clone()),
            HirExpr::JsonIndexSet(_, _, _) => Some(HirType::Json),
            HirExpr::JsonDelete(_, _) => Some(HirType::Bool),
            HirExpr::EnumReverseLookup(_, _) => Some(HirType::Optional(Box::new(HirType::Str))),
            HirExpr::ArrayLen(_) => Some(HirType::F64),
            HirExpr::Conditional(_, _, _, ty) => Some(ty.clone()),
            HirExpr::BinOp(op, left, right) => Some(match op {
                BinOp::Lt | BinOp::Gt | BinOp::LtEq | BinOp::GtEq | BinOp::EqEqEq => HirType::Bool,
                // A nested bigint expression (e.g. `-9223372036854775807n
                // - 1n`, or any chained bigint arithmetic beyond a single
                // literal/variable operand) previously fell through to
                // `HirType::F64` unconditionally here, regardless of its
                // real operand types -- this mirrors `compile_binop`'s own
                // `I64`-vs-`F64` dispatch check just below, and thaw-hir's
                // identical check in `lower/inference/types.rs`, so the
                // three stay in agreement.
                _ if self.expr_hir_type(left) == Some(HirType::I64)
                    && self.expr_hir_type(right) == Some(HirType::I64) =>
                {
                    HirType::I64
                }
                _ if self.expr_hir_type(left) == Some(HirType::BigInt)
                    && self.expr_hir_type(right) == Some(HirType::BigInt) =>
                {
                    HirType::BigInt
                }
                _ => HirType::F64,
            }),
            HirExpr::ObjectLit(fields) => fields
                .iter()
                .map(|(name, value)| self.expr_hir_type(value).map(|ty| (name.clone(), ty)))
                .collect::<Option<Vec<_>>>()
                .map(HirType::Object),
            HirExpr::ArrayLit(elements) => Some(HirType::Array(Box::new(
                elements
                    .first()
                    .and_then(|element| self.expr_hir_type(element))
                    .unwrap_or(HirType::F64),
            ))),
            HirExpr::ArrayConcat(_, element) => Some(HirType::Array(Box::new(element.clone()))),
            HirExpr::ArrayAlloc(_, element) => Some(HirType::Array(Box::new(element.clone()))),
            HirExpr::ArraySetLen(_, _, element) => Some(HirType::Array(Box::new(element.clone()))),
            HirExpr::Lambda(_, params, ret, _) => Some(HirType::Function(
                params.iter().map(|param| param.ty.clone()).collect(),
                Box::new(ret.clone()),
            )),
            HirExpr::RecursiveClosure(_, ty, _) => Some(ty.clone()),
            HirExpr::TypedClosure(ty, _) | HirExpr::JsonAsNative(_, ty) => Some(ty.clone()),
            HirExpr::NonArrowFunction(closure) => match closure.as_ref() {
                HirExpr::Lambda(_, params, ret, _) if params.first().is_some_and(|param| param.name == "__thaw_this") =>
                    Some(HirType::Function(params[1..].iter().map(|param| param.ty.clone()).collect(), Box::new(ret.clone()))),
                _ => self.expr_hir_type(closure),
            },
            HirExpr::FunctionRef(_, params, ret) => {
                Some(HirType::Function(params.clone(), Box::new(ret.clone())))
            }
            HirExpr::MethodRef(_, _, params, ret, _, _) => {
                Some(HirType::Function(params.clone(), Box::new(ret.clone())))
            }
            HirExpr::Call(callee, arguments) => {
                // HIR preserves the adapted closure's callable type through this
                // identity alias; keep the LLVM type mirror in sync with HIR inference.
                if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_closure_alias") {
                    if let [adapted, _original] = arguments.as_slice() {
                        return self.expr_hir_type(adapted);
                    }
                }
                if let HirExpr::Var(name) = callee.as_ref() {
                    match name.as_str() {
                        "JSON.parse"
                        | "__thaw_json_object_from_number_entries"
                        | "__thaw_json_object_from_string_entries"
                        | "__thaw_json_object_from_bool_entries"
                        | "__thaw_json_object_from_json_entries"
                        | "__thaw_json_object_assign"
                        | "__thaw_json_array_slice"
                        | "__thaw_json_array_assign"
                        | "__thaw_json_array_pop"
                        | "__thaw_json_array_at"
                        | "__thaw_json_array_slice_range"
                        | "__thaw_json_array_shift"
                        | "__thaw_json_clone"
                        | "__thaw_json_from_bytes"
                        | "__thaw_json_from_typed"
                        | "__thaw_json_worker_decode"
                        | "__thaw_json_get_mut"
                        | "__thaw_json_index_get_mut"
                        | "__thaw_json_get_prototype"
                        | "__thaw_json_set_prototype"
                        | "__thaw_json_map_or_set_entries"
                        | "__thaw_json_for_of_values"
                        | "__thaw_json_map_or_set_get"
                        | "__thaw_json_map_or_set_set"
                        | "__thaw_json_map_or_set_add"
                        | "__thaw_json_map_or_set_delete"
                        | "__thaw_json_map_or_set_clear"
                        // Boxing a native scalar yields a Json value; `===` against
                        // it must go through the Json comparison, not pointer equality.
                        | "__thaw_json_receiver_number"
                        | "__thaw_json_box_number"
                        | "__thaw_json_receiver_bool"
                        | "__thaw_json_receiver_string"
                        | "__thaw_json_receiver_bigint"
                        | "__thaw_error_get_prop"
                        | "__thaw_json_from_consumed_dynamic"
                        | thaw_hir::compiler_helpers::JSON_HOST_FROM_DYNAMIC
                        | "__thaw_dynamic_object_literal"
                        | "__thaw_json_host_from_borrowed_dynamic" => return Some(HirType::Json),
                        // `Object.keys`/`Object.getOwnPropertyNames`/
                        // `Reflect.ownKeys` on a `Json`/`Dictionary`/
                        // array receiver, and the array-receiver variant
                        // of the same (thaw-hir's own `infer_expr_type`,
                        // `lower/inference/types.rs`, already has these
                        // -- this mirror was simply never extended to
                        // match). Missing here meant `expr_hir_type`
                        // returned `None` for e.g. `console.log(Object.
                        // keys(x))` used inline (not through a `let`
                        // first), and `compile_console_arg`'s `None`
                        // fallback treated the resulting array handle as
                        // an *error* value to report via
                        // `thaw_error_message`, not a value to format --
                        // observed printing garbage/replacement-character
                        // bytes instead of the array's own text.
                        "__thaw_json_keys" | "__thaw_json_for_in_keys" | "__thaw_array_keys"
                        | "__thaw_template_strings_raw"
                        | "__thaw_template_site" => {
                            return Some(HirType::Array(Box::new(HirType::Str)))
                        }
                        // Byte buffers (and their widened copies) read as `number[]` here.
                        "__thaw_bytes_to_array"
                        | "__thaw_bytes_from_string"
                        | "__thaw_bytes_from_array"
                        | "__thaw_json_as_bytes"
                        | "__thaw_bytes_alloc"
                        | "__thaw_arraybuffer_alloc"
                        | "__thaw_dataview_new"
                        | "__thaw_arraybuffer_transfer"
                        | "__thaw_bytes_alloc_fill"
                        | "__thaw_bytes_concat"
                        | "__thaw_bytes_slice"
                        | "__thaw_bytes_subarray"
                        | "__thaw_bytes_clone"
                        | "__thaw_bytes_as_u8"
                        | "__thaw_bytes_retag_like"
                        | "__thaw_bytes_buffer"
                        | "__thaw_bytes_from_buffer_like"
                        | "__thaw_typed_alloc"
                        | "__thaw_typed_view"
                        | "__thaw_json_as_typed"
                        | "__thaw_typed_to_array"
                        | "__thaw_typed_from_array"
                        | "__thaw_typed_subarray"
                        | "__thaw_typed_slice" => {
                            // A BigInt typed array's slots are bigint handles.
                            let big = name.starts_with("__thaw_typed_")
                                && matches!(arguments.get(1), Some(HirExpr::Lit(HirLit::F64(code))) if (9.0..=10.0).contains(code));
                            return Some(HirType::Array(Box::new(if big { HirType::BigInt } else { HirType::F64 })));
                        }
                        "__thaw_bytes_widen_list" | "__thaw_bytes_narrow_list" => {
                            return Some(HirType::Array(Box::new(HirType::Array(Box::new(HirType::F64)))))
                        }
                        "__thaw_json_own_keys" | "__thaw_json_own_symbols" => {
                            return Some(HirType::Array(Box::new(HirType::Json)))
                        }
                        "__thaw_json_values"
                        | "__thaw_json_map_or_set_keys"
                        | "__thaw_json_map_or_set_values"
                        | "__thaw_json_map_or_set_entries_view" => {
                            return Some(HirType::Array(Box::new(HirType::Json)))
                        }
                        "__thaw_json_number_values" => {
                            return Some(HirType::Array(Box::new(HirType::F64)))
                        }
                        "__thaw_json_string_values" => {
                            return Some(HirType::Array(Box::new(HirType::Str)))
                        }
                        "__thaw_json_bool_values" => {
                            return Some(HirType::Array(Box::new(HirType::Bool)))
                        }
                        "__thaw_json_entries" => {
                            return Some(HirType::Array(Box::new(HirType::Tuple(vec![
                                HirType::Str,
                                HirType::Json,
                            ]))))
                        }
                        "__thaw_json_number_entries" => {
                            return Some(HirType::Array(Box::new(HirType::Tuple(vec![
                                HirType::Str,
                                HirType::F64,
                            ]))))
                        }
                        "__thaw_json_string_entries" => {
                            return Some(HirType::Array(Box::new(HirType::Tuple(vec![
                                HirType::Str,
                                HirType::Str,
                            ]))))
                        }
                        "__thaw_json_bool_entries" => {
                            return Some(HirType::Array(Box::new(HirType::Tuple(vec![
                                HirType::Str,
                                HirType::Bool,
                            ]))))
                        }
                        "JSON.stringify"
                        | "__thaw_json_encode"
                        | "__thaw_json_stringify_plain"
                        | "__thaw_json_stringify_number_space"
                        | "__thaw_json_stringify_string_space"
                        | "__thaw_json_stringify_keys"
                        | "__thaw_json_stringify_keys_number_space"
                        | "__thaw_json_stringify_keys_string_space"
                        | "fetch"
                        | "__thaw_string_concat"
                        | "__thaw_console_inspect_text"
                        | "__thaw_bool_to_string"
                        | "__thaw_number_to_string"
                        | "__thaw_number_array_to_string"
                        | "__thaw_string_array_to_string"
                        | "__thaw_bool_array_to_string"
                        | "__thaw_object_array_to_string"
                        | "__thaw_bytes_to_string"
                        | "__thaw_object_to_string"
                        | "__thaw_number_array_join"
                        | "__thaw_bigint_array_join"
                        | "__thaw_string_array_join"
                        | "__thaw_bool_array_join"
                        | "__thaw_object_array_join"
                        | "__thaw_string_trim"
                        | "__thaw_string_trim_start"
                        | "__thaw_string_trim_end" => return Some(HirType::Str),
                        "__thaw_i64_to_string"
                        | "__thaw_object_class_name"
                        | "__thaw_i64_to_bigint_string"
                        | "__thaw_i64_to_radix_string" => return Some(HirType::Str),
                        "__thaw_i64_from_number"
                        | "__thaw_i64_from_string"
                        | "__thaw_i64_as_int_n"
                        | "__thaw_i64_as_uint_n"
                        | "__thaw_typed_get_big"
                        | "__thaw_typed_set_big"
                        | "__thaw_atomics_big"
                        | "__thaw_bytes_read_i64" => return Some(HirType::BigInt),
                        "__thaw_any_array_flat" => {
                            return Some(HirType::Array(Box::new(HirType::Json)))
                        }
                        "__thaw_symbol_new" | "__thaw_symbol_for" | "__thaw_symbol_from_text" => {
                            return Some(HirType::Symbol)
                        }
                        "__thaw_symbol_key_for" | "__thaw_symbol_description" => {
                            return Some(HirType::Str)
                        }
                        "__thaw_symbol_to_string" => return Some(HirType::Str),
                        "__thaw_symbol_key" => return Some(HirType::Str),
                        thaw_hir::compiler_helpers::AOT_CONSTRUCTED
                        | thaw_hir::compiler_helpers::AOT_MARK_WRITTEN
                        | thaw_hir::compiler_helpers::AOT_IS_WRITTEN => return Some(HirType::Bool),
                        "__thaw_string_length"
                        | "__thaw_string_to_number"
                        | "__thaw_bool_to_number"
                        | "__thaw_i64_to_number"
                        | "__thaw_parse_int"
                        | "__thaw_json_array_push"
                        | "__thaw_parse_float" => return Some(HirType::F64),
                        // The manual dynamic-value escape hatches
                        // (thaw-hir's `infer_expr_type` special-cases these
                        // same names identically, in
                        // `lower/inference/types.rs`) -- previously missing
                        // here entirely, so an un-bound inline call to one
                        // of these (e.g. `console.log(schema.safeParse(x))`,
                        // which `lower_dynamic_value_method_call` lowers to
                        // an inline `callDynamicMethod` call) fell through
                        // to `None`, and `compile_console_values` mishandled
                        // an argument with no known type -- not just wrong
                        // output, but observed to segfault.
                        "getDynamicValue"
                        | "constructDynamicValue"
                        | thaw_hir::compiler_helpers::CONSTRUCT_DERIVED
                        | thaw_hir::compiler_helpers::AOT_CLASS_HANDLE
                        | thaw_hir::compiler_helpers::AOT_EVAL_CLASS_HANDLE
                        | thaw_hir::compiler_helpers::REGISTER_AOT_CLASS
                        | thaw_hir::compiler_helpers::AOT_BASE_HANDLE
                        | "callDynamicMethodHandle"
                        | "callDynamicMethodHandleRaw"
                        | thaw_hir::compiler_helpers::CALL_SELECTED_DYNAMIC_METHOD_HANDLE
                        | "__thaw_call_selected_dynamic_method_raw"
                        | "registerNativeCallback"
                        | "registerNativeCallbackGraph"
                        | "getDynamicProperty"
                        | "callDynamicValueHandle"
                        | "__thaw_dynamic_iterator_step_begin"
                        | "resolveDynamicValue" => return Some(HirType::JsValue),
                        "__thaw_js_await_handle" => return Some(HirType::Promise(Box::new(HirType::JsValue))),
                        "__thaw_js_release_local" => return Some(HirType::Void),
                        "__thaw_js_defer_release" | "__thaw_js_defer_release_rt" => {
                            return Some(HirType::JsValue)
                        }
                        "readDynamicValue"
                        | "callDynamicMethod"
                        | "__thaw_call_selected_dynamic_method"
                        | "callDynamicValueMixed"
                        | "callDynamicValueMixedExact"
                        | "callDynamicValueMixedNativeJson"
                        | "callDynamic"
                        | "callDynamicValue"
                        | "callDynamicValueWithValue" => return Some(HirType::Json),
                        "loadNativeAddon" | "loadNativeAddonEmbedded" | "loadNativeSharedLibrary" | "loadNativeSharedLibraryEmbedded" | "loadScript" | "loadThawJs" | "declareThawJs"
                        | "releaseDynamicValue"
                        | "setDynamicProperty"
                        | "setDynamicPropertyJson"
                        | "deleteDynamicProperty"
                        | "hasDynamicProperty"
                        | "__thaw_error_is_error"
                        | "__thaw_object_stack_set"
                        | "__thaw_object_stack_assign"
                        | "__thaw_object_stack_visible"
                        | "__thaw_object_stack_has"
                        | "__thaw_error_set_prop"
                        | "__thaw_error_set_prop_value"
                        | "__thaw_error_has_prop"
                        | "__thaw_error_delete_prop"
                        | "__thaw_error_assign_json"
                        | "__thaw_native_wrapper_is_live"
                        | "__thaw_error_is_instance" => {
                            return Some(HirType::Bool)
                        }
                        "callNativeAddon" | "callNativeAddonWithCallback" | "callNativeAddonValue" => {
                            return Some(HirType::Json)
                        }
                        "pollNativeAddonEvents" => return Some(HirType::F64),
                        "sleep" => return Some(HirType::Promise(Box::new(HirType::Void))),
                        "__thaw_timer_set" | "__thaw_timer_ref" | "__thaw_timer_unref"
                        | "__thaw_timer_refresh" => return Some(HirType::I64),
                        "__thaw_timer_clear" => return Some(HirType::Void),
                        "__thaw_timer_has_ref" => return Some(HirType::Bool),
                        _ => {}
                    }
                    if name == "__thaw_string_to_array" {
                        return Some(HirType::Array(Box::new(HirType::Str)));
                    }
                    if matches!(
                        name.as_str(),
                        "__thaw_number_neg"
                            | "__thaw_math_abs"
                            | "__thaw_math_floor"
                            | "__thaw_math_ceil"
                            | "__thaw_math_trunc"
                            | "__thaw_math_sqrt"
                            | "__thaw_math_sign"
                            | "__thaw_math_round"
                            | "__thaw_math_exp"
                            | "__thaw_math_log"
                            | "__thaw_math_log2"
                            | "__thaw_math_log10"
                            | "__thaw_math_sin"
                            | "__thaw_math_cos"
                            | "__thaw_math_tan"
                            | "__thaw_math_asin"
                            | "__thaw_math_acos"
                            | "__thaw_math_atan"
                            | "__thaw_math_sinh"
                            | "__thaw_math_cosh"
                            | "__thaw_math_tanh"
                            | "__thaw_math_cbrt"
                            | "__thaw_math_acosh"
                            | "__thaw_math_asinh"
                            | "__thaw_math_atanh"
                            | "__thaw_math_expm1"
                            | "__thaw_math_log1p"
                            | "__thaw_math_fround"
                            | "__thaw_math_clz32"
                            | "__thaw_math_random"
                            | "__thaw_math_sum_precise"
                            | "__thaw_math_pow"
                            | "__thaw_math_min"
                            | "__thaw_math_max"
                            | "__thaw_math_atan2"
                            | "__thaw_math_hypot"
                            | "__thaw_math_imul"
                    ) {
                        return Some(HirType::F64);
                    }
                    if matches!(
                        name.as_str(),
                        "__thaw_array_reverse"
                            | "__thaw_array_copy_within"
                            | "__thaw_number_array_fill"
                            | "__thaw_pointer_array_fill"
                            | "__thaw_bool_array_fill"
                            | "__thaw_array_slice"
                            | "__thaw_array_to_reversed"
                            | "__thaw_array_splice"
                            | "__thaw_number_array_sort"
                            | "__thaw_bigint_array_sort"
                            | "__thaw_string_array_sort"
                            | "__thaw_bool_array_sort"
                            | "__thaw_object_array_sort"
                            | "__thaw_number_array_to_sorted"
                            | "__thaw_bigint_array_to_sorted"
                            | "__thaw_string_array_to_sorted"
                            | "__thaw_bool_array_to_sorted"
                            | "__thaw_object_array_to_sorted"
                    ) {
                        return arguments
                            .first()
                            .and_then(|argument| self.expr_hir_type(argument));
                    }
                    if matches!(name.as_str(), "__thaw_array_push" | "__thaw_array_unshift") {
                        return Some(HirType::F64);
                    }
                    if matches!(name.as_str(), "__thaw_array_pop" | "__thaw_array_shift") {
                        return arguments.first().and_then(|argument| {
                            match self.expr_hir_type(argument)? {
                                HirType::Array(element) => Some(*element),
                                _ => None,
                            }
                        });
                    }
                    if matches!(name.as_str(), "__thaw_array_pop_optional" | "__thaw_array_shift_optional") {
                        return arguments.first().and_then(|argument| {
                            let HirType::Array(element) = self.expr_hir_type(argument)? else {
                                return None;
                            };
                            Some(match *element {
                                HirType::Nullable(payload) => HirType::Nullish(payload),
                                HirType::Union(mut members) => {
                                    if !members.contains(&HirType::Undefined) {
                                        members.push(HirType::Undefined);
                                    }
                                    HirType::Union(members)
                                }
                                element @ (HirType::Optional(_) | HirType::Nullish(_) | HirType::Undefined) => element,
                                element => HirType::Optional(Box::new(element)),
                            })
                        });
                    }
                    if let Some(ret) = self.frame_async_functions.get(name) {
                        return Some(HirType::Promise(Box::new(ret.clone())));
                    }
                    if let Some(ret) = self.function_return_types.get(name) {
                        return Some(ret.clone());
                    }
                }
                match self.expr_hir_type(callee)? {
                    HirType::Function(_, ret) => Some(*ret),
                    HirType::CallableFunction(_, _, _, ret) => Some(*ret),
                    _ => None,
                }
            }
            HirExpr::FunctionCallWithThis(_, _, _, _, ret) => Some(ret.clone()),
            HirExpr::FfiCall(signature, _) => Some(signature.ret.clone()),
            HirExpr::DynamicCall(signature, _) => Some(signature.ret.clone()),
            HirExpr::FunctionBindThis(_, _, bound, params, ret) => Some(HirType::Function(
                params[bound.len()..].to_vec(),
                Box::new(ret.clone()),
            )),
            HirExpr::AwaitPromise(_, resolved) => Some(resolved.clone()),
            HirExpr::ThrowValue(_, fallback) => self.expr_hir_type(fallback),
            _ => None,
        }
    }

    fn compile_binop(
        &mut self,
        op: BinOp,
        lhs: &HirExpr,
        rhs: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let lhs_value = self.compile_expr(lhs)?;
        let rhs_value = self.compile_expr(rhs)?;

        if self.expr_hir_type(lhs) == Some(HirType::BigInt)
            && self.expr_hir_type(rhs) == Some(HirType::BigInt)
        {
            return self.compile_bigint_binop(op, lhs_value.into_int_value(), rhs_value.into_int_value());
        }

        if op == BinOp::EqEqEq {
            // A symbol is represented as the same tagged string a `Str` is,
            // so it compares by content (identity): `Symbol.for("x")` is
            // one symbol, while two `Symbol("x")` calls differ by their
            // own id. Without this, symbol operands fell to a raw pointer
            // compare against two separate arena allocations.
            let string_like = |expr: &HirExpr| {
                self.expr_is_string(expr)
                    || matches!(self.expr_hir_type(expr), Some(HirType::Str | HirType::Symbol))
            };
            let string_operands = string_like(lhs) && string_like(rhs);
            // `Json` (`any`-typed) operands are the one pointer-shaped
            // case where the value at that pointer can be a primitive
            // (number/string/boolean/`undefined`/`null`), not just an
            // object/array -- real Strict Equality compares those by
            // value, unlike the raw-pointer fallback below, which is only
            // correct for a genuine object/array/other reference type.
            // `thaw_json_strict_equal` (thaw-std) implements the real
            // per-kind algorithm, including reference equality for its
            // own array/object case, so this doesn't change behavior for
            // those.
            let json_operands = self.expr_hir_type(lhs) == Some(HirType::Json)
                && self.expr_hir_type(rhs) == Some(HirType::Json);
            let function_operands = |ty: Option<HirType>| matches!(ty,
                Some(HirType::Function(..) | HirType::CallableFunction(..) | HirType::FunctionWithThis(..)));
            let native_function_operands = function_operands(self.expr_hir_type(lhs))
                && function_operands(self.expr_hir_type(rhs));
            return match (lhs_value, rhs_value) {
                (BasicValueEnum::FloatValue(lhs), BasicValueEnum::FloatValue(rhs)) => self
                    .builder
                    .build_float_compare(FloatPredicate::OEQ, lhs, rhs, "eqtmp")
                    .map(Into::into)
                    .map_err(|error| error.to_string()),
                (BasicValueEnum::IntValue(lhs), BasicValueEnum::IntValue(rhs)) => self
                    .builder
                    .build_int_compare(IntPredicate::EQ, lhs, rhs, "eqtmp")
                    .map(Into::into)
                    .map_err(|error| error.to_string()),
                (BasicValueEnum::PointerValue(lhs), BasicValueEnum::PointerValue(rhs)) => {
                    if json_operands {
                        let compared = self
                            .builder
                            .build_call(
                                self.module.get_function("thaw_json_strict_equal").unwrap(),
                                &[lhs.into(), rhs.into()],
                                "json_strict_eq",
                            )
                            .map_err(|error| error.to_string())?
                            .try_as_basic_value()
                            .basic()
                            .ok_or("thaw_json_strict_equal returned no value")?
                            .into_int_value();
                        return self
                            .builder
                            .build_int_compare(
                                IntPredicate::NE,
                                compared,
                                self.context.i8_type().const_zero(),
                                "json_eq",
                            )
                            .map(Into::into)
                            .map_err(|error| error.to_string());
                    }
                    if string_operands {
                        let compared = self
                            .builder
                            .build_call(
                                self.module.get_function("thaw_string_strict_equal").unwrap(),
                                &[lhs.into(), rhs.into()],
                                "strcmp",
                            )
                            .map_err(|error| error.to_string())?
                            .try_as_basic_value()
                            .basic()
                            .ok_or("strcmp returned no value")?
                            .into_int_value();
                        return self
                            .builder
                            .build_int_compare(
                                IntPredicate::EQ,
                                compared,
                                self.context.i32_type().const_zero(),
                                "string_eq",
                            )
                            .map(Into::into)
                            .map_err(|error| error.to_string());
                    }
                    if native_function_operands {
                        let lhs = self.resolve_closure_alias(lhs)?;
                        let rhs = self.resolve_closure_alias(rhs)?;
                        return self.builder
                            .build_int_compare(IntPredicate::EQ, lhs, rhs, "function_identity_eq")
                            .map(Into::into)
                            .map_err(|error| error.to_string());
                    }
                    self.builder
                        .build_int_compare(IntPredicate::EQ, lhs, rhs, "eqtmp")
                        .map(Into::into)
                        .map_err(|error| error.to_string())
                }
                _ => Err("strict equality operands have incompatible LLVM layouts".into()),
            };
        }

        if self.expr_hir_type(lhs) == Some(HirType::I64)
            && self.expr_hir_type(rhs) == Some(HirType::I64)
        {
            let lhs = lhs_value.into_int_value();
            let rhs = rhs_value.into_int_value();
            if matches!(op, BinOp::Div | BinOp::Mod) {
                let zero = rhs.get_type().const_zero();
                let invalid = self.builder
                    .build_int_compare(IntPredicate::EQ, rhs, zero, "bigint_zero_divisor")
                    .map_err(|error| error.to_string())?;
                let function = self.current_function();
                let error_bb = self.context.append_basic_block(function, "bigint_division_error");
                let continue_bb = self.context.append_basic_block(function, "bigint_division_ok");
                self.builder.build_conditional_branch(invalid, error_bb, continue_bb)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(error_bb);
                self.compile_throw_builtin_error("RangeError", "Division by zero")?;
                self.builder.position_at_end(continue_bb);
            }
            // Native `bigint` is 64-bit: an overflowing result throws instead of
            // silently wrapping to a different value.
            let checked = match op {
                BinOp::Add => Some("llvm.sadd.with.overflow"),
                BinOp::Sub => Some("llvm.ssub.with.overflow"),
                BinOp::Mul => Some("llvm.smul.with.overflow"),
                _ => None,
            };
            if let Some(name) = checked {
                let intrinsic = inkwell::intrinsics::Intrinsic::find(name)
                    .ok_or_else(|| format!("missing intrinsic {name}"))?
                    .get_declaration(&self.module, &[lhs.get_type().into()])
                    .ok_or_else(|| format!("cannot declare intrinsic {name}"))?;
                let pair = self.builder.build_call(intrinsic, &[lhs.into(), rhs.into()], "bigint_checked")
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value().basic().ok_or("overflow intrinsic returned no value")?
                    .into_struct_value();
                let overflow = self.builder.build_extract_value(pair, 1, "bigint_overflow")
                    .map_err(|error| error.to_string())?.into_int_value();
                let value = self.builder.build_extract_value(pair, 0, "bigint_value")
                    .map_err(|error| error.to_string())?;
                self.compile_bigint_overflow_guard(overflow)?;
                return Ok(value);
            }
            if op == BinOp::LShift {
                // Exact only when the count is < 64 and shifting back restores the operand.
                // The count is clamped first so an oversized one never yields poison.
                let wide = self.builder.build_int_compare(
                    IntPredicate::UGE, rhs, rhs.get_type().const_int(64, false), "bigint_lshift_wide")
                    .map_err(|error| error.to_string())?;
                let count = self.builder.build_select(wide, rhs.get_type().const_zero(), rhs, "bigint_lshift_count")
                    .map_err(|error| error.to_string())?.into_int_value();
                let shifted = self.builder.build_left_shift(lhs, count, "bigint_lshift")
                    .map_err(|error| error.to_string())?;
                let back = self.builder.build_right_shift(shifted, count, true, "bigint_lshift_back")
                    .map_err(|error| error.to_string())?;
                let lossy = self.builder.build_int_compare(IntPredicate::NE, back, lhs, "bigint_lshift_lossy")
                    .map_err(|error| error.to_string())?;
                let zero = self.builder.build_int_compare(IntPredicate::EQ, lhs, rhs.get_type().const_zero(), "bigint_lshift_zero")
                    .map_err(|error| error.to_string())?;
                let not_zero = self.builder.build_not(zero, "bigint_lshift_nonzero").map_err(|e| e.to_string())?;
                let wide_nonzero = self.builder.build_and(wide, not_zero, "bigint_lshift_wide_nz")
                    .map_err(|error| error.to_string())?;
                let overflow = self.builder.build_or(lossy, wide_nonzero, "bigint_lshift_overflow")
                    .map_err(|error| error.to_string())?;
                self.compile_bigint_overflow_guard(overflow)?;
                return Ok(shifted.into());
            }
            return match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::LShift => unreachable!(),
                BinOp::Div => self.builder.build_int_signed_div(lhs, rhs, "bigint_div"),
                BinOp::Mod => self.builder.build_int_signed_rem(lhs, rhs, "bigint_mod"),
                BinOp::BitOr => self.builder.build_or(lhs, rhs, "bigint_or"),
                BinOp::BitXor => self.builder.build_xor(lhs, rhs, "bigint_xor"),
                BinOp::BitAnd => self.builder.build_and(lhs, rhs, "bigint_and"),
                BinOp::RShift => self.builder.build_right_shift(lhs, rhs, true, "bigint_rshift"),
                BinOp::Lt => self.builder.build_int_compare(IntPredicate::SLT, lhs, rhs, "bigint_lt"),
                BinOp::Gt => self.builder.build_int_compare(IntPredicate::SGT, lhs, rhs, "bigint_gt"),
                BinOp::LtEq => self.builder.build_int_compare(IntPredicate::SLE, lhs, rhs, "bigint_le"),
                BinOp::GtEq => self.builder.build_int_compare(IntPredicate::SGE, lhs, rhs, "bigint_ge"),
                BinOp::Exp => return Err("raw integer exponentiation is not supported".into()),
                BinOp::ZeroFillRShift | BinOp::EqEqEq => unreachable!(),
            }
            .map(Into::into)
            .map_err(|error| error.to_string());
        }

        let lhs_val = lhs_value.into_float_value();
        let rhs_val = rhs_value.into_float_value();

        match op {
            BinOp::Add => self
                .builder
                .build_float_add(lhs_val, rhs_val, "addtmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::Sub => self
                .builder
                .build_float_sub(lhs_val, rhs_val, "subtmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::Mul => self
                .builder
                .build_float_mul(lhs_val, rhs_val, "multmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::Div => self
                .builder
                .build_float_div(lhs_val, rhs_val, "divtmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::Mod => self.compile_js_rem(lhs_val, rhs_val),
            BinOp::Exp => self.compile_js_pow(lhs_val, rhs_val),
            BinOp::BitOr
            | BinOp::BitXor
            | BinOp::BitAnd
            | BinOp::LShift
            | BinOp::RShift
            | BinOp::ZeroFillRShift => {
                let i32_type = self.context.i32_type();
                let lhs_int = self.compile_to_uint32(lhs_val)?;
                let rhs_int = self.compile_to_uint32(rhs_val)?;
                let shift = self
                    .builder
                    .build_and(rhs_int, i32_type.const_int(31, false), "shift_count")
                    .map_err(|error| error.to_string())?;
                let result = match op {
                    BinOp::BitOr => self.builder.build_or(lhs_int, rhs_int, "bitor"),
                    BinOp::BitXor => self.builder.build_xor(lhs_int, rhs_int, "bitxor"),
                    BinOp::BitAnd => self.builder.build_and(lhs_int, rhs_int, "bitand"),
                    BinOp::LShift => self.builder.build_left_shift(lhs_int, shift, "lshift"),
                    BinOp::RShift => self
                        .builder
                        .build_right_shift(lhs_int, shift, true, "rshift"),
                    BinOp::ZeroFillRShift => self
                        .builder
                        .build_right_shift(lhs_int, shift, false, "urshift"),
                    _ => unreachable!(),
                }
                .map_err(|error| error.to_string())?;
                if op == BinOp::ZeroFillRShift {
                    self.builder
                        .build_unsigned_int_to_float(result, self.context.f64_type(), "bit_number")
                        .map(Into::into)
                        .map_err(|error| error.to_string())
                } else {
                    self.builder
                        .build_signed_int_to_float(result, self.context.f64_type(), "bit_number")
                        .map(Into::into)
                        .map_err(|error| error.to_string())
                }
            }
            BinOp::Lt => self
                .builder
                .build_float_compare(FloatPredicate::OLT, lhs_val, rhs_val, "lttmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::Gt => self
                .builder
                .build_float_compare(FloatPredicate::OGT, lhs_val, rhs_val, "gttmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::LtEq => self
                .builder
                .build_float_compare(FloatPredicate::OLE, lhs_val, rhs_val, "letmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::GtEq => self
                .builder
                .build_float_compare(FloatPredicate::OGE, lhs_val, rhs_val, "getmp")
                .map(Into::into)
                .map_err(|e| e.to_string()),
            BinOp::EqEqEq => unreachable!(),
        }
    }

    fn compile_js_pow(
        &mut self,
        base: FloatValue<'ctx>,
        exponent: FloatValue<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let float = self.context.f64_type();
        let exponent_nan = self.builder.build_float_compare(
            FloatPredicate::UNO, exponent, exponent, "pow_exponent_nan",
        ).map_err(|error| error.to_string())?;
        let exponent_abs = self.builder.build_call(
            self.module.get_function("llvm.fabs.f64").unwrap(),
            &[exponent.into()], "pow_exponent_abs",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("fabs returned no value")?.into_float_value();
        let exponent_infinite = self.builder.build_float_compare(
            FloatPredicate::OEQ, exponent_abs, float.const_float(f64::INFINITY), "pow_exponent_infinite",
        ).map_err(|error| error.to_string())?;
        let base_abs = self.builder.build_call(
            self.module.get_function("llvm.fabs.f64").unwrap(),
            &[base.into()], "pow_base_abs",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("fabs returned no value")?.into_float_value();
        let base_unit = self.builder.build_float_compare(
            FloatPredicate::OEQ, base_abs, float.const_float(1.0), "pow_base_unit",
        ).map_err(|error| error.to_string())?;
        let unit_to_infinite = self.builder.build_and(
            exponent_infinite, base_unit, "pow_unit_to_infinite",
        ).map_err(|error| error.to_string())?;
        let special = self.builder.build_or(
            exponent_nan, unit_to_infinite, "pow_special",
        ).map_err(|error| error.to_string())?;
        let function = self.current_function();
        let special_block = self.context.append_basic_block(function, "pow_nan");
        let regular_block = self.context.append_basic_block(function, "pow_regular");
        let merge_block = self.context.append_basic_block(function, "pow_done");
        self.builder.build_conditional_branch(special, special_block, regular_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(special_block);
        self.builder.build_unconditional_branch(merge_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(regular_block);
        let regular = self.builder.build_call(
            self.module.get_function("pow").unwrap(),
            &[base.into(), exponent.into()], "powtmp",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("pow returned no value")?.into_float_value();
        self.builder.build_unconditional_branch(merge_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(merge_block);
        let result = self.builder.build_phi(float, "pow_result")
            .map_err(|error| error.to_string())?;
        result.add_incoming(&[
            (&float.const_float(f64::NAN), special_block),
            (&regular, regular_block),
        ]);
        Ok(result.as_basic_value())
    }

    /// JS `%`. Integral operands below 2^63 in magnitude with a non-zero
    /// divisor take an integer `srem` (exact, as the remainder of two doubles is
    /// a double; the result keeps the dividend's sign, including -0 via
    /// copysign); everything else (NaN, Infinity, fractions, zero divisor,
    /// larger values) falls back to `frem` (libm fmod, which is a slow software
    /// routine in a baseline x86-64 program).
    fn compile_js_rem(
        &mut self,
        lhs: FloatValue<'ctx>,
        rhs: FloatValue<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let err = |e: inkwell::builder::BuilderError| e.to_string();
        let float = self.context.f64_type();
        let i64_type = self.context.i64_type();
        let limit = float.const_float(9_223_372_036_854_775_808.0);
        let fabs = self.module.get_function("llvm.fabs.f64").unwrap();
        let abs_of = |this: &mut Self, v: FloatValue<'ctx>| -> Result<FloatValue<'ctx>, String> {
            Ok(this
                .builder
                .build_call(fabs, &[v.into()], "rem_abs")
                .map_err(err)?
                .try_as_basic_value()
                .basic()
                .ok_or("llvm.fabs returned no value")?
                .into_float_value())
        };
        let abs_l = abs_of(self, lhs)?;
        let abs_r = abs_of(self, rhs)?;
        // Ordered compares are false for NaN, so NaN/Infinity never take the fast path.
        let l_small = self.builder.build_float_compare(FloatPredicate::OLT, abs_l, limit, "rem_l_small").map_err(err)?;
        let r_small = self.builder.build_float_compare(FloatPredicate::OLT, abs_r, limit, "rem_r_small").map_err(err)?;
        let r_nonzero = self.builder.build_float_compare(FloatPredicate::ONE, rhs, float.const_zero(), "rem_r_nonzero").map_err(err)?;
        let in_range = self.builder.build_and(l_small, r_small, "rem_in_range").map_err(err)?;
        let in_range = self.builder.build_and(in_range, r_nonzero, "rem_in_range_nz").map_err(err)?;
        // Safe operands so the conversions are never out of range.
        let l_safe = self.builder.build_select(in_range, lhs, float.const_zero(), "rem_l_safe").map_err(err)?.into_float_value();
        // A constant integer divisor is passed through unselected, so LLVM replaces the division with a multiply.
        let constant_divisor = rhs
            .get_constant()
            .is_some_and(|(r, _)| r != 0.0 && r.fract() == 0.0 && r.abs() < 9_223_372_036_854_775_808.0);
        let r_safe = if constant_divisor {
            rhs
        } else {
            self.builder.build_select(in_range, rhs, float.const_float(1.0), "rem_r_safe").map_err(err)?.into_float_value()
        };
        let li = self.builder.build_float_to_signed_int(l_safe, i64_type, "rem_li").map_err(err)?;
        let ri = self.builder.build_float_to_signed_int(r_safe, i64_type, "rem_ri").map_err(err)?;
        let l_back = self.builder.build_signed_int_to_float(li, float, "rem_l_back").map_err(err)?;
        let r_back = self.builder.build_signed_int_to_float(ri, float, "rem_r_back").map_err(err)?;
        let l_int = self.builder.build_float_compare(FloatPredicate::OEQ, l_back, l_safe, "rem_l_int").map_err(err)?;
        let r_int = self.builder.build_float_compare(FloatPredicate::OEQ, r_back, r_safe, "rem_r_int").map_err(err)?;
        let both_int = self.builder.build_and(l_int, r_int, "rem_both_int").map_err(err)?;
        let fast = self.builder.build_and(in_range, both_int, "rem_fast").map_err(err)?;

        let function = self.current_function();
        let fast_block = self.context.append_basic_block(function, "rem_fast");
        let slow_block = self.context.append_basic_block(function, "rem_slow");
        let done_block = self.context.append_basic_block(function, "rem_done");
        self.builder.build_conditional_branch(fast, fast_block, slow_block).map_err(err)?;

        self.builder.position_at_end(fast_block);
        let rem = self.builder.build_int_signed_rem(li, ri, "rem_srem").map_err(err)?;
        let rem_f = self.builder.build_signed_int_to_float(rem, float, "rem_srem_f").map_err(err)?;
        let copysign = self.module.get_function("llvm.copysign.f64").unwrap_or_else(|| {
            self.module.add_function(
                "llvm.copysign.f64",
                float.fn_type(&[float.into(), float.into()], false),
                None,
            )
        });
        let signed = self
            .builder
            .build_call(copysign, &[rem_f.into(), lhs.into()], "rem_signed")
            .map_err(err)?
            .try_as_basic_value()
            .basic()
            .ok_or("llvm.copysign returned no value")?
            .into_float_value();
        let fast_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done_block).map_err(err)?;

        self.builder.position_at_end(slow_block);
        let slow = self.builder.build_float_rem(lhs, rhs, "modtmp").map_err(err)?;
        let slow_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done_block).map_err(err)?;

        self.builder.position_at_end(done_block);
        let result = self.builder.build_phi(float, "rem_result").map_err(err)?;
        result.add_incoming(&[(&signed, fast_end), (&slow, slow_end)]);
        Ok(result.as_basic_value())
    }

    // ECMAScript ToUint32's bit pattern is also ToInt32's bit pattern.
    fn compile_to_uint32(&mut self, value: FloatValue<'ctx>) -> Result<IntValue<'ctx>, String> {
        // |value| < 2^63 (the common case): `fptosi` truncates toward zero and keeping the low 32 bits
        // is the modulo 2^32, so no libm `trunc`/`fmod` call. NaN, Infinity and larger magnitudes
        // (all integers) are reduced first.
        let err = |error: inkwell::builder::BuilderError| error.to_string();
        let float = self.context.f64_type();
        let fabs = self.module.get_function("llvm.fabs.f64").unwrap();
        let magnitude = self.builder.build_call(fabs, &[value.into()], "bit_abs")
            .map_err(err)?.try_as_basic_value().basic()
            .ok_or("llvm.fabs returned no value")?.into_float_value();
        let small = self.builder.build_float_compare(
            FloatPredicate::OLT, magnitude, float.const_float(9_223_372_036_854_775_808.0), "bit_small",
        ).map_err(err)?;
        let entry = self.builder.get_insert_block().unwrap();
        let function = self.current_function();
        let slow_block = self.context.append_basic_block(function, "bit_slow");
        let done_block = self.context.append_basic_block(function, "bit_done");
        self.builder.build_conditional_branch(small, done_block, slow_block).map_err(err)?;

        self.builder.position_at_end(slow_block);
        let finite = self.builder.build_float_compare(
            FloatPredicate::OLT, magnitude, float.const_float(f64::INFINITY), "bit_finite",
        ).map_err(err)?;
        let safe = self.builder.build_select(finite, value, float.const_zero(), "bit_finite_value")
            .map_err(err)?.into_float_value();
        let reduced = self.builder.build_float_rem(safe, float.const_float(4_294_967_296.0), "bit_remainder")
            .map_err(err)?;
        self.builder.build_unconditional_branch(done_block).map_err(err)?;

        self.builder.position_at_end(done_block);
        let operand = self.builder.build_phi(float, "bit_operand").map_err(err)?;
        operand.add_incoming(&[(&value, entry), (&reduced, slow_block)]);
        let wide = self.builder.build_float_to_signed_int(
            operand.as_basic_value().into_float_value(), self.context.i64_type(), "bit_int64",
        ).map_err(err)?;
        self.builder.build_int_truncate(wide, self.context.i32_type(), "bit_uint32").map_err(err)
    }
}
