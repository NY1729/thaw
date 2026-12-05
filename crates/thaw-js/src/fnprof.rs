//! `THAW_JS_FNPROF=1`: a sampling profile of the JS functions the program spends its time in, with each function
//! classified by what its own body does (see `classify`). A 1 ms timer thread raises a flag; the interpreter takes
//! the sample at its next asynchronous-event check and charges the innermost JS function (natives it called
//! included). The table is printed to stderr as TSV at exit:
//!
//! ```text
//! fnprof<TAB><samples><TAB><category><TAB><name><TAB><run:start-end>        (descending)
//! fnprof-total<TAB><category><TAB><samples><TAB><percent>
//! ```
//!
//! Categories (the stage-0 measurement of the JS-to-HIR plan: how much executed time sits in functions a typed
//! ahead-of-time lowering could take):
//! * `leaf-pure`: no `this`, no closures, no `new`, no calls except builtin-looking ones (`Math.x`, string/array
//!   methods), no property reads besides `.length`/those methods; no async/generator/try/with/arguments/spread/patterns.
//! * `leaf-shape`: as above but reads/writes properties or `this` fields (needs the object shape known).
//! * `glue`: calls other (user) functions or methods; no dynamic features.
//! * `closure`: creates closures or classes or uses `new`.
//! * `dynamic`: async, generator, try, with, `arguments`, spread, destructuring, tagged templates.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

use swc_ecma_visit::{Visit, VisitWith};
use thaw_parser::ast as a;

use crate::{Body, FuncDef, Interp};

static STATE: AtomicU8 = AtomicU8::new(0);
static DUE: AtomicBool = AtomicBool::new(false);
static TABLE: OnceLock<Mutex<HashMap<(u32, u32), Row>>> = OnceLock::new();

struct Row {
    samples: u64,
    cat: &'static str,
    name: String,
    src: String,
}

/// Whether profiling is on (one relaxed load after the first call).
#[inline]
pub(crate) fn on() -> bool {
    match STATE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => init(),
    }
}

#[cold]
fn init() -> bool {
    let enabled = std::env::var_os("THAW_JS_FNPROF").is_some_and(|v| v == "1");
    STATE.store(if enabled { 2 } else { 1 }, Ordering::Relaxed);
    if enabled {
        TABLE.get_or_init(Default::default);
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(1));
            DUE.store(true, Ordering::Relaxed);
        });
        // SAFETY: registers a plain `extern "C"` function.
        unsafe { libc::atexit(dump) };
    }
    enabled
}

impl Interp {
    /// Takes a sample when the timer has asked for one.
    #[inline]
    pub(crate) fn fnprof_tick(&mut self) {
        if on() && DUE.swap(false, Ordering::Relaxed) {
            if let Some((def, ..)) = self.call_frames.last() {
                record(def);
            }
        }
    }
}

fn record(def: &FuncDef) {
    let Some(t) = TABLE.get() else { return };
    let Ok(mut t) = t.lock() else { return };
    let key = (def.src.0, def.src.1);
    t.entry(key)
        .or_insert_with(|| Row {
            samples: 0,
            cat: classify(def),
            name: def.name.as_deref().unwrap_or("<anonymous>").to_string(),
            src: format!("{}:{}-{}", def.src.0, def.src.1, def.src.2),
        })
        .samples += 1;
}

extern "C" fn dump() {
    let Some(t) = TABLE.get() else { return };
    let Ok(t) = t.lock() else { return };
    let mut rows: Vec<&Row> = t.values().collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.samples));
    let total: u64 = rows.iter().map(|r| r.samples).sum();
    let mut by: HashMap<&str, u64> = HashMap::new();
    for r in &rows {
        *by.entry(r.cat).or_default() += r.samples;
    }
    for r in rows.iter().take(60) {
        eprintln!("fnprof\t{}\t{}\t{}\t{}", r.samples, r.cat, r.name, r.src);
    }
    let mut cats: Vec<_> = by.into_iter().collect();
    cats.sort_by_key(|c| std::cmp::Reverse(c.1));
    for (c, n) in cats {
        eprintln!(
            "fnprof-total\t{c}\t{n}\t{:.1}",
            n as f64 * 100.0 / total.max(1) as f64
        );
    }
}

#[derive(Default)]
struct Feat {
    dynamic: bool,
    closure: bool,
    user_calls: u32,
    builtin_calls: u32,
    shape: bool,
}

