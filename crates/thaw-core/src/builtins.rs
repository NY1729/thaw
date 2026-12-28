//! The globals a script sees. A native takes `(vm, callee, this, args)`; `args` are registers, so the collector
//! sees them. A value a native makes and keeps across another allocation stays in a local (the stack is scanned),
//! never in a `Vec`.

use crate::date;
use crate::interp::index_of;
use crate::interp::{Vm, R};
use crate::object::{object, Class, ACCESSOR, FIXED, FROZEN, HIDDEN, NOT_EXTENSIBLE, READONLY};
use crate::ops;
use crate::regexp;
use crate::string::{description, is_private, is_string, is_symbol, key_units, units};
use crate::table;
use crate::typed;

const LENGTH: &[u16] = &[108, 101, 110, 103, 116, 104];
use crate::value::Value;

pub(crate) type Native = unsafe fn(&mut Vm, Value, Value, &[Value]) -> R<Value>;

#[derive(Clone, Copy)]
enum On {
    Core,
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

/// The receiver and the search string of `includes`, `startsWith` and `endsWith`.
unsafe fn searched(vm: &mut Vm, this: Value, pattern: Value) -> R<(Value, Value)> {
    if ops::nullish(this) {
        return Err(vm.error(
            "TypeError",
            "String.prototype method called on null or undefined",
        ));
    }
    if vm.class(pattern).is_some() && !vm.callable(pattern) {
        return Err(vm.error("Error", "unsupported: a pattern object"));
    }
    let s = vm.to_string(this)?;
    Ok((s, vm.to_string(pattern)?))
}

/// An index into a string of `len` units: `otherwise` when not given, kept within the string.
unsafe fn position(vm: &mut Vm, v: Value, otherwise: f64, len: usize) -> R<usize> {
    let n = match v {
        Value::UNDEFINED => otherwise,
        v => vm.to_number(v)?,
    };
    // NaN and negative positions are 0
    Ok((n.max(0.0) as usize).min(len))
}

/// The time value of the Date `o`.
unsafe fn time_of(vm: &mut Vm, o: Value) -> R<Value> {
    let time = match vm.class(o) {
        Some(Class::Plain) if object(o).internal.is_number() => Some(object(o).internal),
        _ => None,
    };
    time.ok_or_else(|| vm.error("TypeError", "this is not a Date object."))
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

unsafe fn case(vm: &mut Vm, this: Value, upper: bool) -> R<Value> {
    if ops::nullish(this) {
        return Err(vm.error(
            "TypeError",
            "String.prototype method called on null or undefined",
        ));
    }
    let s = vm.to_string(this)?;
    // unpaired surrogates stay as they are
    let mut out = Vec::new();
    let mut buffer = [0; 2];
    for c in char::decode_utf16(units(s).iter().copied()) {
        match c {
            Ok('\u{3a3}') if !upper => {
                return Err(vm.error("Error", "unsupported: toLowerCase of a sigma"));
            }
            Ok(c) if upper => c
                .to_uppercase()
                .for_each(|c| out.extend_from_slice(c.encode_utf16(&mut buffer))),
            Ok(c) => c
                .to_lowercase()
                .for_each(|c| out.extend_from_slice(c.encode_utf16(&mut buffer))),
            Err(e) => out.push(e.unpaired_surrogate()),
        }
    }
    Ok(vm.rt.string(&out))
}

unsafe fn this_number(vm: &mut Vm, this: Value) -> R<f64> {
    match this.as_number().or_else(|| this.as_int().map(f64::from)) {
        Some(n) => Ok(n),
        None => Err(vm.error(
            "TypeError",
            "Number.prototype method called on a non-number",
        )),
    }
}

fn js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

fn parse_int(s: &str, radix: i32) -> f64 {
    let s = s.trim_start_matches(js_space);
    let (sign, mut s) = match s.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, s.strip_prefix('+').unwrap_or(s)),
    };
    let mut radix = radix;
    if radix == 0 || radix == 16 {
        if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            s = rest;
            radix = 16;
        }
    }
    if radix == 0 {
        radix = 10;
    }
    if !(2..=36).contains(&radix) {
        return f64::NAN;
    }
    let mut digits = s.chars().map_while(|c| c.to_digit(radix as u32)).peekable();
    if digits.peek().is_none() {
        return f64::NAN;
    }
    // ponytail: past 2^53 the last digit may round differently
    sign * digits.fold(0.0, |n, d| n * f64::from(radix) + f64::from(d))
}

fn parse_float(s: &str) -> f64 {
    let s = s.trim_start_matches(js_space);
    let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
    if unsigned.starts_with("Infinity") {
        return if s.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // the longest prefix that is a decimal literal
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c)))
        .unwrap_or(s.len());
    (1..=end)
        .rev()
        .find_map(|n| s[..n].parse::<f64>().ok())
        .unwrap_or(f64::NAN)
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

/// The field `name` of a property descriptor, if it has one, inherited ones too.
unsafe fn field(vm: &mut Vm, descriptor: Value, name: &str) -> R<Option<Value>> {
    let key = vm.rt.atom(name);
    if vm.rt.lookup(descriptor, key).is_none() {
        return Ok(None);
    }
    vm.get(descriptor, key).map(Some)
}

