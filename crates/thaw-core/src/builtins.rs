//! The globals a script sees. A native takes `(vm, callee, this, args)`; `args` are registers, so the collector
//! sees them. A value a native makes and keeps across another allocation stays in a local (the stack is scanned),
//! never in a `Vec`.

use crate::interp::{Vm, R};
use crate::object::{object, Class, ACCESSOR, HIDDEN};
use crate::ops::{self, truthy};
use crate::string::{is_string, units};
use crate::value::Value;

pub(crate) type Native = unsafe fn(&mut Vm, Value, Value, &[Value]) -> R<Value>;

#[derive(Clone, Copy)]
enum On {
    Console,
    Global,
    Math,
    Object,
    Array,
    ArrayProto,
    StringProto,
    ErrorProto,
    ObjectProto,
}

macro_rules! natives {
    ($($on:ident $name:literal |$vm:pat_param, $callee:pat_param, $this:pat_param, $args:pat_param| $body:expr),* $(,)?) => {
        #[allow(unused_unsafe)]
        pub(crate) const NATIVES: &[Native] = &[$(|$vm, $callee, $this, $args| unsafe { $body }),*];
        const PLACES: &[(On, &str)] = &[$((On::$on, $name)),*];
    };
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::UNDEFINED)
}

unsafe fn number(vm: &mut Vm, args: &[Value], i: usize) -> R<f64> {
    vm.to_number(arg(args, i))
}

unsafe fn math(vm: &mut Vm, args: &[Value], f: fn(f64) -> f64) -> R<Value> {
    Ok(Value::number(f(number(vm, args, 0)?)))
}

unsafe fn extreme(vm: &mut Vm, args: &[Value], start: f64, max: bool) -> R<Value> {
    let mut best = start;
    for i in 0..args.len() {
        let n = number(vm, args, i)?;
        let wins = n.is_nan() || if max { n > best } else { n < best };
        // +0 is larger than -0
        let zero = n == 0.0 && best == 0.0 && (n.is_sign_positive() == max);
        if !best.is_nan() && (wins || zero) {
            best = n;
        }
    }
    Ok(Value::number(best))
}

unsafe fn array_this(vm: &mut Vm, this: Value) -> R<Value> {
    if vm.class(this) != Some(Class::Array) {
        return Err(vm.error(
            "TypeError",
            "unsupported: Array.prototype method on a non-array",
        ));
    }
    Ok(this)
}

#[derive(Clone, Copy)]
#[allow(clippy::enum_variant_names)]
enum Each {
    Map,
    Filter,
    ForEach,
}

unsafe fn each(vm: &mut Vm, this: Value, args: &[Value], kind: Each) -> R<Value> {
    let a = array_this(vm, this)?;
    let f = arg(args, 0);
    if !vm.callable(f) {
        return Err(vm.error("TypeError", "value is not a function"));
    }
    let n = vm.elements(a).len();
    let out = vm.array(if matches!(kind, Each::Map) { n } else { 0 });
    for i in 0..n {
        let Some(&v) = vm.elements(a).get(i) else {
            break;
        };
        let r = vm.call(f, arg(args, 1), &[v, Value::number(i as f64), a])?;
        match kind {
            Each::Map => vm.push(out, r)?,
            Each::Filter if truthy(r) => vm.push(out, v)?,
            _ => {}
        }
    }
    Ok(if matches!(kind, Each::ForEach) {
        Value::UNDEFINED
    } else {
        out
    })
}

/// `start`/`end` arguments of `slice`, resolved against a length.
unsafe fn range(vm: &mut Vm, args: &[Value], n: usize) -> R<(usize, usize)> {
    let at = |vm: &mut Vm, v: Value, otherwise: f64| -> R<usize> {
        let x = if v == Value::UNDEFINED {
            otherwise
        } else {
            vm.to_number(v)?
        };
        let x = if x.is_nan() { 0.0 } else { x.trunc() };
        Ok(if x < 0.0 {
            (x + n as f64).max(0.0)
        } else {
            x.min(n as f64)
        } as usize)
    };
    let start = at(vm, arg(args, 0), 0.0)?;
    let end = at(vm, arg(args, 1), n as f64)?;
    Ok((start, end.max(start)))
}

unsafe fn error(vm: &mut Vm, callee: Value, args: &[Value]) -> R<Value> {
    let target = match vm.native_new_target {
        Value::EMPTY => callee,
        target => target,
    };
    let proto = vm.get(target, vm.names.prototype)?;
    let proto = if vm.class(proto).is_some() {
        proto
    } else {
        vm.error_proto
    };
    let e = vm.rt.object(proto, 2);
    object(e).class = Class::Error;
    if arg(args, 0) != Value::UNDEFINED {
        let message = vm.to_string(arg(args, 0))?;
        let key = vm.rt.atom("message");
        vm.rt.define(e, key, message, HIDDEN);
    }
    Ok(e)
}

