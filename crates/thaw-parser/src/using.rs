//! Lowering of `using` / `await using` declarations (explicit resource management) to plain JavaScript, so both
//! evaluators run them unchanged. A statement list `[A.., using x = e, B..]` becomes
//! `[A.., const S = [], try { const x = __thaw_using_add(S, e, isAwait); B.. } catch (E) { __thaw_using_fail(S, E) }
//! finally { [await] __thaw_using_end[_async](S) }]`; the `__thaw_using_*` helpers are defined by the engine.

use swc_ecma_ast::*;
use swc_ecma_visit::{VisitMut, VisitMutWith};

/// Lowers every `using` declaration in `module` (a cheap no-op for source without the word).
pub fn lower_using(source: &str, module: &mut Module) {
    if !source.contains("using") {
        return;
    }
    module.visit_mut_with(&mut Lower { next: 0 });
}

/// Whether `module` calls `super(...)` outside every nested non-arrow function and class (an early error in eval code
/// unless the caller is a derived constructor).
pub fn has_super_call(module: &Module) -> bool {
    struct Find(bool);
    impl swc_ecma_visit::Visit for Find {
        fn visit_call_expr(&mut self, c: &CallExpr) {
            if matches!(c.callee, Callee::Super(_)) {
                self.0 = true;
            }
            swc_ecma_visit::VisitWith::visit_children_with(c, self);
        }
        fn visit_function(&mut self, _: &Function) {}
        fn visit_class(&mut self, _: &Class) {}
    }
    use swc_ecma_visit::VisitWith;
    let mut f = Find(false);
    module.visit_with(&mut f);
    f.0
}

/// Whether `module` mentions `import.meta` anywhere (an early error unless the goal symbol is Module).
pub fn has_import_meta(module: &Module) -> bool {
    struct Find(bool);
    impl swc_ecma_visit::Visit for Find {
        fn visit_meta_prop_expr(&mut self, m: &swc_ecma_ast::MetaPropExpr) {
            if matches!(m.kind, swc_ecma_ast::MetaPropKind::ImportMeta) {
                self.0 = true;
            }
        }
    }
    use swc_ecma_visit::VisitWith;
    let mut f = Find(false);
    module.visit_with(&mut f);
    f.0
}

struct Lower {
    next: usize,
}

/// An anonymous function, arrow or class expression (parentheses allowed): its name comes from the binding.
fn is_anonymous_definition(e: &Expr) -> bool {
    match e {
        Expr::Paren(p) => is_anonymous_definition(&p.expr),
        Expr::Fn(f) => f.ident.is_none(),
        Expr::Arrow(_) => true,
        Expr::Class(c) => c.ident.is_none(),
        _ => false,
    }
}

fn parse_stmts(text: &str) -> Vec<Stmt> {
    let module = crate::parse_javascript(text).expect("using lowering template parses");
    module
        .body
        .into_iter()
        .filter_map(|item| match item {
            ModuleItem::Stmt(s) => Some(s),
            ModuleItem::ModuleDecl(_) => None,
        })
        .collect()
}

