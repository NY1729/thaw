impl<'ctx> HirCompiler<'ctx> {
    fn register_string_literal(&self, pointer: PointerValue<'ctx>, bytes: &[u8]) -> Result<BasicValueEnum<'ctx>, String> {
        if !bytes.contains(&0) { return Ok(pointer.into()); }
        self.builder.build_call(
            self.module.get_function("thaw_string_register_literal").unwrap(),
            &[pointer.into(), self.context.i64_type().const_int(bytes.len() as u64, false).into()],
            "native_string_literal",
        ).map_err(|error| error.to_string())?;
        Ok(pointer.into())
    }

    fn compile_raw_string_literal(&self, bytes: &[u8]) -> Result<BasicValueEnum<'ctx>, String> {
        let array = self.context.const_string(bytes, true);
        let global = self.module.add_global(array.get_type(), None, "strlit_bytes");
        global.set_initializer(&array);
        global.set_constant(true);
        let zero = self.context.i32_type().const_zero();
        let pointer = unsafe {
            self.builder.build_in_bounds_gep(array.get_type(), global.as_pointer_value(), &[zero, zero], "strlit_bytes_ptr")
        }.map_err(|error| error.to_string())?;
        self.register_string_literal(pointer, bytes)
    }
    fn current_function(&self) -> FunctionValue<'ctx> {
        self.builder
            .get_insert_block()
            .and_then(|bb| bb.get_parent())
            .expect("builder must be positioned inside a function")
    }

    /// Raises a synthetic `TypeError` from codegen itself (no matching
    /// user `throw` statement) through the same tagged-string exception
    /// channel `new TypeError(message)` uses (`docs/design/
    /// exceptions.md`), so `catch`/`.message`/`instanceof TypeError`
    /// all see it exactly as they would a real `throw`. Terminates the
    /// current block -- the caller must not fall through afterward.
    fn compile_throw_type_error(&mut self, message: &str) -> Result<(), String> {
        self.compile_throw_builtin_error("TypeError", message)
    }

    /// Throws a `RangeError` when `overflow` (an `i1`) is set; control continues otherwise.
    fn compile_bigint_overflow_guard(&mut self, overflow: IntValue<'ctx>) -> Result<(), String> {
        let function = self.current_function();
        let error_bb = self.context.append_basic_block(function, "bigint_overflow_error");
        let continue_bb = self.context.append_basic_block(function, "bigint_overflow_ok");
        self.builder.build_conditional_branch(overflow, error_bb, continue_bb)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(error_bb);
        self.compile_throw_builtin_error(
            "RangeError",
            "Maximum BigInt size exceeded (native bigint is limited to 64 bits)",
        )?;
        self.builder.position_at_end(continue_bb);
        Ok(())
    }

    fn compile_throw_builtin_error(&mut self, kind: &str, message: &str) -> Result<(), String> {
        let message = self.intern_string(message, "synthetic_error_message")
            .map_err(|error| error.to_string())?
            .as_pointer_value();
        self.compile_throw_builtin_error_with(kind, message)
    }

    /// Records a synthetic error in the pending-exception globals and returns its frame.
    fn emit_synthetic_error_stores(
        &mut self,
        name: PointerValue<'ctx>,
        message: PointerValue<'ctx>,
    ) -> Result<PointerValue<'ctx>, String> {
        let value = self.builder.build_call(
            self.module.get_function("thaw_error_frame").unwrap(),
            &[name.into(), message.into()],
            "synthetic_error_frame",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("thaw_error_frame returned no value")?.into_pointer_value();
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), value)
            .map_err(|error| error.to_string())?;
        self.clear_pending_native_text()?;
        self.builder
            .build_store(self.pending_exception_native_text().as_pointer_value(), value)
            .map_err(|error| error.to_string())?;
        // A synthetic error has no typed thrown scalar or object. Clearing
        // these shared channels prevents a previous catch from leaking into
        // this TypeError's own catch or Promise rejection.
        self.builder.build_store(
            self.pending_exception_object().as_pointer_value(),
            self.context.ptr_type(AddressSpace::default()).const_null(),
        ).map_err(|error| error.to_string())?;
        let zeros: [(&str, BasicValueEnum<'ctx>); 4] = [
            (PENDING_EXCEPTION_VALUE_TAG_SYMBOL, self.context.i64_type().const_zero().into()),
            (PENDING_EXCEPTION_F64_SYMBOL, self.context.f64_type().const_zero().into()),
            (PENDING_EXCEPTION_I64_SYMBOL, self.context.i64_type().const_zero().into()),
            (PENDING_EXCEPTION_BOOL_SYMBOL, self.context.bool_type().const_zero().into()),
        ];
        for (symbol, zero) in zeros {
            self.builder.build_store(self.pending_exception_value(symbol).as_pointer_value(), zero)
                .map_err(|error| error.to_string())?;
        }
        Ok(value)
    }

    /// The straight-line "record a synthetic error" stores, emitted once per module as a private
    /// function `(name, message) -> frame` instead of inline at every throw site.
    fn synthetic_error_setter(&mut self) -> Result<FunctionValue<'ctx>, String> {
        const SYMBOL: &str = "thaw_set_synthetic_error";
        if let Some(function) = self.module.get_function(SYMBOL) {
            return Ok(function);
        }
        let ptr = self.context.ptr_type(AddressSpace::default());
        let function = self.module.add_function(
            SYMBOL,
            ptr.fn_type(&[ptr.into(), ptr.into()], false),
            Some(inkwell::module::Linkage::Internal),
        );
        let saved = self.builder.get_insert_block();
        let entry = self.context.append_basic_block(function, "entry");
        self.builder.position_at_end(entry);
        let name = function.get_nth_param(0).unwrap().into_pointer_value();
        let message = function.get_nth_param(1).unwrap().into_pointer_value();
        let value = self.emit_synthetic_error_stores(name, message)?;
        self.builder
            .build_return(Some(&value))
            .map_err(|error| error.to_string())?;
        if let Some(saved) = saved {
            self.builder.position_at_end(saved);
        }
        Ok(function)
    }

    /// Throws `kind` with a message computed at run time (a NUL-terminated string pointer).
    fn compile_throw_builtin_error_with(
        &mut self,
        kind: &str,
        message: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let name = self.intern_string(kind, "synthetic_error_name")
            .map_err(|error| error.to_string())?
            .as_pointer_value();
        let value = if self.share_error_setter {
            let setter = self.synthetic_error_setter()?;
            self.builder
                .build_call(setter, &[name.into(), message.into()], "synthetic_error_frame")
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("synthetic error setter returned no value")?
                .into_pointer_value()
        } else {
            self.emit_synthetic_error_stores(name, message)?
        };
        if let Some(catch) = self.catch_stack.last().cloned() {
            self.emit_stack_promise_cleanup_except(&catch.promise_boundary)?;
            self.builder.build_unconditional_branch(catch.target)
                .map_err(|error| error.to_string())?;
        } else if let Some(completion) = self.active_async_completion {
            self.reject_promise_with_pending_exception(completion, value, "reject_synthetic_error")?;
            self.builder.build_store(
                self.pending_exception().as_pointer_value(),
                self.context.ptr_type(AddressSpace::default()).const_null(),
            ).map_err(|error| error.to_string())?;
            self.clear_pending_native_text()?;
            self.emit_stack_promise_cleanup()?;
            if self.current_function().get_type().get_return_type().is_some() {
                self.builder.build_return(Some(&completion)).map_err(|error| error.to_string())?;
            } else {
                self.builder.build_return(None).map_err(|error| error.to_string())?;
            }
        } else {
            self.build_default_return()?;
        }
        Ok(())
    }

    fn compile_expr(&mut self, expr: &HirExpr) -> Result<BasicValueEnum<'ctx>, String> {
        match expr {
            HirExpr::Lit(HirLit::F64(n)) => Ok(self.context.f64_type().const_float(*n).into()),
            HirExpr::Lit(HirLit::I64(n)) => {
                Ok(self.context.i64_type().const_int(*n as u64, true).into())
            }
            HirExpr::Lit(HirLit::BigInt(text)) => self.compile_bigint_literal(text),
            HirExpr::Lit(HirLit::Bool(b)) => {
                Ok(self.context.bool_type().const_int(*b as u64, false).into())
            }
            HirExpr::Lit(HirLit::Undefined | HirLit::ArrayHole) => {
                Ok(self.context.bool_type().const_zero().into())
            }
            HirExpr::Lit(HirLit::Null) => Ok(self.context.bool_type().const_int(1, false).into()),
            HirExpr::Lit(HirLit::Str(s)) => {
                if s.as_bytes().contains(&0) { return self.compile_raw_string_literal(s.as_bytes()); }
                let global = self.intern_string(s, "strlit")
                    .map_err(|e| e.to_string())?;
                self.register_string_literal(global.as_pointer_value(), s.as_bytes())
            }
            HirExpr::Lit(HirLit::Wtf8(bytes)) => {
                // WTF-8 bytes may be invalid UTF-8 (a lone surrogate), so
                // `build_global_string_ptr(&str)` can't be used -- build the
                // NUL-terminated `[N x i8]` global directly and GEP to its
                // first byte.
                self.compile_raw_string_literal(bytes)
            }

            HirExpr::Var(name) => {
                let (ptr, ty) = *self
                    .variables
                    .get(name)
                    .ok_or_else(|| format!("unknown variable `{name}`"))?;
                // A read can leave an alias of the string: the loop-local
                // append buffer is no longer exclusively the variable's.
                if let Some(state) = self.string_append_states.get(&ptr).copied() {
                    self.builder
                        .build_store(state, self.context.i64_type().const_zero())
                        .map_err(|e| e.to_string())?;
                }
                self.builder
                    .build_load(ty, ptr, name)
                    .map_err(|e| e.to_string())
            }
            HirExpr::NonArrowThis { payload, declared, access } => {
                let Some(HirType::NonArrowReceiver(_)) = self.expr_hir_type(payload) else {
                    return self.compile_expr(payload);
                };
                let receiver = self.compile_expr(payload)?.into_pointer_value();
                let words = self.context.ptr_type(AddressSpace::default());
                let words = self.builder.build_pointer_cast(receiver, words, "non_arrow_receiver_words")
                    .map_err(|error| error.to_string())?;
                let zero = self.context.i64_type().const_zero();
                let one = self.context.i64_type().const_int(1, false);
                let kind_ptr = unsafe { self.builder.build_in_bounds_gep(self.context.i64_type(), words, &[zero], "non_arrow_receiver_kind_ptr") }
                    .map_err(|error| error.to_string())?;
                let word_ptr = unsafe { self.builder.build_in_bounds_gep(self.context.i64_type(), words, &[one], "non_arrow_receiver_word_ptr") }
                    .map_err(|error| error.to_string())?;
                let kind = self.builder.build_load(self.context.i64_type(), kind_ptr, "non_arrow_receiver_kind")
                    .map_err(|error| error.to_string())?.into_int_value();
                let kind = self.builder.build_int_truncate(kind, self.context.i8_type(), "non_arrow_receiver_kind_i8")
                    .map_err(|error| error.to_string())?;
                let word = self.builder.build_load(self.context.i64_type(), word_ptr, "non_arrow_receiver_word")
                    .map_err(|error| error.to_string())?.into_int_value();
                match access {
                    NonArrowThisAccess::Value =>
                        self.compile_non_arrow_json_value(self.current_function(), kind, word).map(Into::into),
                    NonArrowThisAccess::TypedValue =>
                        self.compile_non_arrow_receiver_value(self.current_function(), declared, kind, word, None),
                    NonArrowThisAccess::Read(field) =>
                        self.compile_non_arrow_receiver_value(self.current_function(), declared, kind, word,
                            Some((field.as_str(), false))),
                    NonArrowThisAccess::Write(field) =>
                        self.compile_non_arrow_receiver_value(self.current_function(), declared, kind, word,
                            Some((field.as_str(), true))),
                }
            }
            HirExpr::NonArrowReceiverPack { value, .. } => {
                let actual = self.expr_hir_type(value)
                    .ok_or("packed receiver value is missing its HIR type")?;
                let value = self.compile_expr(value)?;
                let (kind, word) = self.compile_receiver_parts(value, &actual)?;
                self.tracks_owned_json_roots = true;
                let payload = self.builder.build_call(
                    self.module.get_function("thaw_non_arrow_receiver_new").unwrap(),
                    &[kind.into(), word.into()], "non_arrow_receiver_payload",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("receiver payload helper returned no value")?;
                self.compile_check_json_host_error(payload, None)
            }

            HirExpr::Assign(name, value) => {
                if let Some(result) = self.compile_owned_string_append(name, value)? {
                    return Ok(result);
                }
                let (ptr, _ty) = *self
                    .variables
                    .get(name)
                    .ok_or_else(|| format!("assignment to undeclared variable `{name}`"))?;
                let hir_ty = self.variable_hir_types.get(name).cloned();
                if let Some(ty @ HirType::Promise(_)) = hir_ty {
                    if let Some(owner) = self.async_frame_slot_owners.get(&ptr).copied() {
                        let val = self.compile_and_store_arena_promise_expression(owner, ptr, &ty, value)?;
                        return Ok(val);
                    } else if self.arena_variables.contains(name) {
                        let val = self.compile_and_store_arena_promise_expression(ptr, ptr, &ty, value)?;
                        return Ok(val);
                    } else if self.stack_promise_slots.contains_key(&ptr) {
                        let val = self.compile_and_store_stack_promise_expression(ptr, value)?;
                        return Ok(val);
                    }
                }
                let val = self.compile_expr_named(name, value)?;
                // Compiling the value can promote the variable to an arena cell (a closure
                // inside it captured the variable), so look the slot up again.
                let ptr = self.variables.get(name).map(|(cell, _)| *cell).unwrap_or(ptr);
                self.builder.build_store(ptr, val).map_err(|e| e.to_string())?;
                // A named binding now owns the produced Json value. Revoke
                // its whole-statement discard candidate even when pure HIR
                // wrappers (TypedClosure/EvalThen/Block) return this same SSA.
                self.revoke_fresh_owned_json_result(val)?;
                if let Some((catch_slot, _, _, valid_slot, _)) = self.catch_native_text.get(name) {
                    if *catch_slot == ptr {
                        self.builder.build_store(*valid_slot,
                            self.context.bool_type().const_zero())
                            .map_err(|e| e.to_string())?;
                    }
                }
                Ok(val)
            }
            HirExpr::PostfixUpdate(name, op) => {
                let (pointer, ty) = *self
                    .variables
                    .get(name)
                    .ok_or_else(|| format!("update of undeclared variable `{name}`"))?;
                let old = self
                    .builder
                    .build_load(ty, pointer, "postfix_old")
                    .map_err(|error| error.to_string())?
                    .into_float_value();
                let one = self.context.f64_type().const_float(1.0);
                let updated = match op {
                    BinOp::Add => self.builder.build_float_add(old, one, "postfix_increment"),
                    BinOp::Sub => self.builder.build_float_sub(old, one, "postfix_decrement"),
                    _ => unreachable!("postfix update only carries add/subtract"),
                }
                .map_err(|error| error.to_string())?;
                self.builder
                    .build_store(pointer, updated)
                    .map_err(|error| error.to_string())?;
                Ok(old.into())
            }

            HirExpr::OptionalSome(value, payload) => {
                self.compile_optional(value.as_ref(), payload, true)
            }
            HirExpr::OptionalNone(payload) => self.compile_optional_none(payload),
            HirExpr::OptionalIsNone(value, _) => {
                let optional = self.compile_expr(value)?.into_struct_value();
                let present = self
                    .builder
                    .build_extract_value(optional, 0, "optional_present")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                self.builder
                    .build_not(present, "optional_is_none")
                    .map(Into::into)
                    .map_err(|error| error.to_string())
            }
            HirExpr::OptionalValue(value, _) => {
                let optional = self.compile_expr(value)?.into_struct_value();
                self.builder
                    .build_extract_value(optional, 1, "optional_value")
                    .map_err(|error| error.to_string())
            }
            HirExpr::NullableSome(value, payload) => {
                self.compile_optional(value.as_ref(), payload, true)
            }
            HirExpr::NullableNone(payload) => self.compile_optional_none(payload),
            HirExpr::NullableIsNone(value, _) => {
                let nullable = self.compile_expr(value)?.into_struct_value();
                let present = self
                    .builder
                    .build_extract_value(nullable, 0, "nullable_present")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                self.builder
                    .build_not(present, "nullable_is_none")
                    .map(Into::into)
                    .map_err(|error| error.to_string())
            }
            HirExpr::NullableValue(value, _) => {
                let nullable = self.compile_expr(value)?.into_struct_value();
                self.builder
                    .build_extract_value(nullable, 1, "nullable_value")
                    .map_err(|error| error.to_string())
            }
            HirExpr::NullishSome(value, payload) => {
                let value = self.compile_expr(value)?;
                self.build_nullish_value(value, payload, 0)
            }
            HirExpr::NullishNull(payload) => self.compile_nullish_none(payload, 1),
            HirExpr::NullishUndefined(payload) => self.compile_nullish_none(payload, 2),
            HirExpr::NullishIsNull(value, _) => self.compile_nullish_tag_test(value, 1),
            HirExpr::NullishIsUndefined(value, _) => self.compile_nullish_tag_test(value, 2),
            HirExpr::NullishIsNone(value, _) => {
                let nullish = self.compile_expr(value)?.into_struct_value();
                let tag = self
                    .builder
                    .build_extract_value(nullish, 0, "nullish_tag")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                self.builder
                    .build_int_compare(
                        IntPredicate::NE,
                        tag,
                        self.context.i8_type().const_zero(),
                        "nullish_is_none",
                    )
                    .map(Into::into)
                    .map_err(|error| error.to_string())
            }
            HirExpr::UnionInject(value, index, elements) => {
                let value = self.compile_expr(value)?;
                self.build_union_value(value, *index, elements)
            }
            HirExpr::UnionTag(value, _) => {
                let union = self.compile_expr(value)?.into_struct_value();
                let tag = self
                    .builder
                    .build_extract_value(union, 0, "union_tag")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                self.builder
                    .build_unsigned_int_to_float(tag, self.context.f64_type(), "union_tag_number")
                    .map(Into::into)
                    .map_err(|error| error.to_string())
            }
            HirExpr::UnionValue(value, index, elements) => {
                let member = elements
                    .get(*index)
                    .ok_or_else(|| format!("union member index {index} is out of bounds"))?;
                let union = self.compile_expr(value)?.into_struct_value();
                let payload = self
                    .builder
                    .build_extract_value(union, 1, "union_payload")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                self.unpack_union_payload(payload, member)
            }
            HirExpr::UnionMemberIsEqual(union, member, index, elements) => {
                self.compile_union_member_equality(union, member, *index, elements)
            }
            HirExpr::UnionIsEqual(left, right, elements) => {
                self.compile_union_equality(left, right, elements)
            }
            HirExpr::NullishValue(value, _) => {
                let nullish = self.compile_expr(value)?.into_struct_value();
                self.builder
                    .build_extract_value(nullish, 1, "nullish_value")
                    .map_err(|error| error.to_string())
            }

            HirExpr::BinOp(op, lhs, rhs) => self.compile_binop(*op, lhs, rhs),
            HirExpr::Conditional(test, _, alternate, ty)
                if !self.live_add_branch
                    && matches!(test.as_ref(), HirExpr::Call(callee, _)
                        if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_live_add_guard")) =>
            {
                // No live JS handle can exist, so the engine `+` branch is dead: compile only the native one.
                let _ = ty;
                self.compile_expr(alternate)
            }
            HirExpr::Conditional(test, consequent, alternate, ty) => {
                self.compile_conditional_value(test, consequent, alternate, ty)
            }

            HirExpr::EvalThen(first, second) => {
                if self.promise_expression_needs_discard(first) {
                    self.compile_and_discard_promise_expression(first)?;
                } else {
                    self.compile_expr(first)?;
                }
                self.compile_expr(second)
            }
            HirExpr::Call(callee, args) => self.compile_call(callee, args),
            HirExpr::FunctionCallWithThis(callee, this_arg, args, params, ret) => {
                self.compile_function_call_with_this(callee, this_arg, args, params, ret)
            }
            HirExpr::FunctionBindThis(callee, this_arg, args, params, ret) => {
                self.compile_function_bind_this(callee, this_arg, args, params, ret)
            }
            HirExpr::PromiseAll(args, element) => self.compile_promise_all(args, element),
            HirExpr::PromiseAllArray(array, element) => {
                self.compile_promise_all_array(array, element)
            }
            HirExpr::PromiseAllTuple(args, elements) => {
                self.compile_promise_all_tuple(args, elements)
            }
            HirExpr::PromiseRace(args, _) => self.compile_promise_race(args),
            HirExpr::PromiseRaceArray(array, _) => self.compile_promise_race_array(array),
            HirExpr::PromiseAny(args, _) => self.compile_promise_any(args),
            HirExpr::PromiseAnyArray(array, _) => self.compile_promise_any_array(array),
            HirExpr::PromiseAllSettled(args, element) => {
                self.compile_promise_all_settled(args, element)
            }
            HirExpr::PromiseAllSettledArray(array, element) => {
                self.compile_promise_all_settled_array(array, element)
            }
            HirExpr::Lambda(captures, params, ret, body) => {
                self.compile_lambda(captures, params, ret, body)
            }
            HirExpr::RecursiveClosure(name, ty, closure) => {
                self.compile_recursive_closure(name, ty, closure)
            }
            HirExpr::TypedClosure(_, closure) | HirExpr::NonArrowFunction(closure) => self.compile_expr(closure),
            HirExpr::FunctionRef(name, params, ret) => {
                let closure = self.compile_function_ref(name, params, ret)?;
                let kind = if self.frame_async_functions.contains_key(name.as_str()) {
                    'a'
                } else {
                    named_function_kind(ret, &HirExpr::Lit(HirLit::I64(0)))
                };
                self.compile_register_function_label(closure, &format!("{kind}{}", function_display_name(name)))?;
                Ok(closure)
            }
            HirExpr::MethodRef(unbound, explicit, params, ret, is_static, receiver_class) => {
                let closure = self.compile_method_ref(unbound, explicit, params, ret, *is_static, receiver_class.as_deref())?;
                self.compile_register_function_label(closure, &format!("f{}", function_display_name(unbound)))?;
                Ok(closure)
            }
            HirExpr::FfiCall(sig, args) => self.compile_ffi_call(sig, args)?.ok_or_else(|| {
                format!(
                    "the void result of FFI function `{}` cannot be used as a value",
                    sig.symbol
                )
            }),
            HirExpr::DynamicCall(sig, args) => self.compile_typed_dynamic_call(sig, args),

            HirExpr::ArrayLit(elems) => self.compile_array_lit(elems),
            HirExpr::ArrayConcat(parts, element) => self.compile_array_concat(parts, element),
            HirExpr::ArrayAlloc(length, element) => self.compile_array_alloc(length, element),
            HirExpr::ArraySetLen(array, length, _) => {
                let handle = self.compile_expr(array)?.into_pointer_value();
                let buffer = self.compile_array_data(handle)?;
                let length = self.compile_expr(length)?.into_float_value();
                let length = self
                    .builder
                    .build_float_to_signed_int(
                        length,
                        self.context.i64_type(),
                        "array_updated_length",
                    )
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_store(buffer, length)
                    .map_err(|error| error.to_string())?;
                // The buffer shrinks in place; the handle (this
                // expression's own value, same reference as before) is
                // unchanged.
                Ok(handle.into())
            }
            HirExpr::Index(arr, idx) => {
                let elem_ptr = self.compile_element_ptr(arr, idx)?;
                self.builder
                    .build_load(self.context.f64_type(), elem_ptr, "elem")
                    .map_err(|e| e.to_string())
            }
            HirExpr::TypedIndex(arr, idx, element) => {
                let elem_ptr = self.compile_element_ptr(arr, idx)?;
                self.builder
                    .build_load(self.basic_type(element)?, elem_ptr, "typed_elem")
                    .map_err(|e| e.to_string())
            }
            HirExpr::IndexAssign(arr, idx, value) => {
                let handle = self.compile_expr(arr)?.into_pointer_value();
                if self.tracks_object_integrity {
                    self.compile_guard_array_handle(
                        handle,
                        2,
                        "Cannot assign to read only property of object '[object Array]'",
                    )?;
                }
                let index = self.compile_expr(idx)?.into_float_value();
                let val = self.compile_expr(value)?;
                let width = match self.expr_hir_type(arr) {
                    Some(HirType::Array(element)) => array_element_storage_bytes(&element)?,
                    Some(HirType::Tuple(elements)) => tuple_element_storage_bytes(&elements)?,
                    _ => ARRAY_ELEM_BYTES,
                };
                let elem_ptr = self.compile_inline_array_slot(InlineArraySource::Handle(handle), index, width, |this| {
                    Ok(this.builder.build_call(
                        this.module.get_function("thaw_array_ensure_index").unwrap(),
                        &[handle.into(), this.context.i64_type().const_int(width, false).into(), index.into()],
                        "array_write_slot",
                    ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                        .ok_or("array index storage returned no slot")?.into_pointer_value())
                })?;
                let write = self.context.append_basic_block(self.current_function(), "array_write_valid");
                let done = self.context.append_basic_block(self.current_function(), "array_write_done");
                let valid = self.builder.build_is_not_null(elem_ptr, "array_write_in_range")
                    .map_err(|error| error.to_string())?;
                self.builder.build_conditional_branch(valid, write, done)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(write);
                self.builder
                    .build_store(elem_ptr, val)
                    .map_err(|e| e.to_string())?;
                let index = self.builder.build_float_to_unsigned_int(index, self.context.i64_type(), "array_write_index")
                    .map_err(|error| error.to_string())?;
                let presence = self.compile_array_presence(handle)?;
                let mark_bb = self.context.append_basic_block(self.current_function(), "array_mark_present");
                let marked_bb = self.context.append_basic_block(self.current_function(), "array_marked");
                let has_mask = self.builder.build_is_not_null(presence, "array_has_mask").map_err(|e| e.to_string())?;
                self.builder.build_conditional_branch(has_mask, mark_bb, marked_bb).map_err(|e| e.to_string())?;
                self.builder.position_at_end(mark_bb);
                self.builder
                    .build_call(
                        self.module
                            .get_function("thaw_array_presence_mark")
                            .unwrap(),
                        &[presence.into(), index.into()],
                        "array_presence_mark",
                    )
                    .map_err(|e| e.to_string())?;
                self.builder.build_unconditional_branch(marked_bb).map_err(|e| e.to_string())?;
                self.builder.position_at_end(marked_bb);
                self.revoke_fresh_owned_json_result(val)?;
                self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
                self.builder.position_at_end(done);
                Ok(val)
            }
            HirExpr::ArrayLen(arr) => {
                let handle = self.compile_expr(arr)?.into_pointer_value();
                let arr_ptr = self.compile_array_data(handle)?;
                let len = self
                    .builder
                    .build_load(self.context.i64_type(), arr_ptr, "arrlen_i64")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                self.builder
                    .build_signed_int_to_float(len, self.context.f64_type(), "arrlen")
                    .map(Into::into)
                    .map_err(|e| e.to_string())
            }

            HirExpr::EnvVar(name) => self.compile_env_var(name),

            HirExpr::JsonGet(obj, field) => self.compile_json_get(obj, field),
            HirExpr::JsonIndex(obj, idx) => self.compile_json_index(obj, idx),
            HirExpr::JsonKey(obj, key) => self.compile_json_key(obj, key),
            HirExpr::JsonSet(obj, key, value, element, preserve_undefined) => {
                self.compile_json_set(obj, key, value, element, *preserve_undefined)
            }
            HirExpr::JsonIndexSet(obj, index, value) => {
                self.compile_json_index_set(obj, index, value)
            }
            HirExpr::JsonDelete(obj, key) => self.compile_json_delete(obj, key),
            HirExpr::JsonAsNumber(inner) => self.compile_json_as(inner, "thaw_json_as_number"),
            HirExpr::JsonAsString(inner) => self.compile_json_as(inner, "thaw_json_as_string"),
            // A thaw-js routed build throws no live JS exception objects, so a caught Json value is
            // never an instance of an error class by identity: no thaw-js `instanceof` is needed.
            HirExpr::JsonAsBool(inner)
                if matches!(inner.as_ref(), HirExpr::Call(callee, args)
                        if matches!(callee.as_ref(), HirExpr::Var(name) if name == "callDynamic")
                            && matches!(args.first(), Some(HirExpr::Lit(HirLit::Str(function)))
                                if function == "__thaw_instanceof_dynamic_value_by_name")) =>
            {
                Ok(self.context.bool_type().const_zero().into())
            }
            HirExpr::JsonAsBool(inner) => self.compile_json_as_bool(inner),
            HirExpr::JsonAsNative(inner, ty) => {
                // Local frame: see the fresh producer in `inner` even without a statement frame.
                self.begin_owned_json_discard_frame();
                let alias_bytes = std::mem::take(&mut self.json_array_as_bytes);
                let json = self.compile_expr(inner)?;
                // This is a second root for recursive Object/Array decoding.
                // A Function field can register its original JS handle before
                // a later sibling getter fails, so keep one failure scope
                // around the complete conversion.
                let function = self.current_function();
                let failed = self.context.append_basic_block(function, "json_as_native_failed");
                let done = self.context.append_basic_block(function, "json_as_native_done");
                self.builder.build_call(
                    self.module.get_function("thaw_json_typed_decode_scope_begin").unwrap(),
                    &[], "begin_json_as_native_scope",
                ).map_err(|error| error.to_string())?;
                self.push_catch_target(failed);
                self.json_array_as_bytes = alias_bytes;
                let value = self.compile_json_to_native(json, ty);
                self.json_array_as_bytes = false;
                self.pop_catch_target();
                let value = value?;
                self.builder.build_call(
                    self.module.get_function("thaw_json_typed_decode_scope_end").unwrap(),
                    &[self.context.i8_type().const_int(2, false).into()], "merge_json_as_native_scope",
                ).map_err(|error| error.to_string())?;
                // A native Map/Set result is either an authenticated native pointer or a fresh
                // copy; neither aliases the source box, so a fresh producer result is dead here.
                let collection = matches!(ty, HirType::Map(..) | HirType::Set(..));
                if collection {
                    self.release_fresh_owned_json_operand(json)?;
                }
                self.builder.build_unconditional_branch(done).map_err(|error| error.to_string())?;
                self.builder.position_at_end(failed);
                self.compile_discard_typed_decode_scope()?;
                if collection {
                    self.release_fresh_owned_json_operand(json)?;
                }
                self.branch_on_pending_exception()?;
                self.builder.build_unreachable().map_err(|error| error.to_string())?;
                self.builder.position_at_end(done);
                self.owned_json_discard_frames.pop();
                Ok(value)
            }

            // Real suspension points are extracted by the async frame plan.
            // These arms compile only legacy/direct awaits that remain in an
            // ordinary expression path.
            HirExpr::Await(inner) => self.compile_await(inner),
            HirExpr::AwaitPromise(inner, resolved) => {
                self.compile_typed_blocking_await(inner, resolved)
            }
            HirExpr::PromiseNew(executor, resolved, assimilates, typed_rejection) => {
                self.compile_promise_new(executor, resolved, *assimilates, *typed_rejection, None)
            }
            HirExpr::PromiseNewMixed(executor, resolved, resolver, typed_rejection) => {
                self.compile_promise_new(executor, resolved, false, *typed_rejection, Some(resolver))
            }
            HirExpr::PromiseThen(source, callback, input, output, on_rejected, flatten) => {
                self.compile_promise_then(source, callback, input, output, *on_rejected, *flatten)
            }
            HirExpr::PromiseThenBoth(source, fulfilled, rejected, input, output, flatten_fulfilled, flatten_rejected) => {
                self.compile_promise_then_both(
                    source, fulfilled.as_deref(), rejected, input, output,
                    *flatten_fulfilled, *flatten_rejected,
                )
            }
            HirExpr::PromiseFinally(source, callback, input, callback_return) => {
                self.compile_promise_finally(source, callback, input, callback_return)
            }

            HirExpr::ObjectLit(fields) => self.compile_object_lit(fields),
            HirExpr::JsonObjectLit(fields, element) => {
                self.compile_json_object_lit(fields, element)
            }
            HirExpr::JsValueAsJson(inner) => {
                if let Some(marker) = self.try_compile_thaw_js_callback_marker(inner)? {
                    return Ok(marker);
                }
                // A thaw-js class instance handed back to thaw-js (an argument of a thaw-js call).
                if self.thaw_js_call_arguments {
                    self.thaw_js_call_arguments = false;
                    let handle = self.compile_expr(inner);
                    self.thaw_js_call_arguments = true;
                    let marker = self.compile_thaw_js_handle_marker(handle?.into_int_value())?;
                    self.tracks_owned_json_roots = true;
                    self.mark_fresh_owned_json_result(marker)?;
                    return Ok(marker);
                }
                // A live Host lease (primitives as scalars), not the
                // `__thaw_js_handle_id__` placeholder object: every Json
                // consumer (console.log, spread, property reads) reads it live.
                self.js_mark_handles_used();
                self.tracks_owned_json_roots = true;
                let handle = self.compile_expr(inner)?.into_int_value();
                let json = self.builder.build_call(
                    self.module.get_function("thaw_json_from_borrowed_handle").unwrap(),
                    &[handle.into()], "js_value_as_json",
                ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                    .ok_or("live JSON conversion returned no value")?;
                let json = self.compile_check_json_host_error(json, Some("thaw_json_destroy"))?;
                // the Json holds its own lease: a fresh (+1) operand is dropped once converted
                self.release_fresh_receiver(inner, handle.into())?;
                self.mark_fresh_owned_json_result(json)?;
                Ok(json)
            }
            // A statement block lowered in expression position (e.g. `new Date(0)`): run the
            // leading statements, then the trailing `return` is the block's value.
            HirExpr::Block(statements) => {
                let Some((HirStmt::Return(Some(tail)), head)) = statements.split_last() else {
                    return Err("a block expression must end in a returned value".into());
                };
                for statement in head {
                    if self.compile_stmt(statement)? {
                        return Err("a block expression terminated before its value".into());
                    }
                }
                self.compile_expr(tail)
            }
            HirExpr::ObjectAlloc(object_type) => self.compile_object_alloc(object_type, false),
            HirExpr::ClassAlloc(object_type) => self.compile_object_alloc(object_type, true),
            HirExpr::PropAccess(obj, object_ty, field) => {
                let HirType::Object(fields) = object_ty else {
                    return Err(format!("property access requires an object, got {object_ty:?}"));
                };
                let index = fields
                    .iter()
                    .position(|(name, _)| name == field)
                    .ok_or_else(|| format!("object has no field `{field}`"))?;
                let object = self.compile_expr(obj)?.into_pointer_value();
                self.compile_accessor_aware_field_read(object, object_ty, fields, index)
            }
            HirExpr::DynamicPropAccess(obj, key, fields, result) => {
                self.compile_dynamic_prop_access(obj, key, fields, result)
            }
            HirExpr::EnumReverseLookup(index, entries) => {
                self.compile_enum_reverse_lookup(index, entries)
            }
            HirExpr::PropAssign(obj, object_ty, field, value) => {
                let HirType::Object(fields) = object_ty else {
                    return Err(format!("property assignment requires an object, got {object_ty:?}"));
                };
                let index = fields
                    .iter()
                    .position(|(name, _)| name == field)
                    .ok_or_else(|| format!("object has no field `{field}`"))?;
                let field_type = &fields[index].1;
                let object = self.compile_expr(obj)?.into_pointer_value();
                let field_ptr = self.compile_field_ptr_from_pointer(object, fields, index)?;
                let val = self.compile_expr(value)?;
                if is_hidden_accessor_field(field) {
                    self.builder
                        .build_store(field_ptr, val)
                        .map_err(|error| error.to_string())?;
                    let (property, setter) = field
                        .strip_prefix("__thaw_getter_")
                        .map(|property| (property, false))
                        .or_else(|| {
                            field
                                .strip_prefix("__thaw_setter_")
                                .map(|property| (property, true))
                        })
                        .expect("hidden accessor field has a known prefix");
                    let property = self
                        .compile_raw_string_literal(property.as_bytes())?
                        .into_pointer_value();
                    self.builder
                        .build_call(
                            self.module.get_function("thaw_object_set_accessor").unwrap(),
                            &[
                                object.into(),
                                property.into(),
                                val.into_pointer_value().into(),
                                self.context
                                    .bool_type()
                                    .const_int(setter as u64, false)
                                    .into(),
                            ],
                            "update_object_accessor",
                        )
                        .map_err(|error| error.to_string())?;
                    self.revoke_fresh_owned_json_result(val)?;
                    return Ok(val);
                }
                let marker = if field.starts_with("__thaw_class_identity_\u{1e}") {
                    Some(self.compile_expr(&HirExpr::Lit(HirLit::Str(field.clone())))?.into_pointer_value())
                } else {
                    None
                };
                let setter = self.compile_object_accessor(object, field, true)?;
                let function = self.current_function();
                let call_setter = self.context.append_basic_block(function, "object_setter");
                let check_marker = marker.map(|_| self.context.append_basic_block(function, "object_write_check_marker"));
                let marker_blocked = marker.map(|_| self.context.append_basic_block(function, "object_write_marker_nonextensible"));
                let check_frozen = self.context.append_basic_block(function, "object_write_check_frozen");
                let frozen_blocked = self.context.append_basic_block(function, "object_write_frozen");
                let store_field = self.context.append_basic_block(function, "object_data_write");
                let done = self.context.append_basic_block(function, "object_write_done");
                let has_setter = self
                    .builder
                    .build_is_not_null(setter, "object_has_setter")
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_conditional_branch(has_setter, call_setter, check_marker.unwrap_or(check_frozen))
                    .map_err(|error| error.to_string())?;

                self.builder.position_at_end(call_setter);
                let (setter_params, setter_return) = self
                    .object_accessor_signature(fields, field, true)?
                    .unwrap_or_else(|| {
                        (
                            vec![
                                HirType::NonArrowReceiver(Box::new(object_ty.clone())),
                                field_type.clone(),
                            ],
                            HirType::Void,
                        )
                    });
                self.compile_registered_accessor_call(
                    setter,
                    &setter_params,
                    &setter_return,
                    &[object.into(), val],
                    "object_setter_call",
                )?;
                self.builder
                    .build_unconditional_branch(done)
                    .map_err(|error| error.to_string())?;

                if let (Some(marker), Some(check_marker), Some(marker_blocked)) =
                    (marker, check_marker, marker_blocked)
                {
                    self.builder.position_at_end(check_marker);
                    let hidden = self.builder.build_call(
                        self.module.get_function("thaw_object_marker_hidden").unwrap(),
                        &[object.into(), marker.into()],
                        "object_marker_was_hidden",
                    ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                        .ok_or("marker query returned no value")?.into_int_value();
                    let extensible = self.builder.build_call(
                        self.module.get_function("thaw_object_state").unwrap(),
                        &[object.into(), self.context.i8_type().const_zero().into()],
                        "object_marker_is_extensible",
                    ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                        .ok_or("object state returned no value")?.into_int_value();
                    let not_extensible = self.builder.build_not(extensible, "object_marker_not_extensible")
                        .map_err(|error| error.to_string())?;
                    let blocked = self.builder.build_and(hidden, not_extensible, "object_marker_add_blocked")
                        .map_err(|error| error.to_string())?;
                    self.builder.build_conditional_branch(blocked, marker_blocked, check_frozen)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(marker_blocked);
                    self.compile_throw_type_error(&format!(
                        "Cannot add property '{field}', object is not extensible"
                    ))?;
                }

                // A plain data write observes both the object's integrity
                // state and the descriptor attributes shared with live JS
                // projections. The registered setter path above remains an
                // accessor invocation even when Object.freeze was applied.
                self.builder.position_at_end(check_frozen);
                // While no descriptor flag / integrity state / deleted field exists anywhere, every field has the
                // default flags (7: writable | enumerable | configurable): skip the runtime lookup.
                let flags = if self.assume_meta_unused {
                    // the hot half of a split initializer: metadata is unused, so every field has the default flags
                    self.context.i8_type().const_int(7, false)
                } else {
                    let meta_used = self.object_meta_used()?;
                    let function = self.current_function();
                    let flags_lookup = self.context.append_basic_block(function, "object_write_flags_lookup");
                    let flags_done = self.context.append_basic_block(function, "object_write_flags_done");
                    let flags_skipped = self.builder.get_insert_block().ok_or("no insert block")?;
                    self.builder.build_conditional_branch(meta_used, flags_lookup, flags_done)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(flags_lookup);
                    let property = self.compile_expr(&HirExpr::Lit(HirLit::Str(field.clone())))?
                        .into_pointer_value();
                    let looked_up = self.builder.build_call(
                        self.module.get_function("thaw_object_property_flags").unwrap(),
                        &[object.into(), property.into()], "object_write_property_flags",
                    )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("thaw_object_property_flags returned no value")?
                        .into_int_value();
                    let flags_lookup_end = self.builder.get_insert_block().ok_or("no insert block")?;
                    self.builder.build_unconditional_branch(flags_done).map_err(|error| error.to_string())?;
                    self.builder.position_at_end(flags_done);
                    let default_flags = self.context.i8_type().const_int(7, false);
                    let flags_phi = self.builder.build_phi(self.context.i8_type(), "object_write_flags")
                        .map_err(|error| error.to_string())?;
                    flags_phi.add_incoming(&[(&default_flags, flags_skipped), (&looked_up, flags_lookup_end)]);
                    flags_phi.as_basic_value().into_int_value()
                };
                let writable = self.builder.build_and(
                    flags, self.context.i8_type().const_int(1, false),
                    "object_write_writable_bit",
                ).map_err(|error| error.to_string())?;
                let readonly = self.builder.build_int_compare(
                    IntPredicate::EQ, writable, self.context.i8_type().const_zero(),
                    "object_write_is_readonly",
                ).map_err(|error| error.to_string())?;
                self.builder
                    .build_conditional_branch(readonly, frozen_blocked, store_field)
                    .map_err(|error| error.to_string())?;

                self.builder.position_at_end(frozen_blocked);
                // V8 names the receiver: `#<Object>` for a literal, `#<Class>` for an instance.
                let class = fields
                    .first()
                    .and_then(|(name, _)| name.strip_prefix("__thaw_class_identity_\u{1e}"))
                    .and_then(|ids| ids.split('\u{1f}').next())
                    .map(|name| match name.strip_prefix("__thawmod") {
                        Some(rest) => rest.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches('_'),
                        None => name,
                    })
                    .unwrap_or("Object");
                self.compile_throw_type_error(&format!(
                    "Cannot assign to read only property '{field}' of object '#<{class}>'"
                ))?;

                self.builder.position_at_end(store_field);
                self.builder
                    .build_store(field_ptr, val)
                    .map_err(|error| error.to_string())?;
                if let Some(marker) = marker {
                    self.builder.build_call(
                        self.module.get_function("thaw_object_reveal_marker").unwrap(),
                        &[object.into(), marker.into()],
                        "reveal_written_object_marker",
                    ).map_err(|error| error.to_string())?;
                }
                self.builder
                    .build_unconditional_branch(done)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(done);
                // Writing an optional field that `delete` made absent makes it present again, last in key order.
                // Only optional fields pay for this (a load-and-return until something was deleted).
                if matches!(field_type, HirType::Optional(_)) {
                    let key = self.intern_string(field, "optional_field_restore_name")
                        .map_err(|error| error.to_string())?;
                    self.builder.build_call(
                        self.module.get_function("thaw_object_field_restore").unwrap(),
                        &[object.into(), key.as_pointer_value().into()],
                        "optional_field_restore",
                    ).map_err(|error| error.to_string())?;
                }
                self.revoke_fresh_owned_json_result(val)?;
                Ok(val)
            }

            HirExpr::ThrowValue(error, fallback) => {
                let value = self.compile_expr(error)?;
                if let Some(completion) = self.active_async_completion {
                    self.reject_caught_or_opaque_value(
                        completion, value.into_pointer_value(), error, "reject_throw_value",
                    )?;
                    let function = self.current_function();
                    if function.get_type().get_return_type().is_some() {
                        self.builder
                            .build_return(Some(&completion))
                            .map_err(|error| error.to_string())?;
                    } else {
                        self.builder
                            .build_return(None)
                            .map_err(|error| error.to_string())?;
                    }
                    let unreachable = self
                        .context
                        .append_basic_block(function, "after_async_throw_value");
                    self.builder.position_at_end(unreachable);
                    return self.compile_expr(fallback);
                }
                self.builder
                    .build_store(self.pending_exception().as_pointer_value(), value)
                    .map_err(|error| error.to_string())?;
                self.clear_pending_native_text()?;
                // A thrown error text (`\u{1}RangeError\u{1}..`) travels as the text-only packet, like a `throw` statement's.
                if self.expr_hir_type(error) == Some(HirType::Str) {
                    self.publish_text_only_exception(value)?;
                }
                if let Some(catch) = self.catch_stack.last().cloned() {
                    self.emit_stack_promise_cleanup_except(&catch.promise_boundary)?;
                    self.builder
                        .build_unconditional_branch(catch.target)
                        .map_err(|error| error.to_string())?;
                } else {
                    self.build_default_return()?;
                }
                let function = self.current_function();
                let unreachable = self
                    .context
                    .append_basic_block(function, "after_throw_value");
                self.builder.position_at_end(unreachable);
                self.compile_expr(fallback)
            }

            other => Err(format!("Phase 1/2 codegen does not support {other:?} yet")),
        }
    }

    fn compile_dynamic_prop_access(
        &mut self,
        object: &HirExpr,
        key: &HirExpr,
        fields: &[(String, HirType)],
        result: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let object = self.compile_expr(object)?.into_pointer_value();
        let key = self.compile_expr(key)?.into_pointer_value();
        let function = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .ok_or("dynamic property access is outside a function")?;
        if fields.is_empty() {
            return Err("dynamic property access requires at least one field".into());
        }
        let result_type = self.basic_type(result)?;
        let result_slot = self
            .builder
            .build_alloca(result_type, "dynamic_property_result")
            .map_err(|error| error.to_string())?;
        let none = match result {
            HirType::Optional(payload) => self.compile_optional_none(payload)?,
            HirType::Nullish(payload) => self.compile_nullish_none(payload, 2)?,
            HirType::Union(elements) => {
                let index = elements
                    .iter()
                    .position(|element| element == &HirType::Undefined)
                    .ok_or("dynamic property union result needs an undefined member")?;
                self.build_union_value(
                    self.context.bool_type().const_zero().into(),
                    index,
                    elements,
                )?
            }
            _ => {
                return Err(
                    "dynamic property access requires an optional, nullish, or union result".into(),
                )
            }
        };
        self.builder
            .build_store(result_slot, none)
            .map_err(|error| error.to_string())?;
        let merge = self
            .context
            .append_basic_block(function, "dynamic_property_merge");
        for (index, (name, source)) in fields.iter().enumerate() {
            let matched = self
                .context
                .append_basic_block(function, "dynamic_property_match");
            let next = self
                .context
                .append_basic_block(function, "dynamic_property_next");
            let expected = self
                .compile_expr(&HirExpr::Lit(HirLit::Str(name.clone())))?
                .into_pointer_value();
            let comparison = self
                .builder
                .build_call(
                    self.module.get_function("thaw_string_compare").unwrap(),
                    &[key.into(), expected.into()],
                    "dynamic_property_compare",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("strcmp returned no value")?
                .into_int_value();
            let is_match = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    comparison,
                    comparison.get_type().const_zero(),
                    "dynamic_property_is_match",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(is_match, matched, next)
                .map_err(|error| error.to_string())?;

            self.builder.position_at_end(matched);
            let value = self.compile_accessor_aware_field_read(
                object,
                &HirType::Object(fields.to_vec()),
                fields,
                index,
            )?;
            let some = match (source, result) {
                (HirType::Optional(source_payload), HirType::Optional(result_payload))
                    if source_payload == result_payload =>
                {
                    value
                }
                (HirType::Nullish(source_payload), HirType::Nullish(result_payload))
                    if source_payload == result_payload =>
                {
                    value
                }
                (HirType::Nullable(source_payload), HirType::Nullish(result_payload))
                    if source_payload == result_payload =>
                {
                    let nullable = value.into_struct_value();
                    let present = self
                        .builder
                        .build_extract_value(nullable, 0, "dynamic_property_nullable_tag")
                        .map_err(|error| error.to_string())?
                        .into_int_value();
                    let payload = self
                        .builder
                        .build_extract_value(nullable, 1, "dynamic_property_nullable_payload")
                        .map_err(|error| error.to_string())?;
                    let tag = self
                        .builder
                        .build_select(
                            present,
                            self.context.i8_type().const_zero(),
                            self.context.i8_type().const_int(1, false),
                            "dynamic_property_nullish_tag",
                        )
                        .map_err(|error| error.to_string())?
                        .into_int_value();
                    self.build_nullish_tagged_value(payload, source_payload, tag)?
                }
                (source, HirType::Optional(result_payload))
                    if source == result_payload.as_ref() =>
                {
                    self.build_optional_value(value, source, true)?
                }
                (
                    source @ (HirType::Optional(_) | HirType::Nullable(_) | HirType::Nullish(_)),
                    HirType::Union(elements),
                ) => self.flatten_tagged_field_to_union(value, source, elements)?,
                (source, HirType::Union(elements)) => {
                    let index = elements
                        .iter()
                        .position(|element| element == source)
                        .ok_or("dynamic property field is missing from its union result")?;
                    self.build_union_value(value, index, elements)?
                }
                _ => {
                    return Err(
                        "dynamic property access has incompatible field and result types".into(),
                    )
                }
            };
            self.builder
                .build_store(result_slot, some)
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(merge)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(next);
        }
        self.builder
            .build_unconditional_branch(merge)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(merge);
        self.builder
            .build_load(result_type, result_slot, "dynamic_property_optional")
            .map_err(|error| error.to_string())
    }

    fn flatten_tagged_field_to_union(
        &mut self,
        value: BasicValueEnum<'ctx>,
        source: &HirType,
        elements: &[HirType],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let tagged = value.into_struct_value();
        let payload_type = match source {
            HirType::Optional(payload) | HirType::Nullable(payload) | HirType::Nullish(payload) => {
                payload.as_ref()
            }
            _ => return Err("dynamic property field is not tagged".into()),
        };
        let payload = self
            .builder
            .build_extract_value(tagged, 1, "dynamic_property_tagged_payload")
            .map_err(|error| error.to_string())?;
        let payload_index = elements
            .iter()
            .position(|element| element == payload_type)
            .ok_or("dynamic property payload is missing from its union result")?;
        let payload = self.build_union_value(payload, payload_index, elements)?;

        let absence = |compiler: &mut Self, ty: HirType| {
            let index = elements
                .iter()
                .position(|element| element == &ty)
                .ok_or("dynamic property absence is missing from its union result")?;
            compiler.build_union_value(
                compiler.context.bool_type().const_zero().into(),
                index,
                elements,
            )
        };
        match source {
            HirType::Optional(_) | HirType::Nullable(_) => {
                let present = self
                    .builder
                    .build_extract_value(tagged, 0, "dynamic_property_present")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                let absent_type = if matches!(source, HirType::Nullable(_)) {
                    HirType::Null
                } else {
                    HirType::Undefined
                };
                let absent = absence(self, absent_type)?;
                self.builder
                    .build_select(present, payload, absent, "dynamic_property_flattened")
                    .map_err(|error| error.to_string())
            }
            HirType::Nullish(_) => {
                let tag = self
                    .builder
                    .build_extract_value(tagged, 0, "dynamic_property_nullish_tag")
                    .map_err(|error| error.to_string())?
                    .into_int_value();
                let null = absence(self, HirType::Null)?;
                let undefined = absence(self, HirType::Undefined)?;
                let is_null = self
                    .builder
                    .build_int_compare(
                        IntPredicate::EQ,
                        tag,
                        self.context.i8_type().const_int(1, false),
                        "dynamic_property_is_null",
                    )
                    .map_err(|error| error.to_string())?;
                let absent = self
                    .builder
                    .build_select(is_null, null, undefined, "dynamic_property_absence")
                    .map_err(|error| error.to_string())?;
                let is_present = self
                    .builder
                    .build_int_compare(
                        IntPredicate::EQ,
                        tag,
                        self.context.i8_type().const_zero(),
                        "dynamic_property_has_payload",
                    )
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_select(
                        is_present,
                        payload,
                        absent,
                        "dynamic_property_flattened_nullish",
                    )
                    .map_err(|error| error.to_string())
            }
            _ => unreachable!(),
        }
    }

    fn compile_enum_reverse_lookup(
        &mut self,
        index: &HirExpr,
        entries: &[(f64, String)],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let index = self.compile_expr(index)?.into_float_value();
        let function = self
            .builder
            .get_insert_block()
            .and_then(|block| block.get_parent())
            .ok_or("enum reverse lookup is outside a function")?;
        let result_type = self.basic_type(&HirType::Optional(Box::new(HirType::Str)))?;
        let result = self
            .builder
            .build_alloca(result_type, "enum_reverse_result")
            .map_err(|error| error.to_string())?;
        let none = self.compile_optional_none(&HirType::Str)?;
        self.builder
            .build_store(result, none)
            .map_err(|error| error.to_string())?;
        let merge = self
            .context
            .append_basic_block(function, "enum_reverse_merge");
        for (number, name) in entries {
            let matched = self
                .context
                .append_basic_block(function, "enum_reverse_match");
            let next = self
                .context
                .append_basic_block(function, "enum_reverse_next");
            let matches = self
                .builder
                .build_float_compare(
                    FloatPredicate::OEQ,
                    index,
                    self.context.f64_type().const_float(*number),
                    "enum_reverse_equals",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(matches, matched, next)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(matched);
            let name = self.compile_expr(&HirExpr::Lit(HirLit::Str(name.clone())))?;
            let some = self.build_optional_value(name, &HirType::Str, true)?;
            self.builder
                .build_store(result, some)
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(merge)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(next);
        }
        self.builder
            .build_unconditional_branch(merge)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(merge);
        self.builder
            .build_load(result_type, result, "enum_reverse_optional")
            .map_err(|error| error.to_string())
    }

}
