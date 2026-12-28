//! Drops class-method receiver checks (`__thaw_assert_class_identity(e, "C")`) whose operand provably
//! is an instance of `C`.
//!
//! TypeScript is structural, so a `C`-typed value may be a plain object of the same shape; every
//! `c.method()` therefore checks the receiver's nominal identity at run time. The check cannot fail
//! when the value comes from `new C` (a constructor's `ClassAlloc` registers `C`'s ancestry) or from
//! a function that always returns such a value. This pass proves that for
//! * a constructor allocation, and a call of a function whose every `return` is proven (or returns
//!   its own unmodified parameter: the shape of a class `initialize`),
//! * an immediately-invoked lambda, from its arguments and its body's exits,
//! * a local whose only definitions (one `let` that comes first in the body, plus `x = value`
//!   statements) are all proven, and
//! * a passed check itself.
//!
//! Anything the pass does not recognise counts as unknown. A local qualifies only when every textual
//! occurrence of its name in the function is a read, its `let`, a statement-level assignment or a
//! lambda parameter entry, so an unrecognised write form disqualifies it instead of being missed.
//! Checks inside a lambda that is not called at once are left alone (it may run before the local's
//! `let`). Programs that can re-register an object's identity (`__thaw_object_set_class_identity`,
//! `setPrototypeOf`) are left unchanged. Model and proof: thaw-tmp/verified-opt/VerifiedOpt/Provenance.lean.
use super::*;
use std::collections::{BTreeSet, HashMap};

const ASSERT: &str = "__thaw_assert_class_identity";
const MARKER: &str = "__thaw_class_identity_\u{1e}";
/// Bounds the alternating local/summary fixpoint; stopping early only proves less.
const MAX_ROUNDS: usize = 8;

/// Class names known to be in a value's identity ancestry.
type Classes = BTreeSet<String>;

#[derive(Clone, PartialEq)]
enum Summary {
    /// Every return is an instance whose ancestry includes these classes.
    Classes(Classes),
    /// Every return is the (never reassigned) parameter at this position.
    Param(usize),
}

type Env = HashMap<Symbol, Classes>;
type Summaries = HashMap<Symbol, Summary>;

fn ancestry(ty: &HirType) -> Option<Classes> {
    let HirType::Object(fields) = ty else {
        return None;
    };
    let (marker, HirType::Bool) = fields.first()? else {
        return None;
    };
    let chain = marker.strip_prefix(MARKER)?;
    Some(chain.split('\u{1f}').map(str::to_string).collect())
}

fn meet(a: Option<Classes>, b: Option<Classes>) -> Option<Classes> {
    let common: Classes = a?.intersection(&b?).cloned().collect();
    (!common.is_empty()).then_some(common)
}

fn assert_parts(expr: &HirExpr) -> Option<(&HirExpr, &str)> {
    let HirExpr::Call(callee, args) = expr else {
        return None;
    };
    if !matches!(callee.as_ref(), HirExpr::Var(name) if name == ASSERT) {
        return None;
    }
    match args.as_slice() {
        [object, HirExpr::Lit(HirLit::Str(class))] if !class.is_empty() => Some((object, class)),
        _ => None,
    }
}

/// Whether the only occurrences of `name` in `text` (a `{:?}` rendering) are reads and lambda
/// parameter entries, i.e. nothing in `text` writes it.
fn never_written(text: &str, name: &str) -> bool {
    let quoted = format!("{name:?}");
    text.matches(&quoted).count()
        == text.matches(&format!("Var({quoted})")).count()
            + text
                .matches(&format!("HirParam {{ name: {quoted},"))
                .count()
}

