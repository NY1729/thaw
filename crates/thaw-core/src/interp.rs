//! The bytecode loop. A JS call pushes a [`Frame`] and stays in the loop; a native that calls back into JS starts a
//! nested loop. A thrown value is an `Err` that unwinds frames to the nearest handler.
//!
//! Registers live in the heap's register file, so the collector sees them; a frame's window starts at the caller's
//! call block, which makes the arguments the callee's parameter registers without a copy.

use crate::compile::{Compiler, Constant, Function, Op};
use crate::heap::{CellType, Heap};
use crate::object::{object, Class};
use crate::ops::{self, nullish, truthy};
use crate::string::{is_string, units};
use crate::value::Value;
use crate::{Runtime, CLOSURE, ENV, SLOTS};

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

/// Closure payload: the environment, then the function's index.
pub(crate) const CLOSURE_TYPE: CellType = CellType {
    trace: |p, t| unsafe { t.value(*p.cast::<Value>()) },
    finalize: None,
};

struct Code {
    f: Function,
    /// Retained for the life of the VM.
    constants: Vec<Value>,
}

#[derive(Clone, Copy)]
struct Frame {
    code: *const Code,
    base: usize,
    /// Where the caller resumes, and the absolute register its result goes to.
    pc: usize,
    result: usize,
    construct: bool,
}

pub(crate) struct Vm {
    pub rt: Runtime,
    // boxed so frames can point into it while it grows
    #[allow(clippy::vec_box)]
    code: Vec<Box<Code>>,
    frames: Vec<Frame>,
    pc: usize,
    pub global: Value,
    pub object_proto: Value,
    pub function_proto: Value,
    pub array_proto: Value,
    pub string_proto: Value,
    pub error_proto: Value,
    pub names: Names,
    pub out: String,
}

/// Atoms the VM looks up itself.
#[derive(Clone, Copy)]
pub(crate) struct Names {
    pub prototype: Value,
    pub constructor: Value,
    pub message: Value,
}

/// What a script did: its console output and, if it failed, why.
pub struct Outcome {
    pub out: String,
    pub error: Option<String>,
}

