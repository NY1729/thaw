/// An assignment target used by assignment and update lowering.
#[derive(Clone)]
enum Target {
    Var(Symbol),
    Index(HirExpr, Box<HirExpr>),
    Prop(HirExpr, HirType, Symbol),
    Dictionary(HirExpr, Box<HirExpr>, HirType),
    JsonIndex(HirExpr, Box<HirExpr>),
    DynamicProperty(HirExpr, Box<HirExpr>),
    /// `err.key = value` on an Error (framed `Str`) receiver: stored in the runtime side table.
    ErrorProp(HirExpr, Box<HirExpr>),
}

#[derive(Clone, Copy)]
enum ArrayPredicateMode {
    Some,
    Every,
    Find,
    FindIndex,
    FindLast,
    FindLastIndex,
}

fn target_to_read_expr(target: &Target) -> Result<HirExpr, String> {
    Ok(match target {
        Target::Var(name) => HirExpr::Var(name.clone()),
        Target::Index(arr, idx) => HirExpr::Index(Box::new(arr.clone()), idx.clone()),
        Target::Prop(obj, ty, field) => {
            HirExpr::PropAccess(
                Box::new(obj.clone().with_non_arrow_this_access(
                    NonArrowThisAccess::Read(field.clone()),
                )),
                ty.clone(),
                field.clone(),
            )
        }
        Target::Dictionary(object, key, element) => match element {
            HirType::F64 => HirExpr::JsonAsNumber(Box::new(HirExpr::JsonKey(
                Box::new(object.clone()),
                key.clone(),
            ))),
            HirType::Str => HirExpr::JsonAsString(Box::new(HirExpr::JsonKey(
                Box::new(object.clone()),
                key.clone(),
            ))),
            HirType::Bool => HirExpr::JsonAsBool(Box::new(HirExpr::JsonKey(
                Box::new(object.clone()),
                key.clone(),
            ))),
            HirType::Json => HirExpr::JsonKey(Box::new(object.clone()), key.clone()),
            other => return Err(format!("unsupported dictionary value type {other:?}")),
        },
        Target::JsonIndex(object, index) => {
            HirExpr::JsonIndex(Box::new(object.clone()), index.clone())
        }
        Target::DynamicProperty(object, key) => HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicProperty".into())),
            vec![object.clone(), key.as_ref().clone()],
        ),
        Target::ErrorProp(object, key) => HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_get_prop".into())),
            vec![object.clone(), key.as_ref().clone()],
        ),
    })
}

fn build_assign(target: Target, value: HirExpr) -> HirExpr {
    match target {
        Target::Var(name) => HirExpr::Assign(name, Box::new(value)),
        Target::Index(arr, idx) => HirExpr::IndexAssign(Box::new(arr), idx, Box::new(value)),
        Target::Prop(obj, ty, field) => {
            HirExpr::PropAssign(
                Box::new(obj.with_non_arrow_this_access(NonArrowThisAccess::Write(field.clone()))),
                ty,
                field,
                Box::new(value),
            )
        }
        Target::Dictionary(object, key, element) => {
            HirExpr::JsonSet(Box::new(object), key, Box::new(value), element, false)
        }
        Target::JsonIndex(object, index) => {
            HirExpr::JsonIndexSet(Box::new(object), index, Box::new(value))
        }
        Target::DynamicProperty(object, key) => HirExpr::Call(
            Box::new(HirExpr::Var("setDynamicProperty".into())),
            vec![object, *key, value],
        ),
        // `lower_assign` lowers plain `=` itself (the value needs JSON-text coercion first).
        Target::ErrorProp(object, key) => HirExpr::Call(
            Box::new(HirExpr::Var("__thaw_error_set_prop".into())),
            vec![object, *key, value],
        ),
    }
}

