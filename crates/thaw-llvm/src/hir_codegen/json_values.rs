impl<'ctx> HirCompiler<'ctx> {
    fn compile_decode_js_graph(
        &mut self,
        text: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_decode_graph(text, true)
    }

    /// Capture one already-retained thaw-js exception as an owned JSON value.
    /// The graph encoder preserves the original JS identity and never assimilates
    /// thrown promises or thenables.
    pub(super) fn compile_original_js_exception_handle(
        &mut self,
        handle: BasicValueEnum<'ctx>,
        consume_handle: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.js_mark_handles_used();
        self.tracks_owned_json_roots = true;
        // This API captures the exact JS value into an owned graph;
        // resolve_handle_graph_result would assimilate a thrown
        // Promise/thenable and change the exception itself.
        let captured = self.builder.build_call(
            self.module.get_function("thaw_tjs_capture_handle_graph_result").unwrap(),
            &[handle.into()], "capture_original_exception",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("exception capture returned no result")?.into_struct_value();
        // A caller can transfer one owned input handle here. The captured
        // graph already owns its independent transfer leases, so release the
        // input before either the success or error branch can unwind.
        if consume_handle {
            self.builder.build_call(
                self.module.get_function("thaw_tjs_release_handle").unwrap(),
                &[handle.into()], "release_captured_exception_handle",
            ).map_err(|error| error.to_string())?;
        }
        let wire = self.builder.build_extract_value(captured, 0, "exception_graph_wire")
            .map_err(|error| error.to_string())?;
        let error = self.builder.build_extract_value(captured, 1, "exception_capture_error")
            .map_err(|error| error.to_string())?.into_pointer_value();
        let failed = self.builder.build_is_not_null(error, "exception_capture_failed")
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let capture_failed = self.context.append_basic_block(function, "exception_capture_failed");
        let capture_ok = self.context.append_basic_block(function, "exception_capture_ok");
        self.builder.build_conditional_branch(failed, capture_failed, capture_ok)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(capture_failed);
        self.builder.build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.builder.build_store(
            self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
            self.context.i64_type().const_zero(),
        ).map_err(|error| error.to_string())?;
        self.builder.build_store(
            self.pending_exception_object().as_pointer_value(),
            self.context.ptr_type(AddressSpace::default()).const_null(),
        ).map_err(|error| error.to_string())?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        self.builder.build_unconditional_branch(capture_ok)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(capture_ok);
        // The capture ABI can fail to allocate its owned wire without also
        // allocating an error string. Do not pass a null NativeStr to the
        // graph decoder.
        let absent_wire = self.builder.build_is_null(
            wire.into_pointer_value(), "exception_capture_absent_wire",
        ).map_err(|error| error.to_string())?;
        let wire_missing = self.context.append_basic_block(function, "exception_capture_wire_missing");
        let wire_ready = self.context.append_basic_block(function, "exception_capture_wire_ready");
        self.builder.build_conditional_branch(absent_wire, wire_missing, wire_ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(wire_missing);
        self.compile_throw_type_error("Unable to capture original JavaScript exception")?;
        self.builder.position_at_end(wire_ready);
        // Decoding consumes all graph leases and destroys the owned
        // wire. The fresh Box then follows the same arena-owned
        // lifetime as caught aliases and Promise pending transfers.
        let decoded = self.compile_decode_js_graph(wire)?;
        let rooted = self.builder.build_call(
            self.module.get_function("thaw_json_track_arena_owned_root").unwrap(),
            &[decoded.into()], "root_original_exception",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("exception root returned no value")?;
        self.compile_check_json_host_error(rooted, None)
    }

    /// The live JS handle id of a thrown JSON box (`thaw_json_borrowed_handle_id`, 0 for
    /// plain Json). Stored in the tag-7 packet's i64 slot so the packet can be resolved on a
    /// thread whose tracked-root table does not contain the box (see host.rs
    /// `original_js_exception_with`).
    pub(super) fn compile_borrowed_handle_id(
        &mut self,
        value: BasicValueEnum<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.builder.build_call(
            self.module.get_function("thaw_json_borrowed_handle_id").unwrap(),
            &[value.into()], "pending_exception_handle_id",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("borrowed JSON handle returned no value".into())
    }

    /// Publish an owned original JS throw through the ordinary tagged
    /// pending channel. The capture helper owns the input when requested;
    /// this fresh JSON Box is then independently arena-rooted for catch,
    /// async-frame, and Promise handoff.
    pub(super) fn compile_throw_original_js_exception_handle(
        &mut self,
        handle: BasicValueEnum<'ctx>,
        consume_handle: bool,
    ) -> Result<(), String> {
        // Query before the capture below can consume the handle.
        let parked = self.builder.build_call(
            self.module.get_function("thaw_tjs_exception_native_token").unwrap(),
            &[handle.into()], "original_exception_native_token",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("exception native token returned no value")?.into_int_value();
        let original = self.compile_original_js_exception_handle(handle, consume_handle)?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), original)
            .map_err(|error| error.to_string())?;
        self.builder.build_store(self.pending_exception_object().as_pointer_value(), original)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        // The handle id is recorded before the tag-7 store, as the async throw path does.
        let handle_id = self.compile_borrowed_handle_id(original)?;
        self.builder.build_store(self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL).as_pointer_value(), handle_id)
            .map_err(|error| error.to_string())?;
        self.builder.build_store(
            self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
            self.context.i64_type().const_int(7, false),
        ).map_err(|error| error.to_string())?;
        let zeros: [(&str, BasicValueEnum<'ctx>); 2] = [
            (PENDING_EXCEPTION_F64_SYMBOL, self.context.f64_type().const_zero().into()),
            (PENDING_EXCEPTION_BOOL_SYMBOL, self.context.bool_type().const_zero().into()),
        ];
        for (symbol, zero) in zeros {
            self.builder.build_store(self.pending_exception_value(symbol).as_pointer_value(), zero)
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_store(
            self.pending_exception_aggregate_errors().as_pointer_value(),
            self.context.ptr_type(AddressSpace::default()).const_null(),
        ).map_err(|error| error.to_string())?;
        // A native throw that round-tripped through JavaScript gets its original value back.
        self.compile_apply_parked_native_throw(parked)?;
        self.branch_on_pending_exception()
    }

    fn compile_decode_graph(
        &mut self,
        text: BasicValueEnum<'ctx>,
        owned_text: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let decoded = self.builder.build_call(
            self.module.get_function("thaw_json_graph_decode").unwrap(),
            &[text.into()], "decode_js_graph",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("thaw-js graph decode returned no value")?;
        if owned_text {
            self.builder.build_call(self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[text.into()], "destroy_js_graph_text")
                .map_err(|error| error.to_string())?;
        }
        let status = self.builder.build_call(
            self.module.get_function("thaw_json_take_graph_error").unwrap(),
            &[], "js_graph_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("thaw-js graph status returned no value")?.into_int_value();
        let failed = self.builder.build_int_compare(
            inkwell::IntPredicate::NE, status, self.context.i8_type().const_zero(),
            "js_graph_failed",
        ).map_err(|error| error.to_string())?;
        let invalid = self.context.append_basic_block(self.current_function(), "js_graph_invalid");
        let valid = self.context.append_basic_block(self.current_function(), "js_graph_valid");
        self.builder.build_conditional_branch(failed, invalid, valid)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(invalid);
        self.builder.build_call(self.module.get_function("thaw_json_destroy").unwrap(),
            &[decoded.into()], "destroy_invalid_js_graph")
            .map_err(|error| error.to_string())?;
        self.compile_throw_type_error("Invalid JavaScript result graph")?;
        self.builder.position_at_end(valid);
        self.mark_fresh_owned_json_result(decoded)?;
        Ok(decoded)
    }
    /// A live thaw-js-backed Json operation can execute a getter or coercion.
    /// Consume its error immediately, while the owned result is still in
    /// scope, and use the same pending-exception channel as dynamic calls.
    fn compile_check_json_host_error(
        &mut self,
        result: BasicValueEnum<'ctx>,
        destroy_result: Option<&str>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let error = self.builder.build_call(
            self.module.get_function("thaw_json_take_host_error").unwrap(),
            &[], "json_host_error",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("host error query returned no value")?.into_pointer_value();
        let function = self.current_function();
        let failed = self.context.append_basic_block(function, "json_host_failed");
        let succeeded = self.context.append_basic_block(function, "json_host_succeeded");
        let has_error = self.builder.build_is_not_null(error, "json_host_has_error")
            .map_err(|error| error.to_string())?;
        self.builder.build_conditional_branch(has_error, failed, succeeded)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        if let Some(symbol) = destroy_result {
            self.builder.build_call(self.module.get_function(symbol).unwrap(),
                &[result.into()], "destroy_failed_json_host_result")
                .map_err(|error| error.to_string())?;
        }
        self.builder.build_store(self.pending_exception().as_pointer_value(), error)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.mark_pending_native_text(error)?;
        self.branch_on_pending_exception()?;
        self.builder.build_unconditional_branch(succeeded).map_err(|error| error.to_string())?;
        self.builder.position_at_end(succeeded);
        Ok(result)
    }

    /// `json.field`, via thaw-std's `thaw_json_get`.
    fn compile_json_get(
        &mut self,
        obj: &HirExpr,
        field: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let obj_val = self.compile_expr(obj)?;
        let key_global = self.intern_string(field, "jsonkey")
            .map_err(|e| e.to_string())?;
        let get_fn = self
            .module
            .get_function(if matches!(obj, HirExpr::Var(name) if name.starts_with("__thaw_json_wrap_obj_")) {
                "thaw_json_take"
            } else {
                "thaw_json_get"
            })
            .unwrap();
        let mut operands = vec![obj_val.into(), key_global.as_pointer_value().into()];
        // a plain field name gets a cache of where objects of one layout keep it
        let cached = get_fn.get_name().to_bytes() == b"thaw_json_get"
            && field.is_ascii()
            && field != "length"
            && !field.contains('\0')
            && !field.starts_with(|first: char| first.is_ascii_digit());
        let get_fn = if cached {
            let i64_type = self.context.i64_type();
            let cache = self.module.add_global(i64_type, None, "json_shape_cache");
            cache.set_initializer(&i64_type.const_zero());
            cache.set_linkage(Linkage::Private);
            operands.push(cache.as_pointer_value().into());
            self.module.get_function("thaw_json_get_cached").unwrap()
        } else {
            get_fn
        };
        let call = self
            .builder
            .build_call(get_fn, &operands, "json_get")
            .map_err(|e| e.to_string())?;
        let value = call.try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_json_get did not return a value".to_string())?;
        let value = self.compile_check_json_host_error(value, Some("thaw_json_destroy"))?;
        self.mark_fresh_owned_json_result(value)?;
        Ok(value)
    }

    fn compile_json_key(
        &mut self,
        obj: &HirExpr,
        key: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let obj = self.compile_expr(obj)?;
        let key = self.compile_expr(key)?;
        self.compile_guard_json_nullish_access(obj, key.into_pointer_value(), false)?;
        let value = self.builder
            .build_call(
                self.module.get_function("thaw_json_get").unwrap(),
                &[obj.into(), key.into()],
                "json_key",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_json_get did not return a value".to_string())?;
        let value = self.compile_check_json_host_error(value, Some("thaw_json_destroy"))?;
        self.mark_fresh_owned_json_result(value)?;
        Ok(value)
    }

    fn compile_json_set(
        &mut self,
        object: &HirExpr,
        key: &HirExpr,
        value: &HirExpr,
        element: &HirType,
        preserve_undefined: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let owned = matches!(object, HirExpr::Var(name) if name.starts_with("__thaw_json_wrap_obj_"));
        let object_expr = object;
        let object = self.compile_expr(object)?;
        let key_expr = key;
        let key = self.compile_expr(key)?;
        let result = self.compile_expr(value)?;
        if !owned {
            // PutValue happens after RHS evaluation. A nullish reference
            // fails here, before frozen/sealed state or the native write.
            self.compile_guard_json_nullish_access(object, key.into_pointer_value(), true)?;
            // `owned` means this write is populating a brand-new object
            // literal still under construction (never observable/frozen
            // yet) -- only a write through an existing binding needs the
            // freeze/seal guard.
            let name = match key_expr {
                HirExpr::Lit(HirLit::Str(name)) => Some(name.as_str()),
                _ => None,
            };
            // A write into an index-signature instance's store names the instance's class in its errors.
            let owner = match object_expr {
                HirExpr::PropAccess(_, HirType::Object(fields), field) if field == "__thaw_private_index" => fields
                    .first()
                    .and_then(|(marker, _)| marker.strip_prefix("__thaw_class_identity_\u{1e}"))
                    .and_then(|chain| chain.split('\u{1f}').next())
                    .map(|class| {
                        class
                            .strip_prefix("__thawmod")
                            .and_then(|rest| rest.split_once('_'))
                            .map_or(class, |(_, name)| name)
                            .to_string()
                    }),
                _ => None,
            };
            self.compile_guard_json_write(object, key.into_pointer_value(), name, owner.as_deref())?;
        }
        self.compile_json_object_set_native_with_undefined(
            object,
            key.into_pointer_value(),
            result,
            element,
            preserve_undefined,
            owned,
        )?;
        Ok(result)
    }

    /// `Object.freeze` blocks every write to an existing binding;
    /// `Object.seal`/`preventExtensions` (without `freeze`) block only
    /// *adding* a genuinely new key -- updating an existing key stays
    /// allowed. Mirrors `HirExpr::PropAssign`'s equivalent guard for a
    /// statically `Object`-typed receiver, but also needs a `thaw_json_
    /// has_own` presence check first, since a `Json` write can add a key
    /// a compiled `Object`'s fixed layout never could. See
    /// `thaw_object_state`'s query encoding (0 extensible, 2 frozen) in
    /// `thaw-runtime/src/runtime/native_values/objects.rs`.
    fn compile_guard_json_write(
        &mut self,
        object: BasicValueEnum<'ctx>,
        key: PointerValue<'ctx>,
        key_name: Option<&str>,
        owner: Option<&str>,
    ) -> Result<(), String> {
        if !object.is_pointer_value() {
            return Ok(());
        }
        let object_state = self.module.get_function("thaw_object_state").unwrap();
        let state_key = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_state_key").unwrap(),
                &[object.into()],
                "json_write_state_key",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("JSON state key returned no value")?;
        let function = self.current_function();
        let check_extensible = self
            .context
            .append_basic_block(function, "json_write_check_extensible");
        let check_has_own = self
            .context
            .append_basic_block(function, "json_write_check_has_own");
        let frozen_blocked = self.context.append_basic_block(function, "json_write_frozen");
        let extension_blocked = self
            .context
            .append_basic_block(function, "json_write_not_extensible");
        let allowed = self.context.append_basic_block(function, "json_write_allowed");

        let frozen = self
            .builder
            .build_call(
                object_state,
                &[state_key.into(), self.context.i8_type().const_int(2, false).into()],
                "json_write_is_frozen",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_object_state returned no value")?
            .into_int_value();
        self.builder
            .build_conditional_branch(frozen, frozen_blocked, check_extensible)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(check_extensible);
        let extensible = self
            .builder
            .build_call(
                object_state,
                &[state_key.into(), self.context.i8_type().const_zero().into()],
                "json_write_is_extensible",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_object_state returned no value")?
            .into_int_value();
        self.builder
            .build_conditional_branch(extensible, allowed, check_has_own)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(check_has_own);
        let has_own = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_has_own").unwrap(),
                &[object.into(), key.into()],
                "json_write_has_own",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_has_own returned no value")?
            .into_int_value();
        let has_own = self
            .builder
            .build_int_compare(
                IntPredicate::NE,
                has_own,
                self.context.i8_type().const_zero(),
                "json_write_has_own_bool",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_conditional_branch(has_own, allowed, extension_blocked)
            .map_err(|error| error.to_string())?;

        // Node's wording names the class and the property; the text is built at run time from the key.
        let blocked_message = |this: &mut Self, kind: inkwell::values::IntValue<'ctx>| -> Result<PointerValue<'ctx>, String> {
            let owner_text = this
                .intern_string(owner.unwrap_or("Object"), "blocked_write_owner")
                .map_err(|error| error.to_string())?;
            Ok(this
                .builder
                .build_call(
                    this.module.get_function("thaw_json_write_blocked_message").unwrap(),
                    &[
                        kind.into(),
                        owner_text.as_pointer_value().into(),
                        key.into(),
                    ],
                    "blocked_write_message",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("blocked write message returned no value")?
                .into_pointer_value())
        };
        self.builder.position_at_end(frozen_blocked);
        if owner.is_some() {
            // A frozen object rejects a new key as an addition and an existing key as a read-only assignment.
            let present = self
                .builder
                .build_call(
                    self.module.get_function("thaw_json_has_own").unwrap(),
                    &[object.into(), key.into()],
                    "blocked_write_has_own",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_json_has_own returned no value")?
                .into_int_value();
            let present = self
                .builder
                .build_int_compare(IntPredicate::NE, present, self.context.i8_type().const_zero(), "blocked_write_present")
                .map_err(|error| error.to_string())?;
            let kind = self
                .builder
                .build_select(
                    present,
                    self.context.i8_type().const_zero(),
                    self.context.i8_type().const_int(1, false),
                    "blocked_write_kind",
                )
                .map_err(|error| error.to_string())?
                .into_int_value();
            let message = blocked_message(self, kind)?;
            self.compile_throw_builtin_error_with("TypeError", message)?;
        } else {
        match key_name {
            Some(name) => self.compile_throw_type_error(&format!(
                "Cannot assign to read only property '{name}' of object '#<Object>'"
            ))?,
            None => self.compile_throw_type_error("Cannot assign to read only property of object")?,
        }
        }

        self.builder.position_at_end(extension_blocked);
        if owner.is_some() {
            let message = blocked_message(self, self.context.i8_type().const_int(1, false))?;
            self.compile_throw_builtin_error_with("TypeError", message)?;
        } else {
            self.compile_throw_type_error("Cannot add property, object is not extensible")?;
        }

        self.builder.position_at_end(allowed);
        Ok(())
    }

    fn compile_json_delete(
        &mut self,
        object: &HirExpr,
        key: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let object = self.compile_expr(object)?;
        let key = self.compile_expr(key)?;
        self.compile_guard_json_non_nullish(object, "Cannot convert undefined or null to object")?;
        let deleted = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_object_delete").unwrap(),
                &[object.into(), key.into()],
                "json_delete_u8",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_object_delete did not return a value")?
            .into_int_value();
        self.compile_check_json_host_error(deleted.into(), None)?;
        let succeeded = self.builder
            .build_int_compare(
                inkwell::IntPredicate::NE,
                deleted,
                self.context.i8_type().const_zero(),
                "json_delete",
            )
            .map_err(|error| error.to_string())?;
        let function = self.current_function();
        let failed = self.context.append_basic_block(function, "json_delete_failed");
        let allowed = self.context.append_basic_block(function, "json_delete_allowed");
        self.builder.build_conditional_branch(succeeded, allowed, failed)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed);
        self.compile_throw_type_error("Cannot delete property")?;
        self.builder.position_at_end(allowed);
        Ok(succeeded.into())
    }

    fn compile_json_object_lit(
        &mut self,
        fields: &[(String, HirExpr)],
        element: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let object = self
            .builder
            .build_call(
                self.module.get_function("thaw_json_object_new").unwrap(),
                &[],
                "dictionary",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_object_new did not return a value")?;
        for (name, expression) in fields {
            let value = self.compile_expr(expression)?;
            let key = self.intern_string(name, "dictionary_key")
                .map_err(|error| error.to_string())?;
            self.compile_json_object_set_native(
                object,
                key.as_pointer_value(),
                value,
                element,
            )?;
        }
        self.mark_fresh_owned_json_result(object)?;
        Ok(object)
    }

    /// `json[index]`, via thaw-std's `thaw_json_index`.
    fn compile_json_index(
        &mut self,
        obj: &HirExpr,
        index: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let obj_val = self.compile_expr(obj)?;
        let idx_val = self.compile_expr(index)?.into_float_value();
        // no key text unless the receiver is `null`/`undefined` (the runtime makes its own for an object)
        self.compile_guard_json_non_nullish_with(obj_val, "", Some((idx_val.into(), false)))?;
        let key = self.context.ptr_type(inkwell::AddressSpace::default()).const_null();
        let index_fn = self.module.get_function("thaw_json_index").unwrap();
        let call = self
            .builder
            .build_call(
                index_fn,
                &[obj_val.into(), idx_val.into(), key.into()],
                "json_index",
            )
            .map_err(|e| e.to_string())?;
        let value = call.try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_json_index did not return a value".to_string())?;
        let value = self.compile_check_json_host_error(value, Some("thaw_json_destroy"))?;
        self.mark_fresh_owned_json_result(value)?;
        Ok(value)
    }

    fn compile_json_index_set(
        &mut self,
        object: &HirExpr,
        index: &HirExpr,
        value: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let object = self.compile_expr(object)?;
        let index = self.compile_expr(index)?.into_float_value();
        let key = self
            .builder
            .build_call(
                self.module.get_function("thaw_number_to_string").unwrap(),
                &[index.into()],
                "json_set_key",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_number_to_string returned no value")?;
        let value = self.compile_expr(value)?;
        self.compile_guard_json_nullish_access(object, key.into_pointer_value(), true)?;
        self.compile_guard_json_write(object, key.into_pointer_value(), None, None)?;
        let result = self.builder
            .build_call(
                self.module.get_function("thaw_json_index_set").unwrap(),
                &[object.into(), index.into(), key.into(), value.into()],
                "json_index_set",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| "thaw_json_index_set did not return a value".to_string())?;
        self.compile_check_json_host_error(result, None)
    }

    /// `Number(json)`/`String(json)`/`Boolean(json)`.
    fn compile_json_as(
        &mut self,
        inner: &HirExpr,
        fn_name: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        // A local frame lets this consumer see the fresh producer inside `inner` even when no
        // statement-level discard frame is active (e.g. in a lambda body).
        self.begin_owned_json_discard_frame();
        let val = self.compile_expr(inner)?;
        let function = self.module.get_function(fn_name).unwrap();
        let call = self
            .builder
            .build_call(function, &[val.into()], "json_as")
            .map_err(|e| e.to_string())?;
        let value = call.try_as_basic_value()
            .basic()
            .ok_or_else(|| format!("`{fn_name}` did not return a value"))?;
        if fn_name == "thaw_json_as_number" {
            // The scalar does not alias the box; release a fresh producer result.
            self.release_fresh_owned_json_operand(val)?;
        }
        self.owned_json_discard_frames.pop();
        let owned = fn_name == "thaw_json_as_string";
        let value = self.compile_check_json_host_error(value, owned.then_some("thaw_cstring_destroy"))?;
        if owned { self.adopt_owned_string(value) } else { Ok(value) }
    }

    /// `Boolean(json)`. Separate from `compile_json_as`: `thaw_json_as_bool`
    /// returns `i8` (0/1), not `i1`, so the result needs converting to
    /// match how `HirType::Bool` is represented everywhere else.
    fn compile_json_as_bool(&mut self, inner: &HirExpr) -> Result<BasicValueEnum<'ctx>, String> {
        self.begin_owned_json_discard_frame();
        let val = self.compile_expr(inner)?;
        let function = self.module.get_function("thaw_json_as_bool").unwrap();
        let call = self
            .builder
            .build_call(function, &[val.into()], "json_as_bool_u8")
            .map_err(|e| e.to_string())?;
        let u8_val = call
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_json_as_bool did not return a value")?
            .into_int_value();
        self.release_fresh_owned_json_operand(val)?;
        self.owned_json_discard_frames.pop();
        self.compile_check_json_host_error(u8_val.into(), None)?;
        let zero = self.context.i8_type().const_int(0, false);
        self.builder
            .build_int_compare(inkwell::IntPredicate::NE, u8_val, zero, "json_as_bool")
            .map(Into::into)
            .map_err(|e| e.to_string())
    }

}
