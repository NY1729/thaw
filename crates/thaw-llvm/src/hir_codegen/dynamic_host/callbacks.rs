/// A callback with a `Json`/`any` parameter must see live JS values, so it
/// registers through the graph wrapper wherever it is created: as a direct
/// argument, as a field of an object literal, as an array element or as an
/// optional callback argument.
// ponytail: the graph encoder copies a byte view element by element (about 6x
// slower than the legacy replacer for a 4 MiB Buffer), so a callback that also
// takes a byte-buffer parameter keeps the legacy wrapper; speed up the graph
// encoder's byte path to drop this.
/// `thaw_hir::non_escaping_json_params` of a callback closure, lined up with the callback's function-type
/// parameters (the closure may take a hidden receiver the type does not list). Empty (everything escaping) when
/// the two cannot be lined up.
fn aligned_non_escaping_json(
    closure_expr: &HirExpr,
    param_count: usize,
    known: &std::collections::HashMap<String, Vec<bool>>,
) -> Vec<bool> {
    let mut flags = thaw_hir::non_escaping_json_params_with(closure_expr, known);
    if flags.len() < param_count {
        return Vec::new();
    }
    flags.drain(..flags.len() - param_count);
    flags
}

pub(super) fn json_callback_wants_graph(params: &[HirType]) -> bool {
    let takes_byte_buffer = params.iter().any(|param| param.is_bytes()
        || matches!(param, HirType::Array(element) if **element == HirType::F64));
    fn contains_collection(ty: &HirType) -> bool {
        match ty {
            HirType::Map(..) | HirType::Set(_) => true,
            HirType::Object(fields) => fields.iter().any(|(_, field)| contains_collection(field)),
            HirType::Array(inner) | HirType::Optional(inner) | HirType::Nullable(inner)
            | HirType::Nullish(inner) => contains_collection(inner),
            HirType::Tuple(members) | HirType::Union(members) => members.iter().any(contains_collection),
            _ => false,
        }
    }
    params.iter().any(contains_collection) || (!takes_byte_buffer && params.contains(&HirType::Json))
}

/// The callback's `jsvalue_param_mask` (thaw-js graph wire): low 32 bits = positions a value crosses as a
/// handle lease (`JsValue`, `Function`, `CallableFunction`, or a `NonArrowReceiver(JsValue)` at 0); high
/// 32 bits = `Str` positions, where an `Error` arriving there is framed as a native Error.
fn jsvalue_param_mask(params: &[HirType]) -> u64 {
    params
        .iter()
        .enumerate()
        .filter(|(index, param)| {
            matches!(
                param,
                HirType::JsValue | HirType::Function(_, _) | HirType::CallableFunction(..)
            ) || (*index == 0 && matches!(param,
                HirType::NonArrowReceiver(inner) if **inner == HirType::JsValue))
        })
        .map(|(index, _)| 1u64 << index)
        .sum::<u64>()
        // High half: `Str` positions. A `: Error` annotation lowers to `Str`, so an Error object arriving
        // there must be framed as a native Error, not `String(error)`.
        | params
            .iter()
            .enumerate()
            .filter(|(index, param)| *index < 32 && **param == HirType::Str)
            .map(|(index, _)| 1u64 << (32 + index))
            .sum::<u64>()
        // A `Bytes` position sets both its low and its high bit (no other type can: a position is never both a
        // handle and a `Str`): the thaw-js wire then aliases the host buffer's store instead of leasing it.
        | params
            .iter()
            .enumerate()
            .filter(|(index, param)| *index < 32 && **param == HirType::Bytes)
            .map(|(index, _)| (1u64 << index) | (1u64 << (32 + index)))
            .sum::<u64>()
}

fn json_callback_result_wants_graph(result: &HirType) -> bool {
    match result {
        HirType::Json | HirType::Dictionary(_) => true,
        HirType::Promise(inner) | HirType::Optional(inner) | HirType::Nullable(inner)
        | HirType::Nullish(inner) | HirType::Array(inner) => json_callback_result_wants_graph(inner),
        HirType::Tuple(members) | HirType::Union(members) => members.iter().any(json_callback_result_wants_graph),
        _ => false,
    }
}

