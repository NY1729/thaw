//! Early errors the parser does not report, found by walking the parsed tree: `delete` of a private reference,
//! `super()` in a class field initializer or static block, and duplicate parameter names where they are forbidden
//! (methods, and any function with a non-simple parameter list).

use swc_common::Span;
use swc_ecma_ast::*;
use swc_ecma_visit::{Visit, VisitWith};

/// The first early error in `module`, as `(span, message)`.
pub fn first_error(module: &Module, script: bool) -> Option<(Span, String)> {
    let mut v = Early {
        err: None,
        bodies: Default::default(),
    };
    // the top level: var-scoped functions in a script, lexical ones in a module
    let stmts: Vec<Stmt> = module
        .body
        .iter()
        .filter_map(|i| match i {
            ModuleItem::Stmt(s) => Some(s.clone()),
            ModuleItem::ModuleDecl(_) => None,
        })
        .collect();
    v.scope(module.span, &stmts, script, &[]);
    module.visit_with(&mut v);
    v.err
}

struct Early {
    err: Option<(Span, String)>,
    /// spans of function-like bodies: their `BlockStmt` is a function scope, checked with the parameters
    bodies: std::collections::HashSet<Span>,
}

impl Early {
    fn fail(&mut self, span: Span, msg: &str) {
        if self.err.is_none() {
            self.err = Some((span, msg.to_string()));
        }
    }
}

fn pat_names(p: &Pat, out: &mut Vec<String>) {
    match p {
        Pat::Ident(i) => out.push(i.id.sym.to_string()),
        Pat::Array(a) => a.elems.iter().flatten().for_each(|e| pat_names(e, out)),
        Pat::Rest(r) => pat_names(&r.arg, out),
        Pat::Assign(a) => pat_names(&a.left, out),
        Pat::Object(o) => {
            for prop in &o.props {
                match prop {
                    ObjectPatProp::KeyValue(kv) => pat_names(&kv.value, out),
                    ObjectPatProp::Assign(a) => out.push(a.key.id.sym.to_string()),
                    ObjectPatProp::Rest(r) => pat_names(&r.arg, out),
                }
            }
        }
        _ => {}
    }
}

fn simple(p: &Pat) -> bool {
    matches!(p, Pat::Ident(_))
}

fn has_duplicate(pats: &[&Pat]) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    for p in pats {
        pat_names(p, &mut names);
    }
    names.into_iter().any(|n| !seen.insert(n))
}

/// A private reference: `a.#x`, also through parentheses and optional chains.
fn is_private_reference(e: &Expr) -> bool {
    match e {
        Expr::Paren(p) => is_private_reference(&p.expr),
        Expr::Member(m) => matches!(m.prop, MemberProp::PrivateName(_)),
        Expr::OptChain(o) => match &*o.base {
            OptChainBase::Member(m) => matches!(m.prop, MemberProp::PrivateName(_)),
            OptChainBase::Call(_) => false,
        },
        _ => false,
    }
}

/// Whether `super(...)` appears outside every nested non-arrow function and class.
fn contains_super_call<N: VisitWith<SuperFind>>(n: &N) -> bool {
    let mut f = SuperFind(false);
    n.visit_with(&mut f);
    f.0
}

struct SuperFind(bool);
impl Visit for SuperFind {
    fn visit_call_expr(&mut self, c: &CallExpr) {
        if matches!(c.callee, Callee::Super(_)) {
            self.0 = true;
        }
        c.visit_children_with(self);
    }
    fn visit_function(&mut self, _: &Function) {}
    fn visit_class(&mut self, _: &Class) {}
}