unsafe fn error_to_string(vm: &mut Vm, this: Value) -> R<Value> {
    let (name, message) = (vm.rt.atom("name"), vm.rt.atom("message"));
    let name = vm.get(this, name)?;
    let name = vm.to_string(name)?;
    let message = vm.get(this, message)?;
    let message = if message == Value::UNDEFINED {
        vm.string("")
    } else {
        vm.to_string(message)?
    };
    let (n, m) = (ops::text(name), ops::text(message));
    let both = if n.is_empty() || m.is_empty() {
        format!("{n}{m}")
    } else {
        format!("{n}: {m}")
    };
    Ok(vm.string(&both))
}

unsafe fn join(vm: &mut Vm, this: Value, args: &[Value]) -> R<Value> {
    let a = array_this(vm, this)?;
    let separator = match arg(args, 0) {
        Value::UNDEFINED => ",".encode_utf16().collect(),
        v => {
            let s = vm.to_string(v)?;
            units(s).to_vec()
        }
    };
    let mut out: Vec<u16> = Vec::new();
    for i in 0..vm.elements(a).len() {
        if i > 0 {
            out.extend_from_slice(&separator);
        }
        let Some(&v) = vm.elements(a).get(i) else {
            break;
        };
        if !ops::nullish(v) {
            let s = vm.to_string(v)?;
            out.extend_from_slice(units(s));
        }
    }
    Ok(vm.rt.string(&out))
}

/// The one-line form of `util.inspect`. What Node would print some other way is an error, not a guess.
unsafe fn inspect(vm: &mut Vm, v: Value, depth: u32) -> R<String> {
    if is_string(v) {
        let s = ops::text(v);
        if depth == 0 {
            return Ok(s);
        }
        if s.contains(['\'', '\\']) || s.chars().any(char::is_control) {
            return Err(vm.error(
                "Error",
                "unsupported: console.log of a string that needs escapes",
            ));
        }
        return Ok(format!("'{s}'"));
    }
    if v.as_number()
        .is_some_and(|n| n == 0.0 && n.is_sign_negative())
    {
        return Ok("-0".into());
    }
    let parts = match vm.class(v) {
        None => return Ok(vm.describe(v)),
        Some(Class::Array) if depth < 2 => {
            let mut parts = Vec::new();
            for i in 0..vm.elements(v).len() {
                let e = vm.elements(v)[i];
                parts.push(inspect(vm, e, depth + 1)?);
            }
            (parts, '[', ']')
        }
        Some(Class::Plain) if depth < 2 => {
            let prefix = class_prefix(vm, v)?;
            let mut parts = Vec::new();
            for key in vm.own_keys(v) {
                let name = ops::text(key);
                let identifier = !name.starts_with(|c: char| c.is_ascii_digit())
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                let label = if identifier {
                    name
                } else {
                    format!("'{name}'")
                };
                if vm
                    .rt
                    .own(v, key)
                    .is_some_and(|(_, attrs)| attrs & ACCESSOR != 0)
                {
                    return Err(vm.error("Error", "unsupported: console.log of an accessor"));
                }
                let value = vm.get(v, key)?;
                parts.push(format!("{label}: {}", inspect(vm, value, depth + 1)?));
            }
            if !prefix.is_empty() {
                return Ok(match parts.len() {
                    0 => format!("{prefix} {{}}"),
                    _ => fits(vm, format!("{prefix} {{ {} }}", parts.join(", ")))?,
                });
            }
            (parts, '{', '}')
        }
        _ => return Err(vm.error("Error", "unsupported: console.log of this object")),
    };
    let (parts, open, close) = parts;
    if parts.is_empty() {
        return Ok(format!("{open}{close}"));
    }
    if open == '[' && parts.len() > 6 {
        return Err(vm.error("Error", "unsupported: console.log output over one line"));
    }
    fits(vm, format!("{open} {} {close}", parts.join(", ")))
}

unsafe fn fits(vm: &mut Vm, line: String) -> R<String> {
    if line.len() > 72 {
        return Err(vm.error("Error", "unsupported: console.log output over one line"));
    }
    Ok(line)
}

/// What `util.inspect` writes before the braces of an object whose prototype is not `Object.prototype`.
unsafe fn class_prefix(vm: &mut Vm, v: Value) -> R<String> {
    let proto = vm.rt.proto(v);
    if proto == vm.object_proto {
        return Ok(String::new());
    }
    if proto.as_cell().is_some() {
        if let Some((constructor, _)) = vm.rt.own(proto, vm.names.constructor) {
            if vm.callable(constructor) {
                let key = vm.rt.atom("name");
                let name = vm.get(constructor, key)?;
                if is_string(name) && !units(name).is_empty() {
                    return Ok(ops::text(name));
                }
            }
        }
    }
    Err(vm.error(
        "Error",
        "unsupported: console.log of an object with this prototype",
    ))
}

