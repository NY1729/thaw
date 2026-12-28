//! Expressions.

use super::func::prop_name;
use super::*;

impl<'a> Compiler<'a> {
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
    pub(super) fn effect(&mut self, e: &'a Expr) -> CompileResult<()> {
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
        self.operand(e)?;
        self.release(mark);
        Ok(())
    }

    pub(super) fn operand(&mut self, e: &'a Expr) -> CompileResult<Reg> {
        let r = self.temp()?;
        self.expr(e, r)?;
        Ok(r)
    }

    /// An expression whose anonymous function or class takes `name`.
    pub(super) fn named(&mut self, e: &'a Expr, name: &str, d: Reg) -> CompileResult<()> {
        match e {
            Expr::Arrow(a) => self.arrow(a, name, d),
            Expr::Fn(f) if f.ident.is_none() => {
                self.function(&f.function, name, FunctionKind::Normal, d)
            }
            Expr::Class(c) if c.ident.is_none() => self.class(&c.class, name, false, d),
            _ => self.expr(e, d),
        }
    }

    /// Compile `e` into register `d`.
    pub(super) fn expr(&mut self, e: &'a Expr, d: Reg) -> CompileResult<()> {
        let mark = self.mark();
        self.expr_inner(e, d)?;
        self.release(mark);
        Ok(())
    }

