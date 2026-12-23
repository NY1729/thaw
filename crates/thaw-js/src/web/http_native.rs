//! Natives for the node:http server shim (`crates/thaw-registry/.../http1.rs`): the request-head parse and the
//! header-token / header-value checks, each a single call instead of a regular expression and a script loop.
//! Anything unusual (non-ASCII text, a `__proto__` or index-like header name, a malformed line) answers `null`
//! and the shim runs its original script path, so behaviour and error texts stay unchanged.

use crate::{put, Interp, Value};

fn ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Splits `GET /path HTTP/1.1` into its three tokens (no leading/trailing whitespace allowed, as in the regexp).
fn start_line(line: &str) -> Option<(&str, &str, &str)> {
    let b = line.as_bytes();
    if b.is_empty() || ws(b[0]) || ws(b[b.len() - 1]) {
        return None;
    }
    let mut it = line.split(|c: char| ws(c as u8)).filter(|t| !t.is_empty());
    let (m, u, v) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    let ver = v.strip_prefix("HTTP/")?;
    let (a, c) = ver.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(a) && digits(c)).then_some((m, u, ver))
}

pub(crate) fn install(it: &mut Interp) {
    // __thaw_http_parse_head(text) -> [method, url, version, rawHeaders, headers, headersDistinct] | null
    let parse = it.native(|it, _, a| {
        let Some(Value::Str(text)) = a.first() else {
            return Ok(Value::Null);
        };
        let text: &str = text;
        if !text.is_ascii() {
            return Ok(Value::Null);
        }
        let mut lines = text.split("\r\n");
        let Some((method, url, ver)) = start_line(lines.next().unwrap_or("")) else {
            return Ok(Value::Null);
        };
        let mut raw: Vec<Value> = Vec::new();
        let mut keys: Vec<(String, Vec<String>)> = Vec::new();
        for line in lines {
            let Some(colon) = line.find(':') else {
                continue;
            };
            let name = &line[..colon];
            let key = name.to_ascii_lowercase();
            if key == "__proto__" || key.is_empty() || key.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(Value::Null);
            }
            let value = line[colon + 1..].trim_matches(|c: char| ws(c as u8));
            raw.push(Value::str(name));
            raw.push(Value::str(value));
            match keys.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(value.to_string()),
                None => keys.push((key, vec![value.to_string()])),
            }
        }
        let headers = it.plain();
        let distinct = it.plain();
        for (key, values) in &keys {
            let sep = if key == "cookie" { "; " } else { ", " };
            put(&headers, key, Value::str(&values.join(sep)));
            let list = values.iter().map(|v| Value::str(v)).collect();
            put(&distinct, key, it.array(list));
        }
        let out = vec![
            Value::str(method),
            Value::str(url),
            Value::str(ver),
            it.array(raw),
            Value::Object(headers),
            Value::Object(distinct),
        ];
        Ok(it.array(out))
    });
    it.global.declare("__thaw_http_parse_head", parse, true);
    // __thaw_http_head(status, message, map, names) -> the response head text, as ServerResponse._head builds it
    let head = it.native(|it, _, a| {
        let status = it.to_str(&a.first().cloned().unwrap_or(Value::Undefined));
        let message = it.to_str(&a.get(1).cloned().unwrap_or(Value::Undefined));
        let map = a.get(2).cloned().unwrap_or(Value::Undefined);
        let names = a.get(3).cloned().unwrap_or(Value::Undefined);
        let mut out = format!("HTTP/1.1 {status} {message}\r\n");
        let mut first = true;
        for key in it.own_keys(&map) {
            if !first {
                out.push_str("\r\n");
            }
            first = false;
            let name = it.get(&names, &key)?;
            let name = it.to_str(&name);
            let value = it.get(&map, &key)?;
            if let Value::Object(o) = &value {
                if matches!(&*o.kind.borrow(), crate::Kind::Array(_)) {
                    let len = it.get(&value, "length")?;
                    let len = it.num(&len) as usize;
                    for i in 0..len {
                        if i > 0 {
                            out.push_str("\r\n");
                        }
                        let item = it.get(&value, &i.to_string())?;
                        out.push_str(&name);
                        out.push_str(": ");
                        out.push_str(&it.to_str(&item));
                    }
                    continue;
                }
            }
            out.push_str(&name);
            out.push_str(": ");
            out.push_str(&it.to_str(&value));
        }
        out.push_str("\r\n\r\n");
        Ok(Value::str(&out))
    });
    it.global.declare("__thaw_http_head", head, true);
    // __thaw_http_has(map, name) -> whether `map` has an own property named String(name).toLowerCase()
    let has = it.native(|it, _, a| {
        let map = a.first().cloned().unwrap_or(Value::Undefined);
        let name = it
            .to_str(&a.get(1).cloned().unwrap_or(Value::Undefined))
            .to_lowercase();
        let Value::Object(o) = &map else {
            return Ok(Value::Bool(false));
        };
        Ok(Value::Bool(crate::find_own(o, &name).is_some()))
    });
    it.global.declare("__thaw_http_has", has, true);
    // __thaw_http_token(string) -> whether it is a non-empty HTTP token
    let token = it.native(|_, _, a| {
        let ok = matches!(a.first(), Some(Value::Str(s)) if !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&b)));
        Ok(Value::Bool(ok))
    });
    it.global.declare("__thaw_http_token", token, true);
    // __thaw_http_value_ok(string) -> no character outside \t, \x20-\x7e, \x80-\xff
    let value_ok = it.native(|_, _, a| {
        let ok = matches!(a.first(), Some(Value::Str(s)) if s.chars().all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}')));
        Ok(Value::Bool(ok))
    });
    it.global.declare("__thaw_http_value_ok", value_ok, true);
}
