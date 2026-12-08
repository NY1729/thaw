//! Early errors the parser does not report, found by walking the parsed tree: `delete` of a private reference,
//! `super()` in a class field initializer or static block, and duplicate parameter names where they are forbidden
//! (methods, and any function with a non-simple parameter list).

use swc_common::{Span, Spanned};
use swc_ecma_ast::*;
use swc_ecma_visit::{Visit, VisitWith};

/// The first early error in `module`, as `(span, message)`.
pub fn first_error(module: &Module, script: bool, src: &str, base: u32) -> Option<(Span, String)> {
    analyze_in(module, script, true, &[], src, base).error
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
/// fraction of the parse time). `outer_privates` are the private names the classes around a direct `eval` declare.
pub fn analyze(
    module: &Module,
    script: bool,
    outer_privates: &[String],
    src: &str,
    base: u32,
) -> Analysis {
    analyze_in(module, script, true, outer_privates, src, base)
}

fn analyze_in(
    module: &Module,
    script: bool,
    check_private: bool,
    outer_privates: &[String],
    src: &str,
    base: u32,
) -> Analysis {
    let mut v = Early {
        src,
        base,
        check_private,
        in_generator: false,
        in_static: false,
        breakable: 0,
        loops: 0,
        labels: Vec::new(),
        ctor_super_depth: None,
        derived: Vec::new(),
        private_scopes: if outer_privates.is_empty() {
            Vec::new()
        } else {
            vec![outer_privates.iter().cloned().collect()]
        },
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
    if has_numeric_separator_in_unicode_escape(src) {
        v.fail(
            module.span,
            "Numeric separators are not allowed in a unicode escape",
        );
    }
    module.visit_with(&mut v);
    Analysis {
        error: v.err,
        super_call: v.super_call,
        import_meta: v.import_meta,
    }
}

struct Early<'s> {
    /// the source text and the `BytePos` of its first byte (spans index into it)
    src: &'s str,
    base: u32,
    err: Option<(Span, String)>,
    /// spans of function-like bodies: their `BlockStmt` is a function scope, checked with the parameters
    bodies: std::collections::HashSet<Span>,
    /// nesting of non-arrow functions and classes (a `super()` there belongs to them)
    depth: usize,
    super_call: bool,
    import_meta: bool,
    /// the code being walked is strict (a module, a class body, or under a `"use strict"` directive)
    strict: bool,
    /// check that every `#name` reference is declared by an enclosing class
    check_private: bool,
    /// walking a generator body (`yield` is not an identifier there)
    in_generator: bool,
    /// inside a class static block (outside any nested function): `break`/`continue` cannot leave it
    in_static: bool,
    /// enclosing loop-or-switch / loop nesting inside the current function or static block
    breakable: u32,
    loops: u32,
    /// enclosing statement labels with whether each labels a loop (`continue L` needs a loop)
    labels: Vec<(String, bool)>,
    /// `depth` of the body of the derived-class constructor being walked (where `super()` is allowed)
    ctor_super_depth: Option<usize>,
    /// whether each enclosing class has a heritage
    derived: Vec<bool>,
    /// the private names each enclosing class declares, innermost last
    private_scopes: Vec<std::collections::HashSet<String>>,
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

/// Words that are never identifiers.
const RESERVED_WORDS: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
];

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

impl Early<'_> {
    /// The body of an `if` / loop / `with`: a labelled function, or an async/generator declaration, is an early error
    /// (`plain_fn_ok`: a plain `function` is allowed as an `if` body in sloppy code, Annex B).
    fn sub_statement(&mut self, body: &Stmt, plain_fn_ok: bool) {
        match body {
            Stmt::Decl(Decl::Fn(f)) if f.function.is_async || f.function.is_generator => {
                self.fail(
                    f.function.span,
                    "Async and generator declarations are not allowed here",
                );
            }
            Stmt::Decl(Decl::Fn(f)) if !plain_fn_ok || self.strict => {
                self.fail(
                    f.function.span,
                    "Function declarations are not allowed here",
                );
            }
            Stmt::Expr(e) if starts_with_let_bracket(&e.expr) => {
                self.fail(
                    e.span,
                    "Lexical declaration cannot appear in a single-statement context",
                );
            }
            Stmt::Labeled(l) => {
                let mut inner = &*l.body;
                while let Stmt::Labeled(n) = inner {
                    inner = &n.body;
                }
                if matches!(inner, Stmt::Decl(Decl::Fn(_))) {
                    self.fail(
                        l.span,
                        "Labelled function declarations are not allowed here",
                    );
                }
            }
            _ => {}
        }
    }

    /// A `for (let/const ...)` head: no duplicate bound names, and none redeclared by a `var` in the body.
    fn loop_head(&mut self, v: &VarDecl, body: &Stmt, span: Span) {
        if v.kind == VarDeclKind::Var {
            return;
        }
        let mut names = Vec::new();
        v.decls.iter().for_each(|d| pat_names(&d.name, &mut names));
        let mut seen = std::collections::HashSet::new();
        if names.iter().any(|n| !seen.insert(n.clone())) {
            self.fail(span, "Identifier has already been declared");
            return;
        }
        let mut vars = Vec::new();
        collect_vars(body, &mut vars);
        if vars.iter().any(|v| names.contains(v)) {
            self.fail(span, "Identifier has already been declared");
        }
    }

    fn private_reference(&mut self, n: &PrivateName) {
        if self.check_private && !self.private_scopes.iter().any(|s| s.contains(&*n.name)) {
            self.fail(
                n.span,
                "Private field must be declared in an enclosing class",
            );
        }
    }

    /// The private names `c` declares; a duplicate (other than a getter with a setter of the same staticness) is an
    /// early error.
    fn declared_privates(&mut self, c: &Class) -> std::collections::HashSet<String> {
        // name -> (getter, setter, other) with the staticness of the first declaration
        let mut seen: std::collections::HashMap<String, (bool, bool, bool, bool)> =
            Default::default();
        let mut add =
            |me: &mut Early, n: &PrivateName, kind: Option<MethodKind>, is_static: bool| {
                let name = n.name.to_string();
                if name == "constructor" {
                    me.fail(
                        n.span,
                        "Classes may not have a private field named '#constructor'",
                    );
                }
                let e = seen.entry(name).or_insert((false, false, false, is_static));
                let (g, s, o) = (e.0, e.1, e.2);
                let dup = match kind {
                    Some(MethodKind::Getter) => g || o || (s && e.3 != is_static),
                    Some(MethodKind::Setter) => s || o || (g && e.3 != is_static),
                    _ => g || s || o,
                };
                if dup {
                    me.fail(n.span, "Identifier has already been declared");
                }
                match kind {
                    Some(MethodKind::Getter) => e.0 = true,
                    Some(MethodKind::Setter) => e.1 = true,
                    _ => e.2 = true,
                }
            };
        for m in &c.body {
            match m {
                ClassMember::PrivateMethod(p) => add(self, &p.key, Some(p.kind), p.is_static),
                ClassMember::PrivateProp(p) => add(self, &p.key, None, p.is_static),
                _ => {}
            }
        }
        seen.into_keys().collect()
    }

    /// Class element early errors: `static prototype`, a `constructor` that is not a plain method, `super()` outside
    /// a derived constructor.
    fn class_checks(&mut self, c: &Class) {
        let key_is = |k: &PropName, name: &str| match k {
            PropName::Ident(i) => &*i.sym == name,
            PropName::Str(s) => s.value.as_str() == Some(name),
            _ => false,
        };
        for m in &c.body {
            match m {
                ClassMember::Method(cm) => {
                    if cm.is_static && key_is(&cm.key, "prototype") {
                        self.fail(
                            cm.span,
                            "Classes may not have a static property named 'prototype'",
                        );
                    }
                    if !cm.is_static
                        && key_is(&cm.key, "constructor")
                        && (cm.kind != MethodKind::Method
                            || cm.function.is_generator
                            || cm.function.is_async)
                    {
                        self.fail(
                            cm.span,
                            "Class constructor may not be an accessor, generator or async",
                        );
                    }
                    if !key_is(&cm.key, "constructor") || cm.is_static {
                        if let Some(b) = &cm.function.body {
                            if contains_super_call(b)
                                || cm
                                    .function
                                    .params
                                    .iter()
                                    .any(|p| contains_super_call(&p.pat))
                            {
                                self.fail(cm.span, "'super' keyword unexpected here");
                            }
                        }
                    }
                }
                ClassMember::PrivateMethod(pm) => {
                    if let Some(b) = &pm.function.body {
                        if contains_super_call(b) {
                            self.fail(pm.span, "'super' keyword unexpected here");
                        }
                    }
                }
                ClassMember::ClassProp(p) => {
                    if (p.is_static && key_is(&p.key, "prototype")) || key_is(&p.key, "constructor")
                    {
                        self.fail(
                            p.span,
                            "Classes may not have a field named 'prototype' or 'constructor'",
                        );
                    }
                }
                ClassMember::Constructor(k) if c.super_class.is_none() => {
                    if let Some(b) = &k.body {
                        if contains_super_call(b) {
                            self.fail(k.span, "'super' keyword unexpected here");
                        }
                    }
                }
                _ => {}
            }
        }
    }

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

/// `return`, `await` or `yield` in a class static block, outside nested functions and arrows.
struct StaticScan(bool);
impl Visit for StaticScan {
    fn visit_return_stmt(&mut self, _: &ReturnStmt) {
        self.0 = true;
    }
    fn visit_ident(&mut self, i: &Ident) {
        if matches!(&*i.sym, "await" | "yield") {
            self.0 = true;
        }
    }
    fn visit_await_expr(&mut self, _: &AwaitExpr) {
        self.0 = true;
    }
    fn visit_yield_expr(&mut self, _: &YieldExpr) {
        self.0 = true;
    }
    fn visit_function(&mut self, _: &Function) {}
    // a function expression's own name (`function await() {}`) is not a reference of the block
    fn visit_fn_expr(&mut self, _: &FnExpr) {}
    fn visit_class(&mut self, _: &Class) {}
    fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}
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

impl Early<'_> {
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

/// Whether `flags` is a valid RegularExpressionFlags text: only `dgimsuvy`, each at most once, and not `u` with `v`.
pub fn valid_regex_flags(flags: &str) -> bool {
    let mut seen = 0u16;
    for c in flags.chars() {
        let Some(bit) = "dgimsuvy".find(c) else {
            return false;
        };
        if seen & (1 << bit) != 0 {
            return false;
        }
        seen |= 1 << bit;
    }
    !(flags.contains('u') && flags.contains('v'))
}

thread_local! {
    /// Regex literals already checked on this thread (the same text is parsed again for every realm and eval).
    static CHECKED_REGEX: std::cell::RefCell<std::collections::HashSet<(String, String)>> = Default::default();
}

impl Early<'_> {
    fn visit_constructor_inner(&mut self, c: &Constructor) {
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
}

impl Visit for Early<'_> {
    /// A regular expression literal is an early error when its flags or pattern do not parse.
    fn visit_regex(&mut self, r: &Regex) {
        let (exp, flags) = (r.exp.to_string(), r.flags.to_string());
        if CHECKED_REGEX.with(|c| c.borrow().contains(&(exp.clone(), flags.clone()))) {
            return;
        }
        if exp.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            self.fail(r.span, "Unterminated regular expression literal");
            return;
        }
        if !valid_regex_flags(&flags) {
            self.fail(r.span, "Invalid regular expression flags");
            return;
        }
        let engine: String = flags.chars().filter(|c| "imsuv".contains(*c)).collect();
        match regress::Regex::with_flags(&exp, engine.as_str()) {
            Ok(_) => CHECKED_REGEX.with(|c| {
                c.borrow_mut().insert((exp, flags));
            }),
            Err(e) => self.fail(r.span, &format!("Invalid regular expression: /{exp}/: {e}")),
        }
    }

    fn visit_bin_expr(&mut self, b: &BinExpr) {
        if b.op == BinaryOp::In {
            let nested_in = matches!(&*b.right, Expr::Bin(r) if r.op == BinaryOp::In);
            if matches!(&*b.right, Expr::PrivateName(_))
                || (matches!(&*b.left, Expr::PrivateName(_)) && nested_in)
            {
                self.fail(b.span, "Unexpected private name");
            }
        }
        b.visit_children_with(self);
    }

    /// A tagged template may carry invalid escapes (its cooked value is `undefined`): only the tag and the
    /// substitutions are checked.
    fn visit_tagged_tpl(&mut self, t: &TaggedTpl) {
        t.tag.visit_with(self);
        t.tpl.exprs.visit_with(self);
    }

    fn visit_tpl(&mut self, t: &Tpl) {
        if t.quasis
            .iter()
            .any(|q| q.cooked.is_none() || has_legacy_escape(&q.raw))
        {
            self.fail(t.span, "Invalid escape sequence in template");
        }
        t.visit_children_with(self);
    }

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

    fn visit_named_export(&mut self, n: &NamedExport) {
        // `export { a }` ends its statement: another token on the same line (not `;`, a comment or `}`) has no ASI
        // (the node's span already includes a terminating `;` when there is one)
        if n.src.is_none() && !self.text(n.span.lo, n.span.hi).trim_end().ends_with(';') {
            let from = n.span.hi.0.saturating_sub(self.base) as usize;
            if let Some(rest) = self.src.get(from..) {
                let line = rest
                    .split(['\n', '\r', '\u{2028}', '\u{2029}'])
                    .next()
                    .unwrap_or("")
                    .trim_start();
                if !(line.is_empty()
                    || line.starts_with([';', '}'])
                    || line.starts_with("//")
                    || line.starts_with("/*"))
                {
                    self.fail(n.span, "Unexpected token after export");
                }
            }
        }
        n.visit_children_with(self);
    }

    fn visit_method_prop(&mut self, m: &MethodProp) {
        self.method_params(&m.function.params, m.function.span);
        if m.function.is_async {
            self.async_newline(m.key.span().lo, m.function.span);
        }
        m.visit_children_with(self);
    }

    fn visit_block_stmt(&mut self, b: &BlockStmt) {
        if !self.bodies.contains(&b.span) {
            self.scope(b.span, &b.stmts, false, &[]);
        }
        b.visit_children_with(self);
    }

    fn visit_static_block(&mut self, b: &StaticBlock) {
        let mut scan = StaticScan(false);
        b.body.visit_with(&mut scan);
        if scan.0 {
            self.fail(
                b.span,
                "'return', 'await' and 'yield' are not allowed in a class static block",
            );
        }
        if contains_super_call(&b.body) {
            self.fail(b.span, "'super' keyword unexpected here");
        }
        self.scope(b.body.span, &b.body.stmts, true, &[]);
        self.bodies.insert(b.body.span);
        let saved = (
            std::mem::replace(&mut self.in_static, true),
            std::mem::take(&mut self.breakable),
            std::mem::take(&mut self.loops),
            std::mem::take(&mut self.labels),
        );
        b.visit_children_with(self);
        (self.in_static, self.breakable, self.loops, self.labels) = saved;
    }

    fn visit_break_stmt(&mut self, n: &BreakStmt) {
        if self.in_static {
            let escapes = match &n.label {
                Some(l) => !self.labels.iter().any(|(name, _)| *name == *l.sym),
                None => self.breakable == 0,
            };
            if escapes {
                self.fail(n.span, "Illegal break statement");
            }
        }
    }

    fn visit_constructor(&mut self, c: &Constructor) {
        let saved = self.ctor_super_depth;
        self.ctor_super_depth = self
            .derived
            .last()
            .copied()
            .unwrap_or(false)
            .then_some(self.depth);
        self.visit_constructor_inner(c);
        self.ctor_super_depth = saved;
    }

    fn visit_switch_stmt(&mut self, s: &SwitchStmt) {
        let all: Vec<&Stmt> = s.cases.iter().flat_map(|c| c.cons.iter()).collect();
        self.scope_refs(s.span, &all, false, &[]);
        if all.iter().any(|s| matches!(s, Stmt::Decl(Decl::Using(_)))) {
            self.fail(
                s.span,
                "'using' declarations are not allowed in a case clause",
            );
        }
        self.breakable += 1;
        s.visit_children_with(self);
        self.breakable -= 1;
    }

    fn visit_call_expr(&mut self, c: &CallExpr) {
        if matches!(c.callee, Callee::Super(_)) {
            if self.depth == 0 {
                self.super_call = true;
                if self.check_private {
                    // a script or module: no enclosing function can allow it
                    self.fail(c.span, "'super' keyword unexpected here");
                }
            } else if self.ctor_super_depth != Some(self.depth) {
                self.fail(c.span, "'super' keyword unexpected here");
            }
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
        self.class_checks(c);
        // the heritage sees the enclosing classes' private names, not this class's own
        if let Some(h) = &c.super_class {
            h.visit_with(self);
        }
        let declared = self.declared_privates(c);
        self.private_scopes.push(declared);
        self.derived.push(c.super_class.is_some());
        c.body.visit_with(self);
        self.derived.pop();
        self.private_scopes.pop();
        self.depth -= 1;
        self.strict = saved;
    }

    fn visit_member_expr(&mut self, m: &MemberExpr) {
        if let MemberProp::PrivateName(n) = &m.prop {
            self.private_reference(n);
        }
        m.visit_children_with(self);
    }

    fn visit_expr(&mut self, e: &Expr) {
        if let Expr::PrivateName(n) = e {
            self.private_reference(n);
        }
        e.visit_children_with(self);
    }

    fn visit_arrow_expr(&mut self, a: &ArrowExpr) {
        let saved = self.strict;
        let (gen, labels, st) = (
            std::mem::replace(&mut self.in_generator, false),
            std::mem::take(&mut self.labels),
            std::mem::replace(&mut self.in_static, false),
        );
        let mut pa = ParamAwait(false);
        a.params.visit_with(&mut pa);
        if pa.0 {
            self.fail(
                a.span,
                "Arrow parameters cannot contain await or yield expressions",
            );
        }
        if let ArrowFunctionBody::FunctionBody(b) = &*a.body {
            self.strict |= stmts_strict(b.stmts.iter());
        }
        self.visit_arrow_inner(a);
        self.strict = saved;
        self.in_generator = gen;
        self.labels = labels;
        self.in_static = st;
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
        let (gen, labels, st) = (
            std::mem::replace(&mut self.in_generator, f.is_generator),
            std::mem::take(&mut self.labels),
            std::mem::replace(&mut self.in_static, false),
        );
        self.depth += 1;
        self.function_checks(f);
        self.depth -= 1;
        self.strict = saved;
        self.in_generator = gen;
        self.labels = labels;
        self.in_static = st;
    }

    fn visit_if_stmt(&mut self, n: &IfStmt) {
        self.sub_statement(&n.cons, true);
        if let Some(alt) = &n.alt {
            self.sub_statement(alt, true);
        }
        n.visit_children_with(self);
    }

    fn visit_while_stmt(&mut self, n: &WhileStmt) {
        self.sub_statement(&n.body, false);
        self.breakable += 1;
        self.loops += 1;
        n.visit_children_with(self);
        self.breakable -= 1;
        self.loops -= 1;
    }

    fn visit_do_while_stmt(&mut self, n: &DoWhileStmt) {
        self.sub_statement(&n.body, false);
        self.breakable += 1;
        self.loops += 1;
        n.visit_children_with(self);
        self.breakable -= 1;
        self.loops -= 1;
    }

    fn visit_with_stmt(&mut self, n: &WithStmt) {
        self.sub_statement(&n.body, false);
        n.visit_children_with(self);
    }

    fn visit_for_stmt(&mut self, n: &ForStmt) {
        self.sub_statement(&n.body, false);
        // the header's two `;` are required (no ASI): each of init / test needs one before the next part
        let next = |from: Option<swc_common::BytePos>| from.unwrap_or(n.body.span().lo);
        let update_lo = n.update.as_ref().map(|u| u.span().lo);
        let test_lo = n.test.as_ref().map(|t| t.span().lo);
        let init_lo = n.init.as_ref().map(|i| match i {
            VarDeclOrExpr::VarDecl(v) => v.span.lo,
            VarDeclOrExpr::Expr(e) => e.span().lo,
        });
        if let Some(lo) = init_lo {
            if !self.text(lo, next(test_lo.or(update_lo))).contains(';') {
                self.fail(n.span, "Unexpected token in for header");
            }
        }
        if let Some(lo) = test_lo {
            if !self.text(lo, next(update_lo)).contains(';') {
                self.fail(n.span, "Unexpected token in for header");
            }
        }
        if let Some(VarDeclOrExpr::VarDecl(v)) = &n.init {
            self.loop_head(v, &n.body, n.span);
        }
        self.breakable += 1;
        self.loops += 1;
        n.visit_children_with(self);
        self.breakable -= 1;
        self.loops -= 1;
    }

    fn visit_for_in_stmt(&mut self, n: &ForInStmt) {
        self.sub_statement(&n.body, false);
        if let ForHead::VarDecl(v) = &n.left {
            // Annex B: `for (var x = 0 in o)` is only allowed for a plain identifier in sloppy code
            if v.decls
                .iter()
                .any(|d| d.init.is_some() && (self.strict || !matches!(d.name, Pat::Ident(_))))
            {
                self.fail(
                    n.span,
                    "for-in loop variable declaration may not have an initializer",
                );
            }
        }
        if let ForHead::VarDecl(v) = &n.left {
            self.loop_head(v, &n.body, n.span);
        }
        self.breakable += 1;
        self.loops += 1;
        n.visit_children_with(self);
        self.breakable -= 1;
        self.loops -= 1;
    }

    fn visit_for_of_stmt(&mut self, n: &ForOfStmt) {
        self.sub_statement(&n.body, false);
        if let ForHead::UsingDecl(u) = &n.left {
            let mut names = Vec::new();
            u.decls.iter().for_each(|d| pat_names(&d.name, &mut names));
            let mut vars = Vec::new();
            collect_vars(&n.body, &mut vars);
            if names.iter().any(|n| n == "let" || vars.contains(n)) {
                self.fail(n.span, "Invalid binding in a using declaration");
            }
        }
        if let ForHead::VarDecl(v) = &n.left {
            self.loop_head(v, &n.body, n.span);
        }
        self.breakable += 1;
        self.loops += 1;
        n.visit_children_with(self);
        self.breakable -= 1;
        self.loops -= 1;
    }

    fn visit_labeled_stmt(&mut self, n: &LabeledStmt) {
        let mut inner = &*n.body;
        while let Stmt::Labeled(l) = inner {
            inner = &l.body;
        }
        match inner {
            Stmt::Decl(Decl::Fn(f)) if f.function.is_async || f.function.is_generator => {
                self.fail(n.span, "Async and generator functions cannot be labelled");
            }
            _ => {}
        }
        let is_loop = matches!(
            inner,
            Stmt::While(_) | Stmt::DoWhile(_) | Stmt::For(_) | Stmt::ForIn(_) | Stmt::ForOf(_)
        );
        if let Stmt::Expr(e) = inner {
            if starts_with_let_bracket(&e.expr) {
                self.fail(
                    n.span,
                    "Lexical declaration cannot appear in a single-statement context",
                );
            }
        }
        self.labels.push((n.label.sym.to_string(), is_loop));
        n.visit_children_with(self);
        self.labels.pop();
    }

    fn visit_continue_stmt(&mut self, n: &ContinueStmt) {
        if self.in_static {
            let escapes = match &n.label {
                Some(l) => !self.labels.iter().any(|(name, _)| *name == *l.sym),
                None => self.loops == 0,
            };
            if escapes {
                self.fail(n.span, "Illegal continue statement");
            }
        }
        if let Some(l) = &n.label {
            if self
                .labels
                .iter()
                .rev()
                .find(|(name, _)| *name == *l.sym)
                .is_some_and(|(_, is_loop)| !is_loop)
            {
                self.fail(
                    n.span,
                    "Illegal continue statement: does not denote an iteration statement",
                );
            }
        }
    }

    fn visit_catch_clause(&mut self, h: &CatchClause) {
        if let Some(p) = &h.param {
            let mut names = Vec::new();
            pat_names(p, &mut names);
            let mut seen = std::collections::HashSet::new();
            if names.iter().any(|n| !seen.insert(n.clone())) {
                self.fail(h.span, "Identifier has already been declared");
            }
            let mut lex = Vec::new();
            h.body
                .stmts
                .iter()
                .for_each(|s| lexical_of(s, false, &mut lex));
            if lex.iter().any(|(n, _)| names.contains(n)) {
                self.fail(h.span, "Identifier has already been declared");
            }
        }
        h.visit_children_with(self);
    }

    fn visit_assign_pat_prop(&mut self, p: &AssignPatProp) {
        self.strict_binding(p.key.id.span, &p.key.id.sym);
        if self.in_generator && &*p.key.id.sym == "yield" {
            self.fail(p.key.id.span, "Unexpected identifier 'yield'");
        }
        p.visit_children_with(self);
    }

    fn visit_binding_ident(&mut self, b: &BindingIdent) {
        self.strict_binding(b.id.span, &b.id.sym);
        b.visit_children_with(self);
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

    fn visit_object_lit(&mut self, o: &ObjectLit) {
        let protos = o
            .props
            .iter()
            .filter(|p| match p {
                PropOrSpread::Prop(p) => match &**p {
                    Prop::KeyValue(kv) => match &kv.key {
                        PropName::Ident(i) => &*i.sym == "__proto__",
                        PropName::Str(s) => s.value.as_str() == Some("__proto__"),
                        _ => false,
                    },
                    _ => false,
                },
                _ => false,
            })
            .count();
        if protos > 1 {
            self.fail(
                o.span,
                "Duplicate __proto__ fields are not allowed in object literals",
            );
        }
        o.visit_children_with(self);
    }

    fn visit_ident_name(&mut self, i: &IdentName) {
        if i.sym.starts_with(['\u{200C}', '\u{200D}']) {
            self.fail(i.span, "Invalid or unexpected token");
        }
    }

    fn visit_private_name(&mut self, n: &PrivateName) {
        if n.name.starts_with(['\u{200C}', '\u{200D}']) {
            self.fail(n.span, "Invalid or unexpected token");
        }
    }

    // `export { x as static }`: an export name is not a binding
    fn visit_module_export_name(&mut self, _: &ModuleExportName) {}

    fn visit_ident(&mut self, i: &Ident) {
        // ZWNJ / ZWJ may continue an identifier but not start one (reachable through a `\u200D` escape)
        if i.sym.starts_with(['\u{200c}', '\u{200d}']) {
            self.fail(i.span, "Invalid identifier start");
        }
        // a reserved word can never be an identifier, however it is spelled (`({ \u0062reak } = {})`)
        if RESERVED_WORDS.contains(&&*i.sym) {
            self.fail(i.span, "Unexpected reserved word");
        }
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

impl Early<'_> {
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

impl Early<'_> {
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

/// `\8`, `\9`, `\1`..`\7` and `\0` followed by a digit are not valid escapes in an untagged template.
fn has_legacy_escape(raw: &str) -> bool {
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('1'..='9') => return true,
                Some('0') if chars.peek().is_some_and(|d| d.is_ascii_digit()) => return true,
                _ => {}
            }
        }
    }
    false
}