unsafe fn define_property(vm: &mut Vm, o: Value, key: Value, descriptor: Value) -> R<Value> {
    if vm.class(o).is_none() {
        return Err(vm.error("TypeError", "Object.defineProperty called on non-object"));
    }
    if vm.class(descriptor).is_none() {
        return Err(vm.error("TypeError", "Property description must be an object"));
    }
    let key = vm.property_key(key)?;
    let value = field(vm, descriptor, "value")?;
    let get = field(vm, descriptor, "get")?;
    let set = field(vm, descriptor, "set")?;
    let mut flags = [None; 3];
    for (flag, name) in flags
        .iter_mut()
        .zip(["writable", "enumerable", "configurable"])
    {
        *flag = field(vm, descriptor, name)?.map(ops::truthy);
    }
    let [writable, enumerable, configurable] = flags;
    let accessor = get.is_some() || set.is_some();
    if accessor && (value.is_some() || writable.is_some()) {
        return Err(vm.error("TypeError", "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute"));
    }
    for f in [get, set].into_iter().flatten() {
        if f != Value::UNDEFINED && !vm.callable(f) {
            return Err(vm.error("TypeError", "Getter and setter must be functions"));
        }
    }
    if vm.class(o) == Some(Class::Array) {
        let name = key_units(key);
        if index_of(name).is_some() || units(vm.rt.atom("length")) == name {
            // ponytail: elements are plain values; only the descriptor that says so is supported
            if accessor || [writable, enumerable, configurable] != [Some(true); 3] {
                return Err(vm.error("Error", "unsupported: defineProperty on array elements"));
            }
            if let Some(v) = value {
                vm.set(o, key, v)?;
            }
            return Ok(o);
        }
    }
    let existing = vm.rt.own(o, key);
    let (old, mut attrs) = match existing {
        Some((v, attrs)) => (Some(v), attrs),
        None => (None, HIDDEN | READONLY | FIXED),
    };
    let was_accessor = old.is_some() && attrs & ACCESSOR != 0;
    let becomes_accessor = accessor || was_accessor && value.is_none() && writable.is_none();
    if existing.is_none() && object(o).flags & NOT_EXTENSIBLE != 0 {
        return Err(vm.error(
            "TypeError",
            "Cannot define property, object is not extensible",
        ));
    }
    if existing.is_some() && attrs & FIXED != 0 {
        // only a writable data property can still change: its value, or to read only
        let same = |new: Option<bool>, bit: u8, means: bool| {
            new.is_none_or(|n| n == ((attrs & bit != 0) == means))
        };
        let mut allowed = configurable != Some(true)
            && same(enumerable, HIDDEN, false)
            && becomes_accessor == was_accessor;
        if was_accessor {
            let pair = vm.elements(old.expect("existing"));
            allowed &= get.is_none_or(|g| g == pair[0]) && set.is_none_or(|s| s == pair[1]);
        } else if attrs & READONLY != 0 {
            allowed &= writable != Some(true)
                && value.is_none_or(|v| ops::strict_equals(v, old.expect("existing")));
        }
        if !allowed {
            let name = vm.describe(key);
            return Err(vm.error("TypeError", &format!("Cannot redefine property: {name}")));
        }
    }
    for (flag, bit) in [
        (writable, READONLY),
        (enumerable, HIDDEN),
        (configurable, FIXED),
    ] {
        match flag {
            Some(true) => attrs &= !bit,
            Some(false) => attrs |= bit,
            None => {}
        }
    }
    let slot = if becomes_accessor {
        let pair = vm.array(2);
        for (at, new) in [get, set].into_iter().enumerate() {
            let kept = match old {
                Some(old) if was_accessor => vm.elements(old)[at],
                _ => Value::UNDEFINED,
            };
            vm.push(pair, new.unwrap_or(kept))?;
        }
        attrs = (attrs | ACCESSOR) & !READONLY;
        pair
    } else {
        if was_accessor {
            attrs &= !ACCESSOR;
            if writable.is_none() {
                attrs |= READONLY;
            }
        }
        value.unwrap_or(if was_accessor {
            Value::UNDEFINED
        } else {
            old.unwrap_or(Value::UNDEFINED)
        })
    };
    vm.rt.define(o, key, slot, attrs);
    std::hint::black_box(slot);
    Ok(o)
}

unsafe fn own_descriptor(vm: &mut Vm, o: Value, key: Value) -> R<Value> {
    if ops::nullish(o) {
        return Err(vm.error("TypeError", "Cannot convert undefined or null to object"));
    }
    let key = vm.property_key(key)?;
    let name = key_units(key);
    let class = vm.class(o);
    let found = match class {
        Some(_) => vm.rt.own(o, key),
        None => None,
    };
    let found = match found {
        Some(found) => Some(found),
        None => {
            // what is not kept as a property: indices and `length`, a function's `name` and `length`
            let length = vm.rt.atom("length") == key;
            let indexed = class == Some(Class::Array) || is_string(o);
            let element = indexed && index_of(name).is_some();
            let intrinsic = class == Some(Class::Function) && (length || key == vm.rt.atom("name"));
            let past_end = element && index_of(name).is_some_and(|i| i >= length_of(vm, o));
            if past_end || !(element || indexed && length || intrinsic) {
                None
            } else {
                let frozen = class.is_some() && object(o).flags & FROZEN != 0;
                let attrs = if element && class.is_some() {
                    if frozen {
                        FIXED | READONLY
                    } else {
                        0
                    }
                } else if element {
                    FIXED | READONLY
                } else if intrinsic {
                    HIDDEN | READONLY
                } else if class.is_some() && !frozen {
                    HIDDEN | FIXED
                } else {
                    HIDDEN | FIXED | READONLY
                };
                Some((vm.get(o, key)?, attrs))
            }
        }
    };
    let Some((value, attrs)) = found else {
        return Ok(Value::UNDEFINED);
    };
    let out = vm.plain();
    let put = |vm: &mut Vm, name: &str, v: Value| {
        let k = vm.rt.atom(name);
        vm.rt.set(out, k, v);
    };
    if attrs & ACCESSOR != 0 {
        let (get, set) = (vm.elements(value)[0], vm.elements(value)[1]);
        put(vm, "get", get);
        put(vm, "set", set);
    } else {
        put(vm, "value", value);
        put(vm, "writable", Value::bool(attrs & READONLY == 0));
    }
    put(vm, "enumerable", Value::bool(attrs & HIDDEN == 0));
    put(vm, "configurable", Value::bool(attrs & FIXED == 0));
    std::hint::black_box(value);
    Ok(out)
}

unsafe fn length_of(vm: &mut Vm, o: Value) -> usize {
    if is_string(o) {
        units(o).len()
    } else {
        vm.elements(o).len()
    }
}

unsafe fn regexp_of<'a>(vm: &mut Vm, args: &[Value]) -> R<&'a regexp::Regexp> {
    let o = arg(args, 0);
    let found = match vm.class(o) {
        Some(Class::Plain) => regexp::of(object(o).internal),
        _ => None,
    };
    found.ok_or_else(|| vm.error("TypeError", "Receiver is not a RegExp"))
}

unsafe fn offset(vm: &mut Vm, t: f64) -> R<f64> {
    date::offset_minutes(t).ok_or_else(|| vm.error("Error", "unsupported: local time here"))
}

