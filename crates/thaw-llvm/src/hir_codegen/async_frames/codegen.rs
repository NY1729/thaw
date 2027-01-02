impl<'ctx> HirCompiler<'ctx> {
    fn async_frame_field(
        &self,
        frame: PointerValue<'ctx>,
        offset: u64,
        name: &str,
    ) -> Result<PointerValue<'ctx>, String> {
        let offset = self.context.i64_type().const_int(offset, false);
        unsafe {
            self.builder
                .build_in_bounds_gep(self.context.i8_type(), frame, &[offset], name)
                .map_err(|e| e.to_string())
        }
    }

    fn compile_frame_async_function(
        &mut self,
        func: &HirFunction,
        plan: &FrameAsyncPlan,
    ) -> Result<(), String> {
        // A Promise subscription owns an ArenaRoot for its suspended frame.
        // Start tracing before the entrypoint can allocate that frame.
        self.tracks_owned_json_roots = true;
        let segments = &plan.segments;
        let symbol = Self::llvm_symbol_for(&func.name);
        let ramp = self.module.get_function(&symbol).unwrap();
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let escaping = thaw_hir::closure_captured_names_escaping(&func.body);
        let outer_fresh = std::mem::replace(
            &mut self.fresh_bindings,
            thaw_hir::fresh_cell_bindings(&func.body).into_iter().collect(),
        );
        // Captures whose frame field holds the address of the closure's capture slot, not the cell.
        let mut boxed = std::collections::BTreeSet::new();
        thaw_hir::declared_fresh_bindings(&func.body, &mut boxed);
        let resume_ty = self
            .context
            .void_type()
            .fn_type(&[ptr_ty.into(), ptr_ty.into()], false);
        let resume = self.module.add_function(
            &format!("{symbol}.resume"),
            resume_ty,
            Some(Linkage::Internal),
        );
        // A resumed async function is on the stack under the event loop, named like its ramp.
        self.mark_for_stack_frames(resume, &func.name);

        let entry = self.context.append_basic_block(ramp, "entry");
        self.builder.position_at_end(entry);
        self.variables.clear();
        self.stack_promise_slots.clear();
        self.for_iteration_frame_slots.clear();
        self.catch_native_text.clear();
        self.variable_hir_types.clear();
        self.arena_variables.clear();
        self.clear_catch_context();
        self.loop_scopes.clear();
        self.loop_promotion_scopes.clear();
        self.seed_global_variables();
        // Unbounded async recursion would otherwise run the ramps off the stack.
        // ponytail: throws synchronously (Node rejects the promise); a try/await caller sees the same RangeError.
        self.emit_stack_overflow_guard()?;

        let alloc = self.module.get_function("thaw_arena_alloc").unwrap();
        let frame = self
            .builder
            .build_call(
                alloc,
                &[
                    self.context
                        .i64_type()
                        .const_int(self.async_frame_size(plan)?, false)
                        .into(),
                    self.context.i64_type().const_int(8, false).into(),
                ],
                "async_frame",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("arena allocator returned no frame")?
            .into_pointer_value();
        let frame_missing = self.builder.build_is_null(frame, "async_frame_is_null")
            .map_err(|error| error.to_string())?;
        let frame_failed = self.context.append_basic_block(ramp, "async_frame_allocation_failed");
        let frame_ready = self.context.append_basic_block(ramp, "async_frame_allocation_ready");
        self.builder.build_conditional_branch(frame_missing, frame_failed, frame_ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(frame_failed);
        self.compile_throw_type_error("Cannot allocate async frame")?;
        self.builder.position_at_end(frame_ready);
        let completion = self
            .builder
            .build_call(
                self.module.get_function("thaw_promise_new").unwrap(),
                &[],
                "async_completion",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("promise allocator returned no value")?
            .into_pointer_value();
        let completion_missing = self.builder.build_is_null(completion, "async_completion_is_null")
            .map_err(|error| error.to_string())?;
        let completion_failed = self.context.append_basic_block(ramp, "async_completion_allocation_failed");
        let completion_ready = self.context.append_basic_block(ramp, "async_completion_allocation_ready");
        self.builder.build_conditional_branch(completion_missing, completion_failed, completion_ready)
            .map_err(|error| error.to_string())?;
        self.builder.position_at_end(completion_failed);
        self.compile_throw_type_error("Cannot allocate async completion")?;
        self.builder.position_at_end(completion_ready);
        let completion_slot =
            self.async_frame_field(frame, ASYNC_COMPLETION_OFFSET, "completion_slot")?;
        // The frame owns an internal token on its completion Promise: a caller
        // may drop the Promise of an unawaited call before the suspended frame
        // resumes and settles it, which must not free the Promise underneath.
        // The token is released when the arena reclaims the frame.
        self.builder
            .build_store(completion_slot, ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        self.store_arena_promise_slot(
            frame,
            completion_slot,
            &HirType::Promise(Box::new(HirType::Void)),
            completion.into(),
        )?;
        let waiting_slot = self.async_frame_field(frame, ASYNC_WAITING_OFFSET, "waiting_slot")?;
        self.builder
            .build_store(waiting_slot, ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        for (index, (name, ty)) in plan.locals.iter().enumerate() {
            if self.is_fresh_binding(name) {
                let slot = self.async_frame_field(
                    frame,
                    self.async_local_offset(plan, index)?,
                    &format!("frame_{name}"),
                )?;
                self.builder.build_store(slot, ptr_ty.const_null())
                    .map_err(|error| error.to_string())?;
            } else if matches!(ty, HirType::Promise(_)) {
                let slot = self.async_frame_field(
                    frame,
                    self.async_local_offset(plan, index)?,
                    &format!("frame_{name}"),
                )?;
                self.builder.build_store(slot, ptr_ty.const_null())
                    .map_err(|error| error.to_string())?;
            }
        }
        self.bind_async_frame_locals(frame, plan)?;
        // Arena allocation is not zeroed outside tracing mode. Initialize
        // compiler-private provenance before any source statement executes.
        // Name order: the map's own order would change the IR from run to run.
        let mut catch_cells: Vec<_> = self.catch_native_text.iter().collect();
        catch_cells.sort_by(|a, b| a.0.cmp(b.0));
        for (_, (_, native_slot, original_slot, valid_slot, _)) in catch_cells {
            for slot in [native_slot, original_slot] {
                self.builder.build_store(*slot, ptr_ty.const_null())
                    .map_err(|error| error.to_string())?;
            }
            self.builder.build_store(*valid_slot, self.context.bool_type().const_zero())
                .map_err(|error| error.to_string())?;
        }
        for (index, (param_value, param)) in ramp.get_param_iter().zip(&func.params).enumerate() {
            if index < plan.captures.len() {
                let capture_slot = self.async_frame_field(
                    frame,
                    self.async_capture_offset(plan, index)?,
                    &format!("capture_{}", param.name),
                )?;
                self.builder
                    .build_store(capture_slot, param_value)
                    .map_err(|e| e.to_string())?;
                self.variables.insert(
                    param.name.clone(),
                    (param_value.into_pointer_value(), self.basic_type(&param.ty)?),
                );
                self.variable_hir_types
                    .insert(param.name.clone(), param.ty.clone());
                if boxed.contains(&param.name) {
                    self.bind_boxed_capture(&param.name, param_value.into_pointer_value(), &param.ty)?;
                } else if !escaping.contains(&param.name) {
                    self.arena_variables.insert(param.name.clone());
                }
                continue;
            }
            let (slot, _) = self.variables.get(&param.name).copied().ok_or_else(|| {
                format!("missing async frame parameter slot for `{}`", param.name)
            })?;
            self.store_arena_promise_slot(frame, slot, &param.ty, param_value)?;
        }
        self.emit_async_segment(&segments[0], frame, completion, resume, 1, true, plan, None)?;

        let resume_entry = self.context.append_basic_block(resume, "entry");
        self.builder.position_at_end(resume_entry);
        self.variables.clear();
        self.stack_promise_slots.clear();
        self.for_iteration_frame_slots.clear();
        self.catch_native_text.clear();
        self.variable_hir_types.clear();
        self.arena_variables.clear();
        self.clear_catch_context();
        self.loop_scopes.clear();
        self.loop_promotion_scopes.clear();
        self.seed_global_variables();
        let resume_frame = resume.get_nth_param(0).unwrap().into_pointer_value();
        let resume_result = resume.get_nth_param(1).unwrap().into_pointer_value();
        // The rejection handlers below store into the catch cells (`catch_native_text`), which
        // the per-state binding further down only fills in later.
        self.bind_async_frame_locals(resume_frame, plan)?;
        let waiting_slot =
            self.async_frame_field(resume_frame, ASYNC_WAITING_OFFSET, "waiting_slot")?;
        let waiting = self
            .builder
            .build_load(ptr_ty, waiting_slot, "waiting_promise")
            .map_err(|e| e.to_string())?
            .into_pointer_value();
        let completion_slot =
            self.async_frame_field(resume_frame, ASYNC_COMPLETION_OFFSET, "completion_slot")?;
        let resume_completion = self
            .builder
            .build_load(ptr_ty, completion_slot, "completion")
            .map_err(|e| e.to_string())?
            .into_pointer_value();
        let state_slot = self.async_frame_field(resume_frame, ASYNC_STATE_OFFSET, "state_slot")?;
        let state = self
            .builder
            .build_load(self.context.i64_type(), state_slot, "async_state")
            .map_err(|e| e.to_string())?
            .into_int_value();
        let resume_ok = self.context.append_basic_block(resume, "resume_fulfilled");
        let inspect_waiting = self.context.append_basic_block(resume, "inspect_waiting");
        let synchronous = self.builder.build_is_null(waiting, "synchronous_transition")
            .map_err(|e| e.to_string())?;
        self.builder.build_conditional_branch(synchronous, resume_ok, inspect_waiting)
            .map_err(|e| e.to_string())?;
        self.builder.position_at_end(inspect_waiting);
        let promise_state = self
            .builder
            .build_call(
                self.module.get_function("thaw_promise_state").unwrap(),
                &[waiting.into()],
                "waiting_state",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("thaw_promise_state returned no value")?
            .into_int_value();
        let is_rejected = self
            .builder
            .build_int_compare(
                IntPredicate::EQ,
                promise_state,
                self.context.i8_type().const_int(2, false),
                "waiting_rejected",
            )
            .map_err(|e| e.to_string())?;
        let rejected = self.context.append_basic_block(resume, "handle_rejection");
        self.builder
            .build_conditional_branch(is_rejected, rejected, resume_ok)
            .map_err(|e| e.to_string())?;

        self.builder.position_at_end(rejected);
        let propagate_rejection = self
            .context
            .append_basic_block(resume, "propagate_rejection");
        let rejection_handlers = segments
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(index, segment)| {
                segment.rejection_handler.as_ref().map(|handler| {
                    (
                        index,
                        handler.clone(),
                        self.context
                            .append_basic_block(resume, &format!("catch_rejection_{index}")),
                    )
                })
            })
            .collect::<Vec<_>>();
        let rejection_cases = rejection_handlers
            .iter()
            .map(|(index, _, block)| {
                (
                    self.context.i64_type().const_int(*index as u64, false),
                    *block,
                )
            })
            .collect::<Vec<_>>();
        self.builder
            .build_switch(state, propagate_rejection, &rejection_cases)
            .map_err(|e| e.to_string())?;

        for (_, handler, block) in rejection_handlers {
            self.builder.position_at_end(block);
            for name in [handler.try_guard.as_str(), handler.catch_guard.as_str()] {
                let index = plan
                    .locals
                    .iter()
                    .position(|(local, _)| local == name)
                    .ok_or_else(|| format!("missing async rejection guard `{name}`"))?;
                let slot = self.async_frame_field(
                    resume_frame,
                    self.async_local_offset(plan, index)?,
                    &format!("frame_{name}"),
                )?;
                let enabled = name == handler.catch_guard;
                self.builder
                    .build_store(
                        slot,
                        self.context.bool_type().const_int(enabled as u64, false),
                    )
                    .map_err(|e| e.to_string())?;
            }
            for name in &handler.disable_guards {
                let index = plan
                    .locals
                    .iter()
                    .position(|(local, _)| local == name)
                    .ok_or_else(|| format!("missing async disabled guard `{name}`"))?;
                let slot = self.async_frame_field(
                    resume_frame,
                    self.async_local_offset(plan, index)?,
                    &format!("frame_{name}"),
                )?;
                self.builder
                    .build_store(slot, self.context.bool_type().const_zero())
                    .map_err(|e| e.to_string())?;
            }
            let binding_slot = self.catch_native_text.get(&handler.catch_binding)
                .map(|(binding, _, _, _, _)| *binding)
                .ok_or_else(|| format!("missing catch provenance for `{}`", handler.catch_binding))?;
            let native_text = self.builder.build_call(
                self.module.get_function("thaw_promise_exception_native_text_copy").unwrap(),
                &[waiting.into()], "caught_promise_native_text",
            ).map_err(|e| e.to_string())?.try_as_basic_value().basic()
                .ok_or("native text copy returned no value")?.into_pointer_value();
            let has_native_text = self.builder.build_is_not_null(native_text, "caught_native_text_present")
                .map_err(|e| e.to_string())?;
            let caught_value = self.builder.build_select(
                has_native_text, native_text, resume_result, "caught_promise_value",
            ).map_err(|e| e.to_string())?;
            self.builder.build_store(binding_slot, caught_value)
                .map_err(|e| e.to_string())?;
            let original_slot = self.catch_native_text.get(&handler.catch_binding)
                .map(|(_, _, original, _, _)| *original)
                .ok_or_else(|| format!("missing catch original for `{}`", handler.catch_binding))?;
            self.builder.build_store(original_slot, caught_value)
                .map_err(|e| e.to_string())?;
            let valid_slot = self.catch_native_text.get(&handler.catch_binding)
                .map(|(_, _, _, valid, _)| *valid)
                .ok_or_else(|| format!("missing catch validity for `{}`", handler.catch_binding))?;
            self.builder.build_store(valid_slot, self.context.bool_type().const_int(1, false))
                .map_err(|e| e.to_string())?;
            let native_slot = self.catch_native_text.get(&handler.catch_binding)
                .map(|(_, native, _, _, _)| *native)
                .ok_or_else(|| format!("missing catch provenance for `{}`", handler.catch_binding))?;
            self.builder.build_store(native_slot, native_text).map_err(|e| e.to_string())?;
            for (suffix, getter) in [
                ("object", "thaw_promise_exception_object"),
                ("aggregate", "thaw_promise_exception_aggregate_errors"),
                ("tag", "thaw_promise_exception_tag"),
                ("f64", "thaw_promise_exception_f64"),
                ("i64", "thaw_promise_exception_i64"),
                ("bool", "thaw_promise_exception_bool"),
                ("native", "thaw_promise_exception_native"),
            ] {
                let name = format!("{}__thaw_exception_{suffix}", handler.catch_binding);
                let index = plan
                    .locals
                    .iter()
                    .position(|(local, _)| local == &name)
                    .ok_or_else(|| format!("missing async catch metadata `{name}`"))?;
                let slot = self.async_frame_field(
                    resume_frame,
                    self.async_local_offset(plan, index)?,
                    &format!("frame_{name}"),
                )?;
                let value = self
                    .builder
                    .build_call(
                        self.module.get_function(getter).unwrap(),
                        &[waiting.into()],
                        "caught_promise_exception_value",
                    )
                    .map_err(|e| e.to_string())?
                    .try_as_basic_value()
                    .basic()
                    .ok_or_else(|| format!("{getter} returned no value"))?;
                self.builder
                    .build_store(slot, value)
                    .map_err(|e| e.to_string())?;
            }
            self.store_async_caught_carrier(resume_frame, plan, &handler.catch_binding)?;
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_destroy").unwrap(),
                    &[waiting.into()],
                    "destroy_caught_waiting",
                )
                .map_err(|e| e.to_string())?;
            self.builder
                .build_store(waiting_slot, ptr_ty.const_null())
                .map_err(|e| e.to_string())?;
            self.builder
                .build_call(
                    resume,
                    &[resume_frame.into(), resume_frame.into()],
                    "resume_catch",
                )
                .map_err(|e| e.to_string())?;
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }

        self.builder.position_at_end(propagate_rejection);
        self.reject_promise_with_source_exception(
            resume_completion,
            resume_result,
            waiting,
            "reject_completion",
        )?;
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[waiting.into()],
                "destroy_rejected_waiting",
            )
            .map_err(|e| e.to_string())?;
        self.builder
            .build_store(waiting_slot, ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        self.builder.build_return(None).map_err(|e| e.to_string())?;

        self.builder.position_at_end(resume_ok);
        self.builder
            .build_call(
                self.module.get_function("thaw_promise_destroy").unwrap(),
                &[waiting.into()],
                "destroy_waiting",
            )
            .map_err(|e| e.to_string())?;
        self.builder
            .build_store(waiting_slot, ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        let invalid = self.context.append_basic_block(resume, "invalid_state");
        let case_blocks = (1..segments.len())
            .map(|index| {
                self.context
                    .append_basic_block(resume, &format!("state_{index}"))
            })
            .collect::<Vec<_>>();
        let cases = case_blocks
            .iter()
            .enumerate()
            .map(|(index, block)| {
                (
                    self.context.i64_type().const_int((index + 1) as u64, false),
                    *block,
                )
            })
            .collect::<Vec<_>>();
        self.builder
            .build_switch(state, invalid, &cases)
            .map_err(|e| e.to_string())?;
        self.builder.position_at_end(invalid);
        self.builder.build_return(None).map_err(|e| e.to_string())?;

        for (index, block) in case_blocks.into_iter().enumerate() {
            self.builder.position_at_end(block);
            self.variables.clear();
            self.stack_promise_slots.clear();
            self.for_iteration_frame_slots.clear();
            self.catch_native_text.clear();
            self.variable_hir_types.clear();
            self.arena_variables.clear();
            self.clear_catch_context();
            self.loop_scopes.clear();
            self.loop_promotion_scopes.clear();
            self.seed_global_variables();
            self.bind_async_frame_captures(resume_frame, plan, &escaping, &boxed)?;
            self.bind_async_frame_locals(resume_frame, plan)?;
            self.emit_async_segment(
                &segments[index + 1],
                resume_frame,
                resume_completion,
                resume,
                index + 2,
                false,
                plan,
                Some(resume_result),
            )?;
        }
        self.fresh_bindings = outer_fresh;
        Ok(())
    }

    // Segment emission needs the coroutine frame plus all exceptional and
    // normal successors as distinct LLVM values.
    #[allow(clippy::too_many_arguments)]
    fn emit_async_segment(
        &mut self,
        segment: &AsyncSegment,
        frame: PointerValue<'ctx>,
        completion: PointerValue<'ctx>,
        resume: FunctionValue<'ctx>,
        next_state: usize,
        ramp: bool,
        plan: &FrameAsyncPlan,
        resume_result: Option<PointerValue<'ctx>>,
    ) -> Result<(), String> {
        if let Some((name, ty)) = &segment.resume_target {
            let llvm_ty = self.basic_type(ty)?;
            // Promise<void> settles with a null payload. The resumed HIR
            // binding still needs its normal frame slot, but no payload may
            // be loaded from the null pointer.
            let value = if *ty == HirType::Void {
                llvm_ty.const_zero()
            } else {
                let result_ptr = resume_result.ok_or("async resume result is unavailable")?;
                self.builder
                    .build_load(llvm_ty, result_ptr, &format!("awaited_{name}"))
                    .map_err(|e| e.to_string())?
            };
            // Resuming is the declaration of a fresh binding, so it takes a new cell.
            if let Some(frame_slot) = self.for_iteration_frame_slots.get(name).copied() {
                let cell = self.build_arena_cell(&self.builder, llvm_ty, name)?;
                self.builder
                    .build_store(frame_slot, cell)
                    .map_err(|e| e.to_string())?;
                self.variables.insert(name.clone(), (cell, llvm_ty));
            }
            let (slot, _) = self
                .variables
                .get(name)
                .copied()
                .ok_or_else(|| format!("missing async frame slot for `{name}`"))?;
            self.builder
                .build_store(slot, value)
                .map_err(|e| e.to_string())?;
        }
        let saved_async_completion = self.active_async_completion.replace(completion);
        let saved_return_frame = self
            .async_return_frames
            .insert(completion, (frame, plan.ret.clone()));
        let block_result =
            self.compile_async_segment_block(&segment.stmts, frame, completion, plan);
        match saved_return_frame {
            Some(previous) => {
                self.async_return_frames.insert(completion, previous);
            }
            None => {
                self.async_return_frames.remove(&completion);
            }
        }
        self.active_async_completion = saved_async_completion;
        match block_result? {
            AsyncBlockExit::Returned => {
                self.resolve_async_completion(
                    completion,
                    self.async_completion_result(frame, plan)?,
                    &plan.ret,
                    ramp,
                )?;
                return Ok(());
            }
            AsyncBlockExit::Rejected => {
                if ramp {
                    self.builder
                        .build_return(Some(&completion))
                        .map_err(|e| e.to_string())?;
                } else {
                    self.builder.build_return(None).map_err(|e| e.to_string())?;
                }
                return Ok(());
            }
            AsyncBlockExit::Continue => {}
        }
        if let Some(awaited) = &segment.awaited {
            if let Some((guard_name, expected)) = &segment.await_guard {
                let function = self.current_function();
                let schedule = self
                    .context
                    .append_basic_block(function, "await_guard_true");
                let skip = self
                    .context
                    .append_basic_block(function, "await_guard_skip");
                let (guard_slot, guard_ty) = self
                    .variables
                    .get(guard_name)
                    .copied()
                    .ok_or_else(|| format!("missing async branch guard `{guard_name}`"))?;
                let mut condition = self
                    .builder
                    .build_load(guard_ty, guard_slot, guard_name)
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                if !expected {
                    condition = self
                        .builder
                        .build_not(condition, "inverse_branch_guard")
                        .map_err(|e| e.to_string())?;
                }
                self.builder
                    .build_conditional_branch(condition, schedule, skip)
                    .map_err(|e| e.to_string())?;

                self.builder.position_at_end(skip);
                let state_slot = self.async_frame_field(frame, ASYNC_STATE_OFFSET, "state_slot")?;
                self.builder
                    .build_store(
                        state_slot,
                        self.context.i64_type().const_int(next_state as u64, false),
                    )
                    .map_err(|e| e.to_string())?;
                self.builder
                    .build_call(resume, &[frame.into(), frame.into()], "skip_guarded_await")
                    .map_err(|e| e.to_string())?;
                if ramp {
                    self.builder
                        .build_return(Some(&completion))
                        .map_err(|e| e.to_string())?;
                } else {
                    self.builder.build_return(None).map_err(|e| e.to_string())?;
                }
                self.builder.position_at_end(schedule);
            }
            // Evaluating the operand of `await` can itself throw before it
            // produces a native Promise (notably when a thaw-js-backed call
            // returns a rejected JavaScript Promise). JavaScript turns that
            // into an awaited rejection, so route the existing exception
            // slot through the same resume/rejection machinery instead of
            // returning early from the async ramp or resume function.
            let function = self.current_function();
            let sync_rejection = self
                .context
                .append_basic_block(function, "await_operand_rejected");
            self.push_catch_target(sync_rejection);
            if self.uses_async_hooks && is_plain_await_wrapper(awaited) {
                self.builder
                    .build_call(
                        self.module.get_function("thaw_promise_await_outer").unwrap(),
                        &[completion.into()],
                        "await_outer",
                    )
                    .map_err(|e| e.to_string())?;
            }
            let waiting = match awaited {
                HirExpr::Call(callee, args) if matches!(callee.as_ref(), HirExpr::Var(name) if name == "fetch") => {
                    self.compile_single_arg_call("thaw_http_get_async", args, "async_fetch")
                }
                _ => self.compile_expr(awaited),
            };
            let waiting = waiting.and_then(|waiting| {
                self.retain_borrowed_promise_for_consumption(
                    awaited,
                    waiting.into_pointer_value(),
                )
            });
            self.pop_catch_target();
            let waiting = waiting?;
            let fulfilled_block = self.builder.get_insert_block().unwrap();
            let await_ready = self.context.append_basic_block(function, "await_operand_ready");
            self.builder
                .build_unconditional_branch(await_ready)
                .map_err(|e| e.to_string())?;

            self.builder.position_at_end(sync_rejection);
            let ptr_ty = self.context.ptr_type(AddressSpace::default());
            let error = self
                .builder
                .build_load(
                    ptr_ty,
                    self.pending_exception().as_pointer_value(),
                    "await_operand_error",
                )
                .map_err(|e| e.to_string())?
                .into_pointer_value();
            let rejected = self
                .builder
                .build_call(
                    self.module.get_function("thaw_promise_new").unwrap(),
                    &[],
                    "await_rejected_promise",
                )
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("thaw_promise_new returned no value")?
                .into_pointer_value();
            self.reject_promise_with_pending_exception(rejected, error, "reject_await_operand")?;
            self.builder
                .build_store(self.pending_exception().as_pointer_value(), ptr_ty.const_null())
                .map_err(|e| e.to_string())?;
            self.clear_pending_native_text()?;
            self.builder
                .build_store(self.pending_exception_object().as_pointer_value(), ptr_ty.const_null())
                .map_err(|e| e.to_string())?;
            self.builder
                .build_store(
                    self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
                    self.context.i64_type().const_zero(),
                )
                .map_err(|e| e.to_string())?;
            let rejected_block = self.builder.get_insert_block().unwrap();
            self.builder
                .build_unconditional_branch(await_ready)
                .map_err(|e| e.to_string())?;

            self.builder.position_at_end(await_ready);
            let waiting_phi = self
                .builder
                .build_phi(ptr_ty, "await_operand")
                .map_err(|e| e.to_string())?;
            waiting_phi.add_incoming(&[(&waiting, fulfilled_block), (&rejected, rejected_block)]);
            let waiting = waiting_phi.as_basic_value().into_pointer_value();
            let waiting_slot =
                self.async_frame_field(frame, ASYNC_WAITING_OFFSET, "waiting_slot")?;
            self.builder
                .build_store(waiting_slot, waiting)
                .map_err(|e| e.to_string())?;
            let state_slot = self.async_frame_field(frame, ASYNC_STATE_OFFSET, "state_slot")?;
            let scheduled_state = segment.await_next.unwrap_or(next_state);
            self.builder
                .build_store(
                    state_slot,
                    self.context
                        .i64_type()
                        .const_int(scheduled_state as u64, false),
                )
                .map_err(|e| e.to_string())?;
            self.builder
                .build_call(
                    self.module.get_function("thaw_promise_subscribe_await").unwrap(),
                    &[
                        waiting.into(),
                        resume.as_global_value().as_pointer_value().into(),
                        frame.into(),
                    ],
                    "subscribe_resume",
                )
                .map_err(|e| e.to_string())?;
            if ramp {
                self.builder
                    .build_return(Some(&completion))
                    .map_err(|e| e.to_string())?;
            } else {
                self.builder.build_return(None).map_err(|e| e.to_string())?;
            }
        } else {
            if let Some(state) = segment.await_next {
                if plan.segments.get(state).is_none_or(|next| next.resume_target.is_some()) {
                    return Err("synchronous frame transition needs a state without an await result".into());
                }
                // The resume entry treats a null waiting handle as a direct
                // state transition; no promise or scheduler tick is created.
                let state_slot = self.async_frame_field(frame, ASYNC_STATE_OFFSET, "state_slot")?;
                self.builder.build_store(
                    state_slot, self.context.i64_type().const_int(state as u64, false),
                ).map_err(|e| e.to_string())?;
                self.builder.build_call(
                    resume, &[frame.into(), frame.into()], "resume_without_await",
                ).map_err(|e| e.to_string())?;
                if ramp {
                    self.builder.build_return(Some(&completion)).map_err(|e| e.to_string())?;
                } else {
                    self.builder.build_return(None).map_err(|e| e.to_string())?;
                }
                return Ok(());
            }
            if plan.ret == HirType::Void {
                self.resolve_async_completion(completion, frame, &plan.ret, ramp)?;
            } else if plan.returns_on_all_paths {
                self.builder
                    .build_unreachable()
                    .map_err(|error| error.to_string())?;
            } else if plan.ret == HirType::Json {
                // Falling off the end of an `any` result is `return undefined` (e.g. a `return` only
                // inside a `for await` body).
                let undefined = self.builder.build_call(
                    self.module.get_function("thaw_json_undefined").unwrap(), &[], "fallthrough_undefined",
                ).map_err(|error| error.to_string())?
                    .try_as_basic_value().basic()
                    .ok_or("thaw_json_undefined returned no value")?;
                let result_slot = self.async_frame_field(frame, ASYNC_RESULT_OFFSET, "async_result")?;
                self.builder.build_store(result_slot, undefined).map_err(|error| error.to_string())?;
                self.resolve_async_completion(
                    completion, self.async_completion_result(frame, plan)?, &plan.ret, ramp,
                )?;
            } else {
                return Err("value-returning frame-split async function does not return a value on all paths".to_string());
            }
        }
        Ok(())
    }

    fn resolve_async_completion(
        &self,
        completion: PointerValue<'ctx>,
        result: PointerValue<'ctx>,
        ret: &HirType,
        ramp: bool,
    ) -> Result<(), String> {
        self.builder
            .build_call(
                self.promise_resolve_function(ret),
                &[completion.into(), result.into()],
                "resolve_completion",
            )
            .map_err(|e| e.to_string())?;
        if ramp {
            self.builder
                .build_return(Some(&completion))
                .map_err(|e| e.to_string())?;
        } else {
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn bind_async_frame_locals(
        &mut self,
        frame: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
    ) -> Result<(), String> {
        self.catch_native_text.clear();
        for (index, (name, ty)) in plan.locals.iter().enumerate() {
            let slot = self.async_frame_field(
                frame,
                self.async_local_offset(plan, index)?,
                &format!("frame_{name}"),
            )?;
            self.async_frame_cells.insert(slot);
            self.async_frame_slot_owners.insert(slot, frame);
            if self.is_fresh_binding(name) {
                let cell = self.builder.build_load(
                    self.context.ptr_type(AddressSpace::default()), slot,
                    &format!("current_{name}"),
                ).map_err(|error| error.to_string())?.into_pointer_value();
                self.for_iteration_frame_slots.insert(name.clone(), slot);
                self.arena_variables.insert(name.clone());
                self.variables.insert(name.clone(), (cell, self.basic_type(ty)?));
            } else {
                self.variables.insert(name.clone(), (slot, self.basic_type(ty)?));
            }
            self.variable_hir_types.insert(name.clone(), ty.clone());
        }
        for binding in &plan.generated_catch_bindings {
            let name = Self::async_catch_native_name(binding);
            // In carrier mode `binding` is the carrier local; the caught text has its own cell.
            let text_name = Self::async_catch_text_name(binding);
            let catch_slot = self.variables.get(&text_name).or_else(|| self.variables.get(binding))
                .map(|(slot, _)| *slot)
                .ok_or_else(|| format!("missing async catch binding `{binding}`"))?;
            let native_slot = self.variables.get(&name).map(|(slot, _)| *slot)
                .ok_or_else(|| format!("missing async native text cell `{name}`"))?;
            let original_name = Self::async_catch_original_name(binding);
            let original_slot = self.variables.get(&original_name).map(|(slot, _)| *slot)
                .ok_or_else(|| format!("missing async catch original cell `{original_name}`"))?;
            let valid_name = Self::async_catch_valid_name(binding);
            let valid_slot = self.variables.get(&valid_name).map(|(slot, _)| *slot)
                .ok_or_else(|| format!("missing async catch validity cell `{valid_name}`"))?;
            let exception_native_name = format!("{binding}__thaw_exception_native");
            let exception_native_slot = self.variables.get(&exception_native_name)
                .map(|(slot, _)| *slot)
                .ok_or_else(|| format!("missing async native exception descriptor cell `{exception_native_name}`"))?;
            self.catch_native_text.insert(binding.clone(),
                (catch_slot, native_slot, original_slot, valid_slot, exception_native_slot));
        }
        Ok(())
    }

    fn store_for_iteration_cell(
        &mut self,
        name: &str,
        ty: &HirType,
        expression: &HirExpr,
    ) -> Result<(), String> {
        let frame_slot = *self.for_iteration_frame_slots.get(name)
            .ok_or_else(|| format!("missing iteration frame slot for `{name}`"))?;
        let llvm_ty = self.basic_type(ty)?;
        let cell = self.build_arena_cell(&self.builder, llvm_ty, name)?;
        if matches!(ty, HirType::Promise(_)) {
            let ptr_ty = self.context.ptr_type(AddressSpace::default());
            self.builder.build_store(cell, ptr_ty.const_null()).map_err(|error| error.to_string())?;
        }
        let value = self.compile_and_store_arena_promise_expression(cell, cell, ty, expression)?;
        self.builder.build_store(frame_slot, cell).map_err(|error| error.to_string())?;
        self.variables.insert(name.to_string(), (cell, llvm_ty));
        self.variable_hir_types.insert(name.to_string(), ty.clone());
        self.arena_variables.insert(name.to_string());
        // A copy of another binding's handle needs its own reference.
        if *ty == HirType::JsValue && matches!(expression, HirExpr::Var(_)) {
            self.js_mark_handles_used();
            self.builder.build_call(
                self.module.get_function("thaw_tjs_retain_handle").unwrap(),
                &[value.into()], "retain_iteration_js_handle",
            ).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn reload_for_iteration_cell(&mut self, name: &str, ty: &HirType) -> Result<(), String> {
        let slot = *self.for_iteration_frame_slots.get(name)
            .ok_or_else(|| format!("missing iteration frame slot for `{name}`"))?;
        let cell = self.builder.build_load(
            self.context.ptr_type(AddressSpace::default()), slot,
            &format!("current_{name}"),
        ).map_err(|error| error.to_string())?.into_pointer_value();
        self.variables.insert(name.to_string(), (cell, self.basic_type(ty)?));
        Ok(())
    }

    fn is_fresh_binding(&self, name: &str) -> bool {
        name.starts_with("@@thaw_for_iteration_") || self.fresh_bindings.contains(name)
    }

    /// `slot` stores the pointer to `name`'s current cell and outlives this call.
    pub(super) fn bind_boxed_capture(
        &mut self,
        name: &str,
        slot: PointerValue<'ctx>,
        ty: &HirType,
    ) -> Result<(), String> {
        self.for_iteration_frame_slots.insert(name.to_string(), slot);
        self.arena_variables.insert(name.to_string());
        self.reload_for_iteration_cell(name, ty)
    }

    /// A declaration inside a branch or loop rebinds a fresh cell there only; code that follows
    /// reads the current cell pointer from its slot again.
    pub(super) fn reload_fresh_cells(&mut self) -> Result<(), String> {
        if self.for_iteration_frame_slots.is_empty() {
            return Ok(());
        }
        let mut names: Vec<_> = self.for_iteration_frame_slots.keys().cloned().collect();
        names.sort();
        for name in names {
            if let Some(ty) = self.variable_hir_types.get(&name).cloned() {
                self.reload_for_iteration_cell(&name, &ty)?;
            }
        }
        Ok(())
    }

    fn bind_async_frame_captures(
        &mut self,
        frame: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
        escaping: &std::collections::BTreeSet<String>,
        boxed: &std::collections::BTreeSet<String>,
    ) -> Result<(), String> {
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        for (index, (name, ty)) in plan.captures.iter().enumerate() {
            let slot = self.async_frame_field(
                frame,
                self.async_capture_offset(plan, index)?,
                &format!("capture_{name}"),
            )?;
            let cell = self
                .builder
                .build_load(ptr_ty, slot, &format!("capture_{name}_cell"))
                .map_err(|e| e.to_string())?
                .into_pointer_value();
            self.variables
                .insert(name.clone(), (cell, self.basic_type(ty)?));
            self.variable_hir_types.insert(name.clone(), ty.clone());
            // A capture already is a shared arena cell. Without an escaping closure that wants a
            // copy of it, an immediately called lambda must not "promote" it into a private cell
            // that the other states never see.
            if boxed.contains(name) {
                self.bind_boxed_capture(name, cell, ty)?;
            } else if !escaping.contains(name) {
                self.arena_variables.insert(name.clone());
            }
        }
        Ok(())
    }

    fn compile_async_segment_block(
        &mut self,
        stmts: &[HirStmt],
        frame: PointerValue<'ctx>,
        completion: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
    ) -> Result<AsyncBlockExit, String> {
        for stmt in stmts {
            let saved_catches = CatchContext {
                scopes: self.catch_stack.clone(),
            };
            let statement_result = (|| -> Result<AsyncBlockExit, String> {
            let synchronous_catch = match stmt {
                HirStmt::If(HirExpr::Var(guard), _, _) => plan
                    .guarded_rethrow_handlers
                    .get(guard)
                    .cloned()
                    .map(|handler| {
                        let function = self.current_function();
                        (
                            self.context.append_basic_block(function, "guarded_sync_catch"),
                            self.context.append_basic_block(function, "guarded_sync_next"),
                            handler,
                        )
                    }),
                _ => None,
            };
            if let Some((catch_block, _, _)) = &synchronous_catch {
                self.push_catch_target(*catch_block);
            }
            if let HirStmt::If(guard, then_body, else_body) = stmt {
                let guarded = match (then_body.as_slice(), else_body.as_slice()) {
                    ([only], []) => Some((only, true)),
                    ([], [only]) => Some((only, false)),
                    _ => None,
                };
                if let Some((HirStmt::Let(name, ty, expr), expected)) = guarded {
                    let function = self.current_function();
                    let initialize = self.context.append_basic_block(function, "guarded_let");
                    let continue_block = self.context.append_basic_block(function, "let_skipped");
                    let mut condition = self.compile_expr(guard)?.into_int_value();
                    if !expected {
                        condition = self
                            .builder
                            .build_not(condition, "inverse_let_guard")
                            .map_err(|e| e.to_string())?;
                    }
                    self.builder
                        .build_conditional_branch(condition, initialize, continue_block)
                        .map_err(|e| e.to_string())?;
                    self.builder.position_at_end(initialize);
                    if self.for_iteration_frame_slots.contains_key(name) {
                        self.store_for_iteration_cell(name, ty, expr)?;
                    } else {
                        let value = self.compile_expr(expr)?;
                        let (slot, slot_ty) = self.variables.get(name).copied()
                            .ok_or_else(|| format!("missing async frame slot for `{name}`"))?;
                        if slot_ty != self.basic_type(ty)? {
                            return Err(format!("async frame local `{name}` changed type"));
                        }
                        self.builder.build_store(slot, value).map_err(|e| e.to_string())?;
                    }
                    self.builder
                        .build_unconditional_branch(continue_block)
                        .map_err(|e| e.to_string())?;
                    self.builder.position_at_end(continue_block);
                    if self.for_iteration_frame_slots.contains_key(name) {
                        self.reload_for_iteration_cell(name, ty)?;
                    }
                    self.finish_async_guarded_stmt(&synchronous_catch, frame, plan)?;
                    return Ok(AsyncBlockExit::Continue);
                }
                if let Some((HirStmt::Return(value), expected)) = guarded {
                    let function = self.current_function();
                    let return_block = self.context.append_basic_block(function, "guarded_return");
                    let continue_block =
                        self.context.append_basic_block(function, "return_skipped");
                    let mut condition = self.compile_expr(guard)?.into_int_value();
                    if !expected {
                        condition = self
                            .builder
                            .build_not(condition, "inverse_return_guard")
                            .map_err(|e| e.to_string())?;
                    }
                    self.builder
                        .build_conditional_branch(condition, return_block, continue_block)
                        .map_err(|e| e.to_string())?;
                    self.builder.position_at_end(return_block);
                    match value {
                        Some(HirExpr::ThrowValue(error_expr, _)) => {
                            let error = self.compile_expr(error_expr)?.into_pointer_value();
                            self.reject_caught_or_opaque_value(
                                completion, error, error_expr, "reject_throw_value",
                            )?;
                            if function.get_type().get_return_type().is_some() {
                                self.builder
                                    .build_return(Some(&completion))
                                    .map_err(|error| error.to_string())?;
                            } else {
                                self.builder
                                    .build_return(None)
                                    .map_err(|error| error.to_string())?;
                            }
                            self.builder.position_at_end(continue_block);
                            self.finish_async_guarded_stmt(&synchronous_catch, frame, plan)?;
                            return Ok(AsyncBlockExit::Continue);
                        }
                        Some(expr) if plan.ret != HirType::Void => {
                            let result = self.compile_owned_async_return_value(expr)?;
                            let result_slot =
                                self.async_frame_field(frame, ASYNC_RESULT_OFFSET, "async_result")?;
                            self.builder
                                .build_store(result_slot, result)
                                .map_err(|e| e.to_string())?;
                        }
                        None if plan.ret == HirType::Void => {}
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
                    self.resolve_async_completion(
                        completion,
                        self.async_completion_result(frame, plan)?,
                        &plan.ret,
                        function.get_type().get_return_type().is_some(),
                    )?;
                    self.builder.position_at_end(continue_block);
                    self.finish_async_guarded_stmt(&synchronous_catch, frame, plan)?;
                    return Ok(AsyncBlockExit::Continue);
                }
                if let Some((HirStmt::Throw(error_expr), expected)) = guarded {
                    let enclosing_handler = match guard {
                        HirExpr::Var(name) => plan.guarded_rethrow_handlers.get(name).cloned(),
                        _ => None,
                    };
                    let function = self.current_function();
                    let reject = self.context.append_basic_block(function, "guarded_rethrow");
                    let continue_block =
                        self.context.append_basic_block(function, "rethrow_skipped");
                    let mut condition = self.compile_expr(guard)?.into_int_value();
                    if !expected {
                        condition = self
                            .builder
                            .build_not(condition, "inverse_throw_guard")
                            .map_err(|e| e.to_string())?;
                    }
                    self.builder
                        .build_conditional_branch(condition, reject, continue_block)
                        .map_err(|e| e.to_string())?;
                    self.builder.position_at_end(reject);
                    let error = self.compile_throw_text(error_expr)?;
                    if let Some(handler) = enclosing_handler {
                        self.capture_pending_async_catch(frame, plan, &handler, error)?;
                        self.clear_pending_native_text()?;
                        self.builder.build_store(self.pending_exception_object().as_pointer_value(),
                            self.context.ptr_type(AddressSpace::default()).const_null())
                            .map_err(|e| e.to_string())?;
                        self.builder.build_store(
                            self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
                            self.context.i64_type().const_zero())
                            .map_err(|e| e.to_string())?;
                        for (guard_name, value) in
                            [(&handler.try_guard, false), (&handler.catch_guard, true)]
                                .into_iter()
                                .chain(handler.disable_guards.iter().map(|name| (name, false)))
                        {
                            let guard_index = plan
                                .locals
                                .iter()
                                .position(|(name, _)| name == guard_name)
                                .ok_or_else(|| format!("missing async guard `{guard_name}`"))?;
                            let guard_slot = self.async_frame_field(
                                frame,
                                self.async_local_offset(plan, guard_index)?,
                                "outer_catch_guard",
                            )?;
                            self.builder
                                .build_store(
                                    guard_slot,
                                    self.context.bool_type().const_int(value as u64, false),
                                )
                                .map_err(|e| e.to_string())?;
                        }
                        self.builder
                            .build_unconditional_branch(continue_block)
                            .map_err(|e| e.to_string())?;
                    } else {
                        // compile_throw_text has already selected this throw's
                        // native/typed tuple. Reclassifying it as opaque here
                        // would erase a direct string or typed throw.
                        self.reject_promise_with_pending_exception(
                            completion, error, "rethrow_rejection",
                        )?;
                        if function.get_type().get_return_type().is_some() {
                            self.builder
                                .build_return(Some(&completion))
                                .map_err(|e| e.to_string())?;
                        } else {
                            self.builder.build_return(None).map_err(|e| e.to_string())?;
                        }
                    }
                    self.builder.position_at_end(continue_block);
                    self.finish_async_guarded_stmt(&synchronous_catch, frame, plan)?;
                    return Ok(AsyncBlockExit::Continue);
                }
            }
            if matches!(stmt, HirStmt::Return(None)) {
                if plan.ret != HirType::Void {
                    return Err(
                        "value-returning frame-split async function cannot use `return;`"
                            .to_string(),
                    );
                }
                return Ok(AsyncBlockExit::Returned);
            }
            if let HirStmt::Return(Some(HirExpr::ThrowValue(error, _))) = stmt {
                let error = self.compile_expr(error)?.into_pointer_value();
                self.reject_promise_with_pending_exception(
                    completion,
                    error,
                    "reject_throw_value",
                )?;
                return Ok(AsyncBlockExit::Rejected);
            }
            if let HirStmt::Return(Some(expr)) = stmt {
                if plan.ret == HirType::Void {
                    return Err("void frame-split async function cannot return a value".to_string());
                }
                let value = self.compile_owned_async_return_value(expr)?;
                let result_slot =
                    self.async_frame_field(frame, ASYNC_RESULT_OFFSET, "async_result")?;
                self.builder
                    .build_store(result_slot, value)
                    .map_err(|e| e.to_string())?;
                return Ok(AsyncBlockExit::Returned);
            }
            if let HirStmt::Throw(expr) = stmt {
                let error = self.compile_throw_text(expr)?;
                self.reject_promise_with_pending_exception(
                    completion,
                    error,
                    "reject_completion",
                )?;
                return Ok(AsyncBlockExit::Rejected);
            }
            // A compound statement (no await inside) has no enclosing catch target here: a throw out
            // of an `if`/loop body or a native `try`'s catch/finally must reject the completion, not
            // reach the caller or escape the resume.
            let try_escape = if synchronous_catch.is_none()
                && matches!(
                    stmt,
                    HirStmt::If(..) | HirStmt::While(..) | HirStmt::Finally(..) | HirStmt::Try(..)
                ) {
                let block = self.context.append_basic_block(self.current_function(), "async_try_escape");
                self.push_catch_target(block);
                Some(block)
            } else {
                None
            };
            if let HirStmt::Let(name, ty, expr) = stmt {
                if self.for_iteration_frame_slots.contains_key(name) {
                    self.store_for_iteration_cell(name, ty, expr)?;
                } else {
                    let index = plan.locals.iter().position(|(local, _)| local == name)
                        .ok_or_else(|| format!("missing async frame slot for `{name}`"))?;
                    let slot = self.async_frame_field(
                        frame,
                        self.async_local_offset(plan, index)?,
                        &format!("frame_{name}"),
                    )?;
                    self.async_frame_cells.insert(slot);
                    self.async_frame_slot_owners.insert(slot, frame);
                    self.compile_and_store_arena_promise_expression(frame, slot, ty, expr)?;
                    self.variables.insert(name.clone(), (slot, self.basic_type(ty)?));
                }
            } else if self.compile_stmt(stmt)? {
                self.finish_async_try_escape(try_escape, completion)?;
                self.finish_async_guarded_stmt(&synchronous_catch, frame, plan)?;
                return Ok(AsyncBlockExit::Returned);
            }
            self.finish_async_try_escape(try_escape, completion)?;
            self.finish_async_guarded_stmt(&synchronous_catch, frame, plan)?;
            if matches!(stmt, HirStmt::If(..) | HirStmt::While(..) | HirStmt::Try(..)) {
                self.reload_fresh_cells()?;
            }
            Ok(AsyncBlockExit::Continue)
            })();
            self.replace_catch_context(saved_catches);
            match statement_result? {
                AsyncBlockExit::Continue => {}
                AsyncBlockExit::Returned => return Ok(AsyncBlockExit::Returned),
                AsyncBlockExit::Rejected => return Ok(AsyncBlockExit::Rejected),
            }
        }
        Ok(AsyncBlockExit::Continue)
    }

    fn finish_async_try_escape(
        &mut self,
        escape: Option<inkwell::basic_block::BasicBlock<'ctx>>,
        completion: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let Some(escape) = escape else {
            return Ok(());
        };
        self.pop_catch_target();
        let after = self.context.append_basic_block(self.current_function(), "async_try_after");
        let reachable = self.builder.get_insert_block().unwrap().get_terminator().is_none();
        if reachable {
            self.builder.build_unconditional_branch(after).map_err(|e| e.to_string())?;
        }
        self.builder.position_at_end(escape);
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let error = self
            .builder
            .build_load(ptr_ty, self.pending_exception().as_pointer_value(), "async_try_escape_error")
            .map_err(|e| e.to_string())?
            .into_pointer_value();
        self.reject_promise_with_pending_exception(completion, error, "reject_try_escape")?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        self.clear_pending_native_text()?;
        self.builder
            .build_store(self.pending_exception_object().as_pointer_value(), ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        self.builder
            .build_store(
                self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
                self.context.i64_type().const_zero(),
            )
            .map_err(|e| e.to_string())?;
        if self.current_function().get_type().get_return_type().is_some() {
            self.builder.build_return(Some(&completion)).map_err(|e| e.to_string())?;
        } else {
            self.builder.build_return(None).map_err(|e| e.to_string())?;
        }
        // The caller keeps emitting into `after` (even when nothing branches to it), so it must stay open.
        self.builder.position_at_end(after);
        Ok(())
    }

    fn capture_pending_async_catch(
        &self,
        frame: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
        handler: &AsyncRejectionHandler,
        pending: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let binding_slot = self.catch_native_text.get(&handler.catch_binding)
            .map(|(binding, _, _, _, _)| *binding)
            .ok_or_else(|| format!("missing catch provenance for `{}`", handler.catch_binding))?;
        self.builder.build_store(binding_slot, pending).map_err(|e| e.to_string())?;
        let original_slot = self.catch_native_text.get(&handler.catch_binding)
            .map(|(_, _, original, _, _)| *original)
            .ok_or_else(|| format!("missing catch original for `{}`", handler.catch_binding))?;
        self.builder.build_store(original_slot, pending).map_err(|e| e.to_string())?;
        let valid_slot = self.catch_native_text.get(&handler.catch_binding)
            .map(|(_, _, _, valid, _)| *valid)
            .ok_or_else(|| format!("missing catch validity for `{}`", handler.catch_binding))?;
        self.builder.build_store(valid_slot, self.context.bool_type().const_int(1, false))
            .map_err(|e| e.to_string())?;
        let pending_metadata: [(&str, &str, BasicTypeEnum<'ctx>); 8] = [
            ("native_text", PENDING_EXCEPTION_NATIVE_TEXT_SYMBOL, ptr_ty.into()),
            ("object", PENDING_EXCEPTION_OBJECT_SYMBOL, ptr_ty.into()),
            ("aggregate", PENDING_EXCEPTION_AGGREGATE_SYMBOL, ptr_ty.into()),
            ("tag", PENDING_EXCEPTION_VALUE_TAG_SYMBOL, self.context.i64_type().into()),
            ("f64", PENDING_EXCEPTION_F64_SYMBOL, self.context.f64_type().into()),
            ("i64", PENDING_EXCEPTION_I64_SYMBOL, self.context.i64_type().into()),
            ("bool", PENDING_EXCEPTION_BOOL_SYMBOL, self.context.bool_type().into()),
            ("native", PENDING_EXCEPTION_NATIVE_SYMBOL, ptr_ty.into()),
        ];
        for (suffix, symbol, ty) in pending_metadata {
            let name = if suffix == "native_text" {
                Self::async_catch_native_name(&handler.catch_binding)
            } else {
                format!("{}__thaw_exception_{suffix}", handler.catch_binding)
            };
            let index = plan.locals.iter().position(|(local, _)| local == &name)
                .ok_or_else(|| format!("missing async catch metadata `{name}`"))?;
            let slot = self.async_frame_field(
                frame,
                self.async_local_offset(plan, index)?,
                "caught_sync_metadata",
            )?;
            let global = self.module.get_global(symbol)
                .ok_or_else(|| format!("missing pending exception metadata `{symbol}`"))?;
            let value = self.builder.build_load(ty, global.as_pointer_value(), "pending_sync_metadata")
                .map_err(|e| e.to_string())?;
            self.builder.build_store(slot, value).map_err(|e| e.to_string())?;
        }
        self.store_async_caught_carrier(frame, plan, &handler.catch_binding)?;
        Ok(())
    }

    /// Carrier mode only (HIR declared the catch binding as the caught-exception carrier):
    /// pack the text/owner/native/tag/number/bigint/bool cells captured above into the
    /// carrier, exactly like the lexical `compile_try` does. A split async catch already
    /// owns its JSON through the runtime pending-transfer API, so nothing is re-shared.
    fn store_async_caught_carrier(
        &self,
        frame: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
        binding: &str,
    ) -> Result<(), String> {
        let text_name = Self::async_catch_text_name(binding);
        if !plan.locals.iter().any(|(local, _)| *local == text_name) {
            return Ok(());
        }
        let slot = |this: &Self, local: &str| -> Result<PointerValue<'ctx>, String> {
            let index = plan.locals.iter().position(|(name, _)| name == local)
                .ok_or_else(|| format!("missing async catch cell `{local}`"))?;
            this.async_frame_field(frame, this.async_local_offset(plan, index)?, "caught_carrier_field")
        };
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let i64_ty = self.context.i64_type();
        let load = |this: &Self, local: &str, ty: BasicTypeEnum<'ctx>| -> Result<BasicValueEnum<'ctx>, String> {
            let cell = slot(this, local)?;
            this.builder.build_load(ty, cell, "caught_carrier_input").map_err(|e| e.to_string())
        };
        let text = load(self, &text_name, ptr_ty.into())?.into_pointer_value();
        let owner = load(self, &format!("{binding}__thaw_exception_object"), ptr_ty.into())?.into_pointer_value();
        let native = load(self, &format!("{binding}__thaw_exception_native"), ptr_ty.into())?.into_pointer_value();
        let tag = load(self, &format!("{binding}__thaw_exception_tag"), i64_ty.into())?.into_int_value();
        let number = load(self, &format!("{binding}__thaw_exception_f64"), self.context.f64_type().into())?.into_float_value();
        let bigint = load(self, &format!("{binding}__thaw_exception_i64"), i64_ty.into())?.into_int_value();
        let boolean = load(self, &format!("{binding}__thaw_exception_bool"), self.context.bool_type().into())?.into_int_value();
        let carrier = self.pack_caught_exception_carrier(text, owner, native, tag, number, bigint, boolean, owner)?;
        let target = slot(self, binding)?;
        self.builder.build_store(target, carrier).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn finish_async_guarded_stmt(
        &mut self,
        boundary: &Option<(
            inkwell::basic_block::BasicBlock<'ctx>,
            inkwell::basic_block::BasicBlock<'ctx>,
            AsyncRejectionHandler,
        )>,
        frame: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
    ) -> Result<(), String> {
        let Some((catch_block, next_block, handler)) = boundary else {
            return Ok(());
        };
        self.pop_catch_target();
        if self.builder.get_insert_block().unwrap().get_terminator().is_none() {
            self.builder.build_unconditional_branch(*next_block).map_err(|e| e.to_string())?;
        }
        self.builder.position_at_end(*catch_block);
        let ptr_ty = self.context.ptr_type(AddressSpace::default());
        let pending = self.builder.build_load(
            ptr_ty,
            self.pending_exception().as_pointer_value(),
            "caught_sync_exception",
        ).map_err(|e| e.to_string())?;
        for (name, enabled) in [(&handler.try_guard, false), (&handler.catch_guard, true)]
            .into_iter()
            .chain(handler.disable_guards.iter().map(|name| (name, false)))
        {
            let index = plan.locals.iter().position(|(local, _)| local == name)
                .ok_or_else(|| format!("missing async guard `{name}`"))?;
            let slot = self.async_frame_field(
                frame,
                self.async_local_offset(plan, index)?,
                "caught_sync_guard",
            )?;
            self.builder.build_store(slot, self.context.bool_type().const_int(enabled as u64, false))
                .map_err(|e| e.to_string())?;
        }
        self.capture_pending_async_catch(frame, plan, handler, pending.into_pointer_value())?;
        self.builder.build_store(self.pending_exception().as_pointer_value(), ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        self.clear_pending_native_text()?;
        self.builder.build_store(self.pending_exception_object().as_pointer_value(), ptr_ty.const_null())
            .map_err(|e| e.to_string())?;
        self.builder.build_store(
            self.pending_exception_value(PENDING_EXCEPTION_VALUE_TAG_SYMBOL).as_pointer_value(),
            self.context.i64_type().const_zero(),
        ).map_err(|e| e.to_string())?;
        self.builder.build_unconditional_branch(*next_block).map_err(|e| e.to_string())?;
        self.builder.position_at_end(*next_block);
        Ok(())
    }

    fn async_return_width(&self, plan: &FrameAsyncPlan) -> Result<u64, String> {
        if plan.ret == HirType::Void { Ok(0) }
        else { Ok(ASYNC_SLOT_BYTES.max(arena_storage_bytes(&plan.ret)?)) }
    }

    fn async_capture_offset(&self, plan: &FrameAsyncPlan, index: usize) -> Result<u64, String> {
        checked_storage_add(
            checked_storage_add(ASYNC_FRAME_BYTES, self.async_return_width(plan)?)?,
            checked_storage_mul(ASYNC_SLOT_BYTES, index as u64)?,
        )
    }

    fn async_locals_offset(&self, plan: &FrameAsyncPlan) -> Result<u64, String> {
        self.async_capture_offset(plan, plan.captures.len())
    }

    fn async_local_offset(&self, plan: &FrameAsyncPlan, index: usize) -> Result<u64, String> {
        plan.locals[..index].iter().try_fold(self.async_locals_offset(plan)?,
            |offset, (_, ty)| checked_storage_add(
                offset, ASYNC_SLOT_BYTES.max(arena_storage_bytes(ty)?)))
    }

    fn async_frame_size(&self, plan: &FrameAsyncPlan) -> Result<u64, String> {
        self.async_local_offset(plan, plan.locals.len())
    }

    fn async_completion_result(
        &self,
        frame: PointerValue<'ctx>,
        plan: &FrameAsyncPlan,
    ) -> Result<PointerValue<'ctx>, String> {
        if plan.ret == HirType::Void {
            Ok(frame)
        } else {
            self.async_frame_field(frame, ASYNC_RESULT_OFFSET, "async_result")
        }
    }

}

/// The lowered `await <literal>`: an argument-binding call of a Promise-returning lambda whose body is a
/// `PromiseNew` (`Promise.resolve(literal)`), the one awaited shape whose wrapper V8 triggers from the async function.
fn is_plain_await_wrapper(awaited: &HirExpr) -> bool {
    matches!(
        awaited,
        HirExpr::Call(callee, args)
            if matches!(args.as_slice(), [HirExpr::Lit(_)])
                && matches!(
                    callee.as_ref(),
                    HirExpr::Lambda(_, _, HirType::Promise(_), body)
                        if matches!(body.as_ref(), HirExpr::PromiseNew(..))
                )
    )
}
