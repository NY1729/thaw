impl<'ctx> HirCompiler<'ctx> {
    /// Calls a declared extern function of shape `ptr (ptr)` with a single
    /// compiled argument -- the shared shape of `fetch`/`JSON.parse`/
    /// `JSON.stringify`.
    fn compile_single_arg_call(
        &mut self,
        fn_name: &str,
        args: &[HirExpr],
        source_name: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [arg] = args else {
            return Err(format!("`{source_name}` expects exactly one argument"));
        };
        let arg_val = self.compile_expr(arg)?;
        let function = self.module.get_function(fn_name).unwrap();
        let call = self
            .builder
            .build_call(function, &[arg_val.into()], "call")
            .map_err(|e| e.to_string())?;
        call.try_as_basic_value()
            .basic()
            .ok_or_else(|| format!("`{fn_name}` did not return a value"))
    }

    /// Like `compile_single_arg_call`, but for a function whose one
    /// argument is an array/tuple *handle* that the callee itself expects
    /// as a raw `[length][elem...]` buffer -- unwraps it first.
    #[allow(dead_code)]
    fn compile_single_array_arg_call(
        &mut self,
        fn_name: &str,
        args: &[HirExpr],
        source_name: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [arg] = args else {
            return Err(format!("`{source_name}` expects exactly one argument"));
        };
        let handle = self.compile_expr(arg)?.into_pointer_value();
        let buffer = self.compile_array_data(handle)?;
        let function = self.module.get_function(fn_name).unwrap();
        let call = self
            .builder
            .build_call(function, &[buffer.into()], "call")
            .map_err(|e| e.to_string())?;
        call.try_as_basic_value()
            .basic()
            .ok_or_else(|| format!("`{fn_name}` did not return a value"))
    }

    fn compile_i8_predicate_call(
        &mut self,
        fn_name: &str,
        args: &[HirExpr],
        source_name: &str,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let arguments = args
            .iter()
            .map(|argument| self.compile_expr(argument).map(Into::into))
            .collect::<Result<Vec<_>, _>>()?;
        let result = self
            .builder
            .build_call(
                self.module.get_function(fn_name).unwrap(),
                &arguments,
                source_name,
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or_else(|| format!("`{fn_name}` did not return a value"))?
            .into_int_value();
        self.builder
            .build_int_compare(
                IntPredicate::NE,
                result,
                self.context.i8_type().const_zero(),
                source_name,
            )
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    /// The byte length of a concatenation operand: a constant for a plain ASCII literal, else asked of the runtime.
    fn string_part_length(
        &mut self,
        expr: &HirExpr,
        pointer: PointerValue<'ctx>,
    ) -> Result<IntValue<'ctx>, String> {
        if let HirExpr::Lit(HirLit::Str(text)) = expr {
            if text.is_ascii() && !text.contains('\0') {
                return Ok(self.context.i64_type().const_int(text.len() as u64, false));
            }
        }
        Ok(self
            .builder
            .build_call(
                self.module.get_function("thaw_string_byte_length").unwrap(),
                &[pointer.into()],
                "part_len",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("strlen returned no value")?
            .into_int_value())
    }

    /// The operands of a nested `__thaw_string_concat` tree, in evaluation order.
    fn string_concat_leaves<'a>(expr: &'a HirExpr, out: &mut Vec<&'a HirExpr>) {
        match expr {
            HirExpr::Call(callee, args)
                if matches!(callee.as_ref(), HirExpr::Var(f) if f == "__thaw_string_concat")
                    && args.len() == 2 =>
            {
                for arg in args {
                    Self::string_concat_leaves(arg, out);
                }
            }
            leaf => out.push(leaf),
        }
    }

    /// `a + b + c ...`: one allocation and one length registration for the whole chain instead of one per `+`
    /// (operands still evaluate left to right; a string is immutable, so evaluating the later ones before the
    /// join changes nothing).
    fn compile_string_concat(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [left, right] = args else {
            return Err("string concatenation expects two operands".to_string());
        };
        let mut leaves = Vec::new();
        Self::string_concat_leaves(left, &mut leaves);
        Self::string_concat_leaves(right, &mut leaves);
        if leaves.len() == 2 {
            return self.compile_string_concat_pair(args);
        }
        let mut parts = Vec::with_capacity(leaves.len());
        for leaf in leaves {
            let pointer = self.compile_expr(leaf)?.into_pointer_value();
            parts.push((pointer, self.string_part_length(leaf, pointer)?));
        }
        let mut total = parts[0].1;
        for (_, length) in &parts[1..] {
            total = self
                .builder
                .build_int_add(total, *length, "concat_len")
                .map_err(|error| error.to_string())?;
        }
        let size = self
            .builder
            .build_int_add(total, self.context.i64_type().const_int(1, false), "concat_size")
            .map_err(|error| error.to_string())?;
        let allocation = self
            .builder
            .build_call(
                self.module.get_function("thaw_arena_alloc").unwrap(),
                &[size.into(), self.context.i64_type().const_int(1, false).into()],
                "string_concat",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("arena allocator returned no string")?
            .into_pointer_value();
        let memcpy = self.module.get_function("memcpy").unwrap();
        let mut offset = self.context.i64_type().const_zero();
        for (pointer, length) in &parts {
            let destination = unsafe {
                self.builder
                    .build_in_bounds_gep(self.context.i8_type(), allocation, &[offset], "part_destination")
                    .map_err(|error| error.to_string())?
            };
            self.builder
                .build_call(memcpy, &[destination.into(), (*pointer).into(), (*length).into()], "copy_part")
                .map_err(|error| error.to_string())?;
            offset = self
                .builder
                .build_int_add(offset, *length, "part_offset")
                .map_err(|error| error.to_string())?;
        }
        let terminator = unsafe {
            self.builder
                .build_in_bounds_gep(self.context.i8_type(), allocation, &[total], "concat_terminator")
                .map_err(|error| error.to_string())?
        };
        self.builder
            .build_store(terminator, self.context.i8_type().const_zero())
            .map_err(|error| error.to_string())?;
        self.builder
            .build_call(
                self.module.get_function("thaw_string_register").unwrap(),
                &[allocation.into(), total.into()],
                "register_concat_length",
            )
            .map_err(|error| error.to_string())?;
        Ok(allocation.into())
    }

    fn compile_string_concat_pair(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [left, right] = args else {
            return Err("string concatenation expects two operands".to_string());
        };
        let (left_expr, right_expr) = (left, right);
        let left = self.compile_expr(left_expr)?.into_pointer_value();
        let right = self.compile_expr(right_expr)?.into_pointer_value();
        let left_len = self.string_part_length(left_expr, left)?;
        let right_len = self.string_part_length(right_expr, right)?;
        let total = self
            .builder
            .build_int_add(left_len, right_len, "concat_len")
            .map_err(|error| error.to_string())?;
        let size = self
            .builder
            .build_int_add(
                total,
                self.context.i64_type().const_int(1, false),
                "concat_size",
            )
            .map_err(|error| error.to_string())?;
        let allocation = self
            .builder
            .build_call(
                self.module.get_function("thaw_arena_alloc").unwrap(),
                &[
                    size.into(),
                    self.context.i64_type().const_int(1, false).into(),
                ],
                "string_concat",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("arena allocator returned no string")?
            .into_pointer_value();
        let memcpy = self.module.get_function("memcpy").unwrap();
        self.builder
            .build_call(
                memcpy,
                &[allocation.into(), left.into(), left_len.into()],
                "copy_left",
            )
            .map_err(|error| error.to_string())?;
        let right_destination = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    allocation,
                    &[left_len],
                    "right_destination",
                )
                .map_err(|error| error.to_string())?
        };
        self.builder
            .build_call(
                memcpy,
                &[right_destination.into(), right.into(), right_len.into()],
                "copy_right",
            )
            .map_err(|error| error.to_string())?;
        let terminator = unsafe {
            self.builder
                .build_in_bounds_gep(
                    self.context.i8_type(),
                    allocation,
                    &[total],
                    "concat_terminator",
                )
                .map_err(|error| error.to_string())?
        };
        self.builder
            .build_store(terminator, self.context.i8_type().const_zero())
            .map_err(|error| error.to_string())?;
        self.builder.build_call(self.module.get_function("thaw_string_register").unwrap(),
            &[allocation.into(), total.into()], "register_concat_length").map_err(|error| error.to_string())?;
        Ok(allocation.into())
    }

    fn compile_bool_to_string(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("boolean string conversion expects one operand".to_string());
        };
        let value = self.compile_expr(value)?.into_int_value();
        let true_value = self.intern_string("true", "bool_true")
            .map_err(|error| error.to_string())?
            .as_pointer_value();
        let false_value = self.intern_string("false", "bool_false")
            .map_err(|error| error.to_string())?
            .as_pointer_value();
        self.builder
            .build_select(value, true_value, false_value, "bool_string")
            .map_err(|error| error.to_string())
    }

    fn compile_bool_to_number(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("boolean number conversion expects one operand".to_string());
        };
        let value = self.compile_expr(value)?.into_int_value();
        self.builder
            .build_select(
                value,
                self.context.f64_type().const_float(1.0),
                self.context.f64_type().const_zero(),
                "bool_number",
            )
            .map_err(|error| error.to_string())
    }

    fn compile_string_comparison(
        &mut self,
        args: &[HirExpr],
        predicate: IntPredicate,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [left, right] = args else {
            return Err("string comparison expects two operands".to_string());
        };
        let left = self.compile_expr(left)?.into_pointer_value();
        let right = self.compile_expr(right)?.into_pointer_value();
        let compared = self
            .builder
            .build_call(
                self.module.get_function("thaw_string_compare").unwrap(),
                &[left.into(), right.into()],
                "string_compare",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("strcmp returned no value")?
            .into_int_value();
        self.builder
            .build_int_compare(
                predicate,
                compared,
                self.context.i32_type().const_zero(),
                "string_relation",
            )
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    fn compile_object_to_string(
        &mut self,
        args: &[HirExpr],
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("object string conversion expects one operand".to_string());
        };
        let _ = self.compile_expr(value)?;
        self.intern_string("[object Object]", "object_string")
            .map(|value| value.as_pointer_value().into())
            .map_err(|error| error.to_string())
    }

    fn compile_number_predicate(
        &mut self,
        args: &[HirExpr],
        finite: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("number predicate expects one operand".to_string());
        };
        let value = self.compile_expr(value)?.into_float_value();
        if !finite {
            return self
                .builder
                .build_float_compare(FloatPredicate::UNO, value, value, "number_is_nan")
                .map(Into::into)
                .map_err(|error| error.to_string());
        }
        let at_most_max = self
            .builder
            .build_float_compare(
                FloatPredicate::OLE,
                value,
                self.context.f64_type().const_float(f64::MAX),
                "number_below_infinity",
            )
            .map_err(|error| error.to_string())?;
        let at_least_min = self
            .builder
            .build_float_compare(
                FloatPredicate::OGE,
                value,
                self.context.f64_type().const_float(-f64::MAX),
                "number_above_negative_infinity",
            )
            .map_err(|error| error.to_string())?;
        self.builder
            .build_and(at_most_max, at_least_min, "number_is_finite")
            .map(Into::into)
            .map_err(|error| error.to_string())
    }

    fn compile_integer_predicate(
        &mut self,
        args: &[HirExpr],
        safe: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("integer predicate expects one operand".to_string());
        };
        let value = self.compile_expr(value)?.into_float_value();
        let truncated = self
            .builder
            .build_call(
                self.module.get_function("llvm.trunc.f64").unwrap(),
                &[value.into()],
                "integer_truncated",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("llvm.trunc returned no value")?
            .into_float_value();
        let integral = self
            .builder
            .build_float_compare(FloatPredicate::OEQ, value, truncated, "number_is_integral")
            .map_err(|error| error.to_string())?;
        let finite_upper = self
            .builder
            .build_float_compare(
                FloatPredicate::OLE,
                value,
                self.context.f64_type().const_float(f64::MAX),
                "integer_finite_upper",
            )
            .map_err(|error| error.to_string())?;
        let finite_lower = self
            .builder
            .build_float_compare(
                FloatPredicate::OGE,
                value,
                self.context.f64_type().const_float(-f64::MAX),
                "integer_finite_lower",
            )
            .map_err(|error| error.to_string())?;
        let finite = self
            .builder
            .build_and(finite_upper, finite_lower, "integer_finite")
            .map_err(|error| error.to_string())?;
        let mut result = self
            .builder
            .build_and(integral, finite, "number_is_integer")
            .map_err(|error| error.to_string())?;
        if safe {
            let safe_upper = self
                .builder
                .build_float_compare(
                    FloatPredicate::OLE,
                    value,
                    self.context.f64_type().const_float(9_007_199_254_740_991.0),
                    "safe_integer_upper",
                )
                .map_err(|error| error.to_string())?;
            let safe_lower = self
                .builder
                .build_float_compare(
                    FloatPredicate::OGE,
                    value,
                    self.context
                        .f64_type()
                        .const_float(-9_007_199_254_740_991.0),
                    "safe_integer_lower",
                )
                .map_err(|error| error.to_string())?;
            result = self
                .builder
                .build_and(result, safe_upper, "safe_integer_below_max")
                .and_then(|result| {
                    self.builder
                        .build_and(result, safe_lower, "number_is_safe_integer")
                })
                .map_err(|error| error.to_string())?;
        }
        Ok(result.into())
    }

    fn compile_math_extreme(
        &mut self,
        args: &[HirExpr],
        minimum: bool,
    ) -> Result<BasicValueEnum<'ctx>, String> {
        let mut result = self.context.f64_type().const_float(if minimum {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        });
        let intrinsic = self
            .module
            .get_function(if minimum {
                "llvm.minimum.f64"
            } else {
                "llvm.maximum.f64"
            })
            .unwrap();
        for argument in args {
            let BasicValueEnum::FloatValue(argument) = self.compile_expr(argument)? else {
                return Err("Math.max/Math.min arguments must be numbers (a BigInt cannot be converted to a number)".into());
            };
            result = self
                .builder
                .build_call(intrinsic, &[result.into(), argument.into()], "math_extreme")
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("Math extrema intrinsic returned no value")?
                .into_float_value();
        }
        Ok(result.into())
    }

    fn compile_math_hypot(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let mut result = self.context.f64_type().const_zero();
        let hypot = self.module.get_function("hypot").unwrap();
        for argument in args {
            let BasicValueEnum::FloatValue(argument) = self.compile_expr(argument)? else {
                return Err("Math.hypot arguments must be numbers (a BigInt cannot be converted to a number)".into());
            };
            result = self
                .builder
                .build_call(hypot, &[result.into(), argument.into()], "math_hypot")
                .map_err(|error| error.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("hypot returned no value")?
                .into_float_value();
        }
        Ok(result.into())
    }

    fn compile_math_sign(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("Math.sign expects one operand".to_string());
        };
        let value = self.compile_expr(value)?.into_float_value();
        let zero = self.context.f64_type().const_zero();
        let is_zero = self
            .builder
            .build_float_compare(FloatPredicate::OEQ, value, zero, "sign_zero")
            .map_err(|error| error.to_string())?;
        let is_nan = self
            .builder
            .build_float_compare(FloatPredicate::UNO, value, value, "sign_nan")
            .map_err(|error| error.to_string())?;
        let preserve = self
            .builder
            .build_or(is_zero, is_nan, "sign_preserve")
            .map_err(|error| error.to_string())?;
        let positive = self
            .builder
            .build_float_compare(FloatPredicate::OGT, value, zero, "sign_positive")
            .map_err(|error| error.to_string())?;
        let signed = self
            .builder
            .build_select(
                positive,
                self.context.f64_type().const_float(1.0),
                self.context.f64_type().const_float(-1.0),
                "sign_nonzero",
            )
            .map_err(|error| error.to_string())?
            .into_float_value();
        self.builder
            .build_select(preserve, value, signed, "math_sign")
            .map_err(|error| error.to_string())
    }

    fn compile_math_round(&mut self, args: &[HirExpr]) -> Result<BasicValueEnum<'ctx>, String> {
        let [value] = args else {
            return Err("Math.round expects one operand".to_string());
        };
        let value = self.compile_expr(value)?.into_float_value();
        let f64_type = self.context.f64_type();
        let zero = f64_type.const_zero();
        let floor = self
            .builder
            .build_call(
                self.module.get_function("llvm.floor.f64").unwrap(),
                &[value.into()],
                "round_floor",
            )
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("floor returned no value")?
            .into_float_value();
        let fraction = self
            .builder
            .build_float_sub(value, floor, "round_fraction")
            .map_err(|error| error.to_string())?;
        let round_up = self
            .builder
            .build_float_compare(
                FloatPredicate::OGE,
                fraction,
                f64_type.const_float(0.5),
                "round_up",
            )
            .map_err(|error| error.to_string())?;
        let ceiling = self
            .builder
            .build_float_add(floor, f64_type.const_float(1.0), "round_ceiling")
            .map_err(|error| error.to_string())?;
        let rounded = self
            .builder
            .build_select(round_up, ceiling, floor, "round_nearest")
            .map_err(|error| error.to_string())?
            .into_float_value();
        let negative = self
            .builder
            .build_float_compare(FloatPredicate::OLT, value, zero, "round_negative")
            .map_err(|error| error.to_string())?;
        let at_least_half = self
            .builder
            .build_float_compare(
                FloatPredicate::OGE,
                value,
                f64_type.const_float(-0.5),
                "round_at_least_negative_half",
            )
            .map_err(|error| error.to_string())?;
        let negative_zero_range = self
            .builder
            .build_and(negative, at_least_half, "round_negative_zero_range")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_select(
                negative_zero_range,
                f64_type.const_float(-0.0),
                rounded,
                "math_round",
            )
            .map_err(|error| error.to_string())
    }

}

