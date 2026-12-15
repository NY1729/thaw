//! Releases the native thaw-js handle held by a `JsValue` local when its block ends.
//!
//! A `JsValue` is a bare handle id and nothing in codegen drops the reference a local owns, so every
//! `const r = await call()` pinned its object for the life of the process. This pass appends a
//! `__thaw_js_release_local(r)` statement to the end of the block for the locals that provably do not
//! escape: initialised from a fresh (+1) dynamic call, never reassigned, never captured, and only ever
//! used as the receiver of a dynamic call/read. Abrupt exits (break/continue/throw) still leak, a bounded
//! amount per exit.
use super::*;

/// Name of the intrinsic the generated statement calls (compiled to `thaw_tjs_release_handle`).
pub const RELEASE_LOCAL: &str = "__thaw_js_release_local";
/// Wraps a fresh handle whose release the enclosing dynamic call performs after the call.
pub const DEFER_RELEASE: &str = "__thaw_js_defer_release";

const DYNAMIC_METHOD_CALLEES: &[&str] = &[
    "callDynamicMethod",
    "callDynamicMethodHandle",
    "__thaw_call_selected_dynamic_method",
    "__thaw_call_selected_dynamic_method_handle",
];

/// In the argument graph of a dynamic method call, an object literal's `JsValue` field that is a fresh call
/// result is owned by a temporary struct nobody frees: let the call release it after the call.
fn defer_object_field_releases(expr: &mut HirExpr) {
    match expr {
        HirExpr::ArrayLit(values) => values.iter_mut().for_each(defer_object_field_releases),
        HirExpr::Call(callee, args) => {
            defer_field_binding(callee, args);
            args.iter_mut().for_each(defer_object_field_releases);
        }
        _ => {}
    }
}

/// Name of the intrinsic that defers the release of a native-callback registration lease to the enclosing untyped
/// dynamic method call (a runtime stack: the registration may sit in a wrapper lambda compiled after that call).
pub const DEFER_RELEASE_RT: &str = "__thaw_js_defer_release_rt";

