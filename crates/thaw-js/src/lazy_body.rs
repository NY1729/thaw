//! Builtin function bodies kept as text until the first call (`LazyBody`, `Interp::ensure_body`).
//!
//! A prelude is parsed once and its functions are instantiated as the run reaches them, which keeps a copy of each
//! body's AST in the function's definition. About 95% of those functions are never called in a run, and an AST is
//! about 16 times its source text, so the body is parsed again from the text when the function is first called.
//! The text is trusted (it parsed as a whole once), so the snippet is parsed without the early-error checks, at its
//! original position: every span in it is the span the node had in the whole run.

use super::*;
use swc_ecma_visit::{VisitMut, VisitMutWith};
use thaw_parser::common::SyntaxContext;

/// Bodies shorter than this stay ASTs: the parse costs more than the few nodes hold.
pub(crate) const LAZY_BODY_MIN: usize = 120;

thread_local! {
    static VERIFY: Cell<bool> = const { Cell::new(false) };
    static OFF: Cell<bool> = const { Cell::new(false) };
}

/// `THAW_JS_LAZY_BODIES=0` keeps every body an AST.
pub(crate) fn lazy_bodies_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("THAW_JS_LAZY_BODIES").map_or(true, |v| v != "0"))
        && !OFF.with(Cell::get)
}

/// A test builds a realm with every body an AST, to compare it with one built lazy.
#[cfg(test)]
pub(crate) fn set_off(on: bool) {
    OFF.with(|v| v.set(on));
}

/// While on (`THAW_JS_LAZY_VERIFY=1`, or a test through `set_verify`), every lazy body is also parsed when its
/// function is instantiated and compared with the AST the run holds.
pub(crate) fn lazy_verify_on() -> bool {
    static ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| std::env::var("THAW_JS_LAZY_VERIFY").is_ok_and(|v| v == "1"))
        || VERIFY.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn set_verify(on: bool) {
    VERIFY.with(|v| v.set(on));
}

/// The lazy form of `b`, the block body of a function of this kind whose run's text is `text`, or `None` when the
/// body stays an AST: it needs context the wrapper does not give (`super`, private names, `new.target`,
/// `import.meta`), or it is too small to matter.
pub(crate) fn lazy_body_in(
    text: &Rc<str>,
    b: &a::FunctionBody,
    is_async: bool,
    is_gen: bool,
    arrow: bool,
) -> Option<LazyBody> {
    let (lo, hi) = (b.span.lo.0, b.span.hi.0);
    let body = text.get(lo.checked_sub(1)? as usize..hi.checked_sub(1)? as usize)?;
    if body.len() < LAZY_BODY_MIN
        || !body.starts_with('{')
        || !body.ends_with('}')
        || ["super", "#", "new.target", "import.meta"]
            .iter()
            .any(|t| body.contains(t))
    {
        return None;
    }
    let wrap = match (arrow, is_async, is_gen) {
        (true, false, _) => Wrap::Arrow,
        (true, true, _) => Wrap::AsyncArrow,
        (false, false, false) => Wrap::Function,
        (false, true, false) => Wrap::Async,
        (false, false, true) => Wrap::Generator,
        (false, true, true) => Wrap::AsyncGenerator,
    };
    // the wrapper's text sits before the body: its positions start `prefix` bytes earlier
    if (lo as usize) <= wrap.prefix().len() {
        return None;
    }
    Some(LazyBody {
        text: text.clone(),
        lo,
        hi,
        wrap,
    })
}

/// The body's text wrapped in a function of its kind, parsed at the body's own position.
pub(crate) fn parse_lazy_body(l: &LazyBody) -> Result<a::Module, String> {
    let body = l
        .text
        .get(l.lo as usize - 1..l.hi as usize - 1)
        .ok_or("the body is outside its source text")?;
    let prefix = l.wrap.prefix();
    let snippet = format!("{prefix}{body})");
    thaw_parser::parse_script_snippet(&snippet, l.lo - prefix.len() as u32)
}

/// The statements of the body in the module `parse_lazy_body` returned.
pub(crate) fn lazy_stmts(module: a::Module, wrap: Wrap) -> Option<Vec<a::Stmt>> {
    let Some(a::ModuleItem::Stmt(a::Stmt::Expr(e))) = module.body.into_iter().next() else {
        return None;
    };
    let a::Expr::Paren(p) = *e.expr else {
        return None;
    };
    match (*p.expr, wrap) {
        (a::Expr::Fn(f), w) if !matches!(w, Wrap::Arrow | Wrap::AsyncArrow) => {
            f.function.body.map(|b| b.stmts)
        }
        (a::Expr::Arrow(f), Wrap::Arrow | Wrap::AsyncArrow) => match *f.body {
            a::ArrowFunctionBody::FunctionBody(b) => Some(b.stmts),
            _ => None,
        },
        _ => None,
    }
}

/// Clears what annotation sets (the hint ids in identifiers' contexts), so two parses compare equal.
struct ClearHints;

impl VisitMut for ClearHints {
    fn visit_mut_ident(&mut self, i: &mut a::Ident) {
        i.ctxt = SyntaxContext::empty();
    }
}

/// Panics unless the body parsed again from `l` is the AST `eager` the run holds (hint ids aside).
pub(crate) fn verify_lazy_body(l: &LazyBody, eager: &[a::Stmt]) {
    let mut module = parse_lazy_body(l).unwrap_or_else(|e| {
        panic!(
            "lazy body at {}..{} does not parse again: {e}\n{}",
            l.lo,
            l.hi,
            &l.text[l.lo as usize - 1..(l.hi as usize - 1).min(l.text.len())]
        )
    });
    // annotation must work on the snippet too (private names are excluded, so only the hint ids change)
    let mut table = Vec::new();
    hints::annotate(&mut module, &mut table);
    let mut lazy = lazy_stmts(module, l.wrap).expect("the wrapper has the shape it was built with");
    let mut eager = eager.to_vec();
    lazy.visit_mut_with(&mut ClearHints);
    eager.visit_mut_with(&mut ClearHints);
    let (lazy, eager) = (format!("{lazy:?}"), format!("{eager:?}"));
    assert!(
        lazy == eager,
        "lazy body at {}..{} differs from its eager parse\nlazy : {}\neager: {}",
        l.lo,
        l.hi,
        &lazy[..lazy.len().min(400)],
        &eager[..eager.len().min(400)]
    );
}
