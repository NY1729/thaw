// Implicit-any (JS entries) fallbacks: a type inference could not resolve is `Json`, never an error.

/// Record the names `module` uses in ways only an array supports, not a fixed-arity tuple.
fn collect_used_as_array(module: &Module) {
    #[derive(Default)]
    struct Uses(
        std::collections::HashSet<String>,
        // name, syntactic kind of an initializer or assigned value
        Vec<(String, char)>,
    );
    impl Visit for Uses {
        fn visit_var_declarator(&mut self, declarator: &swc_ecma_ast::VarDeclarator) {
            if let (Pat::Ident(binding), Some(init)) = (&declarator.name, &declarator.init) {
                if let Some(kind) = literal_kind(init) {
                    self.1.push((binding.id.sym.to_string(), kind));
                }
            }
            declarator.visit_children_with(self);
        }
        fn visit_assign_expr(&mut self, assign: &swc_ecma_ast::AssignExpr) {
            if let (swc_ecma_ast::AssignOp::Assign, swc_ecma_ast::AssignTarget::Simple(swc_ecma_ast::SimpleAssignTarget::Ident(target))) =
                (assign.op, &assign.left)
            {
                if let Some(kind) = literal_kind(&assign.right) {
                    self.1.push((target.id.sym.to_string(), kind));
                }
            }
            assign.visit_children_with(self);
        }
        fn visit_for_of_stmt(&mut self, statement: &swc_ecma_ast::ForOfStmt) {
            if let Expr::Ident(source) = statement.right.as_ref() {
                self.0.insert(source.sym.to_string());
            }
            statement.visit_children_with(self);
        }
        fn visit_call_expr(&mut self, call: &swc_ecma_ast::CallExpr) {
            if let swc_ecma_ast::Callee::Expr(callee) = &call.callee {
                if let Expr::Member(member) = callee.as_ref() {
                    if let (Expr::Ident(receiver), swc_ecma_ast::MemberProp::Ident(method)) =
                        (member.obj.as_ref(), &member.prop)
                    {
                        if matches!(
                            method.sym.as_ref(),
                            "push" | "pop" | "shift" | "unshift" | "splice" | "slice" | "sort"
                                | "reverse" | "fill" | "copyWithin" | "toReversed"
                        ) {
                            self.0.insert(receiver.sym.to_string());
                        }
                    }
                }
            }
            call.visit_children_with(self);
        }
    }
    let mut uses = Uses::default();
    if implicit_any() {
        module.visit_with(&mut uses);
    }
    USED_AS_ARRAY.with(|names| *names.borrow_mut() = uses.0);
    // ponytail: matched by name across scopes, so a same-named variable elsewhere also becomes `any`.
    let mut kinds = std::collections::HashMap::new();
    let retyped = uses.1.into_iter()
        .filter(|(name, kind)| *kinds.entry(name.clone()).or_insert(*kind) != *kind)
        .map(|(name, _)| name)
        .collect();
    RETYPED.with(|names| *names.borrow_mut() = if implicit_any() { retyped } else { Default::default() });
}

/// What a value evidently is, without inference: array, string, number or boolean.
fn literal_kind(expr: &Expr) -> Option<char> {
    match expr {
        Expr::Array(_) => Some('a'),
        Expr::Tpl(_) | Expr::Lit(Lit::Str(_)) => Some('s'),
        Expr::Lit(Lit::Num(_)) => Some('n'),
        Expr::Lit(Lit::Bool(_)) => Some('b'),
        Expr::Call(call) => match &call.callee {
            swc_ecma_ast::Callee::Expr(callee) => match callee.as_ref() {
                Expr::Member(member) => match &member.prop {
                    swc_ecma_ast::MemberProp::Ident(method) if matches!(method.sym.as_ref(), "join" | "toString") => Some('s'),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// A mixed literal (`[buffer, 0, 2]`) bound to a name that is then iterated or mutated is `any[]`:
/// `inferred` is what the literal would otherwise be.
fn mixed_literal_array_type(name: &str, init: &Expr, inferred: Option<HirType>) -> Option<HirType> {
    (matches!(init, Expr::Array(_))
        && matches!(inferred, Some(HirType::Tuple(_)))
        && USED_AS_ARRAY.with(|names| names.borrow().contains(name)))
    .then(|| HirType::Array(Box::new(HirType::Json)))
}

/// Replace every `Dynamic` left in `ty` after the call-site fixpoint with `Json`.
fn dynamic_to_json(ty: &HirType) -> HirType {
    let b = |t: &HirType| Box::new(dynamic_to_json(t));
    match ty {
        HirType::Dynamic => HirType::Json,
        HirType::Promise(t) => HirType::Promise(b(t)),
        HirType::Array(t) => HirType::Array(b(t)),
        HirType::Optional(t) => HirType::Optional(b(t)),
        HirType::Nullable(t) => HirType::Nullable(b(t)),
        HirType::Nullish(t) => HirType::Nullish(b(t)),
        HirType::Tuple(ts) => HirType::Tuple(ts.iter().map(dynamic_to_json).collect()),
        HirType::Union(ts) => HirType::Union(ts.iter().map(dynamic_to_json).collect()),
        HirType::Object(fields) => HirType::Object(
            fields.iter().map(|(n, t)| (n.clone(), dynamic_to_json(t))).collect(),
        ),
        HirType::Function(ps, r) => {
            HirType::Function(ps.iter().map(dynamic_to_json).collect(), b(r))
        }
        other => other.clone(),
    }
}
