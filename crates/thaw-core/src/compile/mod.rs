//! swc AST -> register bytecode, one pass per function.
//!
//! A frame's registers: `0` the callee, `1` `this`, then the parameters, then the current environment, then locals
//! and temporaries. A binding lives in a register unless a nested function mentions its name, in which case it lives
//! in an environment cell of its scope (`this` included, which is how arrows see it).

mod expr;
mod func;
mod stmt;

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
    JumpNotUndefined {
        c: Reg,
        to: u32,
    },
    JumpNullish {
        c: Reg,
        to: u32,
    },
    /// Define an enumerable own data property (object literals and fields), past any setter.
    Define {
        o: Reg,
        k: Reg,
        v: Reg,
    },
    /// A method or accessor of a literal or class: `f` gets `o` as its home for `super`.
    DefineMethod {
        o: Reg,
        k: Reg,
        f: Reg,
        kind: MethodKind,
    },
    /// `Define` with a constant key.
    DefineProp {
        o: Reg,
        k: u16,
        v: Reg,
    },
    /// TypeError if `r` is null or undefined (destructuring).
    CheckObject {
        r: Reg,
    },
    /// An array to iterate `s` by: itself, or the code points of a string.
    Iterable {
        d: Reg,
        s: Reg,
    },
    /// An array of the enumerable string keys of `s` and its prototypes.
    /// A regular expression literal: its source and flags are constants.
    Regexp {
        d: Reg,
        source: u16,
        flags: u16,
    },
    /// The value the prelude registered under this number.
    Intrinsic {
        d: Reg,
        which: u8,
    },
    /// The end of a generator's or async function's entry: return the generator object, or the promise.
    Generator {
        asynchronous: bool,
    },
    /// Suspend with the value in `s`. `next(v)` resumes at `to` and `return(v)` at the instruction after this one,
    /// both with `v` in `d`; `throw(v)` throws as from here.
    Yield {
        d: Reg,
        s: Reg,
        to: u32,
    },
    /// `__proto__` in a literal: `v` becomes the prototype of `o` if it is an object or null.
    SetProto {
        o: Reg,
        v: Reg,
    },
    /// What `super` in the closure `f` refers from: `o`.
    SetHome {
        f: Reg,
        o: Reg,
    },
    /// A new private name, described by the constant `k`.
    PrivateName {
        d: Reg,
        k: u16,
    },
    /// Add the private member `k` to `o`: a field (`kind` 0), a method (1), or a getter in `v` and a setter in the
    /// register after it (2).
    DefinePrivate {
        o: Reg,
        k: Reg,
        v: Reg,
        kind: u8,
    },
    /// What a `for`-`of` steps over: an array, or an iterator object.
    Iterator {
        d: Reg,
        s: Reg,
    },
    Keys {
        d: Reg,
        s: Reg,
    },
    /// If `it[i]` exists, store it in `d`, advance `i` and skip the next instruction (the exit jump).
    Next {
        d: Reg,
        it: Reg,
        i: Reg,
    },
    /// The elements of `s` from `from` on.
    Rest {
        d: Reg,
        s: Reg,
        from: u16,
    },
    /// The own enumerable properties of `s` whose keys are not in the array `except`.
    ObjectRest {
        d: Reg,
        s: Reg,
        except: Reg,
    },
    /// Copy the own enumerable properties of `s` onto `o`.
    Spread {
        o: Reg,
        s: Reg,
    },
    PushSpread {
        a: Reg,
        s: Reg,
    },
    /// `Call` with the arguments taken from the array `args`.
    CallSpread {
        d: Reg,
        base: Reg,
        args: Reg,
    },
    NewSpread {
        d: Reg,
        base: Reg,
        args: Reg,
    },
    /// `super(...)`: the parent constructor's result becomes register 1.
    Super {
        base: Reg,
        argc: u16,
    },
    SuperSpread {
        base: Reg,
        args: Reg,
    },
    /// `super[k]`.
    SuperGet {
        d: Reg,
        k: Reg,
    },
    /// Link the constructor `c` to its prototype chain; `parent` is a hole without `extends`.
    Class {
        c: Reg,
        parent: Reg,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MethodKind {
    /// `{ m() {} }`
    Method,
    Get,
    Set,
    /// The class forms are not enumerable.
    ClassMethod,
    ClassGet,
    ClassSet,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FunctionKind {
    Normal,
    Arrow,
    Method,
    /// A class constructor.
    Base,
    /// A constructor of a class with `extends`.
    Derived,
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

impl Function {
    fn empty() -> Function {
        Function {
            name: Vec::new(),
            code: Vec::new(),
            constants: Vec::new(),
            handlers: Vec::new(),
            params: 0,
            length: 0,
            rest: false,
            arguments: false,
            registers: 0,
            kind: FunctionKind::Normal,
            strict: false,
            generator: false,
            is_async: false,
        }
    }
}

pub(crate) struct Function {
    pub name: Vec<u16>,
    pub code: Vec<Op>,
    pub constants: Vec<Constant>,
    pub handlers: Vec<Handler>,
    pub params: u16,
    /// `length`: the parameters before the first default or rest.
    pub length: u16,
    /// The last parameter collects the remaining arguments.
    pub rest: bool,
    /// The parameter after that collects all of them.
    pub arguments: bool,
    pub registers: u16,
    pub kind: FunctionKind,
    pub strict: bool,
    pub generator: bool,
    pub is_async: bool,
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
enum Exit<'a> {
    Loop {
        labels: Vec<String>,
        breaks: Vec<usize>,
        continues: Vec<usize>,
        is_loop: bool,
        breakable: bool,
    },
    Env,
    Try {
        finalizer: Option<&'a BlockStmt>,
        /// Scopes open outside the `try`, for compiling its finalizer elsewhere.
        scopes: usize,
        /// Code inside the `try`'s range that has left it.
        holes: Vec<(u32, u32)>,
    },
}

/// What a constructor adds to each instance.
#[derive(Clone)]
enum Field<'a> {
    Public(&'a PropName),
    /// The name with its `#`.
    Private(String),
    /// A private method or accessor, made once per class and kept in bindings named after it.
    Method(String, bool),
}

struct Builder<'a> {
    code: Vec<Op>,
    constants: Vec<Constant>,
    handlers: Vec<Handler>,
    scopes: Vec<Scope>,
    captured: HashSet<String>,
    exits: Vec<Exit<'a>>,
    kind: FunctionKind,
    /// The instance fields a constructor initializes.
    fields: Vec<(Field<'a>, Option<&'a Expr>)>,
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
    // constructors and field initializers are not `Function` nodes: take a whole class as nested
    fn visit_class(&mut self, c: &Class) {
        self.depth += 1;
        c.visit_children_with(self);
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
            v.decls
                .iter()
                .for_each(|d| pattern_names(&d.name, &mut self.0));
        }
        v.visit_children_with(self);
    }
}

pub(crate) struct Compiler<'a> {
    pub functions: Vec<Function>,
    stack: Vec<Builder<'a>>,
}

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// The names a binding pattern declares.
fn pattern_names(p: &Pat, out: &mut Vec<String>) {
    match p {
        Pat::Ident(i) => out.push(i.id.sym.to_string()),
        Pat::Assign(a) => pattern_names(&a.left, out),
        Pat::Rest(r) => pattern_names(&r.arg, out),
        Pat::Array(a) => a.elems.iter().flatten().for_each(|p| pattern_names(p, out)),
        Pat::Object(o) => {
            for prop in &o.props {
                match prop {
                    ObjectPatProp::KeyValue(kv) => pattern_names(&kv.value, out),
                    ObjectPatProp::Assign(a) => out.push(a.key.id.sym.to_string()),
                    ObjectPatProp::Rest(r) => pattern_names(&r.arg, out),
                }
            }
        }
        Pat::Invalid(_) | Pat::Expr(_) => {}
    }
}

