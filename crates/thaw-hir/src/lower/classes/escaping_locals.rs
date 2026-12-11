// A class declared inside a function whose value escapes (`return L`, `[L]`, `const k = L`, `f(L)`).
//
// A local class that captures nothing is hoisted to module level and shared by every evaluation of its function, and
// its class value has no per-evaluation token: two calls of `mk()` give `a === b`, and a value constructed from the
// JavaScript side of the class value (`new a("x")`) loses the methods of a class that extends another one. A class that
// captures a local of its function takes the capturing path (`capture_lift.rs`): a fresh token per evaluation and a
// working class value. So such a class is made a capturing one: a private field initialised from a constant local to
// the declaration (`#thaw_class_site`), which is never observable.
//
// A local class used only as `new L(..)`, `x instanceof L`, `L.member` or `extends L` never escapes and stays as it was.
//
// This file is `include!`d into `lower.rs` after `mixins.rs`; the pass runs before class lifting.

#[derive(Default)]
struct LocalClassNames {
    depth: usize,
    counts: HashMap<String, usize>,
}

impl Visit for LocalClassNames {
    fn visit_function(&mut self, function: &swc_ecma_ast::Function) {
        self.depth += 1;
        function.visit_children_with(self);
        self.depth -= 1;
    }

    fn visit_arrow_expr(&mut self, arrow: &swc_ecma_ast::ArrowExpr) {
        self.depth += 1;
        arrow.visit_children_with(self);
        self.depth -= 1;
    }

    fn visit_class_decl(&mut self, declaration: &ClassDecl) {
        if self.depth > 0 {
            *self.counts.entry(declaration.ident.sym.to_string()).or_default() += 1;
        }
        declaration.class.visit_with(self);
    }
}

/// Names (among `locals`) read as a value anywhere but as a constructed, tested or accessed class.
struct EscapingClassNames<'a> {
    locals: &'a HashSet<String>,
    escaping: HashSet<String>,
}

impl Visit for EscapingClassNames<'_> {
    fn visit_expr(&mut self, expression: &Expr) {
        if let Expr::Ident(ident) = expression {
            if self.locals.contains(ident.sym.as_ref()) {
                self.escaping.insert(ident.sym.to_string());
            }
        }
        expression.visit_children_with(self);
    }

    fn visit_new_expr(&mut self, construction: &swc_ecma_ast::NewExpr) {
        if !matches!(peel_parens(&construction.callee), Expr::Ident(ident) if self.locals.contains(ident.sym.as_ref())) {
            construction.callee.visit_with(self);
        }
        if let Some(arguments) = &construction.args {
            for argument in arguments {
                argument.visit_with(self);
            }
        }
    }

    fn visit_bin_expr(&mut self, binary: &swc_ecma_ast::BinExpr) {
        binary.left.visit_with(self);
        let tested = binary.op == swc_ecma_ast::BinaryOp::InstanceOf
            && matches!(peel_parens(&binary.right), Expr::Ident(ident) if self.locals.contains(ident.sym.as_ref()));
        if !tested {
            binary.right.visit_with(self);
        }
    }

    fn visit_member_expr(&mut self, member: &swc_ecma_ast::MemberExpr) {
        if !matches!(member.obj.as_ref(), Expr::Ident(ident) if self.locals.contains(ident.sym.as_ref())) {
            member.obj.visit_with(self);
        }
        member.prop.visit_with(self);
    }

    fn visit_class(&mut self, class: &swc_ecma_ast::Class) {
        // `extends L` consumes L's layout, not its value
        for member in &class.body {
            member.visit_with(self);
        }
    }
}

struct SiteInserter<'a> {
    escaping: &'a HashSet<String>,
    next: usize,
}

impl VisitMut for SiteInserter<'_> {
    fn visit_mut_stmts(&mut self, statements: &mut Vec<Stmt>) {
        statements.visit_mut_children_with(self);
        let mut rewritten = Vec::with_capacity(statements.len());
        for mut statement in std::mem::take(statements) {
            if let Stmt::Decl(Decl::Class(declaration)) = &mut statement {
                if self.escaping.contains(declaration.ident.sym.as_ref()) {
                    let site = format!("__thaw_class_site_{}", self.next);
                    self.next += 1;
                    rewritten.push(capture_snippet_stmt(&format!("const {site} = {};", self.next)));
                    declaration
                        .class
                        .body
                        .push(capture_snippet_member(&format!("#thaw_class_site: number = {site};")));
                }
            }
            rewritten.push(statement);
        }
        *statements = rewritten;
    }
}

fn force_capture_of_escaping_local_classes(module: &Module) -> Module {
    let mut names = LocalClassNames::default();
    module.visit_with(&mut names);
    let locals: HashSet<String> = names
        .counts
        .into_iter()
        .filter(|(_, count)| *count == 1)
        .map(|(name, _)| name)
        .collect();
    if locals.is_empty() {
        return module.clone();
    }
    let mut scan = EscapingClassNames { locals: &locals, escaping: HashSet::new() };
    module.visit_with(&mut scan);
    if scan.escaping.is_empty() {
        return module.clone();
    }
    let mut result = module.clone();
    result.visit_mut_with(&mut SiteInserter { escaping: &scan.escaping, next: 0 });
    result
}
