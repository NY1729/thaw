//! Early errors the parser does not report, found by walking the parsed tree: `delete` of a private reference,
//! `super()` in a class field initializer or static block, and duplicate parameter names where they are forbidden
//! (methods, and any function with a non-simple parameter list).

use swc_common::{Span, Spanned};
use swc_ecma_ast::*;
use swc_ecma_visit::{Visit, VisitWith};

/// The first early error in `module`, as `(span, message)`.
pub fn first_error(module: &Module) -> Option<(Span, String)> {
    let mut v = Early { err: None };
    module.visit_with(&mut v);
    v.err
}

struct Early {
    err: Option<(Span, String)>,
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

    fn visit_static_block(&mut self, b: &StaticBlock) {
        if contains_super_call(&b.body) {
            self.fail(b.span, "'super' keyword unexpected here");
        }
        b.visit_children_with(self);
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

    fn visit_function(&mut self, f: &Function) {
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