impl<'a> Compiler<'a> {
    pub fn program(module: &'a Module) -> CompileResult<Vec<Function>> {
        let mut c = Compiler {
            functions: Vec::new(),
            stack: Vec::new(),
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
        c.functions.push(Function::empty());
        c.enter(0, captures.names, FunctionKind::Normal, &stmts);
        c.body(&[], vars.0, &stmts)?;
        let mut done = c.finish(Vec::new())?;
        done.params = 0;
        c.functions[0] = done;
        Ok(c.functions)
    }

    fn enter(
        &mut self,
        params: u16,
        captured: HashSet<String>,
        kind: FunctionKind,
        stmts: &[&Stmt],
    ) {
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
            kind,
            fields: Vec::new(),
            strict,
            env_reg,
            next: env_reg + 1,
            max: env_reg + 1,
        });
    }

    fn finish(&mut self, name: Vec<u16>) -> CompileResult<Function> {
        let t = self.temp()?;
        self.emit(Op::Undefined { d: t });
        self.emit(Op::Return { s: t });
        let b = self.stack.pop().expect("a builder");
        Ok(Function {
            name,
            code: b.code,
            constants: b.constants,
            handlers: b.handlers,
            params: b.env_reg - 2,
            length: b.env_reg - 2,
            rest: false,
            arguments: false,
            registers: b.max,
            kind: b.kind,
            strict: b.strict,
            generator: false,
            is_async: false,
        })
    }

    fn b(&mut self) -> &mut Builder<'a> {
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
            | Op::JumpNotNullish { to: t, .. }
            | Op::JumpNullish { to: t, .. }
            | Op::JumpNotUndefined { to: t, .. }
            | Op::Yield { to: t, .. } => *t = to,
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
}
