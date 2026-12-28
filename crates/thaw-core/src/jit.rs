//! Baseline compiler: each bytecode instruction becomes x86-64 code. Frequent cases are inline; the rest call
//! [`helper`], which runs the instruction as the interpreter would. Native code runs one frame: a call, a return or
//! a throw goes back to Rust, which enters the code of whatever frame is now on top at its `pc`. So the frames and
//! the unwinding are the interpreter's.

use dynasmrt::{
    dynasm, x64::Assembler, AssemblyOffset, DynamicLabel, DynasmApi, DynasmLabelApi,
    ExecutableBuffer,
};

use std::cell::Cell;

use crate::builtins::{CHAR_CODE_AT, FLOOR, PUSH};
use crate::cache::Cache;
use crate::compile::{Binary, Op, Unary};
use crate::interp::helpers::{
    array_bits, call_helper, closure_bits, concat_bits, environment_bits, equals_bits,
    get_element_bits, helper, object_bits, push_bits, return_helper, set_element_bits, truthy_bits,
    type_of_bits,
};
use crate::interp::{layout, Vm};
use crate::object::{
    Class, CAPACITY_OFFSET, CLASS_OFFSET, FLAGS_OFFSET, FROZEN, INLINE_OFFSET, INTERNAL_OFFSET,
    LENGTH_OFFSET, NOT_EXTENSIBLE, OVERFLOW_OFFSET,
};
use crate::string::key_units;
use crate::value::{Value, DOUBLE_OFFSET, NAN_BITS, NOT_CELL};
use crate::{OBJECT, STRING};

/// Load the number in register offset `from` into an xmm register, or go to `slow`.
macro_rules! double {
    ($a:ident, $from:expr, $xmm:tt, $tag:expr) => {
        dynasm!($a
            ; .arch x64
            ; mov rax, [rbx + $from]
            ; mov rdx, rax
            ; shr rdx, 48
            ; cmp edx, $tag
            ; jne >offset
            ; cvtsi2sd $xmm, eax
            ; jmp >loaded
            ; offset:
            // the top bits of a double are 2 to 0xfffd
            ; sub edx, 2
            ; cmp edx, 0xfffc
            ; jae >slow
            ; mov rdx, QWORD DOUBLE_OFFSET as i64
            ; sub rax, rdx
            ; movq $xmm, rax
            ; loaded:
        )
    };
}

/// Store xmm0 in register offset `to` as `Value::number` would, and go to `next`.
fn number(a: &mut Assembler, to: i32, next: DynamicLabel) {
    dynasm!(a
        ; .arch x64
        ; cvttsd2si eax, xmm0
        ; cvtsi2sd xmm1, eax
        ; ucomisd xmm0, xmm1
        ; jne >double
        ; jp >double
        // -0 stays a double
        ; test eax, eax
        ; jnz >int
        ; movq rdx, xmm0
        ; test rdx, rdx
        ; js >double
        ; int:
        ; mov rdx, QWORD Value::int(0).bits() as i64
        ; or rax, rdx
        ; mov [rbx + to], rax
        ; jmp =>next
        ; double:
        ; movq rax, xmm0
        ; ucomisd xmm0, xmm0
        ; jnp >ordered
        ; mov rax, QWORD NAN_BITS as i64
        ; ordered:
        ; mov rdx, QWORD DOUBLE_OFFSET as i64
        ; add rax, rdx
        ; mov [rbx + to], rax
        ; jmp =>next
    );
}

#[derive(Clone, Copy, PartialEq)]
enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
}

pub(crate) struct Native {
    buffer: ExecutableBuffer,
    /// The address each instruction starts at.
    entries: Box<[u64]>,
}

type Entry = unsafe extern "sysv64" fn(*mut Vm, *mut Value, *const u8);

impl Native {
    /// Where instruction `pc` starts, to continue there from other native code.
    pub fn address(&self, pc: usize) -> u64 {
        self.entries[pc]
    }

    pub fn entries(&self) -> *const u64 {
        self.entries.as_ptr()
    }

    /// Run the top frame, whose registers are at `regs`, from instruction `pc`.
    ///
    /// # Safety
    /// The top frame of `vm` runs the code this was compiled from, and `pc` is where it stopped.
    pub unsafe fn run(&self, vm: *mut Vm, regs: *mut Value, pc: usize) {
        let entry: Entry = std::mem::transmute(self.buffer.ptr(AssemblyOffset(0)));
        entry(vm, regs, self.entries[pc] as *const u8);
    }
}