const BUILTIN_OBJS: &[&str] = &[
    "Math",
    "String",
    "Number",
    "Array",
    "Object",
    "JSON",
    "Date",
    "Symbol",
    "Boolean",
    "Reflect",
    "isNaN",
    "parseInt",
    "parseFloat",
    "isFinite",
];
const BUILTIN_METHODS: &[&str] = &[
    "charCodeAt",
    "charAt",
    "codePointAt",
    "slice",
    "substring",
    "substr",
    "indexOf",
    "lastIndexOf",
    "startsWith",
    "endsWith",
    "includes",
    "toLowerCase",
    "toUpperCase",
    "trim",
    "split",
    "join",
    "push",
    "pop",
    "shift",
    "unshift",
    "concat",
    "toString",
    "replace",
    "test",
    "exec",
    "match",
    "fromCharCode",
    "isArray",
    "keys",
    "hasOwnProperty",
    "call",
    "apply",
];

impl Visit for Feat {
    fn visit_function(&mut self, _: &a::Function) {
        self.closure = true;
    }
    fn visit_arrow_expr(&mut self, _: &a::ArrowExpr) {
        self.closure = true;
    }
    fn visit_class(&mut self, _: &a::Class) {
        self.closure = true;
    }
    fn visit_new_expr(&mut self, n: &a::NewExpr) {
        self.closure = true;
        n.visit_children_with(self);
    }
    fn visit_try_stmt(&mut self, n: &a::TryStmt) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_with_stmt(&mut self, n: &a::WithStmt) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_await_expr(&mut self, n: &a::AwaitExpr) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_yield_expr(&mut self, n: &a::YieldExpr) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_spread_element(&mut self, n: &a::SpreadElement) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_expr_or_spread(&mut self, n: &a::ExprOrSpread) {
        if n.spread.is_some() {
            self.dynamic = true;
        }
        n.visit_children_with(self);
    }
    fn visit_tagged_tpl(&mut self, n: &a::TaggedTpl) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_object_pat(&mut self, n: &a::ObjectPat) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_array_pat(&mut self, n: &a::ArrayPat) {
        self.dynamic = true;
        n.visit_children_with(self);
    }
    fn visit_ident(&mut self, i: &a::Ident) {
        if &*i.sym == "arguments" {
            self.dynamic = true;
        }
    }
    fn visit_this_expr(&mut self, _: &a::ThisExpr) {
        self.shape = true;
    }
    fn visit_member_expr(&mut self, m: &a::MemberExpr) {
        if let a::MemberProp::Ident(p) = &m.prop {
            if &*p.sym != "length" && !BUILTIN_METHODS.contains(&&*p.sym) {
                self.shape = true;
            }
        }
        m.visit_children_with(self);
    }
    fn visit_call_expr(&mut self, c: &a::CallExpr) {
        let builtin = match &c.callee {
            a::Callee::Expr(e) => match &**e {
                a::Expr::Ident(i) => BUILTIN_OBJS.contains(&&*i.sym),
                a::Expr::Member(m) => {
                    let obj_builtin =
                        matches!(&*m.obj, a::Expr::Ident(i) if BUILTIN_OBJS.contains(&&*i.sym));
                    let meth = matches!(&m.prop, a::MemberProp::Ident(p) if BUILTIN_METHODS.contains(&&*p.sym));
                    obj_builtin || meth
                }
                _ => false,
            },
            _ => false,
        };
        if builtin {
            self.builtin_calls += 1;
        } else {
            self.user_calls += 1;
        }
        c.visit_children_with(self);
    }
}

fn classify(def: &FuncDef) -> &'static str {
    let mut f = Feat::default();
    if def.is_async || def.is_gen || def.uses_arguments {
        f.dynamic = true;
    }
    for p in &def.params {
        match p {
            a::Pat::Ident(_) => {}
            _ => f.dynamic = true,
        }
    }
    match &def.body {
        Body::Block(stmts) => stmts.visit_with(&mut f),
        Body::Expr(e) => e.visit_with(&mut f),
    }
    if f.dynamic {
        "dynamic"
    } else if f.closure {
        "closure"
    } else if f.user_calls > 0 {
        "glue"
    } else if f.shape || def.uses_this {
        "leaf-shape"
    } else {
        "leaf-pure"
    }
}
