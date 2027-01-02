//! `node:sqlite` host (cargo feature `sqlite`): the `__thaw_sqlite_*` natives over thaw-sqlite, which the
//! registry's node:sqlite shim calls. Handles are integers in thread-local tables (one realm per thread);
//! databases and statements never cross threads, so the non-Send SQLite handles stay on their thread.

mod db;
#[cfg(test)]
mod sqlite_tests;
mod state;
mod wire;

use state::*;
use thaw_sqlite::Stmt;

use crate::*;

/// Throws an `Error` whose `code` is the node:sqlite code; SQLite failures also carry `errcode` and `errstr`.
fn throw<T>(it: &mut Interp, fail: Fail) -> R<T> {
    let (message, props) = match fail {
        Fail::Sqlite(e) => (
            e.message.clone(),
            vec![
                ("code", Value::str("ERR_SQLITE_ERROR")),
                ("errcode", Value::Number(f64::from(e.errcode))),
                ("errstr", Value::str(&e.errstr)),
            ],
        ),
        Fail::State(m) => (m, vec![("code", Value::str("ERR_INVALID_STATE"))]),
        Fail::Arg(m) => (m, vec![("code", Value::str("ERR_INVALID_ARG_TYPE"))]),
    };
    match it.throw_error::<T>("Error", &message) {
        Err(Ctl::Throw(err)) => {
            for (key, value) in props {
                it.set(&err, key, value)?;
            }
            Err(Ctl::Throw(err))
        }
        other => other,
    }
}

pub(crate) fn install(it: &mut Interp) {
    for (name, f) in NATIVES {
        let f = *f;
        let native = it.native(move |it, _, a| match f(it, a) {
            Ok(v) => Ok(v),
            Err(fail) => throw(it, fail),
        });
        it.global.clone().declare(name, native, true);
    }
}
