impl<'ctx> HirCompiler<'ctx> {
    fn compile_recursive_closure(
        &mut self,
        name: &str,
        ty: &HirType,
        closure: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let llvm_ty = self.basic_type(ty)?;
        // Inside a loop body the binding is per iteration (`for (const c of xs) { const server = f(() => server.close()); }`):
        // a cell allocated at function entry would be shared by every iteration's closure.
        let per_iteration = !self.loop_promotion_scopes.is_empty()
            && !self.loop_promotion_scopes.iter().any(|scope| scope.variables.contains(name));
        let cell = if per_iteration {
            self.build_arena_cell(&self.builder, llvm_ty, name)?
        } else {
            self.allocate_arena_cell(llvm_ty, name)?
        };
        self.arena_variables.insert(name.to_string());
        self.variables.insert(name.to_string(), (cell, llvm_ty));
        self.variable_hir_types.insert(name.to_string(), ty.clone());
        let value = self.compile_expr(closure)?;
        if matches!(ty, HirType::Promise(_)) {
            self.builder
                .build_store(
                    cell,
                    self.context.ptr_type(AddressSpace::default()).const_null(),
                )
                .map_err(|error| error.to_string())?;
        }
        self.store_arena_promise_slot(cell, cell, ty, value)?;
        Ok(value)
    }

    /// Promotes `name` (a pre-existing, currently plain-stack variable) to
    /// a shared arena cell if it isn't one already -- reused by both a
    /// closure's own reactive first-capture promotion
    /// (`allocate_lambda_environment`, below) and `compile_while`'s eager
    /// pre-pass (see `thaw_hir::closure_captured_names_in_while`'s own
    /// doc comment for why a `while` loop needs this done for BOTH sides
    /// up front, not reactively on whichever side's closure compiles
    /// first).
    fn promote_variable_to_arena_cell(
        &mut self,
        name: &str,
        hir_ty: &HirType,
    ) -> Result<(), String> {
        self.promote_variable_to_arena_cell_with_mode(name, hir_ty, false)
    }

    fn prepromote_variable_to_arena_cell(
        &mut self,
        name: &str,
        hir_ty: &HirType,
    ) -> Result<(), String> {
        self.promote_variable_to_arena_cell_with_mode(name, hir_ty, true)
    }

    fn promote_variable_to_arena_cell_with_mode(
        &mut self,
        name: &str,
        hir_ty: &HirType,
        defer_js_retain: bool,
    ) -> Result<(), String> {
        let Some((variable_cell, ty)) = self.variables.get(name).copied() else {
            return Ok(());
        };
        let stack_promise_flag = self.stack_promise_slots.get(&variable_cell).copied();
        let frame_backed = self.async_frame_cells.contains(&variable_cell);
        if self.arena_variables.contains(name)
            // Only `allocate_lambda_environment` copies these, without rebinding the variable.
            || self.iteration_captures.contains(name)
            || self.global_variables.contains_key(name)
            || frame_backed
        {
            return Ok(());
        }
        let promotion_scope = self
            .loop_promotion_scopes
            .iter()
            .enumerate()
            .find(|(_, scope)| scope.variables.contains(name))
            .map(|(index, scope)| {
                (
                    index,
                    scope.preheader,
                    scope.catches.clone(),
                    scope.stack_promise_slots.clone(),
                    scope.outer_loops.clone(),
                )
            });
        let cell = if promotion_scope.is_none() && !self.loop_promotion_scopes.is_empty() {
            self.build_arena_cell(&self.builder, ty, name)?
        } else {
            self.allocate_arena_cell(ty, name)?
        };
        let promotion_builder = promotion_scope.as_ref().map(|(_, preheader, _, _, _)| {
            let builder = self.context.create_builder();
            builder.position_before(&preheader.get_terminator().unwrap());
            builder
        });
        let builder = promotion_builder.as_ref().unwrap_or(&self.builder);
        let mut value = builder
            .build_load(ty, variable_cell, "captured_stack_value")
            .map_err(|error| error.to_string())?;
        if *hir_ty == HirType::Json {
            // A captured Json box can outlive its owner: native callbacks
            // destroy their decoded argument boxes as soon as the callback
            // returns, while a closure created inside it (a timer, an event
            // listener) keeps reading the variable later. Give the closure its
            // own box that shares the same containers and let the arena
            // reachability graph free it once nothing refers to it.
            let shared = builder
                .build_call(
                    self.module.get_function("thaw_json_share").unwrap(),
                    &[value.into()],
                    "captured_json_share",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_json_share returned no value")?;
            let rooted = builder
                .build_call(
                    self.module
                        .get_function("thaw_json_track_arena_owned_root")
                        .unwrap(),
                    &[shared.into()],
                    "captured_json_root",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_json_track_arena_owned_root returned no value")?
                .into_pointer_value();
            // A failed root destroys the shared box and reports a host error;
            // keep the original pointer so the capture still has a valid box.
            let failed = builder
                .build_is_null(rooted, "captured_json_root_failed")
                .map_err(|error| error.to_string())?;
            value = builder
                .build_select(
                    failed,
                    value.into_pointer_value(),
                    rooted,
                    "captured_json_value",
                )
                .map_err(|error| error.to_string())?;
        }
        if defer_js_retain && *hir_ty == HirType::JsValue {
            // The condition may be this function's first thaw-js operation.
            // Establish the handle dependency before it is compiled, since an
            // arena-promoted cell skips reactive promotion at closure creation.
            // (field-level: `builder` is borrowed here)
            self.uses_thaw_js = true;
            self.uses_thaw_js_handles = true;
        
        }
        let pending_claim = if self.js_handles_used() && *hir_ty == HirType::JsValue {
            if defer_js_retain {
                // Match the cell's allocation placement and initial-copy site.
                // In an outer loop this is a fresh cell and claim per iteration.
                let claim = if promotion_scope.is_none() && !self.loop_promotion_scopes.is_empty() {
                    self.build_arena_cell(
                        &self.builder,
                        self.context.i8_type().into(),
                        &format!("{name}_capture_claim"),
                    )?
                } else {
                    self.allocate_arena_cell(
                        self.context.i8_type().into(),
                        &format!("{name}_capture_claim"),
                    )?
                };
                builder
                    .build_store(claim, self.context.i8_type().const_zero())
                    .map_err(|error| error.to_string())?;
                Some(claim)
            } else {
                builder
                    .build_call(
                        self.module.get_function("thaw_tjs_retain_handle").unwrap(),
                        &[value.into()],
                        "retain_captured_js_handle",
                    )
                    .map_err(|error| error.to_string())?;
                if let (BasicValueEnum::IntValue(handle), Some(function)) = (value, builder.get_insert_block().and_then(|b| b.get_parent())) {
                    self.captured_js_retains.push((function, handle));
                }
                // The cell's own lease: remember it so releasing the local drops it too (a closure's capture
                // of a local that is only borrowed otherwise leaks one lease per execution).
                if let Some(function) = builder.get_insert_block().and_then(|b| b.get_parent()) {
                    let key = (function.get_name().to_string_lossy().into_owned(), name.to_string());
                    let flag = match self.js_promotion_retain_flags.get(&key) {
                        Some(flag) => *flag,
                        None => {
                            let entry = function.get_first_basic_block().ok_or("function has no entry block")?;
                            let entry_builder = self.context.create_builder();
                            match entry.get_first_instruction() {
                                Some(first) => entry_builder.position_before(&first),
                                None => entry_builder.position_at_end(entry),
                            }
                            let flag = entry_builder
                                .build_alloca(self.context.bool_type(), "js_promotion_retained")
                                .map_err(|error| error.to_string())?;
                            entry_builder
                                .build_store(flag, self.context.bool_type().const_zero())
                                .map_err(|error| error.to_string())?;
                            self.js_promotion_retain_flags.insert(key, flag);
                            flag
                        }
                    };
                    builder
                        .build_store(flag, self.context.bool_type().const_int(1, false))
                        .map_err(|error| error.to_string())?;
                }
                None
            }
        } else {
            None
        };
        if matches!(hir_ty, HirType::Promise(_)) {
            builder
                .build_store(
                    cell,
                    self.context.ptr_type(AddressSpace::default()).const_null(),
                )
                .map_err(|error| error.to_string())?;
            if let (
                Some((scope_index, preheader, saved_catches, saved_slots, saved_loops)),
                Some(promotion_builder),
            ) = (promotion_scope, promotion_builder)
            {
                // Split the exact loop-entry edge so the checked retain runs once
                // before the loop. The selected successor is compile_while's
                // memory-variable header, which currently has no PHIs.
                let terminator = preheader
                    .get_terminator()
                    .ok_or("loop promotion preheader has no terminator")?;
                terminator.remove_from_basic_block();
                let original_builder = std::mem::replace(&mut self.builder, promotion_builder);
                let original_catches = self.replace_catch_context(saved_catches);
                let original_slots = std::mem::replace(&mut self.stack_promise_slots, saved_slots);
                let original_loops = std::mem::replace(&mut self.loop_scopes, saved_loops);
                self.builder.position_at_end(preheader);
                let split_result = (|| {
                    self.store_arena_promise_slot(cell, cell, hir_ty, value)?;
                    if let Some(flag) = stack_promise_flag {
                        self.release_stack_promise_after_promotion(variable_cell, flag)?;
                    }
                    let ready = self
                        .builder
                        .get_insert_block()
                        .ok_or("checked Promise promotion has no ready block")?;
                    self.builder.insert_instruction(&terminator, None);
                    for scope in &mut self.loop_promotion_scopes {
                        // Every saved preheader must reflect the consumed
                        // stack owner. Only scopes sharing this predecessor
                        // follow the new success edge.
                        scope.stack_promise_slots.remove(&variable_cell);
                        for catch in &mut scope.catches.scopes {
                            catch.promise_boundary.remove(&variable_cell);
                        }
                        for loop_scope in &mut scope.outer_loops {
                            loop_scope.promise_boundary.remove(&variable_cell);
                        }
                        if scope.preheader == preheader {
                            scope.preheader = ready;
                        }
                    }
                    Ok::<(), String>(())
                })();
                if split_result.is_err() && preheader.get_terminator().is_none() {
                    let restore_builder = self.context.create_builder();
                    restore_builder.position_at_end(preheader);
                    restore_builder.insert_instruction(&terminator, None);
                }
                self.builder = original_builder;
                self.replace_catch_context(original_catches);
                self.stack_promise_slots = original_slots;
                self.loop_scopes = original_loops;
                if split_result.is_ok() {
                    self.stack_promise_slots.remove(&variable_cell);
                    for catch in &mut self.catch_stack {
                        catch.promise_boundary.remove(&variable_cell);
                    }
                    for loop_scope in &mut self.loop_scopes {
                        loop_scope.promise_boundary.remove(&variable_cell);
                    }
                    // A preheader promotion runs before every active nested
                    // loop; no later cleanup context may claim the consumed
                    // physical owner.
                    for scope in &mut self.loop_promotion_scopes {
                        scope.stack_promise_slots.remove(&variable_cell);
                    }
                } else {
                    // Restore the scope being emitted exactly on codegen
                    // failure. Its partially emitted blocks are abandoned
                    // with the enclosing compilation error.
                    if let (Some(flag), Some(scope)) = (
                        stack_promise_flag,
                        self.loop_promotion_scopes.get_mut(scope_index),
                    ) {
                        scope.stack_promise_slots.insert(variable_cell, flag);
                    }
                }
                split_result?;
            } else {
                self.store_arena_promise_slot(cell, cell, hir_ty, value)?;
                if let Some(flag) = stack_promise_flag {
                    self.release_stack_promise_after_promotion(variable_cell, flag)?;
                }
            }
        } else {
            builder
                .build_store(cell, value)
                .map_err(|error| error.to_string())?;
        }
        if let Some(claim) = pending_claim {
            self.pending_js_capture_claims.insert(cell, claim);
        }
        self.variables.insert(name.to_string(), (cell, ty));
        self.arena_variables.insert(name.to_string());
        Ok(())
    }

    fn allocate_lambda_environment(
        &mut self,
        function: FunctionValue<'ctx>,
        this_adapter: FunctionValue<'ctx>,
        captures: &[HirParam],
    ) -> Result<PointerValue<'ctx>, String> {
        let mut copied = Vec::new();
        for capture in captures {
            let name = &capture.name;
            if self.iteration_captures.contains(name) && !self.arena_variables.contains(name) {
                let Some(original) = self.variables.get(name).copied() else {
                    continue;
                };
                // An empty promotion scope places the copy here, not at a loop preheader.
                let here = LoopPromotionScope {
                    preheader: self.builder.get_insert_block().ok_or("closure outside a function")?,
                    variables: HashSet::new(),
                    catches: CatchContext { scopes: self.catch_stack.clone() },
                    stack_promise_slots: HashMap::new(),
                    outer_loops: Vec::new(),
                };
                let scopes = std::mem::replace(&mut self.loop_promotion_scopes, vec![here]);
                self.iteration_captures.remove(name);
                let promoted = self.promote_variable_to_arena_cell(name, &capture.ty);
                self.iteration_captures.insert(name.clone());
                self.loop_promotion_scopes = scopes;
                promoted?;
                copied.push((name.clone(), original));
            } else {
                self.promote_variable_to_arena_cell(name, &capture.ty)?;
            }
        }
        for capture in captures {
            let (cell, ty) = self
                .variables
                .get(&capture.name)
                .copied()
                .ok_or_else(|| format!("missing captured variable `{}`", capture.name))?;
            let Some(claim) = self.pending_js_capture_claims.get(&cell).copied() else {
                continue;
            };
            let function = self.current_function();
            let retain = self.context.append_basic_block(function, "capture_retain");
            let ready = self.context.append_basic_block(function, "capture_ready");
            let claimed = self
                .builder
                .build_load(self.context.i8_type(), claim, "capture_claimed")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let unclaimed = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    claimed,
                    self.context.i8_type().const_zero(),
                    "capture_unclaimed",
                )
                .map_err(|error| error.to_string())?;
            self.builder
                .build_conditional_branch(unclaimed, retain, ready)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(retain);
            let handle = self
                .builder
                .build_load(ty, cell, "capture_current_js_handle")
                .map_err(|error| error.to_string())?;
            let did_retain = self
                .builder
                .build_call(
                    self.module.get_function("thaw_tjs_retain_handle").unwrap(),
                    &[handle.into()],
                    "claim_captured_js_handle",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_js_retain_handle returned no status")?;
            // A failed retain leaves the claim clear so a later construction
            // can retry; closure construction itself follows the old path.
            self.builder
                .build_store(claim, did_retain)
                .map_err(|error| error.to_string())?;
            self.builder
                .build_unconditional_branch(ready)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(ready);
        }
        let i64_type = self.context.i64_type();
        let closure = self
            .builder
            .build_call(
                self.module.get_function("thaw_arena_alloc").unwrap(),
                &[
                    i64_type
                        .const_int(CLOSURE_CAPTURE_BASE + captures.len() as u64 * 8, false)
                        .into(),
                    i64_type.const_int(8, false).into(),
                ],
                "closure_alloc",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_arena_alloc did not return a closure")?
            .into_pointer_value();
        self.builder
            .build_store(closure, function.as_global_value().as_pointer_value())
            .map_err(|error| error.to_string())?;
        let this_entry = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    closure,
                    &[i64_type.const_int(CLOSURE_THIS_ENTRY_OFFSET, false)],
                    "closure_this_entry",
                )
                .map_err(|error| error.to_string())?
        };
        self.builder
            .build_store(
                this_entry,
                this_adapter.as_global_value().as_pointer_value(),
            )
            .map_err(|error| error.to_string())?;
        for (index, capture) in captures.iter().enumerate() {
            let (variable_cell, _) = self
                .variables
                .get(&capture.name)
                .copied()
                .ok_or_else(|| format!("missing captured variable `{}`", capture.name))?;
            let offset = i64_type.const_int(CLOSURE_CAPTURE_BASE + index as u64 * 8, false);
            let slot = unsafe {
                self.builder
                    .build_in_bounds_gep(self.context.i8_type(), closure, &[offset], "capture_slot")
                    .map_err(|error| error.to_string())?
            };
            self.builder
                .build_store(slot, variable_cell)
                .map_err(|error| error.to_string())?;
        }
        // The variable itself stays where every other block of this function reads it.
        for (name, original) in copied {
            self.variables.insert(name.clone(), original);
            self.arena_variables.remove(&name);
        }
        Ok(closure)
    }

