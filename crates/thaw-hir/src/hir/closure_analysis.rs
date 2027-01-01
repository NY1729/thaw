use super::*;
use std::collections::BTreeSet;

/// The set of pre-existing variable names a `while` loop's `cond`
/// expression or `body` statements capture into a nested closure (an
/// `HirExpr::Lambda`'s own `captures` list) -- not every bare variable
/// reference, and not recursing into a closure's own body, matching
/// `HirExpr::Lambda`'s own invariant: everything the closure body needs
/// from its enclosing scope is already flattened into this list by
/// lowering (see `crates/thaw-hir/src/lower/expressions/functions.rs`).
///
/// `compile_while` (thaw-llvm) needs this to eagerly promote every such
/// variable to a shared arena cell *before* compiling either side --
/// otherwise, whichever side's own closure happens to compile first
/// reactively promotes the variable on first capture, leaving the
/// *other* side (compiled from a copy taken before that promotion)
/// reading a stale, un-promoted cell. This is round24's `.test()`/
/// `.lastIndex` staleness bug: a naive fix that simply reordered
/// `compile_while` to compile `cond` before `body` was tried and
/// reverted (round38) after it broke `for...of` over a sparse array,
/// whose own index-normalization closure triggers the identical
/// promotion from the opposite side -- the real fix needs both sides'
/// captures known up front, regardless of compile order.
pub fn closure_captured_names_in_while(cond: &HirExpr, body: &[HirStmt]) -> BTreeSet<Symbol> {
    let mut names = BTreeSet::new();
    collect_closure_captures_expr(cond, &mut names);
    for stmt in body {
        collect_closure_captures_stmt(stmt, &mut names);
    }
    names
}

thread_local! {
    static DEEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SKIP_CALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static BINDINGS: std::cell::RefCell<Option<BindingTracker>> = const { std::cell::RefCell::new(None) };
}

/// State of [`fresh_cell_bindings`], fed by the capture walk below in source order.
#[derive(Default)]
struct BindingTracker {
    loops: usize,
    captured: BTreeSet<Symbol>,
    candidates: BTreeSet<Symbol>,
    shared: BTreeSet<Symbol>,
}

fn track(event: impl FnOnce(&mut BindingTracker)) {
    BINDINGS.with(|tracker| {
        if let Some(tracker) = tracker.borrow_mut().as_mut() {
            event(tracker);
        }
    });
}

/// Variables declared in a loop body that a closure captures. JavaScript gives each iteration its
/// own binding, so codegen allocates a fresh cell at every declaration where it would otherwise
/// keep one (async frame slot, generator local) for all of them. `var` stays one binding.
pub fn fresh_cell_bindings(body: &[HirStmt]) -> BTreeSet<Symbol> {
    BINDINGS.with(|tracker| *tracker.borrow_mut() = Some(BindingTracker::default()));
    let deep = DEEP.with(|deep| deep.replace(true));
    let mut names = BTreeSet::new();
    for stmt in body {
        collect_closure_captures_stmt(stmt, &mut names);
    }
    DEEP.with(|cell| cell.set(deep));
    let tracker = BINDINGS
        .with(|tracker| tracker.borrow_mut().take())
        .unwrap_or_default();
    &(&tracker.candidates & &tracker.captured) - &tracker.shared
}

/// The names a generator body marks as getting a fresh cell per declaration (see the generator
/// lowering), found in its statements without entering closures.
pub fn declared_fresh_bindings(body: &[HirStmt], names: &mut BTreeSet<Symbol>) {
    for stmt in body {
        match stmt {
            HirStmt::Expr(HirExpr::Call(callee, args)) => {
                if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_fresh_bindings")
                {
                    names.extend(args.iter().filter_map(|arg| match arg {
                        HirExpr::Lit(HirLit::Str(name)) => Some(name.clone()),
                        _ => None,
                    }));
                }
            }
            HirStmt::If(_, first, second) | HirStmt::Try(first, _, second, _) => {
                declared_fresh_bindings(first, names);
                declared_fresh_bindings(second, names);
            }
            HirStmt::While(_, body) | HirStmt::Finally(body, _) => {
                declared_fresh_bindings(body, names);
            }
            _ => {}
        }
    }
}

