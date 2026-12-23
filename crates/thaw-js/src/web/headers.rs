//! Native list behind `Headers` (the class shell, iterators and error texts stay in `fetch.js`). A `Headers` object
//! carries its entries in `Kind::Headers`: a `get`/`has`/`set`/`append`/`delete`/`getSetCookie` is one native call
//! with no regular-expression validation, array filtering or `WeakMap` lookup in script.

use crate::{Interp, Kind, Obj, Value, R};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(crate) struct HeadersData {
    /// Entries in insertion order: lower-cased name, trimmed value.
    list: RefCell<Vec<(Rc<str>, Rc<str>)>>,
    immutable: Cell<bool>,
}

fn data(this: &Value) -> Option<Obj> {
    match this {
        Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Headers(_)) => Some(o.clone()),
        _ => None,
    }
}

fn with<T>(o: &Obj, f: impl FnOnce(&HeadersData) -> T) -> T {
    match &*o.kind.borrow() {
        Kind::Headers(d) => f(d),
        _ => unreachable!("checked by `data`"),
    }
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

/// `headerName`: `String(value).toLowerCase()` that must be a non-empty HTTP token.
fn name_of(it: &mut Interp, v: &Value) -> R<Rc<str>> {
    let text = it.to_str(v);
    let lower = text.to_lowercase();
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&b);
    if lower.is_empty() || !lower.bytes().all(token) {
        return it.throw_error("TypeError", &format!("invalid header name: {text}"));
    }
    Ok(lower.into())
}

/// `headerValue`: no NUL / CR / LF and only code points up to U+00FF; surrounding tabs and spaces are dropped.
fn value_of(it: &mut Interp, v: &Value) -> R<Rc<str>> {
    let text = it.to_str(v);
    if text
        .chars()
        .any(|c| matches!(c, '\0' | '\r' | '\n') || c > '\u{ff}')
    {
        return it.throw_error("TypeError", &format!("invalid header value: {text}"));
    }
    Ok(text.trim_matches(|c| c == '\t' || c == ' ').into())
}

fn receiver(it: &mut Interp, this: &Value) -> R<Obj> {
    match data(this) {
        Some(o) => Ok(o),
        None => it.throw_error("TypeError", "invalid Headers receiver"),
    }
}

fn writable(it: &mut Interp, o: &Obj) -> R<()> {
    if with(o, |d| d.immutable.get()) {
        return it.throw_error("TypeError", "Headers are immutable");
    }
    Ok(())
}

/// The entries as `getSetCookie` / iteration see them: names sorted, equal names combined with ", "
/// (every `set-cookie` stays its own entry).
fn normalized(o: &Obj) -> Vec<(Rc<str>, String)> {
    with(o, |d| {
        let list = d.list.borrow();
        let mut names: Vec<&Rc<str>> = list.iter().map(|(n, _)| n).collect();
        names.sort();
        names.dedup();
        let mut out = Vec::new();
        for name in names {
            let values = list.iter().filter(|(n, _)| n == name).map(|(_, v)| &**v);
            if &**name == "set-cookie" {
                out.extend(values.map(|v| (name.clone(), v.to_string())));
            } else {
                out.push((name.clone(), values.collect::<Vec<_>>().join(", ")));
            }
        }
        out
    })
}

pub(crate) fn install(it: &mut Interp) {
    let new = it.native(|_, _, a| {
        if let Some(Value::Object(o)) = a.first() {
            *o.kind.borrow_mut() = Kind::Headers(Box::new(HeadersData {
                list: RefCell::new(Vec::new()),
                immutable: Cell::new(false),
            }));
        }
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_hdr_new", new, true);
    let is = it.native(|_, _, a| Ok(Value::Bool(data(&arg(a, 0)).is_some())));
    it.global.declare("__thaw_hdr_is", is, true);
    // copy every entry of another Headers (unnormalised) into `this`
    let copy = it.native(|it, _, a| {
        let to = receiver(it, &arg(a, 0))?;
        let Some(from) = data(&arg(a, 1)) else {
            return it.throw_error("TypeError", "invalid Headers receiver");
        };
        let entries = with(&from, |d| d.list.borrow().clone());
        writable(it, &to)?;
        with(&to, |d| d.list.borrow_mut().extend(entries));
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_hdr_copy", copy, true);
    let freeze = it.native(|_, _, a| {
        if let Some(o) = data(&arg(a, 0)) {
            with(&o, |d| d.immutable.set(true));
        }
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_hdr_freeze", freeze, true);
    let frozen = it.native(|_, _, a| {
        Ok(Value::Bool(
            data(&arg(a, 0)).is_some_and(|o| with(&o, |d| d.immutable.get())),
        ))
    });
    it.global.declare("__thaw_hdr_frozen", frozen, true);
    let entries = it.native(|it, _, a| {
        let o = receiver(it, &arg(a, 0))?;
        let pairs = normalized(&o)
            .into_iter()
            .map(|(n, v)| it.array(vec![Value::str(&n), Value::str(&v)]))
            .collect();
        Ok(it.array(pairs))
    });
    it.global.declare("__thaw_hdr_entries", entries, true);
    // the six public methods, as one object of natives (the script installs them on `Headers.prototype`)
    let methods = it.plain();
    let m: &Obj = &methods;
    it.set_native(m, "append", |it, this, a| {
        let o = receiver(it, this)?;
        let name = name_of(it, &arg(a, 0))?;
        let value = value_of(it, &arg(a, 1))?;
        writable(it, &o)?;
        with(&o, |d| d.list.borrow_mut().push((name, value)));
        Ok(Value::Undefined)
    });
    it.set_native(m, "delete", |it, this, a| {
        let name = name_of(it, &arg(a, 0))?;
        let o = receiver(it, this)?;
        writable(it, &o)?;
        with(&o, |d| d.list.borrow_mut().retain(|(n, _)| *n != name));
        Ok(Value::Undefined)
    });
    it.set_native(m, "get", |it, this, a| {
        let name = name_of(it, &arg(a, 0))?;
        let o = receiver(it, this)?;
        let joined = with(&o, |d| {
            let list = d.list.borrow();
            let mut values = list
                .iter()
                .filter(|(n, _)| *n == name)
                .map(|(_, v)| &**v)
                .peekable();
            values.peek()?;
            Some(values.collect::<Vec<_>>().join(", "))
        });
        Ok(joined.map_or(Value::Null, |s| Value::str(&s)))
    });
    it.set_native(m, "has", |it, this, a| {
        let name = name_of(it, &arg(a, 0))?;
        let o = receiver(it, this)?;
        Ok(Value::Bool(with(&o, |d| {
            d.list.borrow().iter().any(|(n, _)| *n == name)
        })))
    });
    it.set_native(m, "set", |it, this, a| {
        let name = name_of(it, &arg(a, 0))?;
        let value = value_of(it, &arg(a, 1))?;
        let o = receiver(it, this)?;
        writable(it, &o)?;
        with(&o, |d| {
            let mut list = d.list.borrow_mut();
            list.retain(|(n, _)| *n != name);
            list.push((name, value));
        });
        Ok(Value::Undefined)
    });
    it.set_native(m, "getSetCookie", |it, this, _| {
        let o = receiver(it, this)?;
        let cookies: Vec<Value> = with(&o, |d| {
            d.list
                .borrow()
                .iter()
                .filter(|(n, _)| &**n == "set-cookie")
                .map(|(_, v)| Value::str(v))
                .collect()
        });
        Ok(it.array(cookies))
    });
    it.global
        .declare("__thaw_hdr_methods", Value::Object(methods), true);
}