/// Compile and run a classic script. `stress` collects at every allocation.
pub fn run_script(source: &str, stress: bool) -> Outcome {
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
    Runtime::run(stress, |rt| {
        // SAFETY: the VM is a local of this frame, and what it keeps outside the stack is retained.
        let mut vm = Vm::new(std::mem::replace(rt, Runtime::empty()));
        let error = match unsafe { vm.script(functions) } {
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
    fn new(mut rt: Runtime) -> Vm {
        let object_proto = pin(rt.object(Value::NULL, 8));
        let names = Names {
            prototype: rt.atom("prototype"),
            constructor: rt.atom("constructor"),
            message: rt.atom("message"),
        };
        let mut vm = Vm {
            names,
            function_proto: pin(rt.object(object_proto, 4)),
            array_proto: pin(rt.object(object_proto, 8)),
            string_proto: pin(rt.object(object_proto, 8)),
            error_proto: pin(rt.object(object_proto, 4)),
            global: pin(rt.object(object_proto, 16)),
            object_proto,
            rt,
            code: Vec::new(),
            frames: Vec::new(),
            pc: 0,
            out: String::new(),
        };
        crate::builtins::install(&mut vm);
        vm
    }

    unsafe fn script(&mut self, functions: Vec<Function>) -> R<Value> {
        for f in functions {
            let constants = f
                .constants
                .iter()
                .map(|c| match c {
                    Constant::Number(n) => Value::number(*n),
                    Constant::String(u) => pin(self.rt.string(u)),
                    Constant::Atom(u) => self.rt.atom_units(u),
                })
                .collect();
            self.code.push(Box::new(Code { f, constants }));
        }
        let main = self.closure(0, Value::EMPTY);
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
        let cell = self.rt.heap.alloc(CLOSURE, 16).as_ptr();
        cell.cast::<Value>().write(env);
        cell.add(8).cast::<usize>().write(function);
        object(o).class = Class::Function;
        object(o).internal = Value::cell(cell);
        // ponytail: every non-arrow function gets its `prototype` now (methods too); make it on first use
        if !self.code[function].f.arrow {
            let prototype = self.plain();
            self.rt.set(prototype, self.names.constructor, o);
            self.rt.set(o, self.names.prototype, prototype);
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
            self.rt.set(e, key, message);
            e
        }
    }

    fn type_error(&mut self, message: &str) -> Value {
        self.error("TypeError", message)
    }

    /// How an uncaught value is reported.
    pub fn describe(&mut self, v: Value) -> String {
        match self.to_string(v) {
            Ok(s) => ops::text(s),
            Err(_) => "value".into(),
        }
    }

    // ---- conversions

    pub fn type_of(&self, v: Value) -> &'static str {
        if v.as_number().is_some() {
            "number"
        } else if is_string(v) {
            "string"
        } else if v.as_bool().is_some() {
            "boolean"
        } else if v == Value::UNDEFINED {
            "undefined"
        } else if self.callable(v) {
            "function"
        } else {
            "object"
        }
    }

    pub unsafe fn to_primitive(&mut self, v: Value, string_first: bool) -> R<Value> {
        if self.class(v).is_none() {
            return Ok(v);
        }
        let order = if string_first {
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
        Ok(match v {
            Value::TRUE => 1.0,
            Value::FALSE | Value::NULL => 0.0,
            Value::UNDEFINED => f64::NAN,
            _ if is_string(v) => ops::string_to_number(&ops::text(v)),
            // SAFETY: a live object.
            _ => {
                let p = unsafe { self.to_primitive(v, false)? };
                self.to_number(p)?
            }
        })
    }

    pub fn to_string(&mut self, v: Value) -> R<Value> {
        if is_string(v) {
            return Ok(v);
        }
        if let Some(n) = v.as_number() {
            let s = ops::number_to_string(n);
            return Ok(self.string(&s));
        }
        Ok(match v {
            Value::TRUE => self.string("true"),
            Value::FALSE => self.string("false"),
            Value::NULL => self.string("null"),
            Value::UNDEFINED => self.string("undefined"),
            // SAFETY: a live object.
            _ => {
                let p = unsafe { self.to_primitive(v, true)? };
                self.to_string(p)?
            }
        })
    }

    unsafe fn property_key(&mut self, v: Value) -> R<Value> {
        let s = self.to_string(v)?;
        let key = self.rt.atom_units(units(s));
        std::hint::black_box(s);
        Ok(key)
    }

    // ---- properties

    /// `o[key]` for an atom key.
    pub unsafe fn get(&mut self, o: Value, key: Value) -> R<Value> {
        let name = units(key);
        let holder = match self.class(o) {
            Some(Class::Array) => {
                if name == LENGTH {
                    return Ok(Value::number(object(o).length as f64));
                }
                if let Some(i) = index_of(name) {
                    return Ok(self.elements(o).get(i).copied().unwrap_or(Value::UNDEFINED));
                }
                o
            }
            Some(Class::Function) if name == NAME => {
                let cell = object(o).internal.as_cell().expect("a closure");
                let function = cell.add(8).cast::<usize>().read();
                let text = self.code[function].f.name.clone();
                return Ok(self.rt.string(&text));
            }
            Some(Class::Function) if name == LENGTH => {
                let cell = object(o).internal.as_cell().expect("a closure");
                let function = cell.add(8).cast::<usize>().read();
                return Ok(Value::int(self.code[function].f.params as i32));
            }
            Some(Class::Native) if name == LENGTH || name == NAME => {
                return Err(self.error("Error", "unsupported: name or length of a builtin"));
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
        Ok(self.rt.get(holder, key).unwrap_or(Value::UNDEFINED))
    }

    pub unsafe fn set(&mut self, o: Value, key: Value, v: Value) -> R<()> {
        match self.class(o) {
            Some(Class::Array) => {
                let name = units(key);
                if name == LENGTH {
                    let n = self.to_number(v)?;
                    if n < 0.0 || n.fract() != 0.0 {
                        return Err(self.error("RangeError", "Invalid array length"));
                    }
                    return self.resize(o, n as usize);
                }
                if let Some(i) = index_of(name) {
                    if i >= object(o).length as usize {
                        self.resize(o, i + 1)?;
                    }
                    self.elements(o)[i] = v;
                    return Ok(());
                }
                self.rt.set(o, key, v);
            }
            Some(_) => self.rt.set(o, key, v),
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

    unsafe fn get_element(&mut self, o: Value, i: Value) -> R<Value> {
        if let (Some(n), Some(Class::Array)) = (i.as_int(), self.class(o)) {
            if let Some(&v) = usize::try_from(n)
                .ok()
                .and_then(|n| self.elements(o).get(n))
            {
                return Ok(v);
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
        self.get(o, key)
    }

    unsafe fn set_element(&mut self, o: Value, i: Value, v: Value) -> R<()> {
        if let (Some(n), Some(Class::Array)) = (i.as_int(), self.class(o)) {
            if let Some(slot) = usize::try_from(n)
                .ok()
                .and_then(|n| self.elements(o).get_mut(n))
            {
                *slot = v;
                return Ok(());
            }
        }
        let key = self.property_key(i)?;
        self.set(o, key, v)
    }

    // ---- operators

    unsafe fn add(&mut self, a: Value, b: Value) -> R<Value> {
        let a = self.to_primitive(a, false)?;
        let b = self.to_primitive(b, false)?;
        if is_string(a) || is_string(b) {
            let a = self.to_string(a)?;
            let b = self.to_string(b)?;
            // ponytail: concatenation copies; ropes when the string benches say so
            let mut joined = units(a).to_vec();
            joined.extend_from_slice(units(b));
            if joined.len() > 1 << 28 {
                return Err(self.error("RangeError", "Invalid string length"));
            }
            let r = self.rt.string(&joined);
            std::hint::black_box((a, b));
            return Ok(r);
        }
        Ok(Value::number(self.to_number(a)? + self.to_number(b)?))
    }

    /// The abstract relational comparison; `None` when a NaN makes it undefined.
    unsafe fn less(&mut self, a: Value, b: Value, a_first: bool) -> R<Option<bool>> {
        let (a, b) = if a_first {
            let a = self.to_primitive(a, false)?;
            (a, self.to_primitive(b, false)?)
        } else {
            let b = self.to_primitive(b, false)?;
            (self.to_primitive(a, false)?, b)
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
            let (a, b) = (self.to_primitive(a, false)?, self.to_primitive(b, false)?);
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
                let key = self.property_key(a)?;
                let array = self.class(b) == Some(Class::Array)
                    && (units(key) == LENGTH
                        || index_of(units(key)).is_some_and(|i| i < object(b).length as usize));
                Value::bool(array || self.rt.get(b, key).is_some())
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
        let result = match self.enter(base, args.len(), base, false) {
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
        construct: bool,
    ) -> R<bool> {
        let callee = self.rt.heap.regs[base];
        match self.class(callee) {
            Some(Class::Function) => {
                let cell = object(callee).internal.as_cell().expect("a closure");
                let env = cell.cast::<Value>().read();
                let code: *const Code = &*self.code[cell.add(8).cast::<usize>().read()];
                let params = (*code).f.params as usize;
                let end = base + (*code).f.registers as usize;
                if self.frames.len() >= MAX_DEPTH || end > self.rt.heap.regs.len() {
                    return Err(self.error("RangeError", "Maximum call stack size exceeded"));
                }
                // missing arguments, the environment and the locals
                // a sloppy function called without a receiver sees the global object
                let this = &mut self.rt.heap.regs[base + 1];
                if !(*code).f.strict && !(*code).f.arrow && nullish(*this) {
                    *this = self.global;
                }
                let from = base + 2 + argc.min(params);
                self.rt.heap.regs[from..end].fill(Value::UNDEFINED);
                self.rt.heap.regs[base + 2 + params] = env;
                self.frames.push(Frame {
                    code,
                    base,
                    pc: self.pc,
                    result,
                    construct,
                });
                self.rt.heap.top = end;
                self.pc = 0;
                Ok(true)
            }
            Some(Class::Native) => {
                let native = crate::builtins::NATIVES[object(callee).length as usize];
                let this = self.rt.heap.regs[base + 1];
                let top = self.rt.heap.top;
                self.rt.heap.top = top.max(base + 2 + argc);
                // the slice stays valid: the register file never moves
                let args =
                    std::slice::from_raw_parts(self.rt.heap.regs.as_ptr().add(base + 2), argc);
                let value = native(self, callee, this, args)?;
                self.rt.heap.top = top;
                self.rt.heap.regs[result] = value;
                Ok(false)
            }
            _ => {
                let what = self.type_of(callee);
                Err(self.type_error(&format!("{what} is not a function")))
            }
        }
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

    unsafe fn dispatch(&mut self, depth: usize) -> R<Value> {
        // reloaded whenever the current frame changes
        'frame: loop {
            let frame = *self.frames.last().expect("a frame");
            let code = &*frame.code;
            let r = self.rt.heap.regs.as_mut_ptr().add(frame.base);
            let env_reg = 2 + code.f.params;
            macro_rules! reg {
                ($i:expr) => {
                    *r.add($i as usize)
                };
            }
            loop {
                let op = *code.f.code.get_unchecked(self.pc);
                self.pc += 1;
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
                            U::TypeOf => {
                                let name = self.type_of(v);
                                self.string(name)
                            }
                            U::String => self.to_string(v)?,
                        };
                    }
                    Op::Jump { to } => self.pc = to as usize,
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
                    Op::Global { d, k } | Op::GlobalOrUndefined { d, k } => {
                        let key = code.constants[k as usize];
                        reg!(d) = match self.rt.get(self.global, key) {
                            Some(v) => v,
                            None if matches!(op, Op::GlobalOrUndefined { .. }) => Value::UNDEFINED,
                            None => {
                                let name = ops::text(key);
                                return Err(
                                    self.error("ReferenceError", &format!("{name} is not defined"))
                                );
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
                        reg!(d) = self.get(reg!(o), code.constants[k as usize])?;
                    }
                    Op::SetProp { o, k, v } => {
                        self.set(reg!(o), code.constants[k as usize], reg!(v))?;
                    }
                    Op::GetElem { d, o, i } => reg!(d) = self.get_element(reg!(o), reg!(i))?,
                    Op::SetElem { o, i, v } => self.set_element(reg!(o), reg!(i), reg!(v))?,
                    Op::DeleteElem { d, o, i } => {
                        let target = reg!(o);
                        if nullish(target) {
                            return Err(
                                self.type_error("Cannot convert undefined or null to object")
                            );
                        }
                        let key = self.property_key(reg!(i))?;
                        if self.class(target) == Some(Class::Array)
                            && index_of(units(key)).is_some()
                        {
                            return Err(
                                self.error("Error", "unsupported: delete of an array element")
                            );
                        }
                        if self.class(target).is_some() {
                            self.rt.delete(target, key);
                        }
                        reg!(d) = Value::TRUE;
                    }
                    Op::NewObject { d, size } => {
                        reg!(d) = self.rt.object(self.object_proto, size as usize);
                    }
                    Op::NewArray { d, size } => reg!(d) = self.array(size as usize),
                    Op::Push { a, v } => self.push(reg!(a), reg!(v))?,
                    Op::Closure { d, f } => reg!(d) = self.closure(f as usize, reg!(env_reg)),
                    Op::Call { d, base, argc } => {
                        let at = frame.base + base as usize;
                        if self.enter(at, argc as usize, frame.base + d as usize, false)? {
                            continue 'frame;
                        }
                    }
                    Op::New { d, base, argc } => {
                        let at = frame.base + base as usize;
                        let callee = reg!(base);
                        let construct = self.class(callee) == Some(Class::Function);
                        if construct {
                            let cell = object(callee).internal.as_cell().expect("a closure");
                            if self.code[cell.add(8).cast::<usize>().read()].f.arrow {
                                return Err(self.type_error("value is not a constructor"));
                            }
                            let proto = self.get(callee, self.names.prototype)?;
                            let proto = if self.class(proto).is_some() {
                                proto
                            } else {
                                self.object_proto
                            };
                            reg!(base + 1) = self.rt.object(proto, 4);
                        }
                        if self.enter(at, argc as usize, frame.base + d as usize, construct)? {
                            continue 'frame;
                        }
                    }
                    Op::Return { s } => {
                        let mut value = reg!(s);
                        if frame.construct && self.class(value).is_none() {
                            value = reg!(1u16);
                        }
                        self.frames.pop();
                        self.pc = frame.pc;
                        match self.frames.last() {
                            Some(caller) if self.frames.len() > depth => {
                                self.rt.heap.top =
                                    caller.base + (*caller.code).f.registers as usize;
                                self.rt.heap.regs[frame.result] = value;
                                continue 'frame;
                            }
                            _ => return Ok(value),
                        }
                    }
                    Op::Throw { s } => return Err(reg!(s)),
                }
            }
        }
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