/// `\u{1F_639}`: a numeric separator inside a braced unicode escape (only an unescaped backslash starts an escape).
fn has_numeric_separator_in_unicode_escape(src: &str) -> bool {
    let b = src.as_bytes();
    let mut i = 0;
    while let Some(p) = src[i..].find("\\u{") {
        let at = i + p;
        let backslashes = b[..at].iter().rev().take_while(|c| **c == b'\\').count();
        if backslashes % 2 == 0 {
            let rest = &src[at + 3..];
            let end = rest.find('}').unwrap_or(rest.len().min(12));
            if rest[..end].contains('_') {
                return true;
            }
        }
        i = at + 3;
    }
    false
}

impl Early<'_> {
    /// `async` [no LineTerminator here] PropertyName: a line break between the keyword and the method name.
    fn async_newline(&mut self, key_lo: swc_common::BytePos, span: Span) {
        let end = key_lo.0.saturating_sub(self.base) as usize;
        let Some(before) = self.src.get(..end) else {
            return;
        };
        let trimmed = before.trim_end_matches(|c: char| c.is_whitespace());
        if trimmed.ends_with("async")
            && before[trimmed.len()..].contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        {
            self.fail(span, "Unexpected newline after async");
        }
    }

    /// The source text of `lo..hi` (empty when the span is not inside the text).
    fn text(&self, lo: swc_common::BytePos, hi: swc_common::BytePos) -> &str {
        let (lo, hi) = (
            lo.0.saturating_sub(self.base) as usize,
            hi.0.saturating_sub(self.base) as usize,
        );
        self.src.get(lo..hi.max(lo)).unwrap_or("")
    }
}

