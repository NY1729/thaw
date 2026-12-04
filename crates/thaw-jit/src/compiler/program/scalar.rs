// Ahead-of-time interface for the straight-line f64 subset of the numeric IR. thaw-llvm lowers these programs
// itself on targets where `compile()` has no machine-code backend (anything but x86-64 unix), calling the same
// helper functions the JIT calls, so the results are the same by construction. Inline operations (arithmetic,
// comparisons, abs/neg/sqrt, select) mirror the emitted instructions; `scalar_matches_jit` pins that on x86-64.

/// One step of a scalar program, evaluated on a stack of f64 values (booleans are 0.0 / 1.0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScalarOp {
    Arg(u8),
    Const(f64),
    Add,
    Sub,
    /// right - left
    ReverseSub,
    Mul,
    Div,
    /// right / left
    ReverseDiv,
    /// Ordered comparison; NaN makes every one false except `NotEqual`.
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    Abs,
    Negate,
    Sqrt,
    /// condition, consequent, alternate -> consequent when the condition is truthy (not NaN, not +-0)
    Select,
    Duplicate,
    Drop,
    /// Pops the condition; the next ops run when it is truthy, up to `Else`.
    If,
    /// Ends the `If` branch (its results are the values it left above the entry depth) and starts the other.
    Else,
    /// Joins the branches; both left the same number (at least one) of results.
    EndIf,
    /// Leaves the top of the stack as it is (`AsBoolean`: the value is already 0.0 / 1.0).
    Nothing,
    /// Drops the value under the top of the stack.
    DropUnder,
    /// Calls the exported helper `thaw_jit_scalar_<name>(top) -> f64`.
    Call1(&'static str),
    /// Calls `thaw_jit_scalar_<name>(left, right) -> f64`.
    Call2(&'static str),
    /// Like `Call2` with the operands swapped.
    Call2Reversed(&'static str),
}

/// Parses `symbol` and returns it as a scalar program, or `None` when it uses anything outside the subset
/// (strings, arrays, objects, dynamic values, locals, control flow) or is malformed.
pub fn scalar_program(symbol: &str) -> Option<Vec<ScalarOp>> {
    let program = NumericProgram::parse(symbol)?;
    let mut ops = Vec::with_capacity(program.0.len());
    let mut depth = 0usize;
    // (depth at entry after popping the condition, results of the `If` branch once `Else` is seen)
    let mut branches: Vec<(usize, Option<usize>)> = Vec::new();
    for value in &program.0 {
        let (op, pops, pushes) = match value {
            NumericValue::Argument(index) => (ScalarOp::Arg(*index), 0, 1),
            NumericValue::Constant(value) => (ScalarOp::Const(*value), 0, 1),
            NumericValue::Operation(operation) => (
                match operation {
                    NumericOp::Add => ScalarOp::Add,
                    NumericOp::Subtract => ScalarOp::Sub,
                    NumericOp::ReverseSubtract => ScalarOp::ReverseSub,
                    NumericOp::Multiply => ScalarOp::Mul,
                    NumericOp::Divide => ScalarOp::Div,
                    NumericOp::ReverseDivide => ScalarOp::ReverseDiv,
                },
                2,
                1,
            ),
            NumericValue::Compare(operation) => (
                match operation {
                    CompareOp::Less => ScalarOp::Less,
                    CompareOp::LessEqual => ScalarOp::LessEqual,
                    CompareOp::Greater => ScalarOp::Greater,
                    CompareOp::GreaterEqual => ScalarOp::GreaterEqual,
                    CompareOp::Equal => ScalarOp::Equal,
                    CompareOp::NotEqual => ScalarOp::NotEqual,
                },
                2,
                1,
            ),
            NumericValue::Bitwise(operation) => (
                ScalarOp::Call2(match operation {
                    BitwiseOp::And => "bit_and",
                    BitwiseOp::Or => "bit_or",
                    BitwiseOp::Xor => "bit_xor",
                    BitwiseOp::ShiftLeft => "shift_left",
                    BitwiseOp::ShiftRight => "shift_right",
                    BitwiseOp::ShiftRightUnsigned => "shift_right_unsigned",
                }),
                2,
                1,
            ),
            NumericValue::BitNot => (ScalarOp::Call1("bit_not"), 1, 1),
            NumericValue::Absolute => (ScalarOp::Abs, 1, 1),
            NumericValue::Negate => (ScalarOp::Negate, 1, 1),
            NumericValue::Remainder => (ScalarOp::Call2("fmod"), 2, 1),
            NumericValue::ReverseRemainder => (ScalarOp::Call2Reversed("fmod"), 2, 1),
            NumericValue::Minimum => (ScalarOp::Call2("minimum"), 2, 1),
            NumericValue::Maximum => (ScalarOp::Call2("maximum"), 2, 1),
            NumericValue::Power => (ScalarOp::Call2("power"), 2, 1),
            NumericValue::ReversePower => (ScalarOp::Call2Reversed("power"), 2, 1),
            NumericValue::Atan2 => (ScalarOp::Call2("atan2"), 2, 1),
            NumericValue::Hypot => (ScalarOp::Call2("hypot"), 2, 1),
            NumericValue::Imul => (ScalarOp::Call2("imul"), 2, 1),
            NumericValue::IsFinite => (ScalarOp::Call1("is_finite"), 1, 1),
            NumericValue::IsInteger => (ScalarOp::Call1("is_integer"), 1, 1),
            NumericValue::IsNaN => (ScalarOp::Call1("is_nan"), 1, 1),
            NumericValue::IsSafeInteger => (ScalarOp::Call1("is_safe_integer"), 1, 1),
            NumericValue::NumberSameValue => (ScalarOp::Call2("same_value"), 2, 1),
            NumericValue::UnaryMath(operation) => (
                match operation {
                    UnaryMath::SquareRoot => ScalarOp::Sqrt,
                    UnaryMath::Acos => ScalarOp::Call1("acos"),
                    UnaryMath::Acosh => ScalarOp::Call1("acosh"),
                    UnaryMath::Asin => ScalarOp::Call1("asin"),
                    UnaryMath::Asinh => ScalarOp::Call1("asinh"),
                    UnaryMath::Atan => ScalarOp::Call1("atan"),
                    UnaryMath::Atanh => ScalarOp::Call1("atanh"),
                    UnaryMath::Cbrt => ScalarOp::Call1("cbrt"),
                    UnaryMath::Ceil => ScalarOp::Call1("ceil"),
                    UnaryMath::Clz32 => ScalarOp::Call1("clz32"),
                    UnaryMath::Cos => ScalarOp::Call1("cos"),
                    UnaryMath::Cosh => ScalarOp::Call1("cosh"),
                    UnaryMath::Exp => ScalarOp::Call1("exp"),
                    UnaryMath::Expm1 => ScalarOp::Call1("expm1"),
                    UnaryMath::Floor => ScalarOp::Call1("floor"),
                    UnaryMath::Fround => ScalarOp::Call1("fround"),
                    UnaryMath::Log => ScalarOp::Call1("log"),
                    UnaryMath::Log1p => ScalarOp::Call1("log1p"),
                    UnaryMath::Log2 => ScalarOp::Call1("log2"),
                    UnaryMath::Log10 => ScalarOp::Call1("log10"),
                    UnaryMath::Round => ScalarOp::Call1("round"),
                    UnaryMath::Sign => ScalarOp::Call1("sign"),
                    UnaryMath::Sin => ScalarOp::Call1("sin"),
                    UnaryMath::Sinh => ScalarOp::Call1("sinh"),
                    UnaryMath::Tan => ScalarOp::Call1("tan"),
                    UnaryMath::Tanh => ScalarOp::Call1("tanh"),
                    UnaryMath::Truncate => ScalarOp::Call1("truncate"),
                },
                1,
                1,
            ),
            NumericValue::Select => (ScalarOp::Select, 3, 1),
            NumericValue::AsBoolean => (ScalarOp::Nothing, 1, 1),
            NumericValue::BooleanNot => (ScalarOp::Call1("boolean_not"), 1, 1),
            NumericValue::Drop => (ScalarOp::Drop, 1, 0),
            NumericValue::DropUnder => (ScalarOp::DropUnder, 2, 1),
            NumericValue::Duplicate => (ScalarOp::Duplicate, 1, 2),
            NumericValue::ConditionalStart => (ScalarOp::If, 1, 0),
            NumericValue::ConditionalAlternate => {
                let (base, results) = branches.last_mut()?;
                if results.is_some() || depth <= *base {
                    return None;
                }
                *results = Some(depth - *base);
                depth = *base;
                ops.push(ScalarOp::Else);
                continue;
            }
            NumericValue::ShortCircuitEnd => {
                let (base, results) = branches.pop()?;
                if depth < base || results? != depth - base {
                    return None;
                }
                ops.push(ScalarOp::EndIf);
                continue;
            }
            _ => return None,
        };
        if depth < pops {
            return None;
        }
        depth = depth - pops + pushes;
        if depth > 8 {
            return None;
        }
        if op == ScalarOp::If {
            branches.push((depth, None));
        }
        ops.push(op);
    }
    // After `EndIf` the depth is base + results; `branches` must be balanced.
    (depth == 1 && branches.is_empty()).then_some(ops)
}

macro_rules! scalar_exports {
    (unary: $($name:ident => $helper:expr),* $(,)?; binary: $($bname:ident => $bhelper:expr),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $name(value: f64) -> f64 {
                $helper(value)
            }
        )*
        $(
            #[no_mangle]
            pub extern "C" fn $bname(left: f64, right: f64) -> f64 {
                $bhelper(left, right)
            }
        )*
    };
}

scalar_exports! {
    unary:
    thaw_jit_scalar_bit_not => bit_not,
    thaw_jit_scalar_is_finite => number_is_finite,
    thaw_jit_scalar_is_integer => number_is_integer,
    thaw_jit_scalar_is_nan => number_is_nan,
    thaw_jit_scalar_is_safe_integer => number_is_safe_integer,
    thaw_jit_scalar_acos => acos_number,
    thaw_jit_scalar_acosh => acosh_number,
    thaw_jit_scalar_asin => asin_number,
    thaw_jit_scalar_asinh => asinh_number,
    thaw_jit_scalar_atan => atan_number,
    thaw_jit_scalar_atanh => atanh_number,
    thaw_jit_scalar_cbrt => cbrt_number,
    thaw_jit_scalar_ceil => ceil_number,
    thaw_jit_scalar_clz32 => clz32_number,
    thaw_jit_scalar_cos => cos_number,
    thaw_jit_scalar_cosh => cosh_number,
    thaw_jit_scalar_exp => exp_number,
    thaw_jit_scalar_expm1 => expm1_number,
    thaw_jit_scalar_floor => floor_number,
    thaw_jit_scalar_fround => fround_number,
    thaw_jit_scalar_log => log_number,
    thaw_jit_scalar_log1p => log1p_number,
    thaw_jit_scalar_log2 => log2_number,
    thaw_jit_scalar_log10 => log10_number,
    thaw_jit_scalar_round => round_number,
    thaw_jit_scalar_sign => sign_number,
    thaw_jit_scalar_sin => sin_number,
    thaw_jit_scalar_sinh => sinh_number,
    thaw_jit_scalar_tan => tan_number,
    thaw_jit_scalar_tanh => tanh_number,
    thaw_jit_scalar_truncate => truncate_number,
    thaw_jit_scalar_boolean_not => boolean_not;
    binary:
    thaw_jit_scalar_bit_and => bit_and,
    thaw_jit_scalar_bit_or => bit_or,
    thaw_jit_scalar_bit_xor => bit_xor,
    thaw_jit_scalar_shift_left => shift_left,
    thaw_jit_scalar_shift_right => shift_right,
    thaw_jit_scalar_shift_right_unsigned => shift_right_unsigned,
    thaw_jit_scalar_fmod => scalar_fmod,
    thaw_jit_scalar_minimum => minimum,
    thaw_jit_scalar_maximum => maximum,
    thaw_jit_scalar_power => power,
    thaw_jit_scalar_atan2 => atan2_number,
    thaw_jit_scalar_hypot => hypot_number,
    thaw_jit_scalar_imul => imul_number,
    thaw_jit_scalar_same_value => number_same_value,
}

fn scalar_fmod(left: f64, right: f64) -> f64 {
    // SAFETY: libm's fmod has no preconditions.
    unsafe { fmod(left, right) }
}
