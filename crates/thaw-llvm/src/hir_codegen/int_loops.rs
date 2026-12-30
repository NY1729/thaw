//! Loops over non-negative integers: `for (let i = ...; i < n; i++) h = (h + i * 7) % 1000003;` keeps `i` and `h`
//! in integer registers instead of converting through `double` on every iteration. The shape is checked here, the
//! values at loop entry; anything else runs the general loop. Both give bit-identical results.

use super::*;
use inkwell::values::{FloatValue, IntValue};
use inkwell::FloatPredicate;

/// Every subexpression stays at or below this, so it is exact as a `double` and cannot overflow as an integer.
const EXACT: f64 = (1u64 << 52) as f64;

enum Term {
    Index,
    Accumulator(usize),
    Constant(u64),
    Add(Box<Term>, Box<Term>),
    Mul(Box<Term>, Box<Term>),
}

struct Plan<'a> {
    index: &'a str,
    bound: &'a HirExpr,
    inclusive: bool,
    step: u64,
    /// `(name, modulus, sum or product before the `%`)`, in statement order.
    accumulators: Vec<(&'a str, u64, Term)>,
    /// The largest loop index the int loop accepts.
    limit: f64,
}

fn constant(expr: &HirExpr, max: u64) -> Option<u64> {
    match expr {
        HirExpr::Lit(HirLit::F64(value))
            if value.fract() == 0.0 && *value >= 0.0 && *value <= max as f64 =>
        {
            (value.is_sign_positive()).then_some(*value as u64)
        }
        _ => None,
    }
}

fn term(expr: &HirExpr, index: &str, names: &[&str]) -> Option<Term> {
    Some(match expr {
        HirExpr::Var(name) if name.as_str() == index => Term::Index,
        HirExpr::Var(name) => {
            Term::Accumulator(names.iter().position(|found| *found == name.as_str())?)
        }
        HirExpr::Lit(_) => Term::Constant(constant(expr, 1 << 52)?),
        HirExpr::BinOp(op @ (BinOp::Add | BinOp::Mul), left, right) => {
            let (left, right) = (
                Box::new(term(left, index, names)?),
                Box::new(term(right, index, names)?),
            );
            match op {
                BinOp::Add => Term::Add(left, right),
                _ => Term::Mul(left, right),
            }
        }
        _ => return None,
    })
}

/// The largest value of `term`, or `None` when some part of it can pass [`EXACT`].
fn largest(term: &Term, index: f64, moduli: &[u64]) -> Option<f64> {
    let value = match term {
        Term::Index => index,
        Term::Accumulator(at) => (moduli[*at] - 1) as f64,
        Term::Constant(value) => *value as f64,
        Term::Add(left, right) => largest(left, index, moduli)? + largest(right, index, moduli)?,
        Term::Mul(left, right) => largest(left, index, moduli)? * largest(right, index, moduli)?,
    };
    (value <= EXACT).then_some(value)
}

fn plan<'a>(cond: &'a HirExpr, body: &'a [HirStmt]) -> Option<Plan<'a>> {
    let HirExpr::BinOp(compare @ (BinOp::Lt | BinOp::LtEq), left, bound) = cond else {
        return None;
    };
    let HirExpr::Var(index) = left.as_ref() else {
        return None;
    };
    let index = index.as_str();
    let (HirStmt::Expr(update), assignments) = body.split_last()? else {
        return None;
    };
    let step = match update {
        HirExpr::PostfixUpdate(name, BinOp::Add) if name.as_str() == index => 1,
        HirExpr::Assign(name, value) if name.as_str() == index => match value.as_ref() {
            HirExpr::BinOp(BinOp::Add, base, step) if matches!(base.as_ref(), HirExpr::Var(base) if base.as_str() == index) => {
                constant(step, 1 << 20).filter(|step| *step > 0)?
            }
            _ => return None,
        },
        _ => return None,
    };
    let mut names = Vec::new();
    let mut parts = Vec::new();
    for statement in assignments {
        let HirStmt::Expr(HirExpr::Assign(name, value)) = statement else {
            return None;
        };
        let HirExpr::BinOp(BinOp::Mod, sum, modulus) = value.as_ref() else {
            return None;
        };
        if name.as_str() == index || names.contains(&name.as_str()) {
            return None;
        }
        names.push(name.as_str());
        parts.push((
            sum.as_ref(),
            constant(modulus, 1 << 31).filter(|modulus| *modulus > 0)?,
        ));
    }
    if names.is_empty() {
        return None;
    }
    match bound.as_ref() {
        HirExpr::Var(name) if name.as_str() != index && !names.contains(&name.as_str()) => {}
        HirExpr::Lit(HirLit::F64(_)) => {}
        _ => return None,
    }
    let moduli: Vec<u64> = parts.iter().map(|(_, modulus)| *modulus).collect();
    let mut accumulators = Vec::new();
    for (at, (sum, modulus)) in parts.into_iter().enumerate() {
        accumulators.push((names[at], modulus, term(sum, index, &names)?));
    }
    let limit = [1u64 << 40, 1 << 31, 1 << 20]
        .into_iter()
        .map(|limit| limit as f64)
        .find(|limit| {
            accumulators
                .iter()
                .all(|(_, _, term)| largest(term, *limit, &moduli).is_some())
        })?;
    Some(Plan {
        index,
        bound,
        inclusive: *compare == BinOp::LtEq,
        step,
        accumulators,
        limit,
    })
}