/// Every name any closure anywhere in `program` captures, descending into
/// closure bodies (a closure's own locals can be captured by an inner one).
/// Names are not scoped, so the result over-approximates -- safe for a caller
/// that only needs "this variable is certainly never captured".
pub fn closure_captured_names_deep(program: &HirProgram) -> BTreeSet<Symbol> {
    captured_names_in_program(program, true)
}

/// Names captured by closures that are really created at run time: an inlinable IIFE
/// is compiled in place and its captures are not included (the body still is walked).
/// Each closure's `captures` already lists everything its nested closures reference.
pub fn closure_captured_names_by_real_closures(program: &HirProgram) -> BTreeSet<Symbol> {
    captured_names_in_program(program, false)
}

/// Names captured by closures that may outlive the expression creating them: a lambda that is
/// called right where it is written (and is not async) is left out, its body still walked.
pub fn closure_captured_names_escaping(body: &[HirStmt]) -> BTreeSet<Symbol> {
    SKIP_CALLED.with(|skip| skip.set(true));
    let mut names = BTreeSet::new();
    for stmt in body {
        collect_closure_captures_stmt(stmt, &mut names);
    }
    SKIP_CALLED.with(|skip| skip.set(false));
    names
}

fn captured_names_in_program(program: &HirProgram, deep_mode: bool) -> BTreeSet<Symbol> {
    DEEP.with(|deep| deep.set(deep_mode));
    let mut names = BTreeSet::new();
    for function in &program.functions {
        for stmt in &function.body {
            collect_closure_captures_stmt(stmt, &mut names);
        }
    }
    for step in &program.initializers {
        match step {
            HirInitStep::StoreGlobal(_, expr) => collect_closure_captures_expr(expr, &mut names),
            HirInitStep::Statement(stmt) => collect_closure_captures_stmt(stmt, &mut names),
            _ => {}
        }
    }
    for global in &program.globals {
        collect_closure_captures_expr(&global.init, &mut names);
    }
    DEEP.with(|deep| deep.set(false));
    names
}

