//! The bytecode loop. A JS call pushes a [`Frame`] and stays in the loop; a native that calls back into JS starts a
//! nested loop. A thrown value is an `Err` that unwinds frames to the nearest handler.
//!
//! Registers live in the heap's register file, so the collector sees them; a frame's window starts at the caller's
//! call block, which makes the arguments the callee's parameter registers without a copy.

use crate::builtins::{APPLY, CALL};
use crate::cache::Cache;
use crate::compile::{Compiler, Constant, Function, FunctionKind, MethodKind, Op};
use crate::heap::{CellType, Heap};
use crate::object::{object, Class, ACCESSOR, FIXED, FROZEN, HIDDEN, NOT_EXTENSIBLE, READONLY};
use crate::ops::{self, nullish, truthy};
use crate::string::{description, is_private, is_string, is_symbol, key_units, units};
use crate::typed::{view, View};
use crate::value::Value;
use crate::{Runtime, CLOSURE, ENV, GENERATOR, SLOTS};
use std::cell::{Cell, OnceCell};

/// A thrown value is the error.
pub(crate) type R<T> = Result<T, Value>;

const MAX_DEPTH: usize = 6000;

/// Environment payload: parent, count, values.
pub(crate) const ENV_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        t.value(*p.cast::<Value>());
        let n = p.add(8).cast::<usize>().read();
        for i in 0..n {
            t.value(*p.add(16).cast::<Value>().add(i));
        }
    },
    finalize: None,
};

/// Closure payload: the environment, the home object for `super`, then the function's index.
pub(crate) const CLOSURE_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        t.value(*p.cast::<Value>());
        t.value(*p.cast::<Value>().add(1));
    },
    finalize: None,
};

/// What a suspended generator or async function goes on from. Its cell is the generator object's `internal`.
struct Suspended {
    code: *const Code,
    registers: Vec<Value>,
    /// After the `Yield`, and where `next` goes on instead.
    pc: usize,
    next: usize,
    /// The `Yield`'s register for what resumes it; none before the first.
    sent: Option<u16>,
    running: bool,
    /// Whether the frame left by `Yield` this time.
    yielded: bool,
    done: bool,
}

pub(crate) const GENERATOR_TYPE: CellType = CellType {
    trace: |p, t| unsafe {
        if let Some(state) = p.cast::<*mut Suspended>().read().as_ref() {
            state.registers.iter().for_each(|&v| t.value(v));
        }
    },
    finalize: Some(|p| unsafe {
        let state = p.cast::<*mut Suspended>().read();
        if !state.is_null() {
            drop(Box::from_raw(state));
        }
    }),
};

/// # Safety
/// `v` is a live generator state cell.
unsafe fn suspended<'a>(v: Value) -> &'a mut Suspended {
    &mut **v
        .as_cell()
        .expect("a state is a cell")
        .cast::<*mut Suspended>()
}

#[repr(C)]
struct Closure {
    env: Value,
    home: Value,
    function: usize,
    code: *const Code,
}

unsafe fn closure_of<'a>(f: Value) -> &'a mut Closure {
    &mut *object(f)
        .internal
        .as_cell()
        .expect("a closure")
        .cast::<Closure>()
}

/// What a conversion of an object would rather have.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hint {
    Default,
    Number,
    String,
}

pub(crate) enum Flow {
    Next,
    /// Another frame is on top.
    Reload,
    /// The frames are back down to where the run started.
    Return(Value),
}

/// What native code calls back into.
#[cfg(target_arch = "x86_64")]
pub(crate) mod helpers {
    use super::*;

    /// What native code does after a helper.
    #[repr(C)]
    pub(crate) struct Then {
        /// 0: go on; 1: leave the native code; 2: `pc` moved, so branch; anything else: the address to continue at.
        pub to: u64,
        /// The registers that go with that address.
        pub regs: *mut Value,
    }

    impl Then {
        fn new(to: u64) -> Then {
            Then {
                to,
                regs: std::ptr::null_mut(),
            }
        }
    }

    /// Continue in the top frame, natively if its code is compiled.
    unsafe fn switch(vm: &mut Vm) -> Then {
        let frame = *vm.frames.last().expect("a frame");
        match (*frame.code).native() {
            Some(native) => Then {
                to: native.address(vm.pc),
                regs: vm.rt.heap.regs.as_mut_ptr().add(frame.base),
            },
            None => Then::new(1),
        }
    }

    /// [`helper`] for `Call`, the frequent one of its kind, without the rest of `step` around it.
    pub(crate) unsafe extern "sysv64" fn call_helper(vm: *mut Vm, at: usize) -> Then {
        let vm = &mut *vm;
        let frame = *vm.frames.last().expect("a frame");
        let Op::Call { d, base, argc } = (&(*frame.code).f.code)[at] else {
            unreachable!("a call")
        };
        vm.pc = at + 1;
        let (base, result) = (frame.base + base as usize, frame.base + d as usize);
        // a native function needs none of what `enter` sets up
        let callee = vm.rt.heap.regs[base];
        if vm.class(callee) == Some(Class::Native) && !matches!(object(callee).length, CALL | APPLY)
        {
            return match vm.native(callee, base, argc as usize, result, Value::EMPTY) {
                Ok(()) => Then::new(0),
                Err(thrown) => {
                    vm.thrown = Some(thrown);
                    Then::new(1)
                }
            };
        }
        match vm.enter(base, argc as usize, result, Value::EMPTY) {
            Ok(true) => switch(vm),
            Ok(false) => Then::new(0),
            Err(thrown) => {
                vm.thrown = Some(thrown);
                Then::new(1)
            }
        }
    }

    /// [`helper`] for `Return`.
    pub(crate) unsafe extern "sysv64" fn return_helper(vm: *mut Vm, at: usize) -> Then {
        let state = &mut *vm;
        let frame = *state.frames.last().expect("a frame");
        // a construction picks its result: `step` does that
        if frame.new_target != Value::EMPTY || state.frames.len() <= state.depth + 1 {
            return helper(vm, at);
        }
        let Op::Return { s } = (&(*frame.code).f.code)[at] else {
            unreachable!("a return")
        };
        let value = state.rt.heap.regs[frame.base + s as usize];
        state.frames.pop();
        state.pc = frame.pc;
        let caller = state.frames.last().expect("a caller");
        state.rt.heap.top = caller.base + (*caller.code).f.registers as usize;
        state.rt.heap.regs[frame.result] = value;
        switch(state)
    }

    /// Run instruction `at` of the top frame for native code.
    pub(crate) unsafe extern "sysv64" fn helper(vm: *mut Vm, at: usize) -> Then {
        let vm = &mut *vm;
        let frame = *vm.frames.last().expect("a frame");
        let code = &*frame.code;
        let r = vm.rt.heap.regs.as_mut_ptr().add(frame.base);
        vm.pc = at + 1;
        match vm.step(&frame, code, r, vm.depth, code.f.code[at]) {
            Ok(Flow::Next) => Then::new(if vm.pc == at + 1 { 0 } else { 2 }),
            // another frame: stay native if its code is compiled
            Ok(Flow::Reload) => switch(vm),
            Ok(Flow::Return(value)) => {
                vm.returned = Some(value);
                Then::new(1)
            }
            Err(thrown) => {
                vm.thrown = Some(thrown);
                Then::new(1)
            }
        }
    }

    pub(crate) extern "sysv64" fn truthy_bits(v: Value) -> u32 {
        u32::from(truthy(v))
    }

    pub(crate) extern "sysv64" fn equals_bits(a: Value, b: Value) -> u32 {
        u32::from(crate::ops::strict_equals(a, b))
    }

    /// Two strings joined, or `EMPTY` for the helper to report that they are too long.
    pub(crate) unsafe extern "sysv64" fn concat_bits(vm: *mut Vm, a: Value, b: Value) -> Value {
        (*vm).rt.concat(a, b).unwrap_or(Value::EMPTY)
    }

    // Allocations, which throw nothing: what they are given is in registers, so it survives a collection.

    pub(crate) unsafe extern "sysv64" fn object_bits(vm: *mut Vm, size: usize) -> Value {
        let vm = &mut *vm;
        vm.rt.object(vm.object_proto, size)
    }

    pub(crate) unsafe extern "sysv64" fn array_bits(vm: *mut Vm, size: usize) -> Value {
        (*vm).array(size)
    }

    pub(crate) unsafe extern "sysv64" fn environment_bits(
        vm: *mut Vm,
        parent: Value,
        size: usize,
    ) -> Value {
        (*vm).environment(parent, size)
    }

    pub(crate) unsafe extern "sysv64" fn closure_bits(
        vm: *mut Vm,
        function: usize,
        env: Value,
    ) -> Value {
        (*vm).closure(function, env)
    }

    /// An element of an array literal; nonzero leaves it to the helper to throw.
    pub(crate) unsafe extern "sysv64" fn push_bits(vm: *mut Vm, a: Value, v: Value) -> u32 {
        u32::from((*vm).push(a, v).is_err())
    }

    /// `o[i]` for instruction `at`; `EMPTY` when it threw.
    pub(crate) unsafe extern "sysv64" fn get_element_bits(
        vm: *mut Vm,
        at: usize,
        o: Value,
        i: Value,
    ) -> Value {
        let vm = &mut *vm;
        vm.pc = at + 1;
        vm.get_element(o, i).unwrap_or_else(|thrown| {
            vm.thrown = Some(thrown);
            Value::EMPTY
        })
    }

    /// `o[i] = v` for instruction `at`; nonzero when it threw.
    pub(crate) unsafe extern "sysv64" fn set_element_bits(
        vm: *mut Vm,
        at: usize,
        o: Value,
        i: Value,
        v: Value,
    ) -> u32 {
        let vm = &mut *vm;
        vm.pc = at + 1;
        match vm.set_element(o, i, v) {
            Ok(()) => 0,
            Err(thrown) => {
                vm.thrown = Some(thrown);
                1
            }
        }
    }

    pub(crate) unsafe extern "sysv64" fn type_of_bits(vm: *mut Vm, v: Value) -> Value {
        let vm = &*vm;
        vm.names.types[vm.type_index(v)]
    }
}

/// What native code reads of a function to call it and to return into it.
#[repr(C)]
struct Head {
    /// The address of each instruction's native code, or null.
    entries: Cell<*const u64>,
    registers: usize,
    params: usize,
    flags: u64,
}

/// A call binds nothing but its parameters and `this`.
const SIMPLE: u64 = 1;
/// A missing receiver becomes the global object.
const SLOPPY: u64 = 2;

impl Head {
    fn new(f: &Function) -> Head {
        let simple = !matches!(f.kind, FunctionKind::Base | FunctionKind::Derived)
            && !f.rest
            && !f.arguments;
        let sloppy = !f.strict && f.kind != FunctionKind::Arrow;
        Head {
            entries: Cell::new(std::ptr::null()),
            registers: f.registers.into(),
            params: f.params.into(),
            flags: u64::from(simple) * SIMPLE + u64::from(sloppy) * SLOPPY,
        }
    }
}

