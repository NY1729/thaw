//! Functions, classes and binding patterns.

use super::*;

/// What a function is made from.
enum Static<'a> {
    Field(Field<'a>, Option<&'a Expr>),
    Block(&'a StaticBlock),
}

pub(super) struct Source<'a> {
    pub params: Vec<&'a Pat>,
    pub body: Body<'a>,
    pub kind: FunctionKind,
    pub name: String,
    pub generator: bool,
    pub is_async: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Body<'a> {
    Block(&'a [Stmt]),
    Expr(&'a Expr),
}

/// A statement list's declarations of its own block.
pub(super) fn lexical(stmts: &[&Stmt]) -> Vec<(String, Kind)> {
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
                    let mut declared = Vec::new();
                    pattern_names(&d.name, &mut declared);
                    names.extend(declared.into_iter().map(|n| (n, kind)));
                }
            }
            Stmt::Decl(Decl::Fn(f)) => names.push((f.ident.sym.to_string(), Kind::Var)),
            Stmt::Decl(Decl::Class(c)) => names.push((c.ident.sym.to_string(), Kind::Let)),
            _ => {}
        }
    }
    names
}

#[derive(Default)]
struct Uses {
    this: bool,
    names: HashSet<String>,
}

impl Visit for Uses {
    fn visit_this_expr(&mut self, _: &ThisExpr) {
        self.this = true;
    }
    fn visit_ident(&mut self, i: &Ident) {
        self.names.insert(i.sym.to_string());
    }
}

impl<'a> Compiler<'a> {
    pub(super) fn function(
        &mut self,
        f: &'a Function_,
        name: &str,
        kind: FunctionKind,
        d: Reg,
    ) -> CompileResult<()> {
        if f.is_async && f.is_generator {
            return unsupported("async generator function");
        }
        let source = Source {
            params: f.params.iter().map(|p| &p.pat).collect(),
            body: Body::Block(f.body.as_ref().map_or(&[], |b| &b.stmts)),
            kind,
            name: name.to_string(),
            generator: f.is_generator,
            is_async: f.is_async,
        };
        self.compile_function(source, Vec::new(), d)
    }

    pub(super) fn arrow(&mut self, f: &'a ArrowExpr, name: &str, d: Reg) -> CompileResult<()> {
        let source = Source {
            params: f.params.iter().collect(),
            body: match &*f.body {
                ArrowFunctionBody::FunctionBody(block) => Body::Block(&block.stmts),
                ArrowFunctionBody::Expr(e) => Body::Expr(e),
            },
            kind: FunctionKind::Arrow,
            name: name.to_string(),
            generator: false,
            is_async: f.is_async,
        };
        self.compile_function(source, Vec::new(), d)
    }

    /// Compile a function and leave its closure in `d`.
    fn compile_function(
        &mut self,
        source: Source<'a>,
        fields: Vec<(Field<'a>, Option<&'a Expr>)>,
        d: Reg,
    ) -> CompileResult<()> {
        let stmts: Vec<&'a Stmt> = match source.body {
            Body::Block(stmts) => stmts.iter().collect(),
            Body::Expr(_) => Vec::new(),
        };
        let mut captures = Captures::default();
        let mut vars = Vars::default();
        for s in &stmts {
            s.visit_with(&mut captures);
            s.visit_with(&mut vars);
        }
        if let Body::Expr(e) = source.body {
            e.visit_with(&mut captures);
        }
        for p in &source.params {
            p.visit_with(&mut captures);
        }
        for (_, value) in &fields {
            if let Some(value) = value {
                value.visit_with(&mut captures);
            }
        }