/// Whether an arrow's parameters contain an `await` / `yield` expression (not inside a nested function).
struct ParamAwait(bool);
impl Visit for ParamAwait {
    fn visit_await_expr(&mut self, _: &AwaitExpr) {
        self.0 = true;
    }
    fn visit_yield_expr(&mut self, _: &YieldExpr) {
        self.0 = true;
    }
    fn visit_function(&mut self, _: &Function) {}
}

/// An expression statement may not begin with the tokens `let [` (they start a declaration).
fn starts_with_let_bracket(e: &Expr) -> bool {
    match e {
        Expr::Member(m) => match &*m.obj {
            Expr::Ident(i) if &*i.sym == "let" => matches!(m.prop, MemberProp::Computed(_)),
            o => starts_with_let_bracket(o),
        },
        Expr::Assign(a) => match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) => match &*m.obj {
                Expr::Ident(i) if &*i.sym == "let" => matches!(m.prop, MemberProp::Computed(_)),
                o => starts_with_let_bracket(o),
            },
            _ => false,
        },
        Expr::Bin(b) => starts_with_let_bracket(&b.left),
        Expr::Call(c) => matches!(&c.callee, Callee::Expr(e) if starts_with_let_bracket(e)),
        Expr::Seq(s) => s.exprs.first().is_some_and(|e| starts_with_let_bracket(e)),
        Expr::Cond(c) => starts_with_let_bracket(&c.test),
        Expr::Update(u) if !u.prefix => starts_with_let_bracket(&u.arg),
        Expr::TaggedTpl(t) => starts_with_let_bracket(&t.tag),
        _ => false,
    }
}

