impl<'ctx> HirCompiler<'ctx> {
    /// `thaw_worker_stop != 0`: this worker thread was asked to stop (`process.exit`, `terminate`, a memory limit).
    fn worker_stop_requested(&self) -> Result<IntValue<'ctx>, String> {
        let flag = self.module.get_global(WORKER_STOP_SYMBOL).ok_or("missing worker stop flag")?;
        let byte = self
            .builder
            .build_load(self.context.i8_type(), flag.as_pointer_value(), "worker_stop_byte")
            .map_err(|e| e.to_string())?
            .into_int_value();
        self.builder
            .build_int_compare(IntPredicate::NE, byte, self.context.i8_type().const_zero(), "worker_stop_requested")
            .map_err(|e| e.to_string())
    }

    /// A loop back-edge in a program that interrupts worker code: when the stop byte is raised, throw the stop sentinel
    /// (no `catch` handles it, see `emit_stop_check_before_catch`) so the worker's stack unwinds to its entry.
    fn emit_worker_stop_poll(&mut self) -> Result<(), String> {
        let function = self.current_function();
        let stop_bb = self.context.append_basic_block(function, "worker_stop");
        let go_bb = self.context.append_basic_block(function, "worker_go");
        let stopping = self.worker_stop_requested()?;
        self.builder.build_conditional_branch(stopping, stop_bb, go_bb).map_err(|e| e.to_string())?;
        self.builder.position_at_end(stop_bb);
        let sentinel = self
            .builder
            .build_global_string_ptr("worker stopped", "worker_stop_sentinel")
            .map_err(|e| e.to_string())?;
        self.builder
            .build_store(self.pending_exception().as_pointer_value(), sentinel.as_pointer_value())
            .map_err(|e| e.to_string())?;
        self.branch_on_pending_exception()?;
        // Unreachable continuation of the propagate branch: the stop path always leaves.
        self.builder.build_unconditional_branch(go_bb).map_err(|e| e.to_string())?;
        self.builder.position_at_end(go_bb);
        Ok(())
    }

    /// First thing in a `catch` entry: a stopped worker's exception is not catchable, it propagates outwards.
    fn emit_stop_check_before_catch(&mut self) -> Result<(), String> {
        let stopping = self.worker_stop_requested()?;
        self.branch_on_exception_condition(Some(stopping))
    }

    /// Emits a `thaw_arena_poll()` call at the top of a loop header. Whether it survives is decided
    /// once the call graph is known (`prune_arena_polls`).
    fn emit_arena_poll(&mut self) -> Result<usize, String> {
        let poll = self.module.get_function("thaw_arena_poll").unwrap_or_else(|| {
            self.module.add_function(
                "thaw_arena_poll",
                self.context.void_type().fn_type(&[], false),
                Some(Linkage::External),
            )
        });
        self.builder.build_call(poll, &[], "arena_poll").map_err(|e| e.to_string())?;
        let call = self.builder.get_insert_block().and_then(|block| block.get_last_instruction());
        let index = self.arena_polls.len();
        self.arena_polls.extend(call);
        Ok(index)
    }

    /// Drops the poll `emit_arena_poll` put in the header of a finished loop when nothing from
    /// the header on calls a function: such a loop allocates nothing, and the poll's call would
    /// only slow it down. When the only calls that can allocate are the cold arms of an array
    /// write, the poll moves to just after them.
    fn drop_idle_arena_poll(&mut self, index: usize, header: BasicBlock<'ctx>) {
        let Some(function) = header.get_parent() else { return };
        if index >= self.arena_polls.len() {
            return;
        }
        let callee_name = |instruction: inkwell::values::InstructionValue<'ctx>| {
            let last = instruction.get_num_operands() - 1;
            let Some(Operand::Value(BasicValueEnum::PointerValue(pointer))) = instruction.get_operand(last) else {
                return None;
            };
            let value = inkwell::values::AnyValueEnum::from(BasicValueEnum::PointerValue(pointer));
            FunctionValue::try_from(value).ok().map(|callee| callee.get_name().to_string_lossy().into_owned())
        };
        let mut cold = Vec::new();
        for block in function.get_basic_blocks().into_iter().skip_while(|block| *block != header) {
            // the `length` of a null string only throws
            if block.get_name().to_bytes().starts_with(b"string_length_type_error") {
                continue;
            }
            for instruction in
                std::iter::successors(block.get_first_instruction(), |i| i.get_next_instruction())
            {
                if instruction.get_opcode() != InstructionOpcode::Call {
                    continue;
                }
                match callee_name(instruction).as_deref() {
                    // these only read and allocate nothing in the arena: the out-of-range arm
                    // of an inline `number[]` read, `s.length` and `s.charCodeAt(i)`
                    Some("thaw_arena_poll" | "thaw_array_read_ptr_num" | "thaw_string_length"
                        | "thaw_string_char_code_at") => {}
                    Some("thaw_array_ensure_index" | "thaw_array_presence_mark") => cold.push(instruction),
                    Some(name) if name.starts_with("llvm.") => {}
                    _ => return,
                }
            }
        }
        self.arena_polls.remove(index).erase_from_basic_block();
        let Some(poll) = self.module.get_function("thaw_arena_poll") else { return };
        let resume = self.builder.get_insert_block();
        for call in cold {
            let Some(next) = call.get_next_instruction() else { continue };
            // an inner loop already moved its poll here
            if next.get_opcode() == InstructionOpcode::Call
                && callee_name(next).as_deref() == Some("thaw_arena_poll")
            {
                continue;
            }
            self.builder.position_before(&next);
            if self.builder.build_call(poll, &[], "arena_poll").is_ok() {
                self.arena_polls.extend(next.get_previous_instruction());
            }
        }
        if let Some(block) = resume {
            self.builder.position_at_end(block);
        }
    }

    /// True when every use of `function` is a direct call (callee operand) from a function in `safe`.
    fn only_called_from(
        function: FunctionValue<'ctx>,
        safe: &HashSet<FunctionValue<'ctx>>,
        root: bool,
    ) -> bool {
        let mut next = function.as_global_value().as_pointer_value().get_first_use();
        let mut any = false;
        while let Some(usage) = next {
            next = usage.get_next_use();
            let user = match usage.get_user() {
                inkwell::values::AnyValueEnum::InstructionValue(user) => user,
                // The `Error.stack` symbol table row `{ fn, name, file, line, column, via }` only reads the
                // address. ponytail: matched by its printed form; any other constant user escapes.
                inkwell::values::AnyValueEnum::StructValue(row)
                    if inkwell::values::AnyValue::print_to_string(&row)
                        .to_string()
                        .starts_with("{ ptr, ptr, ptr, i32, i32, ptr } { ptr @") =>
                {
                    continue
                }
                // A call that returns a value is typed by its result.
                inkwell::values::AnyValueEnum::FloatValue(value) => match value.as_instruction() {
                    Some(user) => user,
                    None => return false,
                },
                inkwell::values::AnyValueEnum::IntValue(value) => match value.as_instruction() {
                    Some(user) => user,
                    None => return false,
                },
                inkwell::values::AnyValueEnum::PointerValue(value) => match value.as_instruction() {
                    Some(user) => user,
                    None => return false,
                },
                _ => return false,
            };
            if user.get_opcode() != InstructionOpcode::Call {
                return false;
            }
            any = true;
            let last = user.get_num_operands() - 1;
            let is_callee = matches!(user.get_operand(last),
                Some(Operand::Value(value)) if value.as_value_ref() == function.as_value_ref());
            let as_argument = (0..last).any(|i| matches!(user.get_operand(i),
                Some(Operand::Value(value)) if value.as_value_ref() == function.as_value_ref()));
            let caller = user.get_parent().and_then(|block| block.get_parent());
            if !is_callee || as_argument || !caller.is_some_and(|caller| safe.contains(&caller)) {
                return false;
            }
        }
        any || root
    }

    /// Keeps a poll only in a function that no runtime frame can sit below: reachable from the C
    /// `main` through direct calls alone and never address-taken, so the stack between that
    /// `main` and the poll holds generated frames only (which the conservative stack scan covers).
    /// The functions the C `main` calls directly are the roots (its calls are not emitted yet).
    /// With `enabled` false every poll is removed. Returns whether any poll remains.
    fn prune_arena_polls(&mut self, enabled: bool) -> bool {
        let polls = std::mem::take(&mut self.arena_polls);
        let mut safe: HashSet<FunctionValue<'ctx>> = HashSet::new();
        let mut roots: HashSet<FunctionValue<'ctx>> = HashSet::new();
        if enabled {
            for symbol in [USER_MAIN_SYMBOL, NATIVE_MODULE_INIT_SYMBOL, MODULE_INIT_SYMBOL, TOP_LEVEL_INIT_SYMBOL] {
                roots.extend(self.module.get_function(symbol));
            }
            for function in self.module.get_functions() {
                // An external function can also be called by symbol name from outside the module
                // (the runtime's `thaw_*` entry points, the C `main`, `handler`; the generated
                // `__thaw_*` init functions are roots or direct-call only).
                let name = function.get_name().to_string_lossy();
                let local = roots.contains(&function)
                    || name.starts_with("__thaw_lazy_module_")
                    || !(name.starts_with("thaw_") || name.starts_with("llvm.")
                        || name == "main" || name == "handler");
                if function.count_basic_blocks() > 0 && local {
                    safe.insert(function);
                }
            }
            // Greatest fixed point: drop functions with a use outside the safe set.
            loop {
                let before = safe.len();
                let snapshot = safe.clone();
                safe.retain(|function| {
                    Self::only_called_from(*function, &snapshot, roots.contains(function))
                });
                if safe.len() == before {
                    break;
                }
            }
        }
        let mut kept = false;
        for call in polls {
            let parent = call.get_parent().and_then(|block| block.get_parent());
            if parent.is_some_and(|function| safe.contains(&function)) {
                kept = true;
            } else {
                call.erase_from_basic_block();
            }
        }
        kept
    }
}
