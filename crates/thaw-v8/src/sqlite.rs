//! The `__thaw_sqlite_*` natives (cargo feature `sqlite`): thaw-js's `sqlite/` files over the few engine values
//! they use. Only primitives cross: the shim sends and reads JSON text.

#[path = "../../thaw-js/src/sqlite/db.rs"]
mod db;
// thaw-js's tests of the natives and of the shim, on this engine
#[cfg(test)]
#[path = "../../thaw-js/src/sqlite/sqlite_tests.rs"]
mod sqlite_tests;
#[path = "../../thaw-js/src/sqlite/state.rs"]
mod state;
#[path = "../../thaw-js/src/sqlite/wire.rs"]
mod wire;

use state::*;
use thaw_sqlite::Stmt;

use crate::host::Scope;

/// What db.rs calls thaw-js's `Value`.
enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
}

impl Value {
    fn str(text: &str) -> Self {
        Value::Str(text.to_string())
    }

    fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
        }
    }
}

/// What db.rs calls thaw-js's `Interp`: the two conversions it makes (and, in tests, a script's output).
#[derive(Default)]
struct Interp {
    #[cfg(test)]
    out: Vec<String>,
}

#[cfg(test)]
impl Interp {
    fn new() -> Self {
        Self::default()
    }

    /// Runs `source`, collecting its `console.log` lines in `out`.
    fn run(&mut self, source: &str) -> Result<(), String> {
        let source = format!(
            "(() => {{ const out = []; const console = {{ log: (...a) => out.push(a.map(String).join(' ')) }};\n{source}\nreturn out.join('\\u0001'); }})()"
        );
        let out = crate::with_runtime(|scope| {
            crate::run(scope, &source).map(|value| value.to_rust_string_lossy(scope))
        })?;
        self.out = out.split('\u{1}').map(str::to_string).collect();
        Ok(())
    }
}

impl Interp {
    fn num(&mut self, value: &Value) -> f64 {
        match value {
            Value::Number(n) => *n,
            _ => 0.0,
        }
    }

    // thaw-js's names, which db.rs calls
    #[allow(clippy::wrong_self_convention)]
    fn to_str(&mut self, value: &Value) -> String {
        match value {
            Value::Str(s) => s.clone(),
            _ => String::new(),
        }
    }
}

fn arg(args: &[Value], i: usize) -> Value {
    match args.get(i) {
        None | Some(Value::Undefined) => Value::Undefined,
        Some(Value::Null) => Value::Null,
        Some(Value::Bool(b)) => Value::Bool(*b),
        Some(Value::Number(n)) => Value::Number(*n),
        Some(Value::Str(s)) => Value::Str(s.clone()),
    }
}

/// An `Error` with the node:sqlite `code`; SQLite failures also carry `errcode` and `errstr`.
fn throw(scope: Scope, fail: Fail) {
    let (message, code, sqlite) = match fail {
        Fail::Sqlite(e) => (e.message, "ERR_SQLITE_ERROR", Some((e.errcode, e.errstr))),
        Fail::State(m) => (m, "ERR_INVALID_STATE", None),
        Fail::Arg(m) => (m, "ERR_INVALID_ARG_TYPE", None),
    };
    let message = v8::String::new(scope, &message).unwrap();
    let error = v8::Exception::error(scope, message);
    let object = v8::Local::<v8::Object>::try_from(error).expect("an Error is an object");
    let set = |scope: Scope, name: &str, value: v8::Local<v8::Value>| {
        let name = v8::String::new(scope, name).unwrap();
        object.set(scope, name.into(), value);
    };
    let code = v8::String::new(scope, code).unwrap();
    set(scope, "code", code.into());
    if let Some((errcode, errstr)) = sqlite {
        let errcode = v8::Integer::new(scope, errcode);
        set(scope, "errcode", errcode.into());
        let errstr = v8::String::new(scope, &errstr).unwrap();
        set(scope, "errstr", errstr.into());
    }
    scope.throw_exception(error);
}

fn call(scope: &mut v8::PinScope, args: v8::FunctionCallbackArguments, mut rv: v8::ReturnValue) {
    let native = NATIVES[args.data().uint32_value(scope).unwrap_or(0) as usize].1;
    let values: Vec<Value> = (0..args.length())
        .map(|i| {
            let value = args.get(i);
            if value.is_undefined() {
                Value::Undefined
            } else if value.is_null() {
                Value::Null
            } else if value.is_boolean() {
                Value::Bool(value.is_true())
            } else if let Ok(number) = v8::Local::<v8::Number>::try_from(value) {
                Value::Number(number.value())
            } else {
                Value::Str(value.to_rust_string_lossy(scope))
            }
        })
        .collect();
    match native(&mut Interp::default(), &values) {
        Ok(Value::Undefined) => {}
        Ok(Value::Null) => rv.set_null(),
        Ok(Value::Bool(b)) => rv.set_bool(b),
        Ok(Value::Number(n)) => rv.set_double(n),
        Ok(Value::Str(s)) => crate::host::ret(scope, &mut rv, &s),
        Err(fail) => throw(scope, fail),
    }
}

pub(crate) fn install(scope: Scope) {
    let global = scope.get_current_context().global(scope);
    for (index, (name, _)) in NATIVES.iter().enumerate() {
        let data = v8::Integer::new(scope, index as i32);
        let function = v8::Function::builder(call)
            .data(data.into())
            .build(scope)
            .unwrap();
        let name = v8::String::new(scope, name).unwrap();
        global.set(scope, name.into(), function.into());
    }
}
