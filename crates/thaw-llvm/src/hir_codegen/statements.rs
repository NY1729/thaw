impl<'ctx> HirCompiler<'ctx> {
    pub(super) fn register_stack_promise_slot(
        &mut self,
        slot: PointerValue<'ctx>,
        name: &str,
    ) -> Result<(), String> {
        if self.stack_promise_slots.contains_key(&slot) { return Ok(()); }
        let flag = self.allocate_variable_cell(self.context.bool_type().into(),
            &format!("{name}_promise_owned"))?;
        let entry = self.current_function().get_first_basic_block()
            .ok_or("Promise ownership flag requires a function entry")?;
        let initializer = self.context.create_builder();
        if let Some(terminator) = entry.get_terminator() {
            initializer.position_before(&terminator);
        } else {
            initializer.position_at_end(entry);
        }
        initializer.build_store(flag, self.context.bool_type().const_zero())
            .map_err(|error| error.to_string())?;
        self.stack_promise_slots.insert(slot, flag);
        Ok(())
    }

    pub(super) fn emit_stack_promise_cleanup(&mut self) -> Result<(), String> {
        self.emit_stack_promise_cleanup_except(&HashSet::new())
    }

    pub(super) fn emit_stack_promise_cleanup_except(
        &mut self,
        preserved: &HashSet<PointerValue<'ctx>>,
    ) -> Result<(), String> {
        let owners = self.stack_promise_slots.iter()
            .filter(|(slot, _)| !preserved.contains(slot))
            .map(|(slot, flag)| (*slot, *flag))
            .collect::<Vec<_>>();
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        for (slot, flag) in owners {
            let owned = self.builder.build_load(self.context.bool_type(), flag, "promise_slot_owned")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let function = self.current_function();
            let release = self.context.append_basic_block(function, "release_stack_promise");
            let next = self.context.append_basic_block(function, "stack_promise_cleanup_next");
            self.builder.build_conditional_branch(owned, release, next)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(release);
            let promise = self.builder.build_load(ptr_ty, slot, "owned_stack_promise")
                .map_err(|error| error.to_string())?
                .into_pointer_value();
            self.builder.build_store(flag, self.context.bool_type().const_zero())
                .map_err(|error| error.to_string())?;
            self.builder.build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[promise.into()], "release_stack_promise_owner",
            ).map_err(|error| error.to_string())?;
            self.builder.build_unconditional_branch(next)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(next);
        }
        Ok(())
    }

    pub(super) fn push_catch_target(&mut self, target: inkwell::basic_block::BasicBlock<'ctx>) {
        self.catch_stack.push(CatchScope {
            target,
            promise_boundary: self.stack_promise_slots.keys().copied().collect(),
        });
    }

    pub(super) fn pop_catch_target(&mut self) {
        self.catch_stack.pop();
    }

    fn take_catch_context(&mut self) -> CatchContext<'ctx> {
        CatchContext {
            scopes: std::mem::take(&mut self.catch_stack),
        }
    }

    fn replace_catch_context(&mut self, next: CatchContext<'ctx>) -> CatchContext<'ctx> {
        CatchContext {
            scopes: std::mem::replace(&mut self.catch_stack, next.scopes),
        }
    }

    fn clear_catch_context(&mut self) {
        self.catch_stack.clear();
    }

    fn take_codegen_scope_context(&mut self) -> CodegenScopeContext<'ctx> {
        CodegenScopeContext {
            catches: self.take_catch_context(),
            stack_promise_slots: std::mem::take(&mut self.stack_promise_slots),
            loops: std::mem::take(&mut self.loop_scopes),
            loop_promotions: std::mem::take(&mut self.loop_promotion_scopes),
            active_async_completion: self.active_async_completion.take(),
            thaw_js_call_arguments: std::mem::take(&mut self.thaw_js_call_arguments),
            compiling_js_dynamic_arguments: std::mem::take(&mut self.compiling_js_dynamic_arguments),
        }
    }

    fn replace_codegen_scope_context(
        &mut self,
        next: CodegenScopeContext<'ctx>,
    ) -> CodegenScopeContext<'ctx> {
        CodegenScopeContext {
            catches: self.replace_catch_context(next.catches),
            stack_promise_slots: std::mem::replace(
                &mut self.stack_promise_slots,
                next.stack_promise_slots,
            ),
            loops: std::mem::replace(&mut self.loop_scopes, next.loops),
            loop_promotions: std::mem::replace(
                &mut self.loop_promotion_scopes,
                next.loop_promotions,
            ),
            active_async_completion: std::mem::replace(
                &mut self.active_async_completion,
                next.active_async_completion,
            ),
            thaw_js_call_arguments: std::mem::replace(
                &mut self.thaw_js_call_arguments,
                next.thaw_js_call_arguments,
            ),
            compiling_js_dynamic_arguments: std::mem::replace(
                &mut self.compiling_js_dynamic_arguments,
                next.compiling_js_dynamic_arguments,
            ),
        }
    }

    pub(super) fn release_stack_promise_after_promotion(
        &mut self,
        slot: PointerValue<'ctx>,
        flag: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let owned = self.builder.build_load(self.context.bool_type(), flag, "promoted_stack_promise_owned")
            .map_err(|error| error.to_string())?.into_int_value();
        let function = self.current_function();
        let release = self.context.append_basic_block(function, "release_promoted_stack_promise");
        let ready = self.context.append_basic_block(function, "promoted_stack_promise_ready");
        self.builder.build_conditional_branch(owned, release, ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(release);
        let promise = self.builder.build_load(self.context.ptr_type(AddressSpace::default()),
            slot, "promoted_stack_promise").map_err(|error| error.to_string())?.into_pointer_value();
        self.builder.build_store(flag, self.context.bool_type().const_zero())
            .map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_promise_destroy").unwrap(),
            &[promise.into()], "release_promoted_stack_promise_owner")
            .map_err(|error| error.to_string())?;
        self.builder.build_unconditional_branch(ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(ready);
        self.stack_promise_slots.remove(&slot);
        Ok(())
    }

    pub(super) fn store_arena_promise_slot(
        &mut self,
        owner: PointerValue<'ctx>,
        slot: PointerValue<'ctx>,
        ty: &HirType,
        value: BasicValueEnum<'ctx>,
    ) -> Result<(), String> {
        self.store_arena_promise_slot_with_token(owner, slot, ty, value, false)
    }

    pub(super) fn store_arena_promise_slot_with_token(
        &mut self,
        owner: PointerValue<'ctx>,
        slot: PointerValue<'ctx>,
        ty: &HirType,
        value: BasicValueEnum<'ctx>,
        consume_external_token: bool,
    ) -> Result<(), String> {
        if !matches!(ty, HirType::Promise(_)) {
            self.builder.build_store(slot, value).map_err(|error| error.to_string())?;
            return Ok(());
        }
        let stored = self.builder.build_call(
            self.module.get_function("thaw_promise_arena_slot_replace").unwrap(),
            &[owner.into(), slot.into(), value.into_pointer_value().into()],
            "replace_arena_promise_slot",
        ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
            .ok_or("native Promise arena slot replacement returned no value")?.into_int_value();
        let failed = self.builder.build_int_compare(
            IntPredicate::EQ, stored, self.context.i8_type().const_zero(),
            "arena_promise_slot_replace_failed",
        ).map_err(|error| error.to_string())?;
        let function = self.current_function();
        let failed_block = self.context.append_basic_block(function, "arena_promise_slot_error");
        let ready_block = self.context.append_basic_block(function, "arena_promise_slot_ready");
        self.builder.build_conditional_branch(failed, failed_block, ready_block)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(failed_block);
        if consume_external_token {
            self.builder.build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[value.into_pointer_value().into()],
                "release_failed_promise_slot_adoption",
            ).map_err(|error| error.to_string())?;
        }
        self.compile_throw_type_error("Unable to store native Promise in arena slot")?;
        self.builder.position_at_end(ready_block);
        if consume_external_token {
            self.builder.build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[value.into_pointer_value().into()],
                "release_adopted_promise_token",
            ).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn prepromote_branch_captures(
        &mut self,
        condition: &HirExpr,
        branches: &[HirStmt],
    ) -> Result<(), String> {
        // Allocation and the initial copy must both dominate dispatch.
        for name in thaw_hir::closure_captured_names_in_while(condition, branches) {
            if let Some(ty) = self.variable_hir_types.get(&name).cloned() {
                self.prepromote_variable_to_arena_cell(&name, &ty)?;
            }
        }
        Ok(())
    }

    fn compile_conditional_value(
        &mut self,
        test: &HirExpr,
        consequent: &HirExpr,
        alternate: &HirExpr,
        ty: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.prepromote_branch_captures(test, &[
            HirStmt::Expr(consequent.clone()),
            HirStmt::Expr(alternate.clone()),
        ])?;
        let function = self.current_function();
        let consequent_block = self.context.append_basic_block(function, "conditional_then");
        let alternate_block = self.context.append_basic_block(function, "conditional_else");
        let merge_block = self.context.append_basic_block(function, "conditional_end");
        let condition = self.compile_expr(test)?.into_int_value();
        self.builder
            .build_conditional_branch(condition, consequent_block, alternate_block)
            .map_err(|error| error.to_string())?;

        let json_result = matches!(ty, HirType::Json | HirType::Dictionary(_));
        self.builder.position_at_end(consequent_block);
        let consequent = self.compile_expr(consequent)?;
        let consequent_flag = if json_result { self.fresh_owned_json_transfer_flag(consequent)? } else { None };
        let consequent_end = self.builder.get_insert_block().unwrap();
        self.builder
            .build_unconditional_branch(merge_block)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(alternate_block);
        let alternate = self.compile_expr(alternate)?;
        let alternate_flag = if json_result { self.fresh_owned_json_transfer_flag(alternate)? } else { None };
        let alternate_end = self.builder.get_insert_block().unwrap();
        self.builder
            .build_unconditional_branch(merge_block)
            .map_err(|error| error.to_string())?;

        self.builder.position_at_end(merge_block);
        // A void arm yields a placeholder whose physical type is not `basic_type(Void)`.
        let phi_type = if *ty == HirType::Void && consequent.get_type() == alternate.get_type() {
            consequent.get_type()
        } else {
            self.basic_type(ty)?
        };
        let phi = self
            .builder
            .build_phi(phi_type, "conditional_value")
            .map_err(|error| error.to_string())?;
        phi.add_incoming(&[
            (&consequent, consequent_end),
            (&alternate, alternate_end),
        ]);
        let merged = phi.as_basic_value();
        // Both arms produced a fresh box nobody else owns, so the merged box is fresh too.
        if let (Some(consequent_flag), Some(alternate_flag)) = (consequent_flag, alternate_flag) {
            self.mark_fresh_conditional_json_result(
                merged,
                [(consequent_flag, consequent_end), (alternate_flag, alternate_end)],
            )?;
        }
        Ok(merged)
    }

    /// Compiles a statement list, stopping early if one of them
    /// unconditionally leaves the block (`return`/`throw`, or an `if` whose
    /// branches all do). Returns `true` when that happened, so callers know
    /// not to fall through past this block.
    fn compile_block(&mut self, stmts: &[HirStmt]) -> Result<bool, String> {
        let entry_map = self.stack_promise_slots.clone();
        let entry_slots = self.stack_promise_slots.keys().copied().collect::<HashSet<_>>();
        self.reload_fresh_cells()?;
        for (index, stmt) in stmts.iter().enumerate() {
            if let (HirStmt::While(..), Some(previous)) = (stmt, index.checked_sub(1)) {
                self.counted_index = int_loops::counter_start(&stmts[previous]);
            }
            match self.compile_stmt(stmt) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(error) => {
                    self.stack_promise_slots = entry_map;
                    return Err(error);
                }
            }
            if matches!(stmt, HirStmt::If(..) | HirStmt::While(..) | HirStmt::Try(..)) {
                self.reload_fresh_cells()?;
            }
            // A local declared inside a loop body and captured by a closure later in the body gets
            // a fresh arena cell per iteration, allocated where it is promoted. Promoting lazily at
            // the first capture would put that allocation on one path only, so a use reached through
            // another path (an injected `continue`/`break`/`return` cleanup, a `catch`) would read a
            // cell that was never allocated on that path. Promote at the declaration instead, which
            // dominates every later use. Outside loops the cell goes to the function entry block,
            // which dominates everything already, and variables declared before the loop are
            // promoted by `compile_while`'s pre-pass.
            if let HirStmt::Let(name, _, _) = stmt {
                let declared_in_loop = !self.loop_promotion_scopes.is_empty()
                    && !self.loop_promotion_scopes.iter().any(|scope| scope.variables.contains(name));
                let hir_ty = self.variable_hir_types.get(name).cloned();
                if let (true, Some(hir_ty)) = (declared_in_loop, hir_ty) {
                    let captured = thaw_hir::closure_captured_names_in_while(
                        &HirExpr::Lit(HirLit::Bool(false)),
                        &stmts[index + 1..],
                    );
                    if captured.contains(name) {
                        let promotion = if hir_ty == HirType::JsValue {
                            // Allocate per iteration before cleanup branches; retain only on capture.
                            self.prepromote_variable_to_arena_cell(name, &hir_ty)
                        } else {
                            self.promote_variable_to_arena_cell(name, &hir_ty)
                        };
                        if let Err(error) = promotion {
                            self.stack_promise_slots = entry_map;
                            return Err(error);
                        }
                    }
                }
            }
        }
        if let Err(error) = self.emit_stack_promise_cleanup_except(&entry_slots) {
            self.stack_promise_slots = entry_map;
            return Err(error);
        }
        self.stack_promise_slots.retain(|slot, _| entry_slots.contains(slot));
        Ok(false)
    }

    fn compile_throw_text(&mut self, expr: &HirExpr) -> Result<PointerValue<'ctx>, String> {
        // Both compiler-private markers carry already converted text. Only
        // the published form follows a fresh clear-and-setter tuple and may
        // preserve the native descriptor channel across this final throw.
        let (trusted_text, published_exception_tuple) = if let HirExpr::Call(callee, args) = expr {
            match callee.as_ref() {
                HirExpr::Var(name) if args.len() == 1 && name == "@@thaw_trusted_exception_text" => {
                    (Some(&args[0]), false)
                }
                HirExpr::Var(name) if args.len() == 1 && name == "@@thaw_published_exception_text" => {
                    (Some(&args[0]), true)
                }
                _ => (None, false),
            }
        } else {
            (None, false)
        };
        let text_only_packet = trusted_text.is_some()
            || matches!(expr, HirExpr::Lit(HirLit::Str(_) | HirLit::Wtf8(_)));
        let pending_rethrow = if let HirExpr::Call(callee, args) = expr {
            if matches!(callee.as_ref(), HirExpr::Var(name) if name == "@@thaw_rethrow_pending_exception")
                && args.len() == 10 { Some(args.as_slice()) } else { None }
        } else { None };
        // The exit injector has already evaluated the visible catch binding.
        // Keep its original binding only as provenance for the caught tuple;
        // evaluating it again after `finally` would observe later mutation.
        let snapshot_caught = if let HirExpr::Call(callee, args) = expr {
            if matches!(callee.as_ref(), HirExpr::Var(name) if name == "@@thaw_snapshot_caught_exception")
                && matches!(args.as_slice(), [_, HirExpr::Lit(HirLit::Str(_))]) {
                Some(args.as_slice())
            } else { None }
        } else { None };
        let mut val = self.compile_expr(pending_rethrow.map(|args| &args[0])
            .or(trusted_text)
            .or_else(|| snapshot_caught.map(|args| &args[0]))
            .unwrap_or(expr))?.into_pointer_value();
        if matches!(expr, HirExpr::Lit(HirLit::Str(_) | HirLit::Wtf8(_))) {
            val = self.builder.build_call(
                self.module.get_function("thaw_error_frame_own").unwrap(),
                &[val.into()], "owned_literal_error_frame",
            ).map_err(|error| error.to_string())?.try_as_basic_value().basic()
                .ok_or("thaw_error_frame_own returned no value")?.into_pointer_value();
        }
        if let Some(args) = pending_rethrow {
            // Snapshot fields belong to this callback parameter, so a handled
            // inner exception cannot replace the original rejection metadata.
            let ptr = self.context.ptr_type(AddressSpace::default());
            let original = self.compile_expr(&args[1])?.into_pointer_value();
            let value_word = self.builder.build_ptr_to_int(val, self.context.i64_type(),
                "rethrow_value_word").map_err(|error| error.to_string())?;
            let original_word = self.builder.build_ptr_to_int(original, self.context.i64_type(),
                "rethrow_original_word").map_err(|error| error.to_string())?;
            let same = self.builder.build_int_compare(inkwell::IntPredicate::EQ,
                value_word, original_word, "same_rejection_binding")
                .map_err(|error| error.to_string())?;
            // These same-identity snapshots carry two distinct pointer
            // channels: args[2] is display-text provenance; args[9] is the
            // native exception descriptor used for checked projection.
            let native_text = self.compile_expr(&args[2])?.into_pointer_value();
            let aggregate = self.compile_expr(&args[3])?.into_pointer_value();
            let tag = self.compile_expr(&args[4])?.into_int_value();
            let f64_value = self.compile_expr(&args[5])?.into_float_value();
            let i64_value = self.compile_expr(&args[6])?.into_int_value();
            let bool_value = self.compile_expr(&args[7])?.into_int_value();
            let object = self.compile_expr(&args[8])?.into_pointer_value();
            let native_descriptor = self.compile_expr(&args[9])?.into_pointer_value();
            self.clear_pending_native_text()?;
            for (slot, value) in [
                (self.pending_exception_native_text().as_pointer_value(),
                    self.builder.build_select(same, native_text, ptr.const_null(), "rethrow_native_text")
                        .map_err(|error| error.to_string())?),
                (self.pending_exception_aggregate_errors().as_pointer_value(),
                    self.builder.build_select(same, aggregate, ptr.const_null(), "rethrow_aggregate")
                        .map_err(|error| error.to_string())?),
                (self.pending_exception_object().as_pointer_value(),
                    self.builder.build_select(same, object, ptr.const_null(), "rethrow_object")
                        .map_err(|error| error.to_string())?),
            ] {
                self.builder.build_store(slot, value).map_err(|error| error.to_string())?;
            }
            let tag = self.builder.build_select(same, tag, self.context.i64_type().const_int(4, false),
                "rethrow_tag").map_err(|error| error.to_string())?;
            self.builder.build_store(self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(), tag)
                .map_err(|error| error.to_string())?;
            self.builder.build_store(self.pending_exception_value(PENDING_EXCEPTION_F64_SYMBOL).as_pointer_value(), f64_value)
                .map_err(|error| error.to_string())?;
            self.builder.build_store(self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL).as_pointer_value(), i64_value)
                .map_err(|error| error.to_string())?;
            self.builder.build_store(self.pending_exception_value(PENDING_EXCEPTION_BOOL_SYMBOL).as_pointer_value(), bool_value)
                .map_err(|error| error.to_string())?;
            let native_descriptor = self.builder.build_select(same, native_descriptor, ptr.const_null(), "rethrow_native_exception")
                .map_err(|error| error.to_string())?;
            self.builder.build_store(self.pending_exception_native().as_pointer_value(), native_descriptor)
                .map_err(|error| error.to_string())?;
            return Ok(val);
        }
        let snapshot_origin = snapshot_caught.and_then(|args| {
            if let HirExpr::Lit(HirLit::Str(name)) = &args[1] {
                Some(HirExpr::Var(name.clone()))
            } else { None }
        });
        let provenance_expr = snapshot_origin.as_ref().unwrap_or(expr);
        if self.restore_caught_exception_tuple(val, provenance_expr)? {
            return Ok(val);
        }
        // A text-only trusted marker may follow a finalizer which changed the
        // pending exception globals. Discard that stale tuple; the distinct
        // published marker is emitted only after the source throw's setters.
        if !published_exception_tuple {
            self.clear_pending_native_text()?;
            if text_only_packet {
                let ptr = self.context.ptr_type(AddressSpace::default());
                self.builder.build_store(self.pending_exception_object().as_pointer_value(), ptr.const_null())
                    .map_err(|error| error.to_string())?;
                self.builder.build_store(
                    self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
                    self.context.i64_type().const_int(4, false),
                ).map_err(|error| error.to_string())?;
                self.builder.build_store(
                    self.pending_exception_value(PENDING_EXCEPTION_F64_SYMBOL).as_pointer_value(),
                    self.context.f64_type().const_zero(),
                ).map_err(|error| error.to_string())?;
                self.builder.build_store(
                    self.pending_exception_value(PENDING_EXCEPTION_I64_SYMBOL).as_pointer_value(),
                    self.context.i64_type().const_zero(),
                ).map_err(|error| error.to_string())?;
                self.builder.build_store(
                    self.pending_exception_value(PENDING_EXCEPTION_BOOL_SYMBOL).as_pointer_value(),
                    self.context.bool_type().const_zero(),
                ).map_err(|error| error.to_string())?;
            }
        }
        if text_only_packet {
            self.mark_pending_native_text(val)?;
        } else if let HirExpr::Var(name) = provenance_expr {
            if let Some((catch_slot, native_slot, _, _, _)) = self.catch_native_text.get(name) {
                if self.variables.get(name).map(|(slot, _)| slot) == Some(catch_slot) {
                    let provenance = self.builder.build_load(
                        self.context.ptr_type(AddressSpace::default()), *native_slot,
                        "rethrown_native_text_provenance",
                    ).map_err(|error| error.to_string())?;
                    self.mark_pending_native_text(provenance)?;
                    if let Some((aggregate_slot, _)) = self.variables.get(&format!("{name}__thaw_exception_aggregate")) {
                        let aggregate = self.builder.build_load(
                            self.context.ptr_type(AddressSpace::default()), *aggregate_slot,
                            "rethrown_aggregate_errors",
                        ).map_err(|error| error.to_string())?;
                        self.builder.build_store(self.pending_exception_aggregate_errors().as_pointer_value(), aggregate)
                            .map_err(|error| error.to_string())?;
                    }
                }
            }
        }
        Ok(val)
    }

    /// Compiles a `return` operand. A `JsValue` return is an owned (+1) handle: a call result already is,
    /// but a variable, field or other borrowed read is retained so the receiver (for example a callback
    /// adapter, which releases the result once it is encoded) may always drop one reference.
    pub(super) fn compile_owned_return_value(&mut self, expr: &HirExpr) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_owned_return(expr, false)
    }

    /// The async-function form: the result a callback finisher releases is owned for every async function.
    pub(super) fn compile_owned_async_return_value(&mut self, expr: &HirExpr) -> Result<BasicValueEnum<'ctx>, String> {
        self.compile_owned_return(expr, true)
    }

    fn compile_owned_return(&mut self, expr: &HirExpr, any_function: bool) -> Result<BasicValueEnum<'ctx>, String> {
        let value = self.compile_expr(expr)?;
        // only lambdas (the callbacks whose adapters release their result) return owned handles; a named
        // function keeps returning its borrowed argument as is, and its callers do not release the result
        let in_lambda = self
            .current_function()
            .get_name()
            .to_str()
            .is_ok_and(|name| name.starts_with("__thaw_lambda"));
        if (in_lambda || any_function)
            && self.expr_hir_type(expr) == Some(HirType::JsValue)
            && value.is_int_value()
            && !jsvalue_expr_is_fresh(expr)
        {
            self.builder
                .build_call(
                    self.module.get_function("thaw_tjs_retain_handle").unwrap(),
                    &[value.into()],
                    "retain_returned_jsvalue",
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(value)
    }

    fn compile_stmt(&mut self, stmt: &HirStmt) -> Result<bool, String> {
        match stmt {
            HirStmt::Expr(expr) => {
                if let HirExpr::FfiCall(sig, args) = expr {
                    if sig.ret == HirType::Void {
                        self.compile_ffi_call(sig, args)?;
                        return Ok(false);
                    }
                }
                if self.promise_expression_needs_discard(expr) {
                    self.compile_and_discard_promise_expression(expr)?;
                    return Ok(false);
                }
                self.last_call_borrowed_jsvalue_args = None;
                let discard_frame_depth = self.owned_json_discard_frames.len();
                self.begin_owned_json_discard_frame();
                let value = match self.compile_expr(expr) {
                    Ok(value) => value,
                    Err(error) => {
                        self.owned_json_discard_frames.truncate(discard_frame_depth);
                        return Err(error);
                    }
                };
                let result_type = self.expr_hir_type(expr);
                self.discard_owned_json_statement_result(expr, value, result_type.clone())?;
                if (matches!(expr, HirExpr::Call(..) | HirExpr::DynamicCall(..)) || discarded_checked_call(expr))
                    && result_type == Some(HirType::JsValue)
                {
                    // A discarded result that aliases a borrowed JsValue argument (a decorator
                    // `Mark(token)` returning its parameter) must not be released: the caller still
                    // owns that reference. The borrowed arguments are the exact SSA values recorded
                    // when the call was built (see `build_call_with`), so no argument is re-evaluated.
                    let recorded = match expr {
                        HirExpr::Call(_, args) => self
                            .last_call_borrowed_jsvalue_args
                            .take()
                            .filter(|(ptr, len, _)| *ptr == args.as_ptr() && *len == args.len())
                            .map(|(_, _, values)| values),
                        _ => None,
                    };
                    match recorded {
                        None => {
                            self.builder
                                .build_call(
                                    self.module.get_function("thaw_tjs_release_handle").unwrap(),
                                    &[value.into()],
                                    "release_discarded_dynamic_value",
                                )
                                .map_err(|error| error.to_string())?;
                        }
                        Some(arg_values) => {
                            let function = self.current_function();
                            let release_bb = self
                                .context
                                .append_basic_block(function, "release_discarded_dynamic_value_block");
                            let skip_bb = self
                                .context
                                .append_basic_block(function, "discarded_dynamic_value_aliased");
                            let result_bits = value.into_int_value();
                            let mut aliased = self.context.bool_type().const_zero();
                            for arg_bits in arg_values {
                                let same = self
                                    .builder
                                    .build_int_compare(
                                        inkwell::IntPredicate::EQ,
                                        result_bits,
                                        arg_bits,
                                        "discarded_result_is_argument",
                                    )
                                    .map_err(|error| error.to_string())?;
                                aliased = self
                                    .builder
                                    .build_or(aliased, same, "discarded_result_aliases_argument")
                                    .map_err(|error| error.to_string())?;
                            }
                            self.builder
                                .build_conditional_branch(aliased, skip_bb, release_bb)
                                .map_err(|error| error.to_string())?;
                            self.builder.position_at_end(release_bb);
                            self.builder
                                .build_call(
                                    self.module.get_function("thaw_tjs_release_handle").unwrap(),
                                    &[value.into()],
                                    "release_discarded_dynamic_value",
                                )
                                .map_err(|error| error.to_string())?;
                            self.builder
                                .build_unconditional_branch(skip_bb)
                                .map_err(|error| error.to_string())?;
                            self.builder.position_at_end(skip_bb);
                        }
                    }
                }
                Ok(false)
            }

            HirStmt::Return(value) => {
                // A `return` nested in a loop body or other plain statement of an
                // async segment settles the function's Promise: store the result
                // into the frame and resolve the completion, as the segment-level
                // guarded return does.
                if let Some((frame, ret)) = self
                    .active_async_completion
                    .and_then(|completion| self.async_return_frames.get(&completion).cloned().map(|f| (completion, f)))
                    .map(|(completion, (frame, ret))| ((completion, frame), ret))
                {
                    let (completion, frame) = frame;
                    match value {
                        Some(expr) if ret != HirType::Void => {
                            let result = self.compile_owned_async_return_value(expr)?;
                            let result_slot =
                                self.async_frame_field(frame, ASYNC_RESULT_OFFSET, "async_result")?;
                            self.builder
                                .build_store(result_slot, result)
                                .map_err(|e| e.to_string())?;
                        }
                        None if ret == HirType::Void => {}
                        Some(_) => {
                            return Err(
                                "void frame-split async function cannot return a value".to_string()
                            )
                        }
                        None => {
                            return Err(
                                "value-returning frame-split async function cannot use `return;`"
                                    .to_string(),
                            )
                        }
                    }
                    let function = self.current_function();
                    let result = if ret == HirType::Void {
                        frame
                    } else {
                        self.async_frame_field(frame, ASYNC_RESULT_OFFSET, "async_result")?
                    };
                    self.resolve_async_completion(
                        completion,
                        result,
                        &ret,
                        function.get_type().get_return_type().is_some(),
                    )?;
                    return Ok(true);
                }
                match value {
                    Some(expr) => {
                        if self.current_function().get_type().get_return_type().is_none() {
                            self.compile_expr(expr)?;
                            self.emit_stack_promise_cleanup()?;
                            self.builder.build_return(None).map_err(|e| e.to_string())?;
                            return Ok(true);
                        }
                        let expr_ty = self.expr_hir_type(expr);
                        let val = match expr_ty {
                            Some(result_type @ HirType::Promise(_)) => {
                                self.compile_native_promise_result_for_return(expr, &result_type)?
                            }
                            Some(HirType::Union(members))
                                if members.iter().any(|member| matches!(member, HirType::Promise(_))) =>
                            {
                                self.compile_native_promise_result_for_return(
                                    expr,
                                    &HirType::Union(members),
                                )?
                            }
                            _ => self.compile_owned_return_value(expr)?,
                        };
                        self.emit_stack_promise_cleanup()?;
                        self.builder
                            .build_return(Some(&val))
                            .map_err(|e| e.to_string())?;
                    }
                    None => {
                        self.emit_stack_promise_cleanup()?;
                        self.builder.build_return(None).map_err(|e| e.to_string())?;
                    }
                }
                Ok(true)
            }

            HirStmt::Let(name, ty, expr) => {
                if self.for_iteration_frame_slots.contains_key(name) {
                    self.store_for_iteration_cell(name, ty, expr)?;
                    return Ok(false);
                }
                let llvm_ty = self.basic_type(ty)?;
                // A `Let` for a name that's already bound to an async-frame
                // slot (`bind_async_frame_locals` sets this up before a
                // segment's own statements run -- see `async_frames/
                // codegen.rs`) must store into that *same* slot rather than
                // allocating a fresh one: this exact statement is the
                // declaration inside a loop's body, re-executed on every
                // iteration/resume, and the whole point of frame-backing it
                // is for its storage to survive the suspend/resume boundary
                // between iterations. Allocating a new ordinary stack cell
                // here instead (as this code used to do unconditionally)
                // silently rebinds `self.variables[name]` away from the
                // frame slot to one hoisted into the *current* physical
                // function's entry block -- valid only for that one
                // invocation of `resume`, not across the separate
                // invocation the next loop iteration's resume causes. Any
                // closure that captured `name` between this point and the
                // next iteration (real example: the closure `&&`/`||`
                // desugars into, `wrap_call_argument_bindings`) ends up
                // holding a dangling pointer into a stack frame that's
                // already gone, reading garbage on the next iteration --
                // silently wrong values, or a crash, depending on what
                // happens to occupy that stack slot afterward.
                let existing_frame_cell = self
                    .variables
                    .get(name)
                    .filter(|(cell, _)| self.async_frame_cells.contains(cell))
                    .map(|(cell, _)| *cell);
                let existing_arena_cell = self.arena_variables.contains(name)
                    .then(|| self.variables.get(name).map(|(cell, _)| *cell)).flatten();
                let slot = match existing_frame_cell.or(existing_arena_cell) {
                    Some(cell) => cell,
                    None => self.allocate_variable_cell(llvm_ty, name)?,
                };
                if existing_frame_cell.is_some() {
                    let owner = *self.async_frame_slot_owners.get(&slot)
                        .ok_or_else(|| format!("missing async frame owner for `{name}`"))?;
                    self.compile_and_store_arena_promise_expression(owner, slot, ty, expr)?;
                } else if existing_arena_cell.is_some() {
                    self.compile_and_store_arena_promise_expression(slot, slot, ty, expr)?;
                } else if matches!(ty, HirType::Promise(_)) {
                    self.register_stack_promise_slot(slot, name)?;
                    self.compile_and_store_stack_promise_expression(slot, expr)?;
                } else {
                    let val = self.compile_expr_named(name, expr)?;
                    // A `RecursiveClosure` initializer already allocated the arena cell
                    // the closures inside it captured and stored the value there; keep
                    // that cell as the variable instead of rebinding it to the
                    // statement's stack slot (later closures would otherwise capture a
                    // stack address that dies with this function).
                    let recursive_cell = matches!(expr, HirExpr::RecursiveClosure(self_name, ..) if self_name == name)
                        .then(|| self.arena_variables.contains(name)
                            .then(|| self.variables.get(name).map(|(cell, _)| *cell)).flatten())
                        .flatten();
                    if let Some(cell) = recursive_cell {
                        self.variables.insert(name.clone(), (cell, llvm_ty));
                        self.variable_hir_types.insert(name.clone(), ty.clone());
                        return Ok(false);
                    }
                    self.builder.build_store(slot, val).map_err(|e| e.to_string())?;
                }
                self.variables.insert(name.clone(), (slot, llvm_ty));
                self.variable_hir_types.insert(name.clone(), ty.clone());
                Ok(false)
            }

            HirStmt::If(cond, then_branch, else_branch) => {
                self.compile_if(cond, then_branch, else_branch)
            }

            HirStmt::While(cond, body) => self.compile_while(cond, body),

            HirStmt::Break => {
                let scope = self.loop_scopes.last().ok_or("`break` used outside a loop")?;
                let break_target = scope.break_target;
                self.emit_stack_promise_cleanup_except(&scope.promise_boundary.clone())?;
                self.builder
                    .build_unconditional_branch(break_target)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }

            HirStmt::BreakDepth(depth) => {
                let index = self.loop_scopes.len().checked_sub(depth + 1)
                    .ok_or("labeled `break` target is outside the active loop stack")?;
                let scope = &self.loop_scopes[index];
                let break_target = scope.break_target;
                self.emit_stack_promise_cleanup_except(&scope.promise_boundary.clone())?;
                self.builder
                    .build_unconditional_branch(break_target)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }

            HirStmt::Continue => {
                let scope = self.loop_scopes.last().ok_or("`continue` used outside a loop")?;
                let continue_target = scope.continue_target;
                self.emit_stack_promise_cleanup_except(&scope.promise_boundary.clone())?;
                self.builder
                    .build_unconditional_branch(continue_target)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }

            HirStmt::ContinueDepth(depth) => {
                let index = self.loop_scopes.len().checked_sub(depth + 1)
                    .ok_or("labeled `continue` target is outside the active loop stack")?;
                let scope = &self.loop_scopes[index];
                let continue_target = scope.continue_target;
                self.emit_stack_promise_cleanup_except(&scope.promise_boundary.clone())?;
                self.builder
                    .build_unconditional_branch(continue_target)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }

            HirStmt::Throw(expr) => {
                self.compiled_throw = true;
                let val = self.compile_throw_text(expr)?;
                self.builder
                    .build_store(self.pending_exception().as_pointer_value(), val)
                    .map_err(|e| e.to_string())?;
                if let Some(catch) = self.catch_stack.last().cloned() {
                    self.emit_fresh_event_key_cleanup_before_catch(Some(self.catch_stack.len() - 1))?;
                    self.emit_stack_promise_cleanup_except(&catch.promise_boundary)?;
                    self.builder
                        .build_unconditional_branch(catch.target)
                        .map_err(|e| e.to_string())?;
                } else {
                    self.emit_fresh_event_key_cleanup_before_catch(None)?;
                    self.build_default_return()?;
                }
                Ok(true)
            }

            HirStmt::Try(body, catch_name, catch_body, hidden_tag) => {
                self.compiled_throw = true;
                self.compile_try(body, catch_name, catch_body, hidden_tag.as_deref())
            }
            HirStmt::Finally(body, suspended) => {
                if *suspended > self.catch_stack.len() {
                    return Err("finally suspends more lexical catches than are active".into());
                }
                let at = self.catch_stack.len() - suspended;
                let handlers = self.catch_stack.split_off(at);
                let result = self.compile_block(body);
                // Nested compilation may return an error before its own pop.
                // Restore the lexical stack exactly on both paths.
                self.catch_stack.truncate(at);
                self.catch_stack.extend(handlers);
                result
            }
        }
    }

    fn compile_if(
        &mut self,
        cond: &HirExpr,
        then_branch: &[HirStmt],
        else_branch: &[HirStmt],
    ) -> Result<bool, String> {
        let mut branches = then_branch.to_vec();
        branches.extend_from_slice(else_branch);
        self.prepromote_branch_captures(cond, &branches)?;
        let function = self.current_function();
        let cond_val = self.compile_expr(cond)?.into_int_value();

        let then_bb = self.context.append_basic_block(function, "then");
        let else_bb = self.context.append_basic_block(function, "else");
        let merge_bb = self.context.append_basic_block(function, "ifcont");

        self.builder
            .build_conditional_branch(cond_val, then_bb, else_bb)
            .map_err(|e| e.to_string())?;

        let variables_before_branches = self.variables.clone();
        let native_text_before_branches = self.catch_native_text.clone();
        let arena_variables_before_branches = self.arena_variables.clone();
        let promise_slots_before_branches = self.stack_promise_slots.clone();
        self.builder.position_at_end(then_bb);
        let then_result = self.compile_block(then_branch);
        let then_terminated = match then_result {
            Ok(terminated) => terminated,
            Err(error) => {
                self.stack_promise_slots = promise_slots_before_branches;
                return Err(error);
            }
        };
        let then_variables = self.variables.clone();
        let then_native_text = self.catch_native_text.clone();
        let then_arena_variables = self.arena_variables.clone();
        let then_promise_slots = self.stack_promise_slots.clone();
        if !then_terminated {
            self.builder
                .build_unconditional_branch(merge_bb)
                .map_err(|e| e.to_string())?;
        } else {
            self.variables = variables_before_branches.clone();
            self.catch_native_text = native_text_before_branches.clone();
            self.arena_variables = arena_variables_before_branches.clone();
        }

        // Code generation for sibling arms must begin from the same physical
        // owner table. A promotion or abrupt exit in the first arm must not
        // erase cleanup records from the second arm.
        self.stack_promise_slots = promise_slots_before_branches.clone();
        self.builder.position_at_end(else_bb);
        let else_result = self.compile_block(else_branch);
        let else_terminated = match else_result {
            Ok(terminated) => terminated,
            Err(error) => {
                self.stack_promise_slots = promise_slots_before_branches;
                return Err(error);
            }
        };
        let else_promise_slots = self.stack_promise_slots.clone();
        if !else_terminated {
            self.builder
                .build_unconditional_branch(merge_bb)
                .map_err(|e| e.to_string())?;
        } else if !then_terminated {
            self.variables = then_variables;
            self.catch_native_text = then_native_text;
            self.arena_variables = then_arena_variables;
        }

        self.builder.position_at_end(merge_bb);
        if then_terminated && else_terminated {
            self.stack_promise_slots = promise_slots_before_branches;
            // merge_bb has no predecessors; give it a terminator so the
            // module stays valid IR, then report that this whole
            // if-statement terminates its enclosing block.
            self.builder
                .build_unreachable()
                .map_err(|e| e.to_string())?;
            Ok(true)
        } else {
            self.stack_promise_slots = Self::merge_live_stack_promise_slots(
                !then_terminated,
                &then_promise_slots,
                !else_terminated,
                &else_promise_slots,
            );
            Ok(false)
        }
    }

    fn merge_live_stack_promise_slots(
        then_live: bool,
        then_slots: &HashMap<PointerValue<'ctx>, PointerValue<'ctx>>,
        else_live: bool,
        else_slots: &HashMap<PointerValue<'ctx>, PointerValue<'ctx>>,
    ) -> HashMap<PointerValue<'ctx>, PointerValue<'ctx>> {
        let mut merged = HashMap::new();
        if then_live {
            merged.extend(then_slots.iter().map(|(slot, flag)| (*slot, *flag)));
        }
        if else_live {
            merged.extend(else_slots.iter().map(|(slot, flag)| (*slot, *flag)));
        }
        merged
    }

    fn compile_while(&mut self, cond: &HirExpr, body: &[HirStmt]) -> Result<bool, String> {
        let counter = self.counted_index.take();
        let registered = self.register_string_appends(cond, body)?;
        let result = self
            .compile_int_loop(cond, body, |compiler| compiler.compile_while_inner(cond, body, None))
            .unwrap_or_else(|| self.compile_while_inner(cond, body, counter.as_deref()));
        for cell in registered {
            self.string_append_states.remove(&cell);
        }
        result
    }

    /// `var` is one binding for the whole function: give a captured one declared inside this loop
    /// its cell before the loop, or each iteration's closure would take its own.
    fn preallocate_captured_vars(&mut self, cond: &HirExpr, body: &[HirStmt]) -> Result<(), String> {
        fn scan<'a>(
            stmts: &'a [HirStmt],
            vars: &mut std::collections::BTreeSet<&'a str>,
            types: &mut std::collections::BTreeMap<&'a str, &'a HirType>,
        ) {
            for stmt in stmts {
                match stmt {
                    HirStmt::Expr(HirExpr::Call(callee, args)) => {
                        if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_var_bindings") {
                            vars.extend(args.iter().filter_map(|arg| match arg {
                                HirExpr::Lit(HirLit::Str(name)) => Some(name.as_str()),
                                _ => None,
                            }));
                        }
                    }
                    HirStmt::Let(name, ty, _) => {
                        types.insert(name, ty);
                    }
                    HirStmt::If(_, first, second) | HirStmt::Try(first, _, second, _) => {
                        scan(first, vars, types);
                        scan(second, vars, types);
                    }
                    HirStmt::While(_, body) | HirStmt::Finally(body, _) => scan(body, vars, types),
                    _ => {}
                }
            }
        }
        let (mut vars, mut types) = Default::default();
        scan(body, &mut vars, &mut types);
        if vars.is_empty() {
            return Ok(());
        }
        for name in thaw_hir::closure_captured_names_in_while(cond, body) {
            let (true, Some(hir_ty)) = (vars.contains(name.as_str()), types.get(name.as_str()))
            else {
                continue;
            };
            if self.variables.contains_key(&name) || self.global_variables.contains_key(&name) {
                continue;
            }
            let ty = self.basic_type(hir_ty)?;
            let cell = self.allocate_arena_cell(ty, &name)?;
            self.builder
                .build_store(cell, ty.const_zero())
                .map_err(|error| error.to_string())?;
            self.variables.insert(name.clone(), (cell, ty));
            self.variable_hir_types.insert(name.clone(), (*hir_ty).clone());
            self.arena_variables.insert(name);
        }
        Ok(())
    }

    fn compile_while_inner(
        &mut self,
        cond: &HirExpr,
        body: &[HirStmt],
        counter: Option<&str>,
    ) -> Result<bool, String> {
        let function = self.current_function();

        let header_bb = self.context.append_basic_block(function, "whilecond");
        let body_bb = self.context.append_basic_block(function, "whilebody");
        let after_bb = self.context.append_basic_block(function, "whileend");

        // Eagerly promote every pre-loop variable EITHER side's own
        // closure would otherwise reactively promote on first capture --
        // done here, before either side is compiled and before this
        // loop's own `loop_promotion_scopes` entry is pushed, so
        // `promote_variable_to_arena_cell`'s existing logic (no outer
        // loop scope -> `allocate_arena_cell`, the function entry block;
        // an outer loop scope active -> `build_arena_cell` at the
        // current builder position, still `preheader_bb` here, before
        // its terminator) places the cell correctly regardless of
        // nesting. Without this, whichever side's own closure compiles
        // first (currently always the body) reactively promotes the
        // variable, leaving the *other* side -- compiled from a
        // `variables_before_body` snapshot taken before that promotion
        // -- reading a stale, un-promoted cell (round24's `.test()`/
        // `.lastIndex` staleness bug). See `closure_captured_names_in_
        // while`'s own doc comment for why simply reordering cond/body
        // compilation instead (tried in round38, reverted) isn't safe:
        // it just moves the identical bug to the mirror-image case
        // (`for...of` over a sparse array desugars to this same `while`
        // shape, with its own index-normalization closure promoting from
        // the body side).
        for name in thaw_hir::closure_captured_names_in_while(cond, body) {
            let Some(hir_ty) = self.variable_hir_types.get(&name).cloned() else {
                continue;
            };
            self.prepromote_variable_to_arena_cell(&name, &hir_ty)?;
        }
        self.preallocate_captured_vars(cond, body)?;
        let counter = self.integer_counter(cond, body, counter)?;

        // A checked native Promise capture can split the incoming block
        // into retain-failed and retain-ready successors. Later loop
        // promotions must use the actual successor that branches to the
        // header, not the predecessor of that ownership check.
        let preheader_bb = self.builder.get_insert_block().unwrap();

        self.builder
            .build_unconditional_branch(header_bb)
            .map_err(|e| e.to_string())?;

        let variables_before_body = self.variables.clone();
        let promise_slots_before_body = self.stack_promise_slots.clone();
        let native_text_before_body = self.catch_native_text.clone();
        let variable_types_before_body = self.variable_hir_types.clone();
        let arena_variables_before_body = self.arena_variables.clone();
        let loop_scope_depth = self.loop_scopes.len();
        let promotion_scope_index = self.loop_promotion_scopes.len();
        self.builder.position_at_end(body_bb);
        self.loop_scopes.push(LoopScope {
            continue_target: header_bb,
            break_target: after_bb,
            promise_boundary: promise_slots_before_body.keys().copied().collect(),
        });
        self.loop_promotion_scopes.push(LoopPromotionScope {
            preheader: preheader_bb,
            variables: variables_before_body.keys().cloned().collect(),
            catches: CatchContext {
                scopes: self.catch_stack.clone(),
            },
            stack_promise_slots: promise_slots_before_body.clone(),
            outer_loops: self.loop_scopes[..loop_scope_depth].to_vec(),
        });
        let body_result = self.compile_block(body);
        let body_terminated = match body_result {
            Ok(terminated) => terminated,
            Err(error) => {
                let restored_slots = self.loop_promotion_scopes[promotion_scope_index]
                    .stack_promise_slots.clone();
                self.loop_scopes.truncate(loop_scope_depth);
                self.loop_promotion_scopes.truncate(promotion_scope_index);
                self.stack_promise_slots = restored_slots;
                return Err(error);
            }
        };
        self.loop_scopes.truncate(loop_scope_depth);
        self.stack_promise_slots = self.loop_promotion_scopes[promotion_scope_index]
            .stack_promise_slots.clone();
        if !body_terminated {
            if let Some((_, integer)) = counter {
                self.advance_integer_counter(integer)?;
            }
            self.builder
                .build_unconditional_branch(header_bb)
                .map_err(|e| e.to_string())?;
        }

        let body_variables = std::mem::replace(&mut self.variables, variables_before_body.clone());
        self.catch_native_text = native_text_before_body;
        let body_arena_variables =
            std::mem::replace(&mut self.arena_variables, arena_variables_before_body);
        self.variable_hir_types = variable_types_before_body;
        for name in variables_before_body.keys() {
            if body_arena_variables.contains(name) {
                if let Some(variable) = body_variables.get(name) {
                    self.variables.insert(name.clone(), *variable);
                    self.arena_variables.insert(name.clone());
                }
            }
        }

        self.builder.position_at_end(header_bb);
        if let Some((cell, integer)) = counter {
            self.publish_integer_counter(cell, integer)?;
        }
        self.reload_fresh_cells()?;
        let poll_index = self.emit_arena_poll()?;
        if self.worker_stop_polls {
            self.emit_worker_stop_poll()?;
        }
        // The condition block, like the body, is re-entered on every
        // iteration via the backward branch below -- so a closure built
        // while compiling `cond` that captures a pre-loop variable needs
        // the same loop-promotion treatment as one built in the body
        // (`loop_promotion_scopes` must still be active here). Otherwise
        // a mutating capture (e.g. `any`-typed RegExp `.exec()`'s
        // `lastIndex` write-back) gets re-snapshotted from the
        // still-stale original variable at the top of every iteration,
        // discarding the previous iteration's write before it's ever
        // read back.
        let cond_result = self.compile_expr(cond);
        self.loop_promotion_scopes.truncate(promotion_scope_index);
        let cond_val = cond_result?.into_int_value();
        let forever = matches!(cond, HirExpr::Lit(HirLit::Bool(true)));
        if forever {
            self.builder.build_unconditional_branch(body_bb).map_err(|e| e.to_string())?;
        } else {
            self.builder
                .build_conditional_branch(cond_val, body_bb, after_bb)
                .map_err(|e| e.to_string())?;
        }

        self.drop_idle_arena_poll(poll_index, header_bb);
        self.builder.position_at_end(after_bb);
        // `while (true)` with no `break` aimed at it never reaches `after_bb`, so
        // it terminates the enclosing block (a value-returning function may end
        // with it). Any other loop's condition can be false on the first check.
        if forever && after_bb.get_first_use().is_none() {
            self.builder.build_unreachable().map_err(|e| e.to_string())?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Pack the original exception tuple into the ordinary catch value.
    /// Used both by lexical try/catch and by split async catch frames.
    #[allow(clippy::too_many_arguments)]
    fn build_caught_exception_carrier(
        &mut self,
        text: PointerValue<'ctx>,
        owner: PointerValue<'ctx>,
        native: PointerValue<'ctx>,
        exception_tag: IntValue<'ctx>,
        number: FloatValue<'ctx>,
        bigint: IntValue<'ctx>,
        boolean: IntValue<'ctx>,
        share_json: bool,
    ) -> Result<StructValue<'ctx>, String> {
        let i64_ty = self.context.i64_type();
        if share_json { self.tracks_owned_json_roots = true; }
        let selected_owner = if share_json {
            let is_json = self.builder.build_int_compare(inkwell::IntPredicate::EQ,
                exception_tag, i64_ty.const_int(7, false), "caught_is_json")
                .map_err(|e| e.to_string())?;
            let function = self.current_function();
            let share_block = self.context.append_basic_block(function, "caught_share_json");
            let passthrough_block = self.context.append_basic_block(function, "caught_keep_native_owner");
            let join_block = self.context.append_basic_block(function, "caught_owner_ready");
            self.builder.build_conditional_branch(is_json, share_block, passthrough_block)
                .map_err(|e| e.to_string())?;
            self.builder.position_at_end(share_block);
            let shared = self.builder.build_call(
                self.module.get_function("thaw_json_share").unwrap(),
                &[owner.into()], "caught_json_share",
            ).map_err(|e| e.to_string())?.try_as_basic_value().basic()
                .ok_or("JSON exception share returned no value")?;
            let rooted = self.builder.build_call(
                self.module.get_function("thaw_json_track_arena_owned_root").unwrap(),
                &[shared.into()], "caught_json_arena_root",
            ).map_err(|e| e.to_string())?.try_as_basic_value().basic()
                .ok_or("JSON exception root returned no value")?;
            // track_arena_owned_root destroys its input on failure itself.
            let rooted = self.compile_check_json_host_error(rooted, None)?.into_pointer_value();
            let share_end = self.builder.get_insert_block().ok_or("missing JSON share block")?;
            self.builder.build_unconditional_branch(join_block).map_err(|e| e.to_string())?;
            self.builder.position_at_end(passthrough_block);
            self.builder.build_unconditional_branch(join_block).map_err(|e| e.to_string())?;
            self.builder.position_at_end(join_block);
            let selected = self.builder.build_phi(self.context.ptr_type(AddressSpace::default()),
                "caught_owned_json_or_native").map_err(|e| e.to_string())?;
            selected.add_incoming(&[(&rooted, share_end), (&owner, passthrough_block)]);
            selected.as_basic_value().into_pointer_value()
        } else {
            owner
        };
        self.pack_caught_exception_carrier(
            text, owner, native, exception_tag, number, bigint, boolean, selected_owner,
        )
    }

    /// The part of `build_caught_exception_carrier` that needs no JSON sharing, so
    /// split async catch frames (which already own their JSON) can call it through `&self`.
    #[allow(clippy::too_many_arguments)]
    fn pack_caught_exception_carrier(
        &self,
        text: PointerValue<'ctx>,
        owner: PointerValue<'ctx>,
        native: PointerValue<'ctx>,
        exception_tag: IntValue<'ctx>,
        number: FloatValue<'ctx>,
        bigint: IntValue<'ctx>,
        boolean: IntValue<'ctx>,
        selected_owner: PointerValue<'ctx>,
    ) -> Result<StructValue<'ctx>, String> {
        let i64_ty = self.context.i64_type();
        let i8_ty = self.context.i8_type();
        let number_bits = self.builder.build_bit_cast(number, i64_ty, "caught_number_bits")
            .map_err(|e| e.to_string())?.into_int_value();
        let bool_bits = self.builder.build_int_z_extend(boolean, i64_ty, "caught_bool_bits")
            .map_err(|e| e.to_string())?;
        let text_bits = self.builder.build_ptr_to_int(text, i64_ty, "caught_text_bits")
            .map_err(|e| e.to_string())?;
        let owner_bits = self.builder.build_ptr_to_int(owner, i64_ty, "caught_owner_bits")
            .map_err(|e| e.to_string())?;
        // Lexical catches may receive a borrowed JSON Box and must share it.
        // A split async catch uses the runtime pending-transfer API before its
        // source Promise dies; that Box is already independently arena-rooted.
        let json_bits = self.builder.build_ptr_to_int(selected_owner,
            i64_ty, "caught_json_bits").map_err(|e| e.to_string())?;
        // Exception tags 1..8 map to union members 0..5,7,8; native tags
        // 20..29 map to the private checked-projection member 9.
        // Tag 0 with an owner pointer is the native Object member (6);
        // legacy text-only tag 0 remains a String member (3).
        let owner_present = self.builder.build_is_not_null(owner, "caught_owner_present")
            .map_err(|e| e.to_string())?;
        let mut union_tag = self.builder.build_select(owner_present,
            i8_ty.const_int(6, false), i8_ty.const_int(3, false), "caught_default_tag")
            .map_err(|e| e.to_string())?.into_int_value();
        let mut payload = self.builder.build_select(owner_present, owner_bits,
            text_bits, "caught_default_payload")
            .map_err(|e| e.to_string())?.into_int_value();
        for (exception_kind, union_kind, bits) in [
            (1u64, 0u64, number_bits),
            (2, 1, bigint),
            (3, 2, bool_bits),
            (4, 3, text_bits),
            (5, 4, i64_ty.const_zero()),
            (6, 5, i64_ty.const_zero()),
            (7, 7, json_bits),
            (8, 8, bigint),
        ] {
            let active = self.builder.build_int_compare(inkwell::IntPredicate::EQ,
                exception_tag, i64_ty.const_int(exception_kind, false), "caught_kind")
                .map_err(|e| e.to_string())?;
            union_tag = self.builder.build_select(active, i8_ty.const_int(union_kind, false),
                union_tag, "select_caught_tag").map_err(|e| e.to_string())?.into_int_value();
            payload = self.builder.build_select(active, bits, payload, "select_caught_payload")
                .map_err(|e| e.to_string())?.into_int_value();
        }
        let native_low = self.builder.build_int_compare(
            inkwell::IntPredicate::UGE, exception_tag, i64_ty.const_int(20, false),
            "caught_native_tag_low",
        ).map_err(|e| e.to_string())?;
        let native_high = self.builder.build_int_compare(
            inkwell::IntPredicate::ULE, exception_tag, i64_ty.const_int(29, false),
            "caught_native_tag_high",
        ).map_err(|e| e.to_string())?;
        let native_active = self.builder.build_and(native_low, native_high, "caught_native_tag")
            .map_err(|e| e.to_string())?;
        let native_bits = self.builder.build_ptr_to_int(native, i64_ty, "caught_native_bits")
            .map_err(|e| e.to_string())?;
        union_tag = self.builder.build_select(native_active, i8_ty.const_int(9, false), union_tag,
            "select_native_caught_tag").map_err(|e| e.to_string())?.into_int_value();
        payload = self.builder.build_select(native_active, native_bits, payload,
            "select_native_caught_payload").map_err(|e| e.to_string())?.into_int_value();
        let union_ty = self.basic_type(&thaw_hir::caught_exception_carrier_type())?.into_struct_type();
        let tagged = self.builder.build_insert_value(union_ty.get_undef(), union_tag,
            0, "caught_union_tag").map_err(|e| e.to_string())?.into_struct_value();
        self.builder.build_insert_value(tagged, payload,
            1, "caught_union_payload").map(|value| value.into_struct_value())
            .map_err(|e| e.to_string())
    }

    fn compile_try(
        &mut self,
        body: &[HirStmt],
        catch_name: &str,
        catch_body: &[HirStmt],
        hidden_tag: Option<&str>,
    ) -> Result<bool, String> {
        // Either arm may be skipped at run time, so a capture promoted lazily inside one would
        // leave the arena cell uninitialised for code after the `try`. Promote up front.
        let arms: Vec<HirStmt> = body.iter().chain(catch_body).cloned().collect();
        self.prepromote_branch_captures(&HirExpr::Lit(HirLit::Bool(false)), &arms)?;
        let function = self.current_function();

        let try_bb = self.context.append_basic_block(function, "try");
        let catch_bb = self.context.append_basic_block(function, "catch");
        let merge_bb = self.context.append_basic_block(function, "trycont");

        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let str_ty: BasicTypeEnum = ptr_ty.into();
        let catch_slot = self
            .builder
            .build_alloca(str_ty, "catch_slot")
            .map_err(|e| e.to_string())?;

        self.builder
            .build_unconditional_branch(try_bb)
            .map_err(|e| e.to_string())?;

        let promise_slots_before_try = self.stack_promise_slots.clone();
        self.builder.position_at_end(try_bb);
        self.push_catch_target(catch_bb);
        let try_result = self.compile_block(body);
        self.pop_catch_target();
        self.stack_promise_slots = promise_slots_before_try.clone();
        let try_terminated = try_result?;
        if !try_terminated {
            self.builder
                .build_unconditional_branch(merge_bb)
                .map_err(|e| e.to_string())?;
        }

        self.builder.position_at_end(catch_bb);
        if self.worker_stop_polls {
            self.emit_stop_check_before_catch()?;
        }
        let thrown = self
            .builder
            .build_load(
                ptr_ty,
                self.pending_exception().as_pointer_value(),
                "caught_exception",
            )
            .map_err(|e| e.to_string())?;
        self.compile_restore_parked_native_throw(thrown.into_pointer_value())?;
        let restored_thrown = self.builder.build_load(
            ptr_ty, self.pending_exception().as_pointer_value(), "restored_caught_exception",
        ).map_err(|e| e.to_string())?;
        self.builder
            .build_store(catch_slot, restored_thrown)
            .map_err(|e| e.to_string())?;
        let valid_slot = self.builder.build_alloca(self.context.bool_type(), "catch_original_valid_slot")
            .map_err(|e| e.to_string())?;
        self.builder.build_store(valid_slot, self.context.bool_type().const_int(1, false))
            .map_err(|e| e.to_string())?;
        let original_slot = self.builder.build_alloca(str_ty, "catch_original_value_slot")
            .map_err(|e| e.to_string())?;
        self.builder.build_store(original_slot, restored_thrown).map_err(|e| e.to_string())?;
        let native_text_slot = self.builder.build_alloca(str_ty, "catch_native_text_slot")
            .map_err(|e| e.to_string())?;
        let native_text = self.builder.build_load(
            ptr_ty, self.pending_exception_native_text().as_pointer_value(),
            "caught_native_text_provenance",
        ).map_err(|e| e.to_string())?;
        self.builder.build_store(native_text_slot, native_text)
            .map_err(|e| e.to_string())?;
        let aggregate = self.builder.build_load(
            ptr_ty, self.pending_exception_aggregate_errors().as_pointer_value(),
            "caught_aggregate_errors",
        ).map_err(|e| e.to_string())?;
        let native_descriptor = self.builder.build_load(
            ptr_ty, self.pending_exception_native().as_pointer_value(),
            "caught_native_exception_descriptor",
        ).map_err(|e| e.to_string())?.into_pointer_value();
        let native_slot = self.builder.build_alloca(str_ty, "catch_native_exception_slot")
            .map_err(|e| e.to_string())?;
        self.builder.build_store(native_slot, native_descriptor).map_err(|e| e.to_string())?;
        let previous_native_text = self.catch_native_text.insert(
            catch_name.to_string(), (catch_slot, native_text_slot, original_slot, valid_slot, native_slot),
        );
        self.builder
            .build_store(
                self.pending_exception().as_pointer_value(),
                ptr_ty.const_null(),
            )
            .map_err(|e| e.to_string())?;
        self.clear_pending_native_text()?;
        // Companion to `catch_slot` for the parallel object channel (see
        // `docs/design/exceptions.md` section 3): always captured and
        // cleared alongside the string, even though it is usually null
        // (nothing but a real Error-family class instance throw ever
        // populates it -- see `HirStmt::Throw`'s codegen). An explicit
        // `(e as MyError)` cast, lowered in thaw-hir to
        // `Var("<catch_name>__thaw_exception_object")`, is what actually
        // reads this slot; a plain `catch (e) { e.message }` never
        // references it at all.
        let object_slot = self
            .builder
            .build_alloca(str_ty, "catch_object_slot")
            .map_err(|e| e.to_string())?;
        let thrown_object = self
            .builder
            .build_load(
                ptr_ty,
                self.pending_exception_object().as_pointer_value(),
                "caught_exception_object",
            )
            .map_err(|e| e.to_string())?;
        self.builder
            .build_store(object_slot, thrown_object)
            .map_err(|e| e.to_string())?;
        self.builder
            .build_store(
                self.pending_exception_object().as_pointer_value(),
                ptr_ty.const_null(),
            )
            .map_err(|e| e.to_string())?;
        let carrier_type = thaw_hir::caught_exception_carrier_type();
        let carrier_slot = if self.variable_hir_types.get(catch_name) == Some(&carrier_type) {
            self.variables.get(catch_name).copied().map(|(slot, _)| slot)
                .ok_or("caught value has no predeclared carrier slot")?
        } else {
            self.variables.insert(catch_name.to_string(), (catch_slot, str_ty));
            catch_slot
        };
        self.variables.insert(
            format!("{catch_name}__thaw_exception_object"),
            (object_slot, str_ty),
        );
        let aggregate_slot = self.builder.build_alloca(str_ty, "catch_aggregate_slot")
            .map_err(|e| e.to_string())?;
        self.builder.build_store(aggregate_slot, aggregate).map_err(|e| e.to_string())?;
        self.variables.insert(format!("{catch_name}__thaw_exception_aggregate"), (aggregate_slot, str_ty));
        self.variables.insert(format!("{catch_name}__thaw_exception_native"), (native_slot, str_ty));
        self.variable_hir_types.insert(format!("{catch_name}__thaw_exception_native"), HirType::NativeException);
        for (suffix, symbol, ty) in [
            (
                "tag",
                PENDING_EXCEPTION_VALUE_TAG_SYMBOL,
                self.context.i64_type().into(),
            ),
            ("f64", PENDING_EXCEPTION_F64_SYMBOL, self.context.f64_type().into()),
            ("i64", PENDING_EXCEPTION_I64_SYMBOL, self.context.i64_type().into()),
            ("bool", PENDING_EXCEPTION_BOOL_SYMBOL, self.context.bool_type().into()),
        ] {
            let slot = self
                .builder
                .build_alloca(ty, &format!("catch_{suffix}_slot"))
                .map_err(|e| e.to_string())?;
            let value = self
                .builder
                .build_load(
                    ty,
                    self.pending_exception_value(symbol).as_pointer_value(),
                    &format!("caught_exception_{suffix}"),
                )
                .map_err(|e| e.to_string())?;
            self.builder
                .build_store(slot, value)
                .map_err(|e| e.to_string())?;
            self.variables.insert(
                format!("{catch_name}__thaw_exception_{suffix}"),
                (slot, ty),
            );
            self.variable_hir_types.insert(
                format!("{catch_name}__thaw_exception_{suffix}"),
                match suffix {
                    "f64" => HirType::F64,
                    "bool" => HirType::Bool,
                    "i64" => HirType::BigInt,
                    _ => HirType::I64,
                },
            );
        }
        if self.variable_hir_types.get(catch_name) == Some(&carrier_type) {
            let i64_ty = self.context.i64_type();
            let stored_tag = self.variables.get(&format!("{catch_name}__thaw_exception_tag"))
                .ok_or("catch tag snapshot missing")?.0;
            let stored_f64 = self.variables.get(&format!("{catch_name}__thaw_exception_f64"))
                .ok_or("catch f64 snapshot missing")?.0;
            let stored_i64 = self.variables.get(&format!("{catch_name}__thaw_exception_i64"))
                .ok_or("catch i64 snapshot missing")?.0;
            let stored_bool = self.variables.get(&format!("{catch_name}__thaw_exception_bool"))
                .ok_or("catch boolean snapshot missing")?.0;
            let exception_tag = self.builder.build_load(i64_ty, stored_tag, "caught_value_tag")
                .map_err(|e| e.to_string())?.into_int_value();
            let number = self.builder.build_load(self.context.f64_type(), stored_f64, "caught_value_f64")
                .map_err(|e| e.to_string())?.into_float_value();
            let bigint = self.builder.build_load(i64_ty, stored_i64, "caught_value_i64")
                .map_err(|e| e.to_string())?.into_int_value();
            let boolean = self.builder.build_load(self.context.bool_type(), stored_bool, "caught_value_bool")
                .map_err(|e| e.to_string())?.into_int_value();
            let tagged = self.build_caught_exception_carrier(
                thrown.into_pointer_value(), thrown_object.into_pointer_value(), native_descriptor, exception_tag, number, bigint, boolean, true,
            )?;
            self.builder.build_store(carrier_slot, tagged).map_err(|e| e.to_string())?;
        }
        self.builder
            .build_store(
                self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL)
                    .as_pointer_value(),
                self.context.i64_type().const_zero(),
            )
            .map_err(|e| e.to_string())?;
        // The hidden tag is the same caught string under a private name,
        // for a catch body (or nested handler) that reads the raw tagged
        // error rather than the materialized object. Bound to the same
        // `catch_slot` storage.
        if let Some(hidden_tag) = hidden_tag {
            self.variables
                .insert(hidden_tag.to_string(), (catch_slot, str_ty));
        }
        let catch_result = self.compile_block(catch_body);
        self.stack_promise_slots = promise_slots_before_try;
        if let Some(previous) = previous_native_text {
            self.catch_native_text.insert(catch_name.to_string(), previous);
        } else {
            self.catch_native_text.remove(catch_name);
        }
        let catch_terminated = catch_result?;
        if !catch_terminated {
            self.builder
                .build_unconditional_branch(merge_bb)
                .map_err(|e| e.to_string())?;
        }

        self.builder.position_at_end(merge_bb);
        if try_terminated && catch_terminated {
            self.builder
                .build_unreachable()
                .map_err(|e| e.to_string())?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

impl<'ctx> HirCompiler<'ctx> {
    /// A native throw that crossed JavaScript arrives as an authenticated private Error carrier.
    /// Restore its complete packet before the native catch binding snapshots the thrown value.
    pub(crate) fn compile_restore_parked_native_throw(&mut self, thrown: PointerValue<'ctx>) -> Result<(), String> {
        let token = self.builder.build_call(
            self.module.get_function("thaw_exception_native_token").unwrap(),
            &[thrown.into()], "parked_native_throw_token",
        ).map_err(|e| e.to_string())?.try_as_basic_value().basic()
            .ok_or("parked throw token returned no value")?.into_int_value();
        self.compile_apply_parked_native_throw(token)
    }

    /// Dead or absent tokens leave the pending tuple untouched; only a live private carrier
    /// may replace all pending channels.
    fn compile_apply_parked_native_throw(&mut self, token: IntValue<'ctx>) -> Result<(), String> {
        let i64_ty = self.context.i64_type();
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let function = self.current_function();
        let present = self.builder.build_int_compare(
            inkwell::IntPredicate::NE, token, i64_ty.const_zero(), "parked_native_throw_present",
        ).map_err(|e| e.to_string())?;
        let restore = self.context.append_basic_block(function, "restore_parked_native_throw");
        let materialize = self.context.append_basic_block(function, "materialize_parked_native_throw");
        let done = self.context.append_basic_block(function, "parked_native_throw_checked");
        let check_live = self.context.append_basic_block(function, "check_parked_native_throw_live");
        self.builder.build_conditional_branch(present, check_live, done).map_err(|e| e.to_string())?;
        self.builder.position_at_end(check_live);
        let live = self.builder.build_call(
            self.module.get_function("thaw_exception_token_is_live").unwrap(),
            &[token.into()], "parked_native_throw_live",
        ).map_err(|e| e.to_string())?.try_as_basic_value().basic()
            .ok_or("parked throw liveness returned no value")?.into_int_value();
        let valid = self.builder.build_int_compare(
            inkwell::IntPredicate::NE, live, self.context.i8_type().const_zero(),
            "parked_native_throw_is_live",
        ).map_err(|e| e.to_string())?;
        self.builder.build_conditional_branch(valid, materialize, done).map_err(|e| e.to_string())?;
        self.builder.position_at_end(materialize);
        let snapshot_type = i64_ty.array_type(9);
        let snapshot = self.allocate_variable_cell(snapshot_type.into(), "parked_native_throw_snapshot")?;
        let snapshot_out = self.builder.build_pointer_cast(snapshot, ptr_ty, "parked_native_throw_snapshot_out")
            .map_err(|e| e.to_string())?;
        let copied = self.builder.build_call(
            self.module.get_function("thaw_exception_native_snapshot").unwrap(),
            &[token.into(), snapshot_out.into()], "parked_native_throw_materialized",
        ).map_err(|e| e.to_string())?.try_as_basic_value().basic()
            .ok_or("parked throw snapshot returned no value")?.into_int_value();
        let copied = self.builder.build_int_compare(
            inkwell::IntPredicate::NE, copied, self.context.i8_type().const_zero(),
            "parked_native_throw_snapshot_ok",
        ).map_err(|e| e.to_string())?;
        self.builder.build_conditional_branch(copied, restore, done).map_err(|e| e.to_string())?;
        self.builder.position_at_end(restore);
        let field = |this: &Self, index: u64| -> Result<IntValue<'ctx>, String> {
            // SAFETY: `snapshot` points to the `[9 x i64]` alloca above, and
            // each call below supplies a compile-time field index in 0..9.
            let element = unsafe { this.builder.build_gep(snapshot_type, snapshot, &[
                this.context.i32_type().const_zero(), this.context.i32_type().const_int(index, false),
            ], "parked_native_throw_snapshot_field") }.map_err(|e| e.to_string())?;
            Ok(this.builder.build_load(i64_ty, element, "parked_native_throw_field")
                .map_err(|e| e.to_string())?.into_int_value())
        };
        let tag = field(self, 0)?;
        let number_bits = field(self, 1)?;
        let bigint = field(self, 2)?;
        let boolean_bits = field(self, 3)?;
        let object_bits = field(self, 4)?;
        let native_bits = field(self, 5)?;
        let pending_bits = field(self, 6)?;
        let native_text_bits = field(self, 7)?;
        let aggregate_bits = field(self, 8)?;
        let number = self.builder.build_bit_cast(number_bits, self.context.f64_type(), "parked_native_throw_number")
            .map_err(|e| e.to_string())?;
        let boolean = self.builder.build_int_truncate(boolean_bits, self.context.bool_type(), "parked_native_throw_bool")
            .map_err(|e| e.to_string())?;
        let object = self.builder.build_int_to_ptr(object_bits, ptr_ty, "parked_native_throw_object")
            .map_err(|e| e.to_string())?;
        let native = self.builder.build_int_to_ptr(native_bits, ptr_ty, "parked_native_throw_native")
            .map_err(|e| e.to_string())?;
        let pending = self.builder.build_int_to_ptr(pending_bits, ptr_ty, "parked_native_throw_pending")
            .map_err(|e| e.to_string())?;
        let native_text = self.builder.build_int_to_ptr(native_text_bits, ptr_ty, "parked_native_throw_native_text")
            .map_err(|e| e.to_string())?;
        let aggregate = self.builder.build_int_to_ptr(aggregate_bits, ptr_ty, "parked_native_throw_aggregate")
            .map_err(|e| e.to_string())?;
        for (symbol, value) in [
            (PENDING_EXCEPTION_VALUE_TAG_SYMBOL, BasicValueEnum::from(tag)),
            (PENDING_EXCEPTION_F64_SYMBOL, number),
            (PENDING_EXCEPTION_I64_SYMBOL, BasicValueEnum::from(bigint)),
            (PENDING_EXCEPTION_BOOL_SYMBOL, BasicValueEnum::from(boolean)),
        ] {
            self.builder.build_store(self.pending_exception_value(symbol).as_pointer_value(), value)
                .map_err(|e| e.to_string())?;
        }
        self.builder.build_store(self.pending_exception_object().as_pointer_value(), object)
            .map_err(|e| e.to_string())?;
        self.builder.build_store(self.pending_exception_native().as_pointer_value(), native)
            .map_err(|e| e.to_string())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), pending)
            .map_err(|e| e.to_string())?;
        self.builder.build_store(self.pending_exception_native_text().as_pointer_value(), native_text)
            .map_err(|e| e.to_string())?;
        self.builder.build_store(self.pending_exception_aggregate_errors().as_pointer_value(), aggregate)
            .map_err(|e| e.to_string())?;
        self.builder.build_unconditional_branch(done).map_err(|e| e.to_string())?;
        self.builder.position_at_end(done);
        Ok(())
    }
}