/// The classes `expr`'s value is proven to be an instance of.
fn provenance(expr: &HirExpr, env: &Env, sums: &Summaries) -> Option<Classes> {
    match expr {
        HirExpr::ClassAlloc(ty) => ancestry(ty),
        HirExpr::Var(name) => env.get(name).cloned(),
        HirExpr::EvalThen(_, value) => provenance(value, env, sums),
        HirExpr::Call(callee, args) => {
            if let Some((object, class)) = assert_parts(expr) {
                // past the check, the value has `class` in its ancestry
                let mut known = provenance(object, env, sums).unwrap_or_default();
                known.insert(class.to_string());
                return Some(known);
            }
            match callee.as_ref() {
                HirExpr::Var(name) => match sums.get(name)? {
                    Summary::Classes(classes) => Some(classes.clone()),
                    Summary::Param(index) => provenance(args.get(*index)?, env, sums),
                },
                HirExpr::Lambda(..) => {
                    let (inner, plan) = iife_scope(callee, args, env, sums)?;
                    let mut result = provenance(&plan.value, &inner, sums);
                    for step in &plan.steps {
                        if let IifeStep::Guard(_, IifeExit::Return(value)) = step {
                            result = meet(result, provenance(value, &inner, sums));
                        }
                    }
                    result
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The environment inside an immediately-invoked lambda (captures keep the caller's facts, each
/// never-written parameter takes its argument's) and the body's exits.
fn iife_scope(
    callee: &HirExpr,
    args: &[HirExpr],
    env: &Env,
    sums: &Summaries,
) -> Option<(Env, IifePlan)> {
    let HirExpr::Lambda(captures, params, _, body) = callee else {
        return None;
    };
    if params.len() != args.len() {
        return None;
    }
    let plan = iife_body_plan(body)?;
    let mut inner = Env::new();
    for capture in captures {
        if let Some(classes) = env.get(&capture.name) {
            inner.insert(capture.name.clone(), classes.clone());
        }
    }
    let text = format!("{body:?}");
    for (param, arg) in params.iter().zip(args) {
        inner.remove(&param.name);
        if let Some(classes) = provenance(arg, env, sums) {
            if never_written(&text, &param.name) {
                inner.insert(param.name.clone(), classes);
            }
        }
    }
    Some((inner, plan))
}

/// Statement-level definitions of locals (`let` and `x = value;`), and returns.
#[derive(Default)]
struct Defs<'a> {
    lets: HashMap<&'a str, Vec<&'a HirExpr>>,
    assigns: HashMap<&'a str, Vec<&'a HirExpr>>,
    returns: Vec<&'a HirExpr>,
    bare_return: bool,
}

fn collect_defs<'a>(stmts: &'a [HirStmt], defs: &mut Defs<'a>) {
    for stmt in stmts {
        match stmt {
            HirStmt::Let(name, _, value) => defs.lets.entry(name).or_default().push(value),
            HirStmt::Expr(HirExpr::Assign(name, value)) => {
                defs.assigns.entry(name).or_default().push(value)
            }
            HirStmt::Return(Some(value)) => defs.returns.push(value),
            HirStmt::Return(None) => defs.bare_return = true,
            HirStmt::If(_, then, otherwise) => {
                collect_defs(then, defs);
                collect_defs(otherwise, defs);
            }
            HirStmt::While(_, body) | HirStmt::Finally(body, _) => collect_defs(body, defs),
            HirStmt::Try(body, _, handler, _) => {
                collect_defs(body, defs);
                collect_defs(handler, defs);
            }
            _ => {}
        }
    }
}

/// One function's view: its rendered body and definitions, computed once.
struct FunctionFacts<'a> {
    function: &'a HirFunction,
    text: String,
    defs: Defs<'a>,
    /// Locals whose every definition is visible to the pass (see `local_is_tracked`).
    tracked: Vec<&'a str>,
}

fn local_is_tracked(function: &HirFunction, text: &str, defs: &Defs, name: &str) -> bool {
    if function.params.iter().any(|param| param.name == name) {
        return false;
    }
    let quoted = format!("{name:?}");
    let let_text = format!("Let({quoted}, ");
    let lets = text.matches(&let_text).count();
    let assigns = text.matches(&format!("Assign({quoted}, ")).count();
    lets == 1
        && defs.lets.get(name).map_or(0, Vec::len) == 1
        && defs.assigns.get(name).map_or(0, Vec::len) == assigns
        // the `let` is the first mention, so no read (or closure) can run before it
        && text.find(&quoted) == text.find(&let_text).map(|at| at + "Let(".len())
        && text.matches(&quoted).count()
            == lets
                + assigns
                + text.matches(&format!("Var({quoted})")).count()
                + text.matches(&format!("HirParam {{ name: {quoted},")).count()
}

/// The least fixpoint of the locals' facts under `sums`.
fn local_env(facts: &FunctionFacts, sums: &Summaries) -> Env {
    let mut env = Env::new();
    loop {
        let mut changed = false;
        for &name in &facts.tracked {
            if env.contains_key(name) {
                continue;
            }
            let values = facts.defs.lets[name]
                .iter()
                .chain(facts.defs.assigns.get(name).into_iter().flatten());
            let mut known: Option<Option<Classes>> = None;
            for value in values {
                let classes = provenance(value, &env, sums);
                known = Some(match known {
                    None => classes,
                    Some(previous) => meet(previous, classes),
                });
            }
            if let Some(Some(classes)) = known {
                env.insert(name.to_string(), classes);
                changed = true;
            }
        }
        if !changed {
            return env;
        }
    }
}

fn summary(facts: &FunctionFacts, env: &Env, sums: &Summaries) -> Option<Summary> {
    let function = facts.function;
    // every `return` of the body is one collected at statement level (none sits in an expression block)
    if function.is_async
        || ancestry(&function.ret).is_none()
        || facts.defs.bare_return
        || facts.text.matches("Return(").count() != facts.defs.returns.len()
    {
        return None;
    }
    // a non-void function that can fall off its end yields no instance
    if !matches!(
        function.body.last(),
        Some(HirStmt::Return(Some(_)) | HirStmt::Throw(_))
    ) {
        return None;
    }
    let (first, rest) = facts.defs.returns.split_first()?;
    let param = |value: &HirExpr| match value {
        HirExpr::Var(name) => function
            .params
            .iter()
            .position(|param| &param.name == name)
            .filter(|_| never_written(&facts.text, name)),
        _ => None,
    };
    if let Some(index) = param(first) {
        if rest.iter().all(|value| param(value) == Some(index)) {
            return Some(Summary::Param(index));
        }
    }
    let mut known = provenance(first, env, sums);
    for value in rest {
        known = meet(known, provenance(value, env, sums));
    }
    known.map(Summary::Classes)
}

fn rewrite_stmts(stmts: &mut [HirStmt], env: &Env, sums: &Summaries, removed: &mut usize) {
    for stmt in stmts {
        match stmt {
            // the initializer runs before the binding exists (a read of it there is in its TDZ)
            HirStmt::Let(name, _, init) if env.contains_key(name) => {
                let mut outer = env.clone();
                outer.remove(name);
                rewrite_expr(init, &outer, sums, removed)
            }
            HirStmt::Expr(expr)
            | HirStmt::Let(_, _, expr)
            | HirStmt::Throw(expr)
            | HirStmt::Return(Some(expr)) => rewrite_expr(expr, env, sums, removed),
            HirStmt::If(cond, then, otherwise) => {
                rewrite_expr(cond, env, sums, removed);
                rewrite_stmts(then, env, sums, removed);
                rewrite_stmts(otherwise, env, sums, removed);
            }
            HirStmt::While(cond, body) => {
                rewrite_expr(cond, env, sums, removed);
                rewrite_stmts(body, env, sums, removed);
            }
            HirStmt::Finally(body, _) => rewrite_stmts(body, env, sums, removed),
            HirStmt::Try(body, _, handler, _) => {
                rewrite_stmts(body, env, sums, removed);
                rewrite_stmts(handler, env, sums, removed);
            }
            _ => {}
        }
    }
}

/// Rewrites proven checks reachable without entering a lambda that may run later.
fn rewrite_expr(expr: &mut HirExpr, env: &Env, sums: &Summaries, removed: &mut usize) {
    if let Some((object, class)) = assert_parts(expr) {
        if provenance(object, env, sums).is_some_and(|classes| classes.contains(class)) {
            let HirExpr::Call(_, args) = expr else {
                unreachable!()
            };
            let mut object = args.swap_remove(0);
            rewrite_expr(&mut object, env, sums, removed);
            *expr = object;
            *removed += 1;
            return;
        }
    }
    match expr {
        HirExpr::Call(callee, args) => {
            if matches!(callee.as_ref(), HirExpr::Lambda(..)) {
                // the arguments run in the caller's scope, the body at once in the lambda's
                let inner = iife_scope(callee, args, env, sums).map(|(inner, _)| inner);
                for arg in args.iter_mut() {
                    rewrite_expr(arg, env, sums, removed);
                }
                if let (Some(inner), HirExpr::Lambda(_, _, _, body)) = (inner, callee.as_mut()) {
                    rewrite_expr(body, &inner, sums, removed);
                }
            } else {
                rewrite_expr(callee, env, sums, removed);
                for arg in args.iter_mut() {
                    rewrite_expr(arg, env, sums, removed);
                }
            }
        }
        // only reached as an IIFE body (see above): guards and the final return
        HirExpr::Block(stmts) => rewrite_stmts(stmts, env, sums, removed),
        HirExpr::Assign(_, value) | HirExpr::EvalThen(_, value) => {
            rewrite_expr(value, env, sums, removed)
        }
        HirExpr::BinOp(_, left, right) => {
            rewrite_expr(left, env, sums, removed);
            rewrite_expr(right, env, sums, removed);
        }
        HirExpr::Conditional(test, consequent, alternate, _) => {
            rewrite_expr(test, env, sums, removed);
            rewrite_expr(consequent, env, sums, removed);
            rewrite_expr(alternate, env, sums, removed);
        }
        HirExpr::PropAccess(object, _, _) => rewrite_expr(object, env, sums, removed),
        HirExpr::PropAssign(object, _, _, value) => {
            rewrite_expr(object, env, sums, removed);
            rewrite_expr(value, env, sums, removed);
        }
        _ => {}
    }
}

/// Runs the pass over every function; returns how many checks it removed.
pub fn elide_proven_class_asserts(program: &mut HirProgram) -> usize {
    let texts: Vec<String> = program
        .functions
        .iter()
        .map(|function| format!("{:?}", function.body))
        .collect();
    let top_level = format!("{:?}{:?}", program.initializers, program.globals);
    let reregisters = |text: &str| {
        text.contains("__thaw_object_set_class_identity") || text.contains("setPrototypeOf")
    };
    if reregisters(&top_level)
        || texts.iter().any(|text| reregisters(text))
        || !texts.iter().any(|text| text.contains(ASSERT))
    {
        return 0;
    }
    let (envs, sums) = {
        let facts: Vec<FunctionFacts> = program
            .functions
            .iter()
            .zip(texts)
            .map(|(function, text)| {
                let mut defs = Defs::default();
                collect_defs(&function.body, &mut defs);
                let tracked = defs
                    .lets
                    .keys()
                    .copied()
                    .filter(|name| local_is_tracked(function, &text, &defs, name))
                    .collect();
                FunctionFacts {
                    function,
                    text,
                    defs,
                    tracked,
                }
            })
            .collect();
        // a summary describes the program function only where its name cannot mean anything else
        let all_text = format!(
            "{top_level}{}",
            facts
                .iter()
                .map(|facts| facts.text.as_str())
                .collect::<String>()
        );
        let unambiguous = |name: &str| {
            let quoted = format!("{name:?}");
            program
                .functions
                .iter()
                .filter(|function| function.name == name)
                .count()
                == 1
                && !program.globals.iter().any(|global| global.name == name)
                && !program
                    .functions
                    .iter()
                    .any(|function| function.params.iter().any(|param| param.name == name))
                && !all_text.contains(&format!("Let({quoted}, "))
                && !all_text.contains(&format!("HirParam {{ name: {quoted},"))
        };
        let mut sums = Summaries::new();
        for _ in 0..MAX_ROUNDS {
            let envs: Vec<Env> = facts.iter().map(|facts| local_env(facts, &sums)).collect();
            let next: Summaries = facts
                .iter()
                .zip(&envs)
                .filter(|(facts, _)| unambiguous(&facts.function.name))
                .filter_map(|(facts, env)| {
                    Some((facts.function.name.clone(), summary(facts, env, &sums)?))
                })
                .collect();
            if next == sums {
                break;
            }
            sums = next;
        }
        (
            facts
                .iter()
                .map(|facts| local_env(facts, &sums))
                .collect::<Vec<Env>>(),
            sums,
        )
    };
    let mut removed = 0;
    for (function, env) in program.functions.iter_mut().zip(&envs) {
        rewrite_stmts(&mut function.body, env, &sums, &mut removed);
    }
    removed
}