natives! {
    Console "log" |vm, _, _, args| {
        for (i, &v) in args.iter().enumerate() {
            let text = inspect(vm, v, 0)?;
            if i > 0 {
                vm.out.push(' ');
            }
            vm.out.push_str(&text);
        }
        vm.out.push('\n');
        Ok(Value::UNDEFINED)
    },
    Global "String" |vm, _, _, args| {
        if args.is_empty() { Ok(vm.string("")) } else { vm.to_string(args[0]) }
    },
    Global "Number" |vm, _, _, args| {
        Ok(if args.is_empty() { Value::int(0) } else { Value::number(vm.to_number(args[0])?) })
    },
    Global "isNaN" |vm, _, _, args| Ok(Value::bool(number(vm, args, 0)?.is_nan())),
    Global "Error" |vm, callee, _, args| error(vm, callee, args),
    Global "TypeError" |vm, callee, _, args| error(vm, callee, args),
    Global "RangeError" |vm, callee, _, args| error(vm, callee, args),
    Global "ReferenceError" |vm, callee, _, args| error(vm, callee, args),
    Global "SyntaxError" |vm, callee, _, args| error(vm, callee, args),
    ErrorProto "toString" |vm, _, this, _| error_to_string(vm, this),
    ObjectProto "toString" |vm, _, this, _| {
        match vm.class(this) {
            Some(Class::Plain) => Ok(vm.string("[object Object]")),
            _ => Err(vm.error("Error", "unsupported: toString of this value")),
        }
    },
    ObjectProto "valueOf" |_, _, this, _| Ok(this),
    ArrayProto "toString" |vm, _, this, _| join(vm, this, &[]),
    Math "floor" |vm, _, _, args| math(vm, args, f64::floor),
    Math "ceil" |vm, _, _, args| math(vm, args, f64::ceil),
    Math "abs" |vm, _, _, args| math(vm, args, f64::abs),
    Math "sqrt" |vm, _, _, args| math(vm, args, f64::sqrt),
    Math "trunc" |vm, _, _, args| math(vm, args, f64::trunc),
    // halves go up, and -0.5..0 gives -0
    Math "round" |vm, _, _, args| math(vm, args, |x| {
        let f = x.floor();
        (if x - f >= 0.5 { f + 1.0 } else { f }).copysign(x)
    }),
    Math "max" |vm, _, _, args| extreme(vm, args, f64::NEG_INFINITY, true),
    Math "min" |vm, _, _, args| extreme(vm, args, f64::INFINITY, false),
    Math "imul" |vm, _, _, args| {
        let (a, b) = (ops::to_int32(number(vm, args, 0)?), ops::to_int32(number(vm, args, 1)?));
        Ok(Value::int(a.wrapping_mul(b)))
    },
    Object "keys" |vm, _, _, args| {
        let o = arg(args, 0);
        if ops::nullish(o) {
            return Err(vm.error("TypeError", "Cannot convert undefined or null to object"));
        }
        let keys = vm.own_keys(o);
        let out = vm.array(keys.len());
        for k in keys {
            vm.push(out, k)?;
        }
        Ok(out)
    },
    Object "create" |vm, _, _, args| {
        let proto = arg(args, 0);
        if args.len() > 1 || (proto != Value::NULL && vm.class(proto).is_none()) {
            return Err(vm.error("TypeError", "Object prototype may only be an Object or null"));
        }
        Ok(vm.rt.object(proto, 4))
    },
    Array "isArray" |vm, _, _, args| Ok(Value::bool(vm.class(arg(args, 0)) == Some(Class::Array))),
    ArrayProto "push" |vm, _, this, args| {
        let a = array_this(vm, this)?;
        for &v in args {
            vm.push(a, v)?;
        }
        Ok(Value::number(object(a).length as f64))
    },
    ArrayProto "pop" |vm, _, this, _| {
        let a = array_this(vm, this)?;
        let Some(&last) = vm.elements(a).last() else { return Ok(Value::UNDEFINED) };
        let n = object(a).length as usize;
        vm.resize(a, n - 1)?;
        Ok(last)
    },
    ArrayProto "join" |vm, _, this, args| join(vm, this, args),
    ArrayProto "indexOf" |vm, _, this, args| {
        let a = array_this(vm, this)?;
        if args.len() > 1 {
            return Err(vm.error("Error", "unsupported: indexOf from an index"));
        }
        let at = vm.elements(a).iter().position(|&v| ops::strict_equals(v, arg(args, 0)));
        Ok(Value::number(at.map_or(-1.0, |i| i as f64)))
    },
    ArrayProto "slice" |vm, _, this, args| {
        let a = array_this(vm, this)?;
        let (start, end) = range(vm, args, vm.elements(a).len())?;
        let out = vm.array(end - start);
        for i in start..end {
            let v = vm.elements(a).get(i).copied().unwrap_or(Value::UNDEFINED);
            vm.push(out, v)?;
        }
        Ok(out)
    },
    ArrayProto "map" |vm, _, this, args| each(vm, this, args, Each::Map),
    ArrayProto "filter" |vm, _, this, args| each(vm, this, args, Each::Filter),
    ArrayProto "forEach" |vm, _, this, args| each(vm, this, args, Each::ForEach),
    StringProto "charCodeAt" |vm, _, this, args| {
        let s = vm.to_string(this)?;
        let i = number(vm, args, 0)?;
        let i = if i.is_nan() { 0.0 } else { i.trunc() };
        let unit = (i >= 0.0).then(|| units(s).get(i as usize).copied()).flatten();
        Ok(unit.map_or(Value::number(f64::NAN), |u| Value::int(u as i32)))
    },
    StringProto "charAt" |vm, _, this, args| {
        let s = vm.to_string(this)?;
        let i = number(vm, args, 0)?;
        let i = if i.is_nan() { 0.0 } else { i.trunc() };
        let unit = (i >= 0.0).then(|| units(s).get(i as usize).copied()).flatten();
        Ok(vm.rt.string(unit.as_slice()))
    },
    StringProto "indexOf" |vm, _, this, args| {
        let s = vm.to_string(this)?;
        let needle = vm.to_string(arg(args, 0))?;
        if args.len() > 1 {
            return Err(vm.error("Error", "unsupported: indexOf from an index"));
        }
        let (hay, needle) = (units(s), units(needle));
        let at = if needle.is_empty() { Some(0) } else { hay.windows(needle.len()).position(|w| w == needle) };
        Ok(Value::number(at.map_or(-1.0, |i| i as f64)))
    },
    StringProto "slice" |vm, _, this, args| {
        let s = vm.to_string(this)?;
        let (start, end) = range(vm, args, units(s).len())?;
        let part = units(s)[start..end].to_vec();
        Ok(vm.rt.string(&part))
    },
}