fn collect_closure_captures_expr(expr: &HirExpr, names: &mut BTreeSet<Symbol>) {
    match expr {
        HirExpr::Lambda(captures, _, _, body) => {
            names.extend(captures.iter().map(|capture| capture.name.clone()));
            track(|t| {
                t.captured
                    .extend(captures.iter().map(|capture| capture.name.clone()));
            });
            if DEEP.with(std::cell::Cell::get) {
                collect_closure_captures_expr(body, names);
            }
        }
        HirExpr::Var(_) | HirExpr::PostfixUpdate(_, _) => {}
        HirExpr::NonArrowThis { payload, .. } => collect_closure_captures_expr(payload, names),
        HirExpr::NonArrowReceiverPack { value, .. } => collect_closure_captures_expr(value, names),
        HirExpr::Assign(_, value) => collect_closure_captures_expr(value, names),
        HirExpr::BinOp(_, left, right)
        | HirExpr::EvalThen(left, right)
        | HirExpr::UnionMemberIsEqual(left, right, _, _)
        | HirExpr::UnionIsEqual(left, right, _)
        | HirExpr::Index(left, right)
        | HirExpr::TypedIndex(left, right, _)
        | HirExpr::ArraySetLen(left, right, _)
        | HirExpr::DynamicPropAccess(left, right, _, _)
        | HirExpr::JsonKey(left, right)
        | HirExpr::JsonDelete(left, right) => {
            collect_closure_captures_expr(left, names);
            collect_closure_captures_expr(right, names);
        }
        HirExpr::Conditional(test, consequent, alternate, _) => {
            collect_closure_captures_expr(test, names);
            collect_closure_captures_expr(consequent, names);
            collect_closure_captures_expr(alternate, names);
        }
        HirExpr::JsonSet(object, key, value, _, _) | HirExpr::JsonIndexSet(object, key, value) => {
            collect_closure_captures_expr(object, names);
            collect_closure_captures_expr(key, names);
            collect_closure_captures_expr(value, names);
        }
        HirExpr::Call(callee, args) => {
            if matches!(callee.as_ref(), HirExpr::Var(name) if name == "__thaw_var_bindings") {
                for arg in args {
                    if let HirExpr::Lit(HirLit::Str(name)) = arg {
                        track(|t| {
                            t.shared.insert(name.clone());
                        });
                    }
                }
            }
            match callee.as_ref() {
                // Codegen compiles this lambda in place, so it creates no closure and its
                // captured locals need no shared (arena) storage.
                HirExpr::Lambda(_, _, ret, body)
                    if !DEEP.with(std::cell::Cell::get)
                        && (is_inlinable_iife(callee, args)
                            || (SKIP_CALLED.with(std::cell::Cell::get)
                                && !matches!(ret, HirType::Promise(_)))) =>
                {
                    collect_closure_captures_expr(body, names);
                }
                _ => collect_closure_captures_expr(callee, names),
            }
            for arg in args {
                collect_closure_captures_expr(arg, names);
            }
        }
        HirExpr::FunctionCallWithThis(callee, this_arg, args, _, _)
        | HirExpr::FunctionBindThis(callee, this_arg, args, _, _) => {
            collect_closure_captures_expr(callee, names);
            collect_closure_captures_expr(this_arg, names);
            for arg in args {
                collect_closure_captures_expr(arg, names);
            }
        }
        HirExpr::Await(value)
        | HirExpr::AwaitPromise(value, _)
        | HirExpr::PromiseNew(value, _, _, _)
        | HirExpr::PromiseNewMixed(value, _, _, _)
        | HirExpr::PromiseAllArray(value, _)
        | HirExpr::PromiseRaceArray(value, _)
        | HirExpr::PromiseAnyArray(value, _)
        | HirExpr::PromiseAllSettledArray(value, _)
        | HirExpr::ArrayAlloc(value, _)
        | HirExpr::ArrayLen(value)
        | HirExpr::EnumReverseLookup(value, _)
        | HirExpr::JsonAsNumber(value)
        | HirExpr::JsonAsString(value)
        | HirExpr::JsonAsBool(value)
        | HirExpr::JsonAsNative(value, _)
        | HirExpr::JsValueAsJson(value)
        | HirExpr::UnionInject(value, _, _)
        | HirExpr::UnionTag(value, _)
        | HirExpr::UnionValue(value, _, _)
        | HirExpr::OptionalSome(value, _)
        | HirExpr::OptionalIsNone(value, _)
        | HirExpr::OptionalValue(value, _)
        | HirExpr::NullableSome(value, _)
        | HirExpr::NullableIsNone(value, _)
        | HirExpr::NullableValue(value, _)
        | HirExpr::NullishSome(value, _)
        | HirExpr::NullishIsNull(value, _)
        | HirExpr::NullishIsUndefined(value, _)
        | HirExpr::NullishIsNone(value, _)
        | HirExpr::NullishValue(value, _) => collect_closure_captures_expr(value, names),
        HirExpr::RecursiveClosure(_, _, closure) => collect_closure_captures_expr(closure, names),
        HirExpr::TypedClosure(_, closure) | HirExpr::NonArrowFunction(closure) => {
            collect_closure_captures_expr(closure, names)
        }
        HirExpr::PromiseThen(source, callback, _, _, _, _) => {
            collect_closure_captures_expr(source, names);
            collect_closure_captures_expr(callback, names);
        }
        HirExpr::PromiseThenBoth(source, fulfilled, rejected, _, _, _, _) => {
            collect_closure_captures_expr(source, names);
            if let Some(fulfilled) = fulfilled {
                collect_closure_captures_expr(fulfilled, names);
            }
            collect_closure_captures_expr(rejected, names);
        }
        HirExpr::PromiseFinally(source, callback, _, _) => {
            collect_closure_captures_expr(source, names);
            collect_closure_captures_expr(callback, names);
        }
        HirExpr::ThrowValue(error, fallback) => {
            collect_closure_captures_expr(error, names);
            collect_closure_captures_expr(fallback, names);
        }
        HirExpr::Block(stmts) => {
            for stmt in stmts {
                collect_closure_captures_stmt(stmt, names);
            }
        }
        HirExpr::FfiCall(_, args)
        | HirExpr::DynamicCall(_, args)
        | HirExpr::ArrayLit(args)
        | HirExpr::ArrayConcat(args, _)
        | HirExpr::PromiseAll(args, _)
        | HirExpr::PromiseAllTuple(args, _)
        | HirExpr::PromiseRace(args, _)
        | HirExpr::PromiseAny(args, _)
        | HirExpr::PromiseAllSettled(args, _) => {
            for arg in args {
                collect_closure_captures_expr(arg, names);
            }
        }
        HirExpr::IndexAssign(array, index, value) => {
            collect_closure_captures_expr(array, names);
            collect_closure_captures_expr(index, names);
            collect_closure_captures_expr(value, names);
        }
        HirExpr::ObjectLit(fields) | HirExpr::JsonObjectLit(fields, _) => {
            for (_, value) in fields {
                collect_closure_captures_expr(value, names);
            }
        }
        HirExpr::PropAccess(object, _, _) | HirExpr::JsonGet(object, _) => {
            collect_closure_captures_expr(object, names);
        }
        HirExpr::PropAssign(object, _, _, value) | HirExpr::JsonIndex(object, value) => {
            collect_closure_captures_expr(object, names);
            collect_closure_captures_expr(value, names);
        }
        HirExpr::Lit(_)
        | HirExpr::OptionalNone(_)
        | HirExpr::NullableNone(_)
        | HirExpr::NullishNull(_)
        | HirExpr::NullishUndefined(_)
        | HirExpr::EnvVar(_)
        | HirExpr::ObjectAlloc(_)
        | HirExpr::ClassAlloc(_)
        | HirExpr::FunctionRef(..)
        | HirExpr::FunctionRefThis(..)
        | HirExpr::MethodRef(..) => {}
    }
}

