// One native function per distinct compiler-generated lambda.
//
// The HIR lowering wraps values in small lambdas at every use site (`__thaw_json_wrap_value_N`
// round-trips, dynamic accessor views, ...). Copies differ only in the numeric suffix of their
// locally bound `__thaw_*_N` names, yet each one used to become its own LLVM function, which made
// LLVM time scale with the number of use sites. `lambda_dedupe_key` is a canonical text of the
// lambda; `compile_lambda_closure` compiles a body once per key and points later closures at it.

/// Names bound by the lambda itself (a `HirParam` or the name of a `Let`) that end in a lowering
/// counter, in order of first appearance. Only these may be renamed: a global such as
/// `__thaw_lazy_module_1000000` is never bound inside a lambda, so it keeps its identity.
fn lambda_bound_counter_names(text: &str) -> Vec<&str> {
    let mut found: Vec<&str> = Vec::new();
    // `name: "x"` is a parameter, `Let("x"` a local, and `], "x", [` the catch binding of a
    // `Try(body, "x", handler, ..)`. Data strings are always wrapped (`Lit(Str("..."))`).
    for marker in ["name: \"", "Let(\"", "], \""] {
        let mut from = 0;
        while let Some(at) = text[from..].find(marker) {
            let start = from + at + marker.len();
            let Some(len) = text[start..].find('"') else { break };
            let name = &text[start..start + len];
            from = start + len;
            if marker == "], \"" && !text[from..].starts_with("\", [") {
                continue;
            }
            let counter = name
                .rsplit_once('_')
                .is_some_and(|(stem, digits)| {
                    stem.starts_with("__thaw_")
                        && !digits.is_empty()
                        && digits.bytes().all(|b| b.is_ascii_digit())
                });
            if counter && !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

/// Renames each bound counter name to its position in order of first textual appearance, so two
/// lambdas that differ only in binding counters get the same text.
fn canonical_lambda_text(text: &str) -> String {
    let bound = lambda_bound_counter_names(text);
    if bound.is_empty() {
        return text.to_string();
    }
    // Order by first appearance of the identifier token in the text.
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut order: Vec<(usize, &str)> = Vec::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while let Some(at) = text[index..].find("__thaw_") {
        let start = index + at;
        let mut end = start;
        while end < bytes.len() && is_ident(bytes[end]) {
            end += 1;
        }
        let token = &text[start..end];
        if bound.contains(&token) && !order.iter().any(|(_, seen)| *seen == token) {
            order.push((start, token));
        }
        index = end.max(start + 1);
    }
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(at) = text[index..].find("__thaw_") {
        let start = index + at;
        out.push_str(&text[index..start]);
        let mut end = start;
        while end < bytes.len() && is_ident(bytes[end]) {
            end += 1;
        }
        let token = &text[start..end];
        match order.iter().position(|(_, seen)| *seen == token) {
            Some(ordinal) => {
                let stem = token.rsplit_once('_').map_or(token, |(stem, _)| stem);
                out.push_str(&format!("{stem}_#{ordinal}"));
            }
            None => out.push_str(token),
        }
        index = end.max(start + 1);
    }
    out.push_str(&text[index..]);
    out
}

impl<'ctx> HirCompiler<'ctx> {
    /// `None` for lambdas that must stay distinct (the source's own functions carry a stack-frame mark).
    fn lambda_dedupe_key(
        &self,
        captures: &[HirParam],
        params: &[HirParam],
        ret: &HirType,
        body: &HirExpr,
    ) -> Option<String> {
        if user_function_mark(body).is_some() {
            return None;
        }
        // The body is compiled against these cell kinds, so they are part of the identity.
        let cells: Vec<(bool, bool)> = captures
            .iter()
            .map(|capture| {
                let cell = self.variables.get(&capture.name).map(|(cell, _)| *cell);
                (
                    self.arena_variables.contains(&capture.name),
                    cell.is_some_and(|cell| self.async_frame_cells.contains(&cell)),
                )
            })
            .collect();
        Some(canonical_lambda_text(&format!("{captures:?}|{params:?}|{ret:?}|{body:?}|{cells:?}")))
    }
}

#[cfg(test)]
mod lambda_dedupe_tests {
    use super::*;

    #[test]
    fn copies_differing_only_in_binding_counters_share_a_canonical_text() {
        let a = r#"HirParam { name: "__thaw_json_wrap_value_2", ty: Str } Let("__thaw_json_wrap_obj_3", Json) Var("__thaw_json_wrap_obj_3") Var("__thaw_json_wrap_value_2")"#;
        let b = r#"HirParam { name: "__thaw_json_wrap_value_9", ty: Str } Let("__thaw_json_wrap_obj_10", Json) Var("__thaw_json_wrap_obj_10") Var("__thaw_json_wrap_value_9")"#;
        assert_eq!(canonical_lambda_text(a), canonical_lambda_text(b));
    }

    fn wrapper(counter: usize, constant: f64) -> HirExpr {
        let value = format!("__thaw_json_wrap_value_{counter}");
        let object = format!("__thaw_json_wrap_obj_{}", counter + 1);
        HirExpr::Lambda(
            Vec::new(),
            vec![HirParam { name: value.clone(), ty: HirType::Str }],
            HirType::Json,
            Box::new(HirExpr::Block(vec![
                HirStmt::Let(
                    object.clone(),
                    HirType::Json,
                    HirExpr::JsonObjectLit(Vec::new(), HirType::Json),
                ),
                HirStmt::Expr(HirExpr::JsonSet(
                    Box::new(HirExpr::Var(object.clone())),
                    Box::new(HirExpr::Lit(HirLit::F64(constant))),
                    Box::new(HirExpr::Var(value)),
                    HirType::Str,
                    true,
                )),
                HirStmt::Return(Some(HirExpr::Var(object))),
            ])),
        )
    }

    fn key_of(compiler: &HirCompiler, lambda: &HirExpr) -> Option<String> {
        let HirExpr::Lambda(captures, params, ret, body) = lambda else { unreachable!() };
        compiler.lambda_dedupe_key(captures, params, ret, body)
    }

    #[test]
    fn keys_merge_counter_only_copies_but_never_bodies_that_differ_in_a_constant() {
        let context = Context::create();
        let compiler = HirCompiler::new(&context, "lambda_dedupe_keys");
        let first = key_of(&compiler, &wrapper(2, 127.0)).unwrap();
        // same shape, other counters: one function serves both
        assert_eq!(first, key_of(&compiler, &wrapper(40, 127.0)).unwrap());
        // same look, one constant differs: must stay two functions
        assert_ne!(first, key_of(&compiler, &wrapper(2, 129.0)).unwrap());
    }

    #[test]
    fn distinct_bindings_and_free_globals_stay_distinct() {
        // two different locals vs one local used twice
        let two = r#"Let("__thaw_x_1", Json) Let("__thaw_x_2", Json) Var("__thaw_x_1") Var("__thaw_x_2")"#;
        let one = r#"Let("__thaw_x_1", Json) Let("__thaw_x_2", Json) Var("__thaw_x_1") Var("__thaw_x_1")"#;
        assert_ne!(canonical_lambda_text(two), canonical_lambda_text(one));
        // a global that is not bound in the lambda is never renamed
        let g1 = r#"Let("__thaw_x_1", Json) Var("__thaw_lazy_module_1000000")"#;
        let g2 = r#"Let("__thaw_x_1", Json) Var("__thaw_lazy_module_1000001")"#;
        assert_ne!(canonical_lambda_text(g1), canonical_lambda_text(g2));
    }
}
