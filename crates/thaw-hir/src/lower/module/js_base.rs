// Family 2: AOT `class C extends <JS-realm class>` (hidden JS base instance, option A).
// `include!`d into `lower.rs` like the rest of `module/`.
//
// IR shape (what thaw-llvm, W4, has to implement)
// ------------------------------------------------
// `P` is `imported_class_key` of the base identifier, e.g. `stream::Transform`.
//
// Layout of C: `[__thaw_class_identity_\x1eC\x1fP, __thaw_base: JsValue, __thaw_new_target: JsValue,
//   <C's own fields>]`. AOT subclasses D of C inherit both hidden slots at the same offsets
// (identity chain `D, C, P`). Both slots are zero (null JsValue) after `ClassAlloc`. Neither is
// printed, enumerated or ordered like a user field (`ecmascript_field_order`, W4: encoding.rs).
//
// Constructor ABI is UNCHANGED (deviation from the contract memo, which asked for a hidden
// parameter): `new.target` travels in the hidden field `__thaw_new_target` instead, so no `new C(..)`
// call site, signature or initializer call changes. The constructor function of every class with a JS
// base (`C$new`, the one that does `ClassAlloc`) starts with
//     this.__thaw_new_target = __thaw_aot_class_handle("C")        // JsValue = C' of the MOST DERIVED class
// and the `C$init` chain (D$init -> C$init -> ...) reads it from the instance, so `super()` threading
// is implicit and D's value reaches C's `super()`.
//
// `super(a, b)` in C's constructor (and the implicit `constructor(...args)`, whose single parameter is
// `args: Json[]` as a native rest) lowers to ONE statement, then the field initialisers and parameter
// properties run, as for any derived class:
//     this.__thaw_base = __thaw_construct_derived(
//         getDynamicValue("P"),                // base constructor handle
//         <Json array of the wire args>,       // same marshalling as `constructDynamicValue`
//         this.__thaw_new_target)              // JsValue
// `__thaw_construct_derived` returns a fresh JsValue lease (`jsvalue_expr_is_fresh`). Semantics: the
// host calls `construct_with(ctor, args, new_target)`; the base constructor may call back into AOT
// overrides before it returns (W1/W4 pending-bind protocol).
//
// "Base bound" flag: `this.__thaw_base` itself (null until `super()` has stored it). The runtime check
// "AOT field read before super() finished: only `any`/optional fields read `undefined`, others a clear
// error" is NOT emitted yet; its emitter is the instance field read in `lower_member_read`
// (objects.rs) for receivers where `has_js_base(&receiver_type)` holds: guard with
// `this.__thaw_base == null` (and the same for field writes in `lower_member_assign`).
//
// Inherited members: a property/method not declared by C (or its AOT ancestors) forwards to
// `this.__thaw_base` exactly like the Map/Set/Date subclasses (`native_base_member`); the receiver is
// then a `JsValue`, so the existing dynamic JsValue get/set/call paths apply and every inherited member
// is typed `JsValue` (the registry class declaration is not consulted yet). `super.m(a)` becomes a
// dynamic call of `m` on `this.__thaw_base`. Statics fall through on the class value to the base
// constructor handle (`getDynamicValue("P")` property read).
//
// New intrinsics (thaw-llvm, `invocations/dynamic_calls.rs`, currently "not implemented yet (W4)"):
//     __thaw_construct_derived(JsValue, Json, JsValue, this) -> JsValue
//     __thaw_aot_class_handle(Str) -> JsValue

/// Hidden field holding `new.target` (the most derived AOT class's JS-visible function).
const NEW_TARGET_FIELD: &str = "__thaw_new_target";

/// The module constant holding the value of class `C`'s heritage expression (`__thaw_class_base_C`).
const CLASS_BASE_GLOBAL_PREFIX: &str = "__thaw_class_base_";
/// `value::<global>`: the base key of a class whose base is that constant's value, not a `<pkg>::<Class>` export.
const VALUE_BASE_KEY_PREFIX: &str = "value::";