/// In-place `s += x` for loop-local string variables (see
/// `thaw_string_append_owned` for the ownership protocol).
impl<'ctx> HirCompiler<'ctx> {
    /// Splits `name + a + b ...` (a left-nested concat chain) into `[a, b, ...]`.
    fn string_append_operands<'a>(name: &str, value: &'a HirExpr) -> Option<Vec<&'a HirExpr>> {
        let HirExpr::Call(callee, args) = value else {
            return None;
        };
        if !matches!(callee.as_ref(), HirExpr::Var(f) if f == "__thaw_string_concat") {
            return None;
        }
        let [left, right] = args.as_slice() else {
            return None;
        };
        // The leftmost operand may carry the `+` operand string coercion
        // (`__thaw_error_to_string`), the identity for an untagged string.
        let mut operands = match left {
            HirExpr::Var(v) if v == name => Vec::new(),
            HirExpr::Call(wrapper, wrapped)
                if matches!(wrapper.as_ref(), HirExpr::Var(f) if f == "__thaw_error_to_string")
                    && matches!(wrapped.as_slice(), [HirExpr::Var(v)] if v == name) =>
            {
                Vec::new()
            }
            _ => Self::string_append_operands(name, left)?,
        };
        operands.push(right);
        Some(operands)
    }

    /// Names with an `s = s + ...` statement anywhere in `cond`/`body`.
    fn string_append_names(cond: &HirExpr, body: &[HirStmt]) -> Vec<String> {
        const MARK: &str = "Call(Var(\"__thaw_string_concat\"), [";
        let text = format!("{cond:?}{body:?}");
        if !text.contains(MARK) || text.contains("Await") || text.contains("Yield") {
            return Vec::new();
        }
        let mut names = Vec::new();
        for (index, _) in text.match_indices("Assign(\"") {
            let rest = &text[index + 8..];
            let Some(end) = rest.find('"') else { continue };
            let name = &rest[..end];
            if rest[end..].starts_with(&format!("\", {MARK}")) && !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        }
        names
    }

    /// Gives each plain, never-captured string variable appended to inside
    /// this loop an ownership state, reset here (the loop preheader).
    fn register_string_appends(
        &mut self,
        cond: &HirExpr,
        body: &[HirStmt],
    ) -> Result<Vec<PointerValue<'ctx>>, String> {
        let mut registered = Vec::new();
        if self.captured_names.is_none() {
            return Ok(registered);
        }
        for name in Self::string_append_names(cond, body) {
            let Some((cell, _)) = self.variables.get(&name).copied() else {
                continue;
            };
            // A global's cell is an LLVM global, not an alloca, so only locals
            // must be allocas. A global read by a function body keeps the plain path.
            let is_global = self.global_variables.get(&name).is_some_and(|(pointer, _, _)| *pointer == cell);
            if is_global
                && (self.real_closure_names.contains(&name)
                    || self.function_body_text.contains(&format!("\"{name}\"")))
            {
                continue;
            }
            if (!is_global && self.captured_names.as_ref().is_some_and(|captured| captured.contains(&name)))
                || self.string_append_states.contains_key(&cell)
                || self.arena_variables.contains(&name)
                || self.async_frame_cells.contains(&cell)
                || !matches!(self.variable_hir_types.get(&name), Some(HirType::Str))
                || (!is_global
                    && cell.as_instruction().map(|i| i.get_opcode())
                        != Some(inkwell::values::InstructionOpcode::Alloca))
            {
                continue;
            }
            let state = self.allocate_variable_cell(
                self.context.i64_type().array_type(3).into(),
                "string_append_state",
            )?;
            self.builder
                .build_store(state, self.context.i64_type().const_zero())
                .map_err(|e| e.to_string())?;
            self.string_append_states.insert(cell, state);
            registered.push(cell);
        }
        Ok(registered)
    }

    fn compile_owned_string_append(
        &mut self,
        name: &str,
        value: &HirExpr,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        let Some((cell, ty)) = self.variables.get(name).copied() else {
            return Ok(None);
        };
        let Some(state) = self.string_append_states.get(&cell).copied() else {
            return Ok(None);
        };
        let Some(operands) = Self::string_append_operands(name, value) else {
            return Ok(None);
        };
        // JS reads the old value first, then evaluates the operands.
        let mut accumulated = self
            .builder
            .build_load(ty, cell, "append_left")
            .map_err(|e| e.to_string())?;
        // An error-tagged string renders to a fresh one; never owned.
        accumulated = self
            .builder
            .build_call(
                self.module.get_function("thaw_error_to_string").unwrap(),
                &[accumulated.into()],
                "append_left_text",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("error text returned no value")?;
        let mut rights = Vec::with_capacity(operands.len());
        for operand in operands {
            rights.push(self.compile_expr(operand)?);
        }
        let append = self.module.get_function("thaw_string_append_owned").unwrap();
        for right in rights {
            accumulated = self
                .builder
                .build_call(
                    append,
                    &[accumulated.into(), right.into(), state.into()],
                    "string_append",
                )
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .ok_or("string append returned no value")?;
        }
        self.builder
            .build_store(cell, accumulated)
            .map_err(|e| e.to_string())?;
        Ok(Some(accumulated))
    }
}