/// Where `needle`, which is not empty, first is in `hay`.
fn search(hay: &[u16], needle: &[u16]) -> Option<usize> {
    let (first, rest) = needle.split_first()?;
    let last = hay.len().checked_sub(needle.len())?;
    // the first unit alone rules out nearly every position, without a call to compare
    (0..=last).find(|&i| hay[i] == *first && hay[i + 1..].starts_with(rest))
}

fn find(re: &regexp::Regexp, text: &[u16], from: usize) -> Option<regress::Match> {
    if re.flags.contains(['u', 'v']) {
        re.regex.find_from_utf16(text, from).next()
    } else {
        re.regex.find_from_ucs2(text, from).next()
    }
}

/// The position after `at`, past a whole code point for a unicode expression.
fn advance(re: &regexp::Regexp, text: &[u16], at: usize) -> usize {
    let pair = re.flags.contains(['u', 'v'])
        && text.get(at).is_some_and(|c| (0xd800..0xdc00).contains(c))
        && text
            .get(at + 1)
            .is_some_and(|c| (0xdc00..0xe000).contains(c));
    at + 1 + usize::from(pair)
}

/// The match and its groups.
unsafe fn captures(vm: &mut Vm, text: &[u16], m: &regress::Match) -> R<Value> {
    let out = vm.array(m.captures.len() + 1);
    for range in m.groups() {
        let part = match range {
            Some(r) => vm.rt.string(&text[r]),
            None => Value::UNDEFINED,
        };
        vm.push(out, part)?;
    }
    Ok(out)
}

/// The named groups, or undefined.
unsafe fn groups(vm: &mut Vm, text: &[u16], m: &regress::Match) -> Value {
    let mut groups = Value::UNDEFINED;
    for (name, range) in m.named_groups() {
        if groups == Value::UNDEFINED {
            groups = vm.rt.object(Value::NULL, 4);
        }
        let part = match range {
            Some(r) => vm.rt.string(&text[r]),
            None => Value::UNDEFINED,
        };
        let key = vm.rt.atom(name);
        vm.rt.set(groups, key, part);
    }
    groups
}

/// Give the object `o` the expression `/source/flags`.
pub(crate) unsafe fn compile_into(vm: &mut Vm, o: Value, source: Value, flags: Value) -> R<()> {
    let mut letters: Vec<char> = ops::text(flags).chars().collect();
    let given: String = letters.iter().collect();
    letters.sort_unstable();
    let flags: String = letters.into_iter().collect();
    if flags.contains('d') {
        return Err(vm.error("Error", "unsupported: the `d` flag"));
    }
    let distinct = flags
        .chars()
        .enumerate()
        .all(|(i, c)| "gimsuvy".contains(c) && !flags[..i].contains(c));
    if !distinct || flags.contains('u') && flags.contains('v') {
        let message = format!("Invalid flags supplied to RegExp constructor '{given}'");
        return Err(vm.error("SyntaxError", &message));
    }
    match vm.rt.regexp(units(source).to_vec(), flags.clone()) {
        Ok(cell) => object(o).internal = cell,
        Err(e) => {
            let message = format!(
                "Invalid regular expression: /{}/{flags}: {e}",
                ops::text(source)
            );
            return Err(vm.error("SyntaxError", &message));
        }
    }
    Ok(())
}

