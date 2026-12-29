// Implicit-any (JS entries): an unannotated initializer that says nothing about later values is `any`.

/// Unannotated initializers whose first value says nothing about the later ones: `[]` is an
/// `any[]`, and a `let`/`var` starting as `null`/`undefined` is `any` (a later assignment widens it).
fn implicit_any_initializer_type(name: &str, kind: VarDeclKind, init: &Expr) -> Option<HirType> {
    if !implicit_any() {
        return None;
    }
    // `let data = [..]; data = data.join()`: a variable that changes kind is `any`.
    if kind != VarDeclKind::Const && RETYPED.with(|names| names.borrow().contains(name)) {
        return Some(HirType::Json);
    }
    match init {
        // `const r = await fetch(url)`: the realm's `Response`, a live handle (`r.status`, `await r.json()`).
        Expr::Await(awaited)
            if matches!(awaited.arg.as_ref(), Expr::Call(call)
                if matches!(&call.callee, swc_ecma_ast::Callee::Expr(callee)
                    if matches!(callee.as_ref(), Expr::Ident(name) if name.sym.as_ref() == "fetch"))) =>
        {
            Some(HirType::JsValue)
        }
        Expr::Array(array) if array.elems.is_empty() => Some(HirType::Array(Box::new(HirType::Json))),
        Expr::Lit(Lit::Null(_)) if kind != VarDeclKind::Const => Some(HirType::Json),
        Expr::Ident(ident) if kind != VarDeclKind::Const && ident.sym.as_ref() == "undefined" => {
            Some(HirType::Json)
        }
        _ => None,
    }
}