impl Lower {
    fn lower_list(&mut self, stmts: Vec<Stmt>) -> Vec<Stmt> {
        let Some(at) = stmts
            .iter()
            .position(|s| matches!(s, Stmt::Decl(Decl::Using(_))))
        else {
            return stmts;
        };
        let mut before = stmts;
        let mut rest = before.split_off(at);
        let Stmt::Decl(Decl::Using(using)) = rest.remove(0) else {
            unreachable!("position found a using declaration")
        };
        // an `await using` anywhere in the same scope makes the whole stack asynchronous
        let is_await = using.is_await
            || rest
                .iter()
                .any(|s| matches!(s, Stmt::Decl(Decl::Using(u)) if u.is_await));
        let n = self.next;
        self.next += 1;
        let (s, e) = (format!("__thaw_us_{n}"), format!("__thaw_ue_{n}"));
        let (aw, sfx) = if is_await {
            ("await ", "_async")
        } else {
            ("", "")
        };
        let mut wrapper = parse_stmts(&format!(
            "const {s} = []; try {{ }} catch ({e}) {{ __thaw_using_fail({s}, {e}); }} finally {{ {aw}__thaw_using_end{sfx}({s}); }}"
        ));
        // the declarations of this `using`, each registering its resource, then the rest of the list
        let mut inner: Vec<Stmt> = Vec::new();
        for d in using.decls {
            let mut decl = parse_stmts(&format!(
                "const __h = __thaw_using_add({s}, void 0, {});",
                using.is_await
            ));
            if let Some(Stmt::Decl(Decl::Var(v))) = decl.first_mut() {
                let d0 = &mut v.decls[0];
                // an anonymous function or class initialiser is named after the binding: `({ x: init }).x`
                let named = match (&d.name, d.init.as_deref()) {
                    (Pat::Ident(b), Some(init)) if is_anonymous_definition(init) => {
                        Some(b.id.sym.to_string())
                    }
                    _ => None,
                };
                d0.name = d.name;
                if let Some(Expr::Call(call)) = d0.init.as_deref_mut() {
                    if let Some(init) = d.init {
                        call.args[1].expr = match named {
                            Some(n) => {
                                let mut t = parse_stmts(&format!("({{ {n}: 0 }}).{n};"));
                                match t.pop() {
                                    Some(Stmt::Expr(ExprStmt { expr, .. })) => {
                                        let mut e = *expr;
                                        if let Expr::Member(m) = &mut e {
                                            if let Expr::Paren(p) = &mut *m.obj {
                                                if let Expr::Object(o) = &mut *p.expr {
                                                    if let Some(PropOrSpread::Prop(pr)) =
                                                        o.props.first_mut()
                                                    {
                                                        if let Prop::KeyValue(kv) = &mut **pr {
                                                            kv.value = init;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        Box::new(e)
                                    }
                                    _ => init,
                                }
                            }
                            None => init,
                        };
                    }
                }
            }
            inner.extend(decl);
        }
        inner.extend(self.lower_list(rest));
        if let Some(Stmt::Try(t)) = wrapper.get_mut(1) {
            t.block.stmts = inner;
        }
        before.extend(wrapper);
        before
    }
}

impl VisitMut for Lower {
    fn visit_mut_block_stmt(&mut self, b: &mut BlockStmt) {
        b.visit_mut_children_with(self);
        let stmts = std::mem::take(&mut b.stmts);
        b.stmts = self.lower_list(stmts);
    }

    fn visit_mut_function_body(&mut self, b: &mut FunctionBody) {
        b.visit_mut_children_with(self);
        let stmts = std::mem::take(&mut b.stmts);
        b.stmts = self.lower_list(stmts);
    }

    fn visit_mut_switch_case(&mut self, c: &mut SwitchCase) {
        c.visit_mut_children_with(self);
        let cons = std::mem::take(&mut c.cons);
        c.cons = self.lower_list(cons);
    }

    // `for (using x = e; t; u) body` is `{ using x = e; for (; t; u) body }` (a using binding is const, so one
    // scope for the whole loop is equivalent); the parser marks it as a `declare` const (await: let) VarDecl
    fn visit_mut_stmt(&mut self, s: &mut Stmt) {
        // `for (using x of E) body`: E is evaluated with `x` in its temporal dead zone, so it is evaluated first in a
        // block that also declares `x`: `{ const it = E; const x = void 0; for (using x of it) body }`
        if let Stmt::ForOf(f) = s {
            let wrapped = matches!(&*f.right, Expr::Ident(i) if i.sym.starts_with("__thaw_uit_"));
            if let (ForHead::UsingDecl(u), false) = (&f.left, wrapped) {
                let names: Vec<String> = u
                    .decls
                    .iter()
                    .filter_map(|d| match &d.name {
                        Pat::Ident(b) => Some(b.id.sym.to_string()),
                        _ => None,
                    })
                    .collect();
                if !names.is_empty() {
                    let n = self.next;
                    self.next += 1;
                    let it = format!("__thaw_uit_{n}");
                    let mut block = parse_stmts(&format!("const {it} = 0;"));
                    for name in &names {
                        block.extend(parse_stmts(&format!("const {name} = 0;")));
                    }
                    let right = std::mem::replace(
                        &mut f.right,
                        Box::new(Expr::Ident(Ident::new_no_ctxt(it.clone().into(), f.span))),
                    );
                    if let Some(Stmt::Decl(Decl::Var(v))) = block.first_mut() {
                        v.decls[0].init = Some(right);
                    }
                    let span = f.span;
                    let inner = std::mem::replace(s, Stmt::Empty(EmptyStmt { span }));
                    block.push(inner);
                    *s = Stmt::Block(BlockStmt {
                        span,
                        stmts: block,
                        ..Default::default()
                    });
                }
            }
        }
        if let Stmt::For(f) = s {
            if let Some(VarDeclOrExpr::VarDecl(v)) = &f.init {
                if v.declare {
                    let Some(VarDeclOrExpr::VarDecl(v)) = f.init.take() else {
                        unreachable!("matched above")
                    };
                    let span = f.span;
                    let decl = Stmt::Decl(Decl::Using(Box::new(UsingDecl {
                        span,
                        is_await: v.kind == VarDeclKind::Let,
                        decls: v.decls,
                    })));
                    let inner = std::mem::replace(s, Stmt::Empty(EmptyStmt { span }));
                    *s = Stmt::Block(BlockStmt {
                        span,
                        stmts: vec![decl, inner],
                        ..Default::default()
                    });
                }
            }
        }
        s.visit_mut_children_with(self);
    }

    // `for (using x of xs) body` is `for (const t of xs) { using x = t; body }`
    fn visit_mut_for_of_stmt(&mut self, f: &mut ForOfStmt) {
        if let ForHead::UsingDecl(u) = &mut f.left {
            let n = self.next;
            self.next += 1;
            let tmp = format!("__thaw_uf_{n}");
            let mut head = parse_stmts(&format!("const {tmp} = 0;"));
            let Some(Stmt::Decl(Decl::Var(v))) = head.pop() else {
                unreachable!("template is a const declaration")
            };
            let mut decls = std::mem::take(&mut u.decls);
            let is_await = u.is_await;
            let mut init = parse_stmts(&format!("{tmp};"));
            let Some(Stmt::Expr(e)) = init.pop() else {
                unreachable!("template is an expression statement")
            };
            if let Some(d) = decls.first_mut() {
                d.init = Some(e.expr);
            }
            let body = std::mem::replace(&mut *f.body, Stmt::Empty(EmptyStmt { span: f.span }));
            f.left = ForHead::VarDecl(v);
            *f.body = Stmt::Block(BlockStmt {
                span: f.span,
                stmts: vec![
                    Stmt::Decl(Decl::Using(Box::new(UsingDecl {
                        span: f.span,
                        is_await,
                        decls,
                    }))),
                    body,
                ],
                ..Default::default()
            });
        }
        f.visit_mut_children_with(self);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn using_in_function_bodies_and_loops_is_lowered() {
        for src in [
            "function f(){ using z = null; return 1 }",
            "(async function(){ await using a = null; })",
            "for (using q of [null]) {}",
            "for (using q = null; false;) {}",
            "(async function(){ for (await using q = null; false;) {} })",
            "{ using a = null; }",
        ] {
            let m = crate::parse_javascript_script(src).expect("parses");
            let text = format!("{m:?}");
            assert!(!text.contains("Using("), "{src}: {text}");
            assert!(text.contains("__thaw_using_end"), "{src}");
        }
    }
}