fn collect_closure_captures_stmt(stmt: &HirStmt, names: &mut BTreeSet<Symbol>) {
    match stmt {
        HirStmt::Expr(expr) | HirStmt::Throw(expr) => collect_closure_captures_expr(expr, names),
        HirStmt::Let(name, _, expr) => {
            collect_closure_captures_expr(expr, names);
            track(|t| {
                // Declared after a capture: the closure wants the later value.
                if t.captured.contains(name) {
                    t.shared.insert(name.clone());
                }
                if t.loops > 0 {
                    t.candidates.insert(name.clone());
                }
            });
        }
        HirStmt::Return(Some(expr)) => collect_closure_captures_expr(expr, names),
        HirStmt::If(cond, then_body, else_body) => {
            collect_closure_captures_expr(cond, names);
            for stmt in then_body {
                collect_closure_captures_stmt(stmt, names);
            }
            for stmt in else_body {
                collect_closure_captures_stmt(stmt, names);
            }
        }
        HirStmt::While(cond, body) => {
            track(|t| t.loops += 1);
            collect_closure_captures_expr(cond, names);
            for stmt in body {
                collect_closure_captures_stmt(stmt, names);
            }
            track(|t| t.loops -= 1);
        }
        HirStmt::Finally(body, _) => {
            for stmt in body {
                collect_closure_captures_stmt(stmt, names);
            }
        }
        HirStmt::Try(body, catch_name, catch_body, _) => {
            // A catch binding is written by the throw itself, not by a declaration that could
            // give it a new cell.
            track(|t| {
                t.shared.insert(catch_name.clone());
            });
            for stmt in body {
                collect_closure_captures_stmt(stmt, names);
            }
            for stmt in catch_body {
                collect_closure_captures_stmt(stmt, names);
            }
        }
        HirStmt::Return(None)
        | HirStmt::Break
        | HirStmt::Continue
        | HirStmt::BreakDepth(_)
        | HirStmt::ContinueDepth(_) => {}
    }
}