fn hex_text(hex: &str) -> Option<String> {
    let bytes = (0..hex.len() / 2)
        .map(|index| u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

/// The base constructor handle named by a JS-base key.
fn js_base_value(key: &str) -> HirExpr {
    match key.strip_prefix(VALUE_BASE_KEY_PREFIX) {
        Some(global) => HirExpr::Var(global.to_string()),
        None => HirExpr::Call(
            Box::new(HirExpr::Var("getDynamicValue".into())),
            vec![HirExpr::Lit(HirLit::Str(key.to_string()))],
        ),
    }
}

/// `class C extends <value>` (a variable holding a class, `DOMException`, any other expression) becomes
/// `const __thaw_class_base_C = <value>; class C extends __thaw_class_base_C`, so the heritage is evaluated
/// once, where the class is defined, and the class is an ordinary JS-base class.
// ponytail: module-level classes only; a class inside a function keeps the unsupported-base diagnostic.
fn hoist_class_base_values(module: &mut Module) {
    let mut classes = HashSet::new();
    let mut values = HashSet::new();
    for item in &module.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(class))) => {
                classes.insert(class.ident.sym.to_string());
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => {
                values.extend(declaration.decls.iter().filter_map(|declarator| match &declarator.name {
                    Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                    _ => None,
                }));
            }
            _ => {}
        }
    }
    let mut body = Vec::with_capacity(module.body.len());
    for mut item in std::mem::take(&mut module.body) {
        if let ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) = &mut item {
            if let Some(base) = &mut declaration.class.super_class {
                // A module class that only exists as a value wrapper (`net.Server`): the base is the live class,
                // read by the `module::Class` key in the wrapper's name.
                if let Some(key) = match base.as_ref() {
                    Expr::Ident(ident) => ident.sym.strip_prefix("__thaw_typed_wrapper_tjs_").and_then(hex_text),
                    _ => None,
                } {
                    **base = capture_snippet_expr(&format!("getDynamicValue({key:?})"));
                }
                let value_base = match base.as_ref() {
                    Expr::Ident(ident) => {
                        let name = ident.sym.as_ref();
                        !classes.contains(name)
                            && imported_class_key(name).is_none()
                            && (values.contains(name) || DYNAMIC_OPAQUE_CTORS.contains(&name))
                    }
                    Expr::Member(_) | Expr::Call(_) | Expr::Paren(_) => true,
                    _ => false,
                };
                if value_base {
                    let global = format!("{CLASS_BASE_GLOBAL_PREFIX}{}", declaration.ident.sym);
                    let ident = swc_ecma_ast::Ident::new_no_ctxt(global.as_str().into(), swc_common::DUMMY_SP);
                    let init = std::mem::replace(base, Box::new(Expr::Ident(ident.clone())));
                    declaration.class.super_type_params = None;
                    body.push(ModuleItem::Stmt(Stmt::Decl(Decl::Var(Box::new(swc_ecma_ast::VarDecl {
                        span: swc_common::DUMMY_SP,
                        ctxt: Default::default(),
                        kind: swc_ecma_ast::VarDeclKind::Const,
                        declare: false,
                        decls: vec![swc_ecma_ast::VarDeclarator {
                            span: swc_common::DUMMY_SP,
                            name: Pat::Ident(ident.into()),
                            init: Some(init),
                            definite: false,
                        }],
                    })))));
                }
            }
        }
        body.push(item);
    }
    module.body = body;
}

/// The `<pkg>::<Class>` key of the JS-realm class at the root of `ty`'s chain, when it has one.
fn js_base_key(ty: &HirType) -> Option<String> {
    let HirType::Object(fields) = ty else { return None };
    if !matches!(fields.get(1), Some((name, HirType::JsValue)) if name == NATIVE_BASE_FIELD)
        || !matches!(fields.get(2), Some((name, HirType::JsValue)) if name == NEW_TARGET_FIELD)
    {
        return None;
    }
    let (marker, _) = fields.first()?;
    let chain = marker.strip_prefix("__thaw_class_identity_\u{1e}")?;
    chain.rsplit('\u{1f}').next().filter(|key| key.contains("::") || key.starts_with("Intl.")).map(str::to_owned)
}

