//! swc AST -> register bytecode, one pass per function.
//!
//! A frame's registers: `0` the callee, `1` `this`, then the parameters, then the current environment, then locals
//! and temporaries. A binding lives in a register unless a nested function mentions its name, in which case it lives
//! in an environment cell of its scope (`this` included, which is how arrows see it).

use std::collections::{HashMap, HashSet};

use thaw_parser::ast::Function as Function_;
use thaw_parser::ast::*;
use thaw_parser::common::Spanned;

use swc_ecma_visit::{Visit, VisitWith};

pub(crate) type Reg = u16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Binary {
    Mul,
    Div,
    Mod,
    Exp,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    In,
    InstanceOf,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unary {
    Neg,
    Plus,
    Not,
    BitNot,
    TypeOf,
    /// ToNumber, for `++` and `--`.
    Number,
    /// ToString, for template literals.
    String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Op {
    Const {
        d: Reg,
        k: u32,
    },
    Int {
        d: Reg,
        i: i32,
    },
    Undefined {
        d: Reg,
    },
    Null {
        d: Reg,
    },
    Bool {
        d: Reg,
        b: bool,
    },
    /// The hole that marks a binding not yet initialized.
    Hole {
        d: Reg,
    },
    Mov {
        d: Reg,
        s: Reg,
    },
    Add {
        d: Reg,
        a: Reg,
        b: Reg,
    },
    Sub {
        d: Reg,
        a: Reg,
        b: Reg,
    },
    Lt {
        d: Reg,
        a: Reg,
        b: Reg,
    },
    Binary {
        op: Binary,
        d: Reg,
        a: Reg,
    },
    /// The right operand of the `Binary` before it.
    Rhs {
        b: Reg,
    },
    Unary {
        op: Unary,
        d: Reg,
        a: Reg,
    },
    Jump {
        to: u32,
    },
    JumpFalse {
        c: Reg,
        to: u32,
    },
    JumpTrue {
        c: Reg,
        to: u32,
    },
    JumpNotNullish {
        c: Reg,
        to: u32,
    },
    Global {
        d: Reg,
        k: u32,
    },
    GlobalOrUndefined {
        d: Reg,
        k: u32,
    },
    SetGlobal {
        s: Reg,
        k: u32,
    },
    Env {
        d: Reg,
        depth: u16,
        index: u16,
    },
    SetEnv {
        s: Reg,
        depth: u16,
        index: u16,
    },
    /// A new environment of `size` bindings, all holes, inside the current one.
    PushEnv {
        size: u16,
    },
    PopEnv,
    /// A fresh copy of the current environment (`let` in a `for` loop, per iteration).
    CopyEnv,
    /// ReferenceError if `r` is the hole.
    CheckInit {
        r: Reg,
        k: u32,
    },
    ThrowConstAssign,
    GetProp {
        d: Reg,
        o: Reg,
        k: u16,
    },
    SetProp {
        o: Reg,
        k: u16,
        v: Reg,
    },
    GetElem {
        d: Reg,
        o: Reg,
        i: Reg,
    },
    SetElem {
        o: Reg,
        i: Reg,
        v: Reg,
    },
    DeleteElem {
        d: Reg,
        o: Reg,
        i: Reg,
    },
    NewObject {
        d: Reg,
        size: u16,
    },
    NewArray {
        d: Reg,
        size: u16,
    },
    Push {
        a: Reg,
        v: Reg,
    },
    Closure {
        d: Reg,
        f: u32,
    },
    /// `base` holds the callee, `base + 1` `this`, then `argc` arguments.
    Call {
        d: Reg,
        base: Reg,
        argc: u16,
    },
    New {
        d: Reg,
        base: Reg,
        argc: u16,
    },
    Return {
        s: Reg,
    },
    Throw {
        s: Reg,
    },
}

pub(crate) struct Handler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    /// Receives the thrown value.
    pub reg: Reg,
}

pub(crate) enum Constant {
    Number(f64),
    String(Vec<u16>),
    /// A property key or global name.
    Atom(Vec<u16>),
}

pub(crate) struct Function {
    pub name: Vec<u16>,
    pub code: Vec<Op>,
    pub constants: Vec<Constant>,
    pub handlers: Vec<Handler>,
    pub params: u16,
    pub registers: u16,
    pub arrow: bool,
    pub strict: bool,
}

pub(crate) type CompileResult<T> = Result<T, String>;

fn unsupported<T>(what: &str) -> CompileResult<T> {
    Err(format!("unsupported: {what}"))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Var,
    Let,
    Const,
}

#[derive(Clone, Copy)]
enum Place {
    Reg(Reg),
    Env(u16),
}

#[derive(Clone, Copy)]
struct Binding {
    place: Place,
    kind: Kind,
    /// Its declaration has been compiled, so a read in this function after it needs no check.
    ready: bool,
}

#[derive(Default)]
struct Scope {
    names: HashMap<String, Binding>,
    /// Bindings in this scope's environment; a scope with none has no environment.
    env: u16,
}

/// Something a `break`, `continue` or `return` has to leave.
enum Exit {
    Loop {
        labels: Vec<String>,
        breaks: Vec<usize>,
        continues: Vec<usize>,
        is_loop: bool,
        breakable: bool,
    },
    Env,
    /// Leaving a `try` with a finalizer early is not compiled yet.
    Finally,
}

struct Builder {
    code: Vec<Op>,
    constants: Vec<Constant>,
    handlers: Vec<Handler>,
    scopes: Vec<Scope>,
    captured: HashSet<String>,
    exits: Vec<Exit>,
    arrow: bool,
    strict: bool,
    env_reg: Reg,
    next: Reg,
    max: Reg,
}

/// Names mentioned inside functions nested in the visited one (`this` for an arrow's `this`).
#[derive(Default)]
struct Captures {
    depth: u32,
    names: HashSet<String>,
}

impl Visit for Captures {
    fn visit_function(&mut self, f: &Function_) {
        self.depth += 1;
        f.visit_children_with(self);
        self.depth -= 1;
    }
    fn visit_arrow_expr(&mut self, f: &ArrowExpr) {
        self.depth += 1;
        f.visit_children_with(self);
        self.depth -= 1;
    }
    fn visit_ident(&mut self, i: &Ident) {
        if self.depth > 0 {
            self.names.insert(i.sym.to_string());
        }
    }
    fn visit_this_expr(&mut self, _: &ThisExpr) {
        if self.depth > 0 {
            self.names.insert("this".into());
        }
    }
}

/// `var` names of a function body, through blocks and loops but not nested functions.
#[derive(Default)]
struct Vars(Vec<String>);

impl Visit for Vars {
    fn visit_function(&mut self, _: &Function_) {}
    fn visit_arrow_expr(&mut self, _: &ArrowExpr) {}
    fn visit_var_decl(&mut self, v: &VarDecl) {
        if v.kind == VarDeclKind::Var {
            for d in &v.decls {
                if let Pat::Ident(i) = &d.name {
                    self.0.push(i.id.sym.to_string());
                }
            }
        }
        v.visit_children_with(self);
    }
}

pub(crate) struct Compiler<'a> {
    pub functions: Vec<Function>,
    stack: Vec<Builder>,
    source: std::marker::PhantomData<&'a ()>,
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn declared_name(p: &Pat) -> CompileResult<String> {
    match p {
        Pat::Ident(i) => Ok(i.id.sym.to_string()),
        _ => unsupported("destructuring, default or rest pattern"),
    }
}

impl<'a> Compiler<'a> {
    pub fn program(module: &'a Module) -> CompileResult<Vec<Function>> {
        let mut c = Compiler {
            functions: Vec::new(),
            stack: Vec::new(),
            source: std::marker::PhantomData,
        };
        let stmts: Vec<&'a Stmt> = module
            .body
            .iter()
            .map(|item| match item {
                ModuleItem::Stmt(s) => Ok(s),
                ModuleItem::ModuleDecl(_) => unsupported("module syntax"),
            })
            .collect::<CompileResult<_>>()?;
        let mut captures = Captures::default();
        let mut vars = Vars::default();
        for s in &stmts {
            s.visit_with(&mut captures);
            s.visit_with(&mut vars);
        }
        // function 0 is the script
        c.functions.push(Function {
            name: Vec::new(),
            code: Vec::new(),
            constants: Vec::new(),
            handlers: Vec::new(),
            params: 0,
            registers: 0,
            arrow: false,
            strict: false,
        });
        c.enter(0, captures.names, false, &stmts);
        c.body(&[], vars.0, &stmts)?;
        let done = c.finish(Vec::new(), 0, false)?;
        c.functions[0] = done;
        Ok(c.functions)
    }

    fn enter(&mut self, params: u16, captured: HashSet<String>, arrow: bool, stmts: &[&Stmt]) {
        // the directive prologue: leading string statements
        let strict = self.stack.last().is_some_and(|b| b.strict)
            || stmts
                .iter()
                .map_while(|s| match s {
                    Stmt::Expr(e) => match &*e.expr {
                        Expr::Lit(Lit::Str(s)) => Some(s),
                        _ => None,
                    },
                    _ => None,
                })
                .any(|s| s.value.as_str() == Some("use strict"));
        let env_reg = 2 + params;
        self.stack.push(Builder {
            code: Vec::new(),
            constants: Vec::new(),
            handlers: Vec::new(),
            scopes: Vec::new(),
            captured,
            exits: Vec::new(),
            arrow,
            strict,
            env_reg,
            next: env_reg + 1,
            max: env_reg + 1,
        });
    }

    fn finish(&mut self, name: Vec<u16>, params: u16, arrow: bool) -> CompileResult<Function> {
        let t = self.temp()?;
        self.emit(Op::Undefined { d: t });
        self.emit(Op::Return { s: t });
        let b = self.stack.pop().expect("a builder");
        Ok(Function {
            strict: b.strict,
            name,
            code: b.code,
            constants: b.constants,
            handlers: b.handlers,
            params,
            registers: b.max,
            arrow,
        })
    }

    fn b(&mut self) -> &mut Builder {
        self.stack.last_mut().expect("a builder")
    }

    fn emit(&mut self, op: Op) -> usize {
        let code = &mut self.b().code;
        code.push(op);
        code.len() - 1
    }

    fn here(&mut self) -> u32 {
        self.b().code.len() as u32
    }

    fn patch(&mut self, at: usize, to: u32) {
        match &mut self.b().code[at] {
            Op::Jump { to: t }
            | Op::JumpFalse { to: t, .. }
            | Op::JumpTrue { to: t, .. }
            | Op::JumpNotNullish { to: t, .. } => *t = to,
            other => unreachable!("not a jump: {other:?}"),
        }
    }

    fn temp(&mut self) -> CompileResult<Reg> {
        let b = self.b();
        let r = b.next;
        if r >= u16::MAX - 1 {
            return Err("function needs too many registers".into());
        }
        b.next += 1;
        b.max = b.max.max(b.next);
        Ok(r)
    }

    fn mark(&mut self) -> Reg {
        self.b().next
    }

    /// Give back the temporaries made since `mark`.
    fn release(&mut self, mark: Reg) {
        self.b().next = mark;
    }

    fn constant(&mut self, c: Constant) -> u32 {
        let pool = &mut self.b().constants;
        let same = pool.iter().position(|have| match (have, &c) {
            (Constant::Atom(a), Constant::Atom(b)) | (Constant::String(a), Constant::String(b)) => {
                a == b
            }
            _ => false,
        });
        same.unwrap_or_else(|| {
            pool.push(c);
            pool.len() - 1
        }) as u32
    }

    fn atom(&mut self, name: &str) -> u32 {
        self.constant(Constant::Atom(units(name)))
    }

    fn key(&mut self, name: &str) -> CompileResult<u16> {
        u16::try_from(self.atom(name)).map_err(|_| "function has too many constants".into())
    }

    // ---- scopes

    /// Open a scope declaring `names`; returns whether it made an environment.
    fn open(&mut self, names: Vec<(String, Kind)>) -> CompileResult<bool> {
        let mut scope = Scope::default();
        for (name, kind) in names {
            if scope.names.contains_key(&name) {
                continue;
            }
            let place = if self.b().captured.contains(&name) {
                scope.env += 1;
                Place::Env(scope.env - 1)
            } else {
                Place::Reg(self.temp()?)
            };
            scope.names.insert(
                name,
                Binding {
                    place,
                    kind,
                    ready: kind == Kind::Var,
                },
            );
        }
        let env = scope.env;
        if env > 0 {
            self.emit(Op::PushEnv { size: env });
        }
        let mut inits: Vec<(Place, Kind)> =
            scope.names.values().map(|b| (b.place, b.kind)).collect();
        inits.sort_by_key(|(p, _)| match *p {
            Place::Reg(r) => r as u32,
            Place::Env(i) => 1 << 16 | i as u32,
        });
        self.b().scopes.push(scope);
        for (place, kind) in inits {
            match (place, kind) {
                (Place::Reg(r), Kind::Var) => {
                    self.emit(Op::Undefined { d: r });
                }
                (Place::Reg(r), _) => {
                    self.emit(Op::Hole { d: r });
                }
                (Place::Env(index), Kind::Var) => {
                    let t = self.temp()?;
                    self.emit(Op::Undefined { d: t });
                    self.emit(Op::SetEnv {
                        s: t,
                        depth: 0,
                        index,
                    });
                    self.release(t);
                }
                _ => {}
            }
        }
        if env > 0 {
            self.b().exits.push(Exit::Env);
        }
        Ok(env > 0)
    }

    fn close(&mut self, env: bool) {
        self.b().scopes.pop();
        if env {
            self.b().exits.pop();
            self.emit(Op::PopEnv);
        }
    }

    /// Where `name` lives: its binding, the environments to walk, and whether it belongs to an outer function.
    fn resolve(&self, name: &str) -> Option<(Binding, u16, bool)> {
        let mut depth = 0;
        for (level, b) in self.stack.iter().rev().enumerate() {
            for scope in b.scopes.iter().rev() {
                if let Some(&binding) = scope.names.get(name) {
                    return Some((binding, depth, level > 0));
                }
                if scope.env > 0 {
                    depth += 1;
                }
            }
        }
        None
    }

    fn read(&mut self, name: &str, d: Reg) -> CompileResult<()> {
        let Some((binding, depth, outer)) = self.resolve(name) else {
            match name {
                "arguments" => return unsupported("arguments"),
                "undefined" => self.emit(Op::Undefined { d }),
                _ => {
                    let k = self.atom(name);
                    self.emit(Op::Global { d, k })
                }
            };
            return Ok(());
        };
        match binding.place {
            Place::Reg(s) => self.emit(Op::Mov { d, s }),
            Place::Env(index) => self.emit(Op::Env { d, depth, index }),
        };
        if binding.kind != Kind::Var && (outer || !binding.ready) {
            let k = self.atom(name);
            self.emit(Op::CheckInit { r: d, k });
        }
        Ok(())
    }

    /// Store `s` in `name`; `init` is its declaration.
    fn write(&mut self, name: &str, s: Reg, init: bool) -> CompileResult<()> {
        let Some((binding, depth, _)) = self.resolve(name) else {
            let k = self.atom(name);
            if self.b().strict {
                // ReferenceError unless the global exists
                let t = self.temp()?;
                self.emit(Op::Global { d: t, k });
                self.release(t);
            }
            self.emit(Op::SetGlobal { s, k });
            return Ok(());
        };
        if binding.kind == Kind::Const && !init {
            self.emit(Op::ThrowConstAssign);
            return Ok(());
        }
        if !init && binding.kind == Kind::Let && !binding.ready {
            let t = self.temp()?;
            self.read(name, t)?;
            self.release(t);
        }
        match binding.place {
            Place::Reg(d) => self.emit(Op::Mov { d, s }),
            Place::Env(index) => self.emit(Op::SetEnv { s, depth, index }),
        };
        if init {
            if let Some(b) = self
                .b()
                .scopes
                .iter_mut()
                .rev()
                .find_map(|sc| sc.names.get_mut(name))
            {
                b.ready = true;
            }
        }
        Ok(())
    }

    // ---- functions

    /// The names a statement list declares in its own block.
    fn lexical(stmts: &[&'a Stmt]) -> CompileResult<Vec<(String, Kind)>> {
        let mut names = Vec::new();
        for s in stmts {
            match s {
                Stmt::Decl(Decl::Var(v)) if v.kind != VarDeclKind::Var => {
                    let kind = if v.kind == VarDeclKind::Const {
                        Kind::Const
                    } else {
                        Kind::Let
                    };
                    for d in &v.decls {
                        names.push((declared_name(&d.name)?, kind));
                    }
                }
                Stmt::Decl(Decl::Fn(f)) => names.push((f.ident.sym.to_string(), Kind::Var)),
                _ => {}
            }
        }
        Ok(names)
    }

    /// Function declarations are created before the block's first statement.
    fn hoist(&mut self, stmts: &[&'a Stmt]) -> CompileResult<()> {
        for s in stmts {
            if let Stmt::Decl(Decl::Fn(f)) = s {
                let name = f.ident.sym.to_string();
                let t = self.temp()?;
                self.function(&f.function, &name, t)?;
                self.write(&name, t, true)?;
                self.release(t);
            }
        }
        Ok(())
    }

    /// The outermost scope of the current function and its statements.
    fn body(
        &mut self,
        params: &[String],
        vars: Vec<String>,
        stmts: &[&'a Stmt],
    ) -> CompileResult<()> {
        let mut names: Vec<(String, Kind)> = Vec::new();
        names.extend(params.iter().map(|p| (p.clone(), Kind::Var)));
        names.extend(vars.into_iter().map(|v| (v, Kind::Var)));
        names.extend(Self::lexical(stmts)?);
        if self.b().captured.contains("this") && self.stack.len() == 1 {
            names.push(("this".into(), Kind::Var));
        }
        // parameters already sit in their registers
        let env_params: Vec<(usize, &String)> = params
            .iter()
            .enumerate()
            .filter(|(_, p)| self.stack.last().is_some_and(|b| b.captured.contains(*p)))
            .collect();
        let reg_params: Vec<(usize, &String)> = params
            .iter()
            .enumerate()
            .filter(|(_, p)| !self.stack.last().is_some_and(|b| b.captured.contains(*p)))
            .collect();
        names.retain(|(n, _)| !reg_params.iter().any(|(_, p)| *p == n));
        self.open(names)?;
        for (i, p) in reg_params {
            let binding = Binding {
                place: Place::Reg(2 + i as u16),
                kind: Kind::Var,
                ready: true,
            };
            self.b()
                .scopes
                .last_mut()
                .expect("a scope")
                .names
                .insert(p.clone(), binding);
        }
        for (i, p) in env_params {
            self.write(p, 2 + i as u16, true)?;
        }
        if let Some((
            Binding {
                place: Place::Env(index),
                ..
            },
            depth,
            false,
        )) = self.resolve("this")
        {
            self.emit(Op::SetEnv { s: 1, depth, index });
        }
        self.hoist(stmts)?;
        for s in stmts {
            self.stmt(s)?;
        }
        Ok(())
    }

    fn function(&mut self, f: &'a Function_, name: &str, d: Reg) -> CompileResult<()> {
        if f.is_async || f.is_generator {
            return unsupported("async or generator function");
        }
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| declared_name(&p.pat))
            .collect::<CompileResult<_>>()?;
        let stmts: Vec<&'a Stmt> = f
            .body
            .as_ref()
            .map(|b| b.stmts.iter().collect())
            .unwrap_or_default();
        let mut captures = Captures::default();
        let mut vars = Vars::default();
        for s in &stmts {
            s.visit_with(&mut captures);
            s.visit_with(&mut vars);
        }
        self.enter(params.len() as u16, captures.names, false, &stmts);
        // `this` is a binding of every non-arrow function; it needs a slot only if an arrow reads it
        if self.b().captured.contains("this") {
            let depth_scope = vec![("this".to_string(), Kind::Var)];
            self.open(depth_scope)?;
        }
        self.body(&params, vars.0, &stmts)?;
        let done = self.finish(units(name), params.len() as u16, false)?;
        self.add(done, d);
        Ok(())
    }

    fn arrow(&mut self, f: &'a ArrowExpr, name: &str, d: Reg) -> CompileResult<()> {
        if f.is_async {
            return unsupported("async arrow");
        }
        let params: Vec<String> = f
            .params
            .iter()
            .map(declared_name)
            .collect::<CompileResult<_>>()?;
        let mut captures = Captures::default();
        let mut vars = Vars::default();
        f.body.visit_with(&mut captures);
        f.body.visit_with(&mut vars);
        let directives: Vec<&Stmt> = match &*f.body {
            ArrowFunctionBody::FunctionBody(block) => block.stmts.iter().collect(),
            ArrowFunctionBody::Expr(_) => Vec::new(),
        };
        self.enter(params.len() as u16, captures.names, true, &directives);
        match &*f.body {
            ArrowFunctionBody::FunctionBody(block) => {
                let stmts: Vec<&'a Stmt> = block.stmts.iter().collect();
                self.body(&params, vars.0, &stmts)?;
            }
            ArrowFunctionBody::Expr(e) => {
                self.body(&params, vars.0, &[])?;
                let t = self.temp()?;
                self.expr(e, t)?;
                self.emit(Op::Return { s: t });
            }
        }
        let done = self.finish(units(name), params.len() as u16, true)?;
        self.add(done, d);
        Ok(())
    }

    fn add(&mut self, function: Function, d: Reg) {
        self.functions.push(function);
        let f = self.functions.len() as u32 - 1;
        self.emit(Op::Closure { d, f });
    }

    // ---- statements

    fn block(&mut self, stmts: &'a [Stmt]) -> CompileResult<()> {
        let stmts: Vec<&'a Stmt> = stmts.iter().collect();
        let mark = self.mark();
        let env = self.open(Self::lexical(&stmts)?)?;
        self.hoist(&stmts)?;
        for s in stmts {
            self.stmt(s)?;
        }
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
            let name = declared_name(&d.name)?;
            if d.init.is_none() && v.kind == VarDeclKind::Var {
                continue;
            }
            let t = self.temp()?;
            match &d.init {
                Some(e) => self.named(e, &name, t)?,
                None => {
                    self.emit(Op::Undefined { d: t });
                }
            }
            self.write(&name, t, true)?;
            self.release(t);
        }
        Ok(())
    }

    /// An expression whose anonymous function takes `name`.
    fn named(&mut self, e: &'a Expr, name: &str, d: Reg) -> CompileResult<()> {
        match e {
            Expr::Arrow(a) => self.arrow(a, name, d),
            Expr::Fn(f) if f.ident.is_none() => self.function(&f.function, name, d),
            _ => self.expr(e, d),
        }
    }

    /// Pop the environments between here and exit `target`.
    fn leave(&mut self, target: usize) {
        let envs = self.b().exits[target..]
            .iter()
            .filter(|e| matches!(e, Exit::Env))
            .count();
        for _ in 0..envs {
            self.emit(Op::PopEnv);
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
        if self.b().exits[target + 1..]
            .iter()
            .any(|e| matches!(e, Exit::Finally))
        {
            return unsupported("break or continue through finally");
        }
        self.leave(target + 1);
        let at = self.emit(Op::Jump { to: 0 });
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

    fn stmt(&mut self, s: &'a Stmt) -> CompileResult<()> {
        let mark = self.mark();
        self.labelled(s, Vec::new())?;
        // declarations keep their registers until their scope closes
        self.release(mark);
        Ok(())
    }

    fn condition(&mut self, e: &'a Expr) -> CompileResult<usize> {
        let mark = self.mark();
        let t = self.temp()?;
        self.expr(e, t)?;
        self.release(mark);
        Ok(self.emit(Op::JumpFalse { c: t, to: 0 }))
    }

    fn labelled(&mut self, s: &'a Stmt, mut labels: Vec<String>) -> CompileResult<()> {
        match s {
            Stmt::Empty(_) | Stmt::Debugger(_) => {}
            Stmt::Expr(e) => self.effect(&e.expr)?,
            Stmt::Block(b) if labels.is_empty() => self.block(&b.stmts)?,
            Stmt::Decl(Decl::Var(v)) => self.var_decl(v)?,
            Stmt::Decl(Decl::Fn(_)) => {}
            Stmt::Decl(_) => return unsupported("class or TypeScript declaration"),
            Stmt::Return(r) => {
                let t = self.temp()?;
                match &r.arg {
                    Some(e) => self.expr(e, t)?,
                    None => {
                        self.emit(Op::Undefined { d: t });
                    }
                }
                if self.b().exits.iter().any(|e| matches!(e, Exit::Finally)) {
                    return unsupported("return through finally");
                }
                self.emit(Op::Return { s: t });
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
                let t = self.temp()?;
                self.expr(&w.test, t)?;
                self.emit(Op::JumpTrue { c: t, to: top });
                let end = self.here();
                self.close_loop(end, cont);
            }
            Stmt::For(f) => {
                let names = match &f.init {
                    Some(VarDeclOrExpr::VarDecl(v)) if v.kind != VarDeclKind::Var => {
                        let kind = if v.kind == VarDeclKind::Const {
                            Kind::Const
                        } else {
                            Kind::Let
                        };
                        v.decls
                            .iter()
                            .map(|d| Ok((declared_name(&d.name)?, kind)))
                            .collect::<CompileResult<Vec<_>>>()?
                    }
                    _ => Vec::new(),
                };
                let env = self.open(names)?;
                match &f.init {
                    Some(VarDeclOrExpr::VarDecl(v)) => self.var_decl(v)?,
                    Some(VarDeclOrExpr::Expr(e)) => {
                        let t = self.temp()?;
                        self.expr(e, t)?;
                    }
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
            }
            Stmt::Switch(sw) => {
                let value = self.temp()?;
                self.expr(&sw.discriminant, value)?;
                let stmts: Vec<&'a Stmt> = sw.cases.iter().flat_map(|c| c.cons.iter()).collect();
                let env = self.open(Self::lexical(&stmts)?)?;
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
                    for scope in self.b().scopes.last_mut().into_iter() {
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
            }
            Stmt::Break(b) => self.exit_to(b.label.as_ref(), false)?,
            Stmt::Continue(c) => self.exit_to(c.label.as_ref(), true)?,
            Stmt::Throw(t) => {
                let r = self.temp()?;
                self.expr(&t.arg, r)?;
                self.emit(Op::Throw { s: r });
            }
            Stmt::Try(t) => self.try_stmt(t)?,
            Stmt::Block(b) => {
                self.open_loop(labels, false, false);
                self.block(&b.stmts)?;
                let end = self.here();
                self.close_loop(end, end);
            }
            Stmt::ForIn(_) => return unsupported("for-in"),
            Stmt::ForOf(_) => return unsupported("for-of"),
            Stmt::With(_) => return unsupported("with"),
        }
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
        if t.finalizer.is_some() {
            self.b().exits.push(Exit::Finally);
        }
        let start = self.here();
        self.block(&t.block.stmts)?;
        if let Some(handler) = &t.handler {
            let end = self.here();
            let over = self.emit(Op::Jump { to: 0 });
            let target = self.here();
            self.b().handlers.push(Handler {
                start,
                end,
                target,
                reg: thrown,
            });
            self.emit(Op::Mov {
                d: env_reg,
                s: saved,
            });
            let mark = self.mark();
            let env = match &handler.param {
                Some(p) => {
                    let name = declared_name(p)?;
                    let env = self.open(vec![(name.clone(), Kind::Let)])?;
                    self.write(&name, thrown, true)?;
                    env
                }
                None => false,
            };
            self.block(&handler.body.stmts)?;
            if handler.param.is_some() {
                self.close(env);
            }
            self.release(mark);
            let to = self.here();
            self.patch(over, to);
        }
        if let Some(finalizer) = &t.finalizer {
            let end = self.here();
            self.b().exits.pop();
            self.block(&finalizer.stmts)?;
            let over = self.emit(Op::Jump { to: 0 });
            let target = self.here();
            self.b().handlers.push(Handler {
                start,
                end,
                target,
                reg: thrown,
            });
            self.emit(Op::Mov {
                d: env_reg,
                s: saved,
            });
            self.block(&finalizer.stmts)?;
            self.emit(Op::Throw { s: thrown });
            let to = self.here();
            self.patch(over, to);
        }
        Ok(())
    }

    // ---- expressions

    /// Compile `e` into register `d`.
    fn expr(&mut self, e: &'a Expr, d: Reg) -> CompileResult<()> {
        let mark = self.mark();
        self.expr_inner(e, d)?;
        self.release(mark);
        Ok(())
    }

    /// The register of an initialized local of this function: usable as an operand or a target without a copy.
    fn local(&mut self, name: &str) -> Option<(Reg, Kind)> {
        match self.resolve(name)? {
            (
                Binding {
                    place: Place::Reg(r),
                    kind,
                    ready: true,
                },
                _,
                false,
            ) => Some((r, kind)),
            _ => None,
        }
    }

    /// An operand that needs no code of its own. Valid only while nothing compiled after it assigns variables.
    fn direct(&mut self, e: &'a Expr) -> Option<Reg> {
        match e {
            Expr::Ident(i) => self.local(&i.sym).map(|(r, _)| r),
            _ => None,
        }
    }

    /// `a op b`: the registers holding the operands, evaluated left to right.
    fn operands(&mut self, a: &'a Expr, b: &'a Expr) -> CompileResult<(Reg, Reg)> {
        // a right side that can assign would change a left operand used in place
        let inert = matches!(b, Expr::Ident(_) | Expr::Lit(_));
        let left = match self.direct(a).filter(|_| inert) {
            Some(r) => r,
            None => self.operand(a)?,
        };
        let right = match self.direct(b) {
            Some(r) => r,
            None => self.operand(b)?,
        };
        Ok((left, right))
    }

    /// Compile `e` for its effect alone.
    fn effect(&mut self, e: &'a Expr) -> CompileResult<()> {
        let mark = self.mark();
        match e {
            Expr::Update(u) => {
                if let Expr::Ident(i) = &*u.arg {
                    if let Some((r, Kind::Var | Kind::Let)) = self.local(&i.sym) {
                        let one = self.temp()?;
                        self.emit(Op::Int { d: one, i: 1 });
                        self.emit(Op::Unary {
                            op: Unary::Number,
                            d: r,
                            a: r,
                        });
                        let op = if u.op == UpdateOp::PlusPlus {
                            BinaryOp::Add
                        } else {
                            BinaryOp::Sub
                        };
                        self.binary(op, r, r, one)?;
                        self.release(mark);
                        return Ok(());
                    }
                }
            }
            Expr::Assign(a) => {
                if let (AssignTarget::Simple(SimpleAssignTarget::Ident(i)), Some(op)) =
                    (&a.left, a.op.to_update())
                {
                    let logical = matches!(
                        op,
                        BinaryOp::LogicalOr | BinaryOp::LogicalAnd | BinaryOp::NullishCoalescing
                    );
                    let inert = matches!(&*a.right, Expr::Ident(_) | Expr::Lit(_));
                    if let Some((r, Kind::Var | Kind::Let)) =
                        self.local(&i.id.sym).filter(|_| !logical && inert)
                    {
                        let b = match self.direct(&a.right) {
                            Some(b) => b,
                            None => self.operand(&a.right)?,
                        };
                        self.binary(op, r, r, b)?;
                        self.release(mark);
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
        let t = self.temp()?;
        self.expr(e, t)?;
        self.release(mark);
        Ok(())
    }

    fn operand(&mut self, e: &'a Expr) -> CompileResult<Reg> {
        let r = self.temp()?;
        self.expr(e, r)?;
        Ok(r)
    }

    fn string(&mut self, units: Vec<u16>, d: Reg) {
        let k = self.constant(Constant::String(units));
        self.emit(Op::Const { d, k });
    }

    fn number(&mut self, n: f64, d: Reg) {
        if n as i32 as f64 == n && (n != 0.0 || n.is_sign_positive()) {
            self.emit(Op::Int { d, i: n as i32 });
        } else {
            let k = self.constant(Constant::Number(n));
            self.emit(Op::Const { d, k });
        }
    }

    fn property_name(&mut self, p: &'a PropName, d: Reg) -> CompileResult<()> {
        match p {
            PropName::Ident(i) => self.string(units(&i.sym), d),
            PropName::Str(s) => self.string(s.value.to_ill_formed_utf16().collect(), d),
            PropName::Num(n) => self.number(n.value, d),
            PropName::Computed(c) => self.expr(&c.expr, d)?,
            PropName::BigInt(_) => return unsupported("bigint"),
        }
        Ok(())
    }

    /// The object and key of a member expression, in two registers.
    fn member_parts(&mut self, m: &'a MemberExpr) -> CompileResult<(Reg, Reg)> {
        let o = self.operand(&m.obj)?;
        let k = self.temp()?;
        match &m.prop {
            MemberProp::Ident(i) => self.string(units(&i.sym), k),
            MemberProp::Computed(c) => self.expr(&c.expr, k)?,
            MemberProp::PrivateName(_) => return unsupported("private name"),
        }
        Ok((o, k))
    }

    fn member(&mut self, m: &'a MemberExpr, o: Reg, d: Reg) -> CompileResult<()> {
        match &m.prop {
            MemberProp::Ident(i) => {
                let k = self.key(&i.sym)?;
                self.emit(Op::GetProp { d, o, k });
            }
            MemberProp::Computed(c) => {
                let i = self.operand(&c.expr)?;
                self.emit(Op::GetElem { d, o, i });
            }
            MemberProp::PrivateName(_) => return unsupported("private name"),
        }
        Ok(())
    }

    fn binary(&mut self, op: BinaryOp, d: Reg, a: Reg, b: Reg) -> CompileResult<()> {
        use BinaryOp as B;
        let op = match op {
            B::Add => {
                self.emit(Op::Add { d, a, b });
                return Ok(());
            }
            B::Sub => {
                self.emit(Op::Sub { d, a, b });
                return Ok(());
            }
            B::Lt => {
                self.emit(Op::Lt { d, a, b });
                return Ok(());
            }
            B::Mul => Binary::Mul,
            B::Div => Binary::Div,
            B::Mod => Binary::Mod,
            B::Exp => Binary::Exp,
            B::BitAnd => Binary::BitAnd,
            B::BitOr => Binary::BitOr,
            B::BitXor => Binary::BitXor,
            B::LShift => Binary::Shl,
            B::RShift => Binary::Shr,
            B::ZeroFillRShift => Binary::UShr,
            B::LtEq => Binary::Le,
            B::Gt => Binary::Gt,
            B::GtEq => Binary::Ge,
            B::EqEq => Binary::Eq,
            B::NotEq => Binary::Ne,
            B::EqEqEq => Binary::StrictEq,
            B::NotEqEq => Binary::StrictNe,
            B::In => Binary::In,
            B::InstanceOf => Binary::InstanceOf,
            B::LogicalOr | B::LogicalAnd | B::NullishCoalescing => unreachable!("short-circuit"),
        };
        self.emit(Op::Binary { op, d, a });
        self.emit(Op::Rhs { b });
        Ok(())
    }

    /// Jump past the right side of a short-circuit operator, with the left side in `d`.
    fn short_circuit(&mut self, op: BinaryOp, d: Reg) -> Option<usize> {
        match op {
            BinaryOp::LogicalOr => Some(self.emit(Op::JumpTrue { c: d, to: 0 })),
            BinaryOp::LogicalAnd => Some(self.emit(Op::JumpFalse { c: d, to: 0 })),
            BinaryOp::NullishCoalescing => Some(self.emit(Op::JumpNotNullish { c: d, to: 0 })),
            _ => None,
        }
    }

    fn arguments(&mut self, args: &'a [ExprOrSpread]) -> CompileResult<u16> {
        for arg in args {
            if arg.spread.is_some() {
                return unsupported("spread argument");
            }
            let r = self.temp()?;
            self.expr(&arg.expr, r)?;
        }
        u16::try_from(args.len()).map_err(|_| "too many arguments".into())
    }

    /// `d` is written last: it may be a register the expression still reads.
    fn expr_inner(&mut self, e: &'a Expr, d: Reg) -> CompileResult<()> {
        match e {
            Expr::Paren(p) => self.expr(&p.expr, d)?,
            Expr::Lit(lit) => match lit {
                Lit::Str(s) => self.string(s.value.to_ill_formed_utf16().collect(), d),
                Lit::Num(n) => self.number(n.value, d),
                Lit::Bool(b) => {
                    self.emit(Op::Bool { d, b: b.value });
                }
                Lit::Null(_) => {
                    self.emit(Op::Null { d });
                }
                _ => return unsupported("bigint, regexp or JSX literal"),
            },
            Expr::Ident(i) => self.read(&i.sym, d)?,
            Expr::This(_) => {
                // an arrow's `this` is a binding of an enclosing function
                if self.b().arrow {
                    self.read("this", d)?;
                } else {
                    self.emit(Op::Mov { d, s: 1 });
                }
            }
            Expr::Arrow(a) => self.arrow(a, "", d)?,
            Expr::Fn(f) => match &f.ident {
                None => self.function(&f.function, "", d)?,
                Some(id) => {
                    // the name is visible inside the function only
                    let name = id.sym.to_string();
                    self.b().captured.insert(name.clone());
                    let env = self.open(vec![(name.clone(), Kind::Let)])?;
                    let t = self.temp()?;
                    self.function(&f.function, &name, t)?;
                    self.write(&name, t, true)?;
                    self.close(env);
                    self.emit(Op::Mov { d, s: t });
                }
            },
            Expr::Tpl(t) => {
                let acc = self.temp()?;
                for (i, q) in t.quasis.iter().enumerate() {
                    let Some(cooked) = &q.cooked else {
                        return unsupported("invalid template escape");
                    };
                    let part = self.temp()?;
                    self.string(cooked.to_ill_formed_utf16().collect(), part);
                    if i == 0 {
                        self.emit(Op::Mov { d: acc, s: part });
                    } else {
                        self.emit(Op::Add {
                            d: acc,
                            a: acc,
                            b: part,
                        });
                    }
                    if let Some(e) = t.exprs.get(i) {
                        self.expr(e, part)?;
                        self.emit(Op::Unary {
                            op: Unary::String,
                            d: part,
                            a: part,
                        });
                        self.emit(Op::Add {
                            d: acc,
                            a: acc,
                            b: part,
                        });
                    }
                    self.release(part);
                }
                self.emit(Op::Mov { d, s: acc });
            }
            Expr::Array(a) => {
                let t = self.temp()?;
                self.emit(Op::NewArray {
                    d: t,
                    size: a.elems.len().min(u16::MAX as usize) as u16,
                });
                for el in &a.elems {
                    let Some(el) = el else {
                        return unsupported("array hole");
                    };
                    if el.spread.is_some() {
                        return unsupported("spread element");
                    }
                    let mark = self.mark();
                    let v = self.operand(&el.expr)?;
                    self.emit(Op::Push { a: t, v });
                    self.release(mark);
                }
                self.emit(Op::Mov { d, s: t });
            }
            Expr::Object(o) => {
                let t = self.temp()?;
                self.emit(Op::NewObject {
                    d: t,
                    size: o.props.len().min(64) as u16,
                });
                for p in &o.props {
                    let PropOrSpread::Prop(p) = p else {
                        return unsupported("object spread");
                    };
                    let mark = self.mark();
                    let k = self.temp()?;
                    let v = self.temp()?;
                    match &**p {
                        Prop::Shorthand(i) => {
                            self.string(units(&i.sym), k);
                            self.read(&i.sym, v)?;
                        }
                        Prop::KeyValue(kv) => {
                            if matches!(&kv.key, PropName::Ident(i) if &*i.sym == "__proto__") {
                                return unsupported("__proto__ in a literal");
                            }
                            self.property_name(&kv.key, k)?;
                            let name = match &kv.key {
                                PropName::Ident(i) => i.sym.to_string(),
                                _ => String::new(),
                            };
                            self.named(&kv.value, &name, v)?;
                        }
                        Prop::Method(m) => {
                            self.property_name(&m.key, k)?;
                            let name = match &m.key {
                                PropName::Ident(i) => i.sym.to_string(),
                                _ => String::new(),
                            };
                            self.function(&m.function, &name, v)?;
                        }
                        _ => return unsupported("accessor in an object literal"),
                    }
                    let name: Option<String> = match &**p {
                        Prop::Shorthand(i) => Some(i.sym.to_string()),
                        Prop::KeyValue(KeyValueProp {
                            key: PropName::Ident(i),
                            ..
                        })
                        | Prop::Method(MethodProp {
                            key: PropName::Ident(i),
                            ..
                        }) => Some(i.sym.to_string()),
                        _ => None,
                    };
                    match name {
                        Some(name) => {
                            let name = self.key(&name)?;
                            self.emit(Op::SetProp { o: t, k: name, v });
                        }
                        None => {
                            self.emit(Op::SetElem { o: t, i: k, v });
                        }
                    }
                    self.release(mark);
                }
                self.emit(Op::Mov { d, s: t });
            }
            Expr::Member(m) => {
                let o = self.operand(&m.obj)?;
                self.member(m, o, d)?;
            }
            Expr::Seq(s) => {
                for e in &s.exprs {
                    self.expr(e, d)?;
                }
            }
            Expr::Cond(c) => {
                let skip = self.condition(&c.test)?;
                self.expr(&c.cons, d)?;
                let end = self.emit(Op::Jump { to: 0 });
                let to = self.here();
                self.patch(skip, to);
                self.expr(&c.alt, d)?;
                let to = self.here();
                self.patch(end, to);
            }
            Expr::Unary(u) => match u.op {
                UnaryOp::Delete => {
                    let Expr::Member(m) = &*u.arg else {
                        return unsupported("delete of a non-member");
                    };
                    let (o, i) = self.member_parts(m)?;
                    self.emit(Op::DeleteElem { d, o, i });
                }
                UnaryOp::Void => {
                    self.expr(&u.arg, d)?;
                    self.emit(Op::Undefined { d });
                }
                op => {
                    let a = self.temp()?;
                    let global = match &*u.arg {
                        Expr::Ident(i)
                            if op == UnaryOp::TypeOf && self.resolve(&i.sym).is_none() =>
                        {
                            Some(i)
                        }
                        _ => None,
                    };
                    match global {
                        Some(i) if &*i.sym != "undefined" => {
                            let k = self.atom(&i.sym);
                            self.emit(Op::GlobalOrUndefined { d: a, k });
                        }
                        _ => self.expr(&u.arg, a)?,
                    }
                    let op = match op {
                        UnaryOp::Minus => Unary::Neg,
                        UnaryOp::Plus => Unary::Plus,
                        UnaryOp::Bang => Unary::Not,
                        UnaryOp::Tilde => Unary::BitNot,
                        UnaryOp::TypeOf => Unary::TypeOf,
                        UnaryOp::Void | UnaryOp::Delete => unreachable!(),
                    };
                    self.emit(Op::Unary { op, d, a });
                }
            },
            Expr::Bin(b) => {
                if matches!(
                    b.op,
                    BinaryOp::LogicalOr | BinaryOp::LogicalAnd | BinaryOp::NullishCoalescing
                ) {
                    let t = self.operand(&b.left)?;
                    let skip = self
                        .short_circuit(b.op, t)
                        .expect("a short-circuit operator");
                    self.expr(&b.right, t)?;
                    let to = self.here();
                    self.patch(skip, to);
                    self.emit(Op::Mov { d, s: t });
                } else {
                    let (a, c) = self.operands(&b.left, &b.right)?;
                    self.binary(b.op, d, a, c)?;
                }
            }
            Expr::Update(u) => {
                let old = self.temp()?;
                let one = self.temp()?;
                let new = self.temp()?;
                self.emit(Op::Int { d: one, i: 1 });
                let op = if u.op == UpdateOp::PlusPlus {
                    BinaryOp::Add
                } else {
                    BinaryOp::Sub
                };
                match &*u.arg {
                    Expr::Ident(i) => {
                        self.read(&i.sym, old)?;
                        self.emit(Op::Unary {
                            op: Unary::Number,
                            d: old,
                            a: old,
                        });
                        self.binary(op, new, old, one)?;
                        self.write(&i.sym, new, false)?;
                    }
                    Expr::Member(m) => {
                        let (o, k) = self.member_parts(m)?;
                        self.emit(Op::GetElem { d: old, o, i: k });
                        self.emit(Op::Unary {
                            op: Unary::Number,
                            d: old,
                            a: old,
                        });
                        self.binary(op, new, old, one)?;
                        self.emit(Op::SetElem { o, i: k, v: new });
                    }
                    _ => return unsupported("update target"),
                }
                self.emit(Op::Mov {
                    d,
                    s: if u.prefix { new } else { old },
                });
            }
            Expr::Assign(a) => self.assign(a, d)?,
            Expr::Call(c) => {
                let Callee::Expr(callee) = &c.callee else {
                    return unsupported("super or import call");
                };
                let base = self.temp()?;
                let this = self.temp()?;
                let mut callee: &'a Expr = callee;
                while let Expr::Paren(p) = callee {
                    callee = &p.expr;
                }
                match callee {
                    Expr::Member(m) => {
                        self.expr(&m.obj, this)?;
                        self.member(m, this, base)?;
                    }
                    Expr::Ident(i) if &*i.sym == "eval" => return unsupported("eval"),
                    _ => {
                        self.expr(callee, base)?;
                        self.emit(Op::Undefined { d: this });
                    }
                }
                // the arguments must follow `this` directly
                self.b().next = this + 1;
                let argc = self.arguments(&c.args)?;
                self.emit(Op::Call { d, base, argc });
            }
            Expr::New(n) => {
                let base = self.temp()?;
                let this = self.temp()?;
                self.expr(&n.callee, base)?;
                self.emit(Op::Undefined { d: this });
                self.b().next = this + 1;
                let argc = self.arguments(n.args.as_deref().unwrap_or(&[]))?;
                self.emit(Op::New { d, base, argc });
            }
            Expr::Class(_) => return unsupported("class"),
            Expr::Await(_) | Expr::Yield(_) => return unsupported("await or yield"),
            Expr::OptChain(_) => return unsupported("optional chaining"),
            other => return unsupported(&format!("expression at byte {}", other.span().lo.0)),
        }
        Ok(())
    }

    fn assign(&mut self, a: &'a AssignExpr, d: Reg) -> CompileResult<()> {
        let op = a.op.to_update();
        let v = self.temp()?;
        match &a.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(i)) => {
                let name = i.id.sym.to_string();
                match op {
                    None => self.named(&a.right, &name, v)?,
                    Some(op) => {
                        self.read(&name, v)?;
                        match self.short_circuit(op, v) {
                            Some(skip) => {
                                self.named(&a.right, &name, v)?;
                                self.write(&name, v, false)?;
                                let to = self.here();
                                self.patch(skip, to);
                                self.emit(Op::Mov { d, s: v });
                                return Ok(());
                            }
                            None => {
                                let r = self.operand(&a.right)?;
                                self.binary(op, v, v, r)?;
                            }
                        }
                    }
                }
                self.write(&name, v, false)?;
            }
            AssignTarget::Simple(SimpleAssignTarget::Member(m)) => {
                let (o, k) = self.member_parts(m)?;
                match op {
                    None => self.expr(&a.right, v)?,
                    Some(op) => {
                        self.emit(Op::GetElem { d: v, o, i: k });
                        match self.short_circuit(op, v) {
                            Some(skip) => {
                                self.expr(&a.right, v)?;
                                self.emit(Op::SetElem { o, i: k, v });
                                let to = self.here();
                                self.patch(skip, to);
                                self.emit(Op::Mov { d, s: v });
                                return Ok(());
                            }
                            None => {
                                let r = self.operand(&a.right)?;
                                self.binary(op, v, v, r)?;
                            }
                        }
                    }
                }
                match (&m.prop, op) {
                    (MemberProp::Ident(i), None) => {
                        let k = self.key(&i.sym)?;
                        self.emit(Op::SetProp { o, k, v });
                    }
                    _ => {
                        self.emit(Op::SetElem { o, i: k, v });
                    }
                }
            }
            _ => return unsupported("destructuring or super assignment"),
        }
        self.emit(Op::Mov { d, s: v });
        Ok(())
    }
}