pub(crate) fn install(vm: &mut Vm) {
    // SAFETY: the VM's objects are pinned, and each new object is stored in a live one before the next is made.
    unsafe {
        let global = vm.global;
        let holder = |vm: &mut Vm, name: &str| {
            let o = vm.plain();
            let key = vm.rt.atom(name);
            vm.rt.define(global, key, o, HIDDEN);
            o
        };
        let console = holder(vm, "console");
        let math = holder(vm, "Math");
        let object_ = holder(vm, "Object");
        let array = holder(vm, "Array");
        for (i, &(on, name)) in PLACES.iter().enumerate() {
            let f = vm.rt.object(vm.function_proto, 1);
            object(f).class = Class::Native;
            object(f).length = i as u32;
            let target = match on {
                On::Console => console,
                On::Global => global,
                On::Math => math,
                On::Object => object_,
                On::Array => array,
                On::ArrayProto => vm.array_proto,
                On::StringProto => vm.string_proto,
                On::ErrorProto => vm.error_proto,
                On::ObjectProto => vm.object_proto,
            };
            let key = vm.rt.atom(name);
            vm.rt.define(target, key, f, HIDDEN);
        }
        for (ctor, proto) in [(object_, vm.object_proto), (array, vm.array_proto)] {
            let key = vm.rt.atom("prototype");
            vm.rt.define(ctor, key, proto, HIDDEN);
        }
        let (prototype, name_key, constructor) = (
            vm.rt.atom("prototype"),
            vm.rt.atom("name"),
            vm.rt.atom("constructor"),
        );
        for name in [
            "Error",
            "TypeError",
            "RangeError",
            "ReferenceError",
            "SyntaxError",
        ] {
            let key = vm.rt.atom(name);
            let ctor = vm.rt.get(global, key).expect("installed above");
            let proto = if name == "Error" {
                vm.error_proto
            } else {
                vm.rt.object(vm.error_proto, 2)
            };
            vm.rt.define(ctor, prototype, proto, HIDDEN);
            let text = vm.string(name);
            vm.rt.define(proto, name_key, text, HIDDEN);
            vm.rt.define(proto, constructor, ctor, HIDDEN);
        }
        for (name, value) in [("NaN", f64::NAN), ("Infinity", f64::INFINITY)] {
            let key = vm.rt.atom(name);
            vm.rt.define(global, key, Value::number(value), HIDDEN);
        }
        let key = vm.rt.atom("globalThis");
        vm.rt.define(global, key, global, HIDDEN);
    }
}
