//! Early errors the parser does not report, found by walking the parsed tree: `delete` of a private reference,
//! `super()` in a class field initializer or static block, and duplicate parameter names where they are forbidden
//! (methods, and any function with a non-simple parameter list).

use swc_common::Span;
use swc_ecma_ast::*;
use swc_ecma_visit::{Visit, VisitWith};

/// The first early error in `module`, as `(span, message)`.
pub fn first_error(module: &Module, script: bool) -> Option<(Span, String)> {
    analyze(module, script).error
}

/// What one walk over a module finds: the first early error, and the two facts the eval entry also needs.
pub struct Analysis {
    pub error: Option<(Span, String)>,
    /// `super(...)` outside every nested non-arrow function and class
    pub super_call: bool,
    /// `import.meta` anywhere
    pub import_meta: bool,
}

/// The early-error pass, `super()` and `import.meta` detection in a single walk (each separate walk costs a
/// fraction of the parse time).
pub fn analyze(module: &Module, script: bool) -> Analysis {
    let mut v = Early {
        err: None,
        bodies: Default::default(),
        depth: 0,
        super_call: false,
        import_meta: false,
        strict: !script
            || stmts_strict(module.body.iter().filter_map(|i| match i {
                ModuleItem::Stmt(s) => Some(s),
                ModuleItem::ModuleDecl(_) => None,
            })),
    };
    // the top level: var-scoped functions in a script, lexical ones in a module
    let stmts: Vec<&Stmt> = module
        .body
        .iter()
        .filter_map(|i| match i {
            ModuleItem::Stmt(s) => Some(s),
            ModuleItem::ModuleDecl(_) => None,
        })
        .collect();
    v.scope_refs(module.span, &stmts, script, &[]);
    module.visit_with(&mut v);
    Analysis {
        error: v.err,
        super_call: v.super_call,
        import_meta: v.import_meta,
    }
}

struct Early {
    err: Option<(Span, String)>,
    /// spans of function-like bodies: their `BlockStmt` is a function scope, checked with the parameters
    bodies: std::collections::HashSet<Span>,
    /// nesting of non-arrow functions and classes (a `super()` there belongs to them)
    depth: usize,
    super_call: bool,
    import_meta: bool,
    /// the code being walked is strict (a module, a class body, or under a `"use strict"` directive)
    strict: bool,
}

/// Whether a directive prologue holds `"use strict"` (written without escapes).
fn stmts_strict<'a>(stmts: impl Iterator<Item = &'a Stmt>) -> bool {
    for s in stmts {
        let Stmt::Expr(e) = s else { return false };
        let Expr::Lit(Lit::Str(l)) = &*e.expr else {
            return false;
        };
        if l.raw
            .as_deref()
            .is_some_and(|r| r == "'use strict'" || r == "\"use strict\"")
        {
            return true;
        }
    }
    false
}

/// Words that are identifiers in sloppy code only.
const STRICT_RESERVED: &[&str] = &[
    "implements",
    "interface",
    "let",
    "package",
    "private",
    "protected",
    "public",
    "static",
    "yield",
];