/// In the arguments of an untyped dynamic method call (`t.on('data', fn)` on an AOT class extending a JS class), a
/// callback literal registers a native callback whose +1 registration lease nothing else owns: the call encodes its
/// arguments into a graph that takes its own lease, so the call releases the registration one afterwards. Walks only
/// the structure the lowering generates around a callback argument (array literal, wrapper calls and lambdas,
/// nullish checks); anything else is left alone.
fn defer_registration_releases(expr: &mut HirExpr) {
    match expr {
        HirExpr::Call(callee, args) => {
            if let HirExpr::Var(name) = callee.as_ref() {
                if name == DEFER_RELEASE_RT {
                    return;
                }
                if name == "registerNativeCallback" {
                    let inner = std::mem::replace(expr, HirExpr::Lit(HirLit::Bool(false)));
                    *expr =
                        HirExpr::Call(Box::new(HirExpr::Var(DEFER_RELEASE_RT.into())), vec![inner]);
                    return;
                }
            }
            // only a lambda applied in place runs during the call; a lambda passed as a value may run later
            if let HirExpr::Lambda(_, _, _, body) = callee.as_mut() {
                defer_registration_releases(body);
            }
            args.iter_mut().for_each(defer_registration_releases);
        }
        HirExpr::ArrayLit(values) => values.iter_mut().for_each(defer_registration_releases),
        HirExpr::Conditional(test, consequent, alternate, _) => {
            defer_registration_releases(test);
            defer_registration_releases(consequent);
            defer_registration_releases(alternate);
        }
        HirExpr::JsValueAsJson(inner) | HirExpr::OptionalSome(inner, _) => {
            defer_registration_releases(inner)
        }
        HirExpr::EvalThen(first, second) => {
            defer_registration_releases(first);
            defer_registration_releases(second);
        }
        HirExpr::Block(stmts) => {
            for stmt in stmts {
                match stmt {
                    HirStmt::Expr(e) | HirStmt::Let(_, _, e) | HirStmt::Return(Some(e)) => {
                        defer_registration_releases(e)
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// `Call(Lambda(params -> body), args)` binding object fields; the next field binds in the body (a nested call).
fn defer_field_binding(callee: &mut HirExpr, args: &mut Vec<HirExpr>) {
    flatten_field_bindings(callee, args);
    let HirExpr::Lambda(_, params, HirType::Object(_), body) = callee else {
        return;
    };
    if !field_iife_body(body) {
        return;
    }
    for (param, arg) in params.iter().zip(args.iter_mut()) {
        if param.ty == HirType::JsValue
            && param.name.starts_with("__thaw_object_field_")
            && fresh_value(arg)
        {
            let inner = std::mem::replace(arg, HirExpr::Lit(HirLit::Bool(false)));
            *arg = HirExpr::Call(Box::new(HirExpr::Var(DEFER_RELEASE.into())), vec![inner]);
        }
    }
}

/// `Call(Lambda([c], [f1] -> Call(Lambda([f1], [f2] -> literal), [a2])), [a1])` becomes one binding
/// `Call(Lambda([], [f1, f2] -> literal), [a1, a2])` (same evaluation order, no closure capturing `f1`).
fn flatten_field_bindings(callee: &mut HirExpr, args: &mut Vec<HirExpr>) {
    loop {
        let HirExpr::Lambda(captures, params, HirType::Object(_), body) = callee else {
            return;
        };
        let nested = matches!(body.as_ref(), HirExpr::Call(inner, _)
            if matches!(inner.as_ref(), HirExpr::Lambda(_, inner_params, HirType::Object(_), _)
                if inner_params.iter().all(|p| p.name.starts_with("__thaw_object_field_"))))
            && params
                .iter()
                .all(|p| p.name.starts_with("__thaw_object_field_"))
            && field_iife_body(body);
        if !nested {
            return;
        }
        let HirExpr::Call(inner, inner_args) =
            std::mem::replace(body.as_mut(), HirExpr::Lit(HirLit::Bool(false)))
        else {
            unreachable!()
        };
        let HirExpr::Lambda(_, inner_params, _, inner_body) = *inner else {
            unreachable!()
        };
        captures.clear();
        params.extend(inner_params);
        args.extend(inner_args);
        **body = *inner_body;
    }
}

/// The body of an object-field binding lambda: the literal itself, or the next field's binding call.
fn field_iife_body(body: &HirExpr) -> bool {
    match body {
        HirExpr::ObjectLit(_) => true,
        HirExpr::Call(callee, _) => {
            matches!(callee.as_ref(), HirExpr::Lambda(_, _, HirType::Object(_), inner) if field_iife_body(inner))
        }
        _ => false,
    }
}

fn fresh_value(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::DynamicCall(..) => true,
        HirExpr::Call(callee, _) => matches!(callee.as_ref(), HirExpr::Var(n)
            if n.starts_with("callDynamic") || n.starts_with("__thaw_call_selected_dynamic")),
        _ => false,
    }
}

const BORROWING_CALLEES: &[&str] = &[
    "callDynamicMethodHandle",
    "callDynamicMethod",
    "callDynamicMethodHandleRaw",
    "__thaw_call_selected_dynamic_method_handle",
    "__thaw_call_selected_dynamic_method",
    "getDynamicProperty",
    "readDynamicValue",
];

struct Cx {
    /// `{:?}` of the enclosing top-level function, taken before any rewrite.
    root: String,
    /// Counting run: tally the allowed uses of each name instead of rewriting.
    counting: bool,
    /// Counting run over a callback body for its `Json` parameters: also allow the uses that never keep the
    /// parameter's box (see `allow_json_param_use`).
    json_mode: bool,
    next: std::cell::Cell<usize>,
    allowed: std::cell::RefCell<std::collections::HashMap<String, usize>>,
}

impl Cx {
    fn allow(&self, name: &str) {
        *self
            .allowed
            .borrow_mut()
            .entry(name.to_string())
            .or_default() += 1;
    }
}

fn fresh_init(expr: &HirExpr) -> bool {
    match expr {
        HirExpr::AwaitPromise(inner, HirType::JsValue) => matches!(inner.as_ref(),
            HirExpr::Call(callee, _) if matches!(callee.as_ref(), HirExpr::Var(n) if n == "__thaw_js_await_handle")),
        // a typed dynamic call (`new X()` of an imported JS class, a method) returns a fresh +1 handle
        HirExpr::DynamicCall(signature, _) => signature.ret == HirType::JsValue,
        // `new X(..)` of a dynamic class is as fresh (+1) as a call result
        HirExpr::Call(callee, _) => matches!(callee.as_ref(), HirExpr::Var(n)
            if n.starts_with("callDynamic")
                || n.starts_with("constructDynamicValue")
                || n.starts_with("__thaw_call_selected_dynamic")),
        _ => false,
    }
}

/// Whether `name` is used in `rest` only as the first argument of a borrowing dynamic call or as the capture
/// of an immediately-invoked synchronous lambda, and nowhere else in the whole function (`root` also
/// covers reassignment, shadowing and escaping closures).
fn only_borrowed(name: &str, rest: &[HirStmt], root: &str) -> bool {
    let quoted = format!("{name:?}");
    let total = root.matches(&quoted).count();
    let cx = Cx {
        root: String::new(),
        counting: true,
        json_mode: false,
        next: Default::default(),
        allowed: Default::default(),
    };
    let mut copy = rest.to_vec();
    visit_stmts(&mut copy, &cx);
    let allowed = cx.allowed.borrow().get(name).copied().unwrap_or(0);
    // the declaring `Let` itself accounts for exactly one occurrence
    total == allowed + 1 && format!("{rest:?}").matches(&quoted).count() == allowed
}

fn release_stmt(name: &str) -> HirStmt {
    HirStmt::Expr(HirExpr::Call(
        Box::new(HirExpr::Var(RELEASE_LOCAL.into())),
        vec![HirExpr::Var(name.into())],
    ))
}

fn process_block(stmts: &mut Vec<HirStmt>, cx: &Cx) {
    visit_stmts(stmts, cx);
    if cx.counting {
        return;
    }
    // `await call();` as a statement drops its fresh result: bind and release it
    let mut index = 0;
    while index < stmts.len() {
        if matches!(
            &stmts[index],
            HirStmt::Expr(HirExpr::AwaitPromise(_, HirType::JsValue))
        ) {
            let n = cx.next.get();
            cx.next.set(n + 1);
            let name = format!("__thaw_discarded_await_{n}");
            let HirStmt::Expr(expr) = std::mem::replace(&mut stmts[index], HirStmt::Break) else {
                unreachable!()
            };
            stmts[index] = HirStmt::Let(name.clone(), HirType::JsValue, expr);
            stmts.insert(index + 1, release_stmt(&name));
            index += 1;
        }
        index += 1;
    }
    let mut releases = Vec::new();
    for (index, stmt) in stmts.iter().enumerate() {
        if let HirStmt::Let(name, HirType::JsValue, init) = stmt {
            if fresh_init(init) {
                let ok = only_borrowed(name, &stmts[index + 1..], &cx.root);
                if ok {
                    releases.push(name.clone());
                }
            }
        }
    }
    if releases.is_empty() {
        return;
    }
    match stmts.last() {
        Some(HirStmt::Expr(_) | HirStmt::Let(..) | HirStmt::While(..)) => {
            for name in &releases {
                stmts.push(release_stmt(name));
            }
        }
        Some(HirStmt::Return(value)) => {
            // release before the return only when its value does not read the local
            let value_debug = format!("{value:?}");
            let last = stmts.len() - 1;
            for name in releases.iter().rev() {
                if !value_debug.contains(&format!("{name:?}")) {
                    stmts.insert(last, release_stmt(name));
                }
            }
        }
        _ => {}
    }
}

fn visit_stmts(stmts: &mut [HirStmt], cx: &Cx) {
    for stmt in stmts {
        match stmt {
            HirStmt::Expr(expr) | HirStmt::Throw(expr) | HirStmt::Let(_, _, expr) => {
                visit_expr(expr, cx)
            }
            HirStmt::Return(Some(expr)) => visit_expr(expr, cx),
            HirStmt::If(condition, then_body, else_body) => {
                visit_expr(condition, cx);
                process_block(then_body, cx);
                process_block(else_body, cx);
            }
            HirStmt::While(condition, body) => {
                visit_expr(condition, cx);
                process_block(body, cx);
            }
            HirStmt::Finally(body, _) => process_block(body, cx),
            HirStmt::Try(body, _, catch_body, _) => {
                process_block(body, cx);
                process_block(catch_body, cx);
            }
            HirStmt::Return(None)
            | HirStmt::Break
            | HirStmt::Continue
            | HirStmt::BreakDepth(_)
            | HirStmt::ContinueDepth(_) => {}
        }
    }
}

/// The uses of a `Json` callback parameter that never keep its box pointer (they read it, or build a fresh
/// value / handle from it, or copy it into the argument array of a dynamic call that is consumed by the call).
fn allow_json_param_use(expr: &HirExpr, cx: &Cx) {
    let allow_var = |expr: &HirExpr| {
        if let HirExpr::Var(name) = expr {
            cx.allow(name);
        }
    };
    match expr {
        HirExpr::JsonAsNative(inner, HirType::JsValue)
        | HirExpr::JsonAsNumber(inner)
        | HirExpr::JsonAsBool(inner)
        | HirExpr::JsonGet(inner, _)
        | HirExpr::JsonIndex(inner, _) => allow_var(inner),
        HirExpr::Call(callee, args) => {
            // the arguments array of a dynamic call is consumed by the call; the `{ value }` wrapper that boxes
            // it as a `Json` array clones every element (`thaw_json_array_push_json`), it does not keep the box
            let consumes_array = match callee.as_ref() {
                HirExpr::Var(f) => {
                    if matches!(f.as_str(), "__thaw_json_is_nullish" | "__thaw_json_typeof") {
                        args.iter().for_each(allow_var);
                    }
                    f.starts_with("callDynamic") || f.starts_with("__thaw_call_selected_dynamic")
                }
                HirExpr::Lambda(_, params, _, _) => {
                    !params.is_empty()
                        && params
                            .iter()
                            .all(|p| p.name.starts_with("__thaw_json_wrap_value_"))
                }
                _ => false,
            };
            if consumes_array {
                for arg in args {
                    if let HirExpr::ArrayLit(elements) = arg {
                        elements.iter().for_each(allow_var);
                    }
                }
            }
        }
        _ => {}
    }
}

/// For each parameter of a registered callback closure (a hidden receiver included, as `false`), whether the
/// closure body provably never keeps the pointer of that `Json` parameter: every occurrence of its name is a
/// use `allow_json_param_use` accepts. Anything else (assignment, capture, store, return, a call argument, a
/// spread, an unknown expression) leaves it `false`, as does a closure whose body is not visible.
pub fn non_escaping_json_params(closure: &HirExpr) -> Vec<bool> {
    let mut inner = closure;
    while let HirExpr::TypedClosure(_, body) | HirExpr::NonArrowFunction(body) = inner {
        inner = body;
    }
    let HirExpr::Lambda(_, params, _, body) = inner else {
        return Vec::new();
    };
    let whole = format!("{closure:?}");
    params
        .iter()
        .map(|param| {
            // a `JsValue` receiver is only released early when no nested closure can hold its payload
            if param.ty == HirType::NonArrowReceiver(Box::new(HirType::JsValue)) {
                return !name_inside_nested_lambda(
                    &format!("{body:?}"),
                    &format!("{:?}", param.name),
                );
            }
            if param.ty != HirType::Json {
                return false;
            }
            let cx = Cx {
                root: String::new(),
                counting: true,
                json_mode: true,
                next: Default::default(),
                allowed: Default::default(),
            };
            let mut copy = body.as_ref().clone();
            visit_expr(&mut copy, &cx);
            let allowed = cx.allowed.borrow().get(&param.name).copied().unwrap_or(0);
            // the parameter declaration accounts for exactly one occurrence
            whole.matches(&format!("{:?}", param.name)).count() == allowed + 1
        })
        .collect()
}

/// Whether the quoted `name` occurs inside a `...Lambda(...)` of the Debug text `text` (a closure that may outlive
/// the call and hold what it captured). String literals are skipped so their parentheses do not count.
fn name_inside_nested_lambda(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let mut in_string = false;
    let mut starts = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' if in_string => index += 1,
            b'"' => in_string = !in_string,
            b'L' if !in_string && text[index..].starts_with("Lambda(") => starts.push(index),
            _ => {}
        }
        index += 1;
    }
    starts.into_iter().any(|start| {
        let mut depth = 0usize;
        let mut in_string = false;
        let mut end = text.len();
        let mut index = start;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' if in_string => index += 1,
                b'"' => in_string = !in_string,
                b'(' if !in_string => depth += 1,
                b')' if !in_string => {
                    depth -= 1;
                    if depth == 0 {
                        end = index;
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        text[start..end].contains(name)
    })
}

fn visit_expr(expr: &mut HirExpr, cx: &Cx) {
    if cx.json_mode {
        allow_json_param_use(expr, cx);
    }
    match expr {
        HirExpr::NonArrowThis { payload, .. } => visit_expr(payload, cx),
        HirExpr::NonArrowReceiverPack { value, .. } => visit_expr(value, cx),
        HirExpr::FfiCall(_, args) => {
            for arg in args {
                visit_expr(arg, cx);
            }
        }
        HirExpr::BinOp(_, left, right)
        | HirExpr::UnionMemberIsEqual(left, right, _, _)
        | HirExpr::UnionIsEqual(left, right, _)
        | HirExpr::Index(left, right)
        | HirExpr::TypedIndex(left, right, _)
        | HirExpr::ArraySetLen(left, right, _)
        | HirExpr::DynamicPropAccess(left, right, _, _)
        | HirExpr::JsonKey(left, right)
        | HirExpr::JsonDelete(left, right) => {
            visit_expr(left, cx);
            visit_expr(right, cx);
        }
        HirExpr::JsonSet(object, key, value, _, _) | HirExpr::JsonIndexSet(object, key, value) => {
            visit_expr(object, cx);
            visit_expr(key, cx);
            visit_expr(value, cx);
        }
        HirExpr::Conditional(test, consequent, alternate, _) => {
            visit_expr(test, cx);
            visit_expr(consequent, cx);
            visit_expr(alternate, cx);
        }
        HirExpr::EvalThen(first, second) => {
            visit_expr(first, cx);
            visit_expr(second, cx);
        }
        HirExpr::Call(callee, args) => {
            if let HirExpr::Var(f) = callee.as_ref() {
                if !cx.counting && args.len() == 3 && DYNAMIC_METHOD_CALLEES.contains(&f.as_str()) {
                    defer_object_field_releases(&mut args[2]);
                    defer_registration_releases(&mut args[2]);
                }
            }
            match callee.as_ref() {
                HirExpr::Var(f) if BORROWING_CALLEES.contains(&f.as_str()) => {
                    if let Some(HirExpr::Var(receiver)) = args.first() {
                        cx.allow(receiver);
                    }
                }
                HirExpr::Lambda(captures, _, ret, _) if !matches!(ret, HirType::Promise(_)) => {
                    for capture in captures {
                        cx.allow(&capture.name);
                    }
                }
                _ => {}
            }
            visit_expr(callee, cx);
            for arg in args {
                visit_expr(arg, cx);
            }
        }
        HirExpr::FunctionCallWithThis(callee, this_arg, args, _, _) => {
            visit_expr(callee, cx);
            visit_expr(this_arg, cx);
            for arg in args {
                visit_expr(arg, cx);
            }
        }
        HirExpr::FunctionBindThis(callee, this_arg, args, _, _) => {
            visit_expr(callee, cx);
            visit_expr(this_arg, cx);
            for arg in args {
                visit_expr(arg, cx);
            }
        }
        HirExpr::DynamicCall(signature, args) => {
            // the receiver of a typed method call is borrowed, as for the `callDynamicMethod` helpers
            if let (Some(HirExpr::Var(receiver)), Some(HirType::JsValue)) =
                (args.first(), signature.params.first())
            {
                if signature.symbol.starts_with("$method$") {
                    cx.allow(receiver);
                }
            }
            for arg in args {
                visit_expr(arg, cx);
            }
        }
        HirExpr::Await(inner)
        | HirExpr::AwaitPromise(inner, _)
        | HirExpr::PromiseAllArray(inner, _)
        | HirExpr::PromiseRaceArray(inner, _)
        | HirExpr::PromiseAnyArray(inner, _)
        | HirExpr::PromiseAllSettledArray(inner, _)
        | HirExpr::Assign(_, inner)
        | HirExpr::ArrayAlloc(inner, _)
        | HirExpr::ArrayLen(inner)
        | HirExpr::EnumReverseLookup(inner, _)
        | HirExpr::JsonAsNumber(inner)
        | HirExpr::JsonAsString(inner)
        | HirExpr::JsonAsBool(inner)
        | HirExpr::JsonAsNative(inner, _)
        | HirExpr::JsValueAsJson(inner)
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
        | HirExpr::NullishValue(inner, _)
        | HirExpr::UnionInject(inner, _, _)
        | HirExpr::UnionTag(inner, _)
        | HirExpr::UnionValue(inner, _, _) => visit_expr(inner, cx),
        HirExpr::RecursiveClosure(_, _, closure) => visit_expr(closure, cx),
        HirExpr::TypedClosure(_, closure) | HirExpr::NonArrowFunction(closure) => {
            visit_expr(closure, cx)
        }
        HirExpr::Lambda(_, _, _, body) => visit_expr(body, cx),
        HirExpr::PromiseNew(executor, _, _, _) | HirExpr::PromiseNewMixed(executor, _, _, _) => {
            visit_expr(executor, cx)
        }
        HirExpr::PromiseThen(source, callback, _, _, _, _) => {
            visit_expr(source, cx);
            visit_expr(callback, cx);
        }
        HirExpr::PromiseThenBoth(source, fulfilled, rejected, _, _, _, _) => {
            visit_expr(source, cx);
            if let Some(fulfilled) = fulfilled {
                visit_expr(fulfilled, cx);
            }
            visit_expr(rejected, cx);
        }
        HirExpr::PromiseFinally(source, callback, _, _) => {
            visit_expr(source, cx);
            visit_expr(callback, cx);
        }
        HirExpr::ThrowValue(error, fallback) => {
            visit_expr(error, cx);
            visit_expr(fallback, cx);
        }
        HirExpr::Block(stmts) => process_block(stmts, cx),
        HirExpr::ArrayLit(values)
        | HirExpr::ArrayConcat(values, _)
        | HirExpr::PromiseAll(values, _)
        | HirExpr::PromiseAllTuple(values, _)
        | HirExpr::PromiseRace(values, _)
        | HirExpr::PromiseAny(values, _)
        | HirExpr::PromiseAllSettled(values, _) => {
            for value in values {
                visit_expr(value, cx);
            }
        }
        HirExpr::IndexAssign(array, index, value) => {
            visit_expr(array, cx);
            visit_expr(index, cx);
            visit_expr(value, cx);
        }
        HirExpr::ObjectLit(fields) => {
            for (_, value) in fields {
                visit_expr(value, cx);
            }
        }
        HirExpr::JsonObjectLit(fields, _) => {
            for (_, value) in fields {
                visit_expr(value, cx);
            }
        }
        HirExpr::PropAccess(object, _, _) | HirExpr::JsonGet(object, _) => {
            visit_expr(object, cx);
        }
        HirExpr::PropAssign(object, _, _, value) | HirExpr::JsonIndex(object, value) => {
            visit_expr(object, cx);
            visit_expr(value, cx);
        }
        HirExpr::Lit(_)
        | HirExpr::OptionalNone(_)
        | HirExpr::NullableNone(_)
        | HirExpr::NullishNull(_)
        | HirExpr::NullishUndefined(_)
        | HirExpr::Var(_)
        | HirExpr::EnvVar(_)
        | HirExpr::ObjectAlloc(_)
        | HirExpr::ClassAlloc(_)
        | HirExpr::FunctionRef(..)
        | HirExpr::FunctionRefThis(..)
        | HirExpr::MethodRef(..)
        | HirExpr::PostfixUpdate(_, _) => {}
    }
}

/// Runs the pass over every function body and the module initializers (callbacks registered at top level).
pub fn release_jsvalue_locals(program: &mut HirProgram) {
    let cx_for = |root: String| Cx {
        root,
        counting: false,
        json_mode: false,
        next: Default::default(),
        allowed: Default::default(),
    };
    for function in &mut program.functions {
        let cx = cx_for(format!("{:?}", function.body));
        process_block(&mut function.body, &cx);
    }
    for step in &mut program.initializers {
        match step {
            HirInitStep::StoreGlobal(_, expr) => {
                let cx = cx_for(format!("{expr:?}"));
                visit_expr(expr, &cx);
            }
            HirInitStep::Statement(stmt) => {
                let cx = cx_for(format!("{stmt:?}"));
                visit_stmts(std::slice::from_mut(stmt), &cx);
            }
            _ => {}
        }
    }
    for global in &mut program.globals {
        let cx = cx_for(format!("{:?}", global.init));
        visit_expr(&mut global.init, &cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<HirExpr>) -> HirExpr {
        HirExpr::Call(Box::new(HirExpr::Var(name.into())), args)
    }

    fn program(body: Vec<HirStmt>) -> HirProgram {
        let mut program = HirProgram::default();
        program.functions.push(HirFunction {
            name: "main".into(),
            params: vec![],
            ret: HirType::Void,
            is_async: false,
            body,
        });
        program
    }

    fn fresh_let() -> HirStmt {
        HirStmt::Let(
            "r".into(),
            HirType::JsValue,
            call("callDynamicMethodHandle", vec![]),
        )
    }

    #[test]
    fn borrowed_only_local_is_released_at_block_end() {
        let use_r = HirStmt::Expr(call("callDynamicMethod", vec![HirExpr::Var("r".into())]));
        let mut p = program(vec![fresh_let(), use_r]);
        release_jsvalue_locals(&mut p);
        assert_eq!(p.functions[0].body.len(), 3);
        assert_eq!(p.functions[0].body[2], release_stmt("r"));
    }

    fn typed(symbol: &str, args: Vec<HirExpr>) -> HirExpr {
        let params = vec![HirType::JsValue; args.len()];
        HirExpr::DynamicCall(
            DynamicSignature {
                backend: DynamicBackend::ThawJs,
                symbol: symbol.into(),
                params,
                ret: HirType::JsValue,
            },
            args,
        )
    }

    #[test]
    fn typed_new_local_used_as_a_method_receiver_is_released() {
        let new = HirStmt::Let(
            "t".into(),
            HirType::JsValue,
            typed("$new$node:events::EventEmitter$arity0", vec![]),
        );
        let on = HirStmt::Expr(typed(
            "$method$node:events::EventEmitter$on$overload0$arity1",
            vec![HirExpr::Var("t".into())],
        ));
        let mut p = program(vec![new, on]);
        release_jsvalue_locals(&mut p);
        assert_eq!(p.functions[0].body.len(), 3);
        assert_eq!(p.functions[0].body[2], release_stmt("t"));
    }

    #[test]
    fn escaping_local_is_kept() {
        let escape = HirStmt::Expr(call("sink", vec![HirExpr::Var("r".into())]));
        let mut p = program(vec![fresh_let(), escape]);
        release_jsvalue_locals(&mut p);
        assert_eq!(p.functions[0].body.len(), 2);
    }

    #[test]
    fn local_read_by_the_return_value_is_kept() {
        let ret = HirStmt::Return(Some(call(
            "callDynamicMethod",
            vec![HirExpr::Var("r".into())],
        )));
        let mut p = program(vec![fresh_let(), ret]);
        release_jsvalue_locals(&mut p);
        assert_eq!(p.functions[0].body.len(), 2);
    }

    fn json_param(name: &str) -> HirParam {
        HirParam {
            name: name.into(),
            ty: HirType::Json,
        }
    }

    /// A callback `(chunk: Json) => { <stmts> }` as the native-callback registration sees it.
    fn callback(stmts: Vec<HirStmt>) -> HirExpr {
        HirExpr::Lambda(
            vec![],
            vec![json_param("chunk")],
            HirType::Void,
            Box::new(HirExpr::Block(stmts)),
        )
    }

    fn chunk() -> HirExpr {
        HirExpr::Var("chunk".into())
    }

    fn non_escaping(stmts: Vec<HirStmt>) -> bool {
        non_escaping_json_params(&callback(stmts)) == vec![true]
    }

    #[test]
    fn json_param_only_read_or_forwarded_is_non_escaping() {
        assert!(non_escaping(vec![]));
        // `cb(null, chunk)`
        assert!(non_escaping(vec![HirStmt::Expr(call(
            "callDynamicValueHandle",
            vec![
                HirExpr::JsonAsNative(Box::new(HirExpr::Var("cb".into())), HirType::JsValue),
                HirExpr::ArrayLit(vec![HirExpr::Lit(HirLit::Null), chunk()]),
            ],
        ))]));
        // `chunk.length`, `chunk == null`, `chunk as JsValue`
        assert!(non_escaping(vec![
            HirStmt::Expr(HirExpr::JsonGet(Box::new(chunk()), "length".into())),
            HirStmt::Expr(call("__thaw_json_is_nullish", vec![chunk()])),
            HirStmt::Expr(HirExpr::JsonAsNative(Box::new(chunk()), HirType::JsValue)),
        ]));
    }

    #[test]
    fn json_param_that_may_be_kept_is_escaping() {
        let global_store = HirStmt::Expr(HirExpr::Assign("g".into(), Box::new(chunk())));
        let local = HirStmt::Let("copy".into(), HirType::Json, chunk());
        let field = HirStmt::Expr(HirExpr::JsonSet(
            Box::new(HirExpr::Var("o".into())),
            Box::new(HirExpr::Lit(HirLit::Str("k".into()))),
            Box::new(chunk()),
            HirType::Json,
            true,
        ));
        let captured = HirStmt::Expr(HirExpr::Lambda(
            vec![json_param("chunk")],
            vec![],
            HirType::Json,
            Box::new(chunk()),
        ));
        let in_array = HirStmt::Let(
            "a".into(),
            HirType::Array(Box::new(HirType::Json)),
            HirExpr::ArrayLit(vec![chunk()]),
        );
        let returned = HirStmt::Return(Some(chunk()));
        let passed = HirStmt::Expr(call("sink", vec![chunk()]));
        let spread = HirStmt::Expr(HirExpr::ArrayConcat(vec![chunk()], HirType::Json));
        let awaited = HirStmt::Expr(HirExpr::Await(Box::new(chunk())));
        // an argument array that is not consumed by a dynamic call keeps the element
        let array_to_other_call =
            HirStmt::Expr(call("sink", vec![HirExpr::ArrayLit(vec![chunk()])]));
        for (name, stmt) in [
            ("assigned to a global", global_store),
            ("assigned to a local", local),
            ("stored into an object", field),
            ("captured by a closure", captured),
            ("stored into an array", in_array),
            ("returned", returned),
            ("passed to a non-callee call", passed),
            ("spread", spread),
            ("awaited", awaited),
            ("array handed to another call", array_to_other_call),
        ] {
            assert!(!non_escaping(vec![stmt]), "{name} must count as escaping");
        }
        // one escaping use among allowed ones still escapes
        assert!(!non_escaping(vec![
            HirStmt::Expr(HirExpr::JsonGet(Box::new(chunk()), "length".into())),
            HirStmt::Return(Some(chunk())),
        ]));
        // a closure the body is not visible for is escaping
        assert!(non_escaping_json_params(&HirExpr::Var("f".into())).is_empty());
    }

    #[test]
    fn json_param_after_the_hidden_receiver_keeps_its_position() {
        let lambda = HirExpr::Lambda(
            vec![],
            vec![
                HirParam {
                    name: "this".into(),
                    ty: HirType::NonArrowReceiver(Box::new(HirType::JsValue)),
                },
                json_param("chunk"),
            ],
            HirType::Void,
            Box::new(HirExpr::Block(vec![])),
        );
        assert_eq!(non_escaping_json_params(&lambda), vec![true, true]);
    }

    #[test]
    fn receiver_captured_by_a_nested_closure_is_kept() {
        let receiver = || HirParam {
            name: "this".into(),
            ty: HirType::NonArrowReceiver(Box::new(HirType::JsValue)),
        };
        let nested = HirExpr::Lambda(
            vec![],
            vec![],
            HirType::Void,
            Box::new(HirExpr::Block(vec![HirStmt::Expr(HirExpr::Var(
                "this".into(),
            ))])),
        );
        let lambda = HirExpr::Lambda(
            vec![],
            vec![receiver()],
            HirType::Void,
            Box::new(HirExpr::Block(vec![HirStmt::Expr(call(
                "setTimeout",
                vec![nested],
            ))])),
        );
        assert_eq!(non_escaping_json_params(&lambda), vec![false]);
        // a use outside any closure, with a string literal holding parentheses, does not count as captured
        let plain = HirExpr::Lambda(
            vec![],
            vec![receiver()],
            HirType::Void,
            Box::new(HirExpr::Block(vec![
                HirStmt::Expr(call(
                    "f",
                    vec![HirExpr::Lit(HirLit::Str("Lambda(\"this\")".into()))],
                )),
                HirStmt::Expr(HirExpr::Var("this".into())),
            ])),
        );
        assert_eq!(non_escaping_json_params(&plain), vec![true]);
    }
}