/// How an early-return guard of an immediately-invoked lambda leaves the body.
pub enum IifeExit {
    Return(HirExpr),
    Throw(HirExpr),
}

/// An immediately-invoked lambda body that is straight-line apart from early exits: guards
/// `if (c) return x;` / `if (c) throw e;` in order, then the final value.
pub struct IifePlan {
    pub steps: Vec<IifeStep>,
    pub value: HirExpr,
}

pub enum IifeStep {
    /// A compiler-generated (`__thaw*`) local.
    Let(Symbol, HirType, HirExpr),
    Guard(HirExpr, IifeExit),
}

/// The shape of `body` as an [`IifePlan`]: a plain expression, or a block of early-exit guards
/// ending in `return value`. Anything else (loops, declarations, other statements) is `None`.
pub fn iife_body_plan(body: &HirExpr) -> Option<IifePlan> {
    let HirExpr::Block(statements) = body else {
        return Some(IifePlan {
            steps: Vec::new(),
            value: body.clone(),
        });
    };
    let mut last_guard = None;
    let (value, guards) = match statements.split_last()? {
        (HirStmt::Return(Some(value)), guards) => (value, guards),
        // `if (c) return a; else return b;` (a lowered `===` against a possibly absent value) is a guard
        // followed by `return b`.
        (HirStmt::If(test, then, otherwise), guards) => {
            let ([HirStmt::Return(Some(early))], [HirStmt::Return(Some(value))]) =
                (then.as_slice(), otherwise.as_slice())
            else {
                return None;
            };
            last_guard = Some(IifeStep::Guard(
                test.clone(),
                IifeExit::Return(early.clone()),
            ));
            (value, guards)
        }
        // the body of a `void` call's argument binding: one expression, nothing returned
        (HirStmt::Expr(value), []) => (value, &[][..]),
        _ => return None,
    };
    let mut plan = IifePlan {
        steps: Vec::new(),
        value: value.clone(),
    };
    for guard in guards {
        if let HirStmt::Let(name, ty, value) = guard {
            if !name.starts_with("__thaw") || matches!(ty, HirType::Promise(_)) {
                return None;
            }
            plan.steps
                .push(IifeStep::Let(name.clone(), ty.clone(), value.clone()));
            continue;
        }
        let HirStmt::If(test, then, otherwise) = guard else {
            return None;
        };
        // `if (c) {} else return x;` (the shape of a lowered `Map.get`) is `if (!c) return x;`.
        let (test, exit) = match (then.as_slice(), otherwise.as_slice()) {
            (exit, []) => (test.clone(), exit),
            ([], exit) => (
                HirExpr::Conditional(
                    Box::new(test.clone()),
                    Box::new(HirExpr::Lit(HirLit::Bool(false))),
                    Box::new(HirExpr::Lit(HirLit::Bool(true))),
                    HirType::Bool,
                ),
                exit,
            ),
            _ => return None,
        };
        let exit = match exit {
            [HirStmt::Return(Some(early))] => IifeExit::Return(early.clone()),
            [HirStmt::Throw(thrown)] => IifeExit::Throw(thrown.clone()),
            _ => return None,
        };
        plan.steps.push(IifeStep::Guard(test, exit));
    }
    plan.steps.extend(last_guard);
    Some(plan)
}