/// `cond ? throw : <fresh dynamic call>` (the `cb()` of an `any` callback: a nullish check, then the call): the
/// discarded result is the call's fresh +1 handle, as for the bare call.
fn discarded_checked_call(expr: &HirExpr) -> bool {
    let HirExpr::Conditional(_, consequent, alternate, _) = expr else { return false };
    matches!(consequent.as_ref(), HirExpr::ThrowValue(..))
        && matches!(alternate.as_ref(), HirExpr::Call(callee, _)
            if matches!(callee.as_ref(), HirExpr::Var(n)
                if n.starts_with("callDynamic") || n.starts_with("__thaw_call_selected_dynamic")))
}

/// Whether a `JsValue`-typed expression yields a fresh (+1) handle nobody else owns.
fn jsvalue_expr_is_fresh(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::DynamicCall(..) | HirExpr::AwaitPromise(_, HirType::JsValue) => true,
        // The hit of a canonical-wrapper lookup: the lookup's own lease is moved to the caller.
        HirExpr::OptionalValue(inner, HirType::JsValue) => matches!(inner.as_ref(), HirExpr::Var(n)
            if n.starts_with("__thaw_cached_native_object_")
                || n.starts_with("__thaw_array_view_cached_")
                || n.starts_with("__thaw_collection_view_cached_")),
        HirExpr::Call(callee, _) => matches!(callee.as_ref(), HirExpr::Var(n)
            if n.starts_with("callDynamic") || n.starts_with("__thaw_call_selected_dynamic")
                || n == "getDynamicValue" || n == "constructDynamicValue" || n == "resolveDynamicValue"
                || n == thaw_hir::compiler_helpers::CONSTRUCT_DERIVED
                || n == thaw_hir::compiler_helpers::AOT_BASE_HANDLE),
        _ => false,
    }
}