#[repr(C)]
struct Code {
    head: Head,
    f: Function,
    /// Retained for the life of the VM.
    constants: Vec<Value>,
    // ponytail: one per instruction, most unused; number the property sites if code memory matters
    caches: Box<[Cell<Cache>]>,
    #[cfg(target_arch = "x86_64")]
    native: OnceCell<Option<crate::jit::Native>>,
    /// How often the interpreter has run it.
    heat: Cell<u32>,
}

#[cfg(target_arch = "x86_64")]
impl Code {
    fn native(&self) -> Option<&crate::jit::Native> {
        self.native.get()?.as_ref()
    }

    /// The native code, compiling it once the function has been run `after` times.
    fn tier_up(&self, after: u32) -> Option<&crate::jit::Native> {
        if self.native.get().is_none() {
            let heat = self.heat.get();
            if heat < after {
                self.heat.set(heat + 1);
                return None;
            }
            let env_reg = 2 + self.f.params;
            let native = crate::jit::compile(&self.f.code, env_reg, &self.constants, &self.caches);
            if let Some(native) = &native {
                self.head.entries.set(native.entries());
            }
            let _ = self.native.set(native);
        }
        self.native()
    }
}

/// The call stack. It never grows, so native code pushes and pops it in place.
#[repr(C)]
struct Frames {
    ptr: *mut Frame,
    len: usize,
    store: Box<[Frame]>,
}

impl Frames {
    fn new() -> Frames {
        let empty = Frame {
            code: std::ptr::null(),
            generator: Value::EMPTY,
            base: 0,
            pc: 0,
            result: 0,
            new_target: Value::EMPTY,
        };
        let mut store = vec![empty; MAX_DEPTH].into_boxed_slice();
        Frames {
            ptr: store.as_mut_ptr(),
            len: 0,
            store,
        }
    }

    fn len(&self) -> usize {
        self.len
    }

    fn last(&self) -> Option<&Frame> {
        self.len.checked_sub(1).map(|i| {
            // SAFETY: the first `len` frames of `store`, which `ptr` points to.
            unsafe { &*self.ptr.add(i) }
        })
    }

    /// The callers have checked that `len` is below `MAX_DEPTH`.
    fn push(&mut self, frame: Frame) {
        debug_assert!(self.len < self.store.len());
        // SAFETY: as in `last`, within the store.
        unsafe { self.ptr.add(self.len).write(frame) };
        self.len += 1;
    }