/// Compile `code`; `None` leaves the function to the interpreter.
///
/// `caches` must stay where it is for as long as the code can run.
pub(crate) fn compile(
    code: &[Op],
    env_reg: u16,
    constants: &[Value],
    caches: &[Cell<Cache>],
) -> Option<Native> {
    let mut a = Assembler::new().ok()?;
    let labels: Vec<_> = (0..=code.len()).map(|_| a.new_dynamic_label()).collect();
    let exit = a.new_dynamic_label();
    // into another function's code: all of it uses the same native frame
    let switch = a.new_dynamic_label();
    let int_tag = Value::int(0).bits() as i64;
    let tag = (Value::int(0).bits() >> 48) as i32;
    // rbx: the frame's registers, r12: the VM
    dynasm!(a
        ; .arch x64
        ; push rbp
        ; mov rbp, rsp
        ; push rbx
        ; push r12
        ; push r13
        ; sub rsp, 8
        ; mov r12, rdi
        ; mov rbx, rsi
        ; jmp rdx
    );
    let mut offsets = Vec::with_capacity(code.len());
    for (at, &op) in code.iter().enumerate() {
        dynasm!(a ; .arch x64 ; =>labels[at]);
        offsets.push(a.offset());
        let r = |reg: u16| i32::from(reg) * 8;
        let next = labels[at + 1];
        macro_rules! store {
            ($d:expr, $bits:expr) => {
                dynasm!(a ; .arch x64 ; mov rax, QWORD $bits as i64 ; mov [rbx + r($d)], rax)
            };
        }
        // run it in Rust; `target` is where the instruction goes if it does not fall through
        macro_rules! call {
            ($target:expr) => {
                call!($target, helper)
            };
            ($target:expr, $helper:ident) => {{
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov esi, at as i32
                    ; mov rax, QWORD $helper as *const () as i64
                    ; call rax
                    ; cmp rax, 1
                    ; je =>exit
                    ; cmp rax, 2
                    ; ja =>switch
                );
                if let Some(target) = $target {
                    dynasm!(a ; .arch x64 ; je =>target);
                }
            }};
        }
        // both operands int32, or go to `slow`
        macro_rules! ints {
            ($x:expr, $y:expr, $slow:ident) => {
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r($x)]
                    ; mov rcx, [rbx + r($y)]
                    ; mov rdx, rax
                    ; shr rdx, 48
                    ; cmp edx, tag
                    ; jne >$slow
                    ; mov rdx, rcx
                    ; shr rdx, 48
                    ; cmp edx, tag
                    ; jne >$slow
                )
            };
        }
        // rdi and rsi are the strings in registers `x` and `y`, or control goes to `other`
        macro_rules! strings {
            ($x:expr, $y:expr) => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, [rbx + r($x)]
                    ; mov rsi, [rbx + r($y)]
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rdi, rdx
                    ; jnz >other
                    ; test rsi, rdx
                    ; jnz >other
                    ; cmp rdi, 0xf
                    ; jbe >other
                    ; cmp rsi, 0xf
                    ; jbe >other
                    ; cmp BYTE [rdi - 8], STRING as i8
                    ; jne >other
                    ; cmp BYTE [rsi - 8], STRING as i8
                    ; jne >other
                )
            };
        }
        // load the object in register `o` into rax and the site's cache into rcx if it has the cached shape
        macro_rules! cached {
            ($o:expr) => {
                dynasm!(a ; .arch x64 ; mov rax, [rbx + r($o)]);
                cached!();
            };
            () => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rax, rdx
                    ; jnz >slow
                    ; test rax, rax
                    ; jz >slow
                    ; cmp BYTE [rax - 8], OBJECT as i8
                    ; jne >slow
                    ; mov rcx, QWORD caches[at].as_ptr() as i64
                    ; mov rdx, [rcx + Cache::SHAPE]
                    ; cmp [rax], rdx
                    ; jne >slow
                )
            };
        }
        // load what the cached shape `rax` passed `cached!` for holds into register `d`, and go to `next`
        macro_rules! load {
            ($d:expr) => {
                dynasm!(a
                    ; .arch x64
                    ; mov rsi, [rcx + Cache::HOLDER]
                    ; test rsi, rsi
                    ; jz >load
                    ; mov rdx, [rcx + Cache::NEXT]
                    ; cmp [rsi], rdx
                    ; jne >slow
                    ; mov rax, rsi
                    ; load:
                    ; mov edx, [rcx + Cache::SLOT]
                    ; movzx esi, WORD [rax + CAPACITY_OFFSET]
                    ; cmp edx, esi
                    ; jae >overflow
                    ; mov rax, [rax + rdx * 8 + INLINE_OFFSET]
                    ; mov [rbx + r($d)], rax
                    ; jmp =>next
                    // past the inline slots: a cell of a count and the rest
                    ; overflow:
                    ; sub edx, esi
                    ; mov rax, [rax + OVERFLOW_OFFSET]
                    ; mov rax, [rax + rdx * 8 + 8]
                    ; mov [rbx + r($d)], rax
                    ; jmp =>next
                    ; slow:
                )
            };
        }
        // the environment `depth` parents up, in rax
        macro_rules! environment {
            ($depth:expr) => {
                dynasm!(a ; .arch x64 ; mov rax, [rbx + r(env_reg)]);
                for _ in 0..$depth {
                    dynasm!(a ; .arch x64 ; mov rax, [rax]);
                }
            };
        }
        macro_rules! arithmetic {
            ($what:expr, $d:expr, $x:expr, $y:expr, $next:expr) => {{
                let (what, next) = ($what, $next);
                if what != Arithmetic::Div {
                    ints!($x, $y, float);
                    dynasm!(a ; .arch x64 ; mov edx, eax);
                    match what {
                        Arithmetic::Add => dynasm!(a ; .arch x64 ; add edx, ecx ; jo >float),
                        Arithmetic::Sub => dynasm!(a ; .arch x64 ; sub edx, ecx ; jo >float),
                        // a zero may be -0: the doubles tell
                        _ => dynasm!(a ; .arch x64 ; imul edx, ecx ; jo >float ; test edx, edx ; jz >float),
                    }
                    dynasm!(a
                        ; .arch x64
                        ; mov rax, QWORD int_tag
                        ; or rax, rdx
                        ; mov [rbx + r($d)], rax
                        ; jmp =>next
                        ; float:
                    );
                }
                double!(a, r($x), xmm0, tag);
                double!(a, r($y), xmm1, tag);
                match what {
                    Arithmetic::Add => dynasm!(a ; .arch x64 ; addsd xmm0, xmm1),
                    Arithmetic::Sub => dynasm!(a ; .arch x64 ; subsd xmm0, xmm1),
                    Arithmetic::Mul => dynasm!(a ; .arch x64 ; mulsd xmm0, xmm1),
                    Arithmetic::Div => dynasm!(a ; .arch x64 ; divsd xmm0, xmm1),
                }
                number(&mut a, r($d), next);
                dynasm!(a ; .arch x64 ; slow:);
            }};
        }
        match op {
            // own and prototype properties in an inline slot; the rest is the helper's
            Op::GetProp { d, o, k } => {
                // no shape holds the length of an array or a string
                // SAFETY: a property name constant is a live atom
                let name = unsafe { key_units(constants[k as usize]) };
                if name.iter().copied().eq("length".encode_utf16()) {
                    dynasm!(a
                        ; .arch x64
                        ; mov rax, [rbx + r(o)]
                        ; mov rdx, QWORD NOT_CELL as i64
                        ; test rax, rdx
                        ; jnz >shaped
                        ; test rax, rax
                        ; jz >shaped
                        ; cmp BYTE [rax - 8], STRING as i8
                        ; jne >object
                        // the count of its units, far below 2^31
                        ; mov eax, [rax]
                        ; jmp >length
                        ; object:
                        ; cmp BYTE [rax - 8], OBJECT as i8
                        ; jne >shaped
                        ; cmp BYTE [rax + CLASS_OFFSET], Class::Array as i8
                        ; jne >shaped
                        ; mov eax, [rax + LENGTH_OFFSET]
                        ; length:
                        ; mov rdx, QWORD int_tag
                        ; or rax, rdx
                        ; mov [rbx + r(d)], rax
                        ; jmp =>next
                        ; shaped:
                    );
                }
                // an object of the cached shape, or a string at a site that last saw one
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(o)]
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rax, rdx
                    ; jnz >slow
                    ; test rax, rax
                    ; jz >slow
                    ; mov rcx, QWORD caches[at].as_ptr() as i64
                    ; cmp BYTE [rax - 8], OBJECT as i8
                    ; jne >string
                    ; mov rdx, [rcx + Cache::SHAPE]
                    ; cmp [rax], rdx
                    ; jne >slow
                    ; jmp >found
                    ; string:
                    ; cmp BYTE [rax - 8], STRING as i8
                    ; jne >slow
                    ; cmp QWORD [rcx + Cache::SHAPE], Cache::STRING_RECEIVER.bits() as i32
                    ; jne >slow
                    ; found:
                );
                load!(d);
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Global { d, .. } | Op::GlobalOrUndefined { d, .. } => {
                dynasm!(a ; .arch x64 ; mov rax, [r12 + layout::GLOBAL]);
                cached!();
                load!(d);
                call!(None::<dynasmrt::DynamicLabel>);
            }
            // a variable a closure captured
            Op::Env { d, depth, index } => {
                environment!(depth);
                dynasm!(a ; .arch x64 ; mov rax, [rax + 16 + i32::from(index) * 8] ; mov [rbx + r(d)], rax);
            }
            Op::SetEnv { s, depth, index } => {
                environment!(depth);
                dynasm!(a ; .arch x64 ; mov rcx, [rbx + r(s)] ; mov [rax + 16 + i32::from(index) * 8], rcx);
            }
            Op::CheckInit { r: x, .. } => {
                dynasm!(a ; .arch x64 ; cmp QWORD [rbx + r(x)], 0 ; jne =>next);
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Unary {
                op: Unary::Not,
                d,
                a: x,
            } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, [rbx + r(x)]
                    ; cmp rdi, Value::FALSE.bits() as i32
                    ; je >yes
                    ; cmp rdi, Value::TRUE.bits() as i32
                    ; je >no
                    ; mov rax, QWORD truthy_bits as *const () as i64
                    ; call rax
                    ; test eax, eax
                    ; jz >yes
                    ; no:
                    ; mov QWORD [rbx + r(d)], Value::FALSE.bits() as i32
                    ; jmp =>next
                    ; yes:
                    ; mov QWORD [rbx + r(d)], Value::TRUE.bits() as i32
                );
            }
            // identical values, the immediates and ints; the rest is the helper's
            Op::Binary {
                op: op @ (Binary::StrictEq | Binary::StrictNe),
                d,
                a: x,
            } => {
                let Op::Rhs { b: y } = code[at + 1] else {
                    unreachable!("an operand")
                };
                let (same, differ) = if op == Binary::StrictEq {
                    (Value::TRUE, Value::FALSE)
                } else {
                    (Value::FALSE, Value::TRUE)
                };
                let nan = (NAN_BITS + DOUBLE_OFFSET) as i64;
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(x)]
                    ; mov rcx, [rbx + r(y)]
                    ; cmp rax, rcx
                    ; jne >unequal
                    ; mov rdx, QWORD nan
                    ; cmp rax, rdx
                    ; je >slow
                    ; mov QWORD [rbx + r(d)], same.bits() as i32
                    ; jmp =>labels[at + 2]
                    ; unequal:
                    ; cmp rax, 0xf
                    ; jbe >no
                    ; cmp rcx, 0xf
                    ; jbe >no
                    // two atoms (strings with the flag set) at different addresses differ
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rax, rdx
                    ; jnz >numbers
                    ; test rcx, rdx
                    ; jnz >numbers
                    ; cmp BYTE [rax - 8], STRING as i8
                    ; jne >numbers
                    ; cmp BYTE [rcx - 8], STRING as i8
                    ; jne >numbers
                    ; cmp BYTE [rax - 5], 0
                    ; je >numbers
                    ; cmp BYTE [rcx - 5], 0
                    ; jne >no
                    ; numbers:
                );
                ints!(x, y, slow);
                dynasm!(a
                    ; .arch x64
                    ; no:
                    ; mov QWORD [rbx + r(d)], differ.bits() as i32
                    ; jmp =>labels[at + 2]
                    // strings by their text, and NaN
                    ; slow:
                    ; mov rdi, [rbx + r(x)]
                    ; mov rsi, [rbx + r(y)]
                    ; mov rax, QWORD equals_bits as *const () as i64
                    ; call rax
                    ; test eax, eax
                    ; mov rax, QWORD differ.bits() as i64
                    ; mov rdx, QWORD same.bits() as i64
                    ; cmovnz rax, rdx
                    ; mov [rbx + r(d)], rax
                    ; jmp =>labels[at + 2]
                );
            }
            Op::Unary {
                op: Unary::TypeOf,
                d,
                a: x,
            } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov rsi, [rbx + r(x)]
                    ; mov rax, QWORD type_of_bits as *const () as i64
                    ; call rax
                    ; mov [rbx + r(d)], rax
                );
            }
            // of a string it is the string
            Op::Unary {
                op: Unary::String,
                d,
                a: x,
            } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(x)]
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rax, rdx
                    ; jnz >slow
                    ; test rax, rax
                    ; jz >slow
                    ; cmp BYTE [rax - 8], STRING as i8
                    ; jne >slow
                    ; mov [rbx + r(d)], rax
                    ; jmp =>next
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            // of a non-negative int by a positive one
            Op::Binary {
                op: Binary::Mod,
                d,
                a: x,
            } => {
                let Op::Rhs { b: y } = code[at + 1] else {
                    unreachable!("an operand")
                };
                ints!(x, y, slow);
                dynasm!(a
                    ; .arch x64
                    ; test eax, eax
                    ; js >slow
                    ; test ecx, ecx
                    ; jle >slow
                    ; xor edx, edx
                    ; div ecx
                    ; mov rax, QWORD int_tag
                    ; or rax, rdx
                    ; mov [rbx + r(d)], rax
                    ; jmp =>labels[at + 2]
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            // an element an array has
            Op::GetElem { d, o, i } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(o)]
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rax, rdx
                    ; jnz >slow
                    ; test rax, rax
                    ; jz >slow
                    ; cmp BYTE [rax - 8], OBJECT as i8
                    ; jne >slow
                    ; cmp BYTE [rax + CLASS_OFFSET], Class::Array as i8
                    ; jne >slow
                    ; mov rcx, [rbx + r(i)]
                    ; mov rdx, rcx
                    ; shr rdx, 48
                    ; cmp edx, tag
                    ; jne >slow
                    // unsigned, so a negative index is past the end
                    ; cmp ecx, [rax + LENGTH_OFFSET]
                    ; jae >past
                    ; mov rax, [rax + INTERNAL_OFFSET]
                    ; mov ecx, ecx
                    ; mov rax, [rax + rcx * 8 + 8]
                    ; mov [rbx + r(d)], rax
                    ; jmp =>next
                    ; past:
                    ; test ecx, ecx
                    ; js >slow
                    ; mov QWORD [rbx + r(d)], Value::UNDEFINED.bits() as i32
                    ; jmp =>next
                    ; slow:
                    ; mov rdi, r12
                    ; mov esi, at as i32
                    ; mov rdx, [rbx + r(o)]
                    ; mov rcx, [rbx + r(i)]
                    ; mov rax, QWORD get_element_bits as *const () as i64
                    ; call rax
                    ; test rax, rax
                    ; jz >threw
                    ; mov [rbx + r(d)], rax
                    ; jmp =>next
                    ; threw:
                    ; mov eax, 1
                    ; jmp =>exit
                );
            }
            Op::SetElem { o, i, v } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov esi, at as i32
                    ; mov rdx, [rbx + r(o)]
                    ; mov rcx, [rbx + r(i)]
                    ; mov r8, [rbx + r(v)]
                    ; mov rax, QWORD set_element_bits as *const () as i64
                    ; call rax
                    ; test eax, eax
                    ; jz =>next
                    ; mov eax, 1
                    ; jmp =>exit
                );
            }
            // stores to an inline slot, existing or added
            Op::SetProp { o, v, .. } | Op::DefineProp { o, v, .. } => {
                cached!(o);
                let epoch = layout::EPOCH;
                // ponytail: no write barrier; the collector is not generational yet
                dynasm!(a
                    ; .arch x64
                    ; mov edx, [rcx + Cache::SLOT]
                    ; movzx esi, WORD [rax + CAPACITY_OFFSET]
                    ; cmp edx, esi
                    ; jae >far
                    ; mov rsi, [rcx + Cache::NEXT]
                    ; test rsi, rsi
                    ; jz >store
                    ; mov edi, [rcx + Cache::EPOCH]
                    ; cmp edi, [r12 + epoch]
                    ; jne >slow
                    ; mov [rax], rsi
                    ; store:
                    ; mov rsi, [rbx + r(v)]
                    ; mov [rax + rdx * 8 + INLINE_OFFSET], rsi
                    ; jmp =>next
                    // an existing property past the inline slots; adding one there is the helper's
                    ; far:
                    ; cmp QWORD [rcx + Cache::NEXT], 0
                    ; jne >slow
                    ; sub edx, esi
                    ; mov rax, [rax + OVERFLOW_OFFSET]
                    ; mov rsi, [rbx + r(v)]
                    ; mov [rax + rdx * 8 + 8], rsi
                    ; jmp =>next
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Binary {
                op:
                    op @ (Binary::Le
                    | Binary::Gt
                    | Binary::Ge
                    | Binary::Eq
                    | Binary::Ne
                    | Binary::BitAnd
                    | Binary::BitOr
                    | Binary::BitXor),
                d,
                a: x,
            } => {
                let Op::Rhs { b: y } = code[at + 1] else {
                    unreachable!("an operand")
                };
                let relational = matches!(op, Binary::Le | Binary::Gt | Binary::Ge);
                if relational {
                    ints!(x, y, float);
                } else {
                    ints!(x, y, slow);
                }
                match op {
                    Binary::BitAnd => dynasm!(a ; .arch x64 ; mov edx, eax ; and edx, ecx),
                    Binary::BitOr => dynasm!(a ; .arch x64 ; mov edx, eax ; or edx, ecx),
                    Binary::BitXor => dynasm!(a ; .arch x64 ; mov edx, eax ; xor edx, ecx),
                    _ => {
                        dynasm!(a ; .arch x64 ; xor edx, edx ; cmp eax, ecx);
                        match op {
                            Binary::Le => dynasm!(a ; .arch x64 ; setle dl),
                            Binary::Gt => dynasm!(a ; .arch x64 ; setg dl),
                            Binary::Ge => dynasm!(a ; .arch x64 ; setge dl),
                            Binary::Eq => dynasm!(a ; .arch x64 ; sete dl),
                            _ => dynasm!(a ; .arch x64 ; setne dl),
                        }
                    }
                }
                if matches!(op, Binary::BitAnd | Binary::BitOr | Binary::BitXor) {
                    dynasm!(a ; .arch x64 ; mov rax, QWORD int_tag ; or rdx, rax);
                } else {
                    dynasm!(a ; .arch x64 ; add rdx, Value::FALSE.bits() as i32);
                }
                dynasm!(a
                    ; .arch x64
                    ; mov [rbx + r(d)], rdx
                    ; jmp =>labels[at + 2]
                );
                if relational {
                    dynasm!(a ; .arch x64 ; float:);
                    double!(a, r(x), xmm0, tag);
                    double!(a, r(y), xmm1, tag);
                    dynasm!(a ; .arch x64 ; xor edx, edx);
                    match op {
                        Binary::Le => dynasm!(a ; .arch x64 ; ucomisd xmm1, xmm0 ; setae dl),
                        Binary::Gt => dynasm!(a ; .arch x64 ; ucomisd xmm0, xmm1 ; seta dl),
                        _ => dynasm!(a ; .arch x64 ; ucomisd xmm0, xmm1 ; setae dl),
                    }
                    dynasm!(a
                        ; .arch x64
                        ; add rdx, Value::FALSE.bits() as i32
                        ; mov [rbx + r(d)], rdx
                        ; jmp =>labels[at + 2]
                    );
                }
                dynasm!(a ; .arch x64 ; slow:);
                // two strings are loosely equal as they are strictly
                if matches!(op, Binary::Eq | Binary::Ne) {
                    let (same, differ) = if op == Binary::Eq {
                        (Value::TRUE, Value::FALSE)
                    } else {
                        (Value::FALSE, Value::TRUE)
                    };
                    strings!(x, y);
                    dynasm!(a
                        ; .arch x64
                        ; mov rax, QWORD equals_bits as *const () as i64
                        ; call rax
                        ; test eax, eax
                        ; mov rax, QWORD differ.bits() as i64
                        ; mov rdx, QWORD same.bits() as i64
                        ; cmovnz rax, rdx
                        ; mov [rbx + r(d)], rax
                        ; jmp =>labels[at + 2]
                        ; other:
                    );
                }
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::NewObject { d, size } => {
                dynasm!(a ; .arch x64 ; mov rdi, r12 ; mov esi, i32::from(size) ; mov rax, QWORD object_bits as *const () as i64 ; call rax ; mov [rbx + r(d)], rax);
            }
            Op::NewArray { d, size } => {
                dynasm!(a ; .arch x64 ; mov rdi, r12 ; mov esi, i32::from(size) ; mov rax, QWORD array_bits as *const () as i64 ; call rax ; mov [rbx + r(d)], rax);
            }
            Op::PushEnv { size } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov rsi, [rbx + r(env_reg)]
                    ; mov edx, i32::from(size)
                    ; mov rax, QWORD environment_bits as *const () as i64
                    ; call rax
                    ; mov [rbx + r(env_reg)], rax
                );
            }
            // an environment's first word is its parent
            Op::PopEnv => {
                dynasm!(a ; .arch x64 ; mov rax, [rbx + r(env_reg)] ; mov rax, [rax] ; mov [rbx + r(env_reg)], rax);
            }
            Op::Closure { d, f } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov esi, f as i32
                    ; mov rdx, [rbx + r(env_reg)]
                    ; mov rax, QWORD closure_bits as *const () as i64
                    ; call rax
                    ; mov [rbx + r(d)], rax
                );
            }
            Op::Push { a: list, v } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov rsi, [rbx + r(list)]
                    ; mov rdx, [rbx + r(v)]
                    ; mov rax, QWORD push_bits as *const () as i64
                    ; call rax
                    ; test eax, eax
                    ; jz =>next
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Mov { d, s } => {
                dynasm!(a ; .arch x64 ; mov rax, [rbx + r(s)] ; mov [rbx + r(d)], rax)
            }
            Op::Const { d, k } => store!(d, constants[k as usize].bits()),
            Op::Int { d, i } => store!(d, Value::int(i).bits()),
            Op::Undefined { d } => store!(d, Value::UNDEFINED.bits()),
            Op::Null { d } => store!(d, Value::NULL.bits()),
            Op::Bool { d, b } => store!(d, Value::bool(b).bits()),
            Op::Hole { d } => store!(d, Value::EMPTY.bits()),
            Op::Add { d, a: x, b: y } | Op::Sub { d, a: x, b: y } | Op::Lt { d, a: x, b: y } => {
                if matches!(op, Op::Lt { .. }) {
                    ints!(x, y, float);
                    dynasm!(a
                        ; .arch x64
                        ; xor edx, edx
                        ; cmp eax, ecx
                        ; setl dl
                        ; add rdx, Value::FALSE.bits() as i32
                        ; mov [rbx + r(d)], rdx
                        ; jmp =>next
                        ; float:
                    );
                    double!(a, r(x), xmm0, tag);
                    double!(a, r(y), xmm1, tag);
                    // unordered sets every flag, which `seta` reads as false
                    dynasm!(a
                        ; .arch x64
                        ; xor edx, edx
                        ; ucomisd xmm1, xmm0
                        ; seta dl
                        ; add rdx, Value::FALSE.bits() as i32
                        ; mov [rbx + r(d)], rdx
                        ; jmp =>next
                        ; slow:
                    );
                } else {
                    let what = if matches!(op, Op::Add { .. }) {
                        Arithmetic::Add
                    } else {
                        Arithmetic::Sub
                    };
                    arithmetic!(what, d, x, y, next);
                    if what == Arithmetic::Add {
                        strings!(x, y);
                        dynasm!(a
                            ; .arch x64
                            ; mov rdx, rsi
                            ; mov rsi, rdi
                            ; mov rdi, r12
                            ; mov rax, QWORD concat_bits as *const () as i64
                            ; call rax
                            ; test rax, rax
                            ; jz >other
                            ; mov [rbx + r(d)], rax
                            ; jmp =>next
                            ; other:
                        );
                    }
                }
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Binary {
                op: op @ (Binary::Mul | Binary::Div),
                d,
                a: x,
            } => {
                let Op::Rhs { b: y } = code[at + 1] else {
                    unreachable!("an operand")
                };
                let what = if op == Binary::Mul {
                    Arithmetic::Mul
                } else {
                    Arithmetic::Div
                };
                arithmetic!(what, d, x, y, labels[at + 2]);
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Unary {
                op: Unary::Number | Unary::Plus,
                d,
                a: x,
            } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(x)]
                    ; mov rdx, rax
                    ; shr rdx, 48
                    // the top bits of a number are 2 and up, of an int all but the last
                    ; cmp edx, 2
                    ; jb >slow
                    ; mov [rbx + r(d)], rax
                    ; jmp =>next
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Unary {
                op: Unary::Neg,
                d,
                a: x,
            } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(x)]
                    ; mov rdx, rax
                    ; shr rdx, 48
                    ; cmp edx, tag
                    ; jne >slow
                    // 0 negates to -0, and the least int has no opposite
                    ; test eax, 0x7fffffff
                    ; jz >slow
                    ; neg eax
                    ; mov rdx, QWORD int_tag
                    ; or rax, rdx
                    ; mov [rbx + r(d)], rax
                    ; jmp =>next
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Jump { to } => dynasm!(a ; .arch x64 ; jmp =>labels[to as usize]),
            Op::JumpFalse { c, to } | Op::JumpTrue { c, to } => {
                let target = labels[to as usize];
                let (jumps, stays) = if matches!(op, Op::JumpTrue { .. }) {
                    (Value::TRUE, Value::FALSE)
                } else {
                    (Value::FALSE, Value::TRUE)
                };
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, [rbx + r(c)]
                    ; cmp rdi, stays.bits() as i32
                    ; je =>next
                    ; cmp rdi, jumps.bits() as i32
                    ; je =>target
                    ; mov rax, QWORD truthy_bits as *const () as i64
                    ; call rax
                    ; cmp eax, i32::from(matches!(op, Op::JumpTrue { .. }))
                    ; je =>target
                );
            }
            // null and undefined differ in one bit
            Op::JumpNullish { c, to } | Op::JumpNotNullish { c, to } => {
                let target = labels[to as usize];
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(c)]
                    ; or rax, 8
                    ; cmp rax, Value::UNDEFINED.bits() as i32
                );
                if matches!(op, Op::JumpNullish { .. }) {
                    dynasm!(a ; .arch x64 ; je =>target);
                } else {
                    dynasm!(a ; .arch x64 ; jne =>target);
                }
            }
            Op::JumpNotUndefined { c, to } => dynasm!(a
                ; .arch x64
                ; cmp QWORD [rbx + r(c)], Value::UNDEFINED.bits() as i32
                ; jne =>labels[to as usize]
            ),
            Op::Next { .. } => call!(Some(labels[at + 2])),
            // push the frame here for a function that only binds its parameters
            Op::Call { d, base, argc } => {
                let next_pc = at as i32 + 1;
                // `a.push(v)` into an array with room, `s.charCodeAt(i)` inside the string, `Math.floor(x)`
                if argc == 1 {
                    dynasm!(a
                        ; .arch x64
                        ; mov rdx, QWORD NOT_CELL as i64
                        ; mov rax, [rbx + r(base)]
                        ; test rax, rdx
                        ; jnz >call
                        ; test rax, rax
                        ; jz >call
                        ; cmp BYTE [rax - 8], OBJECT as i8
                        ; jne >call
                        ; cmp BYTE [rax + CLASS_OFFSET], Class::Native as i8
                        ; jne >call
                        ; mov ecx, [rax + LENGTH_OFFSET]
                        ; cmp ecx, CHAR_CODE_AT as i32
                        ; je >unit
                        ; cmp ecx, FLOOR as i32
                        ; je >floor
                        ; cmp ecx, PUSH as i32
                        ; jne >call
                        ; mov rcx, [rbx + r(base) + 8]
                        ; test rcx, rdx
                        ; jnz >call
                        ; test rcx, rcx
                        ; jz >call
                        ; cmp BYTE [rcx - 8], OBJECT as i8
                        ; jne >call
                        ; cmp BYTE [rcx + CLASS_OFFSET], Class::Array as i8
                        ; jne >call
                        ; test BYTE [rcx + FLAGS_OFFSET], (NOT_EXTENSIBLE | FROZEN) as i8
                        ; jnz >call
                        ; mov rsi, [rcx + INTERNAL_OFFSET]
                        ; test rsi, rsi
                        ; jz >call
                        ; mov edx, [rcx + LENGTH_OFFSET]
                        // the elements: their capacity, then the values
                        ; cmp rdx, [rsi]
                        ; jae >call
                        ; mov rdi, [rbx + r(base) + 16]
                        ; mov [rsi + rdx * 8 + 8], rdi
                        ; inc edx
                        ; mov [rcx + LENGTH_OFFSET], edx
                        ; mov rax, QWORD int_tag
                        ; or rax, rdx
                        ; mov [rbx + r(d)], rax
                        ; jmp =>next
                        ; unit:
                        ; mov rcx, [rbx + r(base) + 8]
                        ; test rcx, rdx
                        ; jnz >call
                        ; cmp rcx, 0xf
                        ; jbe >call
                        ; cmp BYTE [rcx - 8], STRING as i8
                        ; jne >call
                        ; mov rax, [rbx + r(base) + 16]
                        ; mov rdx, rax
                        ; shr rdx, 48
                        ; cmp edx, tag
                        ; jne >call
                        // a negative index is a huge one unsigned
                        ; mov edx, eax
                        ; cmp rdx, [rcx]
                        ; jae >call
                        ; movzx eax, WORD [rcx + rdx * 2 + 8]
                        ; mov rdx, QWORD int_tag
                        ; or rax, rdx
                        ; mov [rbx + r(d)], rax
                        ; jmp =>next
                        ; floor:
                        ; mov rax, [rbx + r(base) + 16]
                        ; mov rdx, rax
                        ; shr rdx, 48
                        ; cmp edx, tag
                        ; jne >fraction
                        ; mov [rbx + r(d)], rax
                        ; jmp =>next
                        ; fraction:
                        ; sub edx, 2
                        ; cmp edx, 0xfffc
                        ; jae >call
                        ; mov rdx, QWORD DOUBLE_OFFSET as i64
                        ; sub rax, rdx
                        ; movq xmm0, rax
                        ; roundsd xmm0, xmm0, 1
                    );
                    number(&mut a, r(d), next);
                    dynasm!(a
                        ; .arch x64
                        ; call:
                    );
                }
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [rbx + r(base)]
                    ; mov rdx, QWORD NOT_CELL as i64
                    ; test rax, rdx
                    ; jnz >slow
                    ; test rax, rax
                    ; jz >slow
                    ; cmp BYTE [rax - 8], OBJECT as i8
                    ; jne >slow
                    ; cmp BYTE [rax + CLASS_OFFSET], Class::Function as i8
                    ; jne >slow
                    // rax: the closure, rsi: its code, rcx: its entries, rdx: its registers, r9: their end
                    ; mov rax, [rax + INTERNAL_OFFSET]
                    ; mov rsi, [rax + layout::CLOSURE_CODE]
                    ; test BYTE [rsi + layout::FLAGS], layout::SIMPLE
                    ; jz >slow
                    ; mov rcx, [rsi + layout::ENTRIES]
                    ; test rcx, rcx
                    ; jz >slow
                    ; cmp QWORD [r12 + layout::FRAMES_LEN], layout::MAX_FRAMES
                    ; jae >slow
                    ; lea rdx, [rbx + r(base)]
                    ; mov r8, [rsi + layout::REGISTERS]
                    ; lea r9, [rdx + r8 * 8]
                    ; mov r10, [r12 + layout::REGS_LEN]
                    ; mov r11, [r12 + layout::REGS]
                    ; lea r10, [r11 + r10 * 8]
                    ; cmp r9, r10
                    ; ja >slow
                    ; test BYTE [rsi + layout::FLAGS], layout::SLOPPY
                    ; jz >bound
                    ; mov r10, [rdx + 8]
                    ; or r10, 8
                    ; cmp r10, Value::UNDEFINED.bits() as i32
                    ; jne >bound
                    ; mov r10, [r12 + layout::GLOBAL]
                    ; mov [rdx + 8], r10
                    ; bound:
                    // missing arguments and the locals are undefined
                    ; mov r8, [rsi + layout::PARAMS]
                    ; mov edi, i32::from(argc)
                    ; cmp rdi, r8
                    ; cmova rdi, r8
                    ; lea rdi, [rdx + rdi * 8 + 16]
                    ; jmp >check
                    ; fill:
                    ; mov QWORD [rdi], Value::UNDEFINED.bits() as i32
                    ; add rdi, 8
                    ; check:
                    ; cmp rdi, r9
                    ; jb <fill
                    ; mov r10, [rax + layout::ENV]
                    ; mov [rdx + r8 * 8 + 16], r10
                    // the frame; r8: its base, r10: the caller's
                    ; imul rdi, [r12 + layout::FRAMES_LEN], layout::FRAME_SIZE
                    ; add rdi, [r12 + layout::FRAMES]
                    ; mov [rdi + layout::CODE], rsi
                    ; mov QWORD [rdi + layout::GENERATOR], 0
                    ; mov r8, rdx
                    ; sub r8, r11
                    ; shr r8, 3
                    ; mov [rdi + layout::BASE], r8
                    ; mov QWORD [rdi + layout::PC], next_pc
                    ; mov r10, rbx
                    ; sub r10, r11
                    ; shr r10, 3
                    ; add r10, i32::from(d)
                    ; mov [rdi + layout::RESULT], r10
                    ; mov QWORD [rdi + layout::NEW_TARGET], 0
                    ; inc QWORD [r12 + layout::FRAMES_LEN]
                    ; add r8, [rsi + layout::REGISTERS]
                    ; mov [r12 + layout::TOP], r8
                    ; mov rbx, rdx
                    ; jmp QWORD [rcx]
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>, call_helper);
            }
            // a return into compiled code of this run
            Op::Return { s } => {
                dynasm!(a
                    ; .arch x64
                    ; mov rax, [r12 + layout::FRAMES_LEN]
                    ; mov rdx, [r12 + layout::DEPTH]
                    ; inc rdx
                    ; cmp rax, rdx
                    ; jbe >slow
                    ; imul rdi, rax, layout::FRAME_SIZE
                    ; add rdi, [r12 + layout::FRAMES]
                    ; sub rdi, layout::FRAME_SIZE
                    ; cmp QWORD [rdi + layout::NEW_TARGET], 0
                    ; jne >slow
                    // rsi: the caller's code, rcx: its entries
                    ; mov rsi, [rdi - layout::FRAME_SIZE + layout::CODE]
                    ; mov rcx, [rsi + layout::ENTRIES]
                    ; test rcx, rcx
                    ; jz >slow
                    ; mov r9, [r12 + layout::REGS]
                    ; mov rax, [rbx + r(s)]
                    ; mov r8, [rdi + layout::RESULT]
                    ; mov [r9 + r8 * 8], rax
                    ; dec QWORD [r12 + layout::FRAMES_LEN]
                    ; mov r8, [rdi - layout::FRAME_SIZE + layout::BASE]
                    ; lea rbx, [r9 + r8 * 8]
                    ; add r8, [rsi + layout::REGISTERS]
                    ; mov [r12 + layout::TOP], r8
                    ; mov rdx, [rdi + layout::PC]
                    ; jmp QWORD [rcx + rdx * 8]
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>, return_helper);
            }
            // the operand of the instruction before, which its helper call consumes
            Op::Rhs { .. } => {}
            _ => call!(None::<dynasmrt::DynamicLabel>),
        }
    }
    let end = a.offset();
    dynasm!(a
        ; .arch x64
        ; =>labels[code.len()]
        ; jmp =>exit
        ; =>switch
        ; mov rbx, rdx
        ; jmp rax
        ; =>exit
        ; add rsp, 8
        ; pop r13
        ; pop r12
        ; pop rbx
        ; pop rbp
        ; ret
    );
    let buffer = a.finalize().ok()?;
    let entries = offsets
        .iter()
        .chain([&end])
        .map(|&at| buffer.ptr(at) as u64)
        .collect();
    Some(Native { buffer, entries })
}