        // a simple parameter is its register; any other is destructured from it on entry
        let rest = source
            .params
            .last()
            .is_some_and(|p| matches!(p, Pat::Rest(_)));
        let length = source
            .params
            .iter()
            .position(|p| matches!(p, Pat::Assign(_) | Pat::Rest(_)))
            .unwrap_or(source.params.len());
        let mut registers = Vec::new();
        let mut patterns = Vec::new();
        let mut declared = Vec::new();
        for (i, p) in source.params.iter().enumerate() {
            let p: &'a Pat = match p {
                Pat::Rest(r) => &r.arg,
                p => p,
            };
            match p {
                Pat::Ident(id) => registers.push(id.id.sym.to_string()),
                Pat::Assign(a)
                    if matches!(&*a.right, Expr::Ident(i) if i.sym == *"undefined")
                        && matches!(&*a.left, Pat::Ident(_)) =>
                {
                    let Pat::Ident(id) = &*a.left else {
                        unreachable!("an identifier")
                    };
                    registers.push(id.id.sym.to_string())
                }
                p => {
                    registers.push(format!("%{i}"));
                    pattern_names(p, &mut declared);
                    patterns.push((i as Reg + 2, p));
                }
            }
        }

        // `arguments` arrives as one more parameter
        let mut arguments = false;
        if source.kind != FunctionKind::Arrow {
            let mut uses = Uses::default();
            stmts.iter().for_each(|s| s.visit_with(&mut uses));
            source.params.iter().for_each(|p| p.visit_with(&mut uses));
            let mut own = registers.clone();
            own.extend(vars.0.iter().cloned());
            own.extend(declared.iter().cloned());
            own.extend(lexical(&stmts).into_iter().map(|(n, _)| n));
            arguments = uses.names.contains("arguments") && !own.iter().any(|n| n == "arguments");
            if arguments {
                registers.push("arguments".to_string());
            }
        }
        let params = u16::try_from(registers.len()).map_err(|_| "too many parameters")?;
        self.enter(params, captures.names, source.kind, &stmts);
        self.b().fields = fields;
        let mut vars = vars.0;
        vars.extend(declared);
        // `this` is a binding of every non-arrow function; it needs a slot only if an arrow reads it
        if source.kind != FunctionKind::Arrow && self.b().captured.contains("this") {
            self.open(vec![("this".to_string(), Kind::Var)])?;
        }
        self.prologue(&registers, vars, &stmts)?;
        for (register, p) in patterns {
            self.pattern(p, register, true)?;
        }
        if source.kind == FunctionKind::Base {
            self.fields()?;
        }
        if source.generator || source.is_async {
            self.emit(Op::Generator {
                asynchronous: source.is_async,
            });
        }
        self.statements(&stmts)?;
        if let Body::Expr(e) = source.body {
            let t = self.operand(e)?;
            self.emit(Op::Return { s: t });
        }
        let mut done = self.finish(units(&source.name))?;
        done.rest = rest;
        done.generator = source.generator;
        done.is_async = source.is_async;
        done.arguments = arguments;
        done.length = length as u16;
        self.functions.push(done);
        let f = self.functions.len() as u32 - 1;
        self.emit(Op::Closure { d, f });
        Ok(())
    }

    /// The outermost scope of the current function: its parameters, `var`s and declarations.
    pub(super) fn prologue(
        &mut self,
        params: &[String],
        vars: Vec<String>,
        stmts: &[&'a Stmt],
    ) -> CompileResult<()> {
        let captured: Vec<bool> = params
            .iter()
            .map(|p| self.b().captured.contains(p))
            .collect();
        let mut names: Vec<(String, Kind)> = Vec::new();
        names.extend(params.iter().map(|p| (p.clone(), Kind::Var)));
        names.extend(vars.into_iter().map(|v| (v, Kind::Var)));
        names.extend(lexical(stmts));
        if self.b().captured.contains("this") && self.stack.len() == 1 {
            names.push(("this".into(), Kind::Var));
        }
        // uncaptured parameters already sit in their registers
        names.retain(|(n, _)| !params.iter().zip(&captured).any(|(p, &c)| p == n && !c));
        self.open(names)?;
        for (i, (p, &captured)) in params.iter().zip(&captured).enumerate() {
            let register = 2 + i as u16;
            if captured {
                self.write(p, register, true)?;
            } else {
                let binding = Binding {
                    place: Place::Reg(register),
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
        }
        self.sync_this()?;
        Ok(())
    }

    /// Copy register 1 into the captured `this`, if the current function has one.
    pub(super) fn sync_this(&mut self) -> CompileResult<()> {
        if self.b().kind == FunctionKind::Arrow {
            return Ok(());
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
        Ok(())
    }

    /// Define the instance fields on `this`.
    pub(super) fn fields(&mut self) -> CompileResult<()> {
        let fields = self.b().fields.clone();
        if fields.is_empty() {
            return Ok(());
        }
        // an initializer sees the class's surroundings, not the constructor's parameters and locals
        let hidden: Vec<_> = self
            .b()
            .scopes
            .iter_mut()
            .map(|scope| {
                let mut names = std::mem::take(&mut scope.names);
                if let Some(this) = names.remove("this") {
                    scope.names.insert("this".to_string(), this);
                }
                names
            })
            .collect();
        for (field, value) in fields {
            self.field(1, field, value)?;
        }
        for (scope, names) in self.b().scopes.iter_mut().zip(hidden) {
            scope.names.extend(names);
        }
        Ok(())
    }

    fn field(&mut self, o: Reg, field: Field<'a>, value: Option<&'a Expr>) -> CompileResult<()> {
        let mark = self.mark();
        let k = self.temp()?;
        let v = self.temp()?;
        let setter = self.temp()?;
        let (name, kind) = match &field {
            Field::Public(key) => {
                self.property_name(key, k)?;
                (prop_name(key), None)
            }
            Field::Private(name) => {
                self.read(name, k)?;
                (name.clone(), Some(0))
            }
            Field::Method(name, accessor) => {
                self.read(name, k)?;
                if *accessor {
                    self.read(&format!("{name} get"), v)?;
                    self.read(&format!("{name} set"), setter)?;
                } else {
                    self.read(&format!("{name} method"), v)?;
                }
                (name.clone(), Some(1 + u8::from(*accessor)))
            }
        };
        if !matches!(field, Field::Method(..)) {
            match value {
                Some(e) => self.named(e, &name, v)?,
                None => {
                    self.emit(Op::Undefined { d: v });
                }
            }
        }
        match kind {
            Some(kind) => self.emit(Op::DefinePrivate { o, k, v, kind }),
            None => self.emit(Op::Define { o, k, v }),
        };
        self.release(mark);
        Ok(())
    }

    /// Bind `p` to the value in `src`; `init` for a declaration.
    pub(super) fn pattern(&mut self, p: &'a Pat, src: Reg, init: bool) -> CompileResult<()> {
        let mark = self.mark();
        match p {
            Pat::Ident(i) => self.write(&i.id.sym, src, init)?,
            // `x = undefined` gives the parameter nothing it does not have
            Pat::Assign(a) if matches!(&*a.right, Expr::Ident(i) if i.sym == *"undefined" && self.resolve(&i.sym).is_none()) => {
                self.pattern(&a.left, src, init)?
            }
            Pat::Assign(a) => {
                let t = self.temp()?;
                self.emit(Op::Mov { d: t, s: src });
                let skip = self.emit(Op::JumpNotUndefined { c: t, to: 0 });
                let name = match &*a.left {
                    Pat::Ident(i) => i.id.sym.to_string(),
                    _ => String::new(),
                };
                self.named(&a.right, &name, t)?;
                let to = self.here();
                self.patch(skip, to);
                self.pattern(&a.left, t, init)?;
            }
            Pat::Array(a) => self.array_pattern(a, src, init)?,
            Pat::Object(o) => self.object_pattern(o, src, init)?,
            Pat::Expr(e) => {
                let Expr::Member(m) = &**e else {
                    return unsupported("assignment target");
                };
                let (o, k) = self.member_parts(m)?;
                self.emit(Op::SetElem { o, i: k, v: src });
            }
            Pat::Rest(_) | Pat::Invalid(_) => return unsupported("pattern"),
        }
        self.release(mark);
        Ok(())
    }

    pub(super) fn array_pattern(
        &mut self,
        a: &'a ArrayPat,
        src: Reg,
        init: bool,
    ) -> CompileResult<()> {
        let mark = self.mark();
        let it = self.temp()?;
        self.emit(Op::Iterable { d: it, s: src });
        for (i, element) in a.elems.iter().enumerate() {
            let Some(element) = element else { continue };
            let v = self.temp()?;
            let from = u16::try_from(i).map_err(|_| "pattern too long")?;
            match element {
                Pat::Rest(r) => {
                    self.emit(Op::Rest { d: v, s: it, from });
                    self.pattern(&r.arg, v, init)?;
                }
                p => {
                    self.emit(Op::Int { d: v, i: i as i32 });
                    self.emit(Op::GetElem { d: v, o: it, i: v });
                    self.pattern(p, v, init)?;
                }
            }
        }
        self.release(mark);
        Ok(())
    }

    pub(super) fn object_pattern(
        &mut self,
        o: &'a ObjectPat,
        src: Reg,
        init: bool,
    ) -> CompileResult<()> {
        let mark = self.mark();
        self.emit(Op::CheckObject { r: src });
        let has_rest = o.props.iter().any(|p| matches!(p, ObjectPatProp::Rest(_)));
        let except = self.temp()?;
        if has_rest {
            self.emit(Op::NewArray {
                d: except,
                size: o.props.len() as u16,
            });
        }
        for prop in &o.props {
            let mark = self.mark();
            let v = self.temp()?;
            match prop {
                ObjectPatProp::KeyValue(kv) => {
                    let k = self.temp()?;
                    self.property_name(&kv.key, k)?;
                    if has_rest {
                        self.emit(Op::Push { a: except, v: k });
                    }
                    self.emit(Op::GetElem { d: v, o: src, i: k });
                    self.pattern(&kv.value, v, init)?;
                }
                ObjectPatProp::Assign(a) => {
                    let name = a.key.id.sym.to_string();
                    let k = self.temp()?;
                    self.string(units(&name), k);
                    if has_rest {
                        self.emit(Op::Push { a: except, v: k });
                    }
                    self.emit(Op::GetElem { d: v, o: src, i: k });
                    if let Some(default) = &a.value {
                        let skip = self.emit(Op::JumpNotUndefined { c: v, to: 0 });
                        self.named(default, &name, v)?;
                        let to = self.here();
                        self.patch(skip, to);
                    }
                    self.write(&name, v, init)?;
                }
                ObjectPatProp::Rest(r) => {
                    self.emit(Op::ObjectRest {
                        d: v,
                        s: src,
                        except,
                    });
                    self.pattern(&r.arg, v, init)?;
                }
            }
            self.release(mark);
        }
        self.release(mark);
        Ok(())
    }

    // ---- classes

    pub(super) fn class(
        &mut self,
        class: &'a Class,
        name: &str,
        binding: bool,
        d: Reg,
    ) -> CompileResult<()> {
        if !class.decorators.is_empty() {
            return unsupported("decorators");
        }
        // class code is strict
        let was_strict = std::mem::replace(&mut self.b().strict, true);
        // inside the class its name is a constant
        let scoped = binding && !name.is_empty();
        let mut env = false;
        if scoped {
            self.b().captured.insert(name.to_string());
            env = self.open(vec![(name.to_string(), Kind::Const)])?;
        }
        // the private names are bindings of the class scope, and so are its private methods
        let mut privates: Vec<(String, Kind)> = Vec::new();
        for member in &class.body {
            let name = match member {
                ClassMember::PrivateProp(p) => format!("#{}", p.key.name),
                ClassMember::PrivateMethod(m) => format!("#{}", m.key.name),
                _ => continue,
            };
            let parts = match member {
                ClassMember::PrivateMethod(m) if m.kind != thaw_parser::ast::MethodKind::Method => {
                    ["", " get", " set"].as_slice()
                }
                ClassMember::PrivateMethod(_) => &["", " method"],
                _ => &[""],
            };
            for part in parts {
                let binding = format!("{name}{part}");
                if !privates.iter().any(|(n, _)| *n == binding) {
                    self.b().captured.insert(binding.clone());
                    privates.push((binding, Kind::Var));
                }
            }
        }
        let private_env = !privates.is_empty();
        let has_env = if private_env {
            let names: Vec<String> = privates.iter().map(|(n, _)| n.clone()).collect();
            let opened = self.open(privates)?;
            for name in names.iter().filter(|n| !n.contains(' ')) {
                let mark = self.mark();
                let t = self.temp()?;
                let k = self.key(name)?;
                self.emit(Op::PrivateName { d: t, k });
                self.write(name, t, true)?;
                self.release(mark);
            }
            opened
        } else {
            false
        };
        let parent = self.temp()?;
        match &class.super_class {
            Some(e) => self.expr(e, parent)?,
            None => {
                self.emit(Op::Hole { d: parent });
            }
        }

        let mut constructor = None;
        let mut methods = Vec::new();
        let mut fields = Vec::new();
        let mut statics = Vec::new();
        let mut private_methods = Vec::new();
        for member in &class.body {
            match member {
                ClassMember::Constructor(c) => constructor = Some(c),
                ClassMember::Method(m) => methods.push(m),
                ClassMember::ClassProp(p) => {
                    if matches!(p.key, PropName::Computed(_)) || !p.decorators.is_empty() {
                        return unsupported("computed or decorated class field");
                    }
                    let value = p.value.as_deref();
                    if p.is_static {
                        statics.push(Static::Field(Field::Public(&p.key), value));
                    } else {
                        fields.push((Field::Public(&p.key), value));
                    }
                }
                ClassMember::PrivateProp(p) => {
                    let field = Field::Private(format!("#{}", p.key.name));
                    let value = p.value.as_deref();
                    if p.is_static {
                        statics.push(Static::Field(field, value));
                    } else {
                        fields.push((field, value));
                    }
                }
                ClassMember::PrivateMethod(m) => private_methods.push(m),
                ClassMember::StaticBlock(b) => statics.push(Static::Block(b)),
                ClassMember::Empty(_) => {}
                _ => return unsupported("class member"),
            }
        }

        let mut added: Vec<(Field<'a>, Option<&'a Expr>)> = Vec::new();
        let mut static_methods = Vec::new();
        for m in &private_methods {
            let name = format!("#{}", m.key.name);
            let field = Field::Method(name, m.kind != thaw_parser::ast::MethodKind::Method);
            let list = if m.is_static {
                &mut static_methods
            } else {
                &mut added
            };
            let known = list.iter().any(|(f, _)| match (f, &field) {
                (Field::Method(a, _), Field::Method(b, _)) => a == b,
                _ => false,
            });
            if !known {
                list.push((field, None));
            }
        }
        added.append(&mut fields);
        let fields = added;

        let derived = class.super_class.is_some();
        let kind = if derived {
            FunctionKind::Derived
        } else {
            FunctionKind::Base
        };
        let params: Vec<&'a Pat> = match constructor {
            Some(c) => c
                .params
                .iter()
                .map(|p| match p {
                    ParamOrTsParamProp::Param(p) => Ok(&p.pat),
                    _ => unsupported("parameter property"),
                })
                .collect::<CompileResult<_>>()?,
            None => Vec::new(),
        };
        let c = self.temp()?;
        match constructor {
            Some(found) => {
                let source = Source {
                    params,
                    body: Body::Block(found.body.as_ref().map_or(&[], |b| &b.stmts)),
                    kind,
                    name: name.to_string(),
                    generator: false,
                    is_async: false,
                };
                self.compile_function(source, fields, c)?;
            }
            None => self.default_constructor(name, kind, fields, c)?,
        }
        self.emit(Op::Class { c, parent });

        let prototype = self.temp()?;
        let k = self.key("prototype")?;
        self.emit(Op::GetProp {
            d: prototype,
            o: c,
            k,
        });
        for m in methods {
            let mark = self.mark();
            let k = self.temp()?;
            self.property_name(&m.key, k)?;
            let f = self.temp()?;
            self.function(&m.function, &prop_name(&m.key), FunctionKind::Method, f)?;
            let kind = match m.kind {
                thaw_parser::ast::MethodKind::Method => MethodKind::ClassMethod,
                thaw_parser::ast::MethodKind::Getter => MethodKind::ClassGet,
                thaw_parser::ast::MethodKind::Setter => MethodKind::ClassSet,
            };
            let o = if m.is_static { c } else { prototype };
            self.emit(Op::DefineMethod { o, k, f, kind });
            self.release(mark);
        }
        for m in private_methods {
            let mark = self.mark();
            let f = self.temp()?;
            let key = format!("#{}", m.key.name);
            self.function(&m.function, &key, FunctionKind::Method, f)?;
            let part = match m.kind {
                thaw_parser::ast::MethodKind::Method => "method",
                thaw_parser::ast::MethodKind::Getter => "get",
                thaw_parser::ast::MethodKind::Setter => "set",
            };
            let o = if m.is_static { c } else { prototype };
            self.emit(Op::SetHome { f, o });
            self.write(&format!("{key} {part}"), f, true)?;
            self.release(mark);
        }
        if scoped {
            self.write(name, c, true)?;
        }
        for (field, _) in static_methods {
            self.field(c, field, None)?;
        }
        for member in statics {
            match member {
                Static::Field(field, value) => {
                    let mut uses = Uses::default();
                    if let Some(value) = value {
                        value.visit_with(&mut uses);
                    }
                    if uses.this {
                        return unsupported("this in a static field");
                    }
                    self.field(c, field, value)?;
                }
                // a method of the class, called at once
                Static::Block(block) => {
                    let mark = self.mark();
                    let base = self.temp()?;
                    let this = self.temp()?;
                    let source = Source {
                        params: Vec::new(),
                        body: Body::Block(&block.body.stmts),
                        kind: FunctionKind::Method,
                        name: String::new(),
                        generator: false,
                        is_async: false,
                    };
                    self.compile_function(source, Vec::new(), base)?;
                    self.emit(Op::Mov { d: this, s: c });
                    self.emit(Op::SetHome { f: base, o: c });
                    self.emit(Op::Call {
                        d: base,
                        base,
                        argc: 0,
                    });
                    self.release(mark);
                }
            }
        }
        if scoped {
            self.close(env);
        }
        if private_env {
            self.close(has_env);
        }
        self.emit(Op::Mov { d, s: c });
        self.b().strict = was_strict;
        Ok(())
    }

    /// `constructor() {}`, or `constructor(...args) { super(...args) }` with a parent.
    fn default_constructor(
        &mut self,
        name: &str,
        kind: FunctionKind,
        fields: Vec<(Field<'a>, Option<&'a Expr>)>,
        d: Reg,
    ) -> CompileResult<()> {
        let mut captures = Captures::default();
        for (_, value) in &fields {
            if let Some(value) = value {
                value.visit_with(&mut captures);
            }
        }
        let derived = kind == FunctionKind::Derived;
        self.enter(u16::from(derived), captures.names, kind, &[]);
        self.b().fields = fields;
        if self.b().captured.contains("this") {
            self.open(vec![("this".to_string(), Kind::Var)])?;
        }
        self.sync_this()?;
        if derived {
            let base = self.temp()?;
            self.temp()?;
            self.emit(Op::SuperSpread { base, args: 2 });
            self.sync_this()?;
        }
        self.fields()?;
        let mut done = self.finish(units(name))?;
        done.rest = derived;
        done.length = 0;
        self.functions.push(done);
        let f = self.functions.len() as u32 - 1;
        self.emit(Op::Closure { d, f });
        Ok(())
    }
}

/// The name a property key gives an anonymous function, if it is written out.
pub(super) fn prop_name(key: &PropName) -> String {
    match key {
        PropName::Ident(i) => i.sym.to_string(),
        PropName::Str(s) => s.value.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}