/// Whether `callee(args)` is an immediately-invoked lambda that codegen compiles in place
/// (its parameters become locals of the enclosing function) instead of allocating a closure.
/// Only a lambda whose body is a plain value expression qualifies: no `return` (other than
/// early-exit guards), `await`, nested block or nested closure whose meaning would change when
/// the body is not its own function. Anything unrecognised stays a closure.
pub fn is_inlinable_iife(callee: &HirExpr, args: &[HirExpr]) -> bool {
    let HirExpr::Lambda(captures, params, ret, body) = callee else {
        return false;
    };
    let compiler_name = |name: &str| name.starts_with("__thaw") && name != "__thaw_this";
    let has_promise = |ty: &HirType| match ty {
        HirType::Promise(_) => true,
        HirType::Union(members) => members
            .iter()
            .any(|member| matches!(member, HirType::Promise(_))),
        _ => false,
    };
    // `void` only in the one-expression shape: a body that falls off after guards has no value to join on.
    let void_statement = matches!(body.as_ref(), HirExpr::Block(statements)
        if matches!(statements.as_slice(), [HirStmt::Expr(_)]));
    params.len() == args.len()
        && (*ret == HirType::Void) == void_statement
        && !has_promise(ret)
        // Only compiler-generated argument bindings (`__thaw_*` parameters); a lambda the user
        // wrote keeps its closure. A parameterless one qualifies when it only captures compiler
        // bindings and carries no user-function mark (the `Map.get` probe closes over its bound
        // receiver and key); with no arguments, its capture snapshot equals the in-place reads.
        && (!params.is_empty()
            || (captures.iter().all(|capture| compiler_name(&capture.name)) && !has_user_fn_mark(body)))
        && params.iter().all(|param| compiler_name(&param.name) && !has_promise(&param.ty))
        && iife_body_plan(body).is_some_and(|plan| {
            is_plain_value_expr(&plan.value)
                && plan.steps.iter().all(|step| match step {
                    IifeStep::Let(_, _, value) => is_plain_value_expr(value),
                    IifeStep::Guard(test, exit) => {
                        is_plain_value_expr(test)
                            && match exit {
                                IifeExit::Return(value) | IifeExit::Throw(value) => {
                                    is_plain_value_expr(value)
                                }
                            }
                    }
                })
        })
}

/// Whether `body` starts with the `USER_FN_MARK` of a source-written function (see `mark_lambda`).
fn has_user_fn_mark(body: &HirExpr) -> bool {
    let mark = match body {
        HirExpr::Block(statements) => match statements.first() {
            Some(HirStmt::Expr(mark)) => mark,
            _ => return false,
        },
        HirExpr::EvalThen(mark, _) => mark,
        _ => return false,
    };
    matches!(mark, HirExpr::Lit(HirLit::Str(text)) if text.starts_with(crate::USER_FN_MARK))
}

fn is_plain_value_expr(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::Lit(_) | HirExpr::Var(_) => true,
        HirExpr::OptionalNone(_)
        | HirExpr::NullableNone(_)
        | HirExpr::NullishNull(_)
        | HirExpr::NullishUndefined(_) => true,
        HirExpr::BinOp(_, left, right) | HirExpr::EvalThen(left, right) => {
            is_plain_value_expr(left) && is_plain_value_expr(right)
        }
        HirExpr::Conditional(test, consequent, alternate, _) => {
            is_plain_value_expr(test)
                && is_plain_value_expr(consequent)
                && is_plain_value_expr(alternate)
        }
        HirExpr::ArrayLen(inner)
        | HirExpr::PropAccess(inner, _, _)
        | HirExpr::OptionalSome(inner, _)
        | HirExpr::OptionalIsNone(inner, _)
        | HirExpr::OptionalValue(inner, _)
        | HirExpr::NullableSome(inner, _)
        | HirExpr::NullableIsNone(inner, _)
        | HirExpr::NullableValue(inner, _)
        | HirExpr::NullishSome(inner, _)
        | HirExpr::NullishIsNull(inner, _)
        | HirExpr::NullishIsUndefined(inner, _)
        | HirExpr::NullishIsNone(inner, _)
        | HirExpr::NullishValue(inner, _) => is_plain_value_expr(inner),
        HirExpr::TypedIndex(array, index, _) => {
            is_plain_value_expr(array) && is_plain_value_expr(index)
        }
        // Json reads and conversions: runtime calls with their own error checks, no control flow of the body's.
        HirExpr::JsonAsNumber(inner)
        | HirExpr::JsonAsString(inner)
        | HirExpr::JsonAsBool(inner)
        | HirExpr::JsonGet(inner, _)
        | HirExpr::TypedClosure(_, inner) => is_plain_value_expr(inner),
        HirExpr::JsonKey(object, key) | HirExpr::JsonIndex(object, key) => {
            is_plain_value_expr(object) && is_plain_value_expr(key)
        }
        // Compound field/element writes (`b[i].vx -= e`) bind their receiver in an IIFE.
        HirExpr::PropAssign(object, _, _, value) => {
            is_plain_value_expr(object) && is_plain_value_expr(value)
        }
        HirExpr::IndexAssign(array, index, value) => {
            is_plain_value_expr(array) && is_plain_value_expr(index) && is_plain_value_expr(value)
        }
        // The per-field evaluation-order bindings of an object literal (`{ x: f(), y: g() }`)
        // end in the literal itself; with plain fields it is a value like any other, so the
        // binding chain inlines instead of allocating one closure per field.
        HirExpr::ObjectLit(fields) => fields.iter().all(|(_, value)| is_plain_value_expr(value)),
        HirExpr::Call(callee, args) => {
            let callee_ok = match callee.as_ref() {
                HirExpr::Var(_) => true,
                nested => is_inlinable_iife(nested, args),
            };
            callee_ok && args.iter().all(is_plain_value_expr)
        }
        _ => false,
    }
}