/// The collection that the first argument is.
unsafe fn table_of<'a>(vm: &mut Vm, args: &[Value]) -> R<&'a mut table::Table> {
    let o = arg(args, 0);
    let found = match vm.class(o) {
        Some(Class::Plain) => table::of(object(o).internal),
        _ => None,
    };
    found.ok_or_else(|| vm.error("TypeError", "Method called on incompatible receiver"))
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
        // no heap string for an int
        if let Some(n) = v.as_int() {
            let mut digits = [0u8; 12];
            let mut left = &mut digits[..];
            std::io::Write::write_fmt(&mut left, format_args!("{n}")).expect("fits");
            let written = 12 - left.len();
            out.extend(digits[..written].iter().map(|&d| u16::from(d)));
        } else if !ops::nullish(v) {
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
        Some(Class::Typed) if depth < 2 => {
            let view = vm.typed(v).expect("a view");
            if !vm.rt.enumerable(v).is_empty() || view.length > 6 {
                return Err(vm.error("Error", "unsupported: console.log of this typed array"));
            }
            let mut parts = Vec::new();
            for i in 0..view.length {
                parts.push(inspect(vm, view.get(i), depth + 1)?);
            }
            let name = typed::NAMES[view.kind];
            let body = match parts.len() {
                0 => "[]".to_string(),
                _ => format!("[ {} ]", parts.join(", ")),
            };
            return fits(vm, format!("{name}({}) {body}", view.length));
        }
        Some(Class::Array) if depth < 2 => {
            if !vm.rt.enumerable(v).is_empty() {
                return Err(vm.error(
                    "Error",
                    "unsupported: console.log of an array with named properties",
                ));
            }
            let mut parts = Vec::new();
            for i in 0..vm.elements(v).len() {
                let e = vm.elements(v)[i];
                parts.push(inspect(vm, e, depth + 1)?);
            }
            (parts, '[', ']')
        }
        Some(Class::Plain) if depth < 2 => {
            if object(v).internal.is_number() {
                if !vm.rt.enumerable(v).is_empty() || !class_prefix(vm, v)?.eq("Date") {
                    return Err(vm.error("Error", "unsupported: console.log of this date"));
                }
                if object(v).internal.as_number().is_some_and(f64::is_nan) {
                    return Ok("Invalid Date".into());
                }
                let key = vm.rt.atom("toISOString");
                let method = vm.get(v, key)?;
                let text = vm.call(method, v, &[])?;
                return Ok(ops::text(text));
            }
            if let Some(re) = regexp::of(object(v).internal) {
                let source = String::from_utf16_lossy(&re.source);
                return Ok(format!("/{source}/{}", re.flags));
            }
            if table::of(object(v).internal).is_some() {
                return Err(vm.error("Error", "unsupported: console.log of a collection"));
            }
            let prefix = class_prefix(vm, v)?;
            if vm.rt.enumerable(v).into_iter().any(is_symbol) {
                return Err(vm.error("Error", "unsupported: console.log of a symbol key"));
            }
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

/// `call` and `apply` rearrange the registers of the call: [`Vm`] does that itself.
pub(crate) const CALL: u32 = 0;
pub(crate) const APPLY: u32 = 1;
/// `Array.prototype.push`, which compiled code does itself where the array has room.
pub(crate) const PUSH: u32 = 2;
/// Likewise `String.prototype.charCodeAt` of a string at an index in it, and `Math.floor`.
pub(crate) const CHAR_CODE_AT: u32 = 3;
pub(crate) const FLOOR: u32 = 4;

natives! {
    Core "call" |_, _, _, _| unreachable!("handled by the call"),
    Core "apply" |_, _, _, _| unreachable!("handled by the call"),
    ArrayProto "push" |vm, _, this, args| {
        let a = array_this(vm, this)?;
        for &v in args {
            vm.push(a, v)?;
        }
        Ok(Value::number(object(a).length as f64))
    },
    StringProto "charCodeAt" |vm, _, this, args| {
        let s = vm.to_string(this)?;
        let i = number(vm, args, 0)?;
        let i = if i.is_nan() { 0.0 } else { i.trunc() };
        let unit = (i >= 0.0).then(|| units(s).get(i as usize).copied()).flatten();
        Ok(unit.map_or(Value::number(f64::NAN), |u| Value::int(u as i32)))
    },
    Math "floor" |vm, _, _, args| math(vm, args, f64::floor),
    Core "install" |vm, _, _, args| {
        let (target, members) = (arg(args, 0), arg(args, 1));
        for key in vm.rt.enumerable(members) {
            // the slot as it is, so an accessor stays one
            let (value, attrs) = vm.rt.own(members, key).expect("its own key");
            vm.rt.define(target, key, value, attrs | HIDDEN);
        }
        Ok(Value::UNDEFINED)
    },
    Core "global" |vm, _, _, args| {
        let key = vm.to_string(arg(args, 0))?;
        let key = vm.rt.atom_of(key);
        vm.rt.define(vm.global, key, arg(args, 1), HIDDEN);
        Ok(Value::UNDEFINED)
    },
    Core "hasOwn" |vm, _, this, args| {
        if ops::nullish(this) {
            return Err(vm.error("TypeError", "Cannot convert undefined or null to object"));
        }
        let key = vm.property_key(arg(args, 0))?;
        // one lookup, never the list of all the keys
        let found = match vm.class(this) {
            Some(Class::Typed) if index_of(key_units(key)).is_some() => vm.own_keys(this).contains(&key),
            Some(Class::Array) => {
                key_units(key) == LENGTH
                    || index_of(key_units(key)).is_some_and(|i| i < object(this).length as usize)
                    || vm.rt.own(this, key).is_some()
            }
            Some(_) => vm.rt.own(this, key).is_some(),
            None => {
                is_string(this)
                    && (key_units(key) == LENGTH
                        || index_of(key_units(key)).is_some_and(|i| i < units(this).len()))
            }
        };
        Ok(Value::bool(found))
    },
    Core "symbol" |vm, _, _, args| {
        let d = match arg(args, 0) {
            Value::UNDEFINED => Value::UNDEFINED,
            v => vm.to_string(v)?,
        };
        Ok(vm.rt.symbol(d))
    },
    Core "description" |vm, _, _, args| {
        let v = arg(args, 0);
        if !is_symbol(v) {
            return Err(vm.error("TypeError", "not a symbol"));
        }
        Ok(description(v))
    },
    Core "tableNew" |vm, _, _, args| {
        let o = arg(args, 0);
        if vm.class(o) != Some(Class::Plain) {
            return Err(vm.error("TypeError", "not a collection"));
        }
        object(o).internal = vm.rt.table();
        Ok(Value::UNDEFINED)
    },
    Core "tableSize" |vm, _, _, args| Ok(Value::number(table_of(vm, args)?.len() as f64)),
    Core "tableGet" |vm, _, _, args| Ok(table_of(vm, args)?.get(arg(args, 1)).unwrap_or(Value::UNDEFINED)),
    Core "tableHas" |vm, _, _, args| Ok(Value::bool(table_of(vm, args)?.get(arg(args, 1)).is_some())),
    Core "tableSet" |vm, _, _, args| {
        table_of(vm, args)?.set(arg(args, 1), arg(args, 2));
        Ok(Value::UNDEFINED)
    },
    Core "tableDelete" |vm, _, _, args| Ok(Value::bool(table_of(vm, args)?.delete(arg(args, 1)))),
    Core "tableClear" |vm, _, _, args| {
        table_of(vm, args)?.clear();
        Ok(Value::UNDEFINED)
    },
    // `[number, key, value]` of the first entry numbered `from` or later
    Core "tableEntry" |vm, _, _, args| {
        let from = number(vm, args, 1)? as u64;
        let Some((at, k, v)) = table_of(vm, args)?.entry(from) else { return Ok(Value::UNDEFINED) };
        let out = vm.array(3);
        for part in [Value::number(at as f64), k, v] {
            vm.push(out, part)?;
        }
        Ok(out)
    },
    Core "defineProperty" |vm, _, _, args| define_property(vm, arg(args, 0), arg(args, 1), arg(args, 2)),
    Core "getOwnPropertyDescriptor" |vm, _, _, args| own_descriptor(vm, arg(args, 0), arg(args, 1)),
    // every own key, hidden ones too: the strings if the second argument is false, else the symbols
    Core "ownKeys" |vm, _, _, args| {
        let o = arg(args, 0);
        let symbols = ops::truthy(arg(args, 1));
        let mut keys = Vec::new();
        if !symbols && (vm.class(o) == Some(Class::Array) || is_string(o)) {
            keys = vm.own_keys(o);
            keys.retain(|&k| index_of(units(k)).is_some());
            keys.push(vm.rt.atom("length"));
        }
        if vm.class(o).is_some() {
            let named = vm.rt.keys(o).into_iter();
            keys.extend(named.filter(|&k| is_symbol(k) == symbols && !is_private(k)));
        }
        let out = vm.array(keys.len());
        for k in keys {
            vm.push(out, k)?;
        }
        Ok(out)
    },
    // 0 no more additions, 1 sealed, 2 frozen
    Core "restrict" |vm, _, _, args| {
        let o = arg(args, 0);
        let level = number(vm, args, 1)? as u8;
        if vm.class(o).is_some() {
            vm.rt.restrict(o, [0, FIXED, FIXED | READONLY][level.min(2) as usize]);
            if level == 2 {
                object(o).flags |= FROZEN;
            }
        }
        Ok(o)
    },
    // whether `restrict` of that level would change nothing
    Core "restricted" |vm, _, _, args| {
        let o = arg(args, 0);
        let level = number(vm, args, 1)? as u8;
        if vm.class(o).is_none() {
            return Ok(Value::TRUE);
        }
        let flags = object(o).flags;
        let mut is = flags & NOT_EXTENSIBLE != 0;
        if level > 0 {
            is &= vm.rt.keys(o).into_iter().all(|k| {
                let (_, attrs) = vm.rt.own(o, k).expect("its own key");
                is_private(k) || attrs & FIXED != 0 && (level < 2 || attrs & (READONLY | ACCESSOR) != 0)
            });
            if vm.class(o) == Some(Class::Array) && object(o).length > 0 {
                is &= level < 2 && flags & NOT_EXTENSIBLE != 0 || flags & FROZEN != 0;
            }
        }
        Ok(Value::bool(is))
    },
    Core "intrinsic" |vm, _, _, args| {
        let which = number(vm, args, 0)? as usize;
        let f = arg(args, 1);
        // SAFETY: a function just made by the prelude, kept for as long as the runtime
        crate::heap::Heap::retain(f.as_cell().expect("a function"));
        vm.intrinsics[which] = f;
        Ok(Value::UNDEFINED)
    },
    // what `Object.prototype.toString` calls a value that has no tag of its own
    Core "classOf" |vm, _, _, args| {
        let v = arg(args, 0);
        let name = match vm.class(v) {
            Some(Class::Array) => "Array",
            Some(Class::Typed) => "Object",
            Some(Class::Function | Class::Native) => "Function",
            Some(Class::Error) => "Error",
            Some(Class::Plain) if regexp::of(object(v).internal).is_some() => "RegExp",
            Some(Class::Plain) if object(v).internal.is_number() => "Date",
            Some(Class::Plain) => "Object",
            None if v == Value::UNDEFINED => "Undefined",
            None if v == Value::NULL => "Null",
            None if is_string(v) => "String",
            None if v.is_number() => "Number",
            None if v.as_bool().is_some() => "Boolean",
            None => "Object",
        };
        Ok(vm.string(name))
    },
    // `new Function(params, body)`
    Core "compile" |vm, _, _, args| {
        let params = vm.to_string(arg(args, 0))?;
        let body = vm.to_string(arg(args, 1))?;
        // ponytail: one parse of the whole text, so parameters that close the list early are not rejected
        let source = format!(
            "__thaw_made = (function anonymous({}\n) {{\n{}\n}});",
            ops::text(params),
            ops::text(body)
        );
        let module = match thaw_parser::parse_javascript_script(&source) {
            Ok(m) => m,
            Err(e) => return Err(vm.error("SyntaxError", &e.to_string())),
        };
        let functions = match crate::compile::Compiler::program(&module) {
            Ok(f) => f,
            Err(e) => return Err(vm.error("SyntaxError", &e)),
        };
        vm.script(functions)?;
        let key = vm.rt.atom("__thaw_made");
        let made = vm.get(vm.global, key)?;
        vm.rt.delete(vm.global, key);
        Ok(made)
    },
    // a date is a plain object with its time value as `internal`
    Core "dateSet" |vm, _, _, args| {
        let o = arg(args, 0);
        if vm.class(o) != Some(Class::Plain) {
            return Err(vm.error("TypeError", "this is not a Date object."));
        }
        let t = number(vm, args, 1)?;
        object(o).internal = Value::number(t);
        Ok(Value::number(t))
    },
    Core "dateGet" |vm, _, _, args| time_of(vm, arg(args, 0)),
    // a getter in one call: `(date, field, utc)`
    Core "dateRead" |vm, _, _, args| {
        let time = time_of(vm, arg(args, 0))?;
        let mut t = vm.to_number(time)?;
        if t.is_nan() {
            return Ok(time);
        }
        if arg(args, 2) != Value::TRUE {
            t += offset(vm, t)? * 60_000.0;
        }
        let at = number(vm, args, 1)? as usize;
        Ok(Value::number(date::parts(t)[at.min(7)]))
    },
    Core "now" |_, _, _, _| {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        Ok(Value::number(since.map_or(0.0, |d| d.as_millis() as f64)))
    },
    Core "sleep" |vm, _, _, args| {
        let ms = number(vm, args, 0)?;
        std::thread::sleep(std::time::Duration::from_millis(ms.clamp(0.0, 2_147_483_647.0) as u64));
        Ok(Value::UNDEFINED)
    },
    // the minutes local time is ahead of UTC at the instant given in milliseconds
    Core "zoneOffset" |vm, _, _, args| {
        let t = number(vm, args, 0)?;
        Ok(Value::number(offset(vm, t)?))
    },
    Core "toLocal" |vm, _, _, args| {
        let t = number(vm, args, 0)?;
        Ok(Value::number(t + offset(vm, t)? * 60_000.0))
    },
    // the earlier instant when a local time happens twice, the one after the gap when it never does
    Core "toUtc" |vm, _, _, args| {
        let local = number(vm, args, 0)?;
        if !local.is_finite() {
            return Ok(Value::number(f64::NAN));
        }
        let before = offset(vm, local - 86_400_000.0)? * 60_000.0;
        let after = offset(vm, local + 86_400_000.0)? * 60_000.0;
        let t = if offset(vm, local - before)? * 60_000.0 == before {
            local - before
        } else if offset(vm, local - after)? * 60_000.0 == after {
            local - after
        } else {
            local - before
        };
        Ok(Value::number(t))
    },
    // every field of a time value, as a new array
    Core "dateParts" |vm, _, _, args| {
        let parts = date::parts(number(vm, args, 0)?).map(Value::number);
        let list = vm.array(parts.len());
        object(list).length = parts.len() as u32;
        vm.elements(list).copy_from_slice(&parts);
        Ok(list)
    },
    Core "dateMake" |vm, _, _, args| {
        let mut fields = [0.0; 7];
        for (i, field) in fields.iter_mut().enumerate() {
            *field = number(vm, args, i)?;
        }
        Ok(Value::number(date::make(fields)))
    },
    // every match, each the whole match and its captures, then `start` and `groups`
    Core "regexpAll" |vm, _, _, args| {
        let re = regexp_of(vm, args)?;
        let s = vm.to_string(arg(args, 1))?;
        let text = units(s);
        let out = vm.array(0);
        let mut from = 0;
        while let Some(m) = find(re, text, from) {
            if re.flags.contains('y') && m.start() != from {
                break;
            }
            let captures = captures(vm, text, &m)?;
            let groups = groups(vm, text, &m);
            for part in [Value::number(m.start() as f64), groups] {
                vm.push(captures, part)?;
            }
            vm.push(out, captures)?;
            from = if m.end() == m.start() { advance(re, text, m.end()) } else { m.end() };
            if from > text.len() {
                break;
            }
        }
        std::hint::black_box(s);
        Ok(out)
    },
    // whether `exec` reads and writes `lastIndex`
    Core "regexpTracked" |vm, _, _, args| Ok(Value::bool(regexp_of(vm, args)?.flags.contains(['g', 'y']))),
    // the text of every match of a global expression, or null
    Core "regexpMatch" |vm, _, _, args| {
        let re = regexp_of(vm, args)?;
        let s = vm.to_string(arg(args, 1))?;
        let text = units(s);
        let out = vm.array(0);
        let mut from = 0;
        while let Some(m) = find(re, text, from) {
            let part = vm.rt.string(&text[m.range()]);
            vm.push(out, part)?;
            from = if m.end() == m.start() { advance(re, text, m.end()) } else { m.end() };
            if from > text.len() {
                break;
            }
        }
        std::hint::black_box(s);
        Ok(if object(out).length == 0 { Value::NULL } else { out })
    },
    Core "regexpSplit" |vm, _, _, args| {
        let re = regexp_of(vm, args)?;
        let s = vm.to_string(arg(args, 1))?;
        let max = number(vm, args, 2)? as usize;
        let text = units(s);
        let out = vm.array(0);
        if max == 0 {
            return Ok(out);
        }
        if text.is_empty() {
            if find(re, text, 0).is_none() {
                vm.push(out, s)?;
            }
            return Ok(out);
        }
        let (mut done, mut from) = (0, 0);
        while from < text.len() {
            let Some(m) = find(re, text, from).filter(|m| m.start() < text.len()) else { break };
            if m.end() == done {
                from = advance(re, text, m.start());
                continue;
            }
            let part = vm.rt.string(&text[done..m.start()]);
            vm.push(out, part)?;
            for range in m.groups().skip(1) {
                if (object(out).length as usize) < max {
                    let part = match range {
                        Some(r) => vm.rt.string(&text[r]),
                        None => Value::UNDEFINED,
                    };
                    vm.push(out, part)?;
                }
            }
            if object(out).length as usize >= max {
                return Ok(out);
            }
            done = m.end();
            from = if m.end() == m.start() { advance(re, text, m.end()) } else { m.end() };
        }
        let part = vm.rt.string(&text[done..]);
        vm.push(out, part)?;
        std::hint::black_box(s);
        Ok(out)
    },
    Core "stringSplit" |vm, _, _, args| {
        let s = vm.to_string(arg(args, 0))?;
        let separator = vm.to_string(arg(args, 1))?;
        let max = number(vm, args, 2)? as usize;
        let (text, separator) = (units(s), units(separator));
        let out = vm.array(0);
        let mut done = 0;
        while (object(out).length as usize) < max {
            let next = match separator.len() {
                // every code unit on its own
                0 => (done < text.len()).then_some(done + 1),
                _ => search(&text[done..], separator).map(|at| done + at),
            };
            let (end, after) = match next {
                Some(at) if separator.is_empty() => (at, at),
                Some(at) => (at, at + separator.len()),
                None if separator.is_empty() => break,
                None => (text.len(), text.len() + 1),
            };
            let part = vm.rt.string(&text[done..end]);
            vm.push(out, part)?;
            if after > text.len() {
                break;
            }
            done = after;
        }
        std::hint::black_box(s);
        Ok(out)
    },
    // make `o` an `ArrayBuffer` of so many bytes
    Core "bytesNew" |vm, _, _, args| {
        let o = arg(args, 0);
        let length = number(vm, args, 1)?;
        if vm.class(o) != Some(Class::Plain) || !(0.0..=(1u64 << 30) as f64).contains(&length) {
            return Err(vm.error("RangeError", "Array buffer allocation failed"));
        }
        object(o).internal = vm.rt.bytes(length as usize);
        Ok(Value::UNDEFINED)
    },
    Core "bytesLength" |vm, _, _, args| {
        let o = arg(args, 0);
        let bytes = match vm.class(o) {
            Some(Class::Plain) => typed::contents(object(o).internal),
            _ => None,
        };
        Ok(bytes.map_or(Value::UNDEFINED, |b| Value::number(b.len() as f64)))
    },
    // make `o` a typed array of `kind` over `length` elements of `buffer` from byte `offset`; the prelude has checked
    // the range
    Core "viewNew" |vm, _, _, args| {
        let (o, buffer) = (arg(args, 0), arg(args, 2));
        let kind = number(vm, args, 1)? as usize;
        let offset = number(vm, args, 3)? as usize;
        let length = number(vm, args, 4)? as usize;
        let bytes = match vm.class(buffer) {
            Some(Class::Plain) => object(buffer).internal,
            _ => Value::UNDEFINED,
        };
        let size = typed::SIZES[kind];
        let fits = typed::contents(bytes).is_some_and(|b| {
            length.checked_mul(size).and_then(|n| n.checked_add(offset)).is_some_and(|end| end <= b.len())
        });
        if !fits || vm.class(o) != Some(Class::Plain) {
            return Err(vm.error("RangeError", "Invalid typed array length"));
        }
        let view = vm.rt.view(typed::View { buffer, bytes, offset, length, kind });
        object(o).class = Class::Typed;
        object(o).internal = view;
        Ok(Value::UNDEFINED)
    },
    // `[kind, buffer, offset, length]` of a typed array, else undefined
    Core "viewOf" |vm, _, _, args| {
        let Some(view) = vm.typed(arg(args, 0)) else { return Ok(Value::UNDEFINED) };
        let parts = [
            Value::number(view.kind as f64),
            view.buffer,
            Value::number(view.offset as f64),
            Value::number(view.length as f64),
        ];
        let out = vm.array(4);
        for part in parts {
            vm.push(out, part)?;
        }
        Ok(out)
    },
    Core "resume" |vm, _, _, args| {
        let mode = number(vm, args, 1)? as u8;
        vm.resume(arg(args, 0), mode, arg(args, 2))
    },
    Core "regexpNew" |vm, _, _, args| {
        let o = arg(args, 0);
        if vm.class(o) != Some(Class::Plain) {
            return Err(vm.error("TypeError", "not a regular expression"));
        }
        let source = vm.to_string(arg(args, 1))?;
        let flags = vm.to_string(arg(args, 2))?;
        compile_into(vm, o, source, flags)?;
        Ok(Value::UNDEFINED)
    },
    Core "regexpSource" |vm, _, _, args| {
        let source = &regexp_of(vm, args)?.source;
        Ok(vm.rt.string(source))
    },
    Core "regexpFlags" |vm, _, _, args| {
        let flags = &regexp_of(vm, args)?.flags;
        Ok(vm.rt.atom(flags))
    },
    // whether an expression that keeps no `lastIndex` matches anywhere, or null for one that keeps it
    Core "regexpTest" |vm, _, _, args| {
        let re = regexp_of(vm, args)?;
        if re.flags.contains(['g', 'y']) {
            return Ok(Value::NULL);
        }
        let s = vm.to_string(arg(args, 1))?;
        let found = find(re, units(s), 0).is_some();
        std::hint::black_box(s);
        Ok(Value::bool(found))
    },
    // a string for a string, when the replacement holds no `$` pattern; else undefined
    Core "stringReplace" |vm, _, _, args| {
        let (s, pattern, with) = (arg(args, 0), arg(args, 1), arg(args, 2));
        let all = arg(args, 3) == Value::TRUE;
        let (text, needle, with) = (units(s), units(pattern), units(with));
        if with.contains(&u16::from(b'$')) || needle.is_empty() {
            return Ok(Value::UNDEFINED);
        }
        let mut out = Vec::new();
        let mut done = 0;
        while let Some(at) = search(&text[done..], needle) {
            out.extend_from_slice(&text[done..done + at]);
            out.extend_from_slice(with);
            done += at + needle.len();
            if !all {
                break;
            }
        }
        if done == 0 {
            return Ok(s);
        }
        out.extend_from_slice(&text[done..]);
        std::hint::black_box((s, pattern));
        Ok(vm.rt.string(&out))
    },
    // what `exec` gives for the first match at or after the index (only at it when sticky)
    Core "regexpExec" |vm, _, _, args| {
        let re = regexp_of(vm, args)?;
        let s = vm.to_string(arg(args, 1))?;
        let from = number(vm, args, 2)? as usize;
        let text = units(s);
        // ponytail: a sticky match scans on before it is rejected
        let Some(m) = find(re, text, from).filter(|m| !re.flags.contains('y') || m.start() == from) else {
            return Ok(Value::NULL);
        };
        let captures = captures(vm, text, &m)?;
        let groups = groups(vm, text, &m);
        for (key, value) in [
            (vm.names.index, Value::int(m.start() as i32)),
            (vm.names.input, s),
            (vm.names.groups, groups),
        ] {
            vm.rt.set(captures, key, value);
        }
        std::hint::black_box((s, captures, groups));
        Ok(captures)
    },
    Core "getPrototypeOf" |vm, _, _, args| {
        let v = arg(args, 0);
        Ok(match vm.class(v) {
            Some(_) => vm.rt.proto(v),
            None if is_string(v) => vm.string_proto,
            None if v.is_number() => vm.number_proto,
            None if is_symbol(v) => vm.symbol_proto,
            None if v.as_bool().is_some() => vm.boolean_proto,
            None if ops::nullish(v) => {
                return Err(vm.error("TypeError", "Cannot convert undefined or null to object"));
            }
            None => vm.object_proto,
        })
    },
    Core "setPrototypeOf" |vm, _, _, args| {
        let (o, proto) = (arg(args, 0), arg(args, 1));
        if ops::nullish(o) {
            return Err(vm.error("TypeError", "Object.setPrototypeOf called on null or undefined"));
        }
        if proto != Value::NULL && vm.class(proto).is_none() {
            return Err(vm.error("TypeError", "Object prototype may only be an Object or null"));
        }
        if vm.class(o).is_some() {
            let mut at = proto;
            while at != Value::NULL {
                if at == o {
                    return Err(vm.error("TypeError", "Cyclic __proto__ value"));
                }
                at = vm.rt.proto(at);
            }
            vm.rt.set_proto(o, proto);
        }
        Ok(o)
    },
    Core "fromCharCode" |vm, _, _, args| {
        let mut out = Vec::with_capacity(args.len());
        for i in 0..args.len() {
            out.push(ops::to_int32(number(vm, args, i)?) as u16);
        }
        Ok(vm.rt.string(&out))
    },
    Core "toUpperCase" |vm, _, this, _| case(vm, this, true),
    Core "toLowerCase" |vm, _, this, _| case(vm, this, false),
    Core "parseInt" |vm, _, _, args| {
        let s = vm.to_string(arg(args, 0))?;
        let radix = ops::to_int32(number(vm, args, 1).unwrap_or(0.0));
        Ok(Value::number(parse_int(&ops::text(s), radix)))
    },
    Core "parseFloat" |vm, _, _, args| {
        let s = vm.to_string(arg(args, 0))?;
        Ok(Value::number(parse_float(&ops::text(s))))
    },
    Core "numberToString" |vm, _, this, args| {
        let n = this_number(vm, this)?;
        let radix = match arg(args, 0) {
            Value::UNDEFINED => 10.0,
            r => vm.to_number(r)?.trunc(),
        };
        if !(2.0..=36.0).contains(&radix) {
            return Err(vm.error("RangeError", "toString() radix must be between 2 and 36"));
        }
        if radix == 10.0 {
            return vm.to_string(Value::number(n));
        }
        if n.fract() != 0.0 || n.abs() > 9007199254740991.0 {
            return Err(vm.error("Error", "unsupported: a fraction in another radix"));
        }
        let (mut left, mut digits) = (n.abs() as u64, Vec::new());
        loop {
            digits.push(char::from_digit((left % radix as u64) as u32, radix as u32).expect("a digit"));
            left /= radix as u64;
            if left == 0 {
                break;
            }
        }
        if n < 0.0 {
            digits.push('-');
        }
        Ok(vm.string(&digits.into_iter().rev().collect::<String>()))
    },
    Core "toFixed" |vm, _, this, args| {
        let n = this_number(vm, this)?;
        let digits = number(vm, args, 0)?;
        let digits = if digits.is_nan() { 0.0 } else { digits.trunc() };
        if !(0.0..=100.0).contains(&digits) {
            return Err(vm.error("RangeError", "toFixed() digits argument must be between 0 and 100"));
        }
        if !n.is_finite() || n.abs() >= 1e21 {
            return vm.to_string(Value::number(n));
        }
        // Rust rounds the exact value to even on a tie; the specification rounds a tie up
        let scale = 10f64.powi(digits as i32);
        let scaled = n.abs() * scale;
        if scaled - scaled.floor() == 0.5 && scaled / scale == n.abs() {
            return Err(vm.error("Error", "unsupported: toFixed of a tie"));
        }
        let text = format!("{:.*}", digits as usize, n.abs());
        Ok(vm.string(&if n < 0.0 { format!("-{text}") } else { text }))
    },
    Core "numberValue" |vm, _, this, _| Ok(Value::number(this_number(vm, this)?)),
    Core "floor" |vm, _, _, args| math(vm, args, f64::floor),
    Core "log" |vm, _, _, args| math(vm, args, f64::ln),
    Core "log2" |vm, _, _, args| math(vm, args, f64::log2),
    Core "log10" |vm, _, _, args| math(vm, args, f64::log10),
    Core "exp" |vm, _, _, args| math(vm, args, f64::exp),
    Core "random" |vm, _, _, _| Ok(Value::number(vm.random())),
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
        match args.first() {
            None => Ok(vm.string("")),
            Some(&v) if is_symbol(v) => {
                let text = vm.describe(v);
                Ok(vm.string(&text))
            }
            Some(&v) => vm.to_string(v),
        }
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
    Global "URIError" |vm, callee, _, args| error(vm, callee, args),
    Global "EvalError" |vm, callee, _, args| error(vm, callee, args),
    ErrorProto "toString" |vm, _, this, _| error_to_string(vm, this),
    ObjectProto "valueOf" |_, _, this, _| Ok(this),
    ArrayProto "toString" |vm, _, this, _| join(vm, this, &[]),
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
    ArrayProto "pop" |vm, _, this, _| {
        let a = array_this(vm, this)?;
        let Some(&last) = vm.elements(a).last() else { return Ok(Value::UNDEFINED) };
        let n = object(a).length as usize;
        vm.resize(a, n - 1)?;
        Ok(last)
    },
    ArrayProto "join" |vm, _, this, args| join(vm, this, args),
    StringProto "charAt" |vm, _, this, args| {
        let s = vm.to_string(this)?;
        let i = number(vm, args, 0)?;
        let i = if i.is_nan() { 0.0 } else { i.trunc() };
        let unit = (i >= 0.0).then(|| units(s).get(i as usize).copied()).flatten();
        Ok(vm.rt.string(unit.as_slice()))
    },
    StringProto "includes" |vm, _, this, args| {
        let (s, needle) = searched(vm, this, arg(args, 0))?;
        let from = position(vm, arg(args, 1), 0.0, units(s).len())?;
        let hay = &units(s)[from..];
        let found = units(needle).is_empty() || search(hay, units(needle)).is_some();
        std::hint::black_box((s, needle));
        Ok(Value::bool(found))
    },
    StringProto "startsWith" |vm, _, this, args| {
        let (s, needle) = searched(vm, this, arg(args, 0))?;
        let at = position(vm, arg(args, 1), 0.0, units(s).len())?;
        let found = units(s)[at..].starts_with(units(needle));
        std::hint::black_box((s, needle));
        Ok(Value::bool(found))
    },
    StringProto "endsWith" |vm, _, this, args| {
        let (s, needle) = searched(vm, this, arg(args, 0))?;
        let len = units(s).len();
        let end = position(vm, arg(args, 1), len as f64, len)?;
        let found = units(s)[..end].ends_with(units(needle));
        std::hint::black_box((s, needle));
        Ok(Value::bool(found))
    },
    StringProto "indexOf" |vm, _, this, args| {
        if ops::nullish(this) {
            return Err(vm.error("TypeError", "String.prototype.indexOf called on null or undefined"));
        }
        let s = vm.to_string(this)?;
        let needle = vm.to_string(arg(args, 0))?;
        let from = match arg(args, 1) {
            Value::UNDEFINED => 0.0,
            v => vm.to_number(v)?,
        };
        let (hay, needle) = (units(s), units(needle));
        // NaN and negative starts are 0
        let from = (from.max(0.0) as usize).min(hay.len());
        let at = match needle.len() {
            0 => Some(from),
            _ => search(&hay[from..], needle).map(|i| from + i),
        };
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
        // what the prelude uses; `run_script` removes it afterwards
        let core = holder(vm, "__core");
        for (name, value) in [
            ("functionProto", vm.function_proto),
            ("stringProto", vm.string_proto),
            ("numberProto", vm.number_proto),
            ("arrayProto", vm.array_proto),
            ("objectProto", vm.object_proto),
            ("symbolProto", vm.symbol_proto),
            ("booleanProto", vm.boolean_proto),
            ("generatorProto", vm.generator_proto),
            ("globalObject", vm.global),
            ("iterator", vm.iterator_symbol),
            ("toPrimitive", vm.to_primitive_symbol),
        ] {
            let key = vm.rt.atom(name);
            vm.rt.define(core, key, value, 0);
        }
        let console = holder(vm, "console");
        let math = holder(vm, "Math");
        let object_ = holder(vm, "Object");
        let array = holder(vm, "Array");
        for (i, &(on, name)) in PLACES.iter().enumerate() {
            let f = vm.rt.object(vm.function_proto, 1);
            object(f).class = Class::Native;
            object(f).length = i as u32;
            let target = match on {
                On::Core => core,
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
            "URIError",
            "EvalError",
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