    pub(super) fn string(&mut self, units: Vec<u16>, d: Reg) {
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

    pub(super) fn property_name(&mut self, p: &'a PropName, d: Reg) -> CompileResult<()> {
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
    pub(super) fn member_parts(&mut self, m: &'a MemberExpr) -> CompileResult<(Reg, Reg)> {
        let o = self.operand(&m.obj)?;
        let k = self.temp()?;
        match &m.prop {
            MemberProp::Ident(i) => self.string(units(&i.sym), k),
            MemberProp::Computed(c) => self.expr(&c.expr, k)?,
            MemberProp::PrivateName(p) => self.read(&format!("#{}", p.name), k)?,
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
            MemberProp::PrivateName(p) => {
                let i = self.temp()?;
                self.read(&format!("#{}", p.name), i)?;
                self.emit(Op::GetElem { d, o, i });
            }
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

    /// An array of the elements, spreads expanded.
    fn list(&mut self, items: &[&'a ExprOrSpread], d: Reg) -> CompileResult<()> {
        self.emit(Op::NewArray {
            d,
            size: items.len().min(u16::MAX as usize) as u16,
        });
        for item in items {
            let mark = self.mark();
            let v = self.operand(&item.expr)?;
            if item.spread.is_some() {
                self.emit(Op::PushSpread { a: d, s: v });
            } else {
                self.emit(Op::Push { a: d, v });
            }
            self.release(mark);
        }
        Ok(())
    }

    /// The call or construction whose callee is in `base` and whose `this` is the register after it.
    fn invoke(
        &mut self,
        args: &'a [ExprOrSpread],
        base: Reg,
        d: Reg,
        new: bool,
    ) -> CompileResult<()> {
        // the arguments must follow `this` directly
        self.b().next = base + 2;
        if args.iter().any(|a| a.spread.is_some()) {
            let list = self.temp()?;
            self.list(&args.iter().collect::<Vec<_>>(), list)?;
            self.emit(if new {
                Op::NewSpread {
                    d,
                    base,
                    args: list,
                }
            } else {
                Op::CallSpread {
                    d,
                    base,
                    args: list,
                }
            });
            return Ok(());
        }
        for arg in args {
            let r = self.temp()?;
            self.expr(&arg.expr, r)?;
        }
        let argc = u16::try_from(args.len()).map_err(|_| "too many arguments")?;
        self.emit(if new {
            Op::New { d, base, argc }
        } else {
            Op::Call { d, base, argc }
        });
        Ok(())
    }

    /// `yield` or `await` the value in `v`; what resumes it goes to `d`.
    fn suspend(&mut self, v: Reg, d: Reg) -> CompileResult<()> {
        let sent = self.temp()?;
        let at = self.emit(Op::Yield {
            d: sent,
            s: v,
            to: 0,
        });
        // `return(x)` leaves as `return x` here would
        let tries = self.leave(0)?;
        self.emit(Op::Return { s: sent });
        self.left(tries);
        let to = self.here();
        self.patch(at, to);
        self.emit(Op::Mov { d, s: sent });
        Ok(())
    }

    /// `yield* v`: the prelude's stepper drives the inner iterator; all three ways of resuming go back to it.
    fn delegate(&mut self, v: Reg, d: Reg) -> CompileResult<()> {
        let [step, mode, sent, result, part] = [
            self.temp()?,
            self.temp()?,
            self.temp()?,
            self.temp()?,
            self.temp()?,
        ];
        let (done, value, returning) = (
            self.key("done")?,
            self.key("value")?,
            self.key("returning")?,
        );
        // a call block is the last registers in use
        let base = self.temp()?;
        let this = self.temp()?;
        let first = self.temp()?;
        let second = self.temp()?;
        self.emit(Op::Intrinsic { d: base, which: 2 });
        self.emit(Op::Undefined { d: this });
        self.emit(Op::Mov { d: first, s: v });
        self.emit(Op::Call {
            d: step,
            base,
            argc: 1,
        });
        self.emit(Op::Int { d: mode, i: 0 });
        self.emit(Op::Undefined { d: sent });
        let top = self.here();
        self.emit(Op::Mov { d: base, s: step });
        self.emit(Op::Undefined { d: this });
        self.emit(Op::Mov { d: first, s: mode });
        self.emit(Op::Mov { d: second, s: sent });
        self.emit(Op::Call {
            d: result,
            base,
            argc: 2,
        });
        self.emit(Op::GetProp {
            d: part,
            o: result,
            k: done,
        });
        let finished = self.emit(Op::JumpTrue { c: part, to: 0 });
        self.emit(Op::GetProp {
            d: part,
            o: result,
            k: value,
        });
        let start = self.here();
        let at = self.emit(Op::Yield {
            d: sent,
            s: part,
            to: 0,
        });
        let end = self.here();
        self.emit(Op::Int { d: mode, i: 2 });
        self.emit(Op::Jump { to: top });
        let target = self.here();
        self.b().handlers.push(Handler {
            start,
            end,
            target,
            reg: sent,
        });
        self.emit(Op::Int { d: mode, i: 1 });
        self.emit(Op::Jump { to: top });
        let to = self.here();
        self.patch(at, to);
        self.emit(Op::Int { d: mode, i: 0 });
        self.emit(Op::Jump { to: top });
        let to = self.here();
        self.patch(finished, to);
        self.emit(Op::GetProp {
            d: part,
            o: result,
            k: returning,
        });
        let plain = self.emit(Op::JumpFalse { c: part, to: 0 });
        self.emit(Op::GetProp {
            d: part,
            o: result,
            k: value,
        });
        let tries = self.leave(0)?;
        self.emit(Op::Return { s: part });
        self.left(tries);
        let to = self.here();
        self.patch(plain, to);
        self.emit(Op::GetProp {
            d,
            o: result,
            k: value,
        });
        Ok(())
    }

    fn read_this(&mut self, d: Reg) -> CompileResult<()> {
        // an arrow's `this` is a binding of an enclosing function
        if self.b().kind == FunctionKind::Arrow {
            return self.read("this", d);
        }
        self.emit(Op::Mov { d, s: 1 });
        if self.b().kind == FunctionKind::Derived {
            let k = self.atom("this");
            self.emit(Op::CheckInit { r: d, k });
        }
        Ok(())
    }

    fn super_property(&mut self, p: &'a SuperPropExpr, d: Reg) -> CompileResult<()> {
        if self.b().kind == FunctionKind::Arrow {
            return unsupported("super in an arrow function");
        }
        let k = self.temp()?;
        match &p.prop {
            SuperProp::Ident(i) => self.string(units(&i.sym), k),
            SuperProp::Computed(c) => self.expr(&c.expr, k)?,
        }
        self.emit(Op::SuperGet { d, k });
        Ok(())
    }

    fn call(&mut self, c: &'a CallExpr, d: Reg) -> CompileResult<()> {
        let callee: &'a Expr = match &c.callee {
            Callee::Expr(callee) => callee,
            Callee::Super(_) => {
                if self.b().kind != FunctionKind::Derived {
                    return unsupported("super() outside a derived constructor");
                }
                let base = self.temp()?;
                self.temp()?;
                if c.args.iter().any(|a| a.spread.is_some()) {
                    let list = self.temp()?;
                    self.list(&c.args.iter().collect::<Vec<_>>(), list)?;
                    self.emit(Op::SuperSpread { base, args: list });
                } else {
                    for arg in &c.args {
                        let r = self.temp()?;
                        self.expr(&arg.expr, r)?;
                    }
                    self.emit(Op::Super {
                        base,
                        argc: c.args.len() as u16,
                    });
                }
                self.sync_this()?;
                self.fields()?;
                self.emit(Op::Mov { d, s: 1 });
                return Ok(());
            }
            Callee::Import(_) => return unsupported("dynamic import"),
        };
        let base = self.temp()?;
        let this = self.temp()?;
        let mut callee = callee;
        while let Expr::Paren(p) = callee {
            callee = &p.expr;
        }
        match callee {
            Expr::Member(m) => {
                self.expr(&m.obj, this)?;
                self.member(m, this, base)?;
            }
            Expr::SuperProp(p) => {
                self.super_property(p, base)?;
                self.read_this(this)?;
            }
            Expr::Ident(i) if &*i.sym == "eval" => return unsupported("eval"),
            _ => {
                self.expr(callee, base)?;
                self.emit(Op::Undefined { d: this });
            }
        }
        self.invoke(&c.args, base, d, false)
    }

    /// ``tag`a${b}` ``: the tag is called with the template object and the values.
    // ponytail: a new template object each time; keep one per site if a library keys a cache by it
    fn tagged(&mut self, t: &'a TaggedTpl, d: Reg) -> CompileResult<()> {
        let template = self.temp()?;
        let [cooked, raw, part] = [self.temp()?, self.temp()?, self.temp()?];
        self.emit(Op::NewArray { d: cooked, size: 0 });
        self.emit(Op::NewArray { d: raw, size: 0 });
        for q in &t.tpl.quasis {
            match &q.cooked {
                Some(c) => self.string(c.to_ill_formed_utf16().collect(), part),
                None => {
                    self.emit(Op::Undefined { d: part });
                }
            }
            self.emit(Op::Push { a: cooked, v: part });
            self.string(q.raw.encode_utf16().collect(), part);
            self.emit(Op::Push { a: raw, v: part });
        }
        let [base, this, first, second] = [self.temp()?, self.temp()?, self.temp()?, self.temp()?];
        self.emit(Op::Intrinsic { d: base, which: 4 });
        self.emit(Op::Undefined { d: this });
        self.emit(Op::Mov {
            d: first,
            s: cooked,
        });
        self.emit(Op::Mov { d: second, s: raw });
        self.emit(Op::Call {
            d: template,
            base,
            argc: 2,
        });
        self.release(cooked);
        let base = self.temp()?;
        let this = self.temp()?;
        let mut callee = &*t.tag;
        while let Expr::Paren(p) = callee {
            callee = &p.expr;
        }
        match callee {
            Expr::Member(m) => {
                self.expr(&m.obj, this)?;
                self.member(m, this, base)?;
            }
            _ => {
                self.expr(callee, base)?;
                self.emit(Op::Undefined { d: this });
            }
        }
        // the arguments must follow `this` directly
        self.b().next = base + 2;
        let first = self.temp()?;
        self.emit(Op::Mov {
            d: first,
            s: template,
        });
        for e in &t.tpl.exprs {
            let r = self.temp()?;
            self.expr(e, r)?;
        }
        let argc = u16::try_from(t.tpl.exprs.len() + 1).map_err(|_| "too many arguments")?;
        self.emit(Op::Call { d, base, argc });
        Ok(())
    }

    /// One link of an optional chain; `skips` collects the jumps taken when a `?.` finds nothing.
    fn chain(&mut self, e: &'a Expr, d: Reg, skips: &mut Vec<usize>) -> CompileResult<()> {
        let Expr::OptChain(o) = e else {
            return self.expr(e, d);
        };
        match &*o.base {
            OptChainBase::Member(m) => {
                let object = self.temp()?;
                self.chain(&m.obj, object, skips)?;
                if o.optional {
                    skips.push(self.emit(Op::JumpNullish { c: object, to: 0 }));
                }
                self.member(m, object, d)?;
            }
            OptChainBase::Call(c) => {
                let base = self.temp()?;
                let this = self.temp()?;
                match &*c.callee {
                    Expr::Member(m) => {
                        self.chain(&m.obj, this, skips)?;
                        self.member(m, this, base)?;
                    }
                    Expr::OptChain(inner) if matches!(&*inner.base, OptChainBase::Member(_)) => {
                        let OptChainBase::Member(m) = &*inner.base else {
                            unreachable!("matched")
                        };
                        self.chain(&m.obj, this, skips)?;
                        if inner.optional {
                            skips.push(self.emit(Op::JumpNullish { c: this, to: 0 }));
                        }
                        self.member(m, this, base)?;
                    }
                    callee => {
                        self.chain(callee, base, skips)?;
                        self.emit(Op::Undefined { d: this });
                    }
                }
                if o.optional {
                    skips.push(self.emit(Op::JumpNullish { c: base, to: 0 }));
                }
                self.invoke(&c.args, base, d, false)?;
            }
        }
        Ok(())
    }

    fn object_literal(&mut self, o: &'a ObjectLit, d: Reg) -> CompileResult<()> {
        let t = self.temp()?;
        self.emit(Op::NewObject {
            d: t,
            // room for what code adds to an empty literal
            size: match o.props.len() {
                0 => 4,
                n => n.min(64) as u16,
            },
        });
        for p in &o.props {
            let mark = self.mark();
            let p = match p {
                PropOrSpread::Prop(p) => p,
                PropOrSpread::Spread(s) => {
                    let v = self.operand(&s.expr)?;
                    self.emit(Op::Spread { o: t, s: v });
                    self.release(mark);
                    continue;
                }
            };
            let k = self.temp()?;
            let v = self.temp()?;
            match &**p {
                Prop::Shorthand(i) => {
                    self.read(&i.sym, v)?;
                    let k = self.key(&i.sym)?;
                    self.emit(Op::DefineProp { o: t, k, v });
                }
                Prop::KeyValue(kv) => {
                    if matches!(&kv.key, PropName::Ident(i) if &*i.sym == "__proto__") {
                        self.expr(&kv.value, v)?;
                        self.emit(Op::SetProto { o: t, v });
                    } else if let PropName::Ident(i) = &kv.key {
                        self.named(&kv.value, &i.sym, v)?;
                        let k = self.key(&i.sym)?;
                        self.emit(Op::DefineProp { o: t, k, v });
                    } else {
                        self.property_name(&kv.key, k)?;
                        self.named(&kv.value, &prop_name(&kv.key), v)?;
                        self.emit(Op::Define { o: t, k, v });
                    }
                }
                Prop::Method(m) => {
                    self.property_name(&m.key, k)?;
                    self.function(&m.function, &prop_name(&m.key), FunctionKind::Method, v)?;
                    self.emit(Op::DefineMethod {
                        o: t,
                        k,
                        f: v,
                        kind: MethodKind::Method,
                    });
                }
                Prop::Getter(g) => {
                    self.property_name(&g.key, k)?;
                    self.function(&g.function, &prop_name(&g.key), FunctionKind::Method, v)?;
                    self.emit(Op::DefineMethod {
                        o: t,
                        k,
                        f: v,
                        kind: MethodKind::Get,
                    });
                }
                Prop::Setter(s) => {
                    self.property_name(&s.key, k)?;
                    self.function(&s.function, &prop_name(&s.key), FunctionKind::Method, v)?;
                    self.emit(Op::DefineMethod {
                        o: t,
                        k,
                        f: v,
                        kind: MethodKind::Set,
                    });
                }
                Prop::Assign(_) => return unsupported("initializer in an object literal"),
            }
            self.release(mark);
        }
        self.emit(Op::Mov { d, s: t });
        Ok(())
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
                Lit::Regex(r) => {
                    let (source, flags) = (self.key(&r.exp)?, self.key(&r.flags)?);
                    self.emit(Op::Regexp { d, source, flags });
                }
                _ => return unsupported("bigint or JSX literal"),
            },
            Expr::Ident(i) => self.read(&i.sym, d)?,
            Expr::This(_) => self.read_this(d)?,
            Expr::Arrow(a) => self.arrow(a, "", d)?,
            Expr::Fn(f) => match &f.ident {
                None => self.function(&f.function, "", FunctionKind::Normal, d)?,
                Some(id) => {
                    // the name is visible inside the function only
                    let name = id.sym.to_string();
                    self.b().captured.insert(name.clone());
                    let env = self.open(vec![(name.clone(), Kind::Let)])?;
                    let t = self.temp()?;
                    self.function(&f.function, &name, FunctionKind::Normal, t)?;
                    self.write(&name, t, true)?;
                    self.close(env);
                    self.emit(Op::Mov { d, s: t });
                }
            },
            Expr::Class(c) => {
                let name = c
                    .ident
                    .as_ref()
                    .map(|i| i.sym.to_string())
                    .unwrap_or_default();
                let t = self.temp()?;
                self.class(&c.class, &name, true, t)?;
                self.emit(Op::Mov { d, s: t });
            }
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
            Expr::TaggedTpl(t) => self.tagged(t, d)?,
            // the left side of `#name in object`
            Expr::PrivateName(p) => self.read(&format!("#{}", p.name), d)?,
            Expr::Array(a) => {
                let t = self.temp()?;
                if a.elems.iter().all(Option::is_some) {
                    self.list(&a.elems.iter().flatten().collect::<Vec<_>>(), t)?;
                } else {
                    // ponytail: a hole is `undefined`, so `map`, `forEach` and `in` see it
                    self.emit(Op::NewArray { d: t, size: 0 });
                    for item in &a.elems {
                        let v = self.temp()?;
                        match item {
                            Some(e) if e.spread.is_some() => {
                                self.expr(&e.expr, v)?;
                                self.emit(Op::PushSpread { a: t, s: v });
                            }
                            Some(e) => {
                                self.expr(&e.expr, v)?;
                                self.emit(Op::Push { a: t, v });
                            }
                            None => {
                                self.emit(Op::Undefined { d: v });
                                self.emit(Op::Push { a: t, v });
                            }
                        }
                        self.release(v);
                    }
                }
                self.emit(Op::Mov { d, s: t });
            }
            Expr::Object(o) => self.object_literal(o, d)?,
            Expr::Member(m) => {
                let o = self.operand(&m.obj)?;
                self.member(m, o, d)?;
            }
            Expr::SuperProp(p) => self.super_property(p, d)?,
            Expr::OptChain(_) => {
                let t = self.temp()?;
                let mut skips = Vec::new();
                self.chain(e, t, &mut skips)?;
                let over = self.emit(Op::Jump { to: 0 });
                let nothing = self.here();
                skips.into_iter().for_each(|at| self.patch(at, nothing));
                self.emit(Op::Undefined { d: t });
                let to = self.here();
                self.patch(over, to);
                self.emit(Op::Mov { d, s: t });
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
                // `-1` is a constant
                UnaryOp::Minus if matches!(&*u.arg, Expr::Lit(Lit::Num(_))) => {
                    if let Expr::Lit(Lit::Num(n)) = &*u.arg {
                        self.number(-n.value, d);
                    }
                }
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
                        Some(i) if &*i.sym != "undefined" && &*i.sym != "arguments" => {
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
            Expr::Call(c) => self.call(c, d)?,
            Expr::New(n) => {
                let base = self.temp()?;
                let this = self.temp()?;
                self.expr(&n.callee, base)?;
                self.emit(Op::Undefined { d: this });
                self.invoke(n.args.as_deref().unwrap_or(&[]), base, d, true)?;
            }
            Expr::Await(a) => {
                // a script's own `await` would need the module goal
                if self.stack.len() == 1 {
                    return unsupported("top-level await");
                }
                let v = self.temp()?;
                self.expr(&a.arg, v)?;
                self.suspend(v, d)?;
            }
            Expr::Yield(y) => {
                let v = self.temp()?;
                match &y.arg {
                    Some(e) => self.expr(e, v)?,
                    None => {
                        self.emit(Op::Undefined { d: v });
                    }
                }
                if y.delegate {
                    self.delegate(v, d)?;
                } else {
                    self.suspend(v, d)?;
                }
            }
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
            AssignTarget::Pat(p) if op.is_none() => {
                self.expr(&a.right, v)?;
                match p {
                    AssignTargetPat::Array(p) => self.array_pattern(p, v, false)?,
                    AssignTargetPat::Object(p) => self.object_pattern(p, v, false)?,
                    AssignTargetPat::Invalid(_) => return unsupported("assignment target"),
                }
            }
            _ => return unsupported("assignment target"),
        }
        self.emit(Op::Mov { d, s: v });
        Ok(())
    }
}