/// The variable a statement starts at a non-negative integer literal.
pub(super) fn counter_start(statement: &HirStmt) -> Option<String> {
    let HirStmt::Let(name, HirType::F64, value) = statement else {
        return None;
    };
    constant(value, 1 << 31).map(|_| name.clone())
}

impl<'ctx> HirCompiler<'ctx> {
    /// `for (let i = 0; i < a.length; i++)`: the index is kept in an `i32` as well, and the `double` the body reads
    /// is converted from it at each iteration, so LLVM knows it is an integer and drops the checks of `a[i]`.
    /// Returns the variable's cell and the integer one. The bound being a length keeps the index within `u32`.
    pub(super) fn integer_counter(
        &mut self,
        cond: &HirExpr,
        body: &[HirStmt],
        counter: Option<&str>,
    ) -> Result<Option<(PointerValue<'ctx>, PointerValue<'ctx>)>, String> {
        let Some(name) = counter else { return Ok(None) };
        let HirExpr::BinOp(BinOp::Lt, left, bound) = cond else {
            return Ok(None);
        };
        if self.worker_stop_polls
            || !matches!(left.as_ref(), HirExpr::Var(left) if left == name)
            || !matches!(bound.as_ref(), HirExpr::ArrayLen(_))
        {
            return Ok(None);
        }
        let Some((HirStmt::Expr(HirExpr::PostfixUpdate(updated, BinOp::Add)), rest)) =
            body.split_last()
        else {
            return Ok(None);
        };
        let Some((cell, ty)) = self.variables.get(name).copied() else {
            return Ok(None);
        };
        // a captured, global or coroutine-frame index can be written from elsewhere
        if updated != name
            || !ty.is_float_type()
            || self.arena_variables.contains(name)
            || self.global_variables.contains_key(name)
            || self.async_frame_cells.contains(&cell)
        {
            return Ok(None);
        }
        // no other write, and no `continue` (it carries its own copy of the update): the text names every node
        let text = format!("{rest:?}");
        if text.contains("Continue")
            || text.contains(&format!("Assign({name:?}"))
            || text.contains(&format!("PostfixUpdate({name:?}"))
        {
            return Ok(None);
        }
        let i32_type = self.context.i32_type();
        let integer = self.allocate_variable_cell(i32_type.into(), "counted_index")?;
        let start = self
            .builder
            .build_load(self.context.f64_type(), cell, "counted_start")
            .map_err(|error| error.to_string())?
            .into_float_value();
        let start = self
            .builder
            .build_float_to_unsigned_int(start, i32_type, "counted_start_int")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(integer, start)
            .map_err(|error| error.to_string())?;
        Ok(Some((cell, integer)))
    }