impl Early {
    /// Strict-mode restrictions on a binding name (`eval`, `arguments`).
    fn strict_binding(&mut self, span: Span, name: &str) {
        if self.strict && (name == "eval" || name == "arguments") {
            self.fail(span, "Unexpected eval or arguments in strict mode");
        }
    }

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

impl Early {
    fn visit_arrow_inner(&mut self, a: &ArrowExpr) {
        if let ArrowFunctionBody::FunctionBody(body) = &*a.body {
            if body.stmts.iter().any(|s| matches!(s, Stmt::Decl(_))) {
                let mut names = Vec::new();
                a.params.iter().for_each(|p| pat_names(p, &mut names));
                self.scope(body.span, &body.stmts, true, &names);
            }
        }
        if a.params.len() < 2 && a.params.iter().all(simple) {
            a.visit_children_with(self);
            return;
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

impl Visit for Early {
    fn visit_unary_expr(&mut self, u: &UnaryExpr) {
        if u.op == UnaryOp::Delete && is_private_reference(&u.arg) {
            self.fail(u.span, "Private fields can not be deleted");
        }
        if self.strict && u.op == UnaryOp::Delete {
            let mut e = &*u.arg;
            while let Expr::Paren(p) = e {
                e = &p.expr;
            }
            if matches!(e, Expr::Ident(_)) {
                self.fail(
                    u.span,
                    "Delete of an unqualified identifier in strict mode.",
                );
            }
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
        let all: Vec<&Stmt> = s.cases.iter().flat_map(|c| c.cons.iter()).collect();
        self.scope_refs(s.span, &all, false, &[]);
        s.visit_children_with(self);
    }

    fn visit_call_expr(&mut self, c: &CallExpr) {
        if self.depth == 0 && matches!(c.callee, Callee::Super(_)) {
            self.super_call = true;
        }
        c.visit_children_with(self);
    }

    fn visit_meta_prop_expr(&mut self, m: &MetaPropExpr) {
        if matches!(m.kind, MetaPropKind::ImportMeta) {
            self.import_meta = true;
        }
    }

    fn visit_class(&mut self, c: &Class) {
        let saved = std::mem::replace(&mut self.strict, true);
        self.depth += 1;
        c.visit_children_with(self);
        self.depth -= 1;
        self.strict = saved;
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        let saved = self.strict;
        if let ArrowFunctionBody::FunctionBody(b) = &*a.body {
            self.strict |= stmts_strict(b.stmts.iter());
        }
        self.visit_arrow_inner(a);
        self.strict = saved;
    }

    fn visit_function(&mut self, f: &Function) {
        let saved = self.strict;
        self.strict |= f
            .body
            .as_ref()
            .is_some_and(|b| stmts_strict(b.stmts.iter()));
        if self.strict {
            let mut names = Vec::new();
            f.params.iter().for_each(|p| pat_names(&p.pat, &mut names));
            for n in &names {
                self.strict_binding(f.span, n);
            }
            let pats: Vec<&Pat> = f.params.iter().map(|p| &p.pat).collect();
            if has_duplicate(&pats) {
                self.fail(
                    f.span,
                    "Duplicate parameter name not allowed in this context",
                );
            }
        }
        self.depth += 1;
        self.function_checks(f);
        self.depth -= 1;
        self.strict = saved;
    }

    fn visit_fn_decl(&mut self, f: &FnDecl) {
        let body_strict = f
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_strict(b.stmts.iter()));
        if self.strict || body_strict {
            let saved = std::mem::replace(&mut self.strict, true);
            self.strict_binding(f.ident.span, &f.ident.sym);
            self.strict = saved;
        }
        f.visit_children_with(self);
    }

    fn visit_fn_expr(&mut self, f: &FnExpr) {
        let body_strict = f
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_strict(b.stmts.iter()));
        if let (Some(id), true) = (&f.ident, self.strict || body_strict) {
            let saved = std::mem::replace(&mut self.strict, true);
            self.strict_binding(id.span, &id.sym);
            self.strict = saved;
        }
        f.visit_children_with(self);
    }

    // `export { x as static }`: an export name is not a binding
    fn visit_module_export_name(&mut self, _: &ModuleExportName) {}

    fn visit_ident(&mut self, i: &Ident) {
        if self.strict && STRICT_RESERVED.contains(&&*i.sym) {
            self.fail(i.span, "Unexpected strict mode reserved word");
        }
    }

    fn visit_assign_expr(&mut self, a: &AssignExpr) {
        if let AssignTarget::Simple(SimpleAssignTarget::Ident(b)) = &a.left {
            self.strict_binding(b.id.span, &b.id.sym);
        }
        a.visit_children_with(self);
    }

    fn visit_update_expr(&mut self, u: &UpdateExpr) {
        if let Expr::Ident(i) = &*u.arg {
            self.strict_binding(i.span, &i.sym);
        }
        u.visit_children_with(self);
    }

    fn visit_str(&mut self, s: &Str) {
        if self.strict {
            if let Some(raw) = s.raw.as_deref() {
                if legacy_octal_escape(raw) {
                    self.fail(
                        s.span,
                        "Octal escape sequences are not allowed in strict mode",
                    );
                }
            }
        }
    }

    fn visit_number(&mut self, n: &Number) {
        if self.strict {
            if let Some(raw) = n.raw.as_deref() {
                let b = raw.as_bytes();
                if b.len() > 1 && b[0] == b'0' && b[1].is_ascii_digit() {
                    self.fail(n.span, "Octal literals are not allowed in strict mode");
                }
            }
        }
    }
}

impl Early {
    fn function_checks(&mut self, f: &Function) {
        if let Some(body) = &f.body {
            if body.stmts.iter().any(|s| matches!(s, Stmt::Decl(_))) {
                let mut names = Vec::new();
                f.params.iter().for_each(|p| pat_names(&p.pat, &mut names));
                self.scope(body.span, &body.stmts, true, &names);
            }
        }
        if f.params.len() < 2 && f.params.iter().all(|p| simple(&p.pat)) {
            f.visit_children_with(self);
            return;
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
}

impl Early {
    /// Methods never allow duplicate parameter names.
    fn method_params(&mut self, params: &[Param], span: Span) {
        if params.len() < 2 && params.iter().all(|p| simple(&p.pat)) {
            return;
        }
        let pats: Vec<&Pat> = params.iter().map(|p| &p.pat).collect();
        if has_duplicate(&pats) {
            self.fail(span, "Duplicate parameter name not allowed in this context");
        }
    }
}

/// A legacy octal or `\8` `\9` escape in a string literal's source text.
fn legacy_octal_escape(raw: &str) -> bool {
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            match b.get(i + 1) {
                Some(b'0') if !b.get(i + 2).is_some_and(|c| c.is_ascii_digit()) => {}
                Some(c) if c.is_ascii_digit() => return true,
                _ => {}
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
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

/// Names bound by `var` inside a statement, not entering nested functions or expressions (a `var` cannot hide there):
/// the walk follows statements only, which keeps the pass cheap on large sources.
fn collect_vars(s: &Stmt, out: &mut Vec<String>) {
    let var_decl = |v: &VarDecl, out: &mut Vec<String>| {
        if v.kind == VarDeclKind::Var {
            v.decls.iter().for_each(|d| pat_names(&d.name, out));
        }
    };
    match s {
        Stmt::Decl(Decl::Var(v)) => var_decl(v, out),
        Stmt::Block(b) => b.stmts.iter().for_each(|s| collect_vars(s, out)),
        Stmt::With(w) => collect_vars(&w.body, out),
        Stmt::Labeled(l) => collect_vars(&l.body, out),
        Stmt::If(i) => {
            collect_vars(&i.cons, out);
            if let Some(alt) = &i.alt {
                collect_vars(alt, out);
            }
        }
        Stmt::Switch(sw) => sw
            .cases
            .iter()
            .flat_map(|c| c.cons.iter())
            .for_each(|s| collect_vars(s, out)),
        Stmt::Try(t) => {
            t.block.stmts.iter().for_each(|s| collect_vars(s, out));
            if let Some(h) = &t.handler {
                h.body.stmts.iter().for_each(|s| collect_vars(s, out));
            }
            if let Some(f) = &t.finalizer {
                f.stmts.iter().for_each(|s| collect_vars(s, out));
            }
        }
        Stmt::While(w) => collect_vars(&w.body, out),
        Stmt::DoWhile(w) => collect_vars(&w.body, out),
        Stmt::For(f) => {
            if let Some(VarDeclOrExpr::VarDecl(v)) = &f.init {
                var_decl(v, out);
            }
            collect_vars(&f.body, out);
        }
        Stmt::ForIn(f) => {
            if let ForHead::VarDecl(v) = &f.left {
                var_decl(v, out);
            }
            collect_vars(&f.body, out);
        }
        Stmt::ForOf(f) => {
            if let ForHead::VarDecl(v) = &f.left {
                var_decl(v, out);
            }
            collect_vars(&f.body, out);
        }
        _ => {}
    }
}

/// The redeclaration error of a statement list, if any. `top`: a function or script body (functions are var-scoped);
/// `params`: the names the list's function binds.
fn redeclaration(stmts: &[&Stmt], top: bool, params: &[String]) -> Option<String> {
    let mut lex = Vec::new();
    for s in stmts {
        lexical_of(s, top, &mut lex);
    }
    // nothing lexical: no name can clash (the common case, and it skips walking the statements for `var`s)
    if lex.is_empty() {
        return None;
    }
    let mut seen: std::collections::HashMap<&str, Kind> = std::collections::HashMap::new();
    for (n, k) in &lex {
        if let Some(prev) = seen.insert(n.as_str(), *k) {
            if !(prev == Kind::PlainFn && *k == Kind::PlainFn) {
                return Some(format!("Identifier '{n}' has already been declared"));
            }
        }
    }
    let mut vars: Vec<String> = Vec::new();
    for s in stmts {
        collect_vars(s, &mut vars);
        // at a top level a function declaration is a var name
        if top {
            if let Stmt::Decl(Decl::Fn(f)) = s {
                vars.push(f.ident.sym.to_string());
            }
        }
    }
    for v in &vars {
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
    fn scope_refs(&mut self, span: Span, stmts: &[&Stmt], top: bool, params: &[String]) {
        if let Some(msg) = redeclaration(stmts, top, params) {
            self.fail(span, &msg);
        }
    }

    /// A statement list with no declaration at all cannot redeclare anything: skip building the scope tables.
    fn scope(&mut self, span: Span, stmts: &[Stmt], top: bool, params: &[String]) {
        if stmts.iter().any(|s| matches!(s, Stmt::Decl(_))) {
            let refs: Vec<&Stmt> = stmts.iter().collect();
            self.scope_refs(span, &refs, top, params);
        }
    }
}