#[cfg(test)]
mod thaw_remaining_traversals_closure_controls {
    use super::*;

    #[test]
    fn thaw_remaining_function_ref_this_contributes_no_captured_names() {
        let callable = HirExpr::FunctionRefThis(
            "callable_with_this".into(),
            HirType::Bytes,
            vec![HirType::Bytes],
            HirType::Bytes,
        );

        assert!(closure_captured_names_in_while(&callable, &[]).is_empty());
    }

    #[test]
    fn thaw_remaining_lambda_uses_declared_captures_without_scanning_its_body() {
        let lambda = HirExpr::Lambda(
            vec![HirParam {
                name: "declared_capture".into(),
                ty: HirType::F64,
            }],
            Vec::new(),
            HirType::Void,
            Box::new(HirExpr::Var("body_only_name".into())),
        );

        assert_eq!(
            closure_captured_names_in_while(&lambda, &[]),
            ["declared_capture".to_string()].into_iter().collect()
        );
    }
}

#[cfg(test)]
mod iife_plan_tests {
    use super::*;

    #[test]
    fn compiler_locals_are_steps_and_user_locals_keep_the_closure() {
        let body = |name: &str| {
            HirExpr::Block(vec![
                HirStmt::Let(name.into(), HirType::Bool, HirExpr::Lit(HirLit::Bool(true))),
                HirStmt::Return(Some(HirExpr::Var(name.into()))),
            ])
        };
        assert_eq!(iife_body_plan(&body("__thaw_x")).unwrap().steps.len(), 1);
        assert!(iife_body_plan(&body("x")).is_none());
    }
}

#[cfg(test)]
mod void_iife_tests {
    use super::*;

    // A `void` method call binds its receiver and arguments this way; as a closure it allocated on every call.
    #[test]
    fn a_void_call_binding_is_inlined() {
        let name = || "__thaw_argument".to_string();
        let lambda = |ret: HirType| {
            let call = HirExpr::Call(
                Box::new(HirExpr::Var("f".into())),
                vec![HirExpr::Var(name())],
            );
            HirExpr::Lambda(
                Vec::new(),
                vec![HirParam {
                    name: name(),
                    ty: HirType::F64,
                }],
                ret,
                Box::new(HirExpr::Block(vec![HirStmt::Expr(call)])),
            )
        };
        let args = [HirExpr::Lit(HirLit::F64(1.0))];
        assert!(is_inlinable_iife(&lambda(HirType::Void), &args));
        assert!(!is_inlinable_iife(&lambda(HirType::F64), &args));
    }
}
