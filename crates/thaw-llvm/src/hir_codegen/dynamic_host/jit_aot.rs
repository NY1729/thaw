/// Whether scalar thaw-jit programs are lowered here instead of calling `thaw_jit_call_f64`. thaw-jit only has an
/// x86-64 unix backend, so every other target needs this; `THAW_JIT_AOT=1` forces it on x86-64 for comparison tests.
fn jit_aot_default() -> bool {
    !cfg!(all(target_arch = "x86_64", target_family = "unix"))
}

impl<'ctx> HirCompiler<'ctx> {
    /// Lowers the straight-line f64 program `symbol` (see `thaw_jit::scalar_program`) over `arguments`. Returns
    /// `None`, emitting nothing, when AOT lowering is off, the program leaves the scalar subset, or an argument
    /// is not a plain f64 slot; the caller then uses the thaw-jit call.
    fn compile_jit_scalar_aot(
        &mut self,
        symbol: &str,
        arguments: &[BasicValueEnum<'ctx>],
    ) -> Result<Option<inkwell::values::FloatValue<'ctx>>, String> {
        if !self.jit_aot.unwrap_or_else(jit_aot_default) {
            return Ok(None);
        }
        let Some(ops) = thaw_jit::scalar_program(symbol) else {
            return Ok(None);
        };
        if ops.iter().any(|op| match op {
            thaw_jit::ScalarOp::Arg(index) => {
                !matches!(arguments.get(usize::from(*index)), Some(BasicValueEnum::FloatValue(_)))
            }
            _ => false,
        }) {
            return Ok(None);
        }
        let f64_type = self.context.f64_type();
        let mut stack: Vec<inkwell::values::FloatValue<'ctx>> = Vec::new();
        // Open `if`s: the stack under the branch, the blocks, and the first branch's results once it ended.
        struct Branch<'ctx> {
            base: Vec<inkwell::values::FloatValue<'ctx>>,
            else_block: BasicBlock<'ctx>,
            merge_block: BasicBlock<'ctx>,
            first: Option<(BasicBlock<'ctx>, Vec<inkwell::values::FloatValue<'ctx>>)>,
        }
        let mut branches: Vec<Branch<'ctx>> = Vec::new();
        let missing = || "malformed scalar program".to_string();
        for op in ops {
            use thaw_jit::ScalarOp as Op;
            match op {
                Op::Arg(index) => match arguments[usize::from(index)] {
                    BasicValueEnum::FloatValue(value) => stack.push(value),
                    _ => unreachable!("checked above"),
                },
                Op::Const(value) => stack.push(f64_type.const_float(value)),
                Op::Add | Op::Sub | Op::Mul | Op::Div | Op::ReverseSub | Op::ReverseDiv => {
                    let right = stack.pop().ok_or_else(missing)?;
                    let left = stack.pop().ok_or_else(missing)?;
                    let result = match op {
                        Op::Add => self.builder.build_float_add(left, right, "jit_add"),
                        Op::Sub => self.builder.build_float_sub(left, right, "jit_sub"),
                        Op::Mul => self.builder.build_float_mul(left, right, "jit_mul"),
                        Op::Div => self.builder.build_float_div(left, right, "jit_div"),
                        Op::ReverseSub => self.builder.build_float_sub(right, left, "jit_rsub"),
                        _ => self.builder.build_float_div(right, left, "jit_rdiv"),
                    }
                    .map_err(|error| error.to_string())?;
                    stack.push(result);
                }
                Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual | Op::Equal | Op::NotEqual => {
                    let right = stack.pop().ok_or_else(missing)?;
                    let left = stack.pop().ok_or_else(missing)?;
                    // Ordered except `!=`, as with ucomisd plus the parity check the JIT emits.
                    let predicate = match op {
                        Op::Less => FloatPredicate::OLT,
                        Op::LessEqual => FloatPredicate::OLE,
                        Op::Greater => FloatPredicate::OGT,
                        Op::GreaterEqual => FloatPredicate::OGE,
                        Op::Equal => FloatPredicate::OEQ,
                        _ => FloatPredicate::UNE,
                    };
                    let flag = self
                        .builder
                        .build_float_compare(predicate, left, right, "jit_compare")
                        .map_err(|error| error.to_string())?;
                    let value = self
                        .builder
                        .build_unsigned_int_to_float(flag, f64_type, "jit_compare_value")
                        .map_err(|error| error.to_string())?;
                    stack.push(value);
                }
                Op::Abs | Op::Sqrt => {
                    let value = stack.pop().ok_or_else(missing)?;
                    let name = if op == Op::Abs { "llvm.fabs.f64" } else { "llvm.sqrt.f64" };
                    let function = self.module.get_function(name).ok_or("missing math intrinsic")?;
                    let result = self
                        .builder
                        .build_call(function, &[value.into()], "jit_unary")
                        .map_err(|error| error.to_string())?
                        .try_as_basic_value()
                        .basic()
                        .ok_or("intrinsic returned no value")?
                        .into_float_value();
                    stack.push(result);
                }
                Op::Negate => {
                    let value = stack.pop().ok_or_else(missing)?;
                    stack.push(self.builder.build_float_neg(value, "jit_neg").map_err(|error| error.to_string())?);
                }
                Op::Select => {
                    let alternate = stack.pop().ok_or_else(missing)?;
                    let consequent = stack.pop().ok_or_else(missing)?;
                    let condition = stack.pop().ok_or_else(missing)?;
                    // JavaScript ToBoolean: NaN and both signed zeroes are false (ordered not-equal to zero).
                    let truthy = self
                        .builder
                        .build_float_compare(FloatPredicate::ONE, condition, f64_type.const_zero(), "jit_truthy")
                        .map_err(|error| error.to_string())?;
                    let chosen = self
                        .builder
                        .build_select(truthy, consequent, alternate, "jit_select")
                        .map_err(|error| error.to_string())?
                        .into_float_value();
                    stack.push(chosen);
                }
                Op::Duplicate => {
                    let top = *stack.last().ok_or_else(missing)?;
                    stack.push(top);
                }
                Op::Drop => {
                    stack.pop().ok_or_else(missing)?;
                }
                Op::DropUnder => {
                    let top = stack.pop().ok_or_else(missing)?;
                    stack.pop().ok_or_else(missing)?;
                    stack.push(top);
                }
                Op::If => {
                    let condition = stack.pop().ok_or_else(missing)?;
                    let truthy = self
                        .builder
                        .build_float_compare(FloatPredicate::ONE, condition, f64_type.const_zero(), "jit_if_truthy")
                        .map_err(|error| error.to_string())?;
                    let function = self.current_function();
                    let then_block = self.context.append_basic_block(function, "jit_if_then");
                    let else_block = self.context.append_basic_block(function, "jit_if_else");
                    let merge_block = self.context.append_basic_block(function, "jit_if_merge");
                    self.builder
                        .build_conditional_branch(truthy, then_block, else_block)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(then_block);
                    branches.push(Branch { base: stack.clone(), else_block, merge_block, first: None });
                }
                Op::Else => {
                    let branch = branches.last_mut().ok_or_else(missing)?;
                    let results = stack.split_off(branch.base.len());
                    let end = self.builder.get_insert_block().ok_or_else(missing)?;
                    self.builder
                        .build_unconditional_branch(branch.merge_block)
                        .map_err(|error| error.to_string())?;
                    branch.first = Some((end, results));
                    self.builder.position_at_end(branch.else_block);
                    stack = branch.base.clone();
                }
                Op::EndIf => {
                    let branch = branches.pop().ok_or_else(missing)?;
                    let (then_end, then_results) = branch.first.ok_or_else(missing)?;
                    let else_results = stack.split_off(branch.base.len());
                    let else_end = self.builder.get_insert_block().ok_or_else(missing)?;
                    self.builder
                        .build_unconditional_branch(branch.merge_block)
                        .map_err(|error| error.to_string())?;
                    self.builder.position_at_end(branch.merge_block);
                    stack = branch.base;
                    for (then_value, else_value) in then_results.into_iter().zip(else_results) {
                        let phi = self
                            .builder
                            .build_phi(f64_type, "jit_if_result")
                            .map_err(|error| error.to_string())?;
                        phi.add_incoming(&[(&then_value, then_end), (&else_value, else_end)]);
                        stack.push(phi.as_basic_value().into_float_value());
                    }
                }
                Op::Nothing => {}
                Op::Call1(name) => {
                    let value = stack.pop().ok_or_else(missing)?;
                    let result = self.call_jit_scalar_helper(name, &[value])?;
                    stack.push(result);
                }
                Op::Call2(name) | Op::Call2Reversed(name) => {
                    let right = stack.pop().ok_or_else(missing)?;
                    let left = stack.pop().ok_or_else(missing)?;
                    let operands = if matches!(op, Op::Call2Reversed(_)) { [right, left] } else { [left, right] };
                    let result = self.call_jit_scalar_helper(name, &operands)?;
                    stack.push(result);
                }
            }
        }
        match stack.as_slice() {
            [value] => Ok(Some(*value)),
            _ => Err("malformed scalar program".into()),
        }
    }

    /// Calls the `thaw_jit_scalar_<name>` helper exported by thaw-jit (also from the shared runtime image).
    fn call_jit_scalar_helper(
        &mut self,
        name: &str,
        operands: &[inkwell::values::FloatValue<'ctx>],
    ) -> Result<inkwell::values::FloatValue<'ctx>, String> {
        let symbol = format!("thaw_jit_scalar_{name}");
        let function = self.module.get_function(&symbol).unwrap_or_else(|| {
            let f64_type = self.context.f64_type();
            let parameters = vec![f64_type.into(); operands.len()];
            self.module.add_function(&symbol, f64_type.fn_type(&parameters, false), Some(Linkage::External))
        });
        let arguments: Vec<_> = operands.iter().map(|value| (*value).into()).collect();
        Ok(self
            .builder
            .build_call(function, &arguments, "jit_scalar_helper")
            .map_err(|error| error.to_string())?
            .try_as_basic_value()
            .basic()
            .ok_or("scalar helper returned no value")?
            .into_float_value())
    }
}
