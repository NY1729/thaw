//! Statements.

use super::func::lexical;
use super::*;

/// `range` without the parts in `holes`.
fn outside(range: (u32, u32), holes: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut holes = holes.to_vec();
    holes.sort_unstable();
    let mut out = Vec::new();
    let mut start = range.0;
    for (from, to) in holes {
        if from >= range.1 {
            break;
        }
        if to <= start {
            continue;
        }
        if from > start {
            out.push((start, from));
        }
        start = to;
    }
    if start < range.1 {
        out.push((start, range.1));
    }
    out
}

impl<'a> Compiler<'a> {
    /// Function declarations are created before the block's first statement.
    fn hoist(&mut self, stmts: &[&'a Stmt]) -> CompileResult<()> {
        for s in stmts {
            if let Stmt::Decl(Decl::Fn(f)) = s {
                let name = f.ident.sym.to_string();
                let t = self.temp()?;
                self.function(&f.function, &name, FunctionKind::Normal, t)?;
                self.write(&name, t, true)?;
                self.release(t);
            }
        }
        Ok(())
    }

    /// The statements of a scope that is already open.
    pub(super) fn statements(&mut self, stmts: &[&'a Stmt]) -> CompileResult<()> {
        self.hoist(stmts)?;
        for s in stmts {
            self.stmt(s)?;
        }
        Ok(())
    }

    pub(super) fn body(
        &mut self,
        params: &[String],
        vars: Vec<String>,
        stmts: &[&'a Stmt],
    ) -> CompileResult<()> {
        self.prologue(params, vars, stmts)?;
        self.statements(stmts)
    }

    fn block(&mut self, stmts: &'a [Stmt]) -> CompileResult<()> {
        let stmts: Vec<&'a Stmt> = stmts.iter().collect();
        let mark = self.mark();
        let env = self.open(lexical(&stmts))?;
        self.statements(&stmts)?;
        self.close(env);
        self.release(mark);
        Ok(())
    }

    fn var_decl(&mut self, v: &'a VarDecl) -> CompileResult<()> {
        if !matches!(
            v.kind,
            VarDeclKind::Var | VarDeclKind::Let | VarDeclKind::Const
        ) {
            return unsupported("using declaration");
        }
        for d in &v.decls {
            if d.init.is_none() && v.kind == VarDeclKind::Var {
                continue;
            }
            let t = self.temp()?;
            let name = match &d.name {
                Pat::Ident(i) => i.id.sym.to_string(),
                _ => String::new(),
            };
            match &d.init {
                Some(e) => self.named(e, &name, t)?,
                None => {
                    self.emit(Op::Undefined { d: t });
                }
            }
            self.pattern(&d.name, t, true)?;
            self.release(t);
        }
        Ok(())
    }

    /// Leave everything from `exits[target]` up: pop environments and run finalizers. Returns the `try`s left and
    /// where each was left, for [`Compiler::left`].
    pub(super) fn leave(&mut self, target: usize) -> CompileResult<Vec<(usize, u32)>> {
        let mut tries = Vec::new();
        for i in (target..self.b().exits.len()).rev() {
            match &self.b().exits[i] {
                Exit::Env => {
                    self.emit(Op::PopEnv);
                }
                Exit::Loop { .. } => {}
                Exit::Try {
                    finalizer, scopes, ..
                } => {
                    let (finalizer, scopes) = (*finalizer, *scopes);
                    tries.push((i, self.here()));
                    if let Some(block) = finalizer {
                        // compile the finalizer as if outside the `try`
                        let exits = self.b().exits.split_off(i);
                        let inner = self.b().scopes.split_off(scopes);
                        let result = self.block(&block.stmts);
                        self.b().exits.extend(exits);
                        self.b().scopes.extend(inner);
                        result?;
                    }
                }
            }
        }
        Ok(tries)
    }

    /// The jump that leaves has been emitted: what `leave` added is outside those `try`s.
    pub(super) fn left(&mut self, tries: Vec<(usize, u32)>) {
        let end = self.here();
        for (i, start) in tries {
            if let Exit::Try { holes, .. } = &mut self.b().exits[i] {
                holes.push((start, end));
            }
        }
    }

    fn exit_to(&mut self, label: Option<&Ident>, is_continue: bool) -> CompileResult<()> {
        let label = label.map(|l| l.sym.to_string());
        let target = self.b().exits.iter().rposition(|e| match e {
            Exit::Loop {
                labels,
                is_loop,
                breakable,
                ..
            } => match &label {
                Some(l) => labels.contains(l) && (!is_continue || *is_loop),
                None => {
                    if is_continue {
                        *is_loop
                    } else {
                        *breakable
                    }
                }
            },
            _ => false,
        });
        let Some(target) = target else {
            return unsupported("break or continue target");
        };
        let tries = self.leave(target + 1)?;
        let at = self.emit(Op::Jump { to: 0 });
        self.left(tries);
        if let Exit::Loop {
            breaks, continues, ..
        } = &mut self.b().exits[target]
        {
            if is_continue {
                continues.push(at);
            } else {
                breaks.push(at);
            }
        }
        Ok(())
    }

    fn open_loop(&mut self, labels: Vec<String>, is_loop: bool, breakable: bool) {
        self.b().exits.push(Exit::Loop {
            labels,
            breaks: Vec::new(),
            continues: Vec::new(),
            is_loop,
            breakable,
        });
    }

    fn close_loop(&mut self, brk: u32, cont: u32) {
        let Some(Exit::Loop {
            breaks, continues, ..
        }) = self.b().exits.pop()
        else {
            unreachable!("a loop on top");
        };
        breaks.into_iter().for_each(|at| self.patch(at, brk));
        continues.into_iter().for_each(|at| self.patch(at, cont));
    }

    pub(super) fn stmt(&mut self, s: &'a Stmt) -> CompileResult<()> {
        let mark = self.mark();
        self.labelled(s, Vec::new())?;
        // declarations keep their registers until their scope closes
        self.release(mark);
        Ok(())
    }

    /// The jump taken when `e` is falsy.
    pub(super) fn condition(&mut self, e: &'a Expr) -> CompileResult<usize> {
        let mark = self.mark();
        let t = self.operand(e)?;
        self.release(mark);
        Ok(self.emit(Op::JumpFalse { c: t, to: 0 }))
    }

    fn labelled(&mut self, s: &'a Stmt, mut labels: Vec<String>) -> CompileResult<()> {
        match s {
            Stmt::Empty(_) | Stmt::Debugger(_) => {}
            Stmt::Expr(e) => self.effect(&e.expr)?,
            Stmt::Block(b) if labels.is_empty() => self.block(&b.stmts)?,
            Stmt::Block(b) => {
                self.open_loop(labels, false, false);
                self.block(&b.stmts)?;
                let end = self.here();
                self.close_loop(end, end);
            }
            Stmt::Decl(Decl::Var(v)) => self.var_decl(v)?,
            Stmt::Decl(Decl::Fn(_)) => {}
            Stmt::Decl(Decl::Class(c)) => {
                let name = c.ident.sym.to_string();
                let t = self.temp()?;
                self.class(&c.class, &name, true, t)?;
                self.write(&name, t, true)?;
            }
            Stmt::Decl(_) => return unsupported("TypeScript declaration"),
            Stmt::Return(r) => {
                let t = self.temp()?;
                match &r.arg {
                    Some(e) => self.expr(e, t)?,
                    None => {
                        self.emit(Op::Undefined { d: t });
                    }
                }
                let tries = self.leave(0)?;
                self.emit(Op::Return { s: t });
                self.left(tries);
            }
            Stmt::If(i) => {
                let skip = self.condition(&i.test)?;
                self.stmt(&i.cons)?;
                match &i.alt {
                    Some(alt) => {
                        let end = self.emit(Op::Jump { to: 0 });
                        let to = self.here();
                        self.patch(skip, to);
                        self.stmt(alt)?;
                        let to = self.here();
                        self.patch(end, to);
                    }
                    None => {
                        let to = self.here();
                        self.patch(skip, to);
                    }
                }
            }
            Stmt::Labeled(l) => {
                labels.push(l.label.sym.to_string());
                return self.labelled(&l.body, labels);
            }
            Stmt::While(w) => {
                self.open_loop(labels, true, true);
                let top = self.here();
                let out = self.condition(&w.test)?;
                self.stmt(&w.body)?;
                self.emit(Op::Jump { to: top });
                let end = self.here();
                self.patch(out, end);
                self.close_loop(end, top);
            }
            Stmt::DoWhile(w) => {
                self.open_loop(labels, true, true);
                let top = self.here();
                self.stmt(&w.body)?;
                let cont = self.here();
                let t = self.operand(&w.test)?;
                self.emit(Op::JumpTrue { c: t, to: top });
                let end = self.here();
                self.close_loop(end, cont);
            }
            Stmt::For(f) => self.for_stmt(f, labels)?,
            Stmt::ForOf(f) => {
                if f.is_await {
                    return unsupported("for await");
                }
                self.for_each(&f.left, &f.right, &f.body, false, labels)?;
            }
            Stmt::ForIn(f) => self.for_each(&f.left, &f.right, &f.body, true, labels)?,
            Stmt::Switch(sw) => self.switch(sw, labels)?,
            Stmt::Break(b) => self.exit_to(b.label.as_ref(), false)?,
            Stmt::Continue(c) => self.exit_to(c.label.as_ref(), true)?,
            Stmt::Throw(t) => {
                let r = self.operand(&t.arg)?;
                self.emit(Op::Throw { s: r });
            }
            Stmt::Try(t) => self.try_stmt(t)?,
            Stmt::With(_) => return unsupported("with"),
        }
        Ok(())
    }

    fn for_stmt(&mut self, f: &'a ForStmt, labels: Vec<String>) -> CompileResult<()> {
        let names = match &f.init {
            Some(VarDeclOrExpr::VarDecl(v)) if v.kind != VarDeclKind::Var => {
                let kind = if v.kind == VarDeclKind::Const {
                    Kind::Const
                } else {
                    Kind::Let
                };
                let mut declared = Vec::new();
                v.decls
                    .iter()
                    .for_each(|d| pattern_names(&d.name, &mut declared));
                declared.into_iter().map(|n| (n, kind)).collect()
            }
            _ => Vec::new(),
        };
        let env = self.open(names)?;
        match &f.init {
            Some(VarDeclOrExpr::VarDecl(v)) => self.var_decl(v)?,
            Some(VarDeclOrExpr::Expr(e)) => self.effect(e)?,
            None => {}
        }
        self.open_loop(labels, true, true);
        let top = self.here();
        let out = match &f.test {
            Some(test) => Some(self.condition(test)?),
            None => None,
        };
        self.stmt(&f.body)?;
        let cont = self.here();
        if env {
            self.emit(Op::CopyEnv);
        }
        if let Some(update) = &f.update {
            self.effect(update)?;
        }
        self.emit(Op::Jump { to: top });
        let end = self.here();
        if let Some(out) = out {
            self.patch(out, end);
        }
        self.close_loop(end, cont);
        self.close(env);
        Ok(())
    }

    /// `for (head of/in right) body`.
    fn for_each(
        &mut self,
        head: &'a ForHead,
        right: &'a Expr,
        body: &'a Stmt,
        keys: bool,
        labels: Vec<String>,
    ) -> CompileResult<()> {
        let source = self.operand(right)?;
        let it = self.temp()?;
        if keys {
            self.emit(Op::Keys { d: it, s: source });
        } else {
            self.emit(Op::Iterator { d: it, s: source });
        }
        let i = self.temp()?;
        self.emit(Op::Int { d: i, i: 0 });
        let item = self.temp()?;
        self.open_loop(labels, true, true);
        let top = self.here();
        self.emit(Op::Next { d: item, it, i });
        let out = self.emit(Op::Jump { to: 0 });
        // each iteration has its own `let` and `const` bindings
        match head {
            ForHead::VarDecl(v) => {
                let Some(d) = v.decls.first() else {
                    return unsupported("empty for head");
                };
                let mut names = Vec::new();
                if v.kind != VarDeclKind::Var {
                    let kind = if v.kind == VarDeclKind::Const {
                        Kind::Const
                    } else {
                        Kind::Let
                    };
                    let mut declared = Vec::new();
                    pattern_names(&d.name, &mut declared);
                    names = declared.into_iter().map(|n| (n, kind)).collect();
                }
                let mark = self.mark();
                let env = self.open(names)?;
                self.pattern(&d.name, item, true)?;
                self.stmt(body)?;
                self.close(env);
                self.release(mark);
            }
            ForHead::Pat(p) => {
                self.pattern(p, item, false)?;
                self.stmt(body)?;
            }
            ForHead::UsingDecl(_) => return unsupported("using declaration"),
        }
        self.emit(Op::Jump { to: top });
        let end = self.here();
        self.patch(out, end);
        self.close_loop(end, top);
        Ok(())
    }

    fn switch(&mut self, sw: &'a SwitchStmt, labels: Vec<String>) -> CompileResult<()> {
        let value = self.temp()?;
        self.expr(&sw.discriminant, value)?;
        let stmts: Vec<&'a Stmt> = sw.cases.iter().flat_map(|c| c.cons.iter()).collect();
        let env = self.open(lexical(&stmts))?;
        self.open_loop(labels, false, true);
        self.hoist(&stmts)?;
        let mut tests = Vec::new();
        for case in &sw.cases {
            let Some(test) = &case.test else {
                tests.push(None);
                continue;
            };
            let t = self.temp()?;
            self.expr(test, t)?;
            self.emit(Op::Binary {
                op: Binary::StrictEq,
                d: t,
                a: t,
            });
            self.emit(Op::Rhs { b: value });
            tests.push(Some(self.emit(Op::JumpTrue { c: t, to: 0 })));
            self.release(t);
        }
        let none = self.emit(Op::Jump { to: 0 });
        let mut default = None;
        for (case, test) in sw.cases.iter().zip(tests) {
            let to = self.here();
            match test {
                Some(at) => self.patch(at, to),
                None => default = Some(to),
            }
            // a `let` of an earlier case may be unset here
            if let Some(scope) = self.b().scopes.last_mut() {
                scope
                    .names
                    .values_mut()
                    .for_each(|b| b.ready = b.kind == Kind::Var);
            }
            for s in &case.cons {
                self.stmt(s)?;
            }
        }
        let end = self.here();
        self.patch(none, default.unwrap_or(end));
        self.close_loop(end, end);
        self.close(env);
        Ok(())
    }

    fn try_stmt(&mut self, t: &'a TryStmt) -> CompileResult<()> {
        // the environment at entry, restored by whichever handler runs
        let saved = self.temp()?;
        let env_reg = self.b().env_reg;
        self.emit(Op::Mov {
            d: saved,
            s: env_reg,
        });
        let thrown = self.temp()?;
        let scopes = self.b().scopes.len();
        self.b().exits.push(Exit::Try {
            finalizer: t.finalizer.as_ref(),
            scopes,
            holes: Vec::new(),
        });
        let at = self.b().exits.len() - 1;
        let holes = |c: &mut Self| match &c.b().exits[at] {
            Exit::Try { holes, .. } => holes.clone(),
            _ => unreachable!("this try"),
        };

        let start = self.here();
        self.block(&t.block.stmts)?;
        let mut over = None;
        if let Some(handler) = &t.handler {
            let end = self.here();
            over = Some(self.emit(Op::Jump { to: 0 }));
            let target = self.here();
            for (start, end) in outside((start, end), &holes(self)) {
                self.b().handlers.push(Handler {
                    start,
                    end,
                    target,
                    reg: thrown,
                });
            }
            self.emit(Op::Mov {
                d: env_reg,
                s: saved,
            });
            let mark = self.mark();
            let env = match &handler.param {
                Some(p) => {
                    let mut names = Vec::new();
                    pattern_names(p, &mut names);
                    let env = self.open(names.into_iter().map(|n| (n, Kind::Let)).collect())?;
                    self.pattern(p, thrown, true)?;
                    env
                }
                None => false,
            };
            self.block(&handler.body.stmts)?;
            if handler.param.is_some() {
                self.close(env);
            }
            self.release(mark);
        }
        let end = self.here();
        let left = holes(self);
        self.b().exits.pop();
        if let Some(at) = over {
            self.patch(at, end);
        }
        if let Some(finalizer) = &t.finalizer {
            self.block(&finalizer.stmts)?;
            let past = self.emit(Op::Jump { to: 0 });
            let target = self.here();
            for (start, end) in outside((start, end), &left) {
                self.b().handlers.push(Handler {
                    start,
                    end,
                    target,
                    reg: thrown,
                });
            }
            self.emit(Op::Mov {
                d: env_reg,
                s: saved,
            });
            self.block(&finalizer.stmts)?;
            self.emit(Op::Throw { s: thrown });
            let to = self.here();
            self.patch(past, to);
        }
        Ok(())
    }
}