    fn pop(&mut self) {
        self.len = self.len.saturating_sub(1);
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Frame {
    code: *const Code,
    /// The state cell of a resumed generator, or empty.
    generator: Value,
    base: usize,
    /// Where the caller resumes, and the absolute register its result goes to.
    pc: usize,
    result: usize,
    /// The constructor `new` named, or empty for a call.
    new_target: Value,
}

pub(crate) struct Vm {
    pub rt: Runtime,
    // boxed so frames can point into it while it grows
    #[allow(clippy::vec_box)]
    code: Vec<Box<Code>>,
    frames: Frames,
    /// The register file of `rt.heap`, for native code.
    regs: *mut Value,
    regs_len: usize,
    pc: usize,
    pub global: Value,
    pub object_proto: Value,
    pub function_proto: Value,
    pub array_proto: Value,
    pub string_proto: Value,
    pub number_proto: Value,
    pub symbol_proto: Value,
    pub boolean_proto: Value,
    /// Functions of the prelude the VM calls: 0 a regular expression literal, 1 the driver of an async function,
    /// 2 the stepper of `yield*`, 3 the job queue's drain,
    /// 4 the object a tagged template gets.
    pub intrinsics: [Value; 5],
    pub generator_proto: Value,
    pub iterator_symbol: Value,
    pub to_primitive_symbol: Value,
    seed: u64,
    pub error_proto: Value,
    pub names: Names,
    pub out: String,
    /// `new_target` of the native running a construction.
    pub native_new_target: Value,
    /// Compile functions to native code.
    jit: Option<u32>,
    /// The frame count the current run returns at, and what a helper leaves for it.
    depth: usize,
    thrown: Option<Value>,
    returned: Option<Value>,
}

const TYPES: [&str; 7] = [
    "number",
    "string",
    "boolean",
    "symbol",
    "undefined",
    "function",
    "object",
];

/// Atoms the VM looks up itself.
#[derive(Clone, Copy)]
pub(crate) struct Names {
    pub index: Value,
    pub input: Value,
    pub groups: Value,
    pub last_index: Value,
    /// The atoms `typeof` gives, as in [`TYPES`].
    pub types: [Value; 7],
    pub prototype: Value,
    pub constructor: Value,
    pub message: Value,
    pub next: Value,
    pub done: Value,
    pub value: Value,
}

/// What a script did: its console output and, if it failed, why.
pub struct Outcome {
    pub out: String,
    pub error: Option<String>,
}

/// Compile and run a classic script. `stress` collects at every allocation; `jit` runs native code where the
/// target has a compiler for it.
pub fn run_script(source: &str, stress: bool, jit: Option<u32>) -> Outcome {
    let fail = |error| Outcome {
        out: String::new(),
        error: Some(error),
    };
    let module = match thaw_parser::parse_javascript_script(source) {
        Ok(m) => m,
        Err(e) => return fail(format!("SyntaxError: {e}")),
    };
    let functions = match Compiler::program(&module) {
        Ok(f) => f,
        Err(e) => return fail(e),
    };
    let prelude = thaw_parser::parse_javascript_script(include_str!("prelude.js"))
        .expect("the prelude parses");
    let prelude = Compiler::program(&prelude).expect("the prelude compiles");
    Runtime::run(stress, |rt| {
        // SAFETY: the VM is a local of this frame, and what it keeps outside the stack is retained.
        let mut vm = Vm::new(std::mem::replace(rt, Runtime::empty()), jit);
        // stress is for the script: collecting at each of the prelude's allocations finds nothing new
        let stress = std::mem::replace(&mut vm.rt.heap.stress, false);
        // SAFETY: as above.
        unsafe { vm.load(prelude) };
        vm.rt.heap.stress = stress;
        let error = match unsafe { vm.script(functions).and_then(|_| vm.drain()) } {
            Ok(_) => None,
            Err(thrown) => Some(format!("Uncaught {}", vm.describe(thrown))),
        };
        Outcome {
            out: std::mem::take(&mut vm.out),
            error,
        }
    })
}

/// Keep a cell alive for the life of the runtime (a holder the collector does not scan).
fn pin(v: Value) -> Value {
    if let Some(p) = v.as_cell() {
        // SAFETY: a value just made or otherwise live.
        unsafe { Heap::retain(p) };
    }
    v
}

// the `to_*` names are the specification's abstract operations
#[allow(clippy::wrong_self_convention)]
impl Vm {
    fn new(mut rt: Runtime, jit: Option<u32>) -> Vm {
        let object_proto = pin(rt.object(Value::NULL, 8));
        let names = Names {
            index: rt.atom("index"),
            input: rt.atom("input"),
            groups: rt.atom("groups"),
            last_index: rt.atom("lastIndex"),
            types: TYPES.map(|name| rt.atom(name)),
            prototype: rt.atom("prototype"),
            constructor: rt.atom("constructor"),
            message: rt.atom("message"),
            next: rt.atom("next"),
            done: rt.atom("done"),
            value: rt.atom("value"),
        };
        let mut vm = Vm {
            names,
            intrinsics: [Value::UNDEFINED; 5],
            generator_proto: pin(rt.object(object_proto, 4)),
            native_new_target: Value::EMPTY,
            jit,
            depth: 0,
            thrown: None,
            returned: None,
            function_proto: pin(rt.object(object_proto, 4)),
            array_proto: pin(rt.object(object_proto, 8)),
            string_proto: pin(rt.object(object_proto, 8)),
            number_proto: pin(rt.object(object_proto, 4)),
            symbol_proto: pin(rt.object(object_proto, 4)),
            boolean_proto: pin(rt.object(object_proto, 4)),
            to_primitive_symbol: {
                let description = rt.atom("Symbol.toPrimitive");
                pin(rt.symbol(description))
            },
            iterator_symbol: {
                let description = rt.atom("Symbol.iterator");
                pin(rt.symbol(description))
            },
            seed: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos() as u64 | 1),
            error_proto: pin(rt.object(object_proto, 4)),
            global: pin(rt.object(object_proto, 16)),
            object_proto,
            rt,
            code: Vec::new(),
            frames: Frames::new(),
            regs: std::ptr::null_mut(),
            regs_len: 0,
            pc: 0,
            out: String::new(),
        };
        vm.regs = vm.rt.heap.regs.as_mut_ptr();
        vm.regs_len = vm.rt.heap.regs.len();
        crate::builtins::install(&mut vm);
        vm
    }

    /// Run the prelude, then hide what it was given.
    unsafe fn load(&mut self, prelude: Vec<Function>) {
        if let Err(thrown) = self.script(prelude) {
            panic!("the prelude: {}", self.describe(thrown));
        }
        let core = self.rt.atom("__core");
        self.rt.delete(self.global, core);
    }

    /// Run the jobs the script queued, and those they queue.
    unsafe fn drain(&mut self) -> R<Value> {
        self.call(self.intrinsics[3], Value::UNDEFINED, &[])
    }

    /// xorshift64*, as a double in [0, 1).
    pub fn random(&mut self) -> f64 {
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        (self.seed.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }

    pub unsafe fn script(&mut self, functions: Vec<Function>) -> R<Value> {
        // the functions of earlier scripts come first
        let first = self.code.len();
        for mut f in functions {
            for op in &mut f.code {
                if let Op::Closure { f, .. } = op {
                    *f += first as u32;
                }
            }
            let constants: Vec<Value> = f
                .constants
                .iter()
                .map(|c| match c {
                    Constant::Number(n) => Value::number(*n),
                    // short literals are what code compares and looks up: an atom is told apart by its address
                    // ponytail: long ones stay plain, the atom table would hold a second copy
                    Constant::String(u) if u.len() > 64 => pin(self.rt.string(u)),
                    Constant::String(u) => self.rt.atom_units(u),
                    Constant::Atom(u) => self.rt.atom_units(u),
                })
                .collect();
            let caches: Box<[Cell<Cache>]> = vec![Cell::new(Cache::EMPTY); f.code.len()].into();
            self.code.push(Box::new(Code {
                head: Head::new(&f),
                f,
                constants,
                caches,
                #[cfg(target_arch = "x86_64")]
                #[cfg(target_arch = "x86_64")]
                native: OnceCell::new(),
                #[cfg(target_arch = "x86_64")]
                heat: Cell::new(0),
            }));
        }
        let main = self.closure(first, Value::EMPTY);
        let this = self.plain();
        self.call(main, this, &[])
    }

    // ---- objects

    pub fn plain(&mut self) -> Value {
        self.rt.object(self.object_proto, 4)
    }

    pub fn class(&self, v: Value) -> Option<Class> {
        let p = v.as_cell()?;
        // SAFETY: a live cell.
        unsafe { (Heap::kind(p) == crate::OBJECT).then(|| object(v).class) }
    }

    pub fn callable(&self, v: Value) -> bool {
        matches!(self.class(v), Some(Class::Function | Class::Native))
    }

    unsafe fn environment(&mut self, parent: Value, size: usize) -> Value {
        let p = self.rt.heap.alloc(ENV, 16 + size * 8).as_ptr();
        p.cast::<Value>().write(parent);
        p.add(8).cast::<usize>().write(size);
        std::hint::black_box(parent);
        Value::cell(p)
    }

    unsafe fn closure(&mut self, function: usize, env: Value) -> Value {
        let o = self.rt.object(self.function_proto, 2);
        let cell = self
            .rt
            .heap
            .alloc(CLOSURE, std::mem::size_of::<Closure>())
            .as_ptr();
        cell.cast::<Closure>().write(Closure {
            env,
            home: Value::EMPTY,
            function,
            code: &*self.code[function],
        });
        object(o).class = Class::Function;
        object(o).internal = Value::cell(cell);
        // ponytail: every constructor gets its `prototype` now; make it on first use
        let f = &self.code[function].f;
        if f.generator {
            let prototype = self.rt.object(self.generator_proto, 2);
            self.rt.define(o, self.names.prototype, prototype, HIDDEN);
        } else if !f.is_async && !matches!(f.kind, FunctionKind::Arrow | FunctionKind::Method) {
            let prototype = self.plain();
            self.rt.define(prototype, self.names.constructor, o, HIDDEN);
            self.rt.define(o, self.names.prototype, prototype, HIDDEN);
        }
        std::hint::black_box(env);
        o
    }

    /// The elements of an array.
    pub unsafe fn elements<'a>(&self, a: Value) -> &'a mut [Value] {
        let o = object(a);
        match o.internal.as_cell() {
            Some(p) => std::slice::from_raw_parts_mut(p.add(8).cast::<Value>(), o.length as usize),
            None => &mut [],
        }
    }

    pub unsafe fn array(&mut self, capacity: usize) -> Value {
        let a = self.rt.object(self.array_proto, 0);
        object(a).class = Class::Array;
        if capacity > 0 {
            self.grow(a, capacity);
        }
        a
    }

    unsafe fn grow(&mut self, a: Value, capacity: usize) {
        let new = self.rt.heap.alloc(SLOTS, 8 + capacity * 8).as_ptr();
        new.cast::<usize>().write(capacity);
        let old = self.elements(a);
        new.add(8)
            .cast::<Value>()
            .copy_from_nonoverlapping(old.as_ptr(), old.len());
        object(a).internal = Value::cell(new);
        std::hint::black_box(a);
    }

    pub unsafe fn resize(&mut self, a: Value, length: usize) -> R<()> {
        if object(a).flags & (NOT_EXTENSIBLE | FROZEN) != 0 && length != object(a).length as usize {
            return Err(self.type_error("Cannot change the length of a non-extensible array"));
        }
        // ponytail: arrays are dense; a sparse tail when a program needs one
        if length > 1 << 24 {
            return Err(self.error("RangeError", "Invalid array length"));
        }
        let old = object(a).length as usize;
        let capacity = object(a)
            .internal
            .as_cell()
            .map_or(0, |p| p.cast::<usize>().read());
        if length > capacity {
            self.grow(a, length.max(capacity * 2).max(4));
        }
        object(a).length = length.max(old) as u32;
        let all = self.elements(a);
        all[old.min(length)..].fill(Value::UNDEFINED);
        object(a).length = length as u32;
        Ok(())
    }

    pub unsafe fn push(&mut self, a: Value, v: Value) -> R<()> {
        let n = object(a).length as usize;
        self.resize(a, n + 1)?;
        self.elements(a)[n] = v;
        Ok(())
    }

    // ---- errors

    pub fn string(&mut self, s: &str) -> Value {
        let units: Vec<u16> = s.encode_utf16().collect();
        self.rt.string(&units)
    }

    /// A new error object of the named constructor.
    pub fn error(&mut self, name: &str, message: &str) -> Value {
        // SAFETY: the global object and what it holds are live.
        unsafe {
            let key = self.rt.atom(name);
            let proto_key = self.names.prototype;
            let proto = self
                .rt
                .get(self.global, key)
                .and_then(|c| self.rt.get(c, proto_key));
            let e = self.rt.object(proto.unwrap_or(self.error_proto), 2);
            object(e).class = Class::Error;
            let message = self.string(message);
            let key = self.names.message;
            self.rt.define(e, key, message, HIDDEN);
            e
        }
    }

    fn type_error(&mut self, message: &str) -> Value {
        self.error("TypeError", message)
    }

    /// How an uncaught value is reported.
    pub fn describe(&mut self, v: Value) -> String {
        if is_symbol(v) {
            // SAFETY: a live symbol and its description.
            let d = unsafe { description(v) };
            let d = if d == Value::UNDEFINED {
                String::new()
            } else {
                ops::text(d)
            };
            return format!("Symbol({d})");
        }
        match self.to_string(v) {
            Ok(s) => ops::text(s),
            Err(_) => "value".into(),
        }
    }

    // ---- conversions

    pub fn type_of(&self, v: Value) -> &'static str {
        TYPES[self.type_index(v)]
    }

    /// Where `typeof v` is in [`TYPES`].
    fn type_index(&self, v: Value) -> usize {
        if v.as_number().is_some() {
            0
        } else if is_string(v) {
            1
        } else if v.as_bool().is_some() {
            2
        } else if is_symbol(v) {
            3
        } else if v == Value::UNDEFINED {
            4
        } else if self.callable(v) {
            5
        } else {
            6
        }
    }

    pub unsafe fn to_primitive(&mut self, v: Value, hint: Hint) -> R<Value> {
        if self.class(v).is_none() {
            return Ok(v);
        }
        let exotic = self.get(v, self.to_primitive_symbol)?;
        if !nullish(exotic) {
            let text = match hint {
                Hint::Default => "default",
                Hint::Number => "number",
                Hint::String => "string",
            };
            let text = self.string(text);
            let result = self.call(exotic, v, &[text])?;
            if self.class(result).is_none() {
                return Ok(result);
            }
            return Err(self.type_error("Cannot convert object to primitive value"));
        }
        let order = if hint == Hint::String {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        for name in order {
            let key = self.rt.atom(name);
            let method = self.get(v, key)?;
            if self.callable(method) {
                let result = self.call(method, v, &[])?;
                if self.class(result).is_none() {
                    return Ok(result);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    pub fn to_number(&mut self, v: Value) -> R<f64> {
        if let Some(n) = v.as_number() {
            return Ok(n);
        }
        if is_symbol(v) {
            return Err(self.type_error("Cannot convert a Symbol value to a number"));
        }
        Ok(match v {
            Value::TRUE => 1.0,
            Value::FALSE | Value::NULL => 0.0,
            Value::UNDEFINED => f64::NAN,
            _ if is_string(v) => ops::string_to_number(&ops::text(v)),
            // SAFETY: a live object.
            _ => {
                let p = unsafe { self.to_primitive(v, Hint::Number)? };
                self.to_number(p)?
            }
        })
    }

    pub fn to_string(&mut self, v: Value) -> R<Value> {
        if is_string(v) {
            return Ok(v);
        }
        if let Some(n) = v.as_number() {
            // the atoms of small indices are kept: nothing to format or allocate
            if (0.0..1024.0).contains(&n) && n.fract() == 0.0 {
                return Ok(self.rt.index_atom(n as u32));
            }
            let s = ops::number_to_string(n);
            return Ok(self.string(&s));
        }
        if is_symbol(v) {
            return Err(self.type_error("Cannot convert a Symbol value to a string"));
        }
        Ok(match v {
            Value::TRUE => self.string("true"),
            Value::FALSE => self.string("false"),
            Value::NULL => self.string("null"),
            Value::UNDEFINED => self.string("undefined"),
            // SAFETY: a live object.
            _ => {
                let p = unsafe { self.to_primitive(v, Hint::String)? };
                self.to_string(p)?
            }
        })
    }

    pub unsafe fn property_key(&mut self, v: Value) -> R<Value> {
        if is_symbol(v) {
            return Ok(v);
        }
        if let Some(n) = v.as_int().filter(|n| *n >= 0) {
            return Ok(self.rt.index_atom(n as u32));
        }
        let s = self.to_string(v)?;
        Ok(self.rt.atom_of(s))
    }

    // ---- properties

    /// `o[key]` for a property key: an atom or a symbol.
    pub unsafe fn get(&mut self, o: Value, key: Value) -> R<Value> {
        let name = key_units(key);
        let holder = match self.class(o) {
            Some(Class::Typed) => {
                let view = view(object(o).internal).expect("a view");
                if name == LENGTH {
                    return Ok(Value::number(view.length as f64));
                }
                if let Some(i) = index_of(name) {
                    return Ok(if i < view.length {
                        view.get(i)
                    } else {
                        Value::UNDEFINED
                    });
                }
                o
            }
            Some(Class::Array) => {
                if name == LENGTH {
                    return Ok(Value::number(object(o).length as f64));
                }
                if let Some(i) = index_of(name) {
                    return Ok(self.elements(o).get(i).copied().unwrap_or(Value::UNDEFINED));
                }
                o
            }
            Some(_) => o,
            None if is_string(o) => {
                if name == LENGTH {
                    return Ok(Value::number(units(o).len() as f64));
                }
                if let Some(i) = index_of(name) {
                    let unit = units(o).get(i).copied();
                    return Ok(unit.map_or(Value::UNDEFINED, |u| self.rt.string(&[u])));
                }
                self.string_proto
            }
            None if o.is_number() => self.number_proto,
            None if is_symbol(o) => self.symbol_proto,
            None if o.as_bool().is_some() => self.boolean_proto,
            None if nullish(o) => {
                let what = if o == Value::NULL {
                    "null"
                } else {
                    "undefined"
                };
                let name = String::from_utf16_lossy(name);
                return Err(self.type_error(&format!(
                    "Cannot read properties of {what} (reading '{name}')"
                )));
            }
            None => self.object_proto,
        };
        match self.rt.lookup(holder, key) {
            Some((value, attrs)) => self.value_of(value, attrs, o),
            None => self.intrinsic(o, key),
        }
    }

    #[inline(never)]
    unsafe fn get_miss(&mut self, o: Value, key: Value, site: &Cell<Cache>) -> R<Value> {
        let value = self.get(o, key)?;
        if self.rt.is_object(o) {
            if let Some(c) = self.rt.load_cache(o, key) {
                c.install(site);
            }
        } else if is_string(o) {
            if let Some(c) = self.rt.string_cache(self.string_proto, key) {
                c.install(site);
            }
        }
        std::hint::black_box(value);
        Ok(value)
    }

    #[inline(never)]
    unsafe fn set_miss(&mut self, o: Value, key: Value, v: Value, site: &Cell<Cache>) -> R<()> {
        let before = self.rt.is_object(o).then(|| self.rt.shape_of(o));
        // the old shape may be garbage once `o` has its new one
        self.set(o, key, v)?;
        if let Some(before) = before {
            std::hint::black_box(before);
            if let Some(c) = self.rt.store_cache(o, key, before) {
                c.install(site);
            }
        }
        Ok(())
    }

    /// What a found slot reads as, with `this` as the receiver of a getter.
    unsafe fn value_of(&mut self, value: Value, attrs: u8, this: Value) -> R<Value> {
        if attrs & ACCESSOR == 0 {
            return Ok(value);
        }
        let getter = self.elements(value)[0];
        if getter == Value::UNDEFINED {
            return Ok(Value::UNDEFINED);
        }
        self.call(getter, this, &[])
    }

    /// `name` and `length` of functions, which are not stored as properties.
    unsafe fn intrinsic(&mut self, o: Value, key: Value) -> R<Value> {
        let name = key_units(key);
        if name != NAME && name != LENGTH {
            return Ok(Value::UNDEFINED);
        }
        match self.class(o) {
            Some(Class::Function) => {
                let f = &self.code[closure_of(o).function].f;
                if name == LENGTH {
                    return Ok(Value::int(f.length as i32));
                }
                let text = f.name.clone();
                Ok(self.rt.string(&text))
            }
            Some(Class::Native) => {
                Err(self.error("Error", "unsupported: name or length of a builtin"))
            }
            _ => Ok(Value::UNDEFINED),
        }
    }

    /// Whether the running function is strict code.
    unsafe fn strict(&self) -> bool {
        self.frames.last().is_some_and(|f| (*f.code).f.strict)
    }

    pub unsafe fn set(&mut self, o: Value, key: Value, v: Value) -> R<()> {
        if let (Some(view), Some(i)) = (self.typed(o), index_of(key_units(key))) {
            let number = self.to_number(v)?;
            if i < view.length {
                view.set(i, number);
            }
            return Ok(());
        }
        match self.class(o) {
            Some(Class::Array) => {
                let name = key_units(key);
                if name == LENGTH {
                    let n = self.to_number(v)?;
                    if n < 0.0 || n.fract() != 0.0 {
                        return Err(self.error("RangeError", "Invalid array length"));
                    }
                    return self.resize(o, n as usize);
                }
                if let Some(i) = index_of(name) {
                    if object(o).flags & FROZEN != 0 {
                        return self.refuse("Cannot assign to read only property", name);
                    }
                    if i >= object(o).length as usize {
                        self.resize(o, i + 1)?;
                    }
                    self.elements(o)[i] = v;
                    return Ok(());
                }
                self.write(o, key, v)?;
            }
            Some(_) => {
                let own = self.rt.own(o, key);
                let found = match own {
                    Some(found) => Some(found),
                    None => {
                        let proto = self.rt.proto(o);
                        self.rt.lookup(proto, key)
                    }
                };
                match found {
                    Some((pair, attrs)) if attrs & ACCESSOR != 0 => {
                        let setter = self.elements(pair)[1];
                        if setter != Value::UNDEFINED {
                            self.call(setter, o, &[v])?;
                        } else if self.strict() {
                            let name = String::from_utf16_lossy(units(key));
                            return Err(self.type_error(&format!(
                                "Cannot set property {name} which has only a getter"
                            )));
                        }
                    }
                    Some((_, attrs)) if attrs & READONLY != 0 => {
                        return self.refuse("Cannot assign to read only property", key_units(key));
                    }
                    _ => self.write(o, key, v)?,
                }
            }
            None if nullish(o) => {
                let what = if o == Value::NULL {
                    "null"
                } else {
                    "undefined"
                };
                let name = String::from_utf16_lossy(units(key));
                return Err(self.type_error(&format!(
                    "Cannot set properties of {what} (setting '{name}')"
                )));
            }
            None => {}
        }
        Ok(())
    }

    /// Set or add a data property that nothing forbids assigning to.
    unsafe fn write(&mut self, o: Value, key: Value, v: Value) -> R<()> {
        match self.rt.own(o, key) {
            Some((_, attrs)) if attrs & READONLY != 0 => {
                self.refuse("Cannot assign to read only property", key_units(key))
            }
            None if object(o).flags & NOT_EXTENSIBLE != 0 => self.refuse(
                "Cannot add property to a non-extensible object:",
                key_units(key),
            ),
            _ => {
                self.rt.set(o, key, v);
                Ok(())
            }
        }
    }

    /// A change that is not allowed: strict code throws, other code goes on.
    unsafe fn refuse(&mut self, what: &str, name: &[u16]) -> R<()> {
        if !self.strict() {
            return Ok(());
        }
        let name = String::from_utf16_lossy(name);
        Err(self.type_error(&format!("{what} '{name}'")))
    }

    // ---- iteration and copying

    /// An array to iterate `v` by.
    /// The elements of `v` as an array: `v` itself if it is one.
    // ponytail: arrays and strings do not look up `Symbol.iterator`, and others are drained before the first item is
    // used (destructuring an endless iterator never ends); step lazily when generators need it
    pub unsafe fn iterable(&mut self, v: Value) -> R<Value> {
        if self.class(v) == Some(Class::Array) {
            return Ok(v);
        }
        if !is_string(v) {
            let it = self.iterator(v)?;
            let out = self.array(0);
            while let Some(item) = self.iterator_step(it)? {
                self.push(out, item)?;
            }
            std::hint::black_box(it);
            return Ok(out);
        }
        let out = self.array(units(v).len());
        let mut at = 0;
        while at < units(v).len() {
            let rest = &units(v)[at..];
            let pair = rest.len() > 1
                && (0xd800..0xdc00).contains(&rest[0])
                && (0xdc00..0xe000).contains(&rest[1]);
            let part = rest[..1 + usize::from(pair)].to_vec();
            at += part.len();
            let s = self.rt.string(&part);
            self.push(out, s)?;
        }
        std::hint::black_box(v);
        Ok(out)
    }

    unsafe fn iterator(&mut self, v: Value) -> R<Value> {
        let method = if nullish(v) {
            Value::UNDEFINED
        } else {
            self.get(v, self.iterator_symbol)?
        };
        if !self.callable(method) {
            let what = self.type_of(v);
            return Err(self.type_error(&format!("{what} is not iterable")));
        }
        let it = self.call(method, v, &[])?;
        if self.class(it).is_none() {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        }
        Ok(it)
    }

    // ponytail: `return` is not called when a loop leaves early
    unsafe fn iterator_step(&mut self, it: Value) -> R<Option<Value>> {
        let next = self.get(it, self.names.next)?;
        if !self.callable(next) {
            return Err(self.type_error("next is not a function"));
        }
        let result = self.call(next, it, &[])?;
        if self.class(result).is_none() {
            return Err(self.type_error("Iterator result is not an object"));
        }
        let done = self.get(result, self.names.done)?;
        let item = if truthy(done) {
            None
        } else {
            Some(self.get(result, self.names.value)?)
        };
        std::hint::black_box(result);
        Ok(item)
    }

    /// The own enumerable string keys of `o` in property order: indices ascending, then the rest as added.
    pub unsafe fn own_keys(&mut self, o: Value) -> Vec<Value> {
        // an ordinary object without index keys is its shape's list as it is
        if self
            .class(o)
            .is_some_and(|c| !matches!(c, Class::Array | Class::Typed))
        {
            let mut keys = self.rt.enumerable(o);
            keys.retain(|&k| !is_symbol(k));
            if keys.iter().all(|&k| index_of(units(k)).is_none()) {
                return keys;
            }
        }
        let mut named = Vec::new();
        let mut indices: Vec<(usize, Value)> = Vec::new();
        let count = match self.class(o) {
            Some(Class::Array) => object(o).length as usize,
            Some(Class::Typed) => self.typed(o).map_or(0, |v| v.length),
            None if is_string(o) => units(o).len(),
            _ => 0,
        };
        for i in 0..count {
            indices.push((i, self.rt.index_atom(i as u32)));
        }
        if self.class(o).is_some() {
            for key in self.rt.enumerable(o) {
                if is_symbol(key) {
                    continue;
                }
                match index_of(units(key)) {
                    Some(i) => indices.push((i, key)),
                    None => named.push(key),
                }
            }
        }
        indices.sort_by_key(|&(i, _)| i);
        indices.into_iter().map(|(_, k)| k).chain(named).collect()
    }

    /// `for (k in v)`: the keys along the prototype chain.
    unsafe fn for_in_keys(&mut self, v: Value) -> R<Value> {
        // ponytail: keys deleted during the loop are still visited
        let out = self.array(0);
        let mut seen = std::collections::HashSet::new();
        let mut at = v;
        while at.as_cell().is_some() {
            for key in self.own_keys(at) {
                if seen.insert(key.bits()) {
                    self.push(out, key)?;
                }
            }
            if self.class(at).is_none() {
                break;
            }
            at = self.rt.proto(at);
        }
        Ok(out)
    }

    /// Copy the own enumerable properties of `from` onto the object `to`, but for the keys in `except`.
    unsafe fn copy(&mut self, from: Value, to: Value, except: &[Value]) -> R<()> {
        if nullish(from) {
            return Ok(());
        }
        // an ordinary object with neither symbols nor indices has its keys in order already
        let ordinary = (self.class(from) == Some(Class::Plain))
            .then(|| self.rt.enumerable(from))
            .filter(|keys| {
                keys.iter()
                    .all(|&k| !is_symbol(k) && index_of(units(k)).is_none())
            });
        let keys = ordinary.unwrap_or_else(|| {
            let mut keys = self.own_keys(from);
            if self.class(from).is_some() {
                keys.extend(
                    self.rt
                        .enumerable(from)
                        .into_iter()
                        .filter(|&k| is_symbol(k)),
                );
            }
            keys
        });
        // the symbols are only in `from` and this `Vec`, which the collector does not see
        // ponytail: a getter that deletes a later symbol key and collects would free it
        for key in keys {
            if !except.contains(&key) {
                let v = self.get(from, key)?;
                self.rt.define(to, key, v, 0);
                std::hint::black_box(v);
            }
        }
        Ok(())
    }

    /// Put the elements of `list` in the argument registers of the call block at `base`.
    unsafe fn spread_arguments(&mut self, base: usize, list: Value) -> R<usize> {
        let items = self.elements(list);
        let end = base + 2 + items.len();
        if end > self.rt.heap.regs.len() {
            return Err(self.error("RangeError", "Maximum call stack size exceeded"));
        }
        self.rt.heap.regs[base + 2..end].copy_from_slice(items);
        self.rt.heap.top = self.rt.heap.top.max(end);
        std::hint::black_box(list);
        Ok(items.len())
    }

    // ---- classes

    unsafe fn link_class(&mut self, c: Value, parent: Value) -> R<()> {
        let (prototype, _) = self.rt.own(c, self.names.prototype).expect("a constructor");
        closure_of(c).home = prototype;
        if parent == Value::EMPTY {
            return Ok(());
        }
        if parent == Value::NULL {
            self.rt.set_proto(prototype, Value::NULL);
            return Ok(());
        }
        if !self.callable(parent) {
            return Err(self.type_error("Class extends value is not a constructor or null"));
        }
        let parent_prototype = self.get(parent, self.names.prototype)?;
        if parent_prototype != Value::NULL && self.class(parent_prototype).is_none() {
            return Err(
                self.type_error("Class extends value does not have valid prototype property")
            );
        }
        self.rt.set_proto(c, parent);
        self.rt.set_proto(prototype, parent_prototype);
        Ok(())
    }

    unsafe fn define_method(&mut self, o: Value, key: Value, f: Value, kind: MethodKind) {
        use MethodKind as M;
        closure_of(f).home = o;
        let hidden = if matches!(kind, M::ClassMethod | M::ClassGet | M::ClassSet) {
            HIDDEN
        } else {
            0
        };
        let at = match kind {
            M::Method | M::ClassMethod => return self.rt.define(o, key, f, hidden),
            M::Get | M::ClassGet => 0,
            M::Set | M::ClassSet => 1,
        };
        let pair = match self.rt.own(o, key) {
            Some((pair, attrs)) if attrs & ACCESSOR != 0 => pair,
            _ => {
                let pair = self.array(2);
                for _ in 0..2 {
                    let _ = self.push(pair, Value::UNDEFINED);
                }
                self.rt.define(o, key, pair, ACCESSOR | hidden);
                pair
            }
        };
        self.elements(pair)[at] = f;
        std::hint::black_box(f);
    }

    unsafe fn super_get(&mut self, callee: Value, this: Value, key: Value) -> R<Value> {
        let home = closure_of(callee).home;
        if home == Value::EMPTY {
            return Err(self.error("Error", "unsupported: super outside a method"));
        }
        let parent = self.rt.proto(home);
        if parent.as_cell().is_none() {
            return Err(self.type_error("Cannot read properties of null"));
        }
        match self.rt.lookup(parent, key) {
            Some((value, attrs)) => self.value_of(value, attrs, this),
            None => Ok(Value::UNDEFINED),
        }
    }

    /// The view of a typed array.
    pub unsafe fn typed<'a>(&self, o: Value) -> Option<&'a View> {
        match self.class(o) {
            Some(Class::Typed) => view(object(o).internal),
            _ => None,
        }
    }

    unsafe fn get_element(&mut self, o: Value, i: Value) -> R<Value> {
        if let (Some(n), Some(view)) = (i.as_int(), self.typed(o)) {
            if let Ok(n) = usize::try_from(n) {
                return Ok(if n < view.length {
                    view.get(n)
                } else {
                    Value::UNDEFINED
                });
            }
        }
        if let (Some(n), Some(Class::Array)) = (i.as_int(), self.class(o)) {
            if let Some(&v) = usize::try_from(n)
                .ok()
                .and_then(|n| self.elements(o).get(n))
            {
                return Ok(v);
            }
        }
        // a character of a string, without making a key of the index
        if let Some(n) = i.as_int().filter(|_| is_string(o)) {
            if let Some(&unit) = usize::try_from(n).ok().and_then(|n| units(o).get(n)) {
                return Ok(match unit {
                    0..=255 => self.rt.atom_units(&[unit]),
                    _ => self.rt.string(&[unit]),
                });
            }
        }
        if nullish(o) {
            let what = if o == Value::NULL {
                "null"
            } else {
                "undefined"
            };
            return Err(self.type_error(&format!("Cannot read properties of {what}")));
        }
        let key = self.property_key(i)?;
        self.brand(o, key)?;
        self.get(o, key)
    }

    /// A private member is only there on an object it was added to.
    unsafe fn brand(&mut self, o: Value, key: Value) -> R<()> {
        if is_private(key) && (self.class(o).is_none() || self.rt.own(o, key).is_none()) {
            return Err(self.type_error(
                "Cannot access a private member of an object whose class did not declare it",
            ));
        }
        Ok(())
    }

    unsafe fn set_element(&mut self, o: Value, i: Value, v: Value) -> R<()> {
        if let (Some(n), Some(view)) = (i.as_int(), self.typed(o)) {
            if let Ok(n) = usize::try_from(n) {
                let number = self.to_number(v)?;
                if n < view.length {
                    view.set(n, number);
                }
                return Ok(());
            }
        }
        if let (Some(n), Some(Class::Array)) = (i.as_int(), self.class(o)) {
            if let Some(slot) = usize::try_from(n)
                .ok()
                .and_then(|n| self.elements(o).get_mut(n))
                .filter(|_| object(o).flags & FROZEN == 0)
            {
                *slot = v;
                return Ok(());
            }
        }
        let key = self.property_key(i)?;
        self.brand(o, key)?;
        self.set(o, key, v)
    }

    // ---- operators

    unsafe fn add(&mut self, a: Value, b: Value) -> R<Value> {
        let a = self.to_primitive(a, Hint::Default)?;
        let b = self.to_primitive(b, Hint::Default)?;
        if is_string(a) || is_string(b) {
            let a = self.to_string(a)?;
            let b = self.to_string(b)?;
            return match self.rt.concat(a, b) {
                Some(joined) => Ok(joined),
                None => Err(self.error("RangeError", "Invalid string length")),
            };
        }
        Ok(Value::number(self.to_number(a)? + self.to_number(b)?))
    }

    /// The abstract relational comparison; `None` when a NaN makes it undefined.
    unsafe fn less(&mut self, a: Value, b: Value, a_first: bool) -> R<Option<bool>> {
        let (a, b) = if a_first {
            let a = self.to_primitive(a, Hint::Number)?;
            (a, self.to_primitive(b, Hint::Number)?)
        } else {
            let b = self.to_primitive(b, Hint::Number)?;
            (self.to_primitive(a, Hint::Number)?, b)
        };
        if is_string(a) && is_string(b) {
            return Ok(Some(units(a) < units(b)));
        }
        let (x, y) = (self.to_number(a)?, self.to_number(b)?);
        Ok((!x.is_nan() && !y.is_nan()).then_some(x < y))
    }

    unsafe fn loose_equals(&mut self, a: Value, b: Value) -> R<bool> {
        let (oa, ob) = (self.class(a).is_some(), self.class(b).is_some());
        if nullish(a) || nullish(b) {
            return Ok(nullish(a) && nullish(b));
        }
        if oa && ob {
            return Ok(a == b);
        }
        if oa || ob {
            let (a, b) = (
                self.to_primitive(a, Hint::Default)?,
                self.to_primitive(b, Hint::Default)?,
            );
            return self.loose_equals(a, b);
        }
        if is_string(a) && is_string(b) {
            return Ok(ops::strict_equals(a, b));
        }
        Ok(self.to_number(a)? == self.to_number(b)?)
    }

    unsafe fn instance_of(&mut self, v: Value, constructor: Value) -> R<bool> {
        if !self.callable(constructor) {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        let target = self.get(constructor, self.names.prototype)?;
        if self.class(v).is_none() {
            return Ok(false);
        }
        let mut at = self.rt.proto(v);
        while at.as_cell().is_some() {
            if at == target {
                return Ok(true);
            }
            at = self.rt.proto(at);
        }
        Ok(false)
    }

    unsafe fn binary(&mut self, op: crate::compile::Binary, a: Value, b: Value) -> R<Value> {
        use crate::compile::Binary as B;
        Ok(match op {
            B::Mul | B::Div | B::Mod | B::Exp => {
                let (x, y) = (self.to_number(a)?, self.to_number(b)?);
                Value::number(match op {
                    B::Mul => x * y,
                    B::Div => x / y,
                    B::Mod => x % y,
                    // unlike `pow`, 1 ** NaN and (-1) ** Infinity are NaN
                    _ if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) => f64::NAN,
                    _ => x.powf(y),
                })
            }
            B::BitAnd | B::BitOr | B::BitXor | B::Shl | B::Shr | B::UShr => {
                let x = ops::to_int32(self.to_number(a)?);
                let y = ops::to_int32(self.to_number(b)?);
                match op {
                    B::BitAnd => Value::int(x & y),
                    B::BitOr => Value::int(x | y),
                    B::BitXor => Value::int(x ^ y),
                    B::Shl => Value::int(x.wrapping_shl(y as u32)),
                    B::Shr => Value::int(x.wrapping_shr(y as u32)),
                    _ => Value::number((x as u32).wrapping_shr(y as u32) as f64),
                }
            }
            B::Gt => Value::bool(self.less(b, a, false)? == Some(true)),
            B::Le => Value::bool(self.less(b, a, false)? == Some(false)),
            B::Ge => Value::bool(self.less(a, b, true)? == Some(false)),
            B::Eq => Value::bool(self.loose_equals(a, b)?),
            B::Ne => Value::bool(!self.loose_equals(a, b)?),
            B::StrictEq => Value::bool(ops::strict_equals(a, b)),
            B::StrictNe => Value::bool(!ops::strict_equals(a, b)),
            B::In => {
                if self.class(b).is_none() {
                    return Err(self.type_error("Cannot use 'in' operator on a non-object"));
                }
                // an element an array has, without making a key of the index
                let element = a.as_int().filter(|_| self.class(b) == Some(Class::Array));
                if element.is_some_and(|i| i >= 0 && (i as u32) < object(b).length) {
                    return Ok(Value::TRUE);
                }
                let key = self.property_key(a)?;
                let array = self.class(b) == Some(Class::Array)
                    && (key_units(key) == LENGTH
                        || index_of(key_units(key)).is_some_and(|i| i < object(b).length as usize));
                // a private name is never inherited
                if is_private(key) {
                    return Ok(Value::bool(self.rt.own(b, key).is_some()));
                }
                let element = self.typed(b).is_some_and(|v| {
                    key_units(key) == LENGTH
                        || index_of(key_units(key)).is_some_and(|i| i < v.length)
                });
                Value::bool(element || array || self.rt.get(b, key).is_some())
            }
            B::InstanceOf => Value::bool(self.instance_of(a, b)?),
        })
    }

    // ---- calls

    /// Call `callee` from Rust (the script, a conversion, a native's callback).
    pub unsafe fn call(&mut self, callee: Value, this: Value, args: &[Value]) -> R<Value> {
        let base = self.rt.heap.top;
        if base + args.len() + 2 > self.rt.heap.regs.len() {
            return Err(self.error("RangeError", "Maximum call stack size exceeded"));
        }
        self.rt.heap.regs[base] = callee;
        self.rt.heap.regs[base + 1] = this;
        self.rt.heap.regs[base + 2..base + 2 + args.len()].copy_from_slice(args);
        self.rt.heap.top = base + 2 + args.len();
        let depth = self.frames.len();
        let pc = self.pc;
        let result = match self.enter(base, args.len(), base, Value::EMPTY) {
            Ok(true) => self.run(depth),
            Ok(false) => Ok(self.rt.heap.regs[base]),
            Err(e) => Err(e),
        };
        self.pc = pc;
        self.rt.heap.top = base;
        result
    }

    /// Start the call whose block is at `base`. `true` pushed a frame; a native has already put its result in
    /// register `result`.
    unsafe fn enter(
        &mut self,
        base: usize,
        argc: usize,
        result: usize,
        new_target: Value,
    ) -> R<bool> {
        let callee = self.rt.heap.regs[base];
        match self.class(callee) {
            Some(Class::Function) => {
                let closure = closure_of(callee);
                let env = closure.env;
                let code: *const Code = &*self.code[closure.function];
                let f = &(*code).f;
                let kind = f.kind;
                if new_target == Value::EMPTY
                    && matches!(kind, FunctionKind::Base | FunctionKind::Derived)
                {
                    let name = String::from_utf16_lossy(&f.name);
                    return Err(self.type_error(&format!(
                        "Class constructor {name} cannot be invoked without 'new'"
                    )));
                }
                let params = f.params as usize;
                let end = base + f.registers as usize;
                if self.frames.len() >= MAX_DEPTH || end > self.rt.heap.regs.len() {
                    return Err(self.error("RangeError", "Maximum call stack size exceeded"));
                }
                // the rest parameter and `arguments` are gathered before their registers are cleared
                let given = params - usize::from(f.rest) - usize::from(f.arguments);
                let (mut rest, mut all) = (None, None);
                if f.rest || f.arguments {
                    self.rt.heap.top = self.rt.heap.top.max(base + 2 + argc);
                    if f.rest {
                        rest = Some(self.gather(base + 2 + given, argc.saturating_sub(given))?);
                    }
                    // ponytail: an array, not an exotic arguments object; `Array.isArray` tells them apart
                    if f.arguments {
                        all = Some(self.gather(base + 2, argc)?);
                    }
                }
                // a sloppy function called without a receiver sees the global object
                let this = &mut self.rt.heap.regs[base + 1];
                if !f.strict && kind != FunctionKind::Arrow && nullish(*this) {
                    *this = self.global;
                }
                // missing arguments, the environment and the locals
                let from = base + 2 + argc.min(given);
                self.rt.heap.regs[from..end].fill(Value::UNDEFINED);
                if let Some(list) = rest {
                    self.rt.heap.regs[base + 2 + given] = list;
                }
                if let Some(list) = all {
                    self.rt.heap.regs[base + 2 + params - 1] = list;
                }
                self.rt.heap.regs[base + 2 + params] = env;
                self.frames.push(Frame {
                    code,
                    generator: Value::EMPTY,
                    base,
                    pc: self.pc,
                    result,
                    new_target,
                });
                self.rt.heap.top = end;
                self.pc = 0;
                Ok(true)
            }
            // `f.call(this, a, b)`: move everything down a register and call `f`
            Some(Class::Native) if object(callee).length == CALL => {
                if argc == 0 {
                    self.rt.heap.regs[base] = self.rt.heap.regs[base + 1];
                    self.rt.heap.regs[base + 1] = Value::UNDEFINED;
                } else {
                    self.rt
                        .heap
                        .regs
                        .copy_within(base + 1..base + 2 + argc, base);
                }
                self.enter(base, argc.saturating_sub(1), result, new_target)
            }
            Some(Class::Native) if object(callee).length == APPLY => {
                let given = |i: usize| match i < argc {
                    true => self.rt.heap.regs[base + 2 + i],
                    false => Value::UNDEFINED,
                };
                let (this, list) = (given(0), given(1));
                self.rt.heap.regs[base] = self.rt.heap.regs[base + 1];
                self.rt.heap.regs[base + 1] = this;
                let argc = if nullish(list) {
                    0
                } else if self.class(list) == Some(Class::Array) {
                    self.spread_arguments(base, list)?
                } else {
                    return Err(self.error("Error", "unsupported: apply with an array-like"));
                };
                self.enter(base, argc, result, new_target)
            }
            Some(Class::Native) => {
                self.native(callee, base, argc, result, new_target)?;
                Ok(false)
            }
            _ => {
                let what = self.type_of(callee);
                Err(self.type_error(&format!("{what} is not a function")))
            }
        }
    }

    /// Run the native function `callee` on the call block at `base`.
    #[inline]
    unsafe fn native(
        &mut self,
        callee: Value,
        base: usize,
        argc: usize,
        result: usize,
        new_target: Value,
    ) -> R<()> {
        let native = crate::builtins::NATIVES[object(callee).length as usize];
        let this = self.rt.heap.regs[base + 1];
        let top = self.rt.heap.top;
        self.rt.heap.top = top.max(base + 2 + argc);
        // the slice stays valid: the register file never moves
        let args = std::slice::from_raw_parts(self.rt.heap.regs.as_ptr().add(base + 2), argc);
        let outer = std::mem::replace(&mut self.native_new_target, new_target);
        let value = native(self, callee, this, args);
        self.native_new_target = outer;
        self.rt.heap.top = top;
        self.rt.heap.regs[result] = value?;
        Ok(())
    }

    /// An array of the `count` registers from `from`.
    unsafe fn gather(&mut self, from: usize, count: usize) -> R<Value> {
        let list = self.array(count);
        for i in 0..count {
            let v = self.rt.heap.regs[from + i];
            self.push(list, v)?;
        }
        Ok(list)
    }

    unsafe fn parent_constructor(&mut self, callee: Value, this: Value) -> R<Value> {
        if this != Value::EMPTY {
            return Err(self.error(
                "ReferenceError",
                "Super constructor may only be called once",
            ));
        }
        Ok(self.rt.proto(callee))
    }

    /// `new`, and `super(...)` with the outer `new_target`.
    unsafe fn construct(
        &mut self,
        base: usize,
        argc: usize,
        result: usize,
        new_target: Value,
    ) -> R<bool> {
        let callee = self.rt.heap.regs[base];
        let kind = match self.class(callee) {
            Some(Class::Function) => {
                let f = &self.code[closure_of(callee).function].f;
                if f.generator || f.is_async {
                    return Err(self.type_error("value is not a constructor"));
                }
                Some(f.kind)
            }
            Some(Class::Native) if self.rt.own(callee, self.names.prototype).is_some() => None,
            _ => return Err(self.type_error("value is not a constructor")),
        };
        match kind {
            Some(FunctionKind::Arrow | FunctionKind::Method) => {
                return Err(self.type_error("value is not a constructor"));
            }
            Some(FunctionKind::Derived) => self.rt.heap.regs[base + 1] = Value::EMPTY,
            Some(FunctionKind::Normal | FunctionKind::Base) => {
                let proto = self.get(new_target, self.names.prototype)?;
                let proto = if self.class(proto).is_some() {
                    proto
                } else {
                    self.object_proto
                };
                self.rt.heap.regs[base + 1] = self.rt.object(proto, 4);
            }
            None => {}
        }
        self.enter(base, argc, result, new_target)
    }

    /// Run until the frames are back down to `depth`, returning the last result.
    unsafe fn run(&mut self, depth: usize) -> R<Value> {
        loop {
            match self.dispatch(depth) {
                Ok(v) => return Ok(v),
                Err(thrown) => self.unwind(depth, thrown)?,
            }
        }
    }

    unsafe fn unwind(&mut self, depth: usize, thrown: Value) -> R<()> {
        while self.frames.len() > depth {
            let frame = *self.frames.last().expect("a frame");
            let code = &*frame.code;
            // `pc` is past the instruction that threw
            let at = self.pc as u32 - 1;
            if let Some(h) = code.f.handlers.iter().find(|h| h.start <= at && at < h.end) {
                self.rt.heap.regs[frame.base + h.reg as usize] = thrown;
                self.rt.heap.top = frame.base + code.f.registers as usize;
                self.pc = h.target as usize;
                return Ok(());
            }
            self.frames.pop();
            self.pc = frame.pc;
        }
        Err(thrown)
    }

    /// Run frames until they are back down to `depth`, natively where compiled.
    unsafe fn dispatch(&mut self, depth: usize) -> R<Value> {
        // reloaded whenever the current frame changes
        'frame: loop {
            let frame = *self.frames.last().expect("a frame");
            let code = &*frame.code;
            let r = self.rt.heap.regs.as_mut_ptr().add(frame.base);
            #[cfg(target_arch = "x86_64")]
            if let Some(native) = self.jit.and_then(|after| code.tier_up(after)) {
                let outer = std::mem::replace(&mut self.depth, depth);
                native.run(self, r, self.pc);
                self.depth = outer;
                if let Some(thrown) = self.thrown.take() {
                    return Err(thrown);
                }
                if let Some(value) = self.returned.take() {
                    return Ok(value);
                }
                continue 'frame;
            }
            loop {
                let op = *code.f.code.get_unchecked(self.pc);
                self.pc += 1;
                match self.step(&frame, code, r, depth, op)? {
                    Flow::Next => {}
                    Flow::Reload => continue 'frame,
                    Flow::Return(value) => return Ok(value),
                }
            }
        }
    }

    /// Take the top frame off with its result.
    unsafe fn leave(&mut self, frame: Frame, value: Value, depth: usize) -> Flow {
        self.frames.pop();
        self.pc = frame.pc;
        match self.frames.last() {
            Some(caller) if self.frames.len() > depth => {
                self.rt.heap.top = caller.base + (*caller.code).f.registers as usize;
                self.rt.heap.regs[frame.result] = value;
                Flow::Reload
            }
            _ => Flow::Return(value),
        }
    }

    /// The generator object, or for an async function the promise, of the frame that has just been entered.
    unsafe fn suspend(&mut self, frame: &Frame, asynchronous: bool) -> R<Value> {
        let registers = (*frame.code).f.registers as usize;
        let proto = if asynchronous {
            self.generator_proto
        } else {
            let callee = self.rt.heap.regs[frame.base];
            let proto = self.get(callee, self.names.prototype)?;
            match self.class(proto) {
                Some(_) => proto,
                None => self.generator_proto,
            }
        };
        let object_ = self.rt.object(proto, 2);
        let cell = self.rt.heap.alloc(GENERATOR, 8).as_ptr();
        let state = Box::new(Suspended {
            code: frame.code,
            registers: self.rt.heap.regs[frame.base..frame.base + registers].to_vec(),
            pc: self.pc,
            next: self.pc,
            sent: None,
            running: false,
            yielded: false,
            done: false,
        });
        cell.cast::<*mut Suspended>().write(Box::into_raw(state));
        object(object_).internal = Value::cell(cell);
        if !asynchronous {
            return Ok(object_);
        }
        let promise = self.call(self.intrinsics[1], Value::UNDEFINED, &[object_]);
        std::hint::black_box(object_);
        promise
    }

    /// `next`, `throw` or `return` (`mode` 0, 1, 2) of a generator: `{ value, done }`.
    pub unsafe fn resume(&mut self, generator: Value, mode: u8, value: Value) -> R<Value> {
        let cell = self
            .class(generator)
            .map(|_| object(generator).internal)
            .filter(|v| v.as_cell().is_some_and(|p| Heap::kind(p) == GENERATOR));
        let Some(cell) = cell else {
            return Err(self.type_error("not a generator"));
        };
        let state = suspended(cell);
        if state.running {
            return Err(self.type_error("Generator is already running"));
        }
        // nothing runs for a finished generator, or one thrown into or returned from before it started
        state.done |= state.sent.is_none() && mode != 0;
        if state.done {
            state.registers = Vec::new();
            return match mode {
                1 => Err(value),
                0 => Ok(self.step_result(Value::UNDEFINED, true)),
                _ => Ok(self.step_result(value, true)),
            };
        }
        let base = self.rt.heap.top;
        let end = base + state.registers.len();
        if self.frames.len() >= MAX_DEPTH || end > self.rt.heap.regs.len() {
            return Err(self.error("RangeError", "Maximum call stack size exceeded"));
        }
        self.rt.heap.regs[base..end].copy_from_slice(&state.registers);
        if let Some(sent) = state.sent {
            self.rt.heap.regs[base + sent as usize] = value;
        }
        let depth = self.frames.len();
        let pc = self.pc;
        self.frames.push(Frame {
            code: state.code,
            generator: cell,
            base,
            pc,
            result: base,
            new_target: Value::EMPTY,
        });
        self.rt.heap.top = end;
        self.pc = if mode == 0 { state.next } else { state.pc };
        (state.running, state.yielded) = (true, false);
        let outcome = match mode {
            1 => self.unwind(depth, value).and_then(|()| self.run(depth)),
            _ => self.run(depth),
        };
        state.running = false;
        self.pc = pc;
        self.rt.heap.top = base;
        std::hint::black_box((generator, cell));
        state.done = outcome.is_err() || !state.yielded;
        if state.done {
            state.registers = Vec::new();
        }
        Ok(self.step_result(outcome?, state.done))
    }

    unsafe fn step_result(&mut self, value: Value, done: bool) -> Value {
        let o = self.plain();
        self.rt.set(o, self.names.value, value);
        self.rt.set(o, self.names.done, Value::bool(done));
        std::hint::black_box(value);
        o
    }

    /// Run one instruction of the top frame, with `pc` already past it.
    #[inline(always)]
    unsafe fn step(
        &mut self,
        frame: &Frame,
        code: &Code,
        r: *mut Value,
        depth: usize,
        op: Op,
    ) -> R<Flow> {
        let env_reg = 2 + code.f.params;
        macro_rules! reg {
            ($i:expr) => {
                *r.add($i as usize)
            };
        }
        match op {
            Op::Const { d, k } => reg!(d) = code.constants[k as usize],
            Op::Int { d, i } => reg!(d) = Value::int(i),
            Op::Undefined { d } => reg!(d) = Value::UNDEFINED,
            Op::Null { d } => reg!(d) = Value::NULL,
            Op::Bool { d, b } => reg!(d) = Value::bool(b),
            Op::Hole { d } => reg!(d) = Value::EMPTY,
            Op::Mov { d, s } => reg!(d) = reg!(s),
            Op::Add { d, a, b } => {
                let (x, y) = (reg!(a), reg!(b));
                reg!(d) = match (x.as_int(), y.as_int()) {
                    (Some(x), Some(y)) => match x.checked_add(y) {
                        Some(n) => Value::int(n),
                        None => Value::number(x as f64 + y as f64),
                    },
                    _ => match (x.as_number(), y.as_number()) {
                        (Some(x), Some(y)) => Value::number(x + y),
                        _ => self.add(x, y)?,
                    },
                };
            }
            Op::Sub { d, a, b } => {
                let (x, y) = (reg!(a), reg!(b));
                reg!(d) = match (x.as_int(), y.as_int()) {
                    (Some(x), Some(y)) => match x.checked_sub(y) {
                        Some(n) => Value::int(n),
                        None => Value::number(x as f64 - y as f64),
                    },
                    _ => match (x.as_number(), y.as_number()) {
                        (Some(x), Some(y)) => Value::number(x - y),
                        _ => Value::number(self.to_number(x)? - self.to_number(y)?),
                    },
                };
            }
            Op::Lt { d, a, b } => {
                let (x, y) = (reg!(a), reg!(b));
                reg!(d) = Value::bool(match (x.as_int(), y.as_int()) {
                    (Some(x), Some(y)) => x < y,
                    _ => match (x.as_number(), y.as_number()) {
                        (Some(x), Some(y)) => x < y,
                        _ => self.less(x, y, true)? == Some(true),
                    },
                });
            }
            Op::Binary { op, d, a } => {
                let Op::Rhs { b } = code.f.code[self.pc] else {
                    unreachable!("an operand")
                };
                let value = self.binary(op, reg!(a), reg!(b))?;
                self.pc += 1;
                reg!(d) = value;
            }
            Op::Rhs { .. } => unreachable!("consumed by the operator before it"),
            Op::Unary { op, d, a } => {
                use crate::compile::Unary as U;
                let v = reg!(a);
                reg!(d) = match op {
                    U::Number if v.is_number() => v,
                    U::Neg => Value::number(-self.to_number(v)?),
                    U::Plus | U::Number => Value::number(self.to_number(v)?),
                    U::Not => Value::bool(!truthy(v)),
                    U::BitNot => Value::int(!ops::to_int32(self.to_number(v)?)),
                    U::TypeOf => self.names.types[self.type_index(v)],
                    U::String => self.to_string(v)?,
                };
            }
            Op::Jump { to } => {
                let backward = (to as usize) < self.pc;
                self.pc = to as usize;
                // back to `dispatch`, which counts the turns of a loop not compiled yet
                #[cfg(target_arch = "x86_64")]
                if backward && self.jit.is_some() && code.native.get().is_none() {
                    return Ok(Flow::Reload);
                }
            }
            Op::JumpFalse { c, to } => {
                if !truthy(reg!(c)) {
                    self.pc = to as usize;
                }
            }
            Op::JumpTrue { c, to } => {
                if truthy(reg!(c)) {
                    self.pc = to as usize;
                }
            }
            Op::JumpNotNullish { c, to } => {
                if !nullish(reg!(c)) {
                    self.pc = to as usize;
                }
            }
            Op::JumpNullish { c, to } => {
                if nullish(reg!(c)) {
                    self.pc = to as usize;
                }
            }
            Op::JumpNotUndefined { c, to } => {
                if reg!(c) != Value::UNDEFINED {
                    self.pc = to as usize;
                }
            }
            Op::Global { d, k } | Op::GlobalOrUndefined { d, k } => {
                let key = code.constants[k as usize];
                let site = code.caches.get_unchecked(self.pc - 1);
                reg!(d) = match self.rt.cached_get(self.global, site.get()) {
                    Some(v) => v,
                    None if self.rt.get(self.global, key).is_some() => {
                        self.get_miss(self.global, key, site)?
                    }
                    None if matches!(op, Op::GlobalOrUndefined { .. }) => Value::UNDEFINED,
                    None => {
                        let name = ops::text(key);
                        return Err(self.error("ReferenceError", &format!("{name} is not defined")));
                    }
                };
            }
            Op::SetGlobal { s, k } => {
                // ponytail: sloppy mode only; strict scripts need the ReferenceError
                self.rt
                    .set(self.global, code.constants[k as usize], reg!(s));
            }
            Op::Env {
                d,
                depth: up,
                index,
            } => {
                reg!(d) = *env_slot(reg!(env_reg), up, index);
            }
            Op::SetEnv {
                s,
                depth: up,
                index,
            } => {
                *env_slot(reg!(env_reg), up, index) = reg!(s);
            }
            Op::PushEnv { size } => {
                let env = self.environment(reg!(env_reg), size as usize);
                reg!(env_reg) = env;
            }
            Op::PopEnv => {
                reg!(env_reg) = reg!(env_reg)
                    .as_cell()
                    .expect("an environment")
                    .cast::<Value>()
                    .read();
            }
            Op::CopyEnv => {
                let old = reg!(env_reg).as_cell().expect("an environment");
                let parent = old.cast::<Value>().read();
                let size = old.add(8).cast::<usize>().read();
                let new = self.environment(parent, size);
                let to = new
                    .as_cell()
                    .expect("an environment")
                    .add(16)
                    .cast::<Value>();
                to.copy_from_nonoverlapping(old.add(16).cast::<Value>(), size);
                reg!(env_reg) = new;
            }
            Op::CheckInit { r: at, k } => {
                if reg!(at) == Value::EMPTY {
                    let name = ops::text(code.constants[k as usize]);
                    let message = format!("Cannot access '{name}' before initialization");
                    return Err(self.error("ReferenceError", &message));
                }
            }
            Op::ThrowConstAssign => {
                return Err(self.type_error("Assignment to constant variable."));
            }
            Op::GetProp { d, o, k } => {
                let site = code.caches.get_unchecked(self.pc - 1);
                reg!(d) = match self.rt.cached_get(reg!(o), site.get()) {
                    Some(value) => value,
                    None => self.get_miss(reg!(o), code.constants[k as usize], site)?,
                };
            }
            Op::SetProp { o, k, v } => {
                let site = code.caches.get_unchecked(self.pc - 1);
                if !self.rt.cached_set(reg!(o), reg!(v), site.get()) {
                    self.set_miss(reg!(o), code.constants[k as usize], reg!(v), site)?;
                }
            }
            Op::GetElem { d, o, i } => reg!(d) = self.get_element(reg!(o), reg!(i))?,
            Op::SetElem { o, i, v } => self.set_element(reg!(o), reg!(i), reg!(v))?,
            Op::DeleteElem { d, o, i } => {
                let target = reg!(o);
                if nullish(target) {
                    return Err(self.type_error("Cannot convert undefined or null to object"));
                }
                let key = self.property_key(reg!(i))?;
                if self.class(target) == Some(Class::Array) && index_of(key_units(key)).is_some() {
                    return Err(self.error("Error", "unsupported: delete of an array element"));
                }
                let mut gone = true;
                if self.class(target).is_some() {
                    match self.rt.own(target, key) {
                        Some((_, attrs)) if attrs & FIXED != 0 => {
                            self.refuse("Cannot delete property", key_units(key))?;
                            gone = false;
                        }
                        _ => self.rt.delete(target, key),
                    }
                }
                reg!(d) = Value::bool(gone);
            }
            Op::NewObject { d, size } => {
                reg!(d) = self.rt.object(self.object_proto, size as usize);
            }
            Op::NewArray { d, size } => reg!(d) = self.array(size as usize),
            Op::Push { a, v } => self.push(reg!(a), reg!(v))?,
            Op::Closure { d, f } => reg!(d) = self.closure(f as usize, reg!(env_reg)),
            Op::DefineProp { o, k, v } => {
                let site = code.caches.get_unchecked(self.pc - 1);
                if !self.rt.cached_set(reg!(o), reg!(v), site.get()) {
                    let (target, key) = (reg!(o), code.constants[k as usize]);
                    let before = self.rt.shape_of(target);
                    self.rt.define(target, key, reg!(v), 0);
                    std::hint::black_box(before);
                    if let Some(c) = self.rt.store_cache(target, key, before) {
                        c.install(site);
                    }
                }
            }
            Op::Iterable { d, s } => reg!(d) = self.iterable(reg!(s))?,
            Op::Regexp { d, source, flags } => {
                // as `new RegExp` would, without running it: intrinsic 0 is `RegExp.prototype`
                let o = self.rt.object(self.intrinsics[0], 4);
                let source = code.constants[source as usize];
                let flags = code.constants[flags as usize];
                let key = (source.bits(), flags.bits());
                match self.rt.literals.get(&key) {
                    Some(data) => {
                        let data = data.clone();
                        object(o).internal = self.rt.regexp_cell(data);
                    }
                    None => {
                        crate::builtins::compile_into(self, o, source, flags)?;
                        if let Some(data) = crate::regexp::data(object(o).internal) {
                            self.rt.literals.insert(key, data);
                        }
                    }
                }
                self.rt
                    .define(o, self.names.last_index, Value::int(0), HIDDEN | FIXED);
                reg!(d) = o;
            }
            Op::Iterator { d, s } => {
                let v = reg!(s);
                reg!(d) = if self.class(v) == Some(Class::Array) || is_string(v) {
                    self.iterable(v)?
                } else {
                    self.iterator(v)?
                };
            }
            Op::Keys { d, s } => reg!(d) = self.for_in_keys(reg!(s))?,
            Op::Next { d, it, i } => {
                let source = reg!(it);
                if self.class(source) == Some(Class::Array) {
                    let at = reg!(i).as_int().expect("an index") as usize;
                    if let Some(&item) = self.elements(source).get(at) {
                        reg!(d) = item;
                        reg!(i) = Value::int(at as i32 + 1);
                        self.pc += 1;
                    }
                } else if let Some(item) = self.iterator_step(source)? {
                    reg!(d) = item;
                    self.pc += 1;
                }
            }
            Op::Define { o, k, v } => {
                let key = self.property_key(reg!(k))?;
                self.rt.define(reg!(o), key, reg!(v), 0);
            }
            Op::DefineMethod { o, k, f, kind } => {
                let key = self.property_key(reg!(k))?;
                self.define_method(reg!(o), key, reg!(f), kind);
            }
            Op::CheckObject { r: v } => {
                if nullish(reg!(v)) {
                    return Err(self.type_error("Cannot destructure a null or undefined value"));
                }
            }
            Op::Rest { d, s, from } => {
                let source = reg!(s);
                let out = self.array(0);
                for i in from as usize..self.elements(source).len() {
                    let v = self.elements(source)[i];
                    self.push(out, v)?;
                }
                reg!(d) = out;
            }
            Op::ObjectRest { d, s, except } => {
                let mut keys = Vec::new();
                let listed = reg!(except);
                for i in 0..self.elements(listed).len() {
                    keys.push(self.property_key(self.elements(listed)[i])?);
                }
                let out = self.plain();
                self.copy(reg!(s), out, &keys)?;
                reg!(d) = out;
            }
            Op::Spread { o, s } => self.copy(reg!(s), reg!(o), &[])?,
            Op::PushSpread { a, s } => {
                let items = self.iterable(reg!(s))?;
                let target = reg!(a);
                for i in 0..self.elements(items).len() {
                    let v = self.elements(items)[i];
                    self.push(target, v)?;
                }
                std::hint::black_box(items);
            }
            Op::Class { c, parent } => self.link_class(reg!(c), reg!(parent))?,
            Op::SuperGet { d, k } => {
                let key = self.property_key(reg!(k))?;
                reg!(d) = self.super_get(reg!(0u16), reg!(1u16), key)?;
            }
            Op::Call { d, base, argc } => {
                let at = frame.base + base as usize;
                if self.enter(at, argc as usize, frame.base + d as usize, Value::EMPTY)? {
                    return Ok(Flow::Reload);
                }
            }
            Op::CallSpread { d, base, args } => {
                let at = frame.base + base as usize;
                let argc = self.spread_arguments(at, reg!(args))?;
                if self.enter(at, argc, frame.base + d as usize, Value::EMPTY)? {
                    return Ok(Flow::Reload);
                }
            }
            Op::New { d, base, argc } => {
                let at = frame.base + base as usize;
                if self.construct(at, argc as usize, frame.base + d as usize, reg!(base))? {
                    return Ok(Flow::Reload);
                }
            }
            Op::NewSpread { d, base, args } => {
                let at = frame.base + base as usize;
                let callee = reg!(base);
                let argc = self.spread_arguments(at, reg!(args))?;
                if self.construct(at, argc, frame.base + d as usize, callee)? {
                    return Ok(Flow::Reload);
                }
            }
            Op::Super { base, argc } => {
                let at = frame.base + base as usize;
                reg!(base) = self.parent_constructor(reg!(0u16), reg!(1u16))?;
                if self.construct(at, argc as usize, frame.base + 1, frame.new_target)? {
                    return Ok(Flow::Reload);
                }
            }
            Op::SuperSpread { base, args } => {
                let at = frame.base + base as usize;
                reg!(base) = self.parent_constructor(reg!(0u16), reg!(1u16))?;
                let argc = self.spread_arguments(at, reg!(args))?;
                if self.construct(at, argc, frame.base + 1, frame.new_target)? {
                    return Ok(Flow::Reload);
                }
            }
            Op::Return { s } => {
                let mut value = reg!(s);
                if frame.new_target != Value::EMPTY && self.class(value).is_none() {
                    value = reg!(1u16);
                    if value == Value::EMPTY {
                        return Err(self.error(
                            "ReferenceError",
                            "Must call super constructor in derived class before returning from derived constructor",
                        ));
                    }
                }
                return Ok(self.leave(*frame, value, depth));
            }
            Op::Throw { s } => return Err(reg!(s)),
            Op::SetProto { o, v } => {
                if reg!(v) == Value::NULL || self.class(reg!(v)).is_some() {
                    self.rt.set_proto(reg!(o), reg!(v));
                }
            }
            Op::SetHome { f, o } => closure_of(reg!(f)).home = reg!(o),
            Op::PrivateName { d, k } => {
                reg!(d) = self.rt.private_name(code.constants[k as usize]);
            }
            Op::DefinePrivate { o, k, v, kind } => {
                let (target, key) = (reg!(o), reg!(k));
                if self.rt.own(target, key).is_some() {
                    return Err(self
                        .type_error("Cannot initialize private members twice on the same object"));
                }
                match kind {
                    0 => self.rt.define(target, key, reg!(v), HIDDEN),
                    1 => self.rt.define(target, key, reg!(v), HIDDEN | READONLY),
                    _ => {
                        let pair = self.array(2);
                        self.push(pair, reg!(v))?;
                        self.push(pair, reg!(v + 1))?;
                        self.rt.define(target, key, pair, ACCESSOR | HIDDEN);
                    }
                }
            }
            Op::Intrinsic { d, which } => reg!(d) = self.intrinsics[which as usize],
            Op::Generator { asynchronous } => {
                let value = self.suspend(frame, asynchronous)?;
                return Ok(self.leave(*frame, value, depth));
            }
            Op::Yield { d, s, to } => {
                let value = reg!(s);
                let state = suspended(frame.generator);
                let registers = code.f.registers as usize;
                let live = &self.rt.heap.regs[frame.base..frame.base + registers];
                state.registers.clear();
                state.registers.extend_from_slice(live);
                (state.pc, state.next) = (self.pc, to as usize);
                (state.sent, state.yielded) = (Some(d), true);
                return Ok(self.leave(*frame, value, depth));
            }
        }
        Ok(Flow::Next)
    }
}

const LENGTH: &[u16] = &[108, 101, 110, 103, 116, 104];
const NAME: &[u16] = &[110, 97, 109, 101];

/// The array index a property key spells.
pub(crate) fn index_of(key: &[u16]) -> Option<usize> {
    if key.is_empty() || key.len() > 9 || (key.len() > 1 && key[0] == 48) {
        return None;
    }
    key.iter().try_fold(0usize, |n, &u| {
        (48..=57).contains(&u).then(|| n * 10 + (u - 48) as usize)
    })
}

unsafe fn env_slot(env: Value, up: u16, index: u16) -> *mut Value {
    let mut env = env.as_cell().expect("an environment");
    for _ in 0..up {
        env = env
            .cast::<Value>()
            .read()
            .as_cell()
            .expect("a parent environment");
    }
    env.add(16).cast::<Value>().add(index as usize)
}

/// Where native code finds what it reads and writes of the VM.
pub(crate) mod layout {
    use super::*;
    use std::mem::{offset_of, size_of};

    pub const GLOBAL: i32 = offset_of!(Vm, global) as i32;
    pub const EPOCH: i32 = (offset_of!(Vm, rt) + offset_of!(Runtime, epoch)) as i32;
    pub const TOP: i32 = (offset_of!(Vm, rt)
        + offset_of!(Runtime, heap)
        + offset_of!(crate::heap::Heap, top)) as i32;
    pub const REGS: i32 = offset_of!(Vm, regs) as i32;
    pub const REGS_LEN: i32 = offset_of!(Vm, regs_len) as i32;
    pub const DEPTH: i32 = offset_of!(Vm, depth) as i32;
    pub const FRAMES: i32 = (offset_of!(Vm, frames) + offset_of!(Frames, ptr)) as i32;
    pub const FRAMES_LEN: i32 = (offset_of!(Vm, frames) + offset_of!(Frames, len)) as i32;
    pub const MAX_FRAMES: i32 = MAX_DEPTH as i32;

    pub const FRAME_SIZE: i32 = size_of::<Frame>() as i32;
    pub const CODE: i32 = offset_of!(Frame, code) as i32;
    pub const GENERATOR: i32 = offset_of!(Frame, generator) as i32;
    pub const BASE: i32 = offset_of!(Frame, base) as i32;
    pub const PC: i32 = offset_of!(Frame, pc) as i32;
    pub const RESULT: i32 = offset_of!(Frame, result) as i32;
    pub const NEW_TARGET: i32 = offset_of!(Frame, new_target) as i32;

    pub const ENV: i32 = offset_of!(Closure, env) as i32;
    pub const CLOSURE_CODE: i32 = offset_of!(Closure, code) as i32;

    pub const ENTRIES: i32 = (offset_of!(Code, head) + offset_of!(Head, entries)) as i32;
    pub const REGISTERS: i32 = (offset_of!(Code, head) + offset_of!(Head, registers)) as i32;
    pub const PARAMS: i32 = (offset_of!(Code, head) + offset_of!(Head, params)) as i32;
    pub const FLAGS: i32 = (offset_of!(Code, head) + offset_of!(Head, flags)) as i32;
    pub const SIMPLE: i8 = super::SIMPLE as i8;
    pub const SLOPPY: i8 = super::SLOPPY as i8;
}
