//! Baseline compiler: each bytecode instruction becomes x86-64 code. Frequent cases are inline; the rest call
//! [`helper`], which runs the instruction as the interpreter would. Native code runs one frame: a call, a return or
//! a throw goes back to Rust, which enters the code of whatever frame is now on top at its `pc`. So the frames and
//! the unwinding are the interpreter's.

use dynasmrt::{
    dynasm, x64::Assembler, AssemblyOffset, DynasmApi, DynasmLabelApi, ExecutableBuffer,
};

use crate::compile::{Op, Unary};
use crate::interp::{helper, truthy_bits, Vm};
use crate::value::Value;

pub(crate) struct Native {
    buffer: ExecutableBuffer,
    /// Where each instruction starts.
    offsets: Vec<AssemblyOffset>,
}

type Entry = unsafe extern "sysv64" fn(*mut Vm, *mut Value, *const u8);

impl Native {
    /// Run the top frame, whose registers are at `regs`, from instruction `pc`.
    ///
    /// # Safety
    /// The top frame of `vm` runs the code this was compiled from, and `pc` is where it stopped.
    pub unsafe fn run(&self, vm: *mut Vm, regs: *mut Value, pc: usize) {
        let entry: Entry = std::mem::transmute(self.buffer.ptr(AssemblyOffset(0)));
        entry(vm, regs, self.buffer.ptr(self.offsets[pc]));
    }
}

/// Compile `code`; `None` leaves the function to the interpreter.
pub(crate) fn compile(code: &[Op], constants: &[Value]) -> Option<Native> {
    let mut a = Assembler::new().ok()?;
    let labels: Vec<_> = (0..=code.len()).map(|_| a.new_dynamic_label()).collect();
    let exit = a.new_dynamic_label();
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
            ($target:expr) => {{
                dynasm!(a
                    ; .arch x64
                    ; mov rdi, r12
                    ; mov esi, at as i32
                    ; mov rax, QWORD helper as *const () as i64
                    ; call rax
                    ; cmp eax, 1
                    ; je =>exit
                );
                if let Some(target) = $target {
                    dynasm!(a ; .arch x64 ; cmp eax, 2 ; je =>target);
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
        match op {
            Op::Mov { d, s } => {
                dynasm!(a ; .arch x64 ; mov rax, [rbx + r(s)] ; mov [rbx + r(d)], rax)
            }
            Op::Const { d, k } => store!(d, constants[k as usize].bits()),
            Op::Int { d, i } => store!(d, Value::int(i).bits()),
            Op::Undefined { d } => store!(d, Value::UNDEFINED.bits()),
            Op::Null { d } => store!(d, Value::NULL.bits()),
            Op::Bool { d, b } => store!(d, Value::bool(b).bits()),
            Op::Hole { d } => store!(d, Value::EMPTY.bits()),
            Op::Add { d, a: x, b: y } | Op::Sub { d, a: x, b: y } => {
                ints!(x, y, slow);
                dynasm!(a ; .arch x64 ; mov edx, eax);
                if matches!(op, Op::Add { .. }) {
                    dynasm!(a ; .arch x64 ; add edx, ecx);
                } else {
                    dynasm!(a ; .arch x64 ; sub edx, ecx);
                }
                dynasm!(a
                    ; .arch x64
                    ; jo >slow
                    ; mov rax, QWORD int_tag
                    ; or rax, rdx
                    ; mov [rbx + r(d)], rax
                    ; jmp =>next
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Lt { d, a: x, b: y } => {
                ints!(x, y, slow);
                dynasm!(a
                    ; .arch x64
                    ; xor edx, edx
                    ; cmp eax, ecx
                    ; setl dl
                    ; add rdx, Value::FALSE.bits() as i32
                    ; mov [rbx + r(d)], rdx
                    ; jmp =>next
                    ; slow:
                );
                call!(None::<dynasmrt::DynamicLabel>);
            }
            Op::Unary {
                op: Unary::Number,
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
            Op::JumpNotNullish { to, .. }
            | Op::JumpNullish { to, .. }
            | Op::JumpNotUndefined { to, .. } => {
                call!(Some(labels[to as usize]))
            }
            Op::Next { .. } => call!(Some(labels[at + 2])),
            // the operand of the instruction before, which its helper call consumes
            Op::Rhs { .. } => {}
            _ => call!(None::<dynasmrt::DynamicLabel>),
        }
    }
    dynasm!(a
        ; .arch x64
        ; =>labels[code.len()]
        ; =>exit
        ; add rsp, 8
        ; pop r13
        ; pop r12
        ; pop rbx
        ; pop rbp
        ; ret
    );
    let buffer = a.finalize().ok()?;
    Some(Native { buffer, offsets })
}
