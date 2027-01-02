//! The engine-free half of the `node:sqlite` host: handle tables, failures and the native list. thaw-v8 includes
//! this file with db.rs and wire.rs; `Interp` and `Value` are whatever the including module has.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use thaw_sqlite::{Db, Stmt};

use super::{db, Interp, Value};

/// An open connection and the path it was opened with (`:memory:` / "" have no location).
pub(crate) struct DbEntry {
    pub(super) db: Db,
    pub(super) path: String,
}

/// A prepared statement, its database handle, and the per-statement read/bind options.
pub(crate) struct StmtEntry {
    pub(super) db: u32,
    pub(super) stmt: Stmt,
    pub(super) big_ints: bool,
    pub(super) allow_bare: bool,
    pub(super) allow_unknown: bool,
}

thread_local! {
    pub(crate) static DBS: RefCell<HashMap<u32, DbEntry>> = RefCell::new(HashMap::new());
    pub(crate) static STMTS: RefCell<HashMap<u32, StmtEntry>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u32> = const { Cell::new(1) };
}

// ponytail: handles live until their database closes or the thread exits; add a GC-driven finalize
// when the shim needs statements released before that.
pub(crate) fn next_id() -> u32 {
    NEXT.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    })
}

/// A failed native: SQLite's own error, or a node:sqlite misuse (`ERR_INVALID_STATE`, `ERR_INVALID_ARG_TYPE`).
pub(crate) enum Fail {
    Sqlite(thaw_sqlite::Error),
    State(String),
    Arg(String),
}

impl From<thaw_sqlite::Error> for Fail {
    fn from(e: thaw_sqlite::Error) -> Self {
        Fail::Sqlite(e)
    }
}

pub(crate) type NR<T> = Result<T, Fail>;
pub(crate) type NativeFn = fn(&mut Interp, &[Value]) -> NR<Value>;

pub(crate) const NATIVES: &[(&str, NativeFn)] = &[
    ("__thaw_sqlite_open", db::open),
    ("__thaw_sqlite_close", db::close),
    ("__thaw_sqlite_is_open", db::is_open),
    ("__thaw_sqlite_is_transaction", db::is_transaction),
    ("__thaw_sqlite_location", db::location),
    ("__thaw_sqlite_exec", db::exec),
    ("__thaw_sqlite_prepare", db::prepare),
    ("__thaw_sqlite_stmt_start", db::stmt_start),
    ("__thaw_sqlite_stmt_step", db::stmt_step),
    ("__thaw_sqlite_stmt_reset", db::stmt_reset),
    ("__thaw_sqlite_stmt_run", db::stmt_run),
    ("__thaw_sqlite_stmt_get", db::stmt_get),
    ("__thaw_sqlite_stmt_all", db::stmt_all),
    ("__thaw_sqlite_stmt_columns", db::stmt_columns),
    ("__thaw_sqlite_stmt_source_sql", db::stmt_source_sql),
    ("__thaw_sqlite_stmt_expanded_sql", db::stmt_expanded_sql),
    ("__thaw_sqlite_stmt_set_flag", db::stmt_set_flag),
];