impl Visit for Early {
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete && is_private_reference(&u.arg) {
            self.fail(u.span, "Private fields can not be deleted");
        }
        u.visit_children_with(self);
    }

    fn visit_class_prop(&mut self, p: &ClassProp) {
        if p.value.as_deref().is_some_and(contains_super_call) {
            self.fail(p.span, "'super' keyword unexpected here");
        }
        p.visit_children_with(self);
    }

    fn visit_private_prop(&mut self, p: &PrivateProp) {
        if p.value.as_deref().is_some_and(contains_super_call) {
            self.fail(p.span, "'super' keyword unexpected here");
        }
        p.visit_children_with(self);
    }

    fn visit_class_method(&mut self, m: &ClassMethod) {
        self.method_params(&m.function.params, m.function.span);
        m.visit_children_with(self);
    }

    fn visit_private_method(&mut self, m: &PrivateMethod) {
        self.method_params(&m.function.params, m.function.span);
        m.visit_children_with(self);
    }

    fn visit_method_prop(&mut self, m: &MethodProp) {
        self.method_params(&m.function.params, m.function.span);
        m.visit_children_with(self);
    }

    fn visit_block_stmt(&mut self, b: &BlockStmt) {
        if !self.bodies.contains(&b.span) {
            self.scope(b.span, &b.stmts, false, &[]);
        }
        b.visit_children_with(self);
    }

    fn visit_static_block(&mut self, b: &StaticBlock) {
        if contains_super_call(&b.body) {
            self.fail(b.span, "'super' keyword unexpected here");
        }
        self.scope(b.body.span, &b.body.stmts, true, &[]);
        self.bodies.insert(b.body.span);
        b.visit_children_with(self);
    }

    fn visit_constructor(&mut self, c: &Constructor) {
        if let Some(body) = &c.body {
            self.bodies.insert(body.span);
            let mut names = Vec::new();
            for p in &c.params {
                if let ParamOrTsParamProp::Param(p) = p {
                    pat_names(&p.pat, &mut names);
                }
            }
            self.scope(body.span, &body.stmts, true, &names);
        }
        c.visit_children_with(self);
    }

    fn visit_switch_stmt(&mut self, s: &SwitchStmt) {
        let all: Vec<Stmt> = s
            .cases
            .iter()
            .flat_map(|c| c.cons.iter().cloned())
            .collect();
        self.scope(s.span, &all, false, &[]);
        s.visit_children_with(self);
    }

    fn visit_function(&mut self, f: &Function) {
        if let Some(body) = &f.body {
            self.bodies.insert(body.span);
            let mut names = Vec::new();
            f.params.iter().for_each(|p| pat_names(&p.pat, &mut names));
            self.scope(body.span, &body.stmts, true, &names);
        }
        let pats: Vec<&Pat> = f.params.iter().map(|p| &p.pat).collect();
        if pats.iter().any(|p| !simple(p)) && has_duplicate(&pats) {
            self.fail(
                f.span,
                "Duplicate parameter name not allowed in this context",
            );
        }
        f.visit_children_with(self);
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        if let ArrowFunctionBody::FunctionBody(body) = &*a.body {
            self.bodies.insert(body.span);
            let mut names = Vec::new();
            a.params.iter().for_each(|p| pat_names(p, &mut names));
            self.scope(body.span, &body.stmts, true, &names);
        }
        let pats: Vec<&Pat> = a.params.iter().collect();
        if has_duplicate(&pats) {
            self.fail(
                a.span,
                "Duplicate parameter name not allowed in this context",
            );
        }
        a.visit_children_with(self);
    }
}

impl Early {
    /// Methods never allow duplicate parameter names.
    fn method_params(&mut self, params: &[Param], span: Span) {
        let pats: Vec<&Pat> = params.iter().map(|p| &p.pat).collect();
        if has_duplicate(&pats) {
            self.fail(span, "Duplicate parameter name not allowed in this context");
        }
    }
}

// ---- redeclarations in one scope ----

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// let / const / class, or a function-like declaration that is lexical in a block
    Lexical,
    /// a plain `function f() {}` in a block: a sloppy-mode duplicate of another plain function is allowed
    PlainFn,
}

fn lexical_of(s: &Stmt, top: bool, out: &mut Vec<(String, Kind)>) {
    let Stmt::Decl(d) = s else { return };
    match d {
        Decl::Class(c) => out.push((c.ident.sym.to_string(), Kind::Lexical)),
        Decl::Var(v) if v.kind != VarDeclKind::Var => {
            let mut names = Vec::new();
            v.decls.iter().for_each(|d| pat_names(&d.name, &mut names));
            out.extend(names.into_iter().map(|n| (n, Kind::Lexical)));
        }
        // at a function / script top level a function declaration is var-scoped
        Decl::Fn(f) if !top => {
            let plain = !f.function.is_async && !f.function.is_generator;
            out.push((
                f.ident.sym.to_string(),
                if plain { Kind::PlainFn } else { Kind::Lexical },
            ));
        }
        _ => {}
    }
}

#[derive(Default)]
struct VarNames(Vec<String>);
impl Visit for VarNames {
    fn visit_var_decl(&mut self, v: &VarDecl) {
        if v.kind == VarDeclKind::Var {
            v.decls.iter().for_each(|d| pat_names(&d.name, &mut self.0));
        }
        v.visit_children_with(self);
    }
    fn visit_function(&mut self, _: &Function) {}
    fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}
    fn visit_class(&mut self, _: &Class) {}
}

/// The redeclaration error of a statement list, if any. `top`: a function or script body (functions are var-scoped);
/// `params`: the names the list's function binds.
fn redeclaration(stmts: &[Stmt], top: bool, params: &[String]) -> Option<String> {
    let mut lex = Vec::new();
    for s in stmts {
        lexical_of(s, top, &mut lex);
    }
    let mut seen: std::collections::HashMap<&str, Kind> = std::collections::HashMap::new();
    for (n, k) in &lex {
        if let Some(prev) = seen.insert(n.as_str(), *k) {
            if !(prev == Kind::PlainFn && *k == Kind::PlainFn) {
                return Some(format!("Identifier '{n}' has already been declared"));
            }
        }
    }
    let mut vars = VarNames::default();
    for s in stmts {
        s.visit_with(&mut vars);
        // at a top level a function declaration is a var name
        if top {
            if let Stmt::Decl(Decl::Fn(f)) = s {
                vars.0.push(f.ident.sym.to_string());
            }
        }
    }
    for v in &vars.0 {
        if seen.contains_key(v.as_str()) {
            return Some(format!("Identifier '{v}' has already been declared"));
        }
    }
    if top {
        for p in params {
            if seen.contains_key(p.as_str()) {
                return Some(format!("Identifier '{p}' has already been declared"));
            }
        }
    }
    None
}

impl Early {
    fn scope(&mut self, span: Span, stmts: &[Stmt], top: bool, params: &[String]) {
        if let Some(msg) = redeclaration(stmts, top, params) {
            self.fail(span, &msg);
        }
    }
}