fn collect_referenced_bindings(expr: &HirExpr, names: &mut BTreeSet<Symbol>) {
    match expr {
        HirExpr::Var(name) => {
            names.insert(name.clone());
        }
        HirExpr::Assign(name, value) => {
            names.insert(name.clone());
            collect_referenced_bindings(value, names);
        }
        HirExpr::NonArrowThis { payload, .. } => collect_referenced_bindings(payload, names),
        HirExpr::NonArrowReceiverPack { value, .. } => collect_referenced_bindings(value, names),
        HirExpr::PostfixUpdate(name, _) => {
            names.insert(name.clone());
        }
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
            collect_referenced_bindings(left, names);
            collect_referenced_bindings(right, names);
        }
        HirExpr::Conditional(test, consequent, alternate, _) => {
            collect_referenced_bindings(test, names);
            collect_referenced_bindings(consequent, names);
            collect_referenced_bindings(alternate, names);
        }
        HirExpr::JsonSet(object, key, value, _, _)
        | HirExpr::JsonIndexSet(object, key, value) => {
            collect_referenced_bindings(object, names);
            collect_referenced_bindings(key, names);
            collect_referenced_bindings(value, names);
        }
        HirExpr::Call(callee, args) => {
            collect_referenced_bindings(callee, names);
            for arg in args {
                collect_referenced_bindings(arg, names);
            }
        }
        HirExpr::FunctionCallWithThis(callee, this_arg, args, _, _) => {
            collect_referenced_bindings(callee, names);
            collect_referenced_bindings(this_arg, names);
            for arg in args {
                collect_referenced_bindings(arg, names);
            }
        }
        HirExpr::FunctionBindThis(callee, this_arg, args, _, _) => {
            collect_referenced_bindings(callee, names);
            collect_referenced_bindings(this_arg, names);
            for arg in args {
                collect_referenced_bindings(arg, names);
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
        | HirExpr::NullishValue(value, _) => collect_referenced_bindings(value, names),
        HirExpr::RecursiveClosure(_, _, closure) => collect_referenced_bindings(closure, names),
        HirExpr::TypedClosure(_, closure) | HirExpr::NonArrowFunction(closure) => collect_referenced_bindings(closure, names),
        HirExpr::Lambda(captures, _, _, _) => {
            names.extend(captures.iter().map(|capture| capture.name.clone()));
        }
        HirExpr::PromiseThen(source, callback, _, _, _, _) => {
            collect_referenced_bindings(source, names);
            collect_referenced_bindings(callback, names);
        }
        HirExpr::PromiseThenBoth(source, fulfilled, rejected, _, _, _, _) => {
            collect_referenced_bindings(source, names);
            if let Some(fulfilled) = fulfilled {
                collect_referenced_bindings(fulfilled, names);
            }
            collect_referenced_bindings(rejected, names);
        }
        HirExpr::PromiseFinally(source, callback, _, _) => {
            collect_referenced_bindings(source, names);
            collect_referenced_bindings(callback, names);
        }
        HirExpr::ThrowValue(error, fallback) => {
            collect_referenced_bindings(error, names);
            collect_referenced_bindings(fallback, names);
        }
        HirExpr::Block(stmts) => collect_stmt_bindings(stmts, names),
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
                collect_referenced_bindings(arg, names);
            }
        }
        HirExpr::IndexAssign(array, index, value) => {
            collect_referenced_bindings(array, names);
            collect_referenced_bindings(index, names);
            collect_referenced_bindings(value, names);
        }
        HirExpr::ObjectLit(fields) => {
            for (_, value) in fields {
                collect_referenced_bindings(value, names);
            }
        }
        HirExpr::JsonObjectLit(fields, _) => {
            for (_, value) in fields {
                collect_referenced_bindings(value, names);
            }
        }
        HirExpr::PropAccess(object, _, _) | HirExpr::JsonGet(object, _) => {
            collect_referenced_bindings(object, names);
        }
        HirExpr::PropAssign(object, _, _, value) | HirExpr::JsonIndex(object, value) => {
            collect_referenced_bindings(object, names);
            collect_referenced_bindings(value, names);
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

fn contains_await(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::Await(_) | HirExpr::AwaitPromise(_, _) => true,
        HirExpr::BinOp(_, left, right)
        | HirExpr::EvalThen(left, right)
        | HirExpr::UnionMemberIsEqual(left, right, _, _)
        | HirExpr::UnionIsEqual(left, right, _)
        | HirExpr::Index(left, right)
        | HirExpr::TypedIndex(left, right, _)
        | HirExpr::ArraySetLen(left, right, _)
        | HirExpr::DynamicPropAccess(left, right, _, _)
        | HirExpr::JsonIndex(left, right)
        | HirExpr::JsonKey(left, right)
        | HirExpr::JsonDelete(left, right) => contains_await(left) || contains_await(right),
        HirExpr::Conditional(test, consequent, alternate, _) => {
            contains_await(test) || contains_await(consequent) || contains_await(alternate)
        }
        HirExpr::JsonSet(object, key, value, _, _)
        | HirExpr::JsonIndexSet(object, key, value) => {
            contains_await(object) || contains_await(key) || contains_await(value)
        }
        HirExpr::Call(callee, args) => contains_await(callee) || args.iter().any(contains_await),
        HirExpr::FunctionCallWithThis(callee, this_arg, args, _, _) => {
            contains_await(callee) || contains_await(this_arg) || args.iter().any(contains_await)
        }
        HirExpr::FunctionBindThis(callee, this_arg, args, _, _) => {
            contains_await(callee) || contains_await(this_arg) || args.iter().any(contains_await)
        }
        HirExpr::PromiseAll(values, _)
        | HirExpr::PromiseAllTuple(values, _)
        | HirExpr::PromiseRace(values, _)
        | HirExpr::PromiseAny(values, _)
        | HirExpr::PromiseAllSettled(values, _)
        | HirExpr::FfiCall(_, values)
        | HirExpr::DynamicCall(_, values)
        | HirExpr::ArrayLit(values)
        | HirExpr::ArrayConcat(values, _) => values.iter().any(contains_await),
        HirExpr::PromiseAllArray(value, _)
        | HirExpr::PromiseRaceArray(value, _)
        | HirExpr::PromiseAnyArray(value, _)
        | HirExpr::PromiseAllSettledArray(value, _)
        | HirExpr::PromiseNew(value, _, _, _)
        | HirExpr::PromiseNewMixed(value, _, _, _)
        | HirExpr::Assign(_, value)
        | HirExpr::ArrayAlloc(value, _)
        | HirExpr::ArrayLen(value)
        | HirExpr::EnumReverseLookup(value, _)
        | HirExpr::NonArrowThis { payload: value, .. }
        | HirExpr::NonArrowReceiverPack { value, .. }
        | HirExpr::PropAccess(value, _, _)
        | HirExpr::JsonGet(value, _)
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
        | HirExpr::NullishValue(value, _) => contains_await(value),
        HirExpr::PromiseThen(source, callback, _, _, _, _)
        | HirExpr::PromiseFinally(source, callback, _, _) => {
            contains_await(source) || contains_await(callback)
        }
        HirExpr::PromiseThenBoth(source, fulfilled, rejected, _, _, _, _) => {
            contains_await(source)
                || fulfilled.as_ref().is_some_and(|callback| contains_await(callback))
                || contains_await(rejected)
        }
        HirExpr::IndexAssign(array, index, value) => {
            contains_await(array) || contains_await(index) || contains_await(value)
        }
        HirExpr::PropAssign(object, _, _, value) => contains_await(object) || contains_await(value),
        HirExpr::ObjectLit(fields) | HirExpr::JsonObjectLit(fields, _) => {
            fields.iter().any(|(_, value)| contains_await(value))
        }
        HirExpr::ThrowValue(error, fallback) => contains_await(error) || contains_await(fallback),
        HirExpr::Block(stmts) => stmts.iter().any(stmt_contains_await),
        // A closure body runs only when the closure is invoked, not when the
        // function value is evaluated at this expression boundary.
        HirExpr::RecursiveClosure(..)
        | HirExpr::TypedClosure(..)
        | HirExpr::NonArrowFunction(..)
        | HirExpr::Lambda(..)
        | HirExpr::FunctionRef(..)
        | HirExpr::FunctionRefThis(..)
        | HirExpr::MethodRef(..)
        | HirExpr::Lit(_)
        | HirExpr::OptionalNone(_)
        | HirExpr::NullableNone(_)
        | HirExpr::NullishNull(_)
        | HirExpr::NullishUndefined(_)
        | HirExpr::Var(_)
        | HirExpr::EnvVar(_)
        | HirExpr::ObjectAlloc(_)
        | HirExpr::ClassAlloc(_)
        | HirExpr::PostfixUpdate(_, _) => false,
    }
}

pub fn hir_expr_contains_await(expr: &HirExpr) -> bool {
    contains_await(expr)
}

fn stmt_contains_await(stmt: &HirStmt) -> bool {
    match stmt {
        HirStmt::Expr(value)
        | HirStmt::Return(Some(value))
        | HirStmt::Let(_, _, value)
        | HirStmt::Throw(value) => contains_await(value),
        HirStmt::If(condition, then_body, else_body) => {
            contains_await(condition)
                || then_body.iter().any(stmt_contains_await)
                || else_body.iter().any(stmt_contains_await)
        }
        HirStmt::While(condition, body) => {
            contains_await(condition) || body.iter().any(stmt_contains_await)
        }
        HirStmt::Finally(body, _) => body.iter().any(stmt_contains_await),
        HirStmt::Try(body, _, catch, _) => {
            body.iter().any(stmt_contains_await) || catch.iter().any(stmt_contains_await)
        }
        HirStmt::Return(None)
        | HirStmt::Break
        | HirStmt::Continue
        | HirStmt::BreakDepth(_)
        | HirStmt::ContinueDepth(_) => false,
    }
}

fn async_arrow_has_only_tail_await_returns(statements: &[HirStmt]) -> bool {
    fn visit(statements: &[HirStmt], saw_tail_await: &mut bool) -> bool {
        statements.iter().all(|statement| match statement {
            // The awaited operand becomes the arrow's returned promise, evaluated outside an
            // async frame: an `await` nested in it (`await (await open()).close()`) would
            // suspend with no frame and hand the host a promise of the wrong shape.
            HirStmt::Return(Some(HirExpr::AwaitPromise(inner, _) | HirExpr::Await(inner))) => {
                *saw_tail_await = true;
                !contains_await(inner)
            }
            HirStmt::Return(_) => false,
            HirStmt::If(condition, then_body, else_body) => {
                !contains_await(condition)
                    && visit(then_body, saw_tail_await)
                    && visit(else_body, saw_tail_await)
            }
            HirStmt::While(condition, body) => {
                !contains_await(condition) && visit(body, saw_tail_await)
            }
            // Adopting a returned promise would move its rejection outside the
            // surrounding catch, so try/catch needs the general async frame path.
            HirStmt::Try(..) | HirStmt::Finally(..) => false,
            other => !stmt_contains_await(other),
        })
    }

    let mut saw_tail_await = false;
    visit(statements, &mut saw_tail_await) && saw_tail_await
}

fn strip_async_arrow_tail_awaits(statements: Vec<HirStmt>) -> Vec<HirStmt> {
    statements
        .into_iter()
        .map(|statement| match statement {
            HirStmt::Return(Some(HirExpr::AwaitPromise(promise, _))) => {
                HirStmt::Return(Some(*promise))
            }
            HirStmt::Return(Some(HirExpr::Await(promise))) => HirStmt::Return(Some(*promise)),
            HirStmt::If(condition, then_body, else_body) => HirStmt::If(
                condition,
                strip_async_arrow_tail_awaits(then_body),
                strip_async_arrow_tail_awaits(else_body),
            ),
            HirStmt::While(condition, body) => {
                HirStmt::While(condition, strip_async_arrow_tail_awaits(body))
            }
            other => other,
        })
        .collect()
}

fn rewrite_async_arrow_returns(
    statements: Vec<HirStmt>,
    resolve: &str,
    resolved: &HirType,
) -> Result<Vec<HirStmt>, String> {
    let mut rewritten = Vec::new();
    for statement in statements {
        match statement {
            HirStmt::Return(value) => {
                let arguments = match (value, resolved) {
                    (Some(value), _) => vec![value],
                    (None, HirType::Void) => Vec::new(),
                    (None, _) => return Err("non-void async arrow return needs a value".into()),
                };
                rewritten.push(HirStmt::Expr(HirExpr::Call(
                    Box::new(HirExpr::Var(resolve.to_string())),
                    arguments,
                )));
                rewritten.push(HirStmt::Return(None));
            }
            HirStmt::If(condition, then_body, else_body) => rewritten.push(HirStmt::If(
                condition,
                rewrite_async_arrow_returns(then_body, resolve, resolved)?,
                rewrite_async_arrow_returns(else_body, resolve, resolved)?,
            )),
            HirStmt::While(condition, body) => rewritten.push(HirStmt::While(
                condition,
                rewrite_async_arrow_returns(body, resolve, resolved)?,
            )),
            HirStmt::Finally(body, suspended) => rewritten.push(HirStmt::Finally(
                rewrite_async_arrow_returns(body, resolve, resolved)?, suspended,
            )),
            HirStmt::Try(body, binding, catch, hidden) => rewritten.push(HirStmt::Try(
                rewrite_async_arrow_returns(body, resolve, resolved)?,
                binding,
                rewrite_async_arrow_returns(catch, resolve, resolved)?,
                hidden,
            )),
            other => rewritten.push(other),
        }
    }
    Ok(rewritten)
}

fn collect_stmt_bindings(stmts: &[HirStmt], names: &mut BTreeSet<Symbol>) {
    collect_stmt_bindings_with_bound(stmts, names, &mut BTreeSet::new());
}

fn collect_expr_bindings_with_bound(
    expr: &HirExpr,
    names: &mut BTreeSet<Symbol>,
    bound: &BTreeSet<Symbol>,
) {
    let mut referenced = BTreeSet::new();
    collect_referenced_bindings(expr, &mut referenced);
    names.extend(referenced.into_iter().filter(|name| !bound.contains(name)));
}

/// HIR locals are function-scoped: a `Let` nested in a `try`/`if`/`while`
/// body stays visible to the statements that follow the block (the lowering
/// relies on this for `__thaw_finally_*` captures), so `bound` is threaded
/// through nested blocks instead of being cloned per block.
fn collect_stmt_bindings_with_bound(
    stmts: &[HirStmt],
    names: &mut BTreeSet<Symbol>,
    bound: &mut BTreeSet<Symbol>,
) {
    for stmt in stmts {
        match stmt {
            HirStmt::Expr(expr) | HirStmt::Throw(expr) => {
                collect_expr_bindings_with_bound(expr, names, bound)
            }
            HirStmt::Let(name, _, expr) => {
                collect_expr_bindings_with_bound(expr, names, bound);
                bound.insert(name.clone());
            }
            HirStmt::Return(Some(expr)) => collect_expr_bindings_with_bound(expr, names, bound),
            HirStmt::If(cond, then_body, else_body) => {
                collect_expr_bindings_with_bound(cond, names, bound);
                collect_stmt_bindings_with_bound(then_body, names, bound);
                collect_stmt_bindings_with_bound(else_body, names, bound);
            }
            HirStmt::While(cond, body) => {
                collect_expr_bindings_with_bound(cond, names, bound);
                collect_stmt_bindings_with_bound(body, names, bound);
            }
            HirStmt::Finally(body, _) => {
                collect_stmt_bindings_with_bound(body, names, bound);
            }
            HirStmt::Try(body, catch_name, catch_body, _) => {
                collect_stmt_bindings_with_bound(body, names, bound);
                let catch_was_bound = bound.contains(catch_name);
                bound.insert(catch_name.clone());
                collect_stmt_bindings_with_bound(catch_body, names, bound);
                if !catch_was_bound {
                    bound.remove(catch_name);
                }
            }
            HirStmt::Return(None)
            | HirStmt::Break
            | HirStmt::Continue
            | HirStmt::BreakDepth(_)
            | HirStmt::ContinueDepth(_) => {}
        }
    }
}

/// Expands an enclosing `finally` before every control-flow exit in `stmts`.
/// A throw in a try body is handled by that try's catch first, so recursive
/// descent into `HirStmt::Try` only instruments its catch body for throws.
/// Returns are always instrumented because they leave every enclosing try.
///
/// A `break`/`continue` is instrumented only when it actually leaves the
/// instrumented scope: `loop_depth` counts the loops entered *inside*
/// `stmts`, so the innermost loop is outside the scope exactly when no loop
/// has been entered yet, and a `BreakDepth(n)`/`ContinueDepth(n)` reaches
/// outside when `n >= loop_depth`.
impl<'a> FnLowerer<'a> {
fn inject_finally_before_exits(
    &mut self,
    stmts: Vec<HirStmt>,
    finalizer: &[HirStmt],
    inject_throws: bool,
    skipped_handlers: usize,
) -> Result<Vec<HirStmt>, String> {
    self.inject_finally_before_exits_at(stmts, finalizer, inject_throws, 0, skipped_handlers)
}

fn inject_finally_before_exits_at(
    &mut self,
    stmts: Vec<HirStmt>,
    finalizer: &[HirStmt],
    inject_throws: bool,
    loop_depth: usize,
    skip_handlers: usize,
) -> Result<Vec<HirStmt>, String> {
    let mut out = Vec::new();
    // Block-scoped locals (loop items, `const`s) have left `self.scope` by the
    // time the finally is injected, but a `return` inside the block may still
    // read them: expose each `Let` seen so far to type inference.
    let mut exposed = Vec::new();
    let result = (|| {
    for stmt in stmts {
        if let HirStmt::Let(name, ty, _) = &stmt {
            if !self.scope.contains_key(name) {
                self.scope.insert(name.clone(), ty.clone());
                exposed.push(name.clone());
            }
        }
        match stmt {
            HirStmt::Return(Some(value)) => {
                let ty = self.infer_expr_type_inner(&value)?;
                let name = self.bind_local("__thaw_finally_return", ty.clone());
                let capture = HirStmt::Let(name.clone(), ty, value);
                out.extend(self.protect_finally_capture(vec![capture], finalizer, inject_throws, skip_handlers));
                out.push(HirStmt::Finally(finalizer.to_vec(), skip_handlers));
                out.push(HirStmt::Return(Some(HirExpr::Var(name))));
            }
            HirStmt::Return(None) => {
                out.push(HirStmt::Finally(finalizer.to_vec(), skip_handlers));
                out.push(HirStmt::Return(None));
            }
            HirStmt::Throw(value) if inject_throws => {
                let (captured, value) = self.capture_finally_throw(value)?;
                out.extend(self.protect_finally_capture(captured, finalizer, true, skip_handlers));
                out.push(HirStmt::Finally(finalizer.to_vec(), skip_handlers));
                // An explicit rethrow from a source catch has already run the
                // finalizer. Bypass its synthetic failure guard as well.
                out.push(HirStmt::Finally(vec![HirStmt::Throw(value)], skip_handlers));
            }
            HirStmt::Break | HirStmt::Continue if loop_depth == 0 => {
                out.push(HirStmt::Finally(finalizer.to_vec(), skip_handlers));
                out.push(stmt);
            }
            HirStmt::BreakDepth(depth) | HirStmt::ContinueDepth(depth) if depth >= loop_depth => {
                out.push(HirStmt::Finally(finalizer.to_vec(), skip_handlers));
                out.push(stmt);
            }
            HirStmt::If(cond, then_body, else_body) => out.push(HirStmt::If(
                cond,
                self.inject_finally_before_exits_at(then_body, finalizer, inject_throws, loop_depth, skip_handlers)?,
                self.inject_finally_before_exits_at(else_body, finalizer, inject_throws, loop_depth, skip_handlers)?,
            )),
            HirStmt::While(cond, body) => out.push(HirStmt::While(
                cond,
                self.inject_finally_before_exits_at(body, finalizer, inject_throws, loop_depth + 1, skip_handlers)?,
            )),
            HirStmt::Break
            | HirStmt::Continue
            | HirStmt::BreakDepth(_)
            | HirStmt::ContinueDepth(_) => out.push(stmt),
            HirStmt::Try(body, catch_name, catch_body, hidden) => out.push(HirStmt::Try(
                self.inject_finally_before_exits_at(body, finalizer, false, loop_depth, skip_handlers + 1)?,
                catch_name,
                self.inject_finally_before_exits_at(catch_body, finalizer, inject_throws, loop_depth, skip_handlers)?,
                hidden,
            )),
            HirStmt::Finally(body, suspended) => out.push(HirStmt::Finally(
                self.inject_finally_before_exits_at(
                    body, finalizer, inject_throws, loop_depth,
                    skip_handlers.saturating_sub(suspended),
                )?,
                suspended,
            )),
            other => out.push(other),
        }
    }
    Ok::<(), String>(())
    })();
    for name in exposed {
        self.scope.remove(&name);
    }
    result?;
    Ok(out)
}

fn protect_finally_capture(
    &mut self,
    captures: Vec<HirStmt>,
    finalizer: &[HirStmt],
    inject_throws: bool,
    skip_handlers: usize,
) -> Vec<HirStmt> {
    if !inject_throws {
        // The enclosing Try already catches a failing exit expression and
        // runs this finalizer in its catch body.
        return captures;
    }
    // A source catch body has no surrounding catch for its own exits. If
    // evaluating the Return/Throw expression fails, still run `finally`;
    // an abrupt finalizer then naturally overrides the evaluation error.
    let catch_name = self.bind_local("__thaw_finally_capture_error", HirType::Str);
    let mut catch_body = vec![HirStmt::Finally(finalizer.to_vec(), skip_handlers)];
    catch_body.push(HirStmt::Finally(
        vec![HirStmt::Throw(HirExpr::Var(catch_name.clone()))], skip_handlers,
    ));
    vec![HirStmt::Try(captures, catch_name.clone(), catch_body, Some(catch_name))]
}

fn capture_finally_throw(&mut self, value: HirExpr) -> Result<(Vec<HirStmt>, HirExpr), String> {
    let mut captures = Vec::new();
    let mut capture = |this: &mut Self, expr: HirExpr| -> Result<HirExpr, String> {
        let ty = this.infer_expr_type_inner(&expr)?;
        let name = this.bind_local("__thaw_finally_throw", ty.clone());
        captures.push(HirStmt::Let(name.clone(), ty, expr));
        Ok(HirExpr::Var(name))
    };
    if let HirExpr::Call(callee, args) = &value {
        if let HirExpr::Var(marker) = callee.as_ref() {
            if marker == "@@thaw_published_exception_text" && args.len() == 1 {
                let captured = capture(self, args[0].clone())?;
                // The published-tuple marker is emitted only after the
                // source throw's clear-and-setter sequence. A nested handled
                // throw in `finally` can clear those fresh channels, so
                // snapshot the tuple with its display bytes and restore it
                // after the finalizer.
                let mut snapshot = vec![captured.clone(), captured.clone(), captured];
                for field in ["aggregate", "tag", "f64", "i64", "bool", "object", "native"] {
                    snapshot.push(capture(self, HirExpr::Call(
                        Box::new(HirExpr::Var(format!("__thaw_pending_exception_{field}"))),
                        Vec::new(),
                    ))?);
                }
                return Ok((captures, HirExpr::Call(
                    Box::new(HirExpr::Var("@@thaw_rethrow_pending_exception".into())),
                    snapshot,
                )));
            }
            if marker == "@@thaw_trusted_exception_text" && args.len() == 1 {
                // This marker carries text only. In particular, a generated
                // destructuring error captured before a finalizer must not
                // adopt unrelated exception metadata left by that finalizer.
                let captured = capture(self, args[0].clone())?;
                return Ok((captures, HirExpr::Call(
                    Box::new(HirExpr::Var("@@thaw_trusted_exception_text".into())),
                    vec![captured],
                )));
            }
            if marker == "@@thaw_rethrow_pending_exception" && args.len() == 10 {
                let captured_args = args.iter().cloned()
                    .map(|arg| capture(self, arg))
                    .collect::<Result<Vec<_>, _>>()?;
                return Ok((captures, HirExpr::Call(callee.clone(), captured_args)));
            }
        }
    }
    let original = if let HirExpr::Var(name) = &value { Some(name.clone()) } else { None };
    let literal_text = matches!(&value, HirExpr::Lit(HirLit::Str(_) | HirLit::Wtf8(_)));
    let captured = capture(self, value)?;
    let throw_value = if let Some(original) = original {
        HirExpr::Call(Box::new(HirExpr::Var("@@thaw_snapshot_caught_exception".into())),
            vec![captured, HirExpr::Lit(HirLit::Str(original))])
    } else if literal_text {
        HirExpr::Call(Box::new(HirExpr::Var("@@thaw_trusted_exception_text".into())), vec![captured])
    } else { captured };
    Ok((captures, throw_value))
}
}

/// `for (...; ...; update) { try { continue; } catch ... }`: the loop epilogue
/// (update, copy-back, do-while guard) is appended to the HIR body and is also
/// injected before every `continue`, which puts it *inside* a `try` whose
/// `catch` then wrongly handles an exception the epilogue throws. When a
/// `continue` targeting this loop sits inside a `try`, the body is wrapped in a
/// run-once inner loop instead: such a `continue` becomes a break out of that
/// inner loop (so the `try` has already been left) and the epilogue runs after
/// it. Every other break/continue that leaves the original loop is shifted one
/// level out.
fn lift_continue_out_of_try(body: Vec<HirStmt>) -> Vec<HirStmt> {
    if !has_target_continue_in_try(&body, 0, false) {
        return body;
    }
    let mut once = rewrite_for_once_loop(body, 0);
    once.push(HirStmt::Break);
    vec![HirStmt::While(HirExpr::Lit(HirLit::Bool(true)), once)]
}

fn has_target_continue_in_try(stmts: &[HirStmt], nested_depth: usize, in_try: bool) -> bool {
    stmts.iter().any(|stmt| match stmt {
        HirStmt::Continue => in_try && nested_depth == 0,
        HirStmt::ContinueDepth(depth) => in_try && *depth == nested_depth,
        HirStmt::If(_, then_body, else_body) => {
            has_target_continue_in_try(then_body, nested_depth, in_try)
                || has_target_continue_in_try(else_body, nested_depth, in_try)
        }
        HirStmt::Finally(body, _) => has_target_continue_in_try(body, nested_depth, in_try),
        // The `using` scope's own `Try` already runs its disposal before every exit
        // (`inject_finally_before_exits`); only a user-written `try` needs lifting.
        HirStmt::Try(body, catch_name, catch_body, _) => {
            let user_try = !catch_name.starts_with("__thaw_using_finally");
            has_target_continue_in_try(body, nested_depth, in_try || user_try)
                || has_target_continue_in_try(catch_body, nested_depth, in_try)
        }
        HirStmt::While(_, body) => has_target_continue_in_try(body, nested_depth + 1, in_try),
        _ => false,
    })
}

fn rewrite_for_once_loop(stmts: Vec<HirStmt>, nested_depth: usize) -> Vec<HirStmt> {
    stmts
        .into_iter()
        .map(|stmt| match stmt {
            // The run-once loop is `nested_depth` loops out from here.
            HirStmt::Continue if nested_depth == 0 => HirStmt::Break,
            HirStmt::ContinueDepth(depth) if depth == nested_depth => HirStmt::BreakDepth(depth),
            HirStmt::Break if nested_depth == 0 => HirStmt::BreakDepth(1),
            HirStmt::BreakDepth(depth) if depth >= nested_depth => HirStmt::BreakDepth(depth + 1),
            HirStmt::ContinueDepth(depth) if depth > nested_depth => {
                HirStmt::ContinueDepth(depth + 1)
            }
            HirStmt::If(cond, then_body, else_body) => HirStmt::If(
                cond,
                rewrite_for_once_loop(then_body, nested_depth),
                rewrite_for_once_loop(else_body, nested_depth),
            ),
            HirStmt::Finally(body, suspended) => {
                HirStmt::Finally(rewrite_for_once_loop(body, nested_depth), suspended)
            }
            HirStmt::Try(body, catch_name, catch_body, hidden) => HirStmt::Try(
                rewrite_for_once_loop(body, nested_depth),
                catch_name,
                rewrite_for_once_loop(catch_body, nested_depth),
                hidden,
            ),
            HirStmt::While(cond, body) => {
                HirStmt::While(cond, rewrite_for_once_loop(body, nested_depth + 1))
            }
            other => other,
        })
        .collect()
}

/// A classic `for (...; ...; update)` is represented as a HIR `while` with
/// `update` appended to its body. A source-level `continue` must execute that
/// update before beginning the next condition check. Recurse through branches
/// belonging to this loop, but stop at nested loops whose `continue`s target
/// the nested loop instead.
fn inject_for_update_before_continue(stmts: Vec<HirStmt>, update: &HirExpr) -> Vec<HirStmt> {
    inject_before_target_continue(lift_continue_out_of_try(stmts), 0, &|_| vec![HirStmt::Expr(update.clone())])
}

fn inject_for_advance_before_continue(
    stmts: Vec<HirStmt>,
    advance: &[HirStmt],
) -> Vec<HirStmt> {
    inject_before_target_continue(lift_continue_out_of_try(stmts), 0, &|_| advance.to_vec())
}

fn inject_before_target_continue(
    stmts: Vec<HirStmt>,
    nested_depth: usize,
    injected: &impl Fn(usize) -> Vec<HirStmt>,
) -> Vec<HirStmt> {
    let mut out = Vec::new();
    for stmt in stmts {
        match stmt {
            HirStmt::Continue => {
                if nested_depth == 0 {
                    out.extend(injected(nested_depth));
                }
                out.push(HirStmt::Continue);
            }
            HirStmt::ContinueDepth(depth) => {
                if depth == nested_depth {
                    out.extend(injected(nested_depth));
                }
                out.push(HirStmt::ContinueDepth(depth));
            }
            HirStmt::If(cond, then_body, else_body) => out.push(HirStmt::If(
                cond,
                inject_before_target_continue(then_body, nested_depth, injected),
                inject_before_target_continue(else_body, nested_depth, injected),
            )),
            HirStmt::Finally(body, suspended) => out.push(HirStmt::Finally(
                inject_before_target_continue(body, nested_depth, injected), suspended,
            )),
            HirStmt::Try(body, catch_name, catch_body, hidden) => out.push(HirStmt::Try(
                inject_before_target_continue(body, nested_depth, injected),
                catch_name,
                inject_before_target_continue(catch_body, nested_depth, injected),
                hidden,
            )),
            HirStmt::While(cond, body) => out.push(HirStmt::While(
                cond,
                inject_before_target_continue(body, nested_depth + 1, injected),
            )),
            other => out.push(other),
        }
    }
    out
}

/// A `do { body } while (condition)` is represented as an unconditional HIR
/// loop with a condition guard at the tail. Source-level `continue` also has
/// to execute that guard before starting the next iteration.
fn inject_do_while_guard_before_continue(stmts: Vec<HirStmt>, condition: &HirExpr) -> Vec<HirStmt> {
    inject_before_target_continue(lift_continue_out_of_try(stmts), 0, &|depth| vec![HirStmt::If(
        condition.clone(),
        Vec::new(),
        vec![HirStmt::BreakDepth(depth)],
    )])
}


fn compound_op(op: AssignOp) -> Option<BinOp> {
    match op {
        AssignOp::AddAssign => Some(BinOp::Add),
        AssignOp::SubAssign => Some(BinOp::Sub),
        AssignOp::MulAssign => Some(BinOp::Mul),
        AssignOp::DivAssign => Some(BinOp::Div),
        AssignOp::ModAssign => Some(BinOp::Mod),
        AssignOp::ExpAssign => Some(BinOp::Exp),
        AssignOp::BitOrAssign => Some(BinOp::BitOr),
        AssignOp::BitXorAssign => Some(BinOp::BitXor),
        AssignOp::BitAndAssign => Some(BinOp::BitAnd),
        AssignOp::LShiftAssign => Some(BinOp::LShift),
        AssignOp::RShiftAssign => Some(BinOp::RShift),
        AssignOp::ZeroFillRShiftAssign => Some(BinOp::ZeroFillRShift),
        _ => None,
    }
}

fn lower_bin_op(op: BinaryOp) -> Result<BinOp, String> {
    match op {
        BinaryOp::Add => Ok(BinOp::Add),
        BinaryOp::Sub => Ok(BinOp::Sub),
        BinaryOp::Mul => Ok(BinOp::Mul),
        BinaryOp::Div => Ok(BinOp::Div),
        BinaryOp::Mod => Ok(BinOp::Mod),
        BinaryOp::Exp => Ok(BinOp::Exp),
        BinaryOp::BitOr => Ok(BinOp::BitOr),
        BinaryOp::BitXor => Ok(BinOp::BitXor),
        BinaryOp::BitAnd => Ok(BinOp::BitAnd),
        BinaryOp::LShift => Ok(BinOp::LShift),
        BinaryOp::RShift => Ok(BinOp::RShift),
        BinaryOp::ZeroFillRShift => Ok(BinOp::ZeroFillRShift),
        BinaryOp::Lt => Ok(BinOp::Lt),
        BinaryOp::Gt => Ok(BinOp::Gt),
        BinaryOp::EqEqEq => Ok(BinOp::EqEqEq),
        other => Err(format!("unsupported binary operator {other:?}")),
    }
}

fn native_typeof_name(ty: &HirType) -> Option<&'static str> {
    match ty {
        HirType::F64 => Some("number"),
        HirType::BigInt => Some("bigint"),
        HirType::I64 => Some("bigint"),
        HirType::Undefined => Some("undefined"),
        HirType::Null => Some("object"),
        HirType::Str | HirType::StrLiteral(_) => Some("string"),
        HirType::Symbol => Some("symbol"),
        HirType::Bool => Some("boolean"),
        HirType::Function(_, _) => Some("function"),
        HirType::FunctionWithThis(_, _) => Some("function"),
        HirType::CallableFunction(..) => Some("function"),
        HirType::OverloadedFunction(_, physical) => native_typeof_name(physical),
        HirType::Array(_)
        | HirType::Bytes
        | HirType::TypedArray(_)
        | HirType::Tuple(_)
        | HirType::Object(_)
        | HirType::Recursive(_)
        | HirType::Json
        | HirType::Dictionary(_)
        | HirType::Map(_, _)
        | HirType::WeakMap(_, _)
        | HirType::Set(_)
        | HirType::WeakSet(_)
        | HirType::Promise(_) => Some("object"),
        HirType::Union(elements) => {
            let first = elements.first().and_then(native_typeof_name)?;
            elements
                .iter()
                .all(|element| native_typeof_name(element) == Some(first))
                .then_some(first)
        }
        HirType::Optional(_)
        | HirType::Nullable(_)
        | HirType::Nullish(_)
        | HirType::Void
        | HirType::Dynamic
        | HirType::JsValue
        | HirType::NonArrowReceiver(_)
        | HirType::NativeException => None,
    }
}

fn equivalent_union_members(left: &[HirType], right: &[HirType]) -> bool {
    left.len() == right.len()
        && left.iter().all(|member| right.contains(member))
        && right.iter().all(|member| left.contains(member))
}

#[cfg(test)]
mod thaw_remaining_traversals_control_flow_controls {
    use super::*;

    #[test]
    fn thaw_remaining_function_ref_this_has_no_binding_or_await_facts() {
        let callable = HirExpr::FunctionRefThis(
            "callable_with_this".into(),
            HirType::Bytes,
            vec![HirType::Bytes],
            HirType::Bytes,
        );
        let mut bindings = std::collections::BTreeSet::new();

        collect_referenced_bindings(&callable, &mut bindings);

        assert!(bindings.is_empty());
        assert!(!contains_await(&callable));
    }
}