    fn compile_async_lambda(
        &mut self,
        captures: &[HirParam],
        params: &[HirParam],
        resolved: &HirType,
        body: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let parent_block = self
            .builder
            .get_insert_block()
            .ok_or("async lambda must be emitted inside a function")?;
        let name = format!("__thaw_async_lambda_{}", self.next_lambda);
        self.next_lambda += 1;
        let mut lifted_params = captures.to_vec();
        lifted_params.extend_from_slice(params);
        let lifted = HirFunction {
            name: name.clone(),
            params: lifted_params,
            ret: resolved.clone(),
            is_async: true,
            body: match body {
                HirExpr::Block(statements) => statements.clone(),
                expression => vec![HirStmt::Return(Some(expression.clone()))],
            },
        };
        self.frame_async_functions
            .insert(name.clone(), resolved.clone());
        self.async_lambda_captures
            .insert(name.clone(), captures.to_vec());
        self.declare_function(&lifted)
            .map_err(|error| format!("async lambda `{name}`: {error}"))?;

        let saved_variables = std::mem::take(&mut self.variables);
        let saved_scope_context = self.take_codegen_scope_context();
        let saved_for_iteration_frame_slots = std::mem::take(&mut self.for_iteration_frame_slots);
        let saved_catch_native_text = std::mem::take(&mut self.catch_native_text);
        let saved_variable_hir_types = std::mem::take(&mut self.variable_hir_types);
        let saved_arena_variables = std::mem::take(&mut self.arena_variables);
        let iteration_captures = match lifted.body.first() {
            Some(HirStmt::Expr(HirExpr::Lit(HirLit::Str(text)))) => text
                .strip_prefix(thaw_hir::ITERATION_BINDINGS_MARK)
                .map(|names| names.split('\u{1f}').map(str::to_string).collect())
                .unwrap_or_default(),
            _ => HashSet::new(),
        };
        let saved_iteration_captures = std::mem::replace(&mut self.iteration_captures, iteration_captures);
        let compiled = self.compile_function_body(&lifted);
        self.iteration_captures = saved_iteration_captures;
        self.variables = saved_variables;
        self.replace_codegen_scope_context(saved_scope_context);
        self.for_iteration_frame_slots = saved_for_iteration_frame_slots;
        self.catch_native_text = saved_catch_native_text;
        self.variable_hir_types = saved_variable_hir_types;
        self.arena_variables = saved_arena_variables;
        self.builder.position_at_end(parent_block);
        compiled.map_err(|error| format!("async lambda `{name}`: {error}"))?;

        let promise_type = HirType::Promise(Box::new(resolved.clone()));
        let param_types = params
            .iter()
            .map(|parameter| parameter.ty.clone())
            .collect::<Vec<_>>();
        let adapter_name = format!("{name}__closure");
        let adapter = self.module.add_function(
            &adapter_name,
            self.function_type(&param_types, &promise_type)?,
            Some(Linkage::Internal),
        );
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);
        let environment = adapter.get_first_param().unwrap().into_pointer_value();
        let i64_type = self.context.i64_type();
        let mut arguments = Vec::with_capacity(captures.len() + params.len());
        for (index, _) in captures.iter().enumerate() {
            let offset = i64_type.const_int(CLOSURE_CAPTURE_BASE + index as u64 * 8, false);
            let capture_slot = unsafe {
                self.builder
                    .build_in_bounds_gep(
                        self.context.i8_type(),
                        environment,
                        &[offset],
                        "async_capture",
                    )
                    .map_err(|error| error.to_string())?
            };
            let cell = self
                .builder
                .build_load(
                    self.context.ptr_type(AddressSpace::default()),
                    capture_slot,
                    "async_capture_cell",
                )
                .map_err(|error| error.to_string())?
                .into_pointer_value();
            arguments.push(cell.into());
        }
        arguments.extend(
            adapter
                .get_param_iter()
                .skip(1)
                .map(BasicMetadataValueEnum::from),
        );
        let target = self.module.get_function(&name).unwrap();
        let promise = self
            .builder
            .build_call(target, &arguments, "invoke_async_lambda")
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("async lambda did not return a promise")?;
        self.builder
            .build_return(Some(&promise))
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(parent_block);
        let (entry, this_adapter) = if params
            .first()
            .is_some_and(|param| param.name == "__thaw_this")
        {
            self.compile_non_arrow_entries(adapter, params, &promise_type, &adapter_name)?
        } else {
            (
                adapter,
                self.compile_ignored_this_adapter(
                    adapter,
                    &param_types,
                    &promise_type,
                    &format!("{adapter_name}__thaw_this_adapter"),
                )?,
            )
        };
        Ok(self
            .allocate_lambda_environment(entry, this_adapter, captures)?
            .into())
    }

    // Non-arrow closures expose a receiver-free ordinary entry and a tagged
    // entry. Both decode into the same hidden parameter ABI before calling
    // the one body; the ordinary entry supplies an undefined receiver.
    fn compile_non_arrow_entries(
        &mut self,
        target: FunctionValue<'ctx>,
        params: &[HirParam],
        ret: &HirType,
        name: &str,
    ) -> Result<(FunctionValue<'ctx>, FunctionValue<'ctx>), String> {
        let receiver = &params[0].ty;
        let visible = params[1..]
            .iter()
            .map(|param| param.ty.clone())
            .collect::<Vec<_>>();
        let parent = self
            .builder
            .get_insert_block()
            .ok_or("non-arrow closure needs a parent block")?;
        let ordinary = self.module.add_function(
            &format!("{name}__ordinary"),
            self.function_type(&visible, ret)?,
            Some(Linkage::Internal),
        );
        let ordinary_result = isolated_codegen_scope!(self, {
            let entry = self.context.append_basic_block(ordinary, "entry");
            self.builder.position_at_end(entry);
            let undefined = if matches!(receiver, HirType::NonArrowReceiver(_)) {
                self.compile_raw_non_arrow_receiver_payload(
                    self.context.i8_type().const_zero(),
                    self.context.i64_type().const_zero(),
                )?
            } else if *receiver == HirType::JsValue {
                let name = self.intern_string("undefined", "ordinary_this_name")
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_get_global").unwrap(),
                        &[name.as_pointer_value().into()],
                        "ordinary_this_handle",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("undefined JsValue returned no value")?
            } else {
                self.compile_non_arrow_receiver_value(
                    ordinary,
                    receiver,
                    self.context.i8_type().const_zero(),
                    self.context.i64_type().const_zero(),
                    None,
                )?
            };
            let mut args = vec![ordinary.get_nth_param(0).unwrap().into(), undefined.into()];
            args.extend(
                ordinary
                    .get_param_iter()
                    .skip(1)
                    .map(BasicMetadataValueEnum::from),
            );
            let call = self
                .builder
                .build_call(target, &args, "invoke_non_arrow_ordinary")
                .map_err(|error| error.to_string())?;
            if *ret == HirType::Void {
                self.builder
                    .build_return(None)
                    .map_err(|error| error.to_string())?;
            } else {
                self.builder
                    .build_return(Some(
                        &call
                            .try_as_basic_value()
                            .basic()
                            .ok_or("non-arrow ordinary entry returned no value")?,
                    ))
                    .map_err(|error| error.to_string())?;
            }
            Ok(ordinary)
        });
        self.builder.position_at_end(parent);
        let ordinary = ordinary_result?;
        let explicit = self.compile_non_arrow_this_entry(target, &visible, receiver, ret, name)?;
        Ok((ordinary, explicit))
    }

    fn compile_non_arrow_this_entry(
        &mut self,
        target: FunctionValue<'ctx>,
        visible: &[HirType],
        receiver: &HirType,
        ret: &HirType,
        name: &str,
    ) -> Result<FunctionValue<'ctx>, String> {
        let parent = self
            .builder
            .get_insert_block()
            .ok_or("this entry needs a parent block")?;
        let entry_fn = self.module.add_function(
            &format!("{name}__thaw_this_adapter"),
            self.this_entry_function_type(visible, ret)?,
            Some(Linkage::Internal),
        );
        let adapter_result = isolated_codegen_scope!(self, {
            let entry = self.context.append_basic_block(entry_fn, "entry");
            self.builder.position_at_end(entry);
            let tagged = entry_fn.get_nth_param(1).unwrap().into_struct_value();
            let kind = self
                .builder
                .build_extract_value(tagged, 0, "receiver_kind")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let word = self
                .builder
                .build_extract_value(tagged, 1, "receiver_word")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let value = if matches!(receiver, HirType::NonArrowReceiver(_)) {
                self.compile_raw_non_arrow_receiver_payload(kind, word)?
            } else {
                self.compile_non_arrow_receiver_value(entry_fn, receiver, kind, word, None)?
            };
            let mut args = vec![entry_fn.get_nth_param(0).unwrap().into(), value.into()];
            args.extend(
                entry_fn
                    .get_param_iter()
                    .skip(2)
                    .map(BasicMetadataValueEnum::from),
            );
            let call = self
                .builder
                .build_call(target, &args, "invoke_non_arrow_with_this")
                .map_err(|error| error.to_string())?;
            if *ret == HirType::Void {
                self.builder
                    .build_return(None)
                    .map_err(|error| error.to_string())?;
            } else {
                self.builder
                    .build_return(Some(
                        &call
                            .try_as_basic_value()
                            .basic()
                            .ok_or("non-arrow this entry returned no value")?,
                    ))
                    .map_err(|error| error.to_string())?;
            }
            Ok(entry_fn)
        });
        self.builder.position_at_end(parent);
        adapter_result
    }

    fn compile_raw_non_arrow_receiver_payload(
        &mut self,
        kind: IntValue<'ctx>,
        word: IntValue<'ctx>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        self.tracks_owned_json_roots = true;
        let payload = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_non_arrow_receiver_new")
                    .unwrap(),
                &[kind.into(), word.into()],
                "non_arrow_receiver_payload",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("receiver payload helper returned no value")?;
        self.compile_check_json_host_error(payload, None)
    }

    /// Query only the private native-object wrapper metadata. The returned
    /// pointer is valid while the graph Host lease keeps the JS wrapper and
    /// its ArenaRoot guardian alive through the callback invocation.
    fn query_native_object_receiver(
        &mut self,
        json: PointerValue<'ctx>,
        fields: &[(String, HirType)],
    ) -> Result<(IntValue<'ctx>, IntValue<'ctx>), String> {
        let actual_fields = if fields
            .last()
            .is_some_and(|(name, _)| name == "__thaw_object_method_receiver")
        {
            &fields[..fields.len() - 1]
        } else {
            fields
        };
        // An AOT object with a JS base is reached through its base instance: the host knows the pair.
        if matches!(actual_fields.get(1), Some((name, HirType::JsValue)) if name == "__thaw_base")
            && matches!(actual_fields.get(2), Some((name, HirType::JsValue)) if name == "__thaw_new_target")
        {
            self.js_mark_handles_used();
            let handle = self.builder
                .build_call(
                    self.module.get_function("thaw_json_borrowed_handle_id").unwrap(),
                    &[json.into()],
                    "aot_receiver_handle",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value().basic().ok_or("native receiver has no handle result")?
                .into_int_value();
            let pointer = self.builder
                .build_call(
                    self.module.get_function("thaw_tjs_aot_self").unwrap(),
                    &[handle.into()],
                    "aot_receiver_pointer",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value().basic().ok_or("aot_self returned no value")?
                .into_int_value();
            let present = self.builder
                .build_int_compare(
                    IntPredicate::NE, pointer, self.context.i64_type().const_zero(), "aot_receiver_present",
                )
                .map_err(|error| error.to_string())?;
            return Ok((pointer, present));
        }
        let expected = thaw_hir::native_object_layout_token(actual_fields);
        self.query_native_receiver(json, &expected)
    }

    fn query_native_receiver(
        &mut self,
        json: PointerValue<'ctx>,
        expected: &str,
    ) -> Result<(IntValue<'ctx>, IntValue<'ctx>), String> {
        // A routed build asks thaw-js the same question: a receiver that is a live handle to an interned
        // wrapper answers with its owner. Plain `Json` receivers have no handle and answer "no".
        self.js_mark_handles_used();
    
        let expected = self.intern_string(expected, "native_receiver_layout")
            .map_err(|error| error.to_string())?;
        let handle = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_json_borrowed_handle_id")
                    .unwrap(),
                &[json.into()],
                "native_receiver_handle",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("native receiver has no handle result")?
            .into_int_value();
        let result = self
            .builder
            .build_call(
                self.module
                    .get_function("thaw_tjs_native_object_pointer")
                    .unwrap(),
                &[handle.into(), expected.as_pointer_value().into()],
                "native_receiver_pointer",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("native receiver has no pointer result")?
            .into_struct_value();
        let pointer = self
            .builder
            .build_extract_value(result, 0, "native_receiver_pointer_word")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let error = self
            .builder
            .build_extract_value(result, 1, "native_receiver_pointer_error")
            .map_err(|error| error.to_string())?
            .into_pointer_value();
        self.builder
            .build_call(
                self.module.get_function("thaw_cstring_destroy").unwrap(),
                &[error.into()],
                "destroy_native_receiver_query_error",
            )
            .map_err(|error| error.to_string())?;
        let present = self
            .builder
            .build_int_compare(
                IntPredicate::NE,
                pointer,
                self.context.i64_type().const_zero(),
                "native_receiver_pointer_present",
            )
            .map_err(|error| error.to_string())?;
        Ok((pointer, present))
    }

    fn non_arrow_receiver_tags(receiver: &HirType) -> Result<Vec<u64>, String> {
        let tags = match receiver {
            HirType::Undefined => vec![0],
            HirType::Null => vec![1],
            HirType::Bool => vec![2],
            HirType::F64 => vec![3],
            HirType::I64 | HirType::BigInt => vec![4],
            HirType::Str | HirType::StrLiteral(_) => vec![5],
            HirType::Symbol => vec![6],
            HirType::Json => vec![0, 1, 2, 3, 5, 7, 8],
            HirType::Dictionary(_) => vec![7],
            HirType::JsValue => vec![8],
            HirType::Object(fields)
                if fields
                    .first()
                    .is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_\u{1e}")) =>
            {
                vec![9]
            }
            // A native fixed object crosses the graph callback boundary as
            // a borrowed Host Json. Its private wrapper token is checked at
            // call time before recovering the original arena pointer.
            HirType::Object(_) => vec![7, 9],
            HirType::Optional(inner) => {
                let mut tags = Self::non_arrow_receiver_tags(inner)?;
                if !tags.contains(&0) {
                    tags.push(0);
                }
                tags
            }
            HirType::Nullable(inner) => {
                let mut tags = Self::non_arrow_receiver_tags(inner)?;
                if !tags.contains(&1) {
                    tags.push(1);
                }
                tags
            }
            HirType::Nullish(inner) => {
                let mut tags = Self::non_arrow_receiver_tags(inner)?;
                for tag in [0, 1] {
                    if !tags.contains(&tag) {
                        tags.push(tag);
                    }
                }
                tags
            }
            HirType::Union(members) => {
                let mut tags = Vec::new();
                for member in members {
                    for tag in Self::non_arrow_receiver_tags(member)? {
                        if tags.contains(&tag) {
                            return Err(
                                "union receiver members have indistinguishable runtime tags".into(),
                            );
                        }
                        tags.push(tag);
                    }
                }
                tags
            }
            other => return Err(format!("unsupported non-arrow this type {other:?}")),
        };
        Ok(tags)
    }

    fn reject_non_arrow_receiver(&mut self) -> Result<(), String> {
        self.reject_non_arrow_receiver_message("Incompatible function receiver")
    }

    fn reject_non_arrow_receiver_message(&mut self, message: &str) -> Result<(), String> {
        self.compile_throw_type_error(message)
    }

    fn compile_non_arrow_receiver_value(
        &mut self,
        entry_fn: FunctionValue<'ctx>,
        receiver: &HirType,
        kind: IntValue<'ctx>,
        word: IntValue<'ctx>,
        receiver_access: Option<(&str, bool)>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let Some((field, write)) = receiver_access {
            let is_undefined = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    kind,
                    self.context.i8_type().const_zero(),
                    "receiver_access_undefined",
                )
                .map_err(|error| error.to_string())?;
            let is_null = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    kind,
                    self.context.i8_type().const_int(1, false),
                    "receiver_access_null",
                )
                .map_err(|error| error.to_string())?;
            let is_nullish = self
                .builder
                .build_or(is_undefined, is_null, "receiver_access_nullish")
                .map_err(|error| error.to_string())?;
            let rejected = self
                .context
                .append_basic_block(entry_fn, "receiver_access_nullish_error");
            let accepted = self
                .context
                .append_basic_block(entry_fn, "receiver_access_valid");
            self.builder
                .build_conditional_branch(is_nullish, rejected, accepted)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(rejected);
            for (condition, receiver) in [(is_undefined, "undefined"), (is_null, "null")] {
                let error = self
                    .context
                    .append_basic_block(entry_fn, "receiver_property_error");
                let next = self
                    .context
                    .append_basic_block(entry_fn, "receiver_property_error_next");
                self.builder
                    .build_conditional_branch(condition, error, next)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(error);
                let message = if write {
                    format!("Cannot set properties of {receiver} (setting '{field}')")
                } else {
                    format!("Cannot read properties of {receiver} (reading '{field}')")
                };
                self.reject_non_arrow_receiver_message(&message)?;
                self.builder.position_at_end(next);
            }
            self.reject_non_arrow_receiver()?;
            self.builder.position_at_end(accepted);
        }
        if let HirType::Object(fields) = receiver {
            if let Some(marker) = fields
                .first()
                .and_then(|(name, _)| name.strip_prefix("__thaw_class_identity_\u{1e}"))
            {
                let nonnull = self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        word,
                        self.context.i64_type().const_zero(),
                        "native_class_receiver_nonnull",
                    )
                    .map_err(|error| error.to_string())?;
                let kind_matches = self
                    .builder
                    .build_int_compare(
                        IntPredicate::EQ,
                        kind,
                        self.context.i8_type().const_int(9, false),
                        "native_class_receiver_kind",
                    )
                    .map_err(|error| error.to_string())?;
                let valid_tag = self
                    .builder
                    .build_and(nonnull, kind_matches, "native_class_receiver_tag_valid")
                    .map_err(|error| error.to_string())?;
                let check = self
                    .context
                    .append_basic_block(entry_fn, "native_class_receiver_check");
                let rejected = self
                    .context
                    .append_basic_block(entry_fn, "native_class_receiver_rejected");
                let accepted = self
                    .context
                    .append_basic_block(entry_fn, "native_class_receiver_accepted");
                self.builder
                    .build_conditional_branch(valid_tag, check, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(check);
                let pointer = self
                    .builder
                    .build_int_to_ptr(
                        word,
                        self.context.ptr_type(AddressSpace::default()),
                        "native_class_receiver_pointer",
                    )
                    .map_err(|error| error.to_string())?;
                let class = marker.split('\u{1f}').next().unwrap();
                let expected = self.intern_string(class, "receiver_expected_class")
                    .map_err(|error| error.to_string())?;
                let identity = self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_object_has_class_identity_static")
                            .unwrap(),
                        &[pointer.into(), expected.as_pointer_value().into()],
                        "receiver_class_identity",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("class identity returned no value")?
                    .into_int_value();
                self.builder
                    .build_conditional_branch(identity, accepted, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(rejected);
                self.reject_non_arrow_receiver()?;
                self.builder.position_at_end(accepted);
                return Ok(pointer.into());
            }
        }
        match receiver {
            HirType::Object(fields)
                if !fields
                    .first()
                    .is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_\u{1e}")) =>
            {
                let ptr_type = self.context.ptr_type(AddressSpace::default());
                let is_native = self
                    .builder
                    .build_int_compare(
                        IntPredicate::EQ,
                        kind,
                        self.context.i8_type().const_int(9, false),
                        "native_receiver_is_direct",
                    )
                    .map_err(|error| error.to_string())?;
                let direct = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_direct");
                let check_host = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_check_host");
                let rejected = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_rejected");
                let join = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_join");
                self.builder
                    .build_conditional_branch(is_native, direct, check_host)
                    .map_err(|error| error.to_string())?;
                // Same-layout native call sites pass the arena pointer directly
                // (the lowering converts any other layout to a Host `Json`).
                self.builder.position_at_end(direct);
                let direct_pointer = self
                    .builder
                    .build_int_to_ptr(word, ptr_type, "native_receiver_direct_pointer")
                    .map_err(|error| error.to_string())?;
                let direct_present = self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        word,
                        self.context.i64_type().const_zero(),
                        "native_receiver_direct_nonnull",
                    )
                    .map_err(|error| error.to_string())?;
                self.builder
                    .build_conditional_branch(direct_present, join, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(check_host);
                let is_host = self
                    .builder
                    .build_int_compare(
                        IntPredicate::EQ,
                        kind,
                        self.context.i8_type().const_int(7, false),
                        "native_receiver_is_host",
                    )
                    .map_err(|error| error.to_string())?;
                let host = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_host");
                let accepted = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_accepted");
                self.builder
                    .build_conditional_branch(is_host, host, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(host);
                let host_word_present = self
                    .builder
                    .build_int_compare(
                        IntPredicate::NE,
                        word,
                        self.context.i64_type().const_zero(),
                        "native_receiver_host_nonnull",
                    )
                    .map_err(|error| error.to_string())?;
                let query = self
                    .context
                    .append_basic_block(entry_fn, "native_receiver_host_query");
                self.builder
                    .build_conditional_branch(host_word_present, query, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(query);
                let json = self
                    .builder
                    .build_int_to_ptr(word, ptr_type, "native_receiver_json")
                    .map_err(|error| error.to_string())?;
                let (pointer, present) = self.query_native_object_receiver(json, fields)?;
                self.builder
                    .build_conditional_branch(present, accepted, rejected)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(rejected);
                self.reject_non_arrow_receiver()?;
                self.builder.position_at_end(accepted);
                let host_pointer = self
                    .builder
                    .build_int_to_ptr(pointer, ptr_type, "native_receiver_original_pointer")
                    .map_err(|error| error.to_string())?;
                let accepted_exit = self.builder.get_insert_block().unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(join);
                let selected = self
                    .builder
                    .build_phi(ptr_type, "native_receiver_pointer")
                    .map_err(|error| error.to_string())?;
                selected.add_incoming(&[
                    (
                        &direct_pointer as &dyn inkwell::values::BasicValue<'ctx>,
                        direct,
                    ),
                    (
                        &host_pointer as &dyn inkwell::values::BasicValue<'ctx>,
                        accepted_exit,
                    ),
                ]);
                return Ok(selected.as_basic_value());
            }
            HirType::Json => {
                return self
                    .compile_non_arrow_json_value(entry_fn, kind, word)
                    .map(Into::into)
            }
            HirType::Optional(inner) | HirType::Nullable(inner) | HirType::Nullish(inner) => {
                let is_absent = match receiver {
                    HirType::Optional(_) => self.builder.build_int_compare(
                        IntPredicate::EQ,
                        kind,
                        self.context.i8_type().const_zero(),
                        "receiver_optional_absent",
                    ),
                    HirType::Nullable(_) => self.builder.build_int_compare(
                        IntPredicate::EQ,
                        kind,
                        self.context.i8_type().const_int(1, false),
                        "receiver_nullable_absent",
                    ),
                    _ => {
                        let is_undefined = self
                            .builder
                            .build_int_compare(
                                IntPredicate::EQ,
                                kind,
                                self.context.i8_type().const_zero(),
                                "receiver_nullish_undefined",
                            )
                            .map_err(|error| error.to_string())?;
                        let is_null = self
                            .builder
                            .build_int_compare(
                                IntPredicate::EQ,
                                kind,
                                self.context.i8_type().const_int(1, false),
                                "receiver_nullish_null",
                            )
                            .map_err(|error| error.to_string())?;
                        self.builder
                            .build_or(is_undefined, is_null, "receiver_nullish_absent")
                    }
                }
                .map_err(|error| error.to_string())?;
                let absent = self.context.append_basic_block(entry_fn, "receiver_absent");
                let present = self
                    .context
                    .append_basic_block(entry_fn, "receiver_present");
                let join = self.context.append_basic_block(entry_fn, "receiver_join");
                self.builder
                    .build_conditional_branch(is_absent, absent, present)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(absent);
                let zero = self.basic_type(inner)?.const_zero();
                let absent_value = if matches!(receiver, HirType::Nullish(_)) {
                    let tag = self
                        .builder
                        .build_select(
                            self.builder
                                .build_int_compare(
                                    IntPredicate::EQ,
                                    kind,
                                    self.context.i8_type().const_int(1, false),
                                    "receiver_absent_is_null",
                                )
                                .map_err(|error| error.to_string())?,
                            self.context.i8_type().const_int(1, false),
                            self.context.i8_type().const_int(2, false),
                            "receiver_nullish_absent_tag",
                        )
                        .map_err(|error| error.to_string())?
                        .into_int_value();
                    self.build_nullish_tagged_value(zero, inner, tag)?
                } else {
                    self.build_optional_value(zero, inner, false)?
                };
                let absent_exit = self.builder.get_insert_block().unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(present);
                let payload = self.compile_non_arrow_receiver_value(
                    entry_fn,
                    inner,
                    kind,
                    word,
                    receiver_access,
                )?;
                let present_value = if matches!(receiver, HirType::Nullish(_)) {
                    self.build_nullish_value(payload, inner, 0)?
                } else {
                    self.build_optional_value(payload, inner, true)?
                };
                let present_exit = self.builder.get_insert_block().unwrap();
                self.builder
                    .build_unconditional_branch(join)
                    .map_err(|error| error.to_string())?;
                self.builder.position_at_end(join);
                let selected = self
                    .builder
                    .build_phi(self.basic_type(receiver)?, "receiver_optional_value")
                    .map_err(|error| error.to_string())?;
                selected.add_incoming(&[
                    (
                        &absent_value as &dyn inkwell::values::BasicValue<'ctx>,
                        absent_exit,
                    ),
                    (
                        &present_value as &dyn inkwell::values::BasicValue<'ctx>,
                        present_exit,
                    ),
                ]);
                return Ok(selected.as_basic_value());
            }
            HirType::Union(members) => {
                let mut cases = Vec::new();
                let mut claimed = HashSet::new();
                let mut classes = Vec::new();
                let mut string_literals: Vec<(usize, String)> = Vec::new();
                let mut string_catchall = None;
                let mut json_fallback = None;
                for (index, member) in members.iter().enumerate() {
                    if matches!(
                        member,
                        HirType::Optional(_)
                            | HirType::Nullable(_)
                            | HirType::Nullish(_)
                            | HirType::Union(_)
                    ) {
                        return Err(
                            "nested tagged receiver union member exceeds the union word ABI".into(),
                        );
                    }
                    // The caller sends the actual HIR value kind, not every
                    // kind a broad Json receiver can convert. Claim exact
                    // producers first, then use Json for otherwise unclaimed
                    // primitive kinds.
                    if *member == HirType::Json {
                        if json_fallback.replace(index).is_some() {
                            return Err("ambiguous Json receiver union".into());
                        }
                        continue;
                    }
                    // All string literals use source tag 5. Resolve their
                    // values before the broad string or Json member.
                    if let HirType::StrLiteral(literal) = member {
                        if string_literals
                            .iter()
                            .any(|(_, existing)| existing == literal)
                        {
                            return Err("duplicate string literal receiver union member".into());
                        }
                        string_literals.push((index, literal.clone()));
                        continue;
                    }
                    if *member == HirType::Str {
                        if string_catchall.replace(index).is_some() {
                            return Err("duplicate string receiver union member".into());
                        }
                        continue;
                    }
                    if let HirType::Object(fields) = member {
                        if let Some(marker) = fields
                            .first()
                            .and_then(|(name, _)| name.strip_prefix("__thaw_class_identity_\u{1e}"))
                        {
                            let class = marker.split('\u{1f}').next().unwrap().to_string();
                            let depth = marker.split('\u{1f}').count();
                            if classes
                                .iter()
                                .any(|(_, existing, _): &(usize, String, usize)| existing == &class)
                            {
                                return Err("duplicate native class receiver union member".into());
                            }
                            classes.push((index, class, depth));
                            continue;
                        }
                    }
                    for tag in Self::non_arrow_receiver_tags(member)? {
                        if !claimed.insert(tag) {
                            return Err(
                                "union receiver members have indistinguishable runtime tags".into(),
                            );
                        }
                        cases.push((
                            index,
                            tag,
                            self.context.append_basic_block(
                                entry_fn,
                                &format!("receiver_union_{index}_{tag}"),
                            ),
                        ));
                    }
                }
                if let Some(index) = json_fallback {
                    if claimed.contains(&7) {
                        return Err(
                            "Json and dictionary receiver union members share the same source tag"
                                .into(),
                        );
                    }
                    for tag in [0_u64, 1, 2, 3, 4, 5, 7, 8] {
                        if tag == 5 && (!string_literals.is_empty() || string_catchall.is_some()) {
                            continue;
                        }
                        if claimed.insert(tag) {
                            cases.push((
                                index,
                                tag,
                                self.context.append_basic_block(
                                    entry_fn,
                                    &format!("receiver_union_json_{tag}"),
                                ),
                            ));
                        }
                    }
                }
                let rejected = self
                    .context
                    .append_basic_block(entry_fn, "receiver_union_rejected");
                let join = self
                    .context
                    .append_basic_block(entry_fn, "receiver_union_join");
                let class_dispatch = (!classes.is_empty()).then(|| {
                    self.context
                        .append_basic_block(entry_fn, "receiver_union_native_classes")
                });
                let string_dispatch = (!string_literals.is_empty() || string_catchall.is_some())
                    .then(|| {
                        self.context
                            .append_basic_block(entry_fn, "receiver_union_strings")
                    });
                let mut switches = cases
                    .iter()
                    .map(|(_, tag, block)| (self.context.i8_type().const_int(*tag, false), *block))
                    .collect::<Vec<_>>();
                if let Some(block) = class_dispatch {
                    switches.push((self.context.i8_type().const_int(9, false), block));
                }
                if let Some(block) = string_dispatch {
                    switches.push((self.context.i8_type().const_int(5, false), block));
                }
                self.builder
                    .build_switch(kind, rejected, &switches)
                    .map_err(|error| error.to_string())?;
                let mut incoming = Vec::new();
                for (index, _, block) in cases {
                    self.builder.position_at_end(block);
                    let value = self.compile_non_arrow_receiver_value(
                        entry_fn,
                        &members[index],
                        kind,
                        word,
                        receiver_access,
                    )?;
                    let tagged = self.build_union_value(value, index, members)?;
                    let exit = self.builder.get_insert_block().unwrap();
                    self.builder
                        .build_unconditional_branch(join)
                        .map_err(|error| error.to_string())?;
                    incoming.push((tagged, exit));
                }
                if let Some(block) = string_dispatch {
                    self.builder.position_at_end(block);
                    let actual = self
                        .builder
                        .build_int_to_ptr(
                            word,
                            self.context.ptr_type(AddressSpace::default()),
                            "receiver_union_string_pointer",
                        )
                        .map_err(|error| error.to_string())?;
                    for (index, literal) in string_literals {
                        let matched = self.context.append_basic_block(
                            entry_fn,
                            &format!("receiver_union_literal_{index}"),
                        );
                        let next = self.context.append_basic_block(
                            entry_fn,
                            &format!("receiver_union_next_literal_{index}"),
                        );
                        let expected = self
                            .compile_raw_string_literal(literal.as_bytes())?
                            .into_pointer_value();
                        let compared = self
                            .builder
                            .build_call(
                                self.module.get_function("thaw_string_compare").unwrap(),
                                &[actual.into(), expected.into()],
                                "receiver_union_string_compare",
                            )
                            .map_err(|error| error.to_string())?
                            .try_as_basic_value()
                            .basic()
                            .ok_or("string comparison returned no value")?
                            .into_int_value();
                        let equal = self
                            .builder
                            .build_int_compare(
                                IntPredicate::EQ,
                                compared,
                                self.context.i32_type().const_zero(),
                                "receiver_union_literal_matches",
                            )
                            .map_err(|error| error.to_string())?;
                        self.builder
                            .build_conditional_branch(equal, matched, next)
                            .map_err(|error| error.to_string())?;
                        self.builder.position_at_end(matched);
                        let value = self.compile_non_arrow_receiver_value(
                            entry_fn,
                            &members[index],
                            kind,
                            word,
                            receiver_access,
                        )?;
                        let tagged = self.build_union_value(value, index, members)?;
                        let exit = self.builder.get_insert_block().unwrap();
                        self.builder
                            .build_unconditional_branch(join)
                            .map_err(|error| error.to_string())?;
                        incoming.push((tagged, exit));
                        self.builder.position_at_end(next);
                    }
                    if let Some(index) = string_catchall.or(json_fallback) {
                        let value = self.compile_non_arrow_receiver_value(
                            entry_fn,
                            &members[index],
                            kind,
                            word,
                            receiver_access,
                        )?;
                        let tagged = self.build_union_value(value, index, members)?;
                        let exit = self.builder.get_insert_block().unwrap();
                        self.builder
                            .build_unconditional_branch(join)
                            .map_err(|error| error.to_string())?;
                        incoming.push((tagged, exit));
                    } else {
                        self.builder
                            .build_unconditional_branch(rejected)
                            .map_err(|error| error.to_string())?;
                    }
                }
                if let Some(block) = class_dispatch {
                    self.builder.position_at_end(block);
                    let class_word_present = self
                        .builder
                        .build_int_compare(
                            IntPredicate::NE,
                            word,
                            self.context.i64_type().const_zero(),
                            "receiver_union_class_nonnull",
                        )
                        .map_err(|error| error.to_string())?;
                    let class_check = self
                        .context
                        .append_basic_block(entry_fn, "receiver_union_class_check");
                    self.builder
                        .build_conditional_branch(class_word_present, class_check, rejected)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(class_check);
                    // A derived identity also matches its ancestors. Test
                    // the deepest declared class first so Base | Derived
                    // selects Derived for a Derived instance.
                    classes.sort_by_key(|(_, _, depth)| *depth);
                    for (index, class, _) in classes.into_iter().rev() {
                        let matched = self
                            .context
                            .append_basic_block(entry_fn, &format!("receiver_union_class_{index}"));
                        let next = self.context.append_basic_block(
                            entry_fn,
                            &format!("receiver_union_next_class_{index}"),
                        );
                        let pointer = self
                            .builder
                            .build_int_to_ptr(
                                word,
                                self.context.ptr_type(AddressSpace::default()),
                                "receiver_union_class_pointer",
                            )
                            .map_err(|error| error.to_string())?;
                        let expected = self.intern_string(&class, "receiver_union_class_name")
                            .map_err(|error| error.to_string())?;
                        let is_class = self
                            .builder
                            .build_call(
                                self.module
                                    .get_function("thaw_object_has_class_identity_static")
                                    .unwrap(),
                                &[pointer.into(), expected.as_pointer_value().into()],
                                "receiver_union_is_class",
                            )
                            .map_err(|error| error.to_string())?
                            .try_as_basic_value()
                            .basic()
                            .ok_or("class identity returned no value")?
                            .into_int_value();
                        self.builder
                            .build_conditional_branch(is_class, matched, next)
                            .map_err(|error| error.to_string())?;
                        self.builder.position_at_end(matched);
                        let value = self.compile_non_arrow_receiver_value(
                            entry_fn,
                            &members[index],
                            kind,
                            word,
                            receiver_access,
                        )?;
                        let tagged = self.build_union_value(value, index, members)?;
                        let exit = self.builder.get_insert_block().unwrap();
                        self.builder
                            .build_unconditional_branch(join)
                            .map_err(|error| error.to_string())?;
                        incoming.push((tagged, exit));
                        self.builder.position_at_end(next);
                    }
                    self.builder
                        .build_unconditional_branch(rejected)
                        .map_err(|error| error.to_string())?;
                }
                self.builder.position_at_end(rejected);
                self.reject_non_arrow_receiver()?;
                self.builder.position_at_end(join);
                let selected = self
                    .builder
                    .build_phi(self.basic_type(receiver)?, "receiver_union_value")
                    .map_err(|error| error.to_string())?;
                selected.add_incoming(
                    &incoming
                        .iter()
                        .map(|(value, block)| {
                            (value as &dyn inkwell::values::BasicValue<'ctx>, *block)
                        })
                        .collect::<Vec<_>>(),
                );
                return Ok(selected.as_basic_value());
            }
            _ => {}
        }
        let (expected, value): (u64, BasicValueEnum<'ctx>) = match receiver {
            HirType::Undefined => (0, self.context.bool_type().const_zero().into()),
            HirType::Null => (1, self.context.bool_type().const_int(1, false).into()),
            HirType::Dictionary(_) => (
                7,
                self.builder
                    .build_int_to_ptr(
                        word,
                        self.context.ptr_type(AddressSpace::default()),
                        "receiver_json",
                    )
                    .map_err(|error| error.to_string())?
                    .into(),
            ),
            HirType::JsValue => (8, word.into()),
            HirType::Bool => (
                2,
                self.builder
                    .build_int_truncate(word, self.context.bool_type(), "receiver_bool")
                    .map_err(|error| error.to_string())?
                    .into(),
            ),
            HirType::F64 => (
                3,
                self.builder
                    .build_bit_cast(word, self.context.f64_type(), "receiver_number")
                    .map_err(|error| error.to_string())?,
            ),
            HirType::I64 | HirType::BigInt => (4, word.into()),
            HirType::Str | HirType::StrLiteral(_) | HirType::Symbol => {
                let expected = if matches!(receiver, HirType::Symbol) {
                    6
                } else {
                    5
                };
                (
                    expected,
                    self.builder
                        .build_int_to_ptr(
                            word,
                            self.context.ptr_type(AddressSpace::default()),
                            "receiver_string",
                        )
                        .map_err(|error| error.to_string())?
                        .into(),
                )
            }
            HirType::Object(fields)
                if fields
                    .first()
                    .is_some_and(|(name, _)| name.starts_with("__thaw_class_identity_\u{1e}")) =>
            {
                (
                    9,
                    self.builder
                        .build_int_to_ptr(
                            word,
                            self.context.ptr_type(AddressSpace::default()),
                            "receiver_native_class",
                        )
                        .map_err(|error| error.to_string())?
                        .into(),
                )
            }
            other => return Err(format!("unsupported non-arrow this type {other:?}")),
        };
        let kind_matches = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                kind,
                self.context.i8_type().const_int(expected, false),
                "receiver_kind_matches",
            )
            .map_err(|error| error.to_string())?;
        let valid = if let HirType::Object(fields) = receiver {
            let marker = fields[0]
                .0
                .strip_prefix("__thaw_class_identity_\u{1e}")
                .unwrap();
            let class = marker.split('\u{1f}').next().unwrap();
            let expected_class = self.intern_string(class, "receiver_expected_class")
                .map_err(|error| error.to_string())?;
            let identity = self
                .builder
                .build_call(
                    self.module
                        .get_function("thaw_object_has_class_identity_static")
                        .unwrap(),
                    &[
                        value.into_pointer_value().into(),
                        expected_class.as_pointer_value().into(),
                    ],
                    "receiver_class_identity",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("class identity returned no value")?
                .into_int_value();
            self.builder
                .build_and(kind_matches, identity, "receiver_valid_class")
                .map_err(|error| error.to_string())?
        } else {
            kind_matches
        };
        let accepted = self
            .context
            .append_basic_block(entry_fn, "receiver_accepted");
        let rejected = self
            .context
            .append_basic_block(entry_fn, "receiver_rejected");
        self.builder
            .build_conditional_branch(valid, accepted, rejected)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(rejected);
        self.reject_non_arrow_receiver()?;
        self.builder.position_at_end(accepted);
        if let HirType::StrLiteral(literal) = receiver {
            // A literal receiver keeps the same string ABI but must not
            // silently accept another string passed through .call/.apply.
            let expected = self
                .compile_raw_string_literal(literal.as_bytes())?
                .into_pointer_value();
            let compared = self
                .builder
                .build_call(
                    self.module.get_function("thaw_string_compare").unwrap(),
                    &[value.into_pointer_value().into(), expected.into()],
                    "receiver_literal_compare",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("string comparison returned no value")?
                .into_int_value();
            let same = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    compared,
                    self.context.i32_type().const_zero(),
                    "receiver_literal_matches",
                )
                .map_err(|error| error.to_string())?;
            let matched = self
                .context
                .append_basic_block(entry_fn, "receiver_literal_accepted");
            self.builder
                .build_conditional_branch(same, matched, rejected)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(matched);
        }
        Ok(value)
    }

    // All scalar cases create an owned Json root, just like other Json
    // constructors. A lambda parameter is borrowed for its invocation and
    // may return or capture the root, so the adapter cannot destroy it here.
    fn compile_non_arrow_json_value(
        &mut self,
        entry_fn: FunctionValue<'ctx>,
        kind: IntValue<'ctx>,
        word: IntValue<'ctx>,
    ) -> Result<PointerValue<'ctx>, String> {
        self.tracks_owned_json_roots = true;
        let join = self
            .context
            .append_basic_block(entry_fn, "receiver_json_ready");
        let rejected = self
            .context
            .append_basic_block(entry_fn, "receiver_json_rejected");
        let cases = [0_u64, 1, 2, 3, 4, 5, 6, 7, 8, 9].map(|tag| {
            (
                tag,
                self.context
                    .append_basic_block(entry_fn, &format!("receiver_json_{tag}")),
            )
        });
        let branches = cases
            .iter()
            .map(|(tag, block)| (self.context.i8_type().const_int(*tag, false), *block))
            .collect::<Vec<_>>();
        self.builder
            .build_switch(kind, rejected, &branches)
            .map_err(|error| error.to_string())?;
        let pointer = self.context.ptr_type(AddressSpace::default());
        let mut incoming = Vec::with_capacity(cases.len());
        for (tag, block) in cases {
            self.builder.position_at_end(block);
            let value = match tag {
                0 | 1 => self
                    .builder
                    .build_call(
                        self.module
                            .get_function(if tag == 0 {
                                "thaw_json_undefined"
                            } else {
                                "thaw_json_null"
                            })
                            .unwrap(),
                        &[],
                        "receiver_json_nullish",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("nullish receiver constructor returned no value")?
                    .into_pointer_value(),
                2 => {
                    let value = self
                        .builder
                        .build_int_truncate(word, self.context.i8_type(), "receiver_json_bool")
                        .map_err(|error| error.to_string())?;
                    self.builder
                        .build_call(
                            self.module.get_function("thaw_json_receiver_bool").unwrap(),
                            &[value.into()],
                            "receiver_json_bool_root",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("bool receiver constructor returned no value")?
                        .into_pointer_value()
                }
                3 => {
                    let value = self
                        .builder
                        .build_bit_cast(word, self.context.f64_type(), "receiver_json_number")
                        .map_err(|error| error.to_string())?;
                    self.builder
                        .build_call(
                            self.module
                                .get_function("thaw_json_receiver_number")
                                .unwrap(),
                            &[value.into()],
                            "receiver_json_number_root",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("number receiver constructor returned no value")?
                        .into_pointer_value()
                }
                4 => self.compile_json_bigint(word.into())?.into_pointer_value(),
                5 => {
                    let value = self
                        .builder
                        .build_int_to_ptr(word, pointer, "receiver_json_string")
                        .map_err(|error| error.to_string())?;
                    self.builder
                        .build_call(
                            self.module
                                .get_function("thaw_json_receiver_string")
                                .unwrap(),
                            &[value.into()],
                            "receiver_json_string_root",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("string receiver constructor returned no value")?
                        .into_pointer_value()
                }
                6 => {
                    self.js_mark_handles_used();
                    let entry = entry_fn
                        .get_first_basic_block()
                        .ok_or("receiver function has no entry block")?;
                    let entry_builder = self.context.create_builder();
                    if let Some(first) = entry.get_first_instruction() {
                        entry_builder.position_before(&first);
                    } else {
                        entry_builder.position_at_end(entry);
                    }
                    let buffer = entry_builder
                        .build_alloca(pointer, "receiver_symbol_handle_ledger")
                        .map_err(|error| error.to_string())?;
                    let capacity = entry_builder
                        .build_alloca(self.context.i64_type(), "receiver_symbol_handle_capacity")
                        .map_err(|error| error.to_string())?;
                    entry_builder
                        .build_store(buffer, pointer.const_null())
                        .map_err(|error| error.to_string())?;
                    entry_builder
                        .build_store(capacity, self.context.i64_type().const_zero())
                        .map_err(|error| error.to_string())?;
                    let ledger = NativeHandleLedger { buffer, capacity };
                    self.begin_live_native_projection_scope(ledger);

                    let symbol = self
                        .builder
                        .build_int_to_ptr(word, pointer, "receiver_json_symbol")
                        .map_err(|error| error.to_string())?;
                    // a thaw-js handle needs no placeholder object to be read back as its id
                    let handle: BasicValueEnum<'ctx> =
                        self.compile_live_symbol_handle(symbol, ledger)?.into();
                    let converted = self
                        .builder
                        .build_call(
                            self.module
                                .get_function("thaw_json_from_borrowed_handle")
                                .unwrap(),
                            &[handle.into()],
                            "receiver_json_symbol_live",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("symbol receiver conversion returned no value")?;
                    self.release_native_handle_ledger(ledger)?;
                    self.finish_live_native_projection_scope()?;
                    self.compile_check_json_host_error(converted, Some("thaw_json_destroy"))?
                        .into_pointer_value()
                }
                7 => self
                    .builder
                    .build_int_to_ptr(word, pointer, "receiver_json_existing")
                    .map_err(|error| error.to_string())?,
                8 => {
                    self.js_mark_handles_used();
                    self.compile_register_js_callback_host_operations()?;
                    let value = self
                        .builder
                        .build_call(
                            self.module
                                .get_function("thaw_json_from_borrowed_handle")
                                .unwrap(),
                            &[word.into()],
                            "receiver_json_live_host",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("live receiver conversion returned no value")?;
                    self.compile_check_json_host_error(value, Some("thaw_json_destroy"))?
                        .into_pointer_value()
                }
                9 => {
                    self.js_mark_handles_used();
                    self.begin_fresh_event_key_argument_scope();
                    let owner = self
                        .builder
                        .build_int_to_ptr(word, pointer, "receiver_native_object")
                        .map_err(|error| error.to_string())?;
                    let empty_layout = self.intern_string("", "receiver_full_projector_layout")
                        .map_err(|error| error.to_string())?;
                    let projector = self
                        .builder
                        .build_call(
                            self.module.get_function("thaw_object_projector").unwrap(),
                            &[owner.into(), empty_layout.as_pointer_value().into()],
                            "receiver_full_projector",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("full native receiver projector lookup returned no value")?
                        .into_pointer_value();
                    let missing = self
                        .builder
                        .build_is_null(projector, "receiver_projector_missing")
                        .map_err(|error| error.to_string())?;
                    let function = self.current_function();
                    let rejected = self
                        .context
                        .append_basic_block(function, "receiver_projector_rejected");
                    let accepted = self
                        .context
                        .append_basic_block(function, "receiver_projector_ready");
                    self.builder
                        .build_conditional_branch(missing, rejected, accepted)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(rejected);
                    self.reject_non_arrow_receiver()?;
                    self.builder.position_at_end(accepted);
                    let code = self
                        .builder
                        .build_load(pointer, projector, "receiver_projector_code")
                        .map_err(|error| error.to_string())?
                        .into_pointer_value();
                    let factory = self
                        .builder
                        .build_indirect_call(
                            self.function_type(&[], &HirType::JsValue)?,
                            code,
                            &[projector.into()],
                            "call_receiver_projector",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("native receiver projector returned no handle")?
                        .into_int_value();
                    self.track_fresh_event_key_handle(factory)?;
                    self.branch_on_pending_exception()?;
                    let converted = self
                        .builder
                        .build_call(
                            self.module
                                .get_function("thaw_json_from_borrowed_handle")
                                .unwrap(),
                            &[factory.into()],
                            "receiver_projected_json",
                        )
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("native receiver projection conversion returned no value")?;
                    let fresh_handles = self.finish_fresh_event_key_argument_scope()?;
                    self.release_fresh_event_key_handles(&fresh_handles)?;
                    self.compile_check_json_host_error(converted, Some("thaw_json_destroy"))?
                        .into_pointer_value()
                }
                _ => unreachable!(),
            };
            let value = if tag == 7 || tag == 8 {
                value
            } else {
                let tracked = self
                    .builder
                    .build_call(
                        self.module
                            .get_function("thaw_json_track_arena_owned_root")
                            .unwrap(),
                        &[value.into()],
                        "track_receiver_json_root",
                    )
                    .map_err(|error| error.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or("tracked receiver returned no value")?;
                self.compile_check_json_host_error(tracked, Some("thaw_json_destroy"))?
                    .into_pointer_value()
            };
            let exit = self
                .builder
                .get_insert_block()
                .ok_or("receiver conversion has no exit")?;
            self.builder
                .build_unconditional_branch(join)
                .map_err(|error| error.to_string())?;
            incoming.push((value, exit));
        }
        self.builder.position_at_end(rejected);
        self.compile_throw_type_error("Incompatible function receiver")?;
        self.builder.position_at_end(join);
        let selected = self
            .builder
            .build_phi(pointer, "receiver_json_value")
            .map_err(|error| error.to_string())?;
        selected.add_incoming(
            &incoming
                .iter()
                .map(|(value, block)| (value as &dyn inkwell::values::BasicValue<'ctx>, *block))
                .collect::<Vec<_>>(),
        );
        Ok(selected.as_basic_value().into_pointer_value())
    }

    /// Creates the closure and labels its kind (`[AsyncFunction (anonymous)]`); a named
    /// binding re-registers the same code pointer with its name in `compile_expr_named`.
    /// Plain anonymous functions stay unregistered (`[Function (anonymous)]` by default).
    fn compile_lambda(
        &mut self,
        captures: &[HirParam],
        params: &[HirParam],
        ret: &HirType,
        body: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let closure = self.compile_lambda_closure(captures, params, ret, body)?;
        let kind = named_function_kind(ret, body);
        if kind != 'f' && closure.is_pointer_value() {
            self.compile_register_function_label(closure, &kind.to_string())?;
        }
        Ok(closure)
    }

    fn compile_lambda_closure(
        &mut self,
        captures: &[HirParam],
        params: &[HirParam],
        ret: &HirType,
        body: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        if let HirType::Promise(resolved) = ret {
            let frame_functions = self
                .frame_async_functions
                .keys()
                .chain(self.promise_returning_functions.iter())
                .cloned()
                .collect::<std::collections::HashSet<_>>();
            let suspends = match body {
                HirExpr::Block(statements) => statements
                    .iter()
                    .any(|statement| self.stmt_awaits_frame_source(statement, &frame_functions)),
                expression => self.expr_awaits_frame_source(expression, &frame_functions),
            };
            // A `Promise<void>` block that can run off its end needs the coroutine too: only it
            // supplies the settled promise (its `await` may sit inside a helper closure).
            let runs_off_end = **resolved == HirType::Void
                && matches!(body, HirExpr::Block(statements)
                    if !matches!(statements.last(), Some(HirStmt::Return(_) | HirStmt::Throw(_))));
            if suspends || runs_off_end {
                return self.compile_async_lambda(captures, params, resolved, body);
            }
        }
        let _parent_block = self
            .builder
            .get_insert_block()
            .ok_or("lambda must be emitted inside a function")?;
        let param_types = params
            .iter()
            .map(|param| param.ty.clone())
            .collect::<Vec<_>>();
        let function_type = self.function_type(&param_types, ret)?;
        // An identical generated lambda was compiled before: point this closure at that function.
        let dedupe_key = self.lambda_dedupe_key(captures, params, ret, body);
        if let Some((entry, this_adapter, symbol)) =
            dedupe_key.as_ref().and_then(|key| self.lambda_dedupe.get(key)).cloned()
        {
            let closure = self.allocate_lambda_environment(entry, this_adapter, captures)?;
            self.last_lambda_symbol = Some(symbol);
            return Ok(closure.into());
        }
        let name = format!("__thaw_lambda_{}", self.next_lambda);
        self.next_lambda += 1;
        let function = self
            .module
            .add_function(&name, function_type, Some(Linkage::Internal));
        // A function the source wrote (see `thaw_hir::USER_FN_MARK`) gets a frame in `Error.stack`.
        let user_mark = user_function_mark(body);
        if let Some((line, col, via, frame_name, file)) = &user_mark {
            self.mark_for_stack_frames(function, &name);
            if !file.is_empty() {
                self.stack_locs.insert(name.clone(), SourceLoc { file: file.clone(), line: *line, col: *col });
            }
            if !frame_name.is_empty() {
                self.lambda_frame_names.insert(name.clone(), frame_name.clone());
            }
            if !via.is_empty() {
                self.frame_vias.insert(name.clone(), via.clone());
            }
        }
        let (entry, this_adapter) = if params
            .first()
            .is_some_and(|param| param.name == "__thaw_this")
        {
            self.compile_non_arrow_entries(function, params, ret, &name)?
        } else {
            (
                function,
                self.compile_ignored_this_adapter(
                    function,
                    &param_types,
                    ret,
                    &format!("{name}__thaw_this_adapter"),
                )?,
            )
        };

        let i64_type = self.context.i64_type();
        let frame_captures = captures
            .iter()
            .filter(|capture| {
                self.variables
                    .get(&capture.name)
                    .is_some_and(|(cell, _)| self.async_frame_cells.contains(cell))
            })
            .map(|capture| capture.name.clone())
            .collect::<HashSet<_>>();
        // Closure captures retain their variable cells so mutations remain
        // visible when the function value is invoked later.
        let closure = self.allocate_lambda_environment(entry, this_adapter, captures)?;
        // Promoting a Promise capture splits the block, so the builder is no
        // longer in the block it started in: resume after the body there.
        let parent_block = self
            .builder
            .get_insert_block()
            .ok_or("lambda must be emitted inside a function")?;
        let arena_captures = captures
            .iter()
            .filter(|capture| {
                self.arena_variables.contains(&capture.name) || self.iteration_captures.contains(&capture.name)
            })
            .map(|capture| capture.name.clone())
            .collect::<HashSet<_>>();

        let saved_variables = std::mem::take(&mut self.variables);
        let saved_scope_context = self.take_codegen_scope_context();
        let saved_for_iteration_frame_slots = std::mem::take(&mut self.for_iteration_frame_slots);
        let saved_catch_native_text = std::mem::take(&mut self.catch_native_text);
        let saved_variable_hir_types = std::mem::take(&mut self.variable_hir_types);
        let saved_arena_variables = std::mem::replace(&mut self.arena_variables, arena_captures);
        let result = (|| -> Result<(), String> {
            let entry = self.context.append_basic_block(function, "entry");
            self.builder.position_at_end(entry);
            let environment = function
                .get_first_param()
                .ok_or("closure function is missing its environment")?
                .into_pointer_value();
            for (index, capture) in captures.iter().enumerate() {
                let ty = self.basic_type(&capture.ty)?;
                let offset = i64_type.const_int(CLOSURE_CAPTURE_BASE + (index as u64 * 8), false);
                let capture_slot = unsafe {
                    self.builder
                        .build_in_bounds_gep(
                            self.context.i8_type(),
                            environment,
                            &[offset],
                            "captured",
                        )
                        .map_err(|error| error.to_string())?
                };
                let variable_cell = self
                    .builder
                    .build_load(
                        self.context.ptr_type(AddressSpace::default()),
                        capture_slot,
                        "capture_cell",
                    )
                    .map_err(|error| error.to_string())?
                    .into_pointer_value();
                if frame_captures.contains(&capture.name) {
                    self.async_frame_cells.insert(variable_cell);
                }
                self.variables
                    .insert(capture.name.clone(), (variable_cell, ty));
                self.variable_hir_types
                    .insert(capture.name.clone(), capture.ty.clone());
            }
            for (value, param) in function.get_param_iter().skip(1).zip(params) {
                let ty = self.basic_type(&param.ty)?;
                let slot = self.allocate_variable_cell(ty, &param.name)?;
                self.builder
                    .build_store(slot, value)
                    .map_err(|error| error.to_string())?;
                self.variables.insert(param.name.clone(), (slot, ty));
                self.variable_hir_types
                    .insert(param.name.clone(), param.ty.clone());
                if matches!(param.ty, HirType::Promise(_)) {
                    self.register_stack_promise_slot(slot, &param.name)?;
                }
            }

            self.emit_stack_overflow_guard()?;
            match body {
                HirExpr::Block(stmts) => {
                    let stmts = if user_mark.is_some() { &stmts[1..] } else { stmts };
                    let terminated = self.compile_block(stmts)?;
                    if !terminated {
                        if *ret == HirType::Void {
                            self.emit_stack_promise_cleanup()?;
                            self.builder
                                .build_return(None)
                                .map_err(|error| error.to_string())?;
                        } else if ends_with_exhaustive_switch(stmts, ret) {
                            self.builder
                                .build_unreachable()
                                .map_err(|error| error.to_string())?;
                        } else if let Some(undefined) = fallthrough_undefined(ret) {
                            let value = self.compile_owned_return_value(&undefined)?;
                            self.emit_stack_promise_cleanup()?;
                            self.builder
                                .build_return(Some(&value))
                                .map_err(|error| error.to_string())?;
                        } else {
                            return Err(format!(
                                "lambda `{name}` does not return a value on all paths"
                            ));
                        }
                    }
                }
                expr => {
                    let expr = match expr {
                        HirExpr::EvalThen(_, inner) if user_mark.is_some() => inner.as_ref(),
                        expr => expr,
                    };
                    if *ret == HirType::Void {
                        if self.promise_expression_needs_discard(expr) {
                            self.compile_and_discard_promise_expression(expr)?;
                        } else {
                            self.compile_expr(expr)?;
                        }
                        self.emit_stack_promise_cleanup()?;
                        self.builder
                            .build_return(None)
                            .map_err(|error| error.to_string())?;
                    } else {
                        let value = match ret {
                            HirType::Promise(_) => {
                                self.compile_native_promise_result_for_return(expr, ret)?
                            }
                            HirType::Union(members)
                                if members
                                    .iter()
                                    .any(|member| matches!(member, HirType::Promise(_))) =>
                            {
                                self.compile_native_promise_result_for_return(expr, ret)?
                            }
                            _ => self.compile_owned_return_value(expr)?,
                        };
                        self.emit_stack_promise_cleanup()?;
                        self.builder
                            .build_return(Some(&value))
                            .map_err(|error| error.to_string())?;
                    }
                }
            }
            Ok(())
        })();
        self.variables = saved_variables;
        self.replace_codegen_scope_context(saved_scope_context);
        self.for_iteration_frame_slots = saved_for_iteration_frame_slots;
        self.catch_native_text = saved_catch_native_text;
        self.variable_hir_types = saved_variable_hir_types;
        self.arena_variables = saved_arena_variables;
        self.builder.position_at_end(parent_block);
        result?;
        if let Some(key) = dedupe_key {
            self.lambda_dedupe.insert(key, (entry, this_adapter, name.clone()));
        }
        self.last_lambda_symbol = Some(name.clone());
        Ok(closure.into())
    }

    /// Compiles `value` stored under the source name `name`; a function expression there is
    /// named after it (`const f = () => 1` prints `[Function: f]`).
    fn compile_expr_named(
        &mut self,
        name: &str,
        value: &HirExpr,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let compiled = self.compile_expr(value)?;
        let mut inner = value;
        while let HirExpr::TypedClosure(_, closure) | HirExpr::NonArrowFunction(closure) = inner {
            inner = closure;
        }
        if let HirExpr::Lambda(_, _, ret, body) = inner {
            let display = function_display_name(name);
            // A named arrow shows up in `Error.stack` as `at <name>`; unnamed lambdas stay out of it.
            if let Some(symbol) = self.last_lambda_symbol.take() {
                if let Some(function) = self.module.get_function(&symbol) {
                    if !display.starts_with("__thaw") {
                        if !Self::in_stack_frame_section(function) {
                            self.mark_for_stack_frames(function, &symbol);
                        }
                        self.lambda_frame_names.insert(symbol, display.clone());
                    }
                }
            }
            if compiled.is_pointer_value() && !display.starts_with("__thaw") {
                let kind = named_function_kind(ret, body);
                self.compile_register_function_label(compiled, &format!("{kind}{display}"))?;
            }
        }
        Ok(compiled)
    }

    /// Registers the `console.log` label (`"<kind><name>"`) of the function `closure` points to.
    fn compile_register_function_label(
        &mut self,
        closure: BasicValueEnum<'ctx>,
        label: &str,
    ) -> Result<(), String> {
        let label = self.intern_string(label, "function_label")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_function_name_set").unwrap(),
                &[closure.into(), label.as_pointer_value().into()],
                "register_function_label",
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn compile_function_ref(
        &mut self,
        name: &str,
        params: &[HirType],
        ret: &HirType,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let target = self
            .module
            .get_function(&Self::llvm_symbol_for(name))
            .ok_or_else(|| format!("function value `{name}` is not declared"))?;
        let target_symbol = target.get_name().to_string_lossy().into_owned();
        let abi_signature = self.function_type(params, ret)?;
        if let Some(closure) = self
            .function_ref_closures
            .get(&target_symbol)
            .and_then(|entries| {
                entries
                    .iter()
                    .find(|(signature, _)| *signature == abi_signature)
            })
            .map(|(_, closure)| *closure)
        {
            self.alias_secondary_function_ref(&target_symbol, closure)?;
            return Ok(closure.into());
        }
        let adapter_name = format!("__thaw_function_ref_{}", self.next_lambda);
        self.next_lambda += 1;
        let adapter =
            self.module
                .add_function(&adapter_name, abi_signature, Some(Linkage::Internal));
        let parent = self.builder.get_insert_block().unwrap();
        let entry = self.context.append_basic_block(adapter, "entry");
        self.builder.position_at_end(entry);
        let args = adapter
            .get_param_iter()
            .skip(1)
            .map(BasicMetadataValueEnum::from)
            .collect::<Vec<_>>();
        let call = self
            .builder
            .build_call(target, &args, "invoke_function_ref")
            .map_err(|error| error.to_string())?;
        if *ret == HirType::Void {
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        } else {
            let value = call
                .try_as_basic_value()
                .basic()
                .ok_or("function reference returned no value")?;
            if *ret == HirType::JsValue && value.is_int_value() {
                // a named function may return its borrowed argument; the callback adapter releases the result
                self.builder
                    .build_call(
                        self.module.get_function("thaw_tjs_retain_handle").unwrap(),
                        &[value.into()],
                        "retain_function_ref_result",
                    )
                    .map_err(|e| e.to_string())?;
            }
            self.builder
                .build_return(Some(&value))
                .map_err(|e| e.to_string())?;
        }
        self.builder.position_at_end(parent);
        let this_adapter = self.compile_ignored_this_adapter(
            adapter,
            params,
            ret,
            &format!("{adapter_name}__thaw_this_adapter"),
        )?;
        let pointer_type = self.context.ptr_type(AddressSpace::default());
        let closure_type = pointer_type.array_type(2);
        let initializer = pointer_type.const_array(&[
            adapter.as_global_value().as_pointer_value(),
            this_adapter.as_global_value().as_pointer_value(),
        ]);
        let closure =
            self.module
                .add_global(closure_type, None, &format!("{adapter_name}__closure"));
        closure.set_linkage(Linkage::Private);
        closure.set_initializer(&initializer);
        closure.set_constant(true);
        closure.set_alignment(8);
        let closure = closure.as_pointer_value();
        self.function_ref_closures
            .entry(target_symbol.clone())
            .or_default()
            .push((abi_signature, closure));
        self.alias_secondary_function_ref(&target_symbol, closure)?;
        Ok(closure.into())
    }

    /// A function referenced through a second ABI signature gets a second
    /// constant closure; record it as an alias of the first so `===` and
    /// Map/Set keys see one identity.
    fn alias_secondary_function_ref(
        &mut self,
        target_symbol: &str,
        closure: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let first = self.function_ref_closures[target_symbol][0].1;
        if first == closure {
            return Ok(());
        }
        self.builder
            .build_call(
                self.module.get_function("thaw_closure_alias_register").unwrap(),
                &[closure.into(), first.into()],
                "function_ref_alias",
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Allocates `[i64 length][f64 elem0]...[f64 elemN-1]` from the arena
    /// and returns a pointer to the start of the buffer (the array value).
    fn compile_method_ref(
        &mut self,
        unbound: &str,
        explicit: &str,
        params: &[HirType],
        ret: &HirType,
        is_static: bool,
        receiver_class: Option<&str>,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let unbound_target = self
            .module
            .get_function(&Self::llvm_symbol_for(unbound))
            .ok_or_else(|| format!("unbound method entry `{unbound}` is not declared"))?;
        let explicit_target = self
            .module
            .get_function(&Self::llvm_symbol_for(explicit))
            .ok_or_else(|| format!("explicit method entry `{explicit}` is not declared"))?;
        // A method reference captures nothing, so it is one interned constant
        // closure per (entries, ABI): `k.m === k.m` (one shared prototype
        // function in JS).
        let abi_signature = self.function_type(params, ret)?;
        let cache_key = format!(
            "method_ref|{}|{}|{receiver_class:?}",
            unbound_target.get_name().to_string_lossy(),
            explicit_target.get_name().to_string_lossy()
        );
        if let Some(closure) = self
            .function_ref_closures
            .get(&cache_key)
            .and_then(|entries| entries.iter().find(|(signature, _)| *signature == abi_signature))
            .map(|(_, closure)| *closure)
        {
            return Ok(closure.into());
        }
        let ordinary_name = format!("__thaw_method_ref_{}", self.next_lambda);
        self.next_lambda += 1;
        let ordinary = self
            .module
            .add_function(&ordinary_name, abi_signature, Some(Linkage::Internal));
        let parent = self.builder.get_insert_block().unwrap();
        let entry = self.context.append_basic_block(ordinary, "entry");
        self.builder.position_at_end(entry);
        let arguments = ordinary
            .get_param_iter()
            .skip(1)
            .map(BasicMetadataValueEnum::from)
            .collect::<Vec<_>>();
        let call = self
            .builder
            .build_call(unbound_target, &arguments, "invoke_unbound_method")
            .map_err(|error| error.to_string())?;
        if *ret == HirType::Void {
            self.builder
                .build_return(None)
                .map_err(|error| error.to_string())?;
        } else {
            let value = call
                .try_as_basic_value()
                .basic()
                .ok_or("unbound method entry returned no value")?;
            self.builder
                .build_return(Some(&value))
                .map_err(|error| error.to_string())?;
        }
        let this_entry = self.module.add_function(
            &format!("{ordinary_name}__thaw_this_adapter"),
            self.this_entry_function_type(params, ret)?,
            Some(Linkage::Internal),
        );
        let entry = self.context.append_basic_block(this_entry, "entry");
        self.builder.position_at_end(entry);
        let mut arguments = Vec::with_capacity(params.len() + usize::from(!is_static));
        if !is_static {
            let receiver_class =
                receiver_class.ok_or("instance method is missing its nominal receiver")?;
            let tagged = this_entry.get_nth_param(1).unwrap().into_struct_value();
            let kind = self
                .builder
                .build_extract_value(tagged, 0, "method_receiver_kind")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let word = self
                .builder
                .build_extract_value(tagged, 1, "method_receiver_word")
                .map_err(|error| error.to_string())?
                .into_int_value();
            let receiver = self
                .builder
                .build_int_to_ptr(
                    word,
                    self.context.ptr_type(AddressSpace::default()),
                    "method_receiver",
                )
                .map_err(|error| error.to_string())?;
            let expected = self.intern_string(receiver_class, "expected_receiver_class")
                .map_err(|error| error.to_string())?;
            let actual_class = self
                .builder
                .build_call(
                    self.module
                        .get_function("thaw_object_has_class_identity_static")
                        .unwrap(),
                    &[receiver.into(), expected.as_pointer_value().into()],
                    "method_receiver_identity",
                )
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("class identity check returned no value")?
                .into_int_value();
            let native_kind = self
                .builder
                .build_int_compare(
                    IntPredicate::EQ,
                    kind,
                    self.context.i8_type().const_int(9, false),
                    "method_receiver_is_native",
                )
                .map_err(|error| error.to_string())?;
            let valid = self
                .builder
                .build_and(native_kind, actual_class, "method_receiver_valid")
                .map_err(|error| error.to_string())?;
            let rejected = self
                .context
                .append_basic_block(this_entry, "method_receiver_rejected");
            let accepted = self
                .context
                .append_basic_block(this_entry, "method_receiver_accepted");
            self.builder
                .build_conditional_branch(valid, accepted, rejected)
                .map_err(|error| error.to_string())?;
            self.builder.position_at_end(rejected);
            let saved_catch_context = self.take_catch_context();
            let saved_async_completion = self.active_async_completion.take();
            let thrown = self.compile_throw_type_error("Incompatible method receiver");
            self.replace_catch_context(saved_catch_context);
            self.active_async_completion = saved_async_completion;
            thrown?;
            self.builder.position_at_end(accepted);
            arguments.push(BasicMetadataValueEnum::from(receiver));
        }
        arguments.extend(
            this_entry
                .get_param_iter()
                .skip(2)
                .map(BasicMetadataValueEnum::from),
        );
        let call = self
            .builder
            .build_call(explicit_target, &arguments, "invoke_method_with_this")
            .map_err(|error| error.to_string())?;
        if *ret == HirType::Void {
            self.builder
                .build_return(None)
                .map_err(|error| error.to_string())?;
        } else {
            let value = call
                .try_as_basic_value()
                .basic()
                .ok_or("explicit method entry returned no value")?;
            self.builder
                .build_return(Some(&value))
                .map_err(|error| error.to_string())?;
        }
        self.builder.position_at_end(parent);
        let pointer_type = self.context.ptr_type(AddressSpace::default());
        let global = self.module.add_global(
            pointer_type.array_type(2),
            None,
            &format!("{ordinary_name}__closure"),
        );
        global.set_linkage(Linkage::Private);
        global.set_initializer(&pointer_type.const_array(&[
            ordinary.as_global_value().as_pointer_value(),
            this_entry.as_global_value().as_pointer_value(),
        ]));
        global.set_constant(true);
        global.set_alignment(8);
        let closure = global.as_pointer_value();
        self.function_ref_closures
            .entry(cache_key)
            .or_default()
            .push((abi_signature, closure));
        Ok(closure.into())
    }
}

/// The source name behind a function value's compiler symbol (`__thawmod3_f`, `__thaw_class_K_method_m__thaw_unbound`).
fn function_display_name(symbol: &str) -> String {
    let mut name = symbol.strip_suffix("__thaw_unbound").unwrap_or(symbol);
    if name.starts_with("__thaw_class_") {
        if let Some(position) = name
            .rfind("_method_")
            .map(|index| index + "_method_".len())
            .or_else(|| name.rfind("_static_").map(|index| index + "_static_".len()))
        {
            name = &name[position..];
        }
    }
    match name
        .strip_prefix("__thawmod")
        .and_then(|rest| rest.split_once('_'))
    {
        Some((digits, original)) if digits.bytes().all(|byte| byte.is_ascii_digit()) => {
            original.to_string()
        }
        _ => name.to_string(),
    }
}

fn named_function_kind(ret: &HirType, body: &HirExpr) -> char {
    if let HirType::Function(params, result) = ret {
        if params.len() == 6
            && matches!(&params[0], HirType::I64)
            && matches!(&params[1], HirType::Json)
            && (3..6).all(|index| matches!(&params[index], HirType::Array(_)))
        {
            return if matches!(result.as_ref(), HirType::Promise(_)) {
                'A'
            } else {
                'g'
            };
        }
    }
    if matches!(ret, HirType::Promise(_))
        && (thaw_hir::hir_expr_contains_await(body) || has_async_resolver(body))
    {
        'a'
    } else {
        'f'
    }
}

fn has_async_resolver(expr: &HirExpr) -> bool {
    let is_async_promise = |executor: &HirExpr| {
        matches!(executor, HirExpr::Lambda(_, params, _, _)
            if params.iter().any(|param| param.name.starts_with("__thaw_async_arrow_resolve_")))
    };
    match expr {
        HirExpr::PromiseNew(executor, _, _, _) => is_async_promise(executor),
        HirExpr::Block(statements) => statements.iter().any(|statement| {
            matches!(statement, HirStmt::Return(Some(value)) if has_async_resolver(value))
        }),
        _ => false,
    }
}

/// `(line, col, via, name, file)` of the `thaw_hir::USER_FN_MARK` a lowered source function starts its body with.
fn user_function_mark(body: &HirExpr) -> Option<(u32, u32, String, String, String)> {
    let mark = match body {
        HirExpr::Block(stmts) => match stmts.first()? {
            HirStmt::Expr(mark) => mark,
            _ => return None,
        },
        HirExpr::EvalThen(mark, _) => mark,
        _ => return None,
    };
    let HirExpr::Lit(HirLit::Str(text)) = mark else { return None };
    let mut fields = text.strip_prefix(thaw_hir::USER_FN_MARK)?.strip_prefix('\u{1}')?.splitn(5, '\u{1}');
    let (line, col) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
    Some((line, col, fields.next()?.into(), fields.next()?.into(), fields.next()?.into()))
}