impl<'ctx> HirCompiler<'ctx> {
    /// A `Str` argument a JS caller may omit: `null`/`undefined` becomes the empty string, anything else decodes as usual.
    fn compile_json_str_or_empty(&mut self, argument: PointerValue<'ctx>) -> Result<BasicValueEnum<'ctx>, String> {
        let nullish = self.builder.build_call(
            self.module.get_function("thaw_json_is_nullish").unwrap(),
            &[argument.into()], "optional_argument_nullish",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("JSON nullish check returned no value")?.into_int_value();
        let absent = self.builder.build_int_compare(
            inkwell::IntPredicate::NE, nullish, self.context.i8_type().const_zero(), "optional_argument_absent",
        ).map_err(|error| error.to_string())?;
        let function = self.current_function();
        let empty_block = self.context.append_basic_block(function, "optional_argument_empty");
        let value_block = self.context.append_basic_block(function, "optional_argument_value");
        let done = self.context.append_basic_block(function, "optional_argument_done");
        self.builder.build_conditional_branch(absent, empty_block, value_block).map_err(|error| error.to_string())?;
        self.builder.position_at_end(empty_block);
        let empty = self.intern_string("", "optional_argument_default").map_err(|error| error.to_string())?
            .as_pointer_value();
        self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
        self.builder.position_at_end(value_block);
        let decoded = self.compile_json_value_to_native(argument.into(), &HirType::Str)?;
        let value_end = self.builder.get_insert_block().ok_or("optional argument has no block")?;
        self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        let phi = self.builder.build_phi(self.context.ptr_type(AddressSpace::default()), "optional_argument")
            .map_err(|error| error.to_string())?;
        phi.add_incoming(&[(&empty, empty_block), (&decoded.into_pointer_value(), value_end)]);
        Ok(phi.as_basic_value())
    }

    fn compile_js_callback_from_json(
        &mut self,
        json: BasicValueEnum<'ctx>,
        params: &[HirType],
        ret: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_js_callback_from_json_spreading(json, params, ret, false)
    }

    /// `spread_last` marks a callable whose trailing native `Array` parameter is a packed
    /// rest array: its elements are passed to JS as individual arguments.
    fn compile_js_callback_from_json_spreading(
        &mut self,
        json: BasicValueEnum<'ctx>,
        params: &[HirType],
        ret: &HirType,
        spread_last: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let Some(HirType::NonArrowReceiver(receiver_type)) = params.first() {
            let visible = &params[1..];
            let closure = self.compile_js_callback_from_json_spreading(
                json, visible, ret, spread_last,
            )?.into_pointer_value();
            self.compile_js_method_receiver_forwarder(
                closure, receiver_type, visible, ret,
            )?;
            return Ok(closure.into());
        }
        // A decoded Function can escape through a global or capture. Tracing
        // must be enabled before module initialization allocates the closure.
        self.tracks_owned_json_roots = true;
        // The callback-origin acquisition needs the same captured Host ops
        // while decoding, before the generated adapter is ever invoked.
        self.compile_register_js_callback_host_operations()?;
        let retained_handle = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_callback_origin_acquire").unwrap(),
                &[json.into()],
                "js_callback_handle",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("thaw_json_handle_id returned no callback handle")?;

        let parent = self
            .builder
            .get_insert_block()
            .ok_or("JS callback must be decoded inside a function")?;
        let name = format!("__thaw_js_callback_{}", self.next_lambda);
        self.next_lambda += 1;
        let adapter = self.module.add_function(
            &name,
            self.function_type(params, ret)?,
            Some(Linkage::Internal),
        );
        // This adapter is a separate LLVM function. Its exception branch
        // must not target a catch block in the function that creates it.
        let adapter_body_result: Result<(), String> = isolated_codegen_scope!(self, {
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);
        let environment = adapter
            .get_first_param()
            .ok_or("JS callback adapter is missing its environment")?
            .into_pointer_value();
        let handle_slot = unsafe {
            self.builder.build_in_bounds_gep(
                self.context.i8_type(),
                environment,
                &[self.context.i64_type().const_int(CLOSURE_CAPTURE_BASE, false)],
                "js_callback_handle_slot",
            )
        }
        .map_err(|error| error.to_string())?;
        let adapter_handle = self
            .builder
            .build_load(self.context.i64_type(), handle_slot, "js_callback_handle")
            .map_err(|error| error.to_string())?;
        self.compile_register_js_callback_host_operations()?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_begin").unwrap(),
            &[], "begin_js_callback_argument_scope",
        ).map_err(|error| error.to_string())?;
        let arguments = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_array_new").unwrap(),
                &[],
                "js_callback_arguments",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_array_new did not return callback arguments")?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_own").unwrap(),
            &[arguments.into()], "own_js_callback_arguments",
        ).map_err(|error| error.to_string())?;
        let marshal_failed = self.context.append_basic_block(adapter, "js_callback_marshal_failed");
        self.push_catch_target(marshal_failed);
        let marshalled = (|| -> Result<(), String> {
            for (index, ty) in params.iter().enumerate() {
                let value = adapter.get_nth_param((index + 1) as u32)
                    .ok_or("JS callback adapter is missing an argument")?;
                if let (true, true, HirType::Array(element)) = (spread_last, index + 1 == params.len(), ty) {
                    let packed = self.compile_native_array_to_json(value.into_pointer_value(), element)?;
                    self.builder
                        .build_call(
                            self.module.get_function("thaw_json_array_extend").unwrap(),
                            &[arguments.into(), packed.into()],
                            "spread_rest_arguments",
                        )
                        .map_err(|error| error.to_string())?;
                    self.builder
                        .build_call(
                            self.module.get_function("thaw_json_destroy").unwrap(),
                            &[packed.into()],
                            "destroy_packed_rest_arguments",
                        )
                        .map_err(|error| error.to_string())?;
                    continue;
                }
                self.compile_json_array_push_native(arguments, value, ty)?;
            }
            Ok(())
        })();
        self.pop_catch_target();
        marshalled?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_end").unwrap(),
            &[self.context.i8_type().const_zero().into()], "finish_js_callback_argument_scope",
        ).map_err(|error| error.to_string())?;
        let arguments_json = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_graph_encode").unwrap(),
                &[arguments.into()],
                "js_callback_arguments_json",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_stringify did not return callback arguments")?;
        let arguments_json = self.compile_check_json_stringify_error_with_cleanup(arguments_json, &[arguments])?;
        let result = self
            .builder
            .build_call(
                self.module.get_function("thaw_tjs_call_handle_graph_result").unwrap(),
                &[adapter_handle.into(), arguments_json.into()],
                "js_callback_result",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_js_call_handle_result did not return a result")?
            .into_struct_value();
        let error = self
            .builder
            .build_extract_value(result, 1, "js_callback_error")
            .map_err(|error| error.to_string())?;
        let value = self
            .builder
            .build_extract_value(result, 0, "js_callback_value")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[arguments_json.into()],
                "destroy_js_callback_arguments_string",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[arguments.into()],
                "destroy_js_callback_arguments",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        if *ret == HirType::Void {
            self.builder
                .build_call(
                    self.module.get_function("thaw_json_discard_graph_wire").unwrap(),
                    &[value.into()],
                    "discard_js_callback_void_graph",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_call(
                    self.module.get_function("thaw_cstring_destroy").unwrap(),
                    &[value.into()],
                    "destroy_js_callback_result_string",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_return(None)
                .map_err(|error| error.to_string())?;
        } else {
            let result_json = self.compile_decode_js_graph(value)?;

            let decoded = self.compile_typed_dynamic_result(result_json, ret)?;
            self.builder
                .build_return(Some(&decoded))
                .map_err(|error| error.to_string())?;
        }
        self.builder.position_at_end(marshal_failed);
        self.compile_discard_typed_decode_scope()?;
        self.build_default_return()?;
        Ok(())
        });
        self.builder.position_at_end(parent);
        adapter_body_result?;
        let this_adapter = self.compile_js_callback_this_adapter(
            adapter,
            params,
            ret,
            spread_last,
            &format!("{name}__thaw_this_adapter"),
        )?;

        let closure = self
            .builder
            .build_call(
                self.module.get_function("thaw_arena_alloc").unwrap(),
                &[
                    self.context
                        .i64_type()
                        .const_int(CLOSURE_CAPTURE_BASE + 8, false)
                        .into(),
                    self.context.i64_type().const_int(8, false).into(),
                ],
                "js_callback_closure",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_arena_alloc did not return a callback closure")?
            .into_pointer_value();
        self.builder
            .build_store(closure, adapter.as_global_value().as_pointer_value())
            .map_err(|error| error.to_string())?;
        for offset in [CLOSURE_THIS_ENTRY_OFFSET, CLOSURE_CAPTURE_BASE] {
            let slot = unsafe {
                self.builder.build_in_bounds_gep(
                    self.context.i8_type(),
                    closure,
                    &[self.context.i64_type().const_int(offset, false)],
                    "js_callback_closure_slot",
                )
            }
            .map_err(|error| error.to_string())?;
            if offset == CLOSURE_CAPTURE_BASE {
                self.builder
                    .build_store(slot, retained_handle)
                    .map_err(|error| error.to_string())?;
            } else {
                self.builder
                    .build_store(slot, this_adapter.as_global_value().as_pointer_value())
                    .map_err(|error| error.to_string())?;
            }
        }
        let registered = self.builder.build_call(
            self.module.get_function("thaw_json_register_callback_origin").unwrap(),
            &[closure.into(), retained_handle.into()], "register_js_callback_origin",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("callback origin registration returned no value")?;
        self.compile_check_json_host_error(registered, None)?;
        Ok(closure.into())
    }

    /// A method-valued JS callback has a private first native parameter. Its
    /// physical entry forwards that receiver through the closure's existing
    /// this-aware adapter; it is never serialized as a visible JS argument.
    fn compile_js_method_receiver_forwarder(
        &mut self,
        closure: PointerValue<'ctx>,
        receiver_type: &HirType,
        visible: &[HirType],
        ret: &HirType,
    ) -> Result<(), String> {
        let parent = self.builder.get_insert_block()
            .ok_or("method receiver forwarder needs a parent block")?;
        let name = format!("__thaw_js_method_forwarder_{}", self.next_lambda);
        self.next_lambda += 1;
        let adapter = self.module.add_function(
            &name, self.function_type(
                &std::iter::once(HirType::NonArrowReceiver(Box::new(receiver_type.clone())))
                    .chain(visible.iter().cloned()).collect::<Vec<_>>(), ret,
            )?, Some(Linkage::Internal),
        );
        let result = isolated_codegen_scope!(self, {
            let entry = self.context.append_basic_block(adapter, "entry");
            let cleanup_failed = self.context.append_basic_block(adapter, "cleanup_failed");
            self.builder.position_at_end(entry);
            let environment = adapter.get_first_param()
                .ok_or("method receiver forwarder has no closure environment")?
                .into_pointer_value();
            let i64_type = self.context.i64_type();
            let pointer_type = self.context.ptr_type(AddressSpace::default());
            let owned_receiver_json_slot = self.builder.build_alloca(
                pointer_type, "method_receiver_owned_json_slot",
            ).map_err(|error| error.to_string())?;
            self.builder.build_store(owned_receiver_json_slot, pointer_type.const_null())
                .map_err(|error| error.to_string())?;
            let payload = adapter.get_nth_param(1)
                .ok_or("method receiver forwarder is missing its private receiver")?
                .into_pointer_value();
            let receiver_kind_slot = self.builder.build_alloca(
                self.context.i8_type(), "method_receiver_forward_kind_slot",
            ).map_err(|error| error.to_string())?;
            let receiver_word_slot = self.builder.build_alloca(
                i64_type, "method_receiver_forward_word_slot",
            ).map_err(|error| error.to_string())?;
            let kind_ptr = unsafe { self.builder.build_in_bounds_gep(
                i64_type, payload,
                &[i64_type.const_zero()], "method_receiver_kind_ptr",
            ) }.map_err(|error| error.to_string())?;
            let word_ptr = unsafe { self.builder.build_in_bounds_gep(
                i64_type, payload,
                &[i64_type.const_int(1, false)], "method_receiver_word_ptr",
            ) }.map_err(|error| error.to_string())?;
            let kind = self.builder.build_load(i64_type, kind_ptr, "method_receiver_kind")
                .map_err(|error| error.to_string())?.into_int_value();
            let word = self.builder.build_load(i64_type, word_ptr, "method_receiver_word")
                .map_err(|error| error.to_string())?.into_int_value();
            let is_native = if matches!(receiver_type, HirType::Object(_)) {
                self.builder.build_int_compare(
                    IntPredicate::EQ, kind, i64_type.const_int(9, false),
                    "method_receiver_is_native_object",
                ).map_err(|error| error.to_string())?
            } else {
                self.context.bool_type().const_zero()
            };
            let materialize = self.context.append_basic_block(adapter, "materialize_native_receiver");
            let direct = self.context.append_basic_block(adapter, "forward_receiver");
            let join = self.context.append_basic_block(adapter, "receiver_ready");
            self.builder.build_conditional_branch(is_native, materialize, direct)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(materialize);
            if matches!(receiver_type, HirType::Object(_)) {
                self.push_catch_target(cleanup_failed);
                // Keep the full native receiver as a live actual-kind Json
                // projection. A declared-view snapshot loses fields and aliasing.
                let json = self.compile_non_arrow_json_value(
                    adapter, self.context.i8_type().const_int(9, false), word,
                )?;
                self.builder.build_store(owned_receiver_json_slot, json)
                    .map_err(|error| error.to_string())?;
                let json_word = self.builder.build_ptr_to_int(json, i64_type, "method_receiver_json_word")
                    .map_err(|error| error.to_string())?;
                self.builder.build_store(receiver_kind_slot, self.context.i8_type().const_int(7, false))
                    .map_err(|error| error.to_string())?;
                self.builder.build_store(receiver_word_slot, json_word)
                    .map_err(|error| error.to_string())?;
            }
            self.builder.build_unconditional_branch(join).map_err(|error| error.to_string())?;

            self.builder.position_at_end(direct);
            let direct_kind = self.builder.build_int_truncate(kind, self.context.i8_type(), "method_receiver_direct_kind")
                .map_err(|error| error.to_string())?;
            self.builder.build_store(receiver_kind_slot, direct_kind)
                .map_err(|error| error.to_string())?;
            self.builder.build_store(receiver_word_slot, word)
                .map_err(|error| error.to_string())?;
            self.builder.build_unconditional_branch(join).map_err(|error| error.to_string())?;

            self.builder.position_at_end(join);
            let receiver_word = self.builder.build_load(i64_type, receiver_word_slot, "method_receiver_forward_word")
                .map_err(|error| error.to_string())?.into_int_value();
            let receiver_kind = self.builder.build_load(self.context.i8_type(), receiver_kind_slot, "method_receiver_forward_kind")
                .map_err(|error| error.to_string())?.into_int_value();
            let receiver = self.builder.build_insert_value(
                self.receiver_type().get_undef(), receiver_kind, 0, "method_receiver_with_kind",
            ).map_err(|error| error.to_string())?.into_struct_value();
            let receiver = self.builder.build_insert_value(
                receiver, receiver_word, 1, "method_receiver_with_word",
            ).map_err(|error| error.to_string())?.into_struct_value();
            let this_slot = unsafe { self.builder.build_in_bounds_gep(
                self.context.i8_type(), environment,
                &[i64_type.const_int(CLOSURE_THIS_ENTRY_OFFSET, false)], "method_callback_this_slot",
            ) }.map_err(|error| error.to_string())?;
            let this_entry = self.builder.build_load(
                self.context.ptr_type(AddressSpace::default()), this_slot, "method_callback_this_entry",
            ).map_err(|error| error.to_string())?.into_pointer_value();
            let mut arguments = vec![
                BasicMetadataValueEnum::from(environment),
                BasicMetadataValueEnum::from(receiver),
            ];
            arguments.extend(adapter.get_param_iter().skip(2).map(BasicMetadataValueEnum::from));
            let call = self.builder.build_indirect_call(
                self.this_entry_function_type(visible, ret)?, this_entry, &arguments,
                "invoke_js_method_with_private_receiver",
            ).map_err(|error| error.to_string())?;
            if matches!(receiver_type, HirType::Object(_)) {
                self.branch_on_pending_exception()?;
            }
            if matches!(receiver_type, HirType::Object(_)) {
                let owned = self.builder.build_load(pointer_type, owned_receiver_json_slot, "owned_method_receiver_json")
                    .map_err(|error| error.to_string())?.into_pointer_value();
                self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                    &[owned.into()], "destroy_owned_method_receiver_json")
                    .map_err(|error| error.to_string())?;
            }
            if *ret == HirType::Void {
                self.builder.build_return(None).map_err(|error| error.to_string())?;
            } else {
                let value = call.try_as_basic_value().basic()
                    .ok_or("JS method receiver forwarder returned no value")?;
                self.builder.build_return(Some(&value)).map_err(|error| error.to_string())?;
            }
            if matches!(receiver_type, HirType::Object(_)) {
                self.pop_catch_target();
                self.builder.position_at_end(cleanup_failed);
                let owned = self.builder.build_load(pointer_type, owned_receiver_json_slot, "failed_owned_method_receiver_json")
                    .map_err(|error| error.to_string())?.into_pointer_value();
                self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                    &[owned.into()], "destroy_failed_method_receiver_json")
                    .map_err(|error| error.to_string())?;
                self.branch_on_pending_exception()?;
                self.build_default_return()?;
            }
            Ok::<(), String>(())
        });
        self.builder.position_at_end(parent);
        result?;
        let entry_slot = unsafe { self.builder.build_in_bounds_gep(
            self.context.i8_type(), closure,
            &[self.context.i64_type().const_zero()], "method_callback_entry_slot",
        ) }.map_err(|error| error.to_string())?;
        self.builder.build_store(entry_slot, adapter.as_global_value().as_pointer_value())
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn compile_register_js_callback_host_operations(&mut self) -> Result<(), String> {
        let operations = [
            "thaw_tjs_retain_handle", "thaw_tjs_release_handle",
            "thaw_tjs_get_property_json_key_result", "thaw_tjs_host_query_result",
            "thaw_tjs_host_date_set_result", "thaw_tjs_set_property_graph_result",
            "thaw_tjs_property_predicate_json_key_result", "thaw_tjs_host_enumerate_result",
        ].iter().map(|name| self.module.get_function(name).unwrap()
            .as_global_value().as_pointer_value().into())
            .collect::<Vec<BasicMetadataValueEnum<'ctx>>>();
        self.builder.build_call(self.module.get_function("thaw_json_register_host_operations").unwrap(),
            &operations, "register_js_callback_host_operations")
            .map_err(|error| error.to_string())?;
        self.compile_register_js_error_factory()?;
        Ok(())
    }

    fn compile_register_js_error_factory(&mut self) -> Result<(), String> {
        let operations = [
            "thaw_tjs_error_from_tagged_handle",
            "thaw_tjs_lookup_native_object",
            "thaw_tjs_intern_native_object",
        ].iter().map(|name| self.module.get_function(name).unwrap()
            .as_global_value().as_pointer_value().into())
            .collect::<Vec<BasicMetadataValueEnum<'ctx>>>();
        self.builder.build_call(
            self.module.get_function("thaw_json_register_error_factory").unwrap(),
            &operations,
            "register_js_error_factory",
        ).map_err(|error| error.to_string())?;
        let primitive_get = self.module.get_function("thaw_tjs_get_property_primitive_result").unwrap();
        self.builder.build_call(
            self.module.get_function("thaw_json_register_host_primitive_get").unwrap(),
            &[primitive_get.as_global_value().as_pointer_value().into()],
            "register_js_primitive_get",
        ).map_err(|error| error.to_string())?;
        let engine_id = self.builder.build_call(
            self.module.get_function("thaw_tjs_engine_id").unwrap(),
            &[],
            "js_engine_id",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_json_set_js_engine").unwrap(),
            &[engine_id.try_as_basic_value().basic().unwrap().into()],
            "set_js_engine",
        ).map_err(|error| error.to_string())?;
        Ok(())
    }

    // Only the this-aware entry changes: a plain extracted call still uses
    // the ordinary entry above, which invokes a JS function without this.
    fn compile_js_callback_this_adapter(
        &mut self,
        ordinary: FunctionValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        spread_last: bool,
        name: &str,
    ) -> Result<FunctionValue<'ctx>, String> {
        let adapter = self.module.add_function(
            name, self.this_entry_function_type(params, ret)?, Some(Linkage::Internal),
        );
        let parent = self.builder.get_insert_block()
            .ok_or("JS callback this adapter needs an insertion block")?;
        let adapter_body_result: Result<(), String> = isolated_codegen_scope!(self, {
        let entry = self.context.append_basic_block(adapter, "entry");
        let legacy = self.context.append_basic_block(adapter, "legacy_receiver");
        let graph = self.context.append_basic_block(adapter, "graph_receiver");
        self.builder.position_at_end(entry);
        let receiver = adapter.get_nth_param(1)
            .ok_or("JS callback this adapter is missing its receiver")?
            .into_struct_value();
        let kind = self.builder.build_extract_value(receiver, 0, "js_callback_this_kind")
            .map_err(|error| error.to_string())?.into_int_value();
        let word = self.builder.build_extract_value(receiver, 1, "js_callback_this_word")
            .map_err(|error| error.to_string())?.into_int_value();
        // Native Symbol and aggregate pointers have no reconstructible JS
        // identity in the canonical two-word receiver ABI. Keep their old
        // ignored-this call rather than turning accepted calls into errors.
        let symbol = self.builder.build_int_compare(IntPredicate::EQ, kind,
            self.context.i8_type().const_int(6, false), "js_callback_symbol_this")
            .map_err(|error| error.to_string())?;
        let aggregate = self.builder.build_int_compare(IntPredicate::EQ, kind,
            self.context.i8_type().const_int(9, false), "js_callback_aggregate_this")
            .map_err(|error| error.to_string())?;
        let legacy_kind = self.builder.build_or(symbol, aggregate, "js_callback_legacy_this")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(legacy_kind, legacy, graph)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(legacy);
        let mut legacy_args = vec![BasicMetadataValueEnum::from(
            adapter.get_first_param().ok_or("JS callback this adapter has no environment")?,
        )];
        legacy_args.extend(adapter.get_param_iter().skip(2).map(BasicMetadataValueEnum::from));
        let legacy_result = self.builder.build_call(ordinary, &legacy_args, "js_callback_legacy_call")
            .map_err(|error| error.to_string())?;
        if *ret == HirType::Void {
            self.builder.build_return(None).map_err(|error| error.to_string())?;
        } else {
            let value = legacy_result.try_as_basic_value().basic()
                .ok_or("JS callback legacy call returned no value")?;
            self.builder.build_return(Some(&value)).map_err(|error| error.to_string())?;
        }

        self.builder.position_at_end(graph);
        let live = self.builder.build_int_compare(IntPredicate::EQ, kind,
            self.context.i8_type().const_int(8, false), "js_callback_live_this")
            .map_err(|error| error.to_string())?;
        let live_block = self.context.append_basic_block(adapter, "live_this");
        let value_block = self.context.append_basic_block(adapter, "value_this");
        let join = self.context.append_basic_block(adapter, "this_json_ready");
        self.builder.build_conditional_branch(live, live_block, value_block)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(live_block);
        let live_json = self.compile_dynamic_value_placeholder_unchecked(word.into())?
            .into_pointer_value();
        self.builder.build_unconditional_branch(join).map_err(|error| error.to_string())?;
        let live_end = self.builder.get_insert_block().unwrap();

        self.builder.position_at_end(value_block);
        let value_json = self.compile_non_arrow_json_value(adapter, kind, word)?;
        self.builder.build_unconditional_branch(join).map_err(|error| error.to_string())?;
        let value_end = self.builder.get_insert_block().unwrap();

        self.builder.position_at_end(join);
        let receiver_json = self.builder.build_phi(
            self.context.ptr_type(AddressSpace::default()), "js_callback_receiver_json",
        ).map_err(|error| error.to_string())?;
        receiver_json.add_incoming(&[
            (&live_json, live_end), (&value_json, value_end),
        ]);
        let receiver_json = receiver_json.as_basic_value();
        self.compile_register_js_callback_host_operations()?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_begin").unwrap(),
            &[], "begin_js_callback_this_argument_scope",
        ).map_err(|error| error.to_string())?;
        let arguments = self.builder.build_call(
            self.module.get_function("thaw_json_array_new").unwrap(), &[],
            "js_callback_this_arguments",
        ).map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("thaw_json_array_new did not return callback arguments")?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_own").unwrap(),
            &[arguments.into()], "own_js_callback_this_arguments",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_json_array_push_json").unwrap(),
            &[arguments.into(), receiver_json.into()], "push_js_callback_this")
            .map_err(|error| error.to_string())?;
        // The array cloned the receiver. A tag-7 Json is borrowed from the
        // caller; all scalar/handle-wrapper roots here were just created.
        let borrowed = self.builder.build_int_compare(IntPredicate::EQ, kind,
            self.context.i8_type().const_int(7, false), "js_callback_borrowed_this")
            .map_err(|error| error.to_string())?;
        let keep = self.context.append_basic_block(adapter, "keep_borrowed_this");
        let destroy = self.context.append_basic_block(adapter, "destroy_owned_this");
        self.builder.build_conditional_branch(borrowed, keep, destroy)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(destroy);
        self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
            &[receiver_json.into()], "destroy_js_callback_this")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(keep).map_err(|error| error.to_string())?;
        self.builder.position_at_end(keep);
        let marshal_failed = self.context.append_basic_block(adapter, "js_callback_this_marshal_failed");
        self.push_catch_target(marshal_failed);
        let marshalled = (|| -> Result<(), String> {
            for (index, ty) in params.iter().enumerate() {
                let value = adapter.get_nth_param((index + 2) as u32)
                    .ok_or("JS callback this adapter is missing an argument")?;
                if spread_last && index + 1 == params.len() {
                    let HirType::Array(element) = ty else {
                        return Err("rest callback this adapter expects a packed array in its final parameter".into());
                    };
                    let packed = self.compile_native_array_to_json(value.into_pointer_value(), element)?;
                    self.builder.build_call(
                        self.module.get_function("thaw_json_array_extend").unwrap(),
                        &[arguments.into(), packed.into()], "spread_this_rest_arguments",
                    ).map_err(|error| error.to_string())?;
                    self.builder.build_call(
                        self.module.get_function("thaw_json_destroy").unwrap(),
                        &[packed.into()], "destroy_this_packed_rest_arguments",
                    ).map_err(|error| error.to_string())?;
                    continue;
                }
                self.compile_json_array_push_native(arguments, value, ty)?;
            }
            Ok(())
        })();
        self.pop_catch_target();
        marshalled?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_end").unwrap(),
            &[self.context.i8_type().const_zero().into()], "finish_js_callback_this_argument_scope",
        ).map_err(|error| error.to_string())?;
        let arguments_json = self.builder.build_call(
            self.module.get_function("thaw_json_graph_encode").unwrap(),
            &[arguments.into()], "js_callback_this_arguments_json",
        ).map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("thaw_json_graph_encode returned no callback arguments")?;
        let arguments_json = self.compile_check_json_stringify_error_with_cleanup(
            arguments_json, &[arguments],
        )?;
        let environment = adapter.get_first_param()
            .ok_or("JS callback this adapter has no environment")?.into_pointer_value();
        let handle_slot = unsafe { self.builder.build_in_bounds_gep(
            self.context.i8_type(), environment,
            &[self.context.i64_type().const_int(CLOSURE_CAPTURE_BASE, false)],
            "js_callback_this_handle_slot",
        ) }.map_err(|error| error.to_string())?;
        let handle = self.builder.build_load(self.context.i64_type(), handle_slot,
            "js_callback_this_handle").map_err(|error| error.to_string())?;
        let result = self.builder.build_call(
            self.module.get_function("thaw_tjs_call_handle_with_this_graph_wire_result").unwrap(),
            &[handle.into(), arguments_json.into()], "js_callback_this_result",
        ).map_err(|error| error.to_string())?
            .try_as_basic_value().basic()
            .ok_or("JS callback this call returned no result")?.into_struct_value();
        let error = self.builder.build_extract_value(result, 1, "js_callback_this_error")
            .map_err(|error| error.to_string())?;
        let value = self.builder.build_extract_value(result, 0, "js_callback_this_value")
            .map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[arguments_json.into()], "destroy_js_callback_this_arguments_string")
            .map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
            &[arguments.into()], "destroy_js_callback_this_arguments")
            .map_err(|error| error.to_string())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        if *ret == HirType::Void {
            self.builder.build_call(self.module.get_function("thaw_json_discard_graph_wire").unwrap(),
                &[value.into()], "discard_js_callback_this_void_graph")
                .map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[value.into()], "destroy_js_callback_this_result_string")
                .map_err(|error| error.to_string())?;
            self.builder.build_return(None).map_err(|error| error.to_string())?;
        } else {
            let result_json = self.compile_decode_js_graph(value)?;
            let decoded = self.compile_typed_dynamic_result(result_json, ret)?;
            self.builder.build_return(Some(&decoded)).map_err(|error| error.to_string())?;
        }
        self.builder.position_at_end(marshal_failed);
        self.compile_discard_typed_decode_scope()?;
        self.build_default_return()?;
        Ok(())
        });
        self.builder.position_at_end(parent);
        adapter_body_result?;
        Ok(adapter)
    }

    fn compile_jit_argument_slots(
        &mut self,
        value: BasicValueEnum<'ctx>,
        ty: &HirType,
        path: &str,
        output: &mut Vec<BasicValueEnum<'ctx>>,
    ) -> Result<(), String> {
        if *ty == HirType::JsValue {
            output.push(
                self.builder
                    .build_bit_cast(
                        value.into_int_value(),
                        self.context.f64_type(),
                        &format!("{path}_handle_slot"),
                    )
                    .map_err(|error| error.to_string())?,
            );
            return Ok(());
        }
        if let HirType::Union(elements) = ty {
            if !jit_argument_tagged_union(elements) {
                return Err(format!("unsupported JIT union argument {ty:?}"));
            }
            let union = value.into_struct_value();
            let tag = self
                .builder
                .build_extract_value(union, 0, &format!("{path}_tag"))
                .map_err(|error| error.to_string())?
                .into_int_value();
            let payload = self
                .builder
                .build_extract_value(union, 1, &format!("{path}_payload"))
                .map_err(|error| error.to_string())?
                .into_int_value();
            let mut runtime_tag = self.context.i8_type().const_zero();
            for (index, member) in elements.iter().enumerate() {
                let semantic = jit_union_member_tag(member).unwrap();
                let selected = self
                    .builder
                    .build_int_compare(
                        inkwell::IntPredicate::EQ,
                        tag,
                        self.context.i8_type().const_int(index as u64, false),
                        &format!("{path}_is_{index}"),
                    )
                    .map_err(|error| error.to_string())?;
                runtime_tag = self
                    .builder
                    .build_select(
                        selected,
                        self.context.i8_type().const_int(semantic, false),
                        runtime_tag,
                        &format!("{path}_runtime_tag"),
                    )
                    .map_err(|error| error.to_string())?
                    .into_int_value();
            }
            output.push(
                self.builder
                    .build_unsigned_int_to_float(
                        runtime_tag,
                        self.context.f64_type(),
                        &format!("{path}_tag_slot"),
                    )
                    .map_err(|error| error.to_string())?
                    .into(),
            );
            output.push(
                self.builder
                    .build_bit_cast(
                        payload,
                        self.context.f64_type(),
                        &format!("{path}_payload_slot"),
                    )
                    .map_err(|error| error.to_string())?,
            );
            return Ok(());
        }
        if let HirType::Object(fields) = ty {
            let object = value.into_pointer_value();
            let mut offset = 0u64;
            for (field, field_type) in fields {
                let field_path = format!("{path}_{field}");
                let pointer = unsafe {
                    self.builder
                        .build_in_bounds_gep(
                            self.context.i8_type(),
                            object,
                            &[self.context.i64_type().const_int(offset, false)],
                            &field_path,
                        )
                        .map_err(|error| error.to_string())?
                };
                let field_value = self
                    .builder
                    .build_load(
                        self.basic_type(field_type)?,
                        pointer,
                        &format!("{field_path}_value"),
                    )
                    .map_err(|error| error.to_string())?;
                self.compile_jit_argument_slots(field_value, field_type, &field_path, output)?;
                offset = checked_storage_add(offset, object_field_storage_bytes(field_type)?)?;
            }
            return Ok(());
        }
        if let HirType::Tuple(elements) = ty {
            let tuple = self.compile_array_data(value.into_pointer_value())?;
            let stride = tuple_element_storage_bytes(elements)?;
            for (index, element_type) in elements.iter().enumerate() {
                let element_path = format!("{path}_{index}");
                let pointer = unsafe {
                    self.builder
                        .build_in_bounds_gep(
                            self.context.i8_type(),
                            tuple,
                            &[self.context.i64_type().const_int(
                                checked_array_offset(stride, index)?,
                                false,
                            )],
                            &element_path,
                        )
                        .map_err(|error| error.to_string())?
                };
                let element = self
                    .builder
                    .build_load(
                        self.basic_type(element_type)?,
                        pointer,
                        &format!("{element_path}_value"),
                    )
                    .map_err(|error| error.to_string())?;
                self.compile_jit_argument_slots(
                    element,
                    element_type,
                    &element_path,
                    output,
                )?;
            }
            return Ok(());
        }
        output.push(if *ty == HirType::Bool {
            self.builder
                .build_unsigned_int_to_float(
                    value.into_int_value(),
                    self.context.f64_type(),
                    "jit_boolean_slot",
                )
                .map_err(|error| error.to_string())?
                .into()
        } else {
            value
        });
        Ok(())
    }

    fn compile_napi_value_callback_from_closure(
        &mut self,
        closure: PointerValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        rest_start: Option<usize>,
    ) -> Result<(PointerValue<'ctx>, PointerValue<'ctx>), String> {
        let (adapter, closure, _) =
            self.compile_value_callback_from_closure(closure, params, ret, false, rest_start, false, true, false)?;
        Ok((adapter, closure))
    }

    fn compile_napi_function_arguments(
        &mut self,
        callbacks: &[BasicValueEnum<'ctx>],
        functions: &[NapiFunctionArgument],
    ) -> Result<PointerValue<'ctx>, String> {
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        if functions.is_empty() {
            return Ok(ptr_type.const_null());
        }
        // Must match `ThawNativeFunctionArgument` in thaw-napi module_host.rs.
        let descriptor_type = self.context.struct_type(
            &[
                self.context.i64_type().into(),
                ptr_type.into(),
                ptr_type.into(),
                ptr_type.into(),
            ],
            false,
        );
        let descriptors = self
            .builder
            .build_alloca(
                descriptor_type.array_type(functions.len() as u32),
                "napi_function_arguments",
            )
            .map_err(|error| error.to_string())?;
        for (slot, (index, params, ret, optional, rest_start)) in functions.iter().enumerate() {
            let callback = callbacks[slot];
            let (adapter, context) = if *optional {
                let callback = callback.into_struct_value();
                let present = self
                    .builder
                    .build_extract_value(callback, 0, "optional_napi_callback_present")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                let closure = self
                    .builder
                    .build_extract_value(callback, 1, "optional_napi_callback")
                    .map_err(|error| error.to_string())?
                    .into_pointer_value();
                let (adapter, context) =
                    self.compile_napi_value_callback_from_closure(
                        closure,
                        params,
                        ret,
                        *rest_start,
                    )?;
                let adapter = self
                    .builder
                    .build_select(present, adapter, ptr_type.const_null(), "napi_callback")
                    .map_err(|error| error.to_string())?
                    .into_pointer_value();
                (adapter, context)
            } else {
                self.compile_napi_value_callback_from_closure(
                    callback.into_pointer_value(),
                    params,
                    ret,
                    *rest_start,
                )?
            };
            let descriptor = self
                .builder
                .build_insert_value(
                    descriptor_type.get_undef(),
                    self.context.i64_type().const_int(*index as u64, false),
                    0,
                    "napi_function_argument_index",
                )
                .map_err(|error| error.to_string())?
                .into_struct_value();
            let descriptor = self
                .builder
                .build_insert_value(descriptor, adapter, 1, "napi_function_argument_callback")
                .map_err(|error| error.to_string())?
                .into_struct_value();
            let descriptor = self
                .builder
                .build_insert_value(descriptor, context, 2, "napi_function_argument_context")
                .map_err(|error| error.to_string())?
                .into_struct_value();
            // The original closure behind the signature adapter: a fresh adapter is
            // allocated per call, so the runtime keys its callback cache on this.
            let identity = self.resolve_closure_alias(context)?;
            let descriptor = self
                .builder
                .build_insert_value(descriptor, identity, 3, "napi_function_argument_identity")
                .map_err(|error| error.to_string())?;
            let target = unsafe {
                self.builder
                    .build_in_bounds_gep(
                        descriptor_type,
                        descriptors,
                        &[self.context.i64_type().const_int(slot as u64, false)],
                        "napi_function_argument",
                    )
                    .map_err(|error| error.to_string())?
            };
            self.builder
                .build_store(target, descriptor)
                .map_err(|error| error.to_string())?;
        }
        Ok(descriptors)
    }

    /// The adapter for one callback signature is generated once: its body reads the closure from its runtime
    /// context parameter, so callbacks that only differ in the closure (every getter/setter/define callback of
    /// every class projection) share one adapter and one pending-guard wrapper.
    #[allow(clippy::too_many_arguments)]
    fn compile_value_callback_from_closure(
        &mut self,
        closure: PointerValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        defer_promise: bool,
        rest_start: Option<usize>,
        graph_mode: bool,
        graph_wire: bool,
        method_mode: bool,
    ) -> Result<
        (
            PointerValue<'ctx>,
            PointerValue<'ctx>,
            Option<PointerValue<'ctx>>,
        ),
        String,
    > {
        let key = format!(
            "{params:?}|{ret:?}|{defer_promise}|{rest_start:?}|{graph_mode}|{graph_wire}|{method_mode}|{:?}|{}|{:?}",
            self.optional_native_args, self.compiling_js_dynamic_arguments, self.callback_non_escaping_json,
        );
        if let Some(&(adapter, finish)) = self.value_callback_cache.get(&key) {
            self.optional_native_args.clear();
            self.callback_non_escaping_json.clear();
            return Ok((adapter, closure, finish));
        }
        let (adapter, closure, finish) = self.compile_value_callback_adapter(
            closure, params, ret, defer_promise, rest_start, graph_mode, graph_wire, method_mode,
        )?;
        self.value_callback_cache.insert(key, (adapter, finish));
        Ok((adapter, closure, finish))
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_value_callback_adapter(
        &mut self,
        closure: PointerValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        defer_promise: bool,
        rest_start: Option<usize>,
        graph_mode: bool,
        graph_wire: bool,
        method_mode: bool,
    ) -> Result<
        (
            PointerValue<'ctx>,
            PointerValue<'ctx>,
            Option<PointerValue<'ctx>>,
        ),
        String,
    > {
        let optional_args = std::mem::take(&mut self.optional_native_args);
        let mut non_escaping_json = std::mem::take(&mut self.callback_non_escaping_json);
        // An async body runs on after the adapter returned, so no argument may be released with the call.
        if matches!(ret, HirType::Promise(_)) {
            non_escaping_json.clear();
        }
        let graph_native_method = graph_mode && !method_mode;
        let callback_name = format!("__thaw_napi_value_callback_{}", self.next_lambda);
        self.next_lambda += 1;
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let adapter_type = ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false);
        // thaw-js passes `undefined` as a text-lane result too.
        let undefined_result = true;
        let adapter = self
            .module
            .add_function(&callback_name, adapter_type, Some(Linkage::Internal));
        let return_block = self.builder.get_insert_block().unwrap();
        let entry = self.context.append_basic_block(adapter, "entry");
        // `adapter`'s own body is a *separate* LLVM function from whatever
        // is currently being compiled -- if that outer compilation is
        // itself inside a user `try` block (real example: a database call
        // wrapped in `try { ... } catch { ... }`, awaited inside an async
        // function that also registers an async callback via this same
        // adapter), `self.catch_stack` still holds the *outer* function's
        // own catch block. `branch_on_pending_exception` (called below,
        // via `drive_promise_to_resolved_value`/`drive_promise_to_
        // completion` for a `Promise`-returning callback) would otherwise
        // branch straight into that unrelated block from inside this
        // adapter -- an illegal cross-function edge ("Referring to a basic
        // block in another function!", an LLVM module-verification
        // failure). `adapter` has no enclosing `try` of its own, so it
        // must see an empty catch stack (propagate/default-return on
        // failure, matching a top-level function with no active catch).
        let adapter_result = isolated_codegen_scope!(self, {
        self.builder.position_at_end(entry);
        // The adapter may run on a thread where the host-operation TLS was
        // never registered (e.g. a thaw-js coroutine). Register it here so
        // `hdl` wire nodes decode to live host leases instead of markers.
        // Only under thaw-js: native-addon (napi) callbacks share this adapter
        // and must not reference the engine's `thaw_js_*` symbols.
        if graph_wire {
            self.js_mark_handles_used();
            self.compile_register_js_callback_host_operations()?;
        }
        let context = adapter.get_nth_param(0).unwrap().into_pointer_value();
        let args_string = adapter.get_nth_param(1).unwrap();
        let args_json = self
            .builder
            .build_call(
                self.module.get_function(if graph_wire { "thaw_json_graph_decode" } else { "thaw_json_parse" }).unwrap(),
                &[args_string.into()],
                "napi_value_callback_args",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        if graph_wire {
            let status = self.builder.build_call(
                self.module.get_function("thaw_json_take_graph_error").unwrap(),
                &[], "native_callback_graph_error",
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("graph decode status returned no value")?.into_int_value();
            let invalid = self.context.append_basic_block(adapter, "native_callback_graph_invalid");
            let valid = self.context.append_basic_block(adapter, "native_callback_graph_valid");
            let failed = self.builder.build_int_compare(
                inkwell::IntPredicate::NE, status, self.context.i8_type().const_zero(), "invalid_callback_graph",
            ).map_err(|error| error.to_string())?;
            self.builder.build_conditional_branch(failed, invalid, valid)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(invalid);
            self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                &[args_json.into()], "destroy_invalid_callback_graph")
                .map_err(|error| error.to_string())?;
            let message = self.intern_string(
                "\u{1}TypeError\u{1}Invalid native callback graph", "invalid_callback_graph_message",
            ).map_err(|error| error.to_string())?;
            let invalid_result = if defer_promise && matches!(ret, HirType::Promise(_)) {
                let promise = self.builder.build_call(
                    self.module.get_function("thaw_promise_new").unwrap(),
                    &[], "invalid_callback_graph_promise",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("callback graph rejection has no Promise")?;
                self.builder.build_call(
                    self.module.get_function("thaw_promise_reject_native_text").unwrap(),
                    &[promise.into(), message.as_pointer_value().into()],
                    "reject_invalid_callback_graph",
                ).map_err(|error| error.to_string())?;
                promise
            } else {
                self.builder.build_call(
                    self.module.get_function("thaw_json_callback_error").unwrap(),
                    &[message.as_pointer_value().into()], "invalid_callback_graph_result",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("callback error framing returned no value")?
            };
            self.builder.build_return(Some(&invalid_result)).map_err(|error| error.to_string())?;
            self.builder.position_at_end(valid);
        }
        let null_key = ptr_type.const_null();
        // Graph callbacks carry the JavaScript caller's holder at index zero.
        // Keeping it in the same graph as the arguments preserves aliases
        // between a JSON.stringify replacer's `this` and the current value.
        let holder_json = if graph_mode && !method_mode {
            Some(self.builder.build_call(
                self.module.get_function("thaw_json_index").unwrap(),
                &[args_json.into(), self.context.f64_type().const_zero().into(), null_key.into()],
                "native_callback_holder",
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("graph callback holder returned no value")?.into_pointer_value())
        } else {
            None
        };
        // A dynamic argument conversion may invoke a live Host getter and
        // branch to a catch target before the callback itself is called.
        // Track only values already acquired at each such branch: SSA values
        // for later arguments do not dominate an earlier failure edge.
        let failed_block = self.context.append_basic_block(adapter, "callback_failed");
        let conversion_failed = self.context.append_basic_block(adapter, "callback_conversion_failed");
        let result_marshalling_failed = self.context.append_basic_block(adapter, "callback_result_marshalling_failed");
        let result_array_slot = self.builder.build_alloca(ptr_type, "callback_result_array_slot")
            .map_err(|error| error.to_string())?;
        self.builder.build_store(result_array_slot, ptr_type.const_null())
            .map_err(|error| error.to_string())?;
        let projected_method_slot = self.builder.build_alloca(self.context.i64_type(), "callback_projected_method_slot")
            .map_err(|error| error.to_string())?;
        self.builder.build_store(projected_method_slot, self.context.i64_type().const_zero())
            .map_err(|error| error.to_string())?;
        let holder_offset = usize::from(graph_mode && !method_mode);
        let mut argument_slots = Vec::with_capacity(params.len() + holder_offset);
        for _ in 0..params.len() + holder_offset {
            let slot = self.builder.build_alloca(ptr_type, "callback_argument_json_slot")
                .map_err(|error| error.to_string())?;
            self.builder.build_store(slot, ptr_type.const_null())
                .map_err(|error| error.to_string())?;
            argument_slots.push(slot);
        }
        let mut handle_slots = Vec::with_capacity(params.len());
        for (index, param) in params.iter().enumerate() {
            let slot = if *param == HirType::JsValue
                || (index == 0 && matches!(param,
                    HirType::NonArrowReceiver(inner) if **inner == HirType::JsValue)) {
                let slot = self.builder.build_alloca(self.context.i64_type(), "callback_argument_handle_slot")
                    .map_err(|error| error.to_string())?;
                self.builder.build_store(slot, self.context.i64_type().const_zero())
                    .map_err(|error| error.to_string())?;
                Some(slot)
            } else { None };
            handle_slots.push(slot);
        }
        // A decoded JS function parameter the callee only ever calls: its origin lease is released at exit (success,
        // failure or throw) instead of at the next arena reset. Never for a Promise-returning callback, whose body
        // may run on after the adapter returned.
        let mut closure_slots = Vec::with_capacity(params.len());
        for (index, param) in params.iter().enumerate() {
            let releasable = matches!(param, HirType::Function(..) | HirType::CallableFunction(..))
                && !matches!(ret, HirType::Promise(_))
                && non_escaping_json.get(index).copied().unwrap_or(false);
            closure_slots.push(if releasable {
                let slot = self.builder.build_alloca(ptr_type, "callback_function_closure_slot")
                    .map_err(|error| error.to_string())?;
                self.builder.build_store(slot, ptr_type.const_null())
                    .map_err(|error| error.to_string())?;
                Some(slot)
            } else {
                None
            });
        }
        let mut callback_args = vec![context.into()];
        let mut argument_json = Vec::with_capacity(params.len() + holder_offset);
        let tagged_method_receiver = method_mode && matches!(params.first(),
            Some(HirType::Object(fields)) if !fields.first().is_some_and(|(name, _)|
                name.starts_with("__thaw_class_identity_\u{1e}")));
        let private_receiver_parameter = matches!(params.first(),
            Some(HirType::NonArrowReceiver(inner)) if matches!(inner.as_ref(), HirType::JsValue)
                || matches!(inner.as_ref(), HirType::Object(fields)
                    if fields.iter().any(|(name, _)| name == "__thaw_object_method_receiver")));
        if let Some(holder) = holder_json {
            argument_json.push(holder);
            self.builder.build_store(argument_slots[0], holder)
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_begin").unwrap(),
            &[], "begin_callback_conversion_scope",
        ).map_err(|error| error.to_string())?;
        for (index, param) in params.iter().enumerate() {
            let graph_index = index + holder_offset;
            let argument = if rest_start == Some(index) {
                self.builder.build_call(
                    self.module.get_function("thaw_json_array_slice").unwrap(),
                    &[
                        args_json.into(),
                        self.context.i64_type().const_int(graph_index as u64, false).into(),
                    ],
                    "napi_value_callback_rest",
                )
            } else {
                self.builder.build_call(
                    self.module.get_function("thaw_json_index").unwrap(),
                    &[
                        args_json.into(),
                        self.context.f64_type().const_float(graph_index as f64).into(),
                        null_key.into(),
                    ],
                    "napi_value_callback_argument",
                )
            }
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
                .into_pointer_value();
            // The JS wrapper replaced every non-graph argument at a
            // `JsValue`/function position with its own handle placeholder
            // (see `thaw_js_register_native_callback`'s mask), so the
            // parsed marker at *this* position is trusted by position, not
            // by content; the std readers only accept a branded marker.
            let argument = if !graph_mode && rest_start != Some(index)
                && (matches!(param, HirType::JsValue | HirType::Function(..) | HirType::CallableFunction(..))
                    || (index == 0 && matches!(param,
                        HirType::NonArrowReceiver(inner) if **inner == HirType::JsValue)))
            {
                self.builder.build_call(
                    self.module.get_function("thaw_json_brand_wrapper").unwrap(),
                    &[argument.into()], "brand_callback_handle_argument",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_json_brand_wrapper returned no value")?.into_pointer_value()
            } else if !graph_mode && rest_start != Some(index) && matches!(param, HirType::Json) {
                self.builder.build_call(
                    self.module.get_function("thaw_json_brand_handle_placeholder").unwrap(),
                    &[argument.into()], "brand_callback_json_handle_argument",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_json_brand_handle_placeholder returned no value")?.into_pointer_value()
            } else { argument };
            argument_json.push(argument);
            self.builder.build_store(argument_slots[graph_index], argument)
                .map_err(|error| error.to_string())?;
            self.push_catch_target(conversion_failed);
            let converted = if private_receiver_parameter && index == 0 {
                if matches!(params.first(), Some(HirType::NonArrowReceiver(inner))
                    if **inner == HirType::JsValue) {
                    let handle = self.compile_json_value_to_native(argument.into(), &HirType::JsValue)?
                        .into_int_value();
                    self.builder.build_store(handle_slots[0].expect("private JsValue receiver has a handle slot"), handle)
                        .map_err(|error| error.to_string())?;
                    self.compile_raw_non_arrow_receiver_payload(self.context.i8_type().const_int(8, false), handle)
                } else {
                    self.tracks_owned_json_roots = true;
                    let word = self.builder.build_ptr_to_int(argument, self.context.i64_type(), "callback_private_receiver_parameter_word")
                        .map_err(|error| error.to_string())?;
                    self.compile_raw_non_arrow_receiver_payload(self.context.i8_type().const_int(7, false), word)
                }
            } else if tagged_method_receiver && index == 0 {
                Ok(ptr_type.const_null().into())
            } else if method_mode && index == 0 {
                let HirType::Object(fields) = param else {
                    return Err("native method receiver requires an object type".into());
                };
                let (pointer, valid) = self.query_native_object_receiver(
                    argument, fields,
                )?;
                let accepted = self.context.append_basic_block(adapter, "native_method_receiver_valid");
                let rejected = self.context.append_basic_block(adapter, "native_method_receiver_invalid");
                self.builder.build_conditional_branch(valid, accepted, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(rejected);
                self.compile_throw_type_error("Incompatible function receiver")?;
                self.builder.position_at_end(accepted);
                Ok(self.builder.build_int_to_ptr(pointer, ptr_type, "native_method_original_receiver")
                    .map_err(|error| error.to_string())?.into())
            } else if graph_mode && matches!(param, HirType::Object(fields)
                if fields.first().is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_\u{1e}"))) {
                self.compile_json_to_native_object_argument(argument, param)
            } else if (graph_native_method || optional_args.get(index).copied().unwrap_or(false))
                && *param == HirType::Str
            {
                // A native method exposed through the graph wire (a live projection's `res.end()`):
                // an omitted/`undefined`/`null` string argument is the absent default, as for a typed call.
                self.compile_json_str_or_empty(argument)
            } else {
                self.compile_json_value_to_native(argument.into(), param)
            };
            self.pop_catch_target();
            let converted = converted?;
            if let Some(slot) = handle_slots[index] {
                if !(private_receiver_parameter && index == 0
                    && matches!(params.first(), Some(HirType::NonArrowReceiver(inner))
                        if **inner == HirType::JsValue)) {
                    self.builder.build_store(slot, converted)
                        .map_err(|error| error.to_string())?;
                }
            }
            if let (Some(slot), true) = (closure_slots[index], converted.is_pointer_value()) {
                self.builder.build_store(slot, converted).map_err(|error| error.to_string())?;
            }
            callback_args.push(converted.into());
        }
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_end").unwrap(),
            &[self.context.i8_type().const_zero().into()], "finish_callback_conversion_scope",
        ).map_err(|error| error.to_string())?;
        // A projected method that is a non-arrow closure over a plain native object
        // hides its receiver from the ordinary entry (slot 0 takes only the visible
        // parameters), so it must be entered through the tagged `this` entry: the
        // receiver is the borrowed host argument, kind 7, which that entry re-validates.
        let code_slot = if (graph_mode && !method_mode) || tagged_method_receiver { unsafe {
            self.builder.build_in_bounds_gep(
                self.context.i8_type(), context,
                &[self.context.i64_type().const_int(CLOSURE_THIS_ENTRY_OFFSET, false)],
                "native_callback_this_entry_slot",
            ).map_err(|error| error.to_string())?
        }} else { context };
        let code = self
            .builder
            .build_load(ptr_type, code_slot, "napi_value_callback_code")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        // Arguments for the plain entry (offset 0) used when the graph route's this-entry slot is null.
        let mut plain_args = None;
        let closure_type = if tagged_method_receiver {
            let word = self.builder.build_ptr_to_int(argument_json[0], self.context.i64_type(), "callback_method_receiver_word")
                .map_err(|error| error.to_string())?;
            let receiver = self.builder.build_insert_value(
                self.receiver_type().get_undef(), self.context.i8_type().const_int(7, false),
                0, "callback_method_receiver_kind",
            ).map_err(|error| error.to_string())?.into_struct_value();
            let receiver = self.builder.build_insert_value(receiver, word, 1, "callback_method_receiver_tagged")
                .map_err(|error| error.to_string())?.into_struct_value();
            callback_args[1] = receiver.into();
            self.this_entry_function_type(&params[1..], ret)?
        } else if graph_mode && !method_mode {
            let holder = holder_json.expect("graph callback has a holder");
            let word = self.builder.build_ptr_to_int(holder, self.context.i64_type(), "callback_holder_word")
                .map_err(|error| error.to_string())?;
            let receiver = self.builder.build_insert_value(
                self.receiver_type().get_undef(), self.context.i8_type().const_int(7, false),
                0, "callback_holder_kind",
            ).map_err(|error| error.to_string())?.into_struct_value();
            let receiver = self.builder.build_insert_value(receiver, word, 1, "callback_holder_receiver")
                .map_err(|error| error.to_string())?.into_struct_value();
            plain_args = Some(callback_args.clone());
            callback_args.insert(1, receiver.into());
            self.this_entry_function_type(params, ret)?
        } else {
            self.function_type(params, ret)?
        };
        let call_result = if let Some(plain_args) = plain_args {
            // Rust-built closures (thaw-std `NativeClosure`) have no this-entry, so the slot is null:
            // call their plain entry at offset 0 with the visible arguments only.
            let this_entry_missing = self
                .builder
                .build_is_null(code, "napi_value_callback_this_entry_missing")
                .map_err(|error| error.to_string())?;
            let entry_block = self.context.append_basic_block(adapter, "napi_value_callback_this_entry");
            let plain_block = self.context.append_basic_block(adapter, "napi_value_callback_plain_entry");
            let invoked_block = self.context.append_basic_block(adapter, "napi_value_callback_invoked");
            self.builder
                .build_conditional_branch(this_entry_missing, plain_block, entry_block)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(entry_block);
            let entry_call = self
                .builder
                .build_indirect_call(closure_type, code, &callback_args, "invoke_napi_value_callback_this_entry")
                .map_err(|error| error.to_string())?;
            let entry_end = self.builder.get_insert_block().ok_or("no insert block")?;
            self.builder.build_unconditional_branch(invoked_block).map_err(|error| error.to_string())?;

            self.builder.position_at_end(plain_block);
            let plain_code = self
                .builder
                .build_load(ptr_type, context, "napi_value_callback_plain_code")
                .map_err(|error| error.to_string())?
                .into_pointer_value();
            let plain_call = self
                .builder
                .build_indirect_call(self.function_type(params, ret)?, plain_code, &plain_args, "invoke_napi_value_callback_plain")
                .map_err(|error| error.to_string())?;
            let plain_end = self.builder.get_insert_block().ok_or("no insert block")?;
            self.builder.build_unconditional_branch(invoked_block).map_err(|error| error.to_string())?;

            self.builder.position_at_end(invoked_block);
            match entry_call.try_as_basic_value().basic() {
                Some(entry_value) => {
                    let plain_value = plain_call
                        .try_as_basic_value()
                        .basic()
                        .ok_or("plain callback entry must return a value")?;
                    let phi = self
                        .builder
                        .build_phi(entry_value.get_type(), "invoke_napi_value_callback")
                        .map_err(|error| error.to_string())?;
                    phi.add_incoming(&[(&entry_value, entry_end), (&plain_value, plain_end)]);
                    Some(phi.as_basic_value())
                }
                None => None,
            }
        } else {
            let call = self
                .builder
                .build_indirect_call(closure_type, code, &callback_args, "invoke_napi_value_callback")
                .map_err(|error| error.to_string())?;
            call.try_as_basic_value().basic()
        };
        let pending_slot = self.pending_exception().as_pointer_value();
        let pending = self
            .builder
            .build_load(self.context.ptr_type(AddressSpace::default()), pending_slot, "callback_exception")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        let failed = self
            .builder
            .build_is_not_null(pending, "callback_failed")
            .map_err(|error| error.to_string())?;
        let success_block = self.context.append_basic_block(adapter, "callback_succeeded");
        self.builder
            .build_conditional_branch(failed, failed_block, success_block)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(conversion_failed);
        self.compile_discard_typed_decode_scope()?;
        // The scope released all acquired children and independent handles.
        // The common failure block still owns the holder and root graph.
        for slot in argument_slots.iter().skip(holder_offset) {
            self.builder.build_store(*slot, ptr_type.const_null())
                .map_err(|error| error.to_string())?;
        }
        for slot in handle_slots.iter().flatten() {
            self.builder.build_store(*slot, self.context.i64_type().const_zero())
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_unconditional_branch(failed_block)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(failed_block);
        let pending = self.builder.build_load(ptr_type, pending_slot, "callback_failed_exception")
            .map_err(|error| error.to_string())?.into_pointer_value();
        let framed = if defer_promise && matches!(ret, HirType::Promise(_)) {
            // A deferred callback has a Promise-pointer ABI even when its
            // synchronous body throws before producing a Promise.
            let rejected = self.builder.build_call(
                self.module.get_function("thaw_promise_new").unwrap(),
                &[], "callback_synchronous_failure_promise",
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("callback rejection has no Promise")?;
            self.reject_promise_with_pending_exception(
                rejected.into_pointer_value(), pending,
                "reject_synchronous_callback_failure",
            )?;
            rejected
        } else {
            self.compile_callback_error_with_tuple(pending, "callback_error_result")?
        };
        self.builder
            .build_store(
                pending_slot,
                self.context.ptr_type(AddressSpace::default()).const_null(),
            )
            .map_err(|error| error.to_string())?;
        for slot in closure_slots.iter().flatten() {
            let closure_value = self.builder.build_load(ptr_type, *slot, "failed_callback_function_closure")
                .map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_json_release_callback_origin").unwrap(),
                &[closure_value.into()], "release_failed_callback_function_origin")
                .map_err(|error| error.to_string())?;
        }
        for slot in handle_slots.iter().flatten() {
            let handle = self.builder.build_load(self.context.i64_type(), *slot, "failed_callback_handle")
                .map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[handle.into()], "release_failed_callback_argument")
                .map_err(|error| error.to_string())?;
        }
        for slot in &argument_slots {
            let value = self.builder.build_load(ptr_type, *slot, "failed_callback_json")
                .map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                &[value.into()], "destroy_failed_callback_argument")
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
            &[args_json.into()], "destroy_failed_callback_args")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_return(Some(&framed))
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(success_block);
        if defer_promise && matches!(ret, HirType::Promise(_)) {
            let promise = call_result
                .ok_or("async value callback must return a Promise")?
                .into_pointer_value();
            // An async callback may suspend (`await <JsValue>`), so its JsValue arguments must outlive this
            // call: they are released when the callback's Promise settles.
            let deferred_handles = params.iter().enumerate()
                .filter(|(_, param)| **param == HirType::JsValue)
                .map(|(index, _)| callback_args[index + 1 + holder_offset])
                .collect::<Vec<_>>();
            self.compile_release_handles_on_settle(promise, &deferred_handles, true)?;
            for (position, value) in argument_json.iter().copied().enumerate() {
                let param = position.checked_sub(holder_offset).and_then(|index| params.get(index));
                let non_escaping = position.checked_sub(holder_offset)
                    .is_some_and(|index| non_escaping_json.get(index).copied().unwrap_or(false));
                self.compile_release_callback_json_argument(value, param, non_escaping, "deferred_callback_argument")?;
            }
            self.builder.build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[args_json.into()],
                "destroy_deferred_callback_args",
            ).map_err(|error| error.to_string())?;
            self.builder
                .build_return(Some(&promise))
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(return_block);
            let HirType::Promise(resolved) = ret else {
                unreachable!()
            };
            // This early return skips the result-marshalling code below, the
            // only user of `result_marshalling_failed`: terminate the unused
            // block so the module verifies, then resume at `return_block`.
            let resume = self.builder.get_insert_block().ok_or("no insert block")?;
            self.builder.position_at_end(result_marshalling_failed);
            self.builder.build_unreachable().map_err(|error| error.to_string())?;
            self.builder.position_at_end(resume);
            let guarded = self.compile_host_callback_pending_guard(adapter, true)?;
            let finish = self.compile_native_promise_callback_finisher(resolved, graph_wire)?;
            return Ok((
                guarded,
                closure,
                Some(finish),
            ));
        }
        // A `void`-returning closure (real example: zod's own
        // `superRefine((val, ctx) => { ctx.addIssue(...); })` -- the
        // predicate mutates `ctx` and returns nothing at all) has no
        // return value to marshal; encoded as a bare JSON `null` result
        // instead of running it through the ordinary array-wrap-then-
        // index dance below, which requires a real value to push.
        // `undefined` is a real callback result; only `void` means there is
        // no value for the JavaScript wrapper to reconstruct.
        let mut result_array = None;
        let mut projected_method_handle = None;
        // Result conversion can throw after the argument graph, the result
        // array, or a projected callback registration has been acquired.
        // Its own target releases those additions before the common argument
        // failure cleanup; the outer callback's catch stack is not used.
        self.push_catch_target(result_marshalling_failed);
        let result_json = if matches!(ret, HirType::Undefined) {
            self.compile_napi_undefined_json()?
        } else if matches!(ret, HirType::Void) {
            // Graph wire or thaw-js: `undefined` (the same sentinel the `Undefined` arm uses), not `null`.
            if undefined_result {
                self.compile_napi_undefined_json()?
            } else {
                self.compile_json_null()?
            }
        } else {
            let result = call_result
                .ok_or("N-API value callback must return a value")?;
            // An `async` callback's declared return type is always
            // `Promise<T>` here (see `discover_frame_async_functions`'s
            // "every async function must expose the same Promise-handle
            // ABI" invariant), so `result` is a genuine, resolvable
            // `ThawPromise` pointer -- never a raw unwrapped value in
            // disguise. Drive it to its resolved value (propagating a
            // rejection as a pending thaw exception, same as an ordinary
            // `await`) before marshaling `T`, not `Promise<T>`, to JSON.
            let (result, ret) = match ret {
                HirType::Promise(resolved) if **resolved == HirType::Void => {
                    self.drive_promise_to_completion(result.into_pointer_value())?;
                    (result, resolved.as_ref())
                }
                HirType::Promise(resolved) => {
                    let resolved_value = self.drive_promise_to_resolved_value(
                        result.into_pointer_value(),
                        resolved,
                    )?;
                    (resolved_value, resolved.as_ref())
                }
                other => (result, other),
            };
            if matches!(ret, HirType::Undefined | HirType::Void) {
                if undefined_result {
                    self.compile_napi_undefined_json()?
                } else {
                    self.compile_json_null()?
                }
            } else {
                let result_json = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_array_new").unwrap(),
                        &[],
                        "napi_value_callback_result_array",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .unwrap();
                result_array = Some(result_json);
                self.builder.build_store(result_array_slot, result_json)
                    .map_err(|error| error.to_string())?;
                // `preserve_undefined: true` -- this is a standalone
                // return value being wrapped, not an object field that
                // can legitimately omit itself (see `wrap_native_value_
                // as_json`, thaw-hir, for the identical reasoning): a
                // callback whose own inferred return type is `Optional
                // (Json)`/`Nullish(Json)` (real trigger: `qs`'s own
                // `filter: (prefix, value) => (cond ? undefined :
                // value)`, a ternary unifying an `Undefined` branch with
                // a `Json` one) must still tell a real `undefined` apart
                // from a real `null` in the JSON this produces -- the
                // `false` this used to pass silently collapsed the
                // "absent" case to a plain JSON `null` every time,
                // indistinguishable from an explicit `null` return.
                if *ret == HirType::JsValue {
                    let result = if graph_wire {
                        self.compile_branded_dynamic_value_placeholder(result)?
                    } else {
                        self.compile_dynamic_value_placeholder_unchecked(result)?
                    };
                    self.compile_json_array_push_owned(result_json, result)?;
                } else if graph_wire && matches!(ret, HirType::Object(_) | HirType::Recursive(_)) {
                    // A native object already projected to Json (a method returning its own
                    // receiver) goes back as that same container, not as a fresh unbranded copy.
                    let known = self.builder.build_call(
                        self.module.get_function("thaw_json_native_identity_get").unwrap(),
                        &[result.into_pointer_value().into()], "native_result_identity",
                    ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                        .ok_or("native identity lookup returned no result")?.into_pointer_value();
                    let found = self.builder.build_is_not_null(known, "native_result_known")
                        .map_err(|error| error.to_string())?;
                    let function = self.builder.get_insert_block().unwrap().get_parent().unwrap();
                    let hit = self.context.append_basic_block(function, "native_result_hit");
                    let miss = self.context.append_basic_block(function, "native_result_miss");
                    let done = self.context.append_basic_block(function, "native_result_done");
                    self.builder.build_conditional_branch(found, hit, miss)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(hit);
                    self.compile_json_array_push_owned(result_json, known.into())?;
                    self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
                    self.builder.position_at_end(miss);
                    self.compile_json_array_push_native_with_undefined(result_json, result, ret, true)?;
                    self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
                    self.builder.position_at_end(done);
                } else if graph_wire && matches!(ret,
                    HirType::Function(params, _) | HirType::CallableFunction(params, _, _, _)
                        if matches!(params.first(), Some(HirType::NonArrowReceiver(inner))
                            if matches!(inner.as_ref(), HirType::JsValue)
                                || matches!(inner.as_ref(), HirType::Object(fields)
                                    if fields.last().is_some_and(|(name, ty)|
                                        name == "__thaw_object_method_receiver" && *ty == HirType::Bool)))) {
                    // A function returned by a projected native field is a
                    // method. Preserve its actual call-time `this` through
                    // the graph callback ABI; ordinary snapshot encoders
                    // continue to use their original callback convention.
                    let (params, resolved, has_rest) = match ret {
                        HirType::Function(params, resolved) =>
                            (params.clone(), resolved.as_ref(), false),
                        HirType::CallableFunction(params, _, rest, resolved) => {
                            let mut visible = params.clone();
                            if let Some(rest) = rest {
                                visible.push(HirType::Array(rest.clone()));
                            }
                            (visible, resolved.as_ref(), rest.is_some())
                        }
                        _ => unreachable!(),
                    };
                    let method = self.compile_register_native_callback_from_closure_with_mode(
                        result.into_pointer_value(), &params, resolved, has_rest, true, true,
                    )?;
                    let method_handle = method.into_int_value();
                    projected_method_handle = Some(method_handle);
                    self.builder.build_store(projected_method_slot, method_handle)
                        .map_err(|error| error.to_string())?;
                    let method = self.compile_dynamic_value_placeholder_unchecked(method_handle.into())?;
                    self.compile_json_array_push_owned(result_json, method)?;
                } else {
                    let outer_compiling_js_dynamic_arguments =
                        self.compiling_js_dynamic_arguments;
                    if !graph_wire {
                        self.compiling_js_dynamic_arguments = true;
                    }
                    let pushed = self.compile_json_array_push_native_with_undefined(
                        result_json,
                        result,
                        ret,
                        true,
                    );
                    self.compiling_js_dynamic_arguments =
                        outer_compiling_js_dynamic_arguments;
                    pushed?;
                }
                self.builder
                    .build_call(
                        self.module.get_function("thaw_json_index").unwrap(),
                        &[
                            result_json.into(),
                            self.context.f64_type().const_zero().into(),
                            null_key.into(),
                        ],
                        "napi_value_callback_result",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .unwrap()
            }
        };
        self.pop_catch_target();
        let marshalled = self.builder.get_insert_block().unwrap();
        self.builder.position_at_end(result_marshalling_failed);
        // Only a graph callback returning a function can have projected a method handle; emitting
        // the thaw-js release anywhere else would make every callback depend on the thaw-js archive.
        if graph_wire && matches!(ret, HirType::Function(..) | HirType::CallableFunction(..)) {
            let projected = self.builder.build_load(self.context.i64_type(), projected_method_slot,
                "failed_projected_method_handle").map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[projected.into()], "release_failed_projected_method")
                .map_err(|error| error.to_string())?;
        }
        let array = self.builder.build_load(ptr_type, result_array_slot,
            "failed_callback_result_array").map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
            &[array.into()], "destroy_failed_callback_result_array")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(failed_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(marshalled);
        // Cleans up every decoded argument (the `Json` values from
        // `thaw_json_index`/`thaw_json_array_slice`, and any retained
        // `JsValue` parameter handle) only *after* `result_json` has
        // been fully built above -- not right after `call` returns.
        // `compile_json_array_push_native`/`thaw_json_array_push_json`
        // (used to build `result_json` from the closure's own return
        // value) clone defensively, but only if the source they clone
        // from is still alive: a callback that returns one of its own
        // parameters unchanged (a real, common pattern -- e.g. `qs`'s
        // own `filter: (prefix, value) => value`) makes the return
        // value alias one of these same `argument_json` pointers.
        // Destroying them first (the original ordering here) freed
        // that memory before the clone ever read it -- a real,
        // reproducible segfault, not just a leak. Moving cleanup to
        // here instead means nothing downstream ever needs the
        // original argument pointers again, so this is always safe
        // regardless of aliasing (including a *nested* alias, e.g.
        // `(x) => ({ wrapped: x })` -- `serde_json::Value::clone` is a
        // real recursive clone, so the nested copy is independent too).
        {
            for (position, value) in argument_json.into_iter().enumerate() {
                let param = position.checked_sub(holder_offset).and_then(|index| params.get(index));
                let non_escaping = position.checked_sub(holder_offset)
                    .is_some_and(|index| non_escaping_json.get(index).copied().unwrap_or(false));
                self.compile_release_callback_json_argument(value, param, non_escaping, "native_callback_json")?;
            }
            self.builder
                .build_call(
                    self.module.get_function("thaw_json_destroy").unwrap(),
                    &[args_json.into()],
                    "destroy_native_callback_json",
                )
                .map_err(|error| error.to_string())?;
        }
        let result = self
            .builder
            .build_call(
                self.module.get_function(if graph_wire { "thaw_json_graph_encode" } else { "thaw_json_stringify" }).unwrap(),
                &[result_json.into()],
                "napi_value_callback_result_string",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        // Release the JsValue parameter handles only after the graph encoder has retained whatever the result
        // refers to (a callback returning its own parameter); releasing first left the result with a dead lease.
        for (index, param) in params.iter().enumerate() {
            if *param == HirType::JsValue {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_release_handle").unwrap(),
                        &[callback_args[index + 1 + holder_offset]],
                        "release_native_callback_argument",
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        for slot in closure_slots.iter().flatten() {
            let closure_value = self.builder.build_load(ptr_type, *slot, "callback_function_closure")
                .map_err(|error| error.to_string())?;
            self.builder.build_call(self.module.get_function("thaw_json_release_callback_origin").unwrap(),
                &[closure_value.into()], "release_callback_function_origin")
                .map_err(|error| error.to_string())?;
        }
        // A private `JsValue` receiver (`this` of an object-literal method callback) holds its own lease too
        // (decoded by `thaw_json_handle_id`, recorded in its handle slot); the failure path releases it.
        if let (Some(HirType::NonArrowReceiver(inner)), Some(Some(slot))) = (params.first(), handle_slots.first()) {
            // (graph wire only: the text lane's marker is a borrowed handle)
            if **inner == HirType::JsValue && graph_wire {
                let receiver = self.builder.build_load(self.context.i64_type(), *slot, "callback_receiver_handle")
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_release_handle").unwrap(),
                        &[receiver.into()],
                        "release_native_callback_receiver",
                    )
                    .map_err(|error| error.to_string())?;
                // the payload's own lease (kept until the next arena reset otherwise) is dropped too when the
                // body provably holds no closure over the receiver
                if non_escaping_json.first().copied().unwrap_or(false) {
                    if let BasicMetadataValueEnum::PointerValue(payload) = callback_args[1] {
                        self.builder
                            .build_call(
                                self.module.get_function("thaw_non_arrow_receiver_release").unwrap(),
                                &[payload.into()],
                                "release_native_callback_receiver_payload",
                            )
                            .map_err(|error| error.to_string())?;
                    }
                }
            }
        }
        // A `JsValue` result is an owned handle (returns retain borrowed reads); only the graph encoder takes its own
        // lease (the text lane's marker carries the reference itself).
        if *ret == HirType::JsValue {
            if let Some(result_handle) = call_result.filter(|value| value.is_int_value()) {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_release_handle").unwrap(),
                        &[result_handle.into()],
                        "release_native_callback_result",
                    )
                    .map_err(|error| error.to_string())?;
            }
        }
        if let Some(method) = projected_method_handle {
            // The graph encoder retained its own output lease before this
            // registration reference is dropped. The JS method wrapper
            // remains alive through the decoded object's property value.
            self.builder.build_call(self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[method.into()], "release_projected_method_registration")
                .map_err(|error| error.to_string())?;
        }
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[result_json.into()],
                "destroy_native_callback_result_json",
            )
            .map_err(|error| error.to_string())?;
        if let Some(array) = result_array {
            self.builder.build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[array.into()],
                "destroy_native_callback_result_array",
            ).map_err(|error| error.to_string())?;
        }
        let result = self.compile_check_json_stringify_callback_result(result)?;
        self.builder
            .build_return(Some(&result))
            .map_err(|error| error.to_string())?;
        let guarded = self.compile_host_callback_pending_guard(adapter, false)?;
        Ok((guarded, closure, None))
        });
        self.builder.position_at_end(return_block);
        adapter_result
    }

    /// Retires a decoded callback argument box once the callback returned. A `Json`/`Dictionary`
    /// parameter reaches the callback as this very box (no copy), so the callback may have stored
    /// the pointer in a native array, object field or closure: those boxes move to the arena
    /// reachability graph (freed once unreferenced and the invocation arena resets) instead of
    /// being destroyed under the stored reference. Every other box is a pure decoding temporary.
    /// Releases `handles` (thaw-js handle ids, i64) when the native `promise` settles: the handles are stored in an
    /// arena cell that a subscription keeps rooted, and the continuation releases each one.
    pub(in crate::hir_codegen) fn compile_release_handles_on_settle(
        &mut self,
        promise: PointerValue<'ctx>,
        handles: &[BasicMetadataValueEnum<'ctx>],
        mark_handled: bool,
    ) -> Result<(), String> {
        if handles.is_empty() {
            return Ok(());
        }
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let i64_type = self.context.i64_type();
        let array_type = i64_type.array_type(handles.len() as u32);
        let cell = self.allocate_arena_cell(array_type.into(), "deferred_callback_handles")?;
        for (index, handle) in handles.iter().enumerate() {
            let slot = unsafe {
                self.builder.build_in_bounds_gep(
                    array_type,
                    cell,
                    &[i64_type.const_zero(), i64_type.const_int(index as u64, false)],
                    "deferred_callback_handle_slot",
                )
            }
            .map_err(|error| error.to_string())?;
            self.builder.build_store(slot, handle.into_int_value()).map_err(|error| error.to_string())?;
        }
        let n = self.next_lambda;
        self.next_lambda += 1;
        let release = self.module.add_function(
            &format!("__thaw_release_callback_handles_{n}"),
            self.context.void_type().fn_type(&[ptr_type.into(), ptr_type.into()], false),
            Some(Linkage::Internal),
        );
        let return_block = self.builder.get_insert_block().unwrap();
        let body = isolated_codegen_scope!(self, {
            let entry = self.context.append_basic_block(release, "entry");
            self.builder.position_at_end(entry);
            let frame = release.get_nth_param(0).unwrap().into_pointer_value();
            for index in 0..handles.len() {
                let slot = unsafe {
                    self.builder.build_in_bounds_gep(
                        array_type,
                        frame,
                        &[i64_type.const_zero(), i64_type.const_int(index as u64, false)],
                        "release_callback_handle_slot",
                    )
                }
                .map_err(|error| error.to_string())?;
                let handle = self
                    .builder
                    .build_load(i64_type, slot, "release_callback_handle")
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_release_handle").unwrap(),
                        &[handle.into()],
                        "release_settled_callback_argument",
                    )
                    .map_err(|error| error.to_string())?;
            }
            self.builder.build_return(None).map_err(|error| error.to_string())?;
            Ok(())
        });
        self.builder.position_at_end(return_block);
        body?;
        self.builder
            .build_call(
                self.module.get_function(if mark_handled { "thaw_promise_subscribe" } else { "thaw_promise_on_settle" }).unwrap(),
                &[promise.into(), release.as_global_value().as_pointer_value().into(), cell.into()],
                "release_callback_handles_on_settle",
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn compile_release_callback_json_argument(
        &mut self,
        value: PointerValue<'ctx>,
        param: Option<&HirType>,
        non_escaping: bool,
        label: &str,
    ) -> Result<(), String> {
        // a `Json` box the closure body may keep (a local, field, global, capture, ...) lives until the arena
        // resets; one it provably only reads is destroyed here
        // An absent-capable `any` (`v?: any`, a `T | undefined` slot setter) holds the box itself too.
        let held = match param {
            Some(HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload)) => Some(payload.as_ref()),
            other => other,
        };
        let escapes = !non_escaping && matches!(held, Some(HirType::Json | HirType::Dictionary(_)));
        let function = if escapes { "thaw_json_track_arena_owned_root" } else { "thaw_json_destroy" };
        self.builder
            .build_call(self.module.get_function(function).unwrap(), &[value.into()], label)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// A host may invoke this adapter while an outer generated frame has an
    /// unrelated pending exception. Isolate the callback's slot for its whole
    /// body, including compiler-generated early returns from Promise driving.
    fn compile_host_callback_pending_guard(
        &mut self,
        body: FunctionValue<'ctx>,
        returns_promise: bool,
    ) -> Result<PointerValue<'ctx>, String> {
        let parent = self.builder.get_insert_block().ok_or("callback guard has no parent")?;
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let name = format!("__thaw_callback_pending_guard_{}", self.next_lambda);
        self.next_lambda += 1;
        let wrapper = self.module.add_function(
            &name,
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false),
            Some(Linkage::Internal),
        );
        let entry = self.context.append_basic_block(wrapper, "entry");
        let failed = self.context.append_basic_block(wrapper, "callback_raised");
        let succeeded = self.context.append_basic_block(wrapper, "callback_returned");
        self.builder.position_at_end(entry);
        // The exception string, native Error object, and typed thrown-value
        // fields are one logical state. Snapshot them together before invoking
        // foreign code so a callback cannot consume an outer exception or
        // replace its typed payload.
        let exception_slots = [
            (self.pending_exception(), BasicTypeEnum::from(ptr_type)),
            (self.pending_exception_native_text(), BasicTypeEnum::from(ptr_type)),
            (self.pending_exception_object(), BasicTypeEnum::from(ptr_type)),
            (self.pending_exception_aggregate_errors(), BasicTypeEnum::from(ptr_type)),
            (self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL), BasicTypeEnum::from(self.context.i64_type())),
            (self.pending_exception_value(PENDING_EXCEPTION_F64_SYMBOL), BasicTypeEnum::from(self.context.f64_type())),
            (self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL), BasicTypeEnum::from(self.context.i64_type())),
            (self.pending_exception_value(PENDING_EXCEPTION_BOOL_SYMBOL), BasicTypeEnum::from(self.context.bool_type())),
        ];
        let mut previous = Vec::with_capacity(exception_slots.len());
        for (slot, ty) in exception_slots {
            let value = self.builder.build_load(ty, slot.as_pointer_value(), "outer_exception_field")
                .map_err(|error| error.to_string())?;
            previous.push((slot, value));
            self.builder.build_store(slot.as_pointer_value(), ty.const_zero())
                .map_err(|error| error.to_string())?;
        }
        let pending_slot = self.pending_exception().as_pointer_value();
        let result = self.builder.build_call(body,
            &[wrapper.get_nth_param(0).unwrap().into(), wrapper.get_nth_param(1).unwrap().into()],
            "run_isolated_host_callback")
            .map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("host callback returned no value")?.into_pointer_value();
        let raised = self.builder.build_load(ptr_type, pending_slot, "own_callback_exception")
            .map_err(|error| error.to_string())?.into_pointer_value();
        let has_error = self.builder.build_is_not_null(raised, "callback_has_own_exception")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(has_error, failed, succeeded)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        // The body's implicit exception return is a null pointer. Do not
        // destroy a speculative non-null graph result or Promise here: its
        // ownership and subscribers belong to the body/host ABI.
        let fallback = if returns_promise {
            let rejected = self.builder.build_call(self.module.get_function("thaw_promise_new").unwrap(),
                &[], "rejected_callback_promise")
                .map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("thaw_promise_new returned no value")?.into_pointer_value();
            self.reject_promise_with_pending_exception(
                rejected, raised, "reject_callback_exception",
            )?;
            rejected
        } else {
            self.compile_callback_error_with_tuple(raised, "frame_isolated_callback_exception")?
                .into_pointer_value()
        };
        for (slot, value) in &previous {
            self.builder.build_store(slot.as_pointer_value(), *value)
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_return(Some(&fallback)).map_err(|error| error.to_string())?;
        self.builder.position_at_end(succeeded);
        for (slot, value) in &previous {
            self.builder.build_store(slot.as_pointer_value(), *value)
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_return(Some(&result)).map_err(|error| error.to_string())?;
        self.builder.position_at_end(parent);
        Ok(wrapper.as_global_value().as_pointer_value())
    }

    fn compile_native_promise_callback_finisher(
        &mut self,
        resolved: &HirType,
        graph_wire: bool,
    ) -> Result<PointerValue<'ctx>, String> {
        let name = format!("__thaw_native_promise_finish_{}", self.next_lambda);
        self.next_lambda += 1;
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let function = self.module.add_function(
            &name,
            ptr_type.fn_type(&[ptr_type.into(), ptr_type.into()], false),
            Some(Linkage::Internal),
        );
        let return_block = self.builder.get_insert_block().unwrap();
        let finisher_result = isolated_codegen_scope!(self, {
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let promise = function.get_nth_param(0).unwrap().into_pointer_value();
        let state = self
            .builder
            .build_call(
                self.module.get_function("thaw_promise_state").unwrap(),
                &[promise.into()],
                "native_promise_state",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_promise_state returned no value")?
            .into_int_value();
        let pending = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                state,
                self.context.i8_type().const_zero(),
                "native_promise_pending",
            )
            .map_err(|error| error.to_string())?;
        let pending_block = self.context.append_basic_block(function, "pending");
        let settled_block = self.context.append_basic_block(function, "settled");
        self.builder
            .build_conditional_branch(pending, pending_block, settled_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(pending_block);
        self.builder
            .build_return(Some(&ptr_type.const_null()))
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(settled_block);
        let rejected = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                state,
                self.context.i8_type().const_int(2, false),
                "native_promise_rejected",
            )
            .map_err(|error| error.to_string())?;
        let rejected_block = self.context.append_basic_block(function, "rejected");
        let fulfilled_block = self.context.append_basic_block(function, "fulfilled");
        self.builder
            .build_conditional_branch(rejected, rejected_block, fulfilled_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(rejected_block);
        let error = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_runtime_await_blocking")
                    .unwrap(),
                &[promise.into()],
                "native_promise_error",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("rejected native Promise has no error")?;
        let get = |this: &Self, name: &str| -> Result<BasicValueEnum<'ctx>, String> {
            Ok(this.builder.build_call(
                this.module.get_function(name).ok_or("missing Promise exception getter")?,
                &[promise.into()], name,
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("Promise exception getter returned no value")?)
        };
        let tag = get(self, "thaw_promise_exception_tag")?;
        let number = get(self, "thaw_promise_exception_f64")?;
        let bigint = get(self, "thaw_promise_exception_i64")?;
        let boolean = get(self, "thaw_promise_exception_bool")?.into_int_value();
        let boolean = self.builder.build_int_z_extend(boolean, self.context.i8_type(),
            "native_promise_error_bool_byte").map_err(|error| error.to_string())?;
        let object = get(self, "thaw_promise_exception_object")?;
        let native = get(self, "thaw_promise_exception_native")?;
        let native_text = get(self, "thaw_promise_exception_native_text_copy")?;
        let aggregate = get(self, "thaw_promise_exception_aggregate_errors")?;
        // A non-null copy is available only when the Promise producer
        // authenticated its rejection text. Keep that trusted payload as an
        // exact pending/native-text alias in the captured tuple. Otherwise
        // preserve the Promise's opaque result pointer unchanged.
        let has_native_text = self.builder.build_is_not_null(native_text.into_pointer_value(),
            "native_promise_has_trusted_text").map_err(|error| error.to_string())?;
        let pending = self.builder.build_select(has_native_text, native_text, error,
            "native_promise_pending_exception").map_err(|error| error.to_string())?;
        let error = self.builder.build_call(
            self.module.get_function("thaw_json_callback_error_tuple").unwrap(),
            &[pending.into(), tag.into(), number.into(), bigint.into(), boolean.into(), object.into(), native.into(), native_text.into(), aggregate.into()],
            "native_promise_error_packet",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("native Promise exception packet returned no value")?;
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[promise.into()],
                "destroy_rejected_native_promise",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_return(Some(&error))
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(fulfilled_block);
        let mut result_array = None;
        let result_json = if *resolved == HirType::Void {
            self.drive_promise_to_completion(promise)?;
            self.compile_napi_undefined_json()?
        } else {
            let value = self.drive_promise_to_resolved_value(promise, resolved)?;
            let array = self
                .builder
                .build_call(
                    self.module.get_function("thaw_json_array_new").unwrap(),
                    &[],
                    "native_promise_result_array",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap();
            result_array = Some(array);
            // See the identical `preserve_undefined: true` reasoning at
            // this same function's synchronous counterpart above -- a
            // resolved `Promise<Optional<Json>>`/`Promise<Nullish<Json>>`
            // value needs the same real-`undefined`-vs-`null` distinction.
            let outer_compiling_js_dynamic_arguments =
                self.compiling_js_dynamic_arguments;
            if !graph_wire {
                self.compiling_js_dynamic_arguments = true;
            }
            let pushed =
                self.compile_json_array_push_native_with_undefined(array, value, resolved, true);
            self.compiling_js_dynamic_arguments =
                outer_compiling_js_dynamic_arguments;
            pushed?;
            if *resolved == HirType::JsValue && value.is_int_value() {
                // The async return handed this reference over (`compile_owned_async_return_value`); the wire marker
                // is no lease, so the host drops it once JS decoded the result.
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_release_after_decode").unwrap(),
                        &[value.into()],
                        "release_async_result_after_decode",
                    )
                    .map_err(|error| error.to_string())?;
            }
            self.builder
                .build_call(
                    self.module.get_function("thaw_json_index").unwrap(),
                    &[
                        array.into(),
                        self.context.f64_type().const_zero().into(),
                        ptr_type.const_null().into(),
                    ],
                    "native_promise_result",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
        };
        let result = self
            .builder
            .build_call(
                self.module.get_function(if graph_wire {
                    "thaw_json_graph_encode"
                } else {
                    "thaw_json_stringify"
                }).unwrap(),
                &[result_json.into()],
                "native_promise_result_string",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap();
        self.builder.build_call(
            self.module.get_function("thaw_json_destroy").unwrap(),
            &[result_json.into()],
            "destroy_native_promise_result_json",
        ).map_err(|error| error.to_string())?;
        if let Some(array) = result_array {
            self.builder.build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[array.into()],
                "destroy_native_promise_result_array",
            ).map_err(|error| error.to_string())?;
        }
        let result = self.compile_check_json_stringify_callback_result(result)?;
        self.builder
            .build_return(Some(&result))
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(return_block);
        self.compile_host_callback_pending_guard(function, false)
        });
        self.builder.position_at_end(return_block);
        finisher_result
    }

    /// Settles a thaw-js pending `Promise<resolved>` from its JSON text (or an error text).
    /// `body(promise, json_text)` decodes and resolves; `settler(promise, json_text, err_text)`
    /// is the address handed to the host, and releases the watcher's retain on exit.
    /// `from_handle`: the text is a handle id (`thaw_tjs_watch_thenable`), read into `resolved`.
    fn compile_thaw_js_pending_settler(
        &mut self,
        resolved: &HirType,
        from_handle: bool,
    ) -> Result<PointerValue<'ctx>, String> {
        let n = self.next_lambda;
        self.next_lambda += 1;
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let void = self.context.void_type();
        let body = self.module.add_function(
            &format!("__thaw_tjs_settle_body_{n}"),
            void.fn_type(&[ptr_type.into(), ptr_type.into()], false),
            Some(Linkage::Internal),
        );
        let settler = self.module.add_function(
            &format!("__thaw_tjs_settle_{n}"),
            void.fn_type(&[ptr_type.into(), ptr_type.into(), ptr_type.into()], false),
            Some(Linkage::Internal),
        );
        let return_block = self.builder.get_insert_block().unwrap();

        let body_result = isolated_codegen_scope!(self, {
            let entry = self.context.append_basic_block(body, "entry");
            self.builder.position_at_end(entry);
            let promise = body.get_nth_param(0).unwrap().into_pointer_value();
            let text = body.get_nth_param(1).unwrap().into_pointer_value();
            let json = self
                .builder
                .build_call(
                    self.module.get_function("thaw_json_parse").unwrap(),
                    &[text.into()],
                    "tjs_settle_json",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_json_parse returned no value")?;
            // Framed Errors inside an `any` result become Errors, as on a direct call's result.
            let any = matches!(resolved, HirType::Json)
                || matches!(resolved, HirType::Array(element) if **element == HirType::Json);
            let json = if any && !from_handle {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_json_adopt_handle_marker").unwrap(),
                        &[json.into()],
                        "tjs_settle_adopted",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_json_adopt_handle_marker returned no value")?
            } else {
                json
            };
            let payload = if *resolved == HirType::Void {
                self.compile_destroy_typed_input_if_detached(json, &HirType::Void, None)?;
                ptr_type.const_null()
            } else {
                let value = if *resolved == HirType::JsValue {
                    // `await <JsValue>`: the host settles with the new handle id as a number
                    let id = self.compile_json_value_to_native(json, &HirType::F64)?.into_float_value();
                    self.builder
                        .build_float_to_signed_int(id, self.context.i64_type(), "tjs_settle_handle")
                        .map_err(|error| error.to_string())?
                        .into()
                } else if from_handle {
                    let id = self.compile_json_value_to_native(json, &HirType::F64)?.into_float_value();
                    let id = self.builder
                        .build_float_to_signed_int(id, self.context.i64_type(), "tjs_settle_handle")
                        .map_err(|error| error.to_string())?;
                    let value = self.builder
                        .build_call(
                            self.module.get_function("thaw_json_from_borrowed_handle").unwrap(),
                            &[id.into()],
                            "tjs_settle_value",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("thaw_json_from_borrowed_handle returned no value")?;
                    // the Json holds its own reference
                    self.builder
                        .build_call(
                            self.module.get_function("thaw_tjs_release_handle").unwrap(),
                            &[id.into()],
                            "tjs_settle_release_handle",
                        )
                        .map_err(|error| error.to_string())?;
                    value
                } else {
                    self.compile_typed_dynamic_result(json, resolved)?
                };
                let slot = self.allocate_arena_cell(self.basic_type(resolved)?, "tjs_settle_result")?;
                self.builder
                    .build_store(slot, value)
                    .map_err(|error| error.to_string())?;
                slot
            };
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_resolve").unwrap(),
                    &[promise.into(), payload.into()],
                    "tjs_settle_resolve",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_return(None)
                .map_err(|error| error.to_string())?;
            Ok(())
        });
        self.builder.position_at_end(return_block);
        body_result?;

        let settle_result = isolated_codegen_scope!(self, {
            let entry = self.context.append_basic_block(settler, "entry");
            let has_err = self.context.append_basic_block(settler, "has_err");
            let no_err = self.context.append_basic_block(settler, "no_err");
            let has_json = self.context.append_basic_block(settler, "has_json");
            let no_json = self.context.append_basic_block(settler, "no_json");
            let body_failed = self.context.append_basic_block(settler, "body_failed");
            let body_ok = self.context.append_basic_block(settler, "body_ok");
            let finish = self.context.append_basic_block(settler, "finish");
            self.builder.position_at_end(entry);
            let promise = settler.get_nth_param(0).unwrap().into_pointer_value();
            let json_text = settler.get_nth_param(1).unwrap().into_pointer_value();
            let err_text = settler.get_nth_param(2).unwrap().into_pointer_value();
            let pending_global = self.pending_exception().as_pointer_value();
            self.builder
                .build_store(pending_global, ptr_type.const_null())
                .map_err(|error| error.to_string())?;
            let is_err = self
                .builder
                .build_is_not_null(err_text, "tjs_settle_is_err")
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(is_err, has_err, no_err)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(has_err);
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_reject_text_copy").unwrap(),
                    &[promise.into(), err_text.into()],
                    "tjs_settle_reject_err",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(finish)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(no_err);
            let is_json = self
                .builder
                .build_is_not_null(json_text, "tjs_settle_is_json")
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(is_json, has_json, no_json)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(no_json);
            let message = self
                .intern_string(
                    "\u{1}Error\u{1}thaw-js: promise settled without a value",
                    "tjs_settle_no_value",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_reject_text_copy").unwrap(),
                    &[promise.into(), message.as_pointer_value().into()],
                    "tjs_settle_reject_no_value",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(finish)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(has_json);
            self.builder
                .build_call(body, &[promise.into(), json_text.into()], "tjs_settle_body")
                .map_err(|error| error.to_string())?;
            let pending = self
                .builder
                .build_load(ptr_type, pending_global, "tjs_settle_pending")
                .map_err(|error| error.to_string())?
                .into_pointer_value();
            let failed = self
                .builder
                .build_is_not_null(pending, "tjs_settle_failed")
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(failed, body_failed, body_ok)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(body_failed);
            self.reject_promise_with_pending_exception(promise, pending, "reject_tjs_settle_exception")?;
            self.builder
                .build_store(pending_global, ptr_type.const_null())
                .map_err(|error| error.to_string())?;
            self.clear_pending_native_text()?;
            self.builder
                .build_store(self.pending_exception_object().as_pointer_value(), ptr_type.const_null())
                .map_err(|error| error.to_string())?;
            self.builder
                .build_store(
                    self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
                    self.context.i64_type().const_zero(),
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(finish)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(body_ok);
            self.builder
                .build_unconditional_branch(finish)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(finish);
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_destroy").unwrap(),
                    &[promise.into()],
                    "tjs_settle_release_watch_retain",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_return(None)
                .map_err(|error| error.to_string())?;
            Ok(())
        });
        self.builder.position_at_end(return_block);
        settle_result?;
        Ok(settler.as_global_value().as_pointer_value())
    }

    /// Wraps a real compiled (native) closure as a live, retained thaw-js
    /// value the Fallback dynamic-call path can pass around like any
    /// other `JsValue` -- real example: zod's `z.number().refine((n:
    /// number) => n > 0, {...})`, whose predicate has nowhere to go
    /// without this (`coerce_to_declared`'s own doc comment on the
    /// thaw-hir side explains why a bare pass-through, the way `JsValue`
    /// itself gets, doesn't work here: there is no existing *live* thaw-js
    /// value yet, only a native function pointer that needs bridging into
    /// one first).
    ///
    /// Reuses `compile_napi_value_callback` as-is for the hard part (a
    /// generic `(context, args_json) -> result_json` adapter around the
    /// real closure, entirely backend-agnostic despite the name) rather
    /// than duplicating it -- the *only* new piece is handing that
    /// `(adapter, closure)` pair to thaw-js (`thaw_js_register_native_
    /// callback`, thaw-js) instead of to N-API, which wraps it in a
    /// real `rjs::Function` backed by a Rust closure that marshals a
    /// JS call into exactly the JSON-string-in/JSON-string-out shape the
    /// adapter expects, then retains and returns it the same way any
    /// other live value gets a permanent handle.
    pub(super) fn compile_register_native_method_callback_graph(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [closure_expr] = args else {
            return Err("native object method callback expects one closure".into());
        };
        let (params, ret) = match self.expr_hir_type(closure_expr) {
            Some(HirType::Function(params, ret)) => (params, *ret),
            _ => return Err("native object method callback requires a function".into()),
        };
        if !matches!(params.first(), Some(HirType::Object(_) | HirType::NonArrowReceiver(_))) {
            return Err("native object method callback requires an object receiver".into());
        }
        let closure = self.compile_expr(closure_expr)?.into_pointer_value();
        self.callback_non_escaping_json =
            aligned_non_escaping_json(closure_expr, params.len(), &self.json_param_summaries);
        self.compile_register_native_callback_from_closure_with_mode(
            closure, &params, &ret, false, true, true,
        )
    }

    /// A callback expression that reads the call-time receiver: an inline `function (this: T) {}`
    /// (its type is the visible signature, but the lambda takes the receiver first) or a value typed
    /// `FunctionWithThis`. Such a callback is entered like a `FunctionWithThis` value.
    pub(super) fn callback_expr_reads_receiver(&self, closure_expr: &HirExpr) -> bool {
        let mut inner = closure_expr;
        while let HirExpr::TypedClosure(_, body) = inner {
            inner = body;
        }
        let inline_receiver = matches!(inner, HirExpr::NonArrowFunction(function)
            if matches!(function.as_ref(), HirExpr::Lambda(_, params, _, _)
                if matches!(params.first(), Some(HirParam { ty: HirType::NonArrowReceiver(_), .. }))));
        inline_receiver || matches!(
            self.expr_hir_type(closure_expr),
            Some(HirType::FunctionWithThis(_, _))
        )
    }

    pub(super) fn compile_register_native_callback(
        &mut self,
        args: &[HirExpr],
        graph_mode: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        let [closure_expr] = args else {
            return Err("registerNativeCallback expects exactly one argument".into());
        };
        let callback_has_this = self.callback_expr_reads_receiver(closure_expr);
        let callback_type = match self.expr_hir_type(closure_expr) {
            Some(HirType::FunctionWithThis(_, visible)) => Some(*visible),
            other => other,
        };
        let (params, ret, optional, has_rest) = match callback_type {
            Some(HirType::Function(params, ret)) => (params, *ret, false, false),
            Some(HirType::CallableFunction(mut params, _, rest, ret)) => {
                let has_rest = rest.is_some();
                if let Some(rest) = rest {
                    params.push(HirType::Array(rest));
                }
                (params, *ret, false, has_rest)
            }
            Some(HirType::Optional(inner)) => match *inner {
                HirType::Function(params, ret) => (params, *ret, true, false),
                HirType::CallableFunction(mut params, _, rest, ret) => {
                    let has_rest = rest.is_some();
                    if let Some(rest) = rest {
                        params.push(HirType::Array(rest));
                    }
                    (params, *ret, true, has_rest)
                }
                _ => {
                    return Err(
                        "registerNativeCallback: could not determine the callback's own function type"
                            .into(),
                    );
                }
            },
            _ => {
                return Err(
                    "registerNativeCallback: could not determine the callback's own function type"
                        .into(),
                );
            }
        };
        // Tells the JS-side wrapper (`thaw_js_register_native_callback`,
        // thaw-js) which argument positions to retain as a live
        // handle (encoded as the same `{"__thaw_js_handle_id__": N}`
        // marker `compile_dynamic_value_placeholder` builds for the
        // opposite direction) instead of naively `JSON.stringify`-ing --
        // see `compile_json_value_to_native`'s own new `HirType::JsValue`
        // case, the matching native-side decoder. A `u64` is plenty (32
        // real params would already be an extraordinary callback), and
        // JS's own bitwise operators only ever work on 32 bits anyway.
        // A callback with a `Json`/`any` parameter must see live JS values: the
        // legacy wrapper JSON.stringify's an object argument into a data
        // snapshot, so a class instance (a connection `socket`, a request, a
        // stream) loses its prototype methods and `socket.on(...)` cannot be
        // called. The graph wrapper keeps non-root arguments live behind a host
        // lease.
        // A closure aliased to its original typed native function
        // (`__thaw_closure_alias`) is a compiler-made adapter whose Json
        // parameters only carry scalars; it keeps the legacy wrapper.
        let aliased_adapter = {
            let mut inner = closure_expr;
            while let HirExpr::TypedClosure(_, body) = inner {
                inner = body;
            }
            matches!(inner, HirExpr::Call(callee, _)
                if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_closure_alias"))
        };
        // Graph callback framing carries JavaScript's call-time receiver into the hidden `this` entry.
        let graph_mode = graph_mode || callback_has_this
            || (!aliased_adapter && json_callback_wants_graph(&params));
        let closure = self.compile_expr(closure_expr)?;
        let non_escaping_json =
            aligned_non_escaping_json(closure_expr, params.len(), &self.json_param_summaries);
        if optional {
            let closure = closure.into_struct_value();
            let present = self.builder
                .build_extract_value(closure, 0, "optional_native_callback_present")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let payload = self.builder
                .build_extract_value(closure, 1, "optional_native_callback")
                .map_err(|error| error.to_string())?
                .into_pointer_value();
            let function = self.current_function();
            let registered = self.context.append_basic_block(function, "native_callback_present");
            let absent = self.context.append_basic_block(function, "native_callback_absent");
            let done = self.context.append_basic_block(function, "native_callback_done");
            self.builder.build_conditional_branch(present, registered, absent)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(registered);
            self.callback_non_escaping_json = non_escaping_json;
            let value = self.compile_register_native_callback_from_closure_with_rest(
                payload, &params, &ret, has_rest, graph_mode,
            )?;
            let registered_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(done)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(absent);
            let undefined = self.intern_string("undefined", "native_callback_undefined")
                .map_err(|error| error.to_string())?;
            let undefined = self.builder.build_call(
                self.module.get_function("thaw_tjs_get_global").unwrap(),
                &[undefined.as_pointer_value().into()],
                "native_callback_undefined_handle",
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("thaw_js_get_global returned no undefined handle")?;
            let absent_end = self.builder.get_insert_block().unwrap();
            self.builder.build_unconditional_branch(done)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(done);
            let result = self.builder.build_phi(value.get_type(), "optional_native_callback_handle")
                .map_err(|error| error.to_string())?;
            result.add_incoming(&[(&value, registered_end), (&undefined, absent_end)]);
            // The registration lease is the caller's +1: an enclosing typed call releases it once the call ran
            // (the JS function lives on while JS keeps it; its slot is freed when the function is collected).
            self.track_fresh_event_key_handle(result.as_basic_value().into_int_value())?;
            Ok(result.as_basic_value())
        } else {
            self.callback_non_escaping_json = non_escaping_json;
            let handle = self.compile_register_native_callback_from_closure_with_rest(
                closure.into_pointer_value(), &params, &ret, has_rest, graph_mode,
            )?;
            self.track_fresh_event_key_handle(handle.into_int_value())?;
            Ok(handle)
        }
    }

    pub(super) fn compile_register_native_callback_from_closure(
        &mut self,
        closure: PointerValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_register_native_callback_from_closure_with_rest(closure, params, ret, false, false)
    }

    /// Like `compile_register_native_callback_from_closure`, but for a
    /// callback whose *last* `params` entry (always `HirType::Array
    /// (element)` here -- callers already flattened a real
    /// `HirType::CallableFunction`'s rest parameter into this exact
    /// shape) should collect every *actual* trailing JS argument at call
    /// time, not just the one at that position. Without `has_rest`, the
    /// JS-side wrapper (`thaw_js_register_native_callback`, thaw-js)
    /// sliced `arguments` down to a fixed `param_count` unconditionally
    /// -- for a rest callback called with more real arguments than the
    /// flattened ABI's param count (real trigger: better-sqlite3's own
    /// `DatabaseOptions.verbose?: (message?, ...rest) => void`, called
    /// with 2+ arguments), every argument past the cutoff was silently
    /// dropped, and the one argument landing in the rest slot was passed
    /// through as a bare scalar instead of the array the native decoder
    /// expects -- a real, reproducible crash/misdecoding, not just lost
    /// data.
    pub(super) fn compile_register_native_callback_from_closure_with_rest(
        &mut self,
        closure: PointerValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        has_rest: bool,
        graph_mode: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_register_native_callback_from_closure_with_mode(
            closure, params, ret, has_rest, graph_mode, false,
        )
    }

    fn compile_register_native_callback_from_closure_with_mode(
        &mut self,
        closure: PointerValue<'ctx>,
        params: &[HirType],
        ret: &HirType,
        has_rest: bool,
        graph_mode: bool,
        method_mode: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        // Callback failures can carry tracked Box<Value> payloads across a
        // JavaScript Error carrier. Start tracing before module initialization
        // so the packet lease can preserve the existing arena owner graph.
        let graph_mode = graph_mode || json_callback_result_wants_graph(ret)
            || (has_rest && params.last().is_some_and(json_callback_result_wants_graph));
        // thaw-js has no JSON-text protocol for live handle arguments: every callback is a graph callback.
        let graph_mode = graph_mode || !method_mode;
        self.tracks_owned_json_roots = true;
        let absent = self.builder.build_is_null(closure, "native_callback_is_undefined")
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let present_block = self.context.append_basic_block(function, "native_callback_present_pointer");
        let absent_block = self.context.append_basic_block(function, "native_callback_absent_pointer");
        let done = self.context.append_basic_block(function, "native_callback_pointer_done");
        self.builder.build_conditional_branch(absent, absent_block, present_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(present_block);
        let jsvalue_param_mask = jsvalue_param_mask(params);
        if std::env::var("THAW_JS_RUNTIME_DEBUG").as_deref() == Ok("1") {
            eprintln!("thaw-js callback params {params:?} mask {jsvalue_param_mask:#x}");
        }
        // thaw-js: the alias-resolved closure is the callback's identity, so registering the same
        // closure again (`on` then `off`) yields the same JS function. Announced to the next register call.
        let identity = if !method_mode {
            Some(self.resolve_closure_alias(closure)?)
        } else {
            None
        };
        let (adapter, closure, finish) =
            self.compile_value_callback_from_closure(closure, params, ret, true, None, graph_mode, graph_mode, method_mode)?;
        let jsvalue_param_mask = self
            .context
            .i64_type()
            .const_int(jsvalue_param_mask, false);
        let param_count = self
            .context
            .i64_type()
            .const_int(params.len() as u64, false);
        let void_result = matches!(ret, HirType::Void)
            || matches!(ret, HirType::Promise(value) if **value == HirType::Void);
        let void_result = self.context.i8_type().const_int(void_result as u64, false);
        let has_rest = self.context.i8_type().const_int(has_rest as u64, false);
        if graph_mode {
            // The graph callback decodes live JS handles into Json::Host.
            // Install the existing thaw-js operations on this callback thread
            // before any decoder or compiled replacer can touch them.
            let operations = [
                "thaw_tjs_retain_handle",
                "thaw_tjs_release_handle",
                "thaw_tjs_get_property_json_key_result",
                "thaw_tjs_host_query_result",
                "thaw_tjs_host_date_set_result",
                "thaw_tjs_set_property_graph_result",
                "thaw_tjs_property_predicate_json_key_result",
                "thaw_tjs_host_enumerate_result",
            ].iter().map(|name| self.module.get_function(name).unwrap()
                .as_global_value().as_pointer_value().into())
                .collect::<Vec<BasicMetadataValueEnum<'ctx>>>();
            self.builder.build_call(
                self.module.get_function("thaw_json_register_host_operations").unwrap(),
                &operations, "register_json_host_operations",
            ).map_err(|error| error.to_string())?;
            self.compile_register_js_error_factory()?;
        }
        if let Some(identity) = identity {
            self.builder.build_call(
                self.module.get_function("thaw_tjs_callback_identity").unwrap(),
                &[identity.into()],
                "native_callback_identity",
            ).map_err(|error| error.to_string())?;
        }
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function(if method_mode { "thaw_tjs_register_native_method_callback_graph" }
                        else { "thaw_tjs_register_native_callback_graph" })
                    .unwrap(),
                &[
                    adapter.into(),
                    closure.into(),
                    jsvalue_param_mask.into(),
                    param_count.into(),
                    void_result.into(),
                    finish.unwrap_or_else(|| self.context.ptr_type(AddressSpace::default()).const_null()).into(),
                    has_rest.into(),
                ],
                "register_native_callback",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let value = self
            .builder
            .build_extract_value(result, 0, "register_native_callback_value")
            .map_err(|error| error.to_string())?;
        let error = self
            .builder
            .build_extract_value(result, 1, "register_native_callback_error")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        let present_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;

        self.builder.position_at_end(absent_block);
        let undefined_name = self.intern_string("undefined", "native_callback_undefined_name")
            .map_err(|error| error.to_string())?;
        let undefined = self.builder.build_call(
            self.module.get_function("thaw_tjs_get_global").unwrap(),
            &[undefined_name.as_pointer_value().into()], "native_callback_undefined_handle",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("thaw_js_get_global returned no undefined handle")?;
        let absent_end = self.builder.get_insert_block().unwrap();
        self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;

        self.builder.position_at_end(done);
        let result = self.builder.build_phi(value.get_type(), "native_callback_handle")
            .map_err(|error| error.to_string())?;
        result.add_incoming(&[(&value, present_end), (&undefined, absent_end)]);
        Ok(result.as_basic_value())
    }

    fn compile_napi_undefined_json(&mut self) -> Result<BasicValueEnum<'ctx>, String> {
        let json = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_object_new").unwrap(),
                &[],
                "napi_undefined_json",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_object_new returned no value")?;
        let key = self.intern_string("$__thaw_napi_undefined$", "napi_undefined_key")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module
                    .get_function("thaw_json_object_set_bool")
                    .unwrap(),
                &[
                    json.into(),
                    key.as_pointer_value().into(),
                    self.context.i8_type().const_int(1, false).into(),
                ],
                "set_napi_undefined_tag",
            )
            .map_err(|error| error.to_string())?;
        let branded = self.builder.build_call(
            self.module.get_function("thaw_json_brand_wrapper").unwrap(),
            &[json.into()], "brand_napi_undefined",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("thaw_json_brand_wrapper returned no value")?;
        Ok(branded)
    }

    fn compile_json_is_napi_undefined(
        &mut self,
        json: BasicValueEnum<'ctx>,
    ) -> Result<IntValue<'ctx>, String> {
        // Delegate to thaw-std's own exact predicate (`is_napi_undefined`:
        // the sentinel key must map to `true`) rather than merely checking
        // the key's presence via `thaw_json_has_own` -- an exotic input
        // like `{"$__thaw_napi_undefined$": false}` is a real object, not
        // `undefined`.
        let tagged = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_is_undefined").unwrap(),
                &[json.into()],
                "json_is_napi_undefined",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_is_undefined returned no value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::NE,
                tagged,
                self.context.i8_type().const_zero(),
                "json_is_napi_undefined_bool",
            )
            .map_err(|error| error.to_string())
    }

    fn compile_typed_dynamic_tagged_argument(
        &mut self,
        array: BasicValueEnum<'ctx>,
        tagged: StructValue<'ctx>,
        payload_type: &HirType,
        three_state: bool,
    ) -> Result<(), String> {
        let tag = self
            .builder
            .build_extract_value(tagged, 0, "napi_argument_tag")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let payload = self
            .builder
            .build_extract_value(tagged, 1, "napi_argument_payload")
            .map_err(|error| error.to_string())?;
        let present = if three_state {
            self.builder
                .build_int_compare(
                    IntPredicate::EQ,
                    tag,
                    self.context.i8_type().const_zero(),
                    "napi_argument_has_value",
                )
                .map_err(|error| error.to_string())?
        } else {
            tag
        };
        let function = self.current_function();
        let value_block = self.context.append_basic_block(function, "napi_argument_value");
        let absent_block = self.context.append_basic_block(function, "napi_argument_absent");
        let done = self.context.append_basic_block(function, "napi_argument_done");
        self.builder
            .build_conditional_branch(present, value_block, absent_block)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(value_block);
        self.compile_json_array_push_native_with_undefined(array, payload, payload_type, true)?;
        self.builder
            .build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(absent_block);
        let absent = if three_state {
            let null_block = self.context.append_basic_block(function, "napi_argument_null");
            let undefined_block = self
                .context
                .append_basic_block(function, "napi_argument_undefined");
            let absent_done = self
                .context
                .append_basic_block(function, "napi_argument_absent_done");
            let is_null = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    tag,
                    self.context.i8_type().const_int(1, false),
                    "napi_argument_is_null",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(is_null, null_block, undefined_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(null_block);
            let null = self.compile_json_null()?;
            self.builder
                .build_unconditional_branch(absent_done)
                .map_err(|error| error.to_string())?;
            let null_end = self.builder.get_insert_block().ok_or("lost N-API null block")?;
            self.builder.position_at_end(undefined_block);
            let undefined = self.compile_napi_undefined_json()?;
            self.builder
                .build_unconditional_branch(absent_done)
                .map_err(|error| error.to_string())?;
            let undefined_end = self
                .builder
                .get_insert_block()
                .ok_or("lost N-API undefined block")?;
            self.builder.position_at_end(absent_done);
            let result = self
                .builder
                .build_phi(self.context.ptr_type(AddressSpace::default()), "napi_absent_json")
                .map_err(|error| error.to_string())?;
            result.add_incoming(&[(&null, null_end), (&undefined, undefined_end)]);
            result.as_basic_value()
        } else {
            self.compile_napi_undefined_json()?
        };
        self.builder
            .build_call(
                self.module
                    .get_function("thaw_json_array_push_json")
                    .unwrap(),
                &[array.into(), absent.into()],
                "push_napi_absent_argument",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        Ok(())
    }

    fn compile_typed_dynamic_argument(
        &mut self,
        array: BasicValueEnum<'ctx>,
        value: BasicValueEnum<'ctx>,
        ty: &HirType,
    ) -> Result<(), String> {
        match ty {
            HirType::Optional(payload) => self.compile_typed_dynamic_tagged_argument(
                array,
                value.into_struct_value(),
                payload,
                false,
            ),
            HirType::Nullish(payload) => self.compile_typed_dynamic_tagged_argument(
                array,
                value.into_struct_value(),
                payload,
                true,
            ),
            HirType::Array(element) => {
                let json = self.compile_native_array_to_json_with_undefined(
                    value.into_pointer_value(),
                    element,
                    true,
                )?;
                self.compile_json_array_push_owned(array, json)
            }
            HirType::Bytes => {
                let object = self.compile_native_bytes_to_json(value.into_pointer_value())?;
                self.compile_json_array_push_owned(array, object)
            }
            HirType::Tuple(elements) => {
                let json = self.compile_native_tuple_to_json_with_undefined(
                    value.into_pointer_value(),
                    elements,
                    true,
                )?;
                self.compile_json_array_push_owned(array, json)
            }
            HirType::Object(_) => {
                let json = self.compile_native_object_to_json_with_undefined(
                    value.into_pointer_value(),
                    ty,
                    true,
                )?;
                self.compile_json_array_push_owned(array, json)
            }
            // A handle id pushed as a bare number reaches JS as one, so a
            // package's own `any`-declared parameter gets a number rather
            // than the live object (`invalid or released dynamic value
            // handle` the moment it is used). Encode it as the same
            // `{"__thaw_js_handle_id__": N}` placeholder the sibling
            // `Json`/`Optional(Json)` paths produce.
            HirType::JsValue | HirType::Dynamic => {
                let placeholder = self.compile_dynamic_value_placeholder_unchecked(value)?;
                self.compile_json_array_push_owned(array, placeholder)
            }
            // A framed `Error` string must reach JS as a real Error, not its wire text.
            HirType::Str => {
                let json = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_json_receiver_string").unwrap(),
                        &[value.into()],
                        "dynamic_string_argument",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("string argument conversion returned no value")?;
                let json = self.compile_check_json_host_error(json, Some("thaw_json_destroy"))?;
                self.compile_json_array_push_owned(array, json)
            }
            _ => self.compile_json_array_push_native(array, value, ty),
        }
    }

    fn compile_json_array_push_owned(
        &mut self,
        array: BasicValueEnum<'ctx>,
        value: BasicValueEnum<'ctx>,
    ) -> Result<(), String> {
        self.compile_json_array_push_native(array, value, &HirType::Json)?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_destroy").unwrap(),
                &[value.into()],
                "destroy_marshaled_dynamic_argument",
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn compile_napi_optional_result_container(
        &mut self,
        json: BasicValueEnum<'ctx>,
    ) -> Result<(BasicValueEnum<'ctx>, PointerValue<'ctx>), String> {
        let object = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_object_new").unwrap(),
                &[],
                "napi_optional_result_object",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_object_new returned no value")?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_own").unwrap(),
            &[object.into()], "own_optional_result_container",
        ).map_err(|error| error.to_string())?;
        let key = self.intern_string("value", "napi_optional_result_key")
            .map_err(|error| error.to_string())?
            .as_pointer_value();
        let is_undefined = self.compile_json_is_napi_undefined(json)?;
        let function = self.current_function();
        let absent = self.context.append_basic_block(function, "napi_result_undefined");
        let present = self.context.append_basic_block(function, "napi_result_present");
        let done = self.context.append_basic_block(function, "napi_result_optional_done");
        self.builder
            .build_conditional_branch(is_undefined, absent, present)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(absent);
        self.builder
            .build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(present);
        self.builder
            .build_call(
                self.module
                    .get_function("thaw_json_object_set_json")
                    .unwrap(),
                &[object.into(), key.into(), json.into()],
                "set_napi_optional_result",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_unconditional_branch(done)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        Ok((object, key))
    }

    /// Decodes a dynamic call's raw JSON result into a declared `Union`
    /// return type -- real examples: validator's `normalizeEmail(...):
    /// string | false` and protobufjs's `number | Long`. Every member must
    /// have a distinct runtime `typeof` category; ambiguous members use the
    /// first declared match. Picks
    /// the member whose runtime JS-visible category the JSON value
    /// actually has (via `thaw_json_typeof`/the napi-undefined sentinel
    /// check, the same primitives already used elsewhere in this file --
    /// `Null`/`Undefined` first, since `typeof null === "object"` would
    /// otherwise be indistinguishable from a real object), not the
    /// declared *order* -- a dynamic call's result is only ever known as
    /// a raw JSON value at this point, so there is no compile-time
    /// evidence to prefer one candidate member over another beyond what
    /// the value itself reports.
    /// A Union decoder borrows its JSON input even when a selected member is
    /// Promise<T>. Build the resolved Promise from a borrowed input; the outer
    /// Union alone releases that JSON Box after selecting a member.
    fn compile_borrowed_json_promise_member(
        &mut self,
        json: BasicValueEnum<'ctx>,
        resolved: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let promise = self.builder
            .build_call(
                self.module.get_function("thaw_promise_new").unwrap(),
                &[],
                "dynamic_union_promise",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_promise_new returned no value")?
            .into_pointer_value();
        let value = if *resolved == HirType::Null {
            self.context.bool_type().const_int(1, false).into()
        } else if *resolved == HirType::Undefined {
            self.context.bool_type().const_zero().into()
        } else {
            self.compile_json_value_to_native(json, resolved)?
        };
        let slot = self.allocate_arena_cell(self.basic_type(resolved)?, "dynamic_union_promise_result")?;
        self.builder
            .build_store(slot, value)
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_resolve").unwrap(),
                &[promise.into(), slot.into()],
                "resolve_dynamic_union_promise",
            )
            .map_err(|error| error.to_string())?;
        Ok(promise.into())
    }

    fn compile_json_clone_for_union_member(&mut self, json: BasicValueEnum<'ctx>) -> Result<BasicValueEnum<'ctx>, String> {
        self.builder
            .build_call(self.module.get_function("thaw_json_clone").unwrap(), &[json.into()], "dynamic_union_json_clone")
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_json_clone returned no value".to_string())
    }

    fn compile_json_to_union_result(
        &mut self,
        json: BasicValueEnum<'ctx>,
        elements: &[HirType],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // A `Promise<T>` member is real (e.g. ejs's own `render(...): string
        // | Promise<string>`, whose sync-vs-async return depends on an
        // `opts.async` flag no overload-dispatch narrows away) but needs no
        // special runtime discrimination here: `resolve_value_impl`/
        // `resolve_promise_value` (thaw-js) already fully resolve any
        // real Promise a dynamic call's result carries *before* it reaches
        // this decoder, so `json` is always the final, already-awaited
        // value -- the same raw shape a plain `T` member would have. Only
        // `T` itself needs to be a supported scalar; the wrapping back into
        // a genuine (already-resolved) native Promise object reuses
        // `compile_typed_dynamic_result`'s own existing `HirType::Promise`
        // branch, just below.
        for element in elements {
            let scalar = match element {
                HirType::Promise(resolved) => resolved.as_ref(),
                other => other,
            };
            if !matches!(
                scalar,
                HirType::F64
                    | HirType::Str
                    | HirType::Bool
                    | HirType::Null
                    | HirType::Undefined
                    | HirType::Json
                    | HirType::Object(_)
                    | HirType::Array(_)
                    | HirType::Tuple(_)
                    | HirType::Function(..)
                    | HirType::CallableFunction(..)
            ) {
                return Err(format!(
                    "typed dynamic union return does not support member {element:?} yet"
                ));
            }
        }
        let function = self.current_function();
        let union_type = self.basic_type(&HirType::Union(elements.to_vec()))?;
        let result_slot = self
            .builder
            .build_alloca(union_type, "dynamic_union_result")
            .map_err(|error| error.to_string())?;
        let done = self.context.append_basic_block(function, "dynamic_union_done");
        let is_undefined = self.compile_json_is_napi_undefined(json)?;
        let is_null = self.compile_json_is_null_value(json)?;
        let typeof_string = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_typeof").unwrap(),
                &[json.into()],
                "dynamic_union_typeof",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_typeof returned no value")?
            .into_pointer_value();
        // An array/tuple member is discriminated the same way an object is
        // (`typeof === "object"`), so when a union carries one, `Array.isArray`
        // (the `thaw_json_is_array` runtime) is computed once and used both
        // to match that member and to keep an *object* member from claiming a
        // genuine array (real Node: an array is an object, but a union that
        // names both must resolve to its array member).
        let has_array_member = elements.iter().any(|element| {
            let scalar = match element {
                HirType::Promise(resolved) => resolved.as_ref(),
                other => other,
            };
            matches!(scalar, HirType::Array(_) | HirType::Tuple(_))
        });
        let is_array_json = if has_array_member {
            let raw = self
                .builder
                .build_call(
                    self.module.get_function("thaw_json_is_array").unwrap(),
                    &[json.into()],
                    "dynamic_union_is_array",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_json_is_array returned no value")?
                .into_int_value();
            Some(
                self.builder
                    .build_int_compare(
                        IntPredicate::NE,
                        raw,
                        raw.get_type().const_zero(),
                        "dynamic_union_is_array_bool",
                    )
                    .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };
        let mut remaining: Option<inkwell::basic_block::BasicBlock<'ctx>> = None;
        for (index, element) in elements.iter().enumerate() {
            if let Some(block) = remaining {
                self.builder.position_at_end(block);
            }
            let scalar = match element {
                HirType::Promise(resolved) => resolved.as_ref(),
                other => other,
            };
            let matches = match scalar {
                HirType::Undefined => is_undefined,
                HirType::Null => is_null,
                // `Json` accepts any value: a union naming it matches here when no earlier member did.
                HirType::Json => self.context.bool_type().const_int(1, false),
                HirType::F64 => self.compile_typeof_matches(typeof_string, "number")?,
                HirType::Str => self.compile_typeof_matches(typeof_string, "string")?,
                HirType::Bool => self.compile_typeof_matches(typeof_string, "boolean")?,
                HirType::Object(_) => {
                    let is_object = self.compile_typeof_matches(typeof_string, "object")?;
                    let is_not_null = self
                        .builder
                        .build_not(is_null, "dynamic_union_object_not_null")
                        .map_err(|error| error.to_string())?;
                    let base = self
                        .builder
                        .build_and(is_object, is_not_null, "dynamic_union_is_object")
                        .map_err(|error| error.to_string())?;
                    // Only exclude arrays when the union also names an
                    // array/tuple member (otherwise an object member keeps
                    // accepting an array, as before).
                    match is_array_json {
                        Some(is_array) => {
                            let not_array = self
                                .builder
                                .build_not(is_array, "dynamic_union_object_not_array")
                                .map_err(|error| error.to_string())?;
                            self.builder
                                .build_and(base, not_array, "dynamic_union_is_plain_object")
                                .map_err(|error| error.to_string())?
                        }
                        None => base,
                    }
                }
                HirType::Array(_) | HirType::Tuple(_) => {
                    let is_object = self.compile_typeof_matches(typeof_string, "object")?;
                    let is_not_null = self
                        .builder
                        .build_not(is_null, "dynamic_union_array_not_null")
                        .map_err(|error| error.to_string())?;
                    let base = self
                        .builder
                        .build_and(is_object, is_not_null, "dynamic_union_is_object_for_array")
                        .map_err(|error| error.to_string())?;
                    let is_array = is_array_json
                        .ok_or("array union member requires array discrimination")?;
                    self.builder
                        .build_and(base, is_array, "dynamic_union_is_array_member")
                        .map_err(|error| error.to_string())?
                }
                // A returned JS function's own `typeof` can't tell apart
                // two callable members that differ only in *their own*
                // return type (real example: ejs's own `compile(...):
                // TemplateFunction | AsyncTemplateFunction`, `(data?:
                // Data) => string | Promise<string>` depending on a flag
                // no overload-dispatch narrows away) -- whichever callable
                // member is declared first always wins for a real JS
                // function value, matching this whole codebase's existing
                // "first declared wins when the runtime value alone can't
                // disambiguate" convention.
                HirType::Function(..) | HirType::CallableFunction(..) => {
                    self.compile_typeof_matches(typeof_string, "function")?
                }
                _ => unreachable!("checked above"),
            };
            let matched_block = self
                .context
                .append_basic_block(function, "dynamic_union_matched");
            let next_block = self
                .context
                .append_basic_block(function, "dynamic_union_next");
            self.builder
                .build_conditional_branch(matches, matched_block, next_block)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(matched_block);
            let native = if let HirType::Promise(resolved) = element {
                self.compile_borrowed_json_promise_member(json, resolved)?
            } else if *element == HirType::Json {
                // The member must outlive the input box: a callback adapter destroys its argument boxes once the
                // closure returns, and a stored `Json` (a Promise resolver's value) would dangle.
                self.compile_json_clone_for_union_member(json)?
            } else {
                self.compile_json_value_to_native(json, element)?
            };
            let value = self.build_union_value(native, index, elements)?;
            self.builder
                .build_store(result_slot, value)
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(done)
                .map_err(|error| error.to_string())?;
            remaining = Some(next_block);
        }
        // Nothing matched (a value genuinely outside every declared
        // member -- shouldn't happen for an honestly-typed package, but
        // this function never panics/aborts elsewhere either): falls
        // back to the *last* declared member, decoding the same raw
        // value against it regardless of its actual runtime shape
        // (matching every individual scalar decoder's own "degrade to a
        // default instead of crashing" philosophy, `thaw-std`'s
        // `json.rs`).
        if let Some(block) = remaining {
            self.builder.position_at_end(block);
            let index = elements.len() - 1;
            let native = if let HirType::Promise(resolved) = &elements[index] {
                self.compile_borrowed_json_promise_member(json, resolved)?
            } else {
                self.compile_json_value_to_native(json, &elements[index])?
            };
            let value = self.build_union_value(native, index, elements)?;
            self.builder
                .build_store(result_slot, value)
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(done)
                .map_err(|error| error.to_string())?;
        }
        self.builder.position_at_end(done);
        self.builder
            .build_load(union_type, result_slot, "dynamic_union_value")
            .map_err(|error| error.to_string())
    }

    /// `strcmp(typeof_string, expected) == 0` -- the same primitive
    /// `compile_dynamic_prop_access` already uses to compare a runtime
    /// key against a known name, reused here to compare `typeof`'s own
    /// result against a known category name.
    fn compile_typeof_matches(
        &mut self,
        typeof_string: PointerValue<'ctx>,
        expected: &str,
    ) -> Result<IntValue<'ctx>, String> {
        let expected = self.intern_string(expected, "dynamic_union_typeof_expected")
            .map_err(|error| error.to_string())?;
        let comparison = self
            .builder
            .build_call(
                self.module.get_function("strcmp").unwrap(),
                &[typeof_string.into(), expected.as_pointer_value().into()],
                "dynamic_union_typeof_compare",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("strcmp returned no value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::EQ,
                comparison,
                comparison.get_type().const_zero(),
                "dynamic_union_typeof_is_match",
            )
            .map_err(|error| error.to_string())
    }

    fn compile_discard_typed_decode_scope(&mut self) -> Result<(), String> {
        // Dropping a Host child may re-enter compiled code. The original
        // exception tuple must win over any cleanup callback's own state.
        let ptr = self.context.ptr_type(AddressSpace::default());
        let globals: [(PointerValue<'ctx>, BasicTypeEnum<'ctx>, BasicValueEnum<'ctx>); 8] = [
            (self.pending_exception().as_pointer_value(), ptr.into(), ptr.const_null().into()),
            (self.pending_exception_native_text().as_pointer_value(), ptr.into(), ptr.const_null().into()),
            (self.pending_exception_object().as_pointer_value(), ptr.into(), ptr.const_null().into()),
            (self.pending_exception_aggregate_errors().as_pointer_value(), ptr.into(), ptr.const_null().into()),
            (self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
                self.context.i64_type().into(), self.context.i64_type().const_zero().into()),
            (self.pending_exception_value(PENDING_EXCEPTION_F64_SYMBOL).as_pointer_value(),
                self.context.f64_type().into(), self.context.f64_type().const_zero().into()),
            (self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL).as_pointer_value(),
                self.context.i64_type().into(), self.context.i64_type().const_zero().into()),
            (self.pending_exception_value(PENDING_EXCEPTION_BOOL_SYMBOL).as_pointer_value(),
                self.context.bool_type().into(), self.context.bool_type().const_zero().into()),
        ];
        let mut saved = Vec::with_capacity(globals.len());
        for (global, ty, empty) in globals {
            saved.push((global, self.builder.build_load(ty, global, "decode_exception_state")
                .map_err(|error| error.to_string())?));
            self.builder.build_store(global, empty).map_err(|error| error.to_string())?;
        }
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_end").unwrap(),
            &[self.context.i8_type().const_int(1, false).into()], "discard_typed_decode_scope",
        ).map_err(|error| error.to_string())?;
        let cleanup_native = self.builder.build_load(ptr,
            self.pending_exception_native_text().as_pointer_value(), "cleanup_native_text")
            .map_err(|error| error.to_string())?.into_pointer_value();
        let original_native = saved[1].1.into_pointer_value();
        let new_native = self.builder.build_is_not_null(cleanup_native, "has_cleanup_native_text")
            .map_err(|error| error.to_string())?;
        let distinct = self.builder.build_int_compare(IntPredicate::NE,
            self.builder.build_ptr_to_int(cleanup_native, self.context.i64_type(), "cleanup_native_word")
                .map_err(|error| error.to_string())?,
            self.builder.build_ptr_to_int(original_native, self.context.i64_type(), "original_native_word")
                .map_err(|error| error.to_string())?, "new_cleanup_native_text")
            .map_err(|error| error.to_string())?;
        let dispose = self.builder.build_and(new_native, distinct, "dispose_cleanup_error")
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let release = self.context.append_basic_block(function, "release_cleanup_error");
        let restore = self.context.append_basic_block(function, "restore_decode_exception");
        self.builder.build_conditional_branch(dispose, release, restore)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(release);
        self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
            &[cleanup_native.into()], "destroy_cleanup_native_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(restore).map_err(|error| error.to_string())?;
        self.builder.position_at_end(restore);
        for (global, value) in saved {
            self.builder.build_store(global, value).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn typed_result_embeds_input_json(ty: &HirType) -> bool {
        match ty {
            HirType::Json | HirType::Dictionary(_) => true,
            HirType::Optional(payload) | HirType::Nullable(payload)
            | HirType::Nullish(payload) => Self::typed_result_embeds_input_json(payload),
            _ => false,
        }
    }

    fn typed_result_null_is_absent(ty: &HirType) -> bool {
        match ty {
            HirType::Nullable(_) | HirType::Nullish(_) => true,
            HirType::Optional(payload) => Self::typed_result_null_is_absent(payload),
            _ => false,
        }
    }

    fn compile_typed_input_absent(
        &mut self,
        json: BasicValueEnum<'ctx>,
        ty: &HirType,
    ) -> Result<IntValue<'ctx>, String> {
        let is_undefined = self.compile_json_is_napi_undefined(json)?;
        if Self::typed_result_null_is_absent(ty) {
            let is_null = self.compile_json_is_null_value(json)?;
            self.builder.build_or(is_null, is_undefined, "typed_json_input_absent")
                .map_err(|error| error.to_string())
        } else { Ok(is_undefined) }
    }

    fn compile_destroy_typed_input_if_detached(
        &mut self,
        json: BasicValueEnum<'ctx>,
        payload: &HirType,
        absent: Option<IntValue<'ctx>>,
    ) -> Result<(), String> {
        if Self::typed_result_embeds_input_json(payload) {
            let Some(absent) = absent else { return Ok(()) };
            let function = self.current_function();
            let release = self.context.append_basic_block(function, "release_absent_typed_input");
            let done = self.context.append_basic_block(function, "retain_present_typed_input");
            self.builder.build_conditional_branch(absent, release, done)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(release);
            self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                &[json.into()], "destroy_absent_typed_input")
                .map_err(|error| error.to_string())?;
            self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
            self.builder.position_at_end(done);
        } else {
            self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                &[json.into()], "destroy_detached_typed_input")
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn compile_typed_dynamic_result(
        &mut self,
        json: BasicValueEnum<'ctx>,
        ty: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let function = self.current_function();
        let cleanup = self.context.append_basic_block(function, "typed_decode_failed");
        let done = self.context.append_basic_block(function, "typed_decode_done");
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_begin").unwrap(),
            &[], "begin_typed_decode_scope",
        ).map_err(|error| error.to_string())?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_own").unwrap(),
            &[json.into()], "own_typed_decode_input",
        ).map_err(|error| error.to_string())?;
        self.push_catch_target(cleanup);
        let value = self.compile_typed_dynamic_result_inner(json, ty);
        self.pop_catch_target();
        let value = value?;
        self.builder.build_call(
            self.module.get_function("thaw_json_typed_decode_scope_end").unwrap(),
            &[self.context.i8_type().const_int(2, false).into()], "merge_typed_decode_scope",
        ).map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
        self.builder.position_at_end(cleanup);
        self.compile_discard_typed_decode_scope()?;
        self.branch_on_pending_exception()?;
        self.builder.build_unreachable().map_err(|error| error.to_string())?;
        self.builder.position_at_end(done);
        Ok(value)
    }

    fn compile_typed_dynamic_result_inner(
        &mut self,
        json: BasicValueEnum<'ctx>,
        ty: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        match ty {
            HirType::F64 | HirType::Str | HirType::Bool => {
                let value = match ty {
                    HirType::F64 => self.compile_json_as_value(json, "thaw_json_as_number")?,
                    HirType::Str => self.compile_json_as_value(json, "thaw_json_as_string")?,
                    HirType::Bool => self.compile_json_as_bool_value(json)?,
                    _ => unreachable!(),
                };
                self.builder
                    .build_call(
                        self.module.get_function("thaw_json_destroy").unwrap(),
                        &[json.into()],
                        "destroy_typed_dynamic_scalar",
                    )
                    .map_err(|error| error.to_string())?;
                Ok(value)
            }
            HirType::Json | HirType::Dictionary(_) => {
                self.mark_fresh_owned_json_result(json)?;
                Ok(json)
            },
            HirType::Bytes => {
                let is_buffer = self.builder.build_call(
                    self.module.get_function("thaw_json_is_buffer").unwrap(),
                    &[json.into()],
                    "dynamic_bytes_is_buffer",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_json_is_buffer returned no value")?.into_int_value();
                self.compile_check_json_host_error(json, None)?;
                let is_buffer = self.builder.build_int_compare(
                    IntPredicate::NE,
                    is_buffer,
                    self.context.i8_type().const_zero(),
                    "dynamic_bytes_buffer_present",
                ).map_err(|error| error.to_string())?;
                let function = self.current_function();
                let buffer_block = self.context.append_basic_block(function, "dynamic_bytes_buffer");
                let wrapper_block = self.context.append_basic_block(function, "dynamic_bytes_wrapper");
                let done_block = self.context.append_basic_block(function, "dynamic_bytes_done");
                self.builder.build_conditional_branch(is_buffer, buffer_block, wrapper_block)
                    .map_err(|error| error.to_string())?;

                self.builder.position_at_end(buffer_block);
                let buffer_result = self.builder.build_call(
                    self.module.get_function("thaw_json_to_bytes_or_array").unwrap(),
                    &[json.into()],
                    "dynamic_bytes_buffer_result",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_json_to_bytes_or_array returned no value")?.into_pointer_value();
                self.compile_check_json_host_error(buffer_result.into(), None)?;
                let buffer_end = self.builder.get_insert_block().unwrap();
                self.builder.build_unconditional_branch(done_block).map_err(|error| error.to_string())?;

                self.builder.position_at_end(wrapper_block);
                let key = self.intern_string("data", "bytes_result_data_key").map_err(|error| error.to_string())?;
                let data = self.builder.build_call(
                    self.module.get_function("thaw_json_get").unwrap(),
                    &[json.into(), key.as_pointer_value().into()],
                    "dynamic_bytes_data",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_json_get returned no value")?;
                self.compile_check_json_host_error(data, Some("thaw_json_destroy"))?;
                let wrapper_result = self.builder.build_call(
                    self.module.get_function("thaw_json_to_number_array").unwrap(),
                    &[data.into()],
                    "dynamic_bytes_wrapper_result",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_json_to_number_array returned no value")?.into_pointer_value();
                self.compile_check_json_host_error(data, Some("thaw_json_destroy"))?;
                self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                    &[data.into()], "destroy_dynamic_bytes_data")
                    .map_err(|error| error.to_string())?;
                let wrapper_end = self.builder.get_insert_block().unwrap();
                self.builder.build_unconditional_branch(done_block).map_err(|error| error.to_string())?;

                self.builder.position_at_end(done_block);
                let result = self.builder.build_phi(
                    self.context.ptr_type(AddressSpace::default()),
                    "dynamic_bytes_result",
                ).map_err(|error| error.to_string())?;
                result.add_incoming(&[(&buffer_result, buffer_end), (&wrapper_result, wrapper_end)]);
                // The decoded `f64`-slot array becomes a byte view record.
                let narrowed = self.builder.build_call(
                    self.module.get_function("thaw_bytes_from_array").unwrap(),
                    &[result.as_basic_value().into()],
                    "dynamic_bytes_narrow",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("thaw_bytes_from_array returned no value")?.into_pointer_value();
                let wrapped = self.compile_array_wrap(narrowed)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(wrapped.into())
            }
            // A real, declared union return -- e.g. validator's own
            // `normalizeEmail(...): string | false`. Every member here
            // must be a plain scalar (`F64`/`Str`/`Bool`/`Null`/
            // `Undefined`) this function already knows how to decode
            // individually just above/below -- `compile_json_to_union_
            // result` picks the one the *runtime* JSON value's own
            // JS-visible type actually matches (via `thaw_json_typeof`,
            // the same primitive `compile_dynamic_prop_access` already
            // uses to compare against a known set), not the compile-time
            // declared shape, since a dynamic call's result is only ever
            // known as a raw JSON value at this point. Found via
            // validator: without this, *any* Fallback function declared
            // with such a union return crashed the whole build outright
            // (not just a call to it -- every declared Fallback function
            // gets compiled unconditionally, whether the user's own code
            // ever calls it or not).
            HirType::Union(elements) => {
                let value = self.compile_json_to_union_result(json, elements)?;
                // A `Json` member is a copy of the input box, so the input is always released here.
                self.compile_destroy_decoded_owned_json(json, ty)?;
                Ok(value)
            },
            HirType::Optional(payload) => {
                let (object, key) = self.compile_napi_optional_result_container(json)?;
                let value = self.compile_json_to_optional_field(object, key, json, payload, false)?;
                self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                    &[object.into()], "destroy_optional_result_container")
                    .map_err(|error| error.to_string())?;
                let absent = Self::typed_result_embeds_input_json(payload)
                    .then(|| self.compile_typed_input_absent(json, ty)).transpose()?;
                self.compile_destroy_typed_input_if_detached(json, payload, absent)?;
                Ok(value)
            }
            HirType::Nullable(payload) => {
                let value = self.compile_json_to_nullable_field(json, payload)?;
                let absent = Self::typed_result_embeds_input_json(payload)
                    .then(|| self.compile_typed_input_absent(json, ty)).transpose()?;
                self.compile_destroy_typed_input_if_detached(json, payload, absent)?;
                Ok(value)
            }
            HirType::Nullish(payload) => {
                let (object, key) = self.compile_napi_optional_result_container(json)?;
                let value = self.compile_json_to_nullish_field(object, key, json, payload)?;
                self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
                    &[object.into()], "destroy_nullish_result_container")
                    .map_err(|error| error.to_string())?;
                let absent = Self::typed_result_embeds_input_json(payload)
                    .then(|| self.compile_typed_input_absent(json, ty)).transpose()?;
                self.compile_destroy_typed_input_if_detached(json, payload, absent)?;
                Ok(value)
            }
            HirType::Array(element) if **element == HirType::F64 => {
                let result = self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_json_to_number_array")
                            .unwrap(),
                        &[json.into()],
                        "dynamic_number_array_result",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| "thaw_json_to_number_array returned no value".to_string())?
                    .into_pointer_value();
                self.compile_check_json_host_error(result.into(), None)?;
                let wrapped = self.compile_array_wrap(result)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(wrapped.into())
            }
            HirType::Array(element) if dynamic_json_collection_element_supported(element) => {
                let value = self.compile_json_to_native_array(json, element)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(value)
            }
            HirType::Tuple(elements) => {
                let value = self.compile_json_to_native_tuple(json, elements)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(value)
            }
            HirType::Map(..) | HirType::Set(_) => {
                let value = self.compile_json_to_native_collection(json, ty)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(value)
            }
            HirType::Object(_) => {
                let value = self.compile_json_to_native_object(json, ty)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(value)
            },
            // A method that returns its own object (`res.on(..)` on a dynamic receiver).
            HirType::Recursive(key) => {
                let value = self.compile_recursive_from_json(json, key)?;
                self.compile_destroy_typed_input_if_detached(json, ty, None)?;
                Ok(value)
            }
            HirType::Promise(resolved) => {
                let promise = self
                    .builder
                    .build_call(
                        self.module.get_function("thaw_promise_new").unwrap(),
                        &[],
                        "dynamic_promise",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("thaw_promise_new returned no value")?
                    .into_pointer_value();
                let payload = if **resolved == HirType::Void {
                    self.compile_destroy_typed_input_if_detached(json, resolved, None)?;
                    self.context.ptr_type(AddressSpace::default()).const_null()
                } else {
                    let value = self.compile_typed_dynamic_result(json, resolved)?;
                    let slot = self.allocate_arena_cell(self.basic_type(resolved)?, "dynamic_promise_result")?;
                    self.builder
                        .build_store(slot, value)
                        .map_err(|error| error.to_string())?;
                    slot
                };
                self.builder
                    .build_call(
                        self.module.get_function("thaw_promise_resolve").unwrap(),
                        &[promise.into(), payload.into()],
                        "resolve_dynamic_promise",
                    )
                    .map_err(|error| error.to_string())?;
                Ok(promise.into())
            }
            // A `void`-returning dynamic call still marshals a JSON result
            // back across the boundary (there's no "no value" JSON
            // representation to special-case on the JS side), but the
            // caller has nothing to do with it: a `void`-declared
            // function's own return codegen discards whatever value its
            // return expression produced and emits a bare `build_return
            // (None)` regardless (see `compile_ignored_this_adapter` for
            // the same pattern), so any placeholder value is fine here.
            HirType::Void => {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_json_destroy").unwrap(),
                        &[json.into()],
                        "destroy_typed_dynamic_void",
                    )
                    .map_err(|error| error.to_string())?;
                Ok(self.context.i32_type().const_zero().into())
            }
            // A decoded JSON result that the declaration types as `JsValue`
            // (`Session.post(): Promise<JsValue>`): re-materialize it as a
            // live handle, the same way `retainDynamicJson` does: through the
            // origin-aware graph pair, so an ordinary `{timestamp}` / Symbol-
            // or Error-looking string keeps its type instead of being revived
            // from untyped legacy bytes.
            HirType::JsValue => {
                let text = self.builder.build_call(
                    self.module.get_function("thaw_json_graph_encode").unwrap(),
                    &[json.into()], "typed_dynamic_js_value_json",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic().unwrap();
                let text = self.compile_check_json_stringify_error(text)?;
                self.js_mark_handles_used();
                let result = self.js_retain_graph(text, "typed_dynamic_js_value_retain")?;
                let handle = self.builder.build_extract_value(result, 0, "typed_dynamic_js_value_handle")
                    .map_err(|error| error.to_string())?;
                let error = self.builder.build_extract_value(result, 1, "typed_dynamic_js_value_error")
                    .map_err(|error| error.to_string())?;
                self.builder.build_call(
                    self.module.get_function("thaw_cstring_destroy").unwrap(),
                    &[text.into()], "destroy_typed_dynamic_js_value_json",
                ).map_err(|error| error.to_string())?;
                self.builder.build_call(
                    self.module.get_function("thaw_json_destroy").unwrap(),
                    &[json.into()], "destroy_typed_dynamic_js_value_source",
                ).map_err(|error| error.to_string())?;
                self.builder.build_store(self.pending_exception().as_pointer_value(), error)
                    .map_err(|error| error.to_string())?;
                self.clear_pending_native_text()?;
                self.mark_pending_native_text(error)?;
                self.branch_on_pending_exception()?;
                Ok(handle)
            }
            other => Err(format!("typed dynamic return does not support {other:?} yet")),
        }
    }

}

impl<'ctx> HirCompiler<'ctx> {
    /// The JavaScript-facing error frame for a callback that threw, carrying the thrown value's
    /// typed payload (see `thaw_json_callback_error_tuple`) so a native `catch` further out
    /// receives the original number/boolean/bigint/owner rather than only its display text.
    fn compile_callback_error_with_tuple(
        &mut self,
        pending: PointerValue<'ctx>,
        name: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // An exception that came back from JavaScript is only a parked carrier: restore its complete
        // tuple (type tag, owner, native descriptor) before re-publishing it, or the next catch sees an empty one.
        self.compile_restore_parked_native_throw(pending)?;
        let pending = self.builder
            .build_load(self.context.ptr_type(AddressSpace::default()),
                self.pending_exception().as_pointer_value(), "callback_restored_exception")
            .map_err(|error| error.to_string())?.into_pointer_value();
        let load = |this: &Self, symbol: &str, ty: BasicTypeEnum<'ctx>, label: &str| {
            this.builder
                .build_load(ty, this.pending_exception_value(symbol).as_pointer_value(), label)
                .map_err(|error| error.to_string())
        };
        let tag = load(self, PENDING_EXCEPTION_VALUE_TAG_SYMBOL, self.context.i64_type().into(), "callback_thrown_tag")?;
        let number = load(self, PENDING_EXCEPTION_F64_SYMBOL, self.context.f64_type().into(), "callback_thrown_f64")?;
        let bigint = load(self, PENDING_EXCEPTION_I64_SYMBOL, self.context.i64_type().into(), "callback_thrown_i64")?;
        let boolean = load(self, PENDING_EXCEPTION_BOOL_SYMBOL, self.context.bool_type().into(), "callback_thrown_bool")?;
        let boolean = self.builder
            .build_int_z_extend(boolean.into_int_value(), self.context.i8_type(), "callback_thrown_bool_byte")
            .map_err(|error| error.to_string())?;
        let ptr_type = self.context.ptr_type(AddressSpace::default());
        let object = self.builder
            .build_load(ptr_type, self.pending_exception_object().as_pointer_value(), "callback_thrown_object")
            .map_err(|error| error.to_string())?;
        let native = self.builder
            .build_load(ptr_type, self.pending_exception_native().as_pointer_value(), "callback_thrown_native")
            .map_err(|error| error.to_string())?;
        let native_text = self.builder
            .build_load(ptr_type, self.pending_exception_native_text().as_pointer_value(), "callback_thrown_native_text")
            .map_err(|error| error.to_string())?;
        let aggregate = self.builder
            .build_load(ptr_type, self.pending_exception_aggregate_errors().as_pointer_value(), "callback_thrown_aggregate_errors")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_json_callback_error_tuple").unwrap(),
                &[pending.into(), tag.into(), number.into(), bigint.into(), boolean.into(),
                  object.into(), native.into(), native_text.into(), aggregate.into()],
                name,
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_json_callback_error_tuple returned no value".to_string())
    }
}