/// Whether instances of `ty` carry a hidden JS base instance.
fn has_js_base(ty: &HirType) -> bool {
    js_base_key(ty).is_some()
}

impl FnLowerer<'_> {
    /// A function value as its JS wrapper, anything else unchanged.
    fn function_value_as_js_value(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        if is_function_value_type(&self.infer_expr_type(&value)?) {
            return self.coerce_to_declared(&HirType::JsValue, value);
        }
        Ok(value)
    }

    /// `F.prototype` of a `function` (a declaration, or an expression using `this`): the wrapper has none, so
    /// the first read defines Node's `{ constructor: F }`. Arrows and async functions keep `undefined`.
    // ponytail: only reads written `F.prototype`; a constructor handed to JS before any such read has none.
    fn note_declared_function(&mut self, function: &swc_ecma_ast::Function, local: &str) {
        if !function.is_async && !function.is_generator {
            self.declared_function_locals.insert(local.to_string());
        }
    }

    fn lower_function_prototype_read(
        &mut self,
        object: &Expr,
        object_type: &HirType,
    ) -> Result<Option<HirExpr>, String> {
        let Expr::Ident(ident) = object else { return Ok(None) };
        let name = ident.sym.as_ref();
        let declared = !self.scope.contains_key(&self.resolve_binding(name))
            && self.signatures.get(name).is_some_and(|signature| !signature.is_extern && !signature.is_async)
            && !self.signatures.contains_key(&class_constructor_symbol(name));
        if !declared
            && !matches!(object_type, HirType::FunctionWithThis(..))
            && !self.declared_function_locals.contains(&self.resolve_binding(name))
        {
            return Ok(None);
        }
        let read = capture_snippet_expr(&format!(
            "((f: any) => {{ const realm: any = Object; if (!realm.hasOwn(f, 'prototype')) {{ \
             const prototype: any = realm.create(realm.prototype, {{ constructor: {{ value: f, writable: true, \
             configurable: true }} }}); realm.defineProperty(f, 'prototype', {{ value: prototype, writable: true }}); \
             }} return f.prototype; }})({name})"
        ));
        self.lower_expr(&read).map(Some)
    }

    /// The wire arguments of a dynamic construction as one `Json` array (spread arguments splice).
    fn dynamic_construct_json_args(
        &mut self,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<HirExpr, String> {
        let mut arguments = Vec::new();
        for argument in args {
            let value = self.lower_expr(&argument.expr)?;
            let value = self.coerce_to_declared_aliasing(&HirType::Json, value)?;
            if argument.spread.is_some() {
                arguments.push(HirExpr::JsonAsNative(Box::new(value), HirType::Array(Box::new(HirType::Json))));
            } else {
                arguments.push(HirExpr::TypedClosure(
                    HirType::Array(Box::new(HirType::Json)),
                    Box::new(HirExpr::ArrayLit(vec![value])),
                ));
            }
        }
        self.wrap_native_value_as_json(HirExpr::ArrayConcat(arguments, HirType::Json), HirType::Array(Box::new(HirType::Json)))
    }

    /// `this.__thaw_base = __thaw_construct_derived(getDynamicValue(key), json_args, this.__thaw_new_target)`.
    fn js_base_construct_statement(&mut self, key: &str, json_args: HirExpr) -> Result<HirExpr, String> {
        let this_name = self.resolve_binding("this");
        let this_type = self
            .scope
            .get(&this_name)
            .cloned()
            .ok_or("`super(...)` used outside a constructor")?;
        let new_target = HirExpr::PropAccess(
            Box::new(HirExpr::Var(this_name.clone())),
            this_type.clone(),
            NEW_TARGET_FIELD.to_string(),
        );
        let base_constructor = self.coerce_to_declared_aliasing(&HirType::JsValue, js_base_value(key))?;
        let value = HirExpr::Call(
            Box::new(HirExpr::Var(crate::compiler_helpers::CONSTRUCT_DERIVED.into())),
            vec![base_constructor, json_args, new_target, HirExpr::Var(this_name.clone())],
        );
        Ok(HirExpr::PropAssign(
            Box::new(HirExpr::Var(this_name)),
            this_type,
            NATIVE_BASE_FIELD.to_string(),
            Box::new(value),
        ))
    }

    /// `super(args)` of a class directly extending a JS-realm class.
    fn lower_external_js_super(
        &mut self,
        key: &str,
        args: &[swc_ecma_ast::ExprOrSpread],
    ) -> Result<HirExpr, String> {
        let json_args = self.dynamic_construct_json_args(args)?;
        self.js_base_construct_statement(key, json_args)
    }

    /// `C.prop` / `C.m(..)` where `C` extends a JS-realm class and declares no static `prop`: the receiver is
    /// the JS-visible `C'` (statics of the base are inherited through its `__proto__`). Returns the local that
    /// holds `C'` (an identifier expression to use as the receiver) and its binding.
    fn js_base_class_value_receiver(
        &mut self,
        object: &Expr,
        property: &str,
    ) -> Option<(Expr, (Symbol, HirType, HirExpr))> {
        let Expr::Ident(class) = object else { return None };
        let class_name = class.sym.as_ref();
        if !self.is_unshadowed_class_identifier(class_name)
            || !self.signatures.get(&class_constructor_symbol(class_name)).is_some_and(|c| has_js_base(&c.ret))
            || self.scope.contains_key(&class_static_field_symbol(class_name, property))
            || self.signatures.contains_key(&class_static_method_symbol(class_name, property))
            || self.signatures.contains_key(&class_getter_symbol(class_name, property, true))
            || self.signatures.contains_key(&class_setter_symbol(class_name, property, true))
        {
            return None;
        }
        let var = format!("__thaw_class_value_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(var.clone(), HirType::JsValue);
        self.bindings.entry(var.clone()).or_default().push(var.clone());
        let init = HirExpr::Call(
            Box::new(HirExpr::Var(crate::compiler_helpers::AOT_CLASS_HANDLE.into())),
            vec![HirExpr::Lit(HirLit::Str(class_name.to_string()))],
        );
        let ident = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(var.as_str().into(), class.span));
        Some((ident, (var, HirType::JsValue, init)))
    }

    /// `super.m(a)` where `m` is a member of the JS-realm base: `P.prototype.m.call(this.__thaw_base, a)`,
    /// so an override on `C'.prototype` is skipped. `None` when the receiver has no JS base.
    fn lower_js_base_super_method_call(
        &mut self,
        member: &swc_ecma_ast::SuperPropExpr,
        method: &str,
        call: &swc_ecma_ast::CallExpr,
    ) -> Result<Option<HirExpr>, String> {
        let this_name = self.resolve_binding("this");
        let Some(key) = self.scope.get(&this_name).and_then(js_base_key) else { return Ok(None) };
        let span = member.span;
        let proto = format!("__thaw_super_base_{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(proto.clone(), HirType::JsValue);
        self.bindings.entry(proto.clone()).or_default().push(proto.clone());
        let property = |object: Expr, name: &str| {
            Expr::Member(MemberExpr {
                span,
                obj: Box::new(object),
                prop: MemberProp::Ident(swc_ecma_ast::IdentName::new(name.into(), span)),
            })
        };
        let method_function = property(
            property(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(proto.as_str().into(), span)), "prototype"),
            method,
        );
        let mut arguments = vec![swc_ecma_ast::ExprOrSpread {
            spread: None,
            expr: Box::new(native_base_member(Expr::This(swc_ecma_ast::ThisExpr { span }))),
        }];
        arguments.extend(call.args.iter().cloned());
        let forwarded = Expr::Call(swc_ecma_ast::CallExpr {
            span: call.span,
            ctxt: call.ctxt,
            callee: swc_ecma_ast::Callee::Expr(Box::new(property(method_function, "call"))),
            args: arguments,
            type_args: None,
        });
        let result = self.lower_expr(&forwarded)?;
        let base_constructor = self.coerce_to_declared_aliasing(&HirType::JsValue, js_base_value(&key))?;
        Ok(Some(self.wrap_call_argument_bindings(
            result,
            &[(proto, HirType::JsValue, base_constructor)],
        )?))
    }
}