    pub(super) fn advance_integer_counter(
        &mut self,
        integer: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let i32_type = self.context.i32_type();
        let value = self
            .builder
            .build_load(i32_type, integer, "counted")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let next = self
            .builder
            .build_int_add(value, i32_type.const_int(1, false), "counted_next")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(integer, next)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(super) fn publish_integer_counter(
        &mut self,
        cell: PointerValue<'ctx>,
        integer: PointerValue<'ctx>,
    ) -> Result<(), String> {
        let value = self
            .builder
            .build_load(self.context.i32_type(), integer, "counted")
            .map_err(|error| error.to_string())?
            .into_int_value();
        let value = self
            .builder
            .build_unsigned_int_to_float(value, self.context.f64_type(), "counted_index_value")
            .map_err(|error| error.to_string())?;
        self.builder
            .build_store(cell, value)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// Compiles the loop as an integer loop guarded at entry, with `general` as the other arm. `None` when the loop
    /// has another shape.
    pub(super) fn compile_int_loop(
        &mut self,
        cond: &HirExpr,
        body: &[HirStmt],
        general: impl FnOnce(&mut Self) -> Result<bool, String>,
    ) -> Option<Result<bool, String>> {
        if self.worker_stop_polls {
            return None;
        }
        let plan = plan(cond, body)?;
        let number = |name: &str| {
            let (pointer, ty) = *self.variables.get(name)?;
            (ty.is_float_type() && self.variable_hir_types.get(name) == Some(&HirType::F64))
                .then_some(pointer)
        };
        let index = number(plan.index)?;
        let accumulators = plan
            .accumulators
            .iter()
            .map(|(name, _, _)| number(name))
            .collect::<Option<Vec<_>>>()?;
        if let HirExpr::Var(name) = plan.bound {
            number(name)?;
        }
        Some(self.emit_int_loop(&plan, index, &accumulators, general))
    }

    /// `0 <= value <= most` (never `-0` or NaN) and integral when `integral`.
    fn int_loop_guard(
        &mut self,
        value: FloatValue<'ctx>,
        most: f64,
        integral: bool,
    ) -> Result<IntValue<'ctx>, String> {
        let f64_type = self.context.f64_type();
        let i64_type = self.context.i64_type();
        let err = |e: inkwell::builder::BuilderError| e.to_string();
        let bits = self
            .builder
            .build_bit_cast(value, i64_type, "int_bits")
            .map_err(err)?
            .into_int_value();
        // the sign bit is set for negatives and for `-0`
        let positive = self
            .builder
            .build_int_compare(
                IntPredicate::SGE,
                bits,
                i64_type.const_zero(),
                "int_positive",
            )
            .map_err(err)?;
        let small = self
            .builder
            .build_float_compare(
                FloatPredicate::OLE,
                value,
                f64_type.const_float(most),
                "int_small",
            )
            .map_err(err)?;
        let mut ok = self
            .builder
            .build_and(positive, small, "int_range")
            .map_err(err)?;
        if integral {
            let safe = self
                .builder
                .build_select(ok, value, f64_type.const_zero(), "int_safe")
                .map_err(err)?
                .into_float_value();
            let whole = self
                .builder
                .build_float_to_signed_int(safe, i64_type, "int_whole")
                .map_err(err)?;
            let back = self
                .builder
                .build_signed_int_to_float(whole, f64_type, "int_back")
                .map_err(err)?;
            let same = self
                .builder
                .build_float_compare(FloatPredicate::OEQ, safe, back, "int_integral")
                .map_err(err)?;
            ok = self.builder.build_and(ok, same, "int_ok").map_err(err)?;
        }
        Ok(ok)
    }

    fn emit_int_term(
        &mut self,
        term: &Term,
        index: IntValue<'ctx>,
        accumulators: &[IntValue<'ctx>],
    ) -> Result<IntValue<'ctx>, String> {
        let err = |e: inkwell::builder::BuilderError| e.to_string();
        Ok(match term {
            Term::Index => index,
            Term::Accumulator(at) => accumulators[*at],
            Term::Constant(value) => self.context.i64_type().const_int(*value, false),
            Term::Add(left, right) => {
                let left = self.emit_int_term(left, index, accumulators)?;
                let right = self.emit_int_term(right, index, accumulators)?;
                self.builder
                    .build_int_nuw_add(left, right, "int_add")
                    .map_err(err)?
            }
            Term::Mul(left, right) => {
                let left = self.emit_int_term(left, index, accumulators)?;
                let right = self.emit_int_term(right, index, accumulators)?;
                self.builder
                    .build_int_nuw_mul(left, right, "int_mul")
                    .map_err(err)?
            }
        })
    }

    fn emit_int_loop(
        &mut self,
        plan: &Plan<'_>,
        index: PointerValue<'ctx>,
        accumulators: &[PointerValue<'ctx>],
        general: impl FnOnce(&mut Self) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let f64_type = self.context.f64_type();
        let i64_type = self.context.i64_type();
        let err = |e: inkwell::builder::BuilderError| e.to_string();

        let start = self
            .builder
            .build_load(f64_type, index, "int_index")
            .map_err(err)?
            .into_float_value();
        let mut ok = self.int_loop_guard(start, plan.limit, true)?;
        let mut initial = Vec::new();
        for (pointer, (_, modulus, _)) in accumulators.iter().zip(&plan.accumulators) {
            let value = self
                .builder
                .build_load(f64_type, *pointer, "int_accumulator")
                .map_err(err)?
                .into_float_value();
            let fits = self.int_loop_guard(value, (*modulus - 1) as f64, true)?;
            ok = self.builder.build_and(ok, fits, "int_ok").map_err(err)?;
            initial.push(value);
        }
        let bound = self.compile_expr(plan.bound)?.into_float_value();
        let fits = self.int_loop_guard(bound, plan.limit, false)?;
        ok = self.builder.build_and(ok, fits, "int_ok").map_err(err)?;

        let function = self.current_function();
        let integer = self.context.append_basic_block(function, "int_loop_entry");
        let other = self
            .context
            .append_basic_block(function, "int_loop_general");
        self.builder
            .build_conditional_branch(ok, integer, other)
            .map_err(err)?;
        self.builder.position_at_end(other);
        general(self)?;
        let join = self.context.append_basic_block(function, "int_loop_done");
        self.builder.build_unconditional_branch(join).map_err(err)?;

        self.builder.position_at_end(integer);
        // `i < 2.5` is `i < 3` for an integer `i`; `i <= 2.5` is `i <= 2`
        let whole = self
            .builder
            .build_float_to_signed_int(bound, i64_type, "int_bound")
            .map_err(err)?;
        let last = if plan.inclusive {
            self.builder
                .build_int_add(whole, i64_type.const_int(1, false), "int_end")
                .map_err(err)?
        } else {
            let back = self
                .builder
                .build_signed_int_to_float(whole, f64_type, "int_bound_back")
                .map_err(err)?;
            let partial = self
                .builder
                .build_float_compare(FloatPredicate::OLT, back, bound, "int_partial")
                .map_err(err)?;
            let extra = self
                .builder
                .build_int_z_extend(partial, i64_type, "int_extra")
                .map_err(err)?;
            self.builder
                .build_int_add(whole, extra, "int_end")
                .map_err(err)?
        };
        let start = self
            .builder
            .build_float_to_signed_int(start, i64_type, "int_start")
            .map_err(err)?;
        let initial = initial
            .into_iter()
            .map(|value| {
                self.builder
                    .build_float_to_signed_int(value, i64_type, "int_initial")
                    .map_err(err)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let header = self.context.append_basic_block(function, "int_loop_head");
        let step = self.context.append_basic_block(function, "int_loop_body");
        let exit = self.context.append_basic_block(function, "int_loop_exit");
        self.builder
            .build_unconditional_branch(header)
            .map_err(err)?;
        self.builder.position_at_end(header);
        let index_phi = self.builder.build_phi(i64_type, "int_i").map_err(err)?;
        let mut phis = Vec::new();
        for _ in &initial {
            phis.push(self.builder.build_phi(i64_type, "int_h").map_err(err)?);
        }
        let current = index_phi.as_basic_value().into_int_value();
        let more = self
            .builder
            .build_int_compare(IntPredicate::SLT, current, last, "int_more")
            .map_err(err)?;
        self.builder
            .build_conditional_branch(more, step, exit)
            .map_err(err)?;

        self.builder.position_at_end(step);
        let mut values: Vec<_> = phis
            .iter()
            .map(|phi| phi.as_basic_value().into_int_value())
            .collect();
        for (at, (_, modulus, term)) in plan.accumulators.iter().enumerate() {
            let sum = self.emit_int_term(term, current, &values)?;
            let modulus = i64_type.const_int(*modulus, false);
            values[at] = self
                .builder
                .build_int_unsigned_rem(sum, modulus, "int_rem")
                .map_err(err)?;
        }
        let next = self
            .builder
            .build_int_nuw_add(current, i64_type.const_int(plan.step, false), "int_next")
            .map_err(err)?;
        self.builder
            .build_unconditional_branch(header)
            .map_err(err)?;
        index_phi.add_incoming(&[(&start, integer), (&next, step)]);
        for ((phi, first), value) in phis.iter().zip(&initial).zip(&values) {
            phi.add_incoming(&[(first, integer), (value, step)]);
        }

        // nothing in the loop can observe the variables, so they are written once
        self.builder.position_at_end(exit);
        let finals = std::iter::once((index, current)).chain(
            accumulators
                .iter()
                .copied()
                .zip(phis.iter().map(|phi| phi.as_basic_value().into_int_value())),
        );
        for (pointer, value) in finals {
            let value = self
                .builder
                .build_signed_int_to_float(value, f64_type, "int_result")
                .map_err(err)?;
            self.builder.build_store(pointer, value).map_err(err)?;
        }
        self.builder.build_unconditional_branch(join).map_err(err)?;
        self.builder.position_at_end(join);
        Ok(false)
    }
}