fn lexical_of(s: &Stmt, top: bool, out: &mut Vec<(String, Kind)>) {
    let Stmt::Decl(d) = s else { return };
    match d {
        Decl::Class(c) => out.push((c.ident.sym.to_string(), Kind::Lexical)),
        Decl::Using(u) => {
            let mut names = Vec::new();
            u.decls.iter().for_each(|d| pat_names(&d.name, &mut names));
            out.extend(names.into_iter().map(|n| (n, Kind::Lexical)));
        }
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
fn redeclaration(stmts: &[&Stmt], top: bool, params: &[String], strict: bool) -> Option<String> {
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
            if strict || !(prev == Kind::PlainFn && *k == Kind::PlainFn) {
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

impl Early<'_> {
    fn scope_refs(&mut self, span: Span, stmts: &[&Stmt], top: bool, params: &[String]) {
        if let Some(msg) = redeclaration(stmts, top, params, self.strict) {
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

#[cfg(test)]
mod statement_tests {
    fn rejects(src: &str) {
        assert!(
            crate::parse_javascript_script(src).is_err(),
            "should be a SyntaxError: {src}"
        );
    }
    fn accepts(src: &str) {
        assert!(
            crate::parse_javascript_script(src).is_ok(),
            "should parse: {src}"
        );
    }

    #[test]
    fn statement_position_early_errors() {
        for src in [
            "a: async function f() {}",
            "while (0) async function f() {}",
            "if (0) a: function f() {}",
            "with ({}) function f() {}",
            "a: { continue a; }",
            "try {} catch (e) { let e; }",
            "try {} catch (e) { function e() {} }",
            "for (let a, a;;) {}",
            "for (let x of []) { var x; }",
            "class C { static { while (0) { class D { static { break; } } } } }",
            "'use strict'; { function f() {} function f() {} }",
            "for (var [a] = 0 in {}) {}",
            "`\\8`",
            "var \\u{00_76} = 1;",
            "'\\u{1F_639}'",
            "var \\u200D;",
            "for (false;false\n) { break; }",
            "for (false\n;false\n) { break; }",
            "({ async\n foo() {} })",
            "async () => { (a = await/r/g) => {} };",
            "class C { #a; m() { #a in #a in this; } }",
            "class C { static { continue; } }",
            "switch (0) { case 0: using x = null; }",
            "using x = null;",
            "for (using let of []) {}",
            "for (using x of []) { var x; }",
            "if (0) let\n[a] = 0;",
            "({ yield } = {}); function* g() { ({ yield } = {}); }",
            "(function () { 'use strict'; ({ eval = 0 } = {}); })",
        ] {
            rejects(src);
        }
        for src in [
            "if (0) function f() {}",
            "try {} catch (e) { var e; }",
            "a: while (0) { while (0) { continue a; } }",
            "class C { static { while (0) { break; continue; } } }",
            "for (let x of []) { let y; }",
            "{ function f() {} function f() {} }",
            "for (false;\nfalse;\n) { break; }",
            "for (var i = 0; i < 1; i++) {}",
            "({ async foo() {} })",
            "var x = '\\\\u{1_2}';",
            "for (var a = 0 in {}) {}",
            "tag`\\8`",
        ] {
            accepts(src);
        }
    }
}

#[cfg(test)]
mod export_asi_tests {
    #[test]
    fn export_list_needs_a_terminator_on_its_line() {
        assert!(crate::parse_javascript_module_located("var a = 1; export { a } null;").is_err());
        for ok in [
            "var a = 1; export { a };",
            "var a = 1; export { a }; export { a as b };",
            "var a = 1;export{a as b};export default a",
            "var a = 1; export { a as default }",
            "var a = 1; export { a }",
            "export {} from 'm'; export * as ns from 'm'; export { x as default } from 'm'",
            "var a = 1; export { a }\nnull;",
            "var a = 1; export { a } // c",
            "export {}",
            "var a; export { a } from 'x';",
        ] {
            assert!(crate::parse_javascript_module_located(ok).is_ok(), "{ok}");
        }
    }
}

#[cfg(test)]
mod scoping_tests {
    #[test]
    fn await_names_inside_static_blocks_and_strict_scripts() {
        for ok in [
            "class C { static { (function await(await) { return await; })(1); } }",
            "class C { static { (function * await(await) {}); } }",
            "'use strict'; var await = 1;",
        ] {
            assert!(crate::parse_javascript_script(ok).is_ok(), "{ok}");
        }
        assert!(crate::parse_javascript_script("class C { static { await; } }").is_err());
    }
}
