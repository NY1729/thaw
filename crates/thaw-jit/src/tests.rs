#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// Reference evaluator for `ScalarOp` programs: the inline operations as thaw-llvm lowers them, and the
    /// exported `thaw_jit_scalar_*` helpers for the rest.
    fn eval_scalar(ops: &[ScalarOp], args: &[f64]) -> f64 {
        fn helper1(name: &str) -> extern "C" fn(f64) -> f64 {
            match name {
                "bit_not" => thaw_jit_scalar_bit_not,
                "is_finite" => thaw_jit_scalar_is_finite,
                "is_integer" => thaw_jit_scalar_is_integer,
                "is_nan" => thaw_jit_scalar_is_nan,
                "is_safe_integer" => thaw_jit_scalar_is_safe_integer,
                "acos" => thaw_jit_scalar_acos,
                "acosh" => thaw_jit_scalar_acosh,
                "asin" => thaw_jit_scalar_asin,
                "asinh" => thaw_jit_scalar_asinh,
                "atan" => thaw_jit_scalar_atan,
                "atanh" => thaw_jit_scalar_atanh,
                "cbrt" => thaw_jit_scalar_cbrt,
                "ceil" => thaw_jit_scalar_ceil,
                "clz32" => thaw_jit_scalar_clz32,
                "cos" => thaw_jit_scalar_cos,
                "cosh" => thaw_jit_scalar_cosh,
                "exp" => thaw_jit_scalar_exp,
                "expm1" => thaw_jit_scalar_expm1,
                "floor" => thaw_jit_scalar_floor,
                "fround" => thaw_jit_scalar_fround,
                "log" => thaw_jit_scalar_log,
                "log1p" => thaw_jit_scalar_log1p,
                "log2" => thaw_jit_scalar_log2,
                "log10" => thaw_jit_scalar_log10,
                "round" => thaw_jit_scalar_round,
                "sign" => thaw_jit_scalar_sign,
                "sin" => thaw_jit_scalar_sin,
                "sinh" => thaw_jit_scalar_sinh,
                "tan" => thaw_jit_scalar_tan,
                "tanh" => thaw_jit_scalar_tanh,
                "truncate" => thaw_jit_scalar_truncate,
                "boolean_not" => thaw_jit_scalar_boolean_not,
                other => panic!("unknown unary helper {other}"),
            }
        }
        fn helper2(name: &str) -> extern "C" fn(f64, f64) -> f64 {
            match name {
                "bit_and" => thaw_jit_scalar_bit_and,
                "bit_or" => thaw_jit_scalar_bit_or,
                "bit_xor" => thaw_jit_scalar_bit_xor,
                "shift_left" => thaw_jit_scalar_shift_left,
                "shift_right" => thaw_jit_scalar_shift_right,
                "shift_right_unsigned" => thaw_jit_scalar_shift_right_unsigned,
                "fmod" => thaw_jit_scalar_fmod,
                "minimum" => thaw_jit_scalar_minimum,
                "maximum" => thaw_jit_scalar_maximum,
                "power" => thaw_jit_scalar_power,
                "atan2" => thaw_jit_scalar_atan2,
                "hypot" => thaw_jit_scalar_hypot,
                "imul" => thaw_jit_scalar_imul,
                "same_value" => thaw_jit_scalar_same_value,
                other => panic!("unknown binary helper {other}"),
            }
        }
        let mut stack: Vec<f64> = Vec::new();
        // Matching `Else` / `EndIf` positions for the branch that is skipped.
        let skip_to = |from: usize, stop_at_else: bool| -> usize {
            let mut nesting = 0usize;
            for (offset, op) in ops[from..].iter().enumerate() {
                match op {
                    ScalarOp::If => nesting += 1,
                    ScalarOp::Else if nesting == 0 && stop_at_else => return from + offset,
                    ScalarOp::EndIf if nesting == 0 => return from + offset,
                    ScalarOp::EndIf => nesting -= 1,
                    _ => {}
                }
            }
            panic!("unbalanced branch");
        };
        let mut pc = 0;
        while pc < ops.len() {
            let op = &ops[pc];
            pc += 1;
            match *op {
                ScalarOp::If => {
                    let condition = stack.pop().unwrap();
                    if condition == 0.0 || condition.is_nan() {
                        // Jump past the matching `Else` (or to `EndIf` when there is none).
                        let target = skip_to(pc, true);
                        pc = if matches!(ops[target], ScalarOp::Else) { target + 1 } else { target };
                    }
                }
                ScalarOp::Else => pc = skip_to(pc, false),
                ScalarOp::EndIf => {}
                ScalarOp::Arg(index) => stack.push(args[usize::from(index)]),
                ScalarOp::Const(value) => stack.push(value),
                ScalarOp::Add | ScalarOp::Sub | ScalarOp::Mul | ScalarOp::Div | ScalarOp::ReverseSub | ScalarOp::ReverseDiv => {
                    let right = stack.pop().unwrap();
                    let left = stack.pop().unwrap();
                    stack.push(match op {
                        ScalarOp::Add => left + right,
                        ScalarOp::Sub => left - right,
                        ScalarOp::Mul => left * right,
                        ScalarOp::Div => left / right,
                        ScalarOp::ReverseSub => right - left,
                        _ => right / left,
                    });
                }
                ScalarOp::Less | ScalarOp::LessEqual | ScalarOp::Greater | ScalarOp::GreaterEqual | ScalarOp::Equal | ScalarOp::NotEqual => {
                    let right = stack.pop().unwrap();
                    let left = stack.pop().unwrap();
                    stack.push(f64::from(match op {
                        ScalarOp::Less => left < right,
                        ScalarOp::LessEqual => left <= right,
                        ScalarOp::Greater => left > right,
                        ScalarOp::GreaterEqual => left >= right,
                        ScalarOp::Equal => left == right,
                        _ => left != right,
                    }));
                }
                ScalarOp::Abs => {
                    let value = stack.pop().unwrap();
                    stack.push(value.abs());
                }
                ScalarOp::Negate => {
                    let value = stack.pop().unwrap();
                    stack.push(-value);
                }
                ScalarOp::Sqrt => {
                    let value = stack.pop().unwrap();
                    stack.push(value.sqrt());
                }
                ScalarOp::Select => {
                    let alternate = stack.pop().unwrap();
                    let consequent = stack.pop().unwrap();
                    let condition = stack.pop().unwrap();
                    stack.push(if condition != 0.0 && !condition.is_nan() { consequent } else { alternate });
                }
                ScalarOp::Duplicate => stack.push(*stack.last().unwrap()),
                ScalarOp::Drop => {
                    stack.pop().unwrap();
                }
                ScalarOp::Nothing => {}
                ScalarOp::DropUnder => {
                    let top = stack.pop().unwrap();
                    stack.pop().unwrap();
                    stack.push(top);
                }
                ScalarOp::Call1(name) => {
                    let value = stack.pop().unwrap();
                    stack.push(helper1(name)(value));
                }
                ScalarOp::Call2(name) | ScalarOp::Call2Reversed(name) => {
                    let right = stack.pop().unwrap();
                    let left = stack.pop().unwrap();
                    let (first, second) = if matches!(op, ScalarOp::Call2Reversed(_)) { (right, left) } else { (left, right) };
                    stack.push(helper2(name)(first, second));
                }
            }
        }
        assert_eq!(stack.len(), 1);
        stack[0]
    }

    /// Every scalar program shape gives the same bits through the JIT and through the ahead-of-time
    /// evaluation (JavaScript semantics: NaN, -0, infinities, rounding, 32-bit shifts, pow edge cases).
    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn scalar_matches_jit() {
        let grid = [
            0.0, -0.0, 1.0, -1.0, 0.5, -0.5, 1.5, 2.5, -2.5, 3.0, 7.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
            2147483647.0, 2147483648.0, -2147483649.0, 4294967301.0, 9007199254740991.0, 9007199254740993.0,
            1e308, 5e-324, 0.1, 255.5, -255.5, 31.0, 32.0, 33.0,
        ];
        let unary = [
            "bnot", "abs", "neg", "isfinite", "isinteger", "isnan", "issafeinteger", "boolnot", "asbool", "acos", "acosh",
            "asin", "asinh", "atan", "atanh", "cbrt", "ceil", "clz32", "cos", "cosh", "exp", "expm1", "floor", "fround",
            "log", "log1p", "log2", "log10", "round", "sign", "sin", "sinh", "sqrt", "tan", "tanh", "trunc",
        ];
        let binary = [
            "+", "-", "rsub", "*", "/", "rdiv", "<", "<=", ">", ">=", "==", "!=", "band", "bor", "bxor", "shl", "shr", "ushr",
            "%", "rrem", "pow", "rpow", "max", "min", "atan2", "hypot", "imul", "numsame",
        ];
        let mut programs: Vec<(String, usize)> = Vec::new();
        for token in unary {
            programs.push((format!("expr:a0,{token}:u"), 1));
        }
        for token in binary {
            programs.push((format!("expr:a0,a1,{token}:b"), 2));
        }
        programs.push(("expr:a0,a1,a2,?:select".into(), 3));
        programs.push(("expr:a0,a1,<,if,a0,else,a1,end:min-if".into(), 2));
        programs.push(("expr:a0,c0000000000000000,<,if,c0000000000000000,else,a0,a1,>,if,a1,else,a0,end,end:clamp".into(), 2));
        programs.push(("expr:a0,isnan,if,a1,a0,+,else,a0,a1,*,end:two-ops".into(), 2));
        programs.push(("expr:a0,dup,*,a1,+:compound".into(), 2));
        programs.push(("expr:a0,a1,nip:nip".into(), 2));
        programs.push((format!("expr:a0,c{:016x},max,a1,min:const", 1.5f64.to_bits()), 2));
        for (text, arity) in programs {
            let ops = scalar_program(&text).unwrap_or_else(|| panic!("`{text}` is not a scalar program"));
            let symbol = CString::new(text.clone()).unwrap();
            let mut inputs = vec![0usize; arity];
            let width = if arity == 3 { 7 } else { grid.len() };
            let total = (0..arity).fold(1usize, |count, _| count * width);
            for case in 0..total {
                let mut rest = case;
                for slot in inputs.iter_mut() {
                    *slot = rest % width;
                    rest /= width;
                }
                let args: Vec<f64> = inputs.iter().map(|index| grid[*index]).collect();
                let jit = call(&symbol, &args);
                assert!(jit.error.is_null(), "`{text}` failed on the JIT");
                let aot = eval_scalar(&ops, &args);
                let same = (jit.value.is_nan() && aot.is_nan()) || jit.value.to_bits() == aot.to_bits();
                assert!(same, "`{text}` {args:?}: JIT {:?} (bits {:#x}) vs AOT {aot:?} (bits {:#x})", jit.value, jit.value.to_bits(), aot.to_bits());
            }
        }
    }

    #[test]
    fn scalar_program_rejects_what_is_outside_the_subset() {
        assert!(scalar_program("expr:a0,a1,+:ok").is_some());
        assert!(scalar_program("expr:s0,strlen:text").is_none());
        assert!(scalar_program("expr:a0,a1:two-values").is_none());
        assert!(scalar_program("expr:a0,+:underflow").is_none());
        assert!(scalar_program("expr:a0,tagnum,untagnum:tag").is_none());
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn dynamic_argument_requires_two_available_registers() {
        for (depth, accepted) in [(6, true), (7, false)] {
            let mut values = vec![NumericValue::Constant(1.0); depth];
            values.push(NumericValue::DynamicArgument(0));
            values.extend(std::iter::repeat_n(NumericValue::Operation(NumericOp::Add), depth));
            assert_eq!(NumericProgram(values).machine_code().is_some(), accepted);
        }
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn string_well_formed_operations_handle_lone_surrogates() {
        let check = CString::new("expr:s0,iswellformed:iswellformed").unwrap();
        let repair = CString::new("expr:s0,towellformed:towellformed").unwrap();
        for (units, expected) in [
            (vec![0xd800, b'x' as u16, 0xdc00], "\u{fffd}x\u{fffd}"),
            (vec![0xd800, 0xdc00, 0xd800], "\u{10000}\u{fffd}"),
        ] {
            let input = CString::new(thaw_arena::wtf8_encode_utf16(&units)).unwrap();
            let argument = f64::from_bits(input.as_ptr() as usize as u64);
            let checked = call(&check, &[argument]);
            assert!(checked.error.is_null());
            assert_eq!(checked.value, 0.0);
            let result = call(&repair, &[argument]);
            assert!(result.error.is_null());
            let output = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(unsafe { CStr::from_ptr(output) }.to_bytes(), expected.as_bytes());
            unsafe { libc::free(output.cast()) };
        }
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn reversed_helper_calls_preserve_outer_values() {
        for (operation, args, expected) in [
            ("rpow", [19.0, 3.0, 2.0], 27.0),
            ("rrem", [19.0, 3.0, 10.0], 20.0),
        ] {
            let symbol = CString::new(format!("expr:a0,a1,a2,{operation},+:outer-{operation}")).unwrap();
            let result = call(&symbol, &args);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn nullish_tuple_reads_preserve_null_and_undefined() {
        for kind in ["n", "b", "s"] {
            let symbol = CString::new(format!("expr:a0,tupnull{kind}0:tuple-absence")).unwrap();
            for (tag, expected) in [(1_u64, NULL_STATUS), (2_u64, ABSENT_STATUS)] {
                let data = [1_u64, tag, 0];
                let handle = data.as_ptr().cast::<u8>();
                let argument = f64::from_bits((&handle as *const *const u8) as usize as u64);
                let result = call(&symbol, &[argument]);
                assert_eq!(result.error, expected);
            }
        }
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn dynamic_array_search_type_mismatch_is_not_an_exception() {
        let data = [0_u64];
        let handle = data.as_ptr().cast::<u8>();
        let array = f64::from_bits((&handle as *const *const u8) as usize as u64);
        for (array_tag, needle_tag) in [("tagrn", "tagbool"), ("tagrb", "tagnum"), ("tagrs", "tagnum")] {
            for (operation, expected) in [("dynarrayincludes", 0.0), ("dynarrayindexof", -1.0), ("dynarraylastindexof", -1.0)] {
                let symbol = CString::new(format!("expr:a0,{array_tag},a1,{needle_tag},a2,{operation}:mismatch")).unwrap();
                let result = call(&symbol, &[array, 1.0, 0.0]);
                assert!(result.error.is_null());
                assert_eq!(result.value, expected);
            }
        }
        let invalid = CString::new("expr:a0,tagnum,a1,tagbool,a2,dynarrayincludes:invalid-receiver").unwrap();
        assert!(!call(&invalid, &[1.0, 1.0, 0.0]).error.is_null());
        let null_array = CString::new("expr:a0,tagrn,a1,tagbool,a2,dynarrayincludes:null-array").unwrap();
        assert!(!call(&null_array, &[f64::from_bits(0), 1.0, 0.0]).error.is_null());
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn array_value_preserves_an_existing_application_handle() {
        let buffer = [2_u64, 10.0_f64.to_bits(), 20.0_f64.to_bits()];
        let presence = [2_u64, 1, 1];
        let data = buffer.as_ptr().cast::<u8>();
        let mask = presence.as_ptr().cast::<u8>();
        let handle = [data, mask];
        let encoded = f64::from_bits((&handle as *const [*const u8; 2]) as usize as u64);

        assert_eq!(array_value(encoded).to_bits(), encoded.to_bits());
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn dynamic_array_result_initializes_application_presence_slot() {
        unsafe extern "C" fn allocate(size: usize, _: usize) -> *mut u8 {
            let output = unsafe { libc::malloc(size.max(16)).cast::<u8>() };
            if !output.is_null() {
                unsafe { output.write_bytes(0xa5, size.max(16)) };
            }
            output
        }

        let buffer = unsafe { libc::malloc(16).cast::<u8>() };
        assert!(!buffer.is_null());
        unsafe {
            buffer.cast::<u64>().write(1);
            buffer.add(8).cast::<f64>().write(7.0);
        }
        ARENA_ALLOC.with(|allocator| allocator.set(Some(allocate)));
        CALL_ERROR.with(|error| error.set(ptr::null()));

        let dynamic = dynamic_array_result(
            DYNAMIC_NUMBER_ARRAY_TAG,
            array_result(buffer),
        );
        let dynamic_value = dynamic_primitive(dynamic, Some(DYNAMIC_NUMBER_ARRAY_TAG)).unwrap();
        let handle = dynamic_value.payload as usize as *const *const u8;
        assert_eq!(unsafe { handle.read() }, buffer);
        assert!(unsafe { handle.add(1).read() }.is_null());

        DYNAMIC_VALUES.with(|values| values.borrow_mut().remove(&(dynamic.to_bits() as usize)));
        unsafe {
            libc::free(handle.cast_mut().cast());
            libc::free(buffer.cast());
        }
        ARENA_ALLOC.with(|allocator| allocator.set(None));
        CALL_ERROR.with(|error| error.set(ptr::null()));
    }

    /// Every untagged JIT array handle the application may receive back must be a full
    /// `{buffer, presence}` pair: `compile_jit_array_result` reuses an untagged non-null
    /// pointer as an application handle and reads the presence word. The producers are
    /// `mutable_array_handle` and `dynamic_array_result` (both 16 bytes); a one-word cell would
    /// make the application read past the allocation.
    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn mutable_array_handle_allocates_a_full_application_handle() {
        thread_local! { static REQUESTED: Cell<usize> = const { Cell::new(0) }; }
        unsafe extern "C" fn allocate(size: usize, _: usize) -> *mut u8 {
            REQUESTED.with(|requested| requested.set(size));
            let output = unsafe { libc::malloc(size).cast::<u8>() };
            if !output.is_null() {
                unsafe { output.write_bytes(0xa5, size) };
            }
            output
        }

        let buffer = unsafe { libc::malloc(16).cast::<u8>() };
        assert!(!buffer.is_null());
        unsafe {
            buffer.cast::<u64>().write(1);
            buffer.add(8).cast::<f64>().write(7.0);
        }
        ARENA_ALLOC.with(|allocator| allocator.set(Some(allocate)));
        CALL_ERROR.with(|error| error.set(ptr::null()));

        let handle = mutable_array_handle(array_result(buffer));
        assert_eq!(REQUESTED.with(Cell::get), 2 * std::mem::size_of::<*mut u8>());
        assert_eq!(handle.to_bits() & ARRAY_RESULT_TAG, 0, "a boxed handle is untagged");
        let slots = handle.to_bits() as usize as *const *const u8;
        assert_eq!(unsafe { slots.read() }, buffer.cast_const());
        assert!(unsafe { slots.add(1).read() }.is_null(), "the presence word must be initialized");
        // An untagged value is already an application handle and passes through unchanged.
        assert_eq!(mutable_array_handle(handle).to_bits(), handle.to_bits());

        unsafe {
            libc::free(slots.cast_mut().cast());
            libc::free(buffer.cast());
        }
        ARENA_ALLOC.with(|allocator| allocator.set(None));
        CALL_ERROR.with(|error| error.set(ptr::null()));
    }

    fn call(symbol: &CString, args: &[f64]) -> ThawJitResult {
        unsafe extern "C" fn allocate(size: usize, _: usize) -> *mut u8 {
            unsafe { libc::malloc(size).cast() }
        }
        unsafe extern "C" fn format_number_string(_: f64) -> *const c_char {
            c"42".as_ptr()
        }
        unsafe extern "C" fn parse_string(_: *const c_char) -> f64 {
            42.0
        }
        unsafe extern "C" fn random() -> f64 {
            0.25
        }
        unsafe extern "C" fn wall_now() -> f64 {
            1_000.0
        }
        unsafe extern "C" fn monotonic_now() -> f64 {
            10.0
        }
        unsafe extern "C" fn pid() -> f64 {
            123.0
        }
        unsafe extern "C" fn ppid() -> f64 {
            12.0
        }
        unsafe extern "C" fn parse_float(value: *const c_char) -> f64 {
            match unsafe { CStr::from_ptr(value) }.to_bytes() {
                b"  -12.5px" => -12.5,
                _ => 42.0,
            }
        }
        unsafe extern "C" fn parse_int(value: *const c_char, radix: f64) -> f64 {
            match (unsafe { CStr::from_ptr(value) }.to_bytes(), radix) {
                (b"11", 2.0) => 3.0,
                _ => 42.0,
            }
        }
        unsafe extern "C" fn format_method(
            operation: u8,
            value: f64,
            argument: f64,
        ) -> *const c_char {
            let text = match (operation, value, argument) {
                (0, 12.5, 1.0) => "12.5",
                (1, 12.5, 3.0) => "12.5",
                (2, 255.0, 16.0) => "ff",
                (3, 12.5, 1.0) => "1.3e+1",
                (3, 12.5, -1.0) => "1.25e+1",
                _ => return ptr::null(),
            };
            let output = unsafe { libc::malloc(text.len() + 1).cast::<u8>() };
            unsafe {
                ptr::copy_nonoverlapping(text.as_ptr(), output, text.len());
                output.add(text.len()).write(0);
            }
            output.cast()
        }
        unsafe extern "C" fn search_array(
            operation: u8,
            array: *const u8,
            needle: f64,
            from_index: f64,
        ) -> f64 {
            assert!(!array.is_null());
            match (operation, needle, from_index) {
                (0, 20.0, 0.0) => 1.0,
                (1, 20.0, 0.0) => 1.0,
                (6, 20.0, f64::INFINITY) => 1.0,
                _ => -1.0,
            }
        }
        unsafe extern "C" fn format_array(
            operation: u8,
            array: *const u8,
            separator: *const c_char,
        ) -> *const c_char {
            assert_eq!(operation, 0);
            assert!(!array.is_null());
            match unsafe { CStr::from_ptr(separator) }.to_bytes() {
                b"|" => c"10|20|30".as_ptr(),
                b"," => c"10,20,30".as_ptr(),
                separator => panic!("unexpected separator {separator:?}"),
            }
        }
        unsafe extern "C" fn normalize_string(
            value: *const c_char,
            form: *const c_char,
        ) -> *const c_char {
            assert_eq!(unsafe { CStr::from_ptr(value) }.to_bytes(), "é".as_bytes());
            match unsafe { CStr::from_ptr(form) }.to_bytes() {
                b"NFC" => c"é".as_ptr(),
                _ => ptr::null(),
            }
        }
        unsafe extern "C" fn split_string(
            value: *const c_char,
            separator: *const c_char,
            limit: f64,
        ) -> *mut u8 {
            assert_eq!(unsafe { CStr::from_ptr(value) }.to_bytes(), b"a,b");
            assert_eq!(unsafe { CStr::from_ptr(separator) }.to_bytes(), b",");
            assert_eq!(limit, 1.0);
            let output = unsafe { libc::malloc(16).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write(1);
                output.add(8).cast::<*const c_char>().write(c"a".as_ptr());
            }
            output
        }
        unsafe extern "C" fn convert_string(value: *const c_char) -> *mut u8 {
            assert_eq!(unsafe { CStr::from_ptr(value) }.to_bytes(), "😀".as_bytes());
            let output = unsafe { libc::malloc(16).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write(1);
                output.add(8).cast::<*const c_char>().write(c"😀".as_ptr());
            }
            output
        }
        unsafe extern "C" fn from_char_code(value: f64) -> *const c_char {
            if value == 65.0 {
                c"A".as_ptr()
            } else {
                ptr::null()
            }
        }
        unsafe extern "C" fn from_code_point(value: f64) -> *const c_char {
            if value == 0x1f600 as f64 {
                c"😀".as_ptr()
            } else {
                ptr::null()
            }
        }
        unsafe extern "C" fn slice_array(
            array: *const u8,
            element_width: usize,
            start: f64,
            end: f64,
        ) -> *mut u8 {
            assert!(!array.is_null());
            assert_eq!(element_width, 8);
            assert_eq!((start, end), (1.0, 2.0));
            let output = unsafe { libc::malloc(16).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write(1);
                output.add(8).cast::<f64>().write(20.0);
            }
            output
        }
        unsafe extern "C" fn reverse_array(array: *const u8, element_width: usize) -> *mut u8 {
            assert!(!array.is_null());
            assert_eq!(element_width, 8);
            let output = unsafe { libc::malloc(32).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write(3);
                for (index, value) in [30.0_f64, 20.0, 10.0].into_iter().enumerate() {
                    output.add(8 + index * 8).cast::<f64>().write(value);
                }
            }
            output
        }
        unsafe extern "C" fn reverse_array_in_place(
            array: *mut u8,
            element_width: usize,
        ) -> *mut u8 {
            assert!(!array.is_null());
            assert_eq!(element_width, 8);
            array
        }
        unsafe extern "C" fn concatenate_arrays(
            left: *const u8,
            right: *const u8,
            element_width: usize,
        ) -> *mut u8 {
            assert!(!left.is_null() && !right.is_null());
            assert_eq!(element_width, 8);
            let left_len = unsafe { left.cast::<u64>().read() } as usize;
            let right_len = unsafe { right.cast::<u64>().read() } as usize;
            let output = unsafe { libc::malloc(8 + (left_len + right_len) * 8).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write((left_len + right_len) as u64);
                std::ptr::copy_nonoverlapping(left.add(8), output.add(8), left_len * 8);
                std::ptr::copy_nonoverlapping(
                    right.add(8),
                    output.add(8 + left_len * 8),
                    right_len * 8,
                );
            }
            output
        }
        unsafe extern "C" fn append_array_value(
            operation: u8,
            array: *const u8,
            value: f64,
        ) -> *mut u8 {
            assert_eq!(operation, 0);
            let length = unsafe { array.cast::<u64>().read() } as usize;
            let output = unsafe { libc::malloc(8 + (length + 1) * 8).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write((length + 1) as u64);
                std::ptr::copy_nonoverlapping(array.add(8), output.add(8), length * 8);
                output.add(8 + length * 8).cast::<f64>().write(value);
            }
            output
        }
        unsafe extern "C" fn sort_array(operation: u8, array: *const u8) -> *mut u8 {
            assert_eq!(operation, 0);
            assert!(!array.is_null());
            let output = unsafe { libc::malloc(32).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write(3);
                for (index, value) in [10.0_f64, 20.0, 30.0].into_iter().enumerate() {
                    output.add(8 + index * 8).cast::<f64>().write(value);
                }
            }
            output
        }
        unsafe extern "C" fn sort_array_in_place(operation: u8, array: *mut u8) -> *mut u8 {
            assert_eq!(operation, 0);
            assert!(!array.is_null());
            array
        }
        unsafe extern "C" fn fill_array_in_place(
            operation: u8,
            array: *mut u8,
            value: f64,
            start: f64,
            end: f64,
        ) -> *mut u8 {
            assert_eq!((operation, value, start, end), (0, 20.0, 1.0, 2.0));
            assert!(!array.is_null());
            array
        }
        unsafe extern "C" fn copy_array_within(
            array: *mut u8,
            element_width: usize,
            target: f64,
            start: f64,
            end: f64,
        ) -> *mut u8 {
            assert_eq!((element_width, target, start, end), (8, 0.0, 1.0, 2.0));
            assert!(!array.is_null());
            array
        }
        unsafe extern "C" fn push_array_value(
            operation: u8,
            array: *mut *mut u8,
            value: f64,
        ) -> f64 {
            assert_eq!((operation, value), (0, 20.0));
            assert!(!array.is_null());
            4.0
        }
        unsafe extern "C" fn remove_array_value(
            operation: u8,
            array: *mut *mut u8,
            out_value: *mut f64,
        ) -> i8 {
            assert_eq!(operation, 0);
            assert!(!array.is_null() && !out_value.is_null());
            unsafe { out_value.write(20.0) };
            1
        }
        /// Host dictionary queries: only operation 12 (create an empty dictionary) is provided,
        /// enough for the dictionary-tag probes; everything else reports an unsupported query.
        unsafe extern "C" fn dictionary_query(
            operation: u8,
            _object: *mut libc::c_void,
            _key: *const c_char,
            error: *mut *const c_char,
        ) -> f64 {
            if operation == 12 {
                return f64::from_bits(unsafe { libc::malloc(16) } as usize as u64);
            }
            unsafe { error.write(c"invalid JIT symbol".as_ptr()) };
            0.0
        }
        unsafe extern "C" fn replace_array(
            operation: u8,
            array: *const u8,
            index: f64,
            value: f64,
        ) -> *mut u8 {
            assert_eq!((operation, index, value), (0, 1.0, 99.0));
            assert!(!array.is_null());
            let output = unsafe { libc::malloc(32).cast::<u8>() };
            unsafe {
                output.cast::<u64>().write(3);
                for (index, value) in [10.0_f64, 99.0, 30.0].into_iter().enumerate() {
                    output.add(8 + index * 8).cast::<f64>().write(value);
                }
            }
            output
        }
        unsafe {
            thaw_jit_call_f64(
                symbol.as_ptr(),
                args.as_ptr(),
                args.len(),
                Some(allocate),
                Some(format_number_string),
                Some(parse_string),
                Some(parse_float),
                Some(parse_int),
                Some(format_method),
                Some(search_array),
                Some(format_array),
                Some(normalize_string),
                Some(split_string),
                Some(slice_array),
                Some(concatenate_arrays),
                Some(append_array_value),
                Some(reverse_array),
                Some(sort_array),
                Some(reverse_array_in_place),
                Some(sort_array_in_place),
                Some(fill_array_in_place),
                Some(copy_array_within),
                Some(push_array_value),
                Some(push_array_value),
                Some(remove_array_value),
                None,
                None,
                Some(replace_array),
                Some(random),
                Some(wall_now),
                Some(monotonic_now),
                Some(pid),
                Some(ppid),
                Some(convert_string),
                Some(from_char_code),
                Some(from_code_point),
                None,
                None,
                Some(dictionary_query),
                None,
            )
        }
    }

    #[test]
    fn carries_tagged_number_and_string_primitives_in_one_jit_slot() {
        let boxed_number = CString::new("expr:a0,tagnum:boxed-number").unwrap();
        let boxed = call(&boxed_number, &[20.0]);
        assert!(boxed.error.is_null());
        let boxed = unsafe { &*(boxed.value.to_bits() as usize as *const DynamicPrimitive) };
        assert_eq!(
            (boxed.tag, f64::from_bits(boxed.payload)),
            (DYNAMIC_NUMBER_TAG, 20.0)
        );

        let number_tag = CString::new("expr:a0,tagnum,tagkind:number-tag").unwrap();
        let result = call(&number_tag, &[20.0]);
        assert!(
            result.error.is_null(),
            "{}",
            unsafe { CStr::from_ptr(result.error) }.to_string_lossy()
        );
        assert_eq!(result.value, DYNAMIC_NUMBER_TAG as f64);

        for (symbol, expected) in [
            ("expr:a0,tagnum,typeofdynamic:number-type", "number"),
            ("expr:t78,tagstr,typeofdynamic:string-type", "string"),
            ("expr:b0,tagbool,typeofdynamic:boolean-type", "boolean"),
        ] {
            let result = call(&CString::new(symbol).unwrap(), &[20.0]);
            assert!(result.error.is_null(), "{symbol}");
            assert_eq!(
                unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                    .to_str()
                    .unwrap(),
                expected
            );
        }

        let number = CString::new("expr:a0,tagnum,untagnum:number").unwrap();
        let result = call(&number, &[20.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 20.0);

        let string = CString::new("expr:t68656c6c6f,tagstr,untagstr:string").unwrap();
        let result = call(&string, &[]);
        assert!(result.error.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char).to_bytes() },
            b"hello"
        );
        let boolean = CString::new("expr:b0,tagbool,notnum,notstr,untagbool:boolean").unwrap();
        let result = call(&boolean, &[1.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);

        let dynamic_argument = CString::new("expr:u0nbs,untagbool:dynamic-argument").unwrap();
        let result = call(&dynamic_argument, &[3.0, f64::from_bits(1)]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);
        for tag in DYNAMIC_NUMBER_ARRAY_TAG..=DYNAMIC_STRING_DICTIONARY_TAG {
            let result = call(
                &CString::new("expr:u0NBSD,typeofdynamic:aggregate-type").unwrap(),
                &[tag as f64, 0.0],
            );
            assert!(result.error.is_null());
            assert_eq!(
                unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                    .to_str()
                    .unwrap(),
                "object"
            );
        }
        for (symbol, expected) in [
            (
                "expr:arrayempty,tagrn,tagkind:number-array-tag",
                DYNAMIC_NUMBER_ARRAY_TAG,
            ),
            (
                "expr:arrayempty,tagrb,tagkind:boolean-array-tag",
                DYNAMIC_BOOLEAN_ARRAY_TAG,
            ),
            (
                "expr:arrayempty,tagrs,tagkind:string-array-tag",
                DYNAMIC_STRING_ARRAY_TAG,
            ),
            (
                "expr:dnempty,tagdn,tagkind:number-dictionary-tag",
                DYNAMIC_NUMBER_DICTIONARY_TAG,
            ),
            (
                "expr:dbempty,tagdb,tagkind:boolean-dictionary-tag",
                DYNAMIC_BOOLEAN_DICTIONARY_TAG,
            ),
            (
                "expr:dsempty,tagds,tagkind:string-dictionary-tag",
                DYNAMIC_STRING_DICTIONARY_TAG,
            ),
        ] {
            let result = call(&CString::new(symbol).unwrap(), &[]);
            assert!(result.error.is_null(), "{symbol}");
            assert_eq!(result.value, expected as f64, "{symbol}");
        }

        for (symbol, expected) in [
            ("expr:c0000000000000000,tagnum,dynbool:false-number", 0.0),
            ("expr:c7ff8000000000000,tagnum,dynbool:nan", 0.0),
            ("expr:c3ff0000000000000,tagnum,dynbool:true-number", 1.0),
            ("expr:t,tagstr,dynbool:false-string", 0.0),
            ("expr:t78,tagstr,dynbool:true-string", 1.0),
            ("expr:c0000000000000000,tagbool,dynbool:false-boolean", 0.0),
            ("expr:c3ff0000000000000,tagbool,dynbool:true-boolean", 1.0),
        ] {
            let result = call(&CString::new(symbol).unwrap(), &[]);
            assert!(result.error.is_null(), "{symbol}");
            assert_eq!(result.value, expected, "{symbol}");
        }

        let result = call(
            &CString::new("expr:t3432,tagstr,dynnum:dynamic-number").unwrap(),
            &[],
        );
        assert!(result.error.is_null());
        assert_eq!(result.value, 42.0);
        let result = call(
            &CString::new("expr:c4000000000000000,tagnum,dynstr:dynamic-string").unwrap(),
            &[],
        );
        assert!(result.error.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                .to_str()
                .unwrap(),
            "42"
        );

        let result = call(
            &CString::new("expr:t61,tagstr,t62,tagstr,dynadd,untagstr:dynamic-string-add").unwrap(),
            &[],
        );
        assert!(result.error.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                .to_str()
                .unwrap(),
            "ab"
        );
        for (symbol, expected) in [
            (
                "expr:c4045000000000000,tagnum,t3432,tagstr,dyneq:loose-equal",
                1.0,
            ),
            (
                "expr:c4045000000000000,tagnum,t3432,tagstr,dynlte:less-equal",
                1.0,
            ),
            (
                "expr:c4045000000000000,tagnum,t3432,tagstr,dyngt:greater",
                0.0,
            ),
            (
                "expr:c4045000000000000,tagnum,t3432,tagstr,dyngte:greater-equal",
                1.0,
            ),
            (
                "expr:c4045000000000000,tagnum,t3432,tagstr,dynne:not-equal",
                0.0,
            ),
            (
                "expr:c4000000000000000,tagnum,t32,tagstr,dynseq:strict-equal",
                0.0,
            ),
            (
                "expr:c4000000000000000,tagnum,t32,tagstr,dynsne:strict-not-equal",
                1.0,
            ),
            ("expr:t61,tagstr,t62,tagstr,dynlt:string-less", 1.0),
            (
                "expr:c3ff0000000000000,tagbool,c3ff0000000000000,tagnum,dyneq:boolean-number",
                1.0,
            ),
        ] {
            let result = call(&CString::new(symbol).unwrap(), &[]);
            assert!(result.error.is_null(), "{symbol}");
            assert_eq!(result.value, expected, "{symbol}");
        }

        let mismatch = CString::new("expr:t68656c6c6f,tagstr,untagnum:mismatch").unwrap();
        assert!(!call(&mismatch, &[]).error.is_null());

        let malformed = CString::new("expr:a0,untagnum:malformed").unwrap();
        assert!(!call(&malformed, &[42.0]).error.is_null());
    }

    #[test]
    fn short_circuit_skips_unselected_native_calls() {
        let one = format!("c{:016x}", 1.0f64.to_bits());
        let zero = format!("c{:016x}", 0.0f64.to_bits());
        let invalid_digits = format!("c{:016x}", 101.0f64.to_bits());
        let selected = CString::new(format!(
            "expr:{one},dup,asbool,||,{one},{invalid_digits},tofixed,end:short-or"
        ))
        .unwrap();
        let result = call(&selected, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);

        let rejected = CString::new(format!(
            "expr:{zero},dup,asbool,||,{one},{invalid_digits},tofixed,end:run-or"
        ))
        .unwrap();
        assert!(!call(&rejected, &[]).error.is_null());

        let consequent = CString::new(format!(
            "expr:{one},if,{one},else,{one},{invalid_digits},tofixed,end:conditional-true"
        ))
        .unwrap();
        let result = call(&consequent, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);

        let alternate = CString::new(format!(
            "expr:{zero},if,{one},{invalid_digits},tofixed,else,{one},end:conditional-false"
        ))
        .unwrap();
        let result = call(&alternate, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);

        let two = format!("c{:016x}", 2.0f64.to_bits());
        let three = format!("c{:016x}", 3.0f64.to_bits());
        let four = format!("c{:016x}", 4.0f64.to_bits());
        for (condition, expected) in [(&one, 3.0), (&zero, 7.0)] {
            let multiple = CString::new(format!(
                "expr:{condition},if,{one},{two},else,{three},{four},end,+:conditional-multiple"
            ))
            .unwrap();
            let result = call(&multiple, &[]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }

        let five = format!("c{:016x}", 5.0f64.to_bits());
        let ten = format!("c{:016x}", 10.0f64.to_bits());
        let twenty = format!("c{:016x}", 20.0f64.to_bits());
        let thirty = format!("c{:016x}", 30.0f64.to_bits());
        let forty = format!("c{:016x}", 40.0f64.to_bits());
        let try_values = CString::new(format!(
            "expr:trystart,a0,asbool,if,{five},throw,{zero},else,{zero},end,drop,{zero},{ten},{twenty},catch,{thirty},{forty},tryend,+,nip:try-multiple"
        ))
        .unwrap();
        for (throws, expected) in [(0.0, 30.0), (1.0, 70.0)] {
            let result = call(&try_values, &[throws]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }

        let early_values = CString::new(format!(
            "expr:resultstart,a0,asbool,guard,{ten},{twenty},resultreturn,guardend,{thirty},{forty},resultend,+:early-multiple"
        ))
        .unwrap();
        for (early, expected) in [(0.0, 70.0), (1.0, 30.0)] {
            let result = call(&early_values, &[early]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }

        let nested_loop_values = CString::new(format!(
            "expr:{zero},resultstart,{zero},loop,ln1,{one},<,while,a0,asbool,guard,{ten},{twenty},resultreturn2,guardend,looptail,ln1,{one},+,setl1,loopend,drop,{thirty},{forty},resultend,+,nip:nested-loop-early-multiple"
        ))
        .unwrap();
        for (early, expected) in [(0.0, 70.0), (1.0, 30.0)] {
            let result = call(&nested_loop_values, &[early]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }

        let outer_break = CString::new(format!(
            "expr:{zero},loop,{one},asbool,while,loop,{one},asbool,while,break1,looptail,loopend,looptail,loopend,ln0,nip:outer-break"
        ))
        .unwrap();
        let result = call(&outer_break, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 0.0);

        let outer_continue = CString::new(format!(
            "expr:{zero},loop,ln0,{two},<,while,loop,{one},asbool,while,ln0,{one},+,setl0,continue1,looptail,loopend,looptail,loopend,ln0,nip:outer-continue"
        ))
        .unwrap();
        let result = call(&outer_continue, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 2.0);

        let nested_switch_values = CString::new(format!(
            "expr:{zero},resultstart,a0,switch,case,dup,{five},==,casebody,{ten},{twenty},resultreturn2,default,switchbreak,switchend,{thirty},{forty},resultend,+,nip:nested-switch-early-multiple"
        ))
        .unwrap();
        for (value, expected) in [(1.0, 70.0), (5.0, 30.0)] {
            let result = call(&nested_switch_values, &[value]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }

        for (name, clauses, cases) in [
            ("default-first", format!("default,ln0,{ten},+,setl0,case,dup,{one},==,casebody,ln0,{twenty},+,setl0,switchbreak"), vec![(1.0, 20.0), (2.0, 30.0)]),
            ("default-first-break", format!("default,ln0,{ten},+,setl0,switchbreak,case,dup,{one},==,casebody,ln0,{twenty},+,setl0,switchbreak"), vec![(1.0, 20.0), (2.0, 10.0)]),
            ("default-middle", format!("case,dup,{one},==,casebody,ln0,{ten},+,setl0,default,ln0,{twenty},+,setl0,case,dup,{two},==,casebody,ln0,{forty},+,setl0,switchbreak"), vec![(1.0, 70.0), (2.0, 40.0), (3.0, 60.0)]),
            ("default-last", format!("case,dup,{one},==,casebody,ln0,{ten},+,setl0,default,ln0,{twenty},+,setl0"), vec![(1.0, 30.0), (2.0, 20.0)]),
        ] {
            let symbol = CString::new(format!("expr:{zero},a0,switch,{clauses},switchend,ln0,nip:{name}")).unwrap();
            for (value, expected) in cases {
                let result = call(&symbol, &[value]);
                assert!(result.error.is_null());
                assert_eq!(result.value, expected, "{name}: {value}");
            }
        }

        let optional_present = CString::new(format!(
            "expr:{one},if,{one},else,absentn,end:optional-present"
        ))
        .unwrap();
        assert!(call(&optional_present, &[]).error.is_null());
        let optional_absent = CString::new(format!(
            "expr:{zero},if,{one},else,absentn,end:optional-absent"
        ))
        .unwrap();
        assert_eq!(call(&optional_absent, &[]).error, ABSENT_STATUS);

        let present_coalesce = CString::new(format!(
            "expr:{one},ifpresent,else,{one},{invalid_digits},tofixed,end:present-coalesce"
        ))
        .unwrap();
        let result = call(&present_coalesce, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);
        let absent_coalesce = CString::new(format!(
            "expr:absentn,ifpresent,else,{one},end:absent-coalesce"
        ))
        .unwrap();
        let result = call(&absent_coalesce, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);
    }

    #[test]
    fn recursively_calls_the_compiled_expression() {
        let factorial = CString::new(
            "expr:a0,c3ff0000000000000,<=,if,c3ff0000000000000,else,a0,a0,c3ff0000000000000,-,recurn1,*,end:factorial",
        )
        .unwrap();
        let result = call(&factorial, &[6.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 720.0);

        let gcd =
            CString::new("expr:a1,c0000000000000000,==,if,a0,else,a1,a0,a1,%,recurn2,end:gcd")
                .unwrap();
        let result = call(&gcd, &[1071.0, 462.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 21.0);
    }

    #[cfg(all(target_arch = "x86_64", target_family = "unix"))]
    #[test]
    fn specializes_numeric_operations_and_reuses_code() {
        for (symbol, expected) in [
            ("add:test", 42.0),
            ("sub:test", 0.0),
            ("mul:test", 441.0),
            ("div:test", 1.0),
        ] {
            let symbol = CString::new(symbol).unwrap();
            let result = call(&symbol, &[21.0, 21.0]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
            let repeated = call(&symbol, &[20.0, 22.0]);
            assert!(repeated.error.is_null());
        }

        let symbol = CString::new("expr:x,y,+,c4000000000000000,*:compound").unwrap();
        let result = call(&symbol, &[19.0, 2.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 42.0);

        let symbol = CString::new("expr:a0,a1,+,a2,+:three_args").unwrap();
        let result = call(&symbol, &[10.0, 11.0, 21.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 42.0);
        assert!(!call(&symbol, &[10.0, 11.0]).error.is_null());

        let symbol =
            CString::new("expr:x,y,<,c4045000000000000,cc000000000000000,?:conditional").unwrap();
        let comparison = CString::new("expr:x,y,<:comparison").unwrap();
        assert_eq!(call(&comparison, &[2.0, 3.0]).value, 1.0);
        assert_eq!(call(&symbol, &[2.0, 3.0]).value, 42.0);
        assert_eq!(call(&symbol, &[3.0, 2.0]).value, -2.0);

        for (operator, expected) in [("<", 0.0), ("==", 0.0), ("!=", 1.0)] {
            let symbol = CString::new(format!("expr:x,y,{operator}:nan")).unwrap();
            let result = call(&symbol, &[f64::NAN, 1.0]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }

        let symbol =
            CString::new("expr:x,c4045000000000000,cc000000000000000,?:truthiness").unwrap();
        assert_eq!(call(&symbol, &[-0.0]).value, -2.0);
        assert_eq!(call(&symbol, &[f64::NAN]).value, -2.0);

        let symbol = CString::new("expr:a0,neg:negate").unwrap();
        assert_eq!(call(&symbol, &[42.0]).value, -42.0);
        assert_eq!(call(&symbol, &[-0.0]).value.to_bits(), 0.0f64.to_bits());

        let symbol = CString::new("expr:c4045000000000000:constant").unwrap();
        assert_eq!(call(&symbol, &[]).value, 42.0);

        let symbol = CString::new("expr:a0,a1,%:remainder").unwrap();
        assert_eq!(call(&symbol, &[5.5, 2.0]).value, 1.5);
        assert_eq!(call(&symbol, &[-5.5, 2.0]).value, -1.5);
        assert!(call(&symbol, &[f64::INFINITY, 2.0]).value.is_nan());

        let symbol = CString::new("expr:a0,abs:absolute").unwrap();
        assert_eq!(call(&symbol, &[-42.0]).value, 42.0);
        assert_eq!(call(&symbol, &[-0.0]).value.to_bits(), 0.0f64.to_bits());
        assert!(call(&symbol, &[f64::NAN]).value.is_nan());

        let minimum = CString::new("expr:a0,a1,min:minimum").unwrap();
        let maximum = CString::new("expr:a0,a1,max:maximum").unwrap();
        assert_eq!(call(&minimum, &[42.0, 43.0]).value, 42.0);
        assert_eq!(call(&maximum, &[41.0, 42.0]).value, 42.0);
        assert!(call(&minimum, &[f64::NAN, 42.0]).value.is_nan());
        assert!(call(&maximum, &[42.0, f64::NAN]).value.is_nan());
        assert_eq!(
            call(&minimum, &[0.0, -0.0]).value.to_bits(),
            (-0.0f64).to_bits()
        );
        assert_eq!(
            call(&maximum, &[-0.0, 0.0]).value.to_bits(),
            0.0f64.to_bits()
        );

        for (operation, input, expected) in [
            ("floor", -1.2, -2.0),
            ("ceil", -1.2, -1.0),
            ("trunc", -1.2, -1.0),
            ("round", -1.5, -1.0),
            ("sqrt", 9.0, 3.0),
        ] {
            let symbol = CString::new(format!("expr:a0,{operation}:{operation}")).unwrap();
            assert_eq!(call(&symbol, &[input]).value, expected);
        }
        let round = CString::new("expr:a0,round:round_zero").unwrap();
        assert_eq!(call(&round, &[-0.5]).value.to_bits(), (-0.0f64).to_bits());
        let square_root = CString::new("expr:a0,sqrt:sqrt_nan").unwrap();
        assert!(call(&square_root, &[-1.0]).value.is_nan());

        for (operation, input, expected) in [
            ("acos", 1.0, 0.0),
            ("acosh", 1.0, 0.0),
            ("asin", 0.0, 0.0),
            ("asinh", 0.0, 0.0),
            ("atan", 0.0, 0.0),
            ("atanh", 0.0, 0.0),
            ("cbrt", 8.0, 2.0),
            ("cos", 0.0, 1.0),
            ("cosh", 0.0, 1.0),
            ("exp", 0.0, 1.0),
            ("expm1", 0.0, 0.0),
            ("log", 1.0, 0.0),
            ("log1p", 0.0, 0.0),
            ("log2", 8.0, 3.0),
            ("log10", 100.0, 2.0),
            ("sign", -8.0, -1.0),
            ("sin", 0.0, 0.0),
            ("sinh", 0.0, 0.0),
            ("tan", 0.0, 0.0),
            ("tanh", 0.0, 0.0),
        ] {
            let symbol = CString::new(format!("expr:a0,{operation}:{operation}")).unwrap();
            let result = call(&symbol, &[input]);
            assert!(result.error.is_null());
            assert!((result.value - expected).abs() < 1e-12);
        }
        let sign = CString::new("expr:a0,sign:sign_special").unwrap();
        assert_eq!(call(&sign, &[-0.0]).value.to_bits(), (-0.0f64).to_bits());
        assert!(call(&sign, &[f64::NAN]).value.is_nan());
        let atan2 = CString::new("expr:a0,a1,atan2:atan2").unwrap();
        assert!((call(&atan2, &[1.0, 1.0]).value - std::f64::consts::FRAC_PI_4).abs() < 1e-12);
        let hypot = CString::new("expr:a0,a1,hypot:hypot").unwrap();
        assert_eq!(call(&hypot, &[3.0, 4.0]).value, 5.0);
        let nested_unary = CString::new("expr:a0,a1,sin,+:nested_unary").unwrap();
        assert!((call(&nested_unary, &[2.0, 1.0]).value - (2.0 + 1.0f64.sin())).abs() < 1e-12);
        let nested_binary = CString::new("expr:a0,a1,a2,hypot,+:nested_binary").unwrap();
        assert_eq!(call(&nested_binary, &[7.0, 3.0, 4.0]).value, 12.0);
        let clz32 = CString::new("expr:a0,clz32:clz32").unwrap();
        assert_eq!(call(&clz32, &[0.0]).value, 32.0);
        assert_eq!(call(&clz32, &[1.0]).value, 31.0);
        assert_eq!(call(&clz32, &[-1.0]).value, 0.0);
        let fround = CString::new("expr:a0,fround:fround").unwrap();
        assert_eq!(call(&fround, &[1.337]).value, 1.337f64 as f32 as f64);
        assert_eq!(call(&fround, &[-0.0]).value.to_bits(), (-0.0f64).to_bits());
        let imul = CString::new("expr:a0,a1,imul:imul").unwrap();
        assert_eq!(call(&imul, &[4_294_967_295.0, 5.0]).value, -5.0);
        let text = CString::new("a😀").unwrap();
        let text_argument = f64::from_bits(text.as_ptr() as usize as u64);
        let string_length = CString::new("expr:s0,strlen:string_length").unwrap();
        assert_eq!(call(&string_length, &[text_argument]).value, 3.0);
        for (operation, index, expected) in [
            ("charcodeat", 0.0, 97.0),
            ("charcodeat", 1.0, 55_357.0),
            ("charcodeat", 2.0, 56_832.0),
            ("charcodeat", -1.0, f64::NAN),
        ] {
            let character = CString::new(format!("expr:s0,a1,{operation}:{operation}")).unwrap();
            let actual = call(&character, &[text_argument, index]).value;
            if expected.is_nan() {
                assert!(actual.is_nan());
            } else {
                assert_eq!(actual, expected);
            }
        }
        // `charAt` returns the single UTF-16 unit; a lone surrogate stays WTF-8 (ED A0 BD for
        // U+D83D) instead of being replaced, so compare raw bytes rather than valid UTF-8.
        for (index, expected) in [
            (0.0, &b"a"[..]),
            (1.0, &[0xED, 0xA0, 0xBD][..]),
            (-1.0, &b""[..]),
        ] {
            let character = CString::new("expr:s0,a1,charat:charat").unwrap();
            let result = call(&character, &[text_argument, index]);
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(unsafe { CStr::from_ptr(result) }.to_bytes(), expected);
            unsafe { libc::free(result.cast()) };
        }
        let at = CString::new("expr:s0,a1,at:at").unwrap();
        let result = call(&at, &[text_argument, -1.0]);
        assert!(result.error.is_null());
        let value = result.value.to_bits() as usize as *mut c_char;
        // `at(-1)` is the last UTF-16 unit, a lone low surrogate: WTF-8 ED B8 80 (U+DE00).
        assert_eq!(unsafe { CStr::from_ptr(value) }.to_bytes(), &[0xED, 0xB8, 0x80]);
        unsafe { libc::free(value.cast()) };
        assert_eq!(call(&at, &[text_argument, 3.0]).error, ABSENT_STATUS);
        let code_point = CString::new("expr:s0,a1,codepointat:codepointat").unwrap();
        let result = call(&code_point, &[text_argument, 1.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 128_512.0);
        assert_eq!(
            call(&code_point, &[text_argument, 3.0]).error,
            ABSENT_STATUS
        );
        let supplementary = CString::new("𐀀").unwrap();
        let bmp = CString::new("\u{e000}").unwrap();
        let string_less =
            CString::new("expr:s0,s1,strcmp,c0000000000000000,<:string_utf16_comparison").unwrap();
        assert_eq!(
            call(
                &string_less,
                &[
                    f64::from_bits(supplementary.as_ptr() as usize as u64),
                    f64::from_bits(bmp.as_ptr() as usize as u64),
                ],
            )
            .value,
            1.0
        );
        let value = CString::new("prefix").unwrap();
        for (operation, search, expected) in [
            ("startswith", "pre", 1.0),
            ("endswith", "fix", 1.0),
            ("includes", "ref", 1.0),
            ("includes", "xyz", 0.0),
        ] {
            let search = CString::new(search).unwrap();
            let predicate = CString::new(format!("expr:s0,s1,{operation}:{operation}")).unwrap();
            assert_eq!(
                call(
                    &predicate,
                    &[
                        f64::from_bits(value.as_ptr() as usize as u64),
                        f64::from_bits(search.as_ptr() as usize as u64),
                    ],
                )
                .value,
                expected
            );
        }
        let positioned = CString::new("😀abc😀").unwrap();
        for (operation, search, position, expected) in [
            ("startswith2", "abc", 2.0, 1.0),
            ("endswith2", "😀", 7.0, 1.0),
            ("includes2", "😀", 1.0, 1.0),
            ("indexof2", "😀", 1.0, 5.0),
            ("lastindexof2", "😀", 4.0, 0.0),
            ("lastindexof2", "😀", f64::NAN, 5.0),
            ("lastindexof2", "", f64::NAN, 7.0),
            ("lastindexof2", "😀", f64::NEG_INFINITY, 0.0),
            ("indexof2", "😀", f64::NAN, 0.0),
            ("startswith2", "😀", f64::NAN, 1.0),
            ("endswith2", "😀", f64::NAN, 0.0),
            ("indexof2", "", f64::INFINITY, 7.0),
        ] {
            let search = CString::new(search).unwrap();
            let search_at = CString::new(format!("expr:s0,s1,a2,{operation}:{operation}")).unwrap();
            assert_eq!(
                call(
                    &search_at,
                    &[
                        f64::from_bits(positioned.as_ptr() as usize as u64),
                        f64::from_bits(search.as_ptr() as usize as u64),
                        position,
                    ],
                )
                .value,
                expected
            );
        }
        let indexed = CString::new("😀a😀").unwrap();
        let emoji = CString::new("😀").unwrap();
        for (operation, expected) in [("indexof", 0.0), ("lastindexof", 3.0)] {
            let index = CString::new(format!("expr:s0,s1,{operation}:{operation}")).unwrap();
            assert_eq!(
                call(
                    &index,
                    &[
                        f64::from_bits(indexed.as_ptr() as usize as u64),
                        f64::from_bits(emoji.as_ptr() as usize as u64),
                    ],
                )
                .value,
                expected
            );
        }
        for (operation, expected) in [("tolowercase", "straße"), ("touppercase", "STRASSE")] {
            let input = CString::new("Straße").unwrap();
            let convert = CString::new(format!("expr:s0,{operation}:{operation}")).unwrap();
            let result = call(&convert, &[f64::from_bits(input.as_ptr() as usize as u64)]);
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        let well_formed = CString::new("expr:s0,iswellformed:iswellformed").unwrap();
        assert_eq!(call(&well_formed, &[text_argument]).value, 1.0);
        let preserve = CString::new("expr:s0,towellformed:towellformed").unwrap();
        assert_eq!(call(&preserve, &[text_argument]).value, text_argument);
        let whitespace = CString::new("\u{feff}  value\u{3000}").unwrap();
        for (operation, expected) in [
            ("trim", "value"),
            ("trimstart", "value\u{3000}"),
            ("trimend", "\u{feff}  value"),
        ] {
            let trim = CString::new(format!("expr:s0,{operation}:{operation}")).unwrap();
            let result = call(
                &trim,
                &[f64::from_bits(whitespace.as_ptr() as usize as u64)],
            );
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        let repeated = CString::new("ab").unwrap();
        let repeat = CString::new("expr:s0,a1,repeat:repeat").unwrap();
        let result = call(
            &repeat,
            &[f64::from_bits(repeated.as_ptr() as usize as u64), 2.9],
        );
        let result = result.value.to_bits() as usize as *mut c_char;
        assert_eq!(unsafe { CStr::from_ptr(result) }.to_str().unwrap(), "abab");
        unsafe { libc::free(result.cast()) };
        assert!(!call(
            &repeat,
            &[f64::from_bits(repeated.as_ptr() as usize as u64), -1.0],
        )
        .error
        .is_null());
        for count in [-0.5, -0.0, 0.0, f64::NAN] {
            let output = call(&repeat, &[f64::from_bits(repeated.as_ptr() as usize as u64), count]);
            assert!(output.error.is_null());
            let output = output.value.to_bits() as usize as *mut c_char;
            assert_eq!(unsafe { CStr::from_ptr(output) }.to_bytes(), b"");
            unsafe { libc::free(output.cast()) };
        }
        for count in [-1.5, f64::NEG_INFINITY, f64::INFINITY] {
            assert!(!call(&repeat, &[f64::from_bits(repeated.as_ptr() as usize as u64), count]).error.is_null());
        }
        let lone = CString::new(vec![0xed, 0xa0, 0x80]).unwrap();
        let output = call(&repeat, &[f64::from_bits(lone.as_ptr() as usize as u64), 2.0]);
        assert!(output.error.is_null());
        let output = output.value.to_bits() as usize as *mut c_char;
        assert_eq!(unsafe { CStr::from_ptr(output) }.to_bytes(), &[0xed, 0xa0, 0x80, 0xed, 0xa0, 0x80]);
        unsafe { libc::free(output.cast()) };
        let raw_case = CString::new(vec![0xed, 0xa0, 0x80, b'A', 0xc3, 0x9f, 0xed, 0xb0, 0x80]).unwrap();
        for (operation, expected) in [
            ("tolowercase", &[0xed, 0xa0, 0x80, b'a', 0xc3, 0x9f, 0xed, 0xb0, 0x80][..]),
            ("touppercase", &[0xed, 0xa0, 0x80, b'A', b'S', b'S', 0xed, 0xb0, 0x80][..]),
        ] {
            let symbol = CString::new(format!("expr:s0,{operation}:{operation}")).unwrap();
            let result = call(&symbol, &[f64::from_bits(raw_case.as_ptr() as usize as u64)]);
            assert!(result.error.is_null());
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(unsafe { CStr::from_ptr(result) }.to_bytes(), expected);
            unsafe { libc::free(result.cast()) };
        }
        let sliced = CString::new("😀abcd").unwrap();
        for (operation, start, expected) in [
            ("slice", -2.0, "cd"),
            ("slice", 2.0, "abcd"),
            ("substring", -2.0, "😀abcd"),
            ("substring", 4.9, "cd"),
        ] {
            let suffix = CString::new(format!("expr:s0,a1,{operation}:{operation}")).unwrap();
            let result = call(
                &suffix,
                &[f64::from_bits(sliced.as_ptr() as usize as u64), start],
            );
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        for (operation, start, end, expected) in [
            ("slice2", -4.0, -1.0, "abc"),
            ("slice2", 5.0, 2.0, ""),
            ("substring2", 5.0, 2.0, "abc"),
            ("substring2", f64::NAN, 2.9, "😀"),
        ] {
            let range = CString::new(format!("expr:s0,a1,a2,{operation}:{operation}")).unwrap();
            let result = call(
                &range,
                &[f64::from_bits(sliced.as_ptr() as usize as u64), start, end],
            );
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        // UTF-16 ranges may split a surrogate pair and must preserve lone units.
        for (operation, start, end, expected) in [
            ("slice2", 0.0, 1.0, &[0xed, 0xa0, 0xbd][..]),
            ("substring2", 1.0, 2.0, &[0xed, 0xb8, 0x80][..]),
        ] {
            let range = CString::new(format!("expr:s0,a1,a2,{operation}:{operation}")).unwrap();
            let result = call(&range, &[f64::from_bits(sliced.as_ptr() as usize as u64), start, end]);
            assert!(result.error.is_null());
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(unsafe { CStr::from_ptr(result) }.to_bytes(), expected);
            unsafe { libc::free(result.cast()) };
        }
        let padded = CString::new("😀").unwrap();
        let padding = CString::new("ab").unwrap();
        for (operation, expected) in [("padstart", "a😀"), ("padend", "😀a")] {
            let pad = CString::new(format!("expr:s0,a1,s2,{operation}:{operation}")).unwrap();
            let result = call(
                &pad,
                &[
                    f64::from_bits(padded.as_ptr() as usize as u64),
                    3.0,
                    f64::from_bits(padding.as_ptr() as usize as u64),
                ],
            );
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        let replace_value = CString::new("aba").unwrap();
        for (operation, search, replacement, expected) in [
            ("replace", "a", "x", "xba"),
            ("replaceall", "a", "x", "xbx"),
            ("replaceall", "", "-", "-a-b-a-"),
            ("replace", "b", "$$:$&:$`:$'", "a$:b:a:aa"),
            ("replaceall", "a", "$&$&", "aabaa"),
        ] {
            let search = CString::new(search).unwrap();
            let replacement = CString::new(replacement).unwrap();
            let replace = CString::new(format!("expr:s0,s1,s2,{operation}:{operation}")).unwrap();
            let result = call(
                &replace,
                &[
                    f64::from_bits(replace_value.as_ptr() as usize as u64),
                    f64::from_bits(search.as_ptr() as usize as u64),
                    f64::from_bits(replacement.as_ptr() as usize as u64),
                ],
            );
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        let combined = CString::new("expr:s0,t707265,startswith,s0,t666978,endswith,s0,t707265,startswith,?,s0,t726566,includes,s0,t707265,startswith,s0,t666978,endswith,s0,t707265,startswith,?,?:combined_string_predicates").unwrap();
        assert_eq!(
            call(&combined, &[f64::from_bits(value.as_ptr() as usize as u64)]).value,
            1.0
        );
        let name = CString::new("世界").unwrap();
        let concatenate = CString::new("expr:t686920,s0,concat:concatenate").unwrap();
        let result = call(
            &concatenate,
            &[f64::from_bits(name.as_ptr() as usize as u64)],
        );
        assert!(result.error.is_null());
        let result = result.value.to_bits() as usize as *mut c_char;
        assert_eq!(
            unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
            "hi 世界"
        );
        unsafe { libc::free(result.cast()) };
        let constructors = CString::new(
            "expr:c4050400000000000,fromcharcode,c40ff600000000000,fromcodepoint,concat:constructors",
        )
        .unwrap();
        let result = call(&constructors, &[]);
        assert!(result.error.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                .to_str()
                .unwrap(),
            "A😀"
        );
        let invalid_code_point =
            CString::new("expr:c4131000000000000,fromcodepoint:invalid_code_point").unwrap();
        assert!(!call(&invalid_code_point, &[]).error.is_null());
        let argument = [f64::from_bits(name.as_ptr() as usize as u64)];
        let missing_allocator = unsafe {
            thaw_jit_call_f64(
                concatenate.as_ptr(),
                argument.as_ptr(),
                1,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
        };
        assert!(!missing_allocator.error.is_null());

        let decomposed = CString::new("é").unwrap();
        let normalize = CString::new("expr:s0,t4e4643,normalize:normalize").unwrap();
        let result = call(
            &normalize,
            &[f64::from_bits(decomposed.as_ptr() as usize as u64)],
        );
        assert!(result.error.is_null());
        assert_eq!(
            unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }.to_bytes(),
            "é".as_bytes()
        );
        let invalid = CString::new("expr:s0,t626f677573,normalize:normalize_invalid").unwrap();
        assert!(!call(
            &invalid,
            &[f64::from_bits(decomposed.as_ptr() as usize as u64)]
        )
        .error
        .is_null());
        let split_value = CString::new("a,b").unwrap();
        let split = CString::new("expr:s0,t2c,c3ff0000000000000,split:split").unwrap();
        let result = call(
            &split,
            &[f64::from_bits(split_value.as_ptr() as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 1);
        assert_eq!(
            unsafe { CStr::from_ptr(output.add(8).cast::<*const c_char>().read()) }.to_bytes(),
            b"a"
        );
        unsafe { libc::free(output.cast()) };
        let emoji = CString::new("😀").unwrap();
        let characters = CString::new("expr:s0,strarray:characters").unwrap();
        let result = call(
            &characters,
            &[f64::from_bits(emoji.as_ptr() as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 1);
        assert_eq!(
            unsafe { CStr::from_ptr(output.add(8).cast::<*const c_char>().read()) }.to_bytes(),
            "😀".as_bytes()
        );
        unsafe { libc::free(output.cast()) };
        let values = [
            3_u64,
            10.0f64.to_bits(),
            20.0f64.to_bits(),
            30.0f64.to_bits(),
        ];
        let data = values.as_ptr().cast::<u8>();
        let handle = &data as *const *const u8;
        for (operation, expected) in [("rnmin", 10.0), ("rnmax", 30.0)] {
            let symbol = CString::new(format!("expr:rn0,{operation}:array-extreme")).unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
                expected
            );
        }
        let hypot = CString::new("expr:rn0,rnhypot:array-hypot").unwrap();
        assert_eq!(
            call(&hypot, &[f64::from_bits(handle as usize as u64)]).value,
            10.0f64.hypot(20.0).hypot(30.0)
        );
        for (operation, expected, first_expected) in [
            ("add", 68.0, 60.0),
            ("sub", -52.0, -40.0),
            ("mul", 48_000.0, 6_000.0),
            ("div", 8.0 / 10.0 / 20.0 / 30.0, 10.0 / 20.0 / 30.0),
            ("rem", 8.0, 10.0),
            ("pow", f64::INFINITY, f64::INFINITY),
            ("min", 8.0, 10.0),
            ("max", 30.0, 30.0),
        ] {
            let reduce = CString::new(format!(
                "expr:rn0,c4020000000000000,rnreduce{operation}:array-reduce"
            ))
            .unwrap();
            assert_eq!(
                call(&reduce, &[f64::from_bits(handle as usize as u64)]).value,
                expected
            );
            let reduce = CString::new(format!(
                "expr:rn0,c0000000000000000,rnreduce{operation}0:array-reduce-first"
            ))
            .unwrap();
            assert_eq!(
                call(&reduce, &[f64::from_bits(handle as usize as u64)]).value,
                first_expected
            );
            let (right_expected, last_expected) = match operation {
                "add" => (68.0, 60.0),
                "sub" => (-52.0, 0.0),
                "mul" => (48_000.0, 6_000.0),
                "div" => (8.0 / 30.0 / 20.0 / 10.0, 30.0 / 20.0 / 10.0),
                "rem" => (8.0, 0.0),
                "pow" => (f64::INFINITY, power(power(30.0, 20.0), 10.0)),
                "min" => (8.0, 10.0),
                "max" => (30.0, 30.0),
                _ => unreachable!(),
            };
            for (suffix, expected) in [("", right_expected), ("0", last_expected)] {
                let initial = if suffix.is_empty() {
                    "c4020000000000000"
                } else {
                    "c0000000000000000"
                };
                let reduce = CString::new(format!(
                    "expr:rn0,{initial},rnreduceright{operation}{suffix}:array-reduce-right"
                ))
                .unwrap();
                assert_eq!(
                    call(&reduce, &[f64::from_bits(handle as usize as u64)]).value,
                    expected
                );
            }
        }
        for (operation, operand, some, every) in [
            ("lt", 25.0, true, false),
            ("lte", 30.0, true, true),
            ("gt", 25.0, true, false),
            ("gte", 10.0, true, true),
            ("eq", 20.0, true, false),
            ("ne", 20.0, true, false),
            ("eq", f64::NAN, false, false),
            ("ne", f64::NAN, true, true),
        ] {
            for (quantifier, expected) in [("some", some), ("every", every)] {
                let symbol = CString::new(format!(
                    "expr:rn0,c{:016x},rn{quantifier}{operation}:array-{quantifier}",
                    operand.to_bits()
                ))
                .unwrap();
                assert_eq!(
                    call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
                    f64::from(expected)
                );
            }
        }
        for (method, expected) in [
            ("find", 20.0),
            ("findindex", 1.0),
            ("findlast", 30.0),
            ("findlastindex", 2.0),
        ] {
            let symbol = CString::new(format!(
                "expr:rn0,c402e000000000000,rn{method}gt:array-{method}"
            ))
            .unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
                expected
            );
        }
        for method in ["find", "findlast"] {
            let symbol = CString::new(format!(
                "expr:rn0,c4058c00000000000,rn{method}eq:array-{method}-missing"
            ))
            .unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(handle as usize as u64)]).error,
                ABSENT_STATUS
            );
        }
        for method in ["findindex", "findlastindex"] {
            let symbol = CString::new(format!(
                "expr:rn0,c4058c00000000000,rn{method}eq:array-{method}-missing"
            ))
            .unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
                -1.0
            );
        }
        let filter = CString::new("expr:rn0,c402e000000000000,rnfiltergt:array-filter").unwrap();
        let result = call(&filter, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 2);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 20.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 30.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let truthy_values = [
            4_u64,
            0.0f64.to_bits(),
            f64::NAN.to_bits(),
            (-2.0f64).to_bits(),
            3.0f64.to_bits(),
        ];
        let truthy_data = truthy_values.as_ptr().cast::<u8>();
        let truthy_handle = &truthy_data as *const *const u8;
        for (method, expected) in [
            ("some", 1.0),
            ("every", 0.0),
            ("find", -2.0),
            ("findindex", 2.0),
            ("findlast", 3.0),
            ("findlastindex", 3.0),
        ] {
            let symbol =
                CString::new(format!("expr:rn0,rn{method}truthy:array-{method}-truthy")).unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(truthy_handle as usize as u64)]).value,
                expected,
                "{method}"
            );
        }
        let filter_truthy = CString::new("expr:rn0,rnfiltertruthy:array-filter-truthy").unwrap();
        let result = call(
            &filter_truthy,
            &[f64::from_bits(truthy_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 2);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, -2.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 3.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let bool_values = [3_u64, 0, 1, 0];
        let bool_data = bool_values.as_ptr().cast::<u8>();
        let bool_handle = &bool_data as *const *const u8;
        let filter_truthy = CString::new("expr:rb0,rbfiltertruthy:bool-filter-truthy").unwrap();
        let result = call(
            &filter_truthy,
            &[f64::from_bits(bool_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 1);
        assert_eq!(unsafe { output.add(8).read() }, 1);
        unsafe { libc::free(output.cast_mut().cast()) };
        let empty_string = CString::new("").unwrap();
        let nonempty_string = CString::new("x").unwrap();
        let string_values = [
            3_u64,
            empty_string.as_ptr() as usize as u64,
            nonempty_string.as_ptr() as usize as u64,
            empty_string.as_ptr() as usize as u64,
        ];
        let string_data = string_values.as_ptr().cast::<u8>();
        let string_handle = &string_data as *const *const u8;
        let filter_truthy = CString::new("expr:rs0,rsfiltertruthy:string-filter-truthy").unwrap();
        let result = call(
            &filter_truthy,
            &[f64::from_bits(string_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 1);
        assert_eq!(
            unsafe { output.add(8).cast::<*const c_char>().read() },
            nonempty_string.as_ptr()
        );
        unsafe { libc::free(output.cast_mut().cast()) };
        let find_truthy = CString::new("expr:rs0,rsfindtruthy:string-find-truthy").unwrap();
        assert_eq!(
            call(
                &find_truthy,
                &[f64::from_bits(string_handle as usize as u64)]
            )
            .value
            .to_bits(),
            nonempty_string.as_ptr() as usize as u64
        );
        let bool_some = CString::new("expr:rb0,b1,rbsomeeq:bool-some-equal").unwrap();
        assert_eq!(
            call(
                &bool_some,
                &[f64::from_bits(bool_handle as usize as u64), 1.0]
            )
            .value,
            1.0
        );
        let bool_not = CString::new("expr:rb0,rbmapnot:bool-map-not").unwrap();
        let result = call(&bool_not, &[f64::from_bits(bool_handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(unsafe { output.add(8).cast::<u64>().read() }, 1);
        assert_eq!(unsafe { output.add(16).cast::<u64>().read() }, 0);
        assert_eq!(unsafe { output.add(24).cast::<u64>().read() }, 1);
        unsafe { libc::free(output.cast_mut().cast()) };
        let string_filter = CString::new("expr:rs0,s1,rsfiltergte:string-filter-gte").unwrap();
        let result = call(
            &string_filter,
            &[
                f64::from_bits(string_handle as usize as u64),
                f64::from_bits(nonempty_string.as_ptr() as usize as u64),
            ],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 1);
        assert_eq!(
            unsafe { output.add(8).cast::<*const c_char>().read() },
            nonempty_string.as_ptr()
        );
        unsafe { libc::free(output.cast_mut().cast()) };
        let string_identity = CString::new("expr:rs0,rsmapidentity:string-map-identity").unwrap();
        let result = call(
            &string_identity,
            &[f64::from_bits(string_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(
            unsafe { output.add(16).cast::<*const c_char>().read() },
            nonempty_string.as_ptr()
        );
        unsafe { libc::free(output.cast_mut().cast()) };
        let string_upper = CString::new("expr:rs0,rsmaptouppercase:string-map-uppercase").unwrap();
        let result = call(
            &string_upper,
            &[f64::from_bits(string_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(
            unsafe { CStr::from_ptr(output.add(16).cast::<*const c_char>().read()).to_bytes() },
            b"X"
        );
        unsafe { libc::free(output.cast_mut().cast()) };
        let string_lengths = CString::new("expr:rs0,rsmaplength:string-map-length").unwrap();
        let result = call(
            &string_lengths,
            &[f64::from_bits(string_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 0.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 1.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 0.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let string_booleans = CString::new("expr:rs0,rsmaptoboolean:string-map-boolean").unwrap();
        let result = call(
            &string_booleans,
            &[f64::from_bits(string_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<u64>().read() }, 0);
        assert_eq!(unsafe { output.add(16).cast::<u64>().read() }, 1);
        assert_eq!(unsafe { output.add(24).cast::<u64>().read() }, 0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let bool_numbers = CString::new("expr:rb0,rbmaptonumber:boolean-map-number").unwrap();
        let result = call(
            &bool_numbers,
            &[f64::from_bits(bool_handle as usize as u64)],
        );
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 0.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 1.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 0.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let number_strings = CString::new("expr:rn0,rnmaptostring:number-map-string").unwrap();
        let result = call(&number_strings, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(
            unsafe { CStr::from_ptr(output.add(8).cast::<*const c_char>().read()).to_bytes() },
            b"42"
        );
        unsafe { libc::free(output.cast_mut().cast()) };
        let map = CString::new("expr:rn0,c4000000000000000,rnmapmul:array-map").unwrap();
        let result = call(&map, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 20.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 40.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 60.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let index_map = CString::new("expr:rn0,rnmapindexadd:array-index-map").unwrap();
        let result = call(&index_map, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 10.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 21.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 32.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let select_map =
            CString::new("expr:rn0,c402e000000000000,rnmapselectgte0:array-select-map").unwrap();
        let result = call(&select_map, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 15.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 20.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 30.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let branch_map =
            CString::new("expr:rn0,c4034000000000000,rnmapbranch933:array-branch-map").unwrap();
        let result = call(&branch_map, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 10.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 0.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 10.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let remainder =
            CString::new("expr:rn0,c4018000000000000,rnmaprem:array-map-remainder").unwrap();
        let result = call(&remainder, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 4.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 2.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 0.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let reverse_map =
            CString::new("expr:rn0,c4059000000000000,rnmaprsub:array-map-reverse").unwrap();
        let result = call(&reverse_map, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 90.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 80.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, 70.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let negate = CString::new("expr:rn0,rnmapneg:array-map-negate").unwrap();
        let result = call(&negate, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, -10.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, -20.0);
        assert_eq!(unsafe { output.add(24).cast::<f64>().read() }, -30.0);
        unsafe { libc::free(output.cast_mut().cast()) };
        let math_maps: [(&str, extern "C" fn(f64) -> f64); 27] = [
            ("acos", acos_number),
            ("acosh", acosh_number),
            ("asin", asin_number),
            ("asinh", asinh_number),
            ("atan", atan_number),
            ("atanh", atanh_number),
            ("cbrt", cbrt_number),
            ("ceil", ceil_number),
            ("clz32", clz32_number),
            ("cos", cos_number),
            ("cosh", cosh_number),
            ("exp", exp_number),
            ("expm1", expm1_number),
            ("floor", floor_number),
            ("fround", fround_number),
            ("log", log_number),
            ("log1p", log1p_number),
            ("log2", log2_number),
            ("log10", log10_number),
            ("round", round_number),
            ("sign", sign_number),
            ("sin", sin_number),
            ("sinh", sinh_number),
            ("sqrt", square_root_number),
            ("tan", tan_number),
            ("tanh", tanh_number),
            ("trunc", truncate_number),
        ];
        for (method, expected) in math_maps {
            let symbol = CString::new(format!("expr:rn0,rnmap{method}:array-map-math")).unwrap();
            let result = call(&symbol, &[f64::from_bits(handle as usize as u64)]);
            assert!(result.error.is_null(), "{method}");
            let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *const u8;
            assert_eq!(
                unsafe { output.add(8).cast::<f64>().read() }.to_bits(),
                expected(10.0).to_bits(),
                "{method}"
            );
            unsafe { libc::free(output.cast_mut().cast()) };
        }
        let empty = [0_u64];
        let empty_data = empty.as_ptr().cast::<u8>();
        let empty_handle = &empty_data as *const *const u8;
        for operation in ["rnreduceadd0", "rnreducerightadd0"] {
            let empty_reduce = CString::new(format!(
                "expr:rn0,c0000000000000000,{operation}:empty-array-reduce"
            ))
            .unwrap();
            assert!(!call(
                &empty_reduce,
                &[f64::from_bits(empty_handle as usize as u64)]
            )
            .error
            .is_null());
        }
        for (operation, expected) in [("rnsomelt", 0.0), ("rneverylt", 1.0)] {
            let symbol = CString::new(format!(
                "expr:rn0,c0000000000000000,{operation}:empty-array-quantifier"
            ))
            .unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(empty_handle as usize as u64)]).value,
                expected
            );
        }
        for (operation, expected) in [("rnmin", f64::INFINITY), ("rnmax", f64::NEG_INFINITY)] {
            let symbol = CString::new(format!("expr:rn0,{operation}:empty-extreme")).unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(empty_handle as usize as u64)]).value,
                expected
            );
        }
        assert_eq!(
            call(&hypot, &[f64::from_bits(empty_handle as usize as u64)]).value,
            0.0
        );
        let zeros = [2_u64, (-0.0f64).to_bits(), 0.0f64.to_bits()];
        let zeros_data = zeros.as_ptr().cast::<u8>();
        let zeros_handle = &zeros_data as *const *const u8;
        for (operation, expected) in [("rnmin", -0.0f64), ("rnmax", 0.0f64)] {
            let symbol = CString::new(format!("expr:rn0,{operation}:zero-extreme")).unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(zeros_handle as usize as u64)])
                    .value
                    .to_bits(),
                expected.to_bits()
            );
        }
        let nan = [2_u64, 1.0f64.to_bits(), f64::NAN.to_bits()];
        let nan_data = nan.as_ptr().cast::<u8>();
        let nan_handle = &nan_data as *const *const u8;
        for operation in ["rnmin", "rnmax"] {
            let symbol = CString::new(format!("expr:rn0,{operation}:nan-extreme")).unwrap();
            assert!(call(&symbol, &[f64::from_bits(nan_handle as usize as u64)])
                .value
                .is_nan());
        }
        let large = [2_u64, 3e200f64.to_bits(), 4e200f64.to_bits()];
        let large_data = large.as_ptr().cast::<u8>();
        let large_handle = &large_data as *const *const u8;
        assert_eq!(
            call(&hypot, &[f64::from_bits(large_handle as usize as u64)]).value,
            0.0f64.hypot(3e200).hypot(4e200)
        );
        let infinite = [2_u64, f64::NAN.to_bits(), f64::INFINITY.to_bits()];
        let infinite_data = infinite.as_ptr().cast::<u8>();
        let infinite_handle = &infinite_data as *const *const u8;
        assert_eq!(
            call(&hypot, &[f64::from_bits(infinite_handle as usize as u64)]).value,
            f64::INFINITY
        );
        let replaced =
            CString::new("expr:rn0,c3ff0000000000000,c4058c00000000000,rnwith:with").unwrap();
        let result = call(&replaced, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 99.0);
        unsafe { libc::free(output.cast()) };
        let sorted = CString::new("expr:rn0,rnsorted:sorted").unwrap();
        let result = call(&sorted, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 10.0);
        unsafe { libc::free(output.cast()) };
        let reverse = CString::new("expr:rn0,arrayreversed:reverse").unwrap();
        let result = call(&reverse, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 3);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 30.0);
        unsafe { libc::free(output.cast()) };
        let slice =
            CString::new("expr:rn0,c3ff0000000000000,c4000000000000000,arrayslice:slice").unwrap();
        let result = call(&slice, &[f64::from_bits(handle as usize as u64)]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 1);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 20.0);
        unsafe { libc::free(output.cast()) };
        let literal = CString::new(
            "expr:arrayempty,c3ff0000000000000,rnappend,c4000000000000000,rnappend,arrayvalue:literal",
        )
        .unwrap();
        let result = call(&literal, &[]);
        assert!(result.error.is_null());
        let output = (result.value.to_bits() & !ARRAY_RESULT_TAG) as usize as *mut u8;
        assert_eq!(unsafe { output.cast::<u64>().read() }, 2);
        assert_eq!(unsafe { output.add(8).cast::<f64>().read() }, 1.0);
        assert_eq!(unsafe { output.add(16).cast::<f64>().read() }, 2.0);
        unsafe { libc::free(output.cast()) };

        for (expression, args, expected) in [
            ("a0,a1,bor", [4_294_967_297.0, 0.0], 1.0),
            ("a0,a1,band", [f64::NAN, 1.0], 0.0),
            ("a0,a1,bxor", [43.0, 1.0], 42.0),
            ("a0,a1,shl", [1.0, 33.0], 2.0),
            ("a0,a1,shr", [-4.0, 1.0], -2.0),
            ("a0,a1,ushr", [-1.0, 0.0], 4_294_967_295.0),
        ] {
            let symbol = CString::new(format!("expr:{expression}:bitwise")).unwrap();
            assert_eq!(call(&symbol, &args).value, expected);
        }
        let bit_not = CString::new("expr:a0,bnot:bit_not").unwrap();
        assert_eq!(call(&bit_not, &[0.0]).value, -1.0);

        let power = CString::new("expr:a0,a1,pow:power").unwrap();
        assert_eq!(call(&power, &[2.0, 5.0]).value, 32.0);
        assert_eq!(call(&power, &[f64::NAN, 0.0]).value, 1.0);
        assert!(call(&power, &[1.0, f64::INFINITY]).value.is_nan());
        assert!(call(&power, &[-2.0, 0.5]).value.is_nan());
        assert_eq!(
            call(&power, &[-0.0, 3.0]).value.to_bits(),
            (-0.0f64).to_bits()
        );
        assert_eq!(call(&power, &[-0.0, -3.0]).value, f64::NEG_INFINITY);

        for (operation, value, expected) in [
            ("isnan", f64::NAN, 1.0),
            ("isnan", 0.0, 0.0),
            ("isfinite", f64::INFINITY, 0.0),
            ("isfinite", 42.0, 1.0),
            ("isinteger", 42.5, 0.0),
            ("isinteger", -42.0, 1.0),
            ("issafeinteger", 9_007_199_254_740_991.0, 1.0),
            ("issafeinteger", 9_007_199_254_740_992.0, 0.0),
        ] {
            let symbol = CString::new(format!("expr:a0,{operation}:{operation}")).unwrap();
            assert_eq!(call(&symbol, &[value]).value, expected);
        }
    }

    #[test]
    fn persists_typed_globals_per_compiled_symbol() {
        let first = CString::new(
            "expr:c0000000000000000,c0000000000000000,globalget,c3ff0000000000000,+,globalset:first-global",
        )
        .unwrap();
        assert_eq!(call(&first, &[]).value, 1.0);
        assert_eq!(call(&first, &[]).value, 2.0);

        let second = CString::new(
            "expr:c0000000000000000,c0000000000000000,globalget,c3ff0000000000000,+,globalset:second-global",
        )
        .unwrap();
        assert_eq!(call(&second, &[]).value, 1.0);

        let writer = CString::new(
            "expr:c0000000000000000,c0000000000000000,c4014000000000000,globalinit,c3ff0000000000000,+,globalset:shared::write",
        )
        .unwrap();
        let reader =
            CString::new("expr:c0000000000000000,c4014000000000000,globalinit:shared::read")
                .unwrap();
        assert_eq!(call(&writer, &[]).value, 6.0);
        assert_eq!(call(&reader, &[]).value, 6.0);
    }

    #[test]
    fn persists_dynamic_callable_entries_per_module() {
        let writer = CString::new(
            "expr:t72756e,c0000000000000000,c4008000000000000,callableset:callable-table::write",
        )
        .unwrap();
        let reader =
            CString::new("expr:t72756e,c0000000000000000,callableget:callable-table::read")
                .unwrap();
        let missing = CString::new(
            "expr:t6d697373696e67,c0000000000000000,callableget:callable-table::missing",
        )
        .unwrap();
        assert_eq!(call(&writer, &[]).value, 3.0);
        assert_eq!(call(&reader, &[]).value, 3.0);
        assert_eq!(call(&missing, &[]).value, -1.0);
    }

    #[test]
    fn snapshots_and_reassigns_dynamic_callable_entries_in_locals() {
        let symbol = CString::new(
            "expr:t6669727374,c0000000000000000,c0000000000000000,callableset,drop,t7365636f6e64,c0000000000000000,c3ff0000000000000,callableset,drop,t6669727374,c0000000000000000,callableget,t7365636f6e64,c0000000000000000,callableget,setl0,t7365636f6e64,c0000000000000000,c0000000000000000,callableset,drop,ln0,nip:callable-snapshot",
        )
        .unwrap();
        let result = call(&symbol, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 1.0);

        let full = CString::new(
            "expr:t6669727374,c0000000000000000,c0000000000000000,asbool,if,c3ff0000000000000,else,c0000000000000000,end,callableset,drop,c0000000000000000,drop,t7365636f6e64,c0000000000000000,c3ff0000000000000,asbool,if,c3ff0000000000000,else,c0000000000000000,end,callableset,drop,c0000000000000000,drop,t6669727374,dup,c0000000000000000,callableget,dup,cbff0000000000000,!=,if,dup,else,dup2,drop,dup,t72756e,strcmp,c0000000000000000,==,if,c0000000000000000,else,cbff0000000000000,end,nip,end,nip,nip,t7365636f6e64,dup,c0000000000000000,callableget,dup,cbff0000000000000,!=,if,dup,else,dup2,drop,dup,t72756e,strcmp,c0000000000000000,==,if,c0000000000000000,else,cbff0000000000000,end,nip,end,nip,nip,setl0,t7365636f6e64,c0000000000000000,c0000000000000000,asbool,if,c3ff0000000000000,else,c0000000000000000,end,callableset,drop,c0000000000000000,drop,ln0,c0000000000000000,==,if,c4010000000000000,c3ff0000000000000,+,else,ln0,c3ff0000000000000,==,if,c4010000000000000,c4000000000000000,*,else,missingcalln,end,end,nip:callable-full-snapshot",
        )
        .unwrap();
        let result = call(&full, &[]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 8.0);

        let arguments = CString::new(
            full.to_str()
                .unwrap()
                .replace("t6669727374", "s0")
                .replace("t7365636f6e64", "s1")
                .replace("c4010000000000000", "a2")
                .replace("callable-full-snapshot", "callable-argument-snapshot"),
        )
        .unwrap();
        let first = CString::new("first").unwrap();
        let second = CString::new("second").unwrap();
        let result = call(
            &arguments,
            &[
                f64::from_bits(first.as_ptr() as usize as u64),
                f64::from_bits(second.as_ptr() as usize as u64),
                4.0,
            ],
        );
        assert!(result.error.is_null());
        assert_eq!(result.value, 8.0);
    }

    #[test]
    fn converts_primitives_to_arena_strings() {
        for (symbol, argument, expected) in [
            ("expr:a0,numstr:number-string", 42.0, "42"),
            ("expr:b0,boolstr:boolean-string", 1.0, "true"),
            ("expr:b0,boolstr:false-string", 0.0, "false"),
        ] {
            let symbol = CString::new(symbol).unwrap();
            let result = call(&symbol, &[argument]);
            assert!(result.error.is_null());
            assert_eq!(
                unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                    .to_str()
                    .unwrap(),
                expected
            );
        }
        let symbol = CString::new("expr:s0,strnum:string-number").unwrap();
        let result = call(&symbol, &[1.0]);
        assert!(result.error.is_null());
        assert_eq!(result.value, 42.0);
        let symbol = CString::new("expr:s0,strbool:string-boolean").unwrap();
        for (value, expected) in [("", 0.0), ("value", 1.0)] {
            let value = CString::new(value).unwrap();
            let result = call(&symbol, &[f64::from_bits(value.as_ptr() as usize as u64)]);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }
        let float = CString::new("  -12.5px").unwrap();
        let symbol = CString::new("expr:s0,parsefloat:parse-float").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(float.as_ptr() as usize as u64)]).value,
            -12.5
        );
        let integer = CString::new("11").unwrap();
        let symbol = CString::new("expr:s0,c4000000000000000,parseint:parse-int").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(integer.as_ptr() as usize as u64)]).value,
            3.0
        );
        for (operation, value, argument, expected) in [
            ("tofixed", 12.5, 1.0, "12.5"),
            ("toprecision", 12.5, 3.0, "12.5"),
            ("toradix", 255.0, 16.0, "ff"),
            ("toexponential", 12.5, 1.0, "1.3e+1"),
        ] {
            let symbol = CString::new(format!("expr:a0,a1,{operation}:{operation}")).unwrap();
            let result = call(&symbol, &[value, argument]);
            assert!(result.error.is_null());
            let result = result.value.to_bits() as usize as *mut c_char;
            assert_eq!(
                unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
                expected
            );
            unsafe { libc::free(result.cast()) };
        }
        let shortest = CString::new("expr:a0,toexponential0:toexponential0").unwrap();
        let result = call(&shortest, &[12.5]);
        assert!(result.error.is_null());
        let result = result.value.to_bits() as usize as *mut c_char;
        assert_eq!(
            unsafe { CStr::from_ptr(result) }.to_str().unwrap(),
            "1.25e+1"
        );
        unsafe { libc::free(result.cast()) };
        let invalid = CString::new("expr:a0,a1,tofixed:invalid-fixed").unwrap();
        assert!(!call(&invalid, &[1.0, 101.0]).error.is_null());
        let array = [
            3_u64,
            10.0f64.to_bits(),
            20.0f64.to_bits(),
            30.0f64.to_bits(),
        ];
        let data = array.as_ptr().cast::<u8>();
        let handle = &data as *const *const u8;
        let symbol = CString::new("expr:rn0,arraylen:array-length").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
            3.0
        );
        let symbol = CString::new("expr:rn0,isarray:is-array").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
            1.0
        );
        let symbol = CString::new("expr:a0,isnotarray:is-not-array").unwrap();
        assert_eq!(call(&symbol, &[42.0]).value, 0.0);
        let symbol = CString::new("expr:a0,a1,numsame:number-same-value").unwrap();
        assert_eq!(call(&symbol, &[f64::NAN, f64::NAN]).value, 1.0);
        assert_eq!(call(&symbol, &[0.0, -0.0]).value, 0.0);
        let symbol = CString::new("expr:s0,s1,strsame:string-same-value").unwrap();
        let text = CString::new("hello").unwrap();
        let other_text = CString::new("hello").unwrap();
        assert_eq!(
            call(
                &symbol,
                &[
                    f64::from_bits(text.as_ptr() as usize as u64),
                    f64::from_bits(other_text.as_ptr() as usize as u64),
                ],
            )
            .value,
            1.0
        );
        let symbol = CString::new("expr:rn0,rn1,refsame:reference-same-value").unwrap();
        let array = f64::from_bits(handle as usize as u64);
        assert_eq!(call(&symbol, &[array, array]).value, 1.0);
        for (symbol, expected) in [
            ("expr:a0,typeofnumber:type-of-number", "number"),
            ("expr:b0,typeofboolean:type-of-boolean", "boolean"),
            ("expr:s0,typeofstring:type-of-string", "string"),
            ("expr:rn0,typeofobject:type-of-array", "object"),
        ] {
            let symbol = CString::new(symbol).unwrap();
            let result = call(&symbol, &[array]);
            assert!(result.error.is_null());
            assert_eq!(
                unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                    .to_str()
                    .unwrap(),
                expected
            );
        }
        for (operation, from, expected) in [
            ("rnindexof", 0.0f64, 1.0),
            ("rnincludes", 0.0, 1.0),
            ("rnlastindexof", f64::INFINITY, 1.0),
        ] {
            let symbol = CString::new(format!(
                "expr:rn0,c4034000000000000,c{:016x},{operation}:{operation}",
                from.to_bits()
            ))
            .unwrap();
            assert_eq!(
                call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
                expected
            );
        }
        let symbol = CString::new("expr:rn0,c4000000000000000,rnat:array-at").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
            30.0
        );
        let symbol = CString::new("expr:rn0,c4010000000000000,rnat:array-at-missing").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(handle as usize as u64)]).error,
            ABSENT_STATUS
        );
        let symbol = CString::new("expr:rn0,c3ff0000000000000,rnget:array-get").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(handle as usize as u64)]).value,
            20.0
        );
        let symbol = CString::new("expr:rn0,cbff0000000000000,rnget:array-get-negative").unwrap();
        assert_eq!(
            call(&symbol, &[f64::from_bits(handle as usize as u64)]).error,
            ABSENT_STATUS
        );
        let symbol = CString::new("expr:rn0,t7c,rnjoin:array-join").unwrap();
        let result = call(&symbol, &[f64::from_bits(handle as usize as u64)]);
        assert_eq!(
            unsafe { CStr::from_ptr(result.value.to_bits() as usize as *const c_char) }
                .to_str()
                .unwrap(),
            "10|20|30"
        );
    }

    #[test]
    fn evaluates_reversed_noncommutative_operations() {
        for (operation, args, expected) in [
            ("rsub", [2.0, 10.0], 8.0),
            ("rdiv", [2.0, 10.0], 5.0),
            ("rrem", [3.0, 10.0], 1.0),
            ("rpow", [3.0, 2.0], 8.0),
        ] {
            let symbol = CString::new(format!("expr:a0,a1,{operation}:{operation}")).unwrap();
            let result = call(&symbol, &args);
            assert!(result.error.is_null());
            assert_eq!(result.value, expected);
        }
    }

    #[test]
    fn propagates_uncaught_typed_throws() {
        for token in [
            "missingcalln",
            "missingcallb",
            "missingcalls",
            "missingcalla",
            "missingcalld",
        ] {
            let result = call(
                &CString::new(format!("expr:{token}:not-callable")).unwrap(),
                &[],
            );
            assert_eq!(
                unsafe { CStr::from_ptr(result.error) }.to_str().unwrap(),
                "value is not a function"
            );
        }

        for (symbol, expected) in [
            (
                "expr:c4045000000000000,throwoutn,c0000000000000000:number-throw",
                "42",
            ),
            (
                "expr:c3ff0000000000000,asbool,throwoutb,c0000000000000000:boolean-throw",
                "true",
            ),
            (
                "expr:t626f6f6d,throwouts,c0000000000000000:string-throw",
                "boom",
            ),
        ] {
            let result = call(&CString::new(symbol).unwrap(), &[]);
            assert_eq!(
                unsafe { CStr::from_ptr(result.error) }.to_str().unwrap(),
                expected
            );
        }

        let storage = [
            3_u64,
            10.0_f64.to_bits(),
            20.0_f64.to_bits(),
            30.0_f64.to_bits(),
        ];
        let data = storage.as_ptr().cast::<u8>();
        let handle = &data as *const *const u8;
        let result = call(
            &CString::new("expr:rn0,throwoutrn,c0000000000000000:array-throw").unwrap(),
            &[f64::from_bits(handle as usize as u64)],
        );
        assert_eq!(
            unsafe { CStr::from_ptr(result.error) }.to_str().unwrap(),
            "10,20,30"
        );

        let result = call(
            &CString::new("expr:dn0,throwoutd,c0000000000000000:dictionary-throw").unwrap(),
            &[0.0],
        );
        assert_eq!(
            unsafe { CStr::from_ptr(result.error) }.to_str().unwrap(),
            "[object Object]"
        );
    }

    /// `THAW_JIT_PROFILE` is read once per process, so the counted calls run in a child process
    /// that has it set; the child prints its report at exit (`atexit`).
    #[test]
    fn profile_counts_stub_calls_per_symbol() {
        if std::env::var_os("THAW_JIT_PROFILE_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::profile_counts_stub_calls_per_symbol",
                    "--test-threads=1",
                ])
                .env("THAW_JIT_PROFILE", "1")
                .env("THAW_JIT_PROFILE_CHILD", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("thaw-jit-profile\texpr:x,y,+:profile-add\t2\n"),
                "stderr: {stderr}"
            );
            return;
        }
        let symbol = CString::new("expr:x,y,+:profile-add").unwrap();
        for _ in 0..2 {
            let result = call(&symbol, &[1.0, 2.0]);
            assert!(result.error.is_null());
            assert_eq!(result.value, 3.0);
        }
    }
}
