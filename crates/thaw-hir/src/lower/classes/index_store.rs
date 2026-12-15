/// Name of the hidden per-instance dictionary that stores the undeclared string keys of a class with an
/// index signature (`[k: string]: V`). It carries `PRIVATE_SLOT_PREFIX`, so keys, JSON, spread and clone
/// skip it like any `#private` slot; every enumeration path that must show the store checks for it.
const INDEX_STORE_FIELD: &str = "__thaw_private_index";

thread_local! {
    /// Set while an index-signature instance is being coerced to `any`, so the nested coercion takes the ordinary path.
    static INDEX_STORE_COERCING: Cell<bool> = const { Cell::new(false) };
    /// Set once any class with an index signature was seen on this thread; programs without one never pay for
    /// the dynamic-key dispatch checks.
    static INDEX_STORES_SEEN: Cell<bool> = const { Cell::new(false) };
}

/// Whether an instance layout carries the index store (a class declaring or inheriting an index signature).
fn has_index_store(ty: &HirType) -> bool {
    matches!(ty, HirType::Object(fields) if fields.iter().any(|(name, _)| name == INDEX_STORE_FIELD))
}

fn class_index_signature(class: &swc_ecma_ast::Class) -> Option<&swc_ecma_ast::TsIndexSignature> {
    class.body.iter().find_map(|member| match member {
        ClassMember::TsIndexSignature(signature) if !signature.is_static => Some(signature),
        _ => None,
    })
}

/// A class with an index signature gets one hidden field `__thaw_private_index: { [k: string]: V } = {}`
/// (a dictionary created by the ordinary field initializer, so subclasses, mixins and base constructors need
/// no special case). Classes without an index signature are not touched. The dictionary holds `any` values
/// when the class also declares fields or `V` is not a plain `number`/`string`/`boolean`/`any`.
fn declare_index_signature_stores(module: &Module) -> Module {
    let mut module = module.clone();
    let classes: HashMap<String, swc_ecma_ast::Class> = module
        .body
        .iter()
        .filter_map(|item| match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) => Some(declaration),
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => match &export.decl {
                Decl::Class(declaration) => Some(declaration),
                _ => None,
            },
            _ => None,
        })
        .map(|declaration| (declaration.ident.sym.to_string(), (*declaration.class).clone()))
        .collect();
    let inherits_store = |class: &swc_ecma_ast::Class| {
        let mut parent = class.super_class.as_deref().and_then(Expr::as_ident).map(|ident| ident.sym.to_string());
        let mut guard = 0;
        while let Some(name) = parent {
            guard += 1;
            let Some(base) = classes.get(&name) else { return false };
            if class_index_signature(base).is_some() || guard > 64 {
                return true;
            }
            parent = base.super_class.as_deref().and_then(Expr::as_ident).map(|ident| ident.sym.to_string());
        }
        false
    };
    for item in &mut module.body {
        let declaration = match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) => declaration,
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => match &mut export.decl {
                Decl::Class(declaration) => declaration,
                _ => continue,
            },
            _ => continue,
        };
        let own_signature = class_index_signature(&declaration.class).cloned();
        let inherits = inherits_store(&declaration.class);
        if own_signature.is_some() || inherits {
            INDEX_STORES_SEEN.with(|seen| seen.set(true));
        }
        if inherits {
            // Fields of a class extending an index-signature class are defined after the base constructor ran
            // (and wrote store keys): remember how many keys existed so enumeration can interleave them.
            let has_own_fields = declaration.class.body.iter().any(|member| match member {
                ClassMember::ClassProp(property) => !property.is_static,
                ClassMember::Constructor(constructor) => constructor
                    .params
                    .iter()
                    .any(|parameter| matches!(parameter, ParamOrTsParamProp::TsParamProp(_))),
                _ => false,
            });
            if has_own_fields {
                let span = swc_common::DUMMY_SP;
                let store = Expr::Member(MemberExpr {
                    span,
                    obj: Box::new(Expr::This(swc_ecma_ast::ThisExpr { span })),
                    prop: MemberProp::Ident(swc_ecma_ast::IdentName::new(INDEX_STORE_FIELD.into(), span)),
                });
                let keys = Expr::Call(CallExpr {
                    span,
                    ctxt: Default::default(),
                    callee: Callee::Expr(Box::new(Expr::Member(MemberExpr {
                        span,
                        obj: Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt("Object".into(), span))),
                        prop: MemberProp::Ident(swc_ecma_ast::IdentName::new("keys".into(), span)),
                    }))),
                    args: vec![swc_ecma_ast::ExprOrSpread { spread: None, expr: Box::new(store) }],
                    type_args: None,
                });
                let count = Expr::Member(MemberExpr {
                    span,
                    obj: Box::new(keys),
                    prop: MemberProp::Ident(swc_ecma_ast::IdentName::new("length".into(), span)),
                });
                declaration.class.body.insert(0, ClassMember::ClassProp(swc_ecma_ast::ClassProp {
                    span,
                    key: PropName::Ident(swc_ecma_ast::IdentName::new(
                        format!("__thaw_private_index_phase_{}", declaration.ident.sym).into(),
                        span,
                    )),
                    value: Some(Box::new(count)),
                    type_ann: Some(Box::new(swc_ecma_ast::TsTypeAnn {
                        span,
                        type_ann: Box::new(TsType::TsKeywordType(swc_ecma_ast::TsKeywordType {
                            span,
                            kind: swc_ecma_ast::TsKeywordTypeKind::TsNumberKeyword,
                        })),
                    })),
                    is_static: false,
                    decorators: Vec::new(),
                    accessibility: None,
                    is_abstract: false,
                    is_optional: false,
                    is_override: false,
                    readonly: false,
                    declare: false,
                    definite: false,
                }));
            }
            continue;
        }
        let Some(signature) = own_signature else { continue };
        let declares_fields = declaration.class.body.iter().any(|member| match member {
            ClassMember::ClassProp(property) => !property.is_static,
            ClassMember::Constructor(constructor) => constructor
                .params
                .iter()
                .any(|parameter| matches!(parameter, ParamOrTsParamProp::TsParamProp(_))),
            _ => false,
        }) || declaration.class.super_class.is_some();
        let plain_value = signature.type_ann.as_ref().is_some_and(|annotation| {
            matches!(
                annotation.type_ann.as_ref(),
                TsType::TsKeywordType(keyword) if matches!(
                    keyword.kind,
                    swc_ecma_ast::TsKeywordTypeKind::TsNumberKeyword
                        | swc_ecma_ast::TsKeywordTypeKind::TsStringKeyword
                        | swc_ecma_ast::TsKeywordTypeKind::TsBooleanKeyword
                        | swc_ecma_ast::TsKeywordTypeKind::TsAnyKeyword
                )
            )
        });
        let mut store_signature = signature;
        store_signature.readonly = false;
        if declares_fields || !plain_value {
            store_signature.type_ann = Some(Box::new(swc_ecma_ast::TsTypeAnn {
                span: swc_common::DUMMY_SP,
                type_ann: Box::new(TsType::TsKeywordType(swc_ecma_ast::TsKeywordType {
                    span: swc_common::DUMMY_SP,
                    kind: swc_ecma_ast::TsKeywordTypeKind::TsAnyKeyword,
                })),
            }));
        }
        declaration.class.body.push(ClassMember::ClassProp(swc_ecma_ast::ClassProp {
            span: swc_common::DUMMY_SP,
            key: PropName::Ident(swc_ecma_ast::IdentName::new(INDEX_STORE_FIELD.into(), swc_common::DUMMY_SP)),
            value: Some(Box::new(Expr::Object(swc_ecma_ast::ObjectLit { span: swc_common::DUMMY_SP, props: Vec::new() }))),
            type_ann: Some(Box::new(swc_ecma_ast::TsTypeAnn {
                span: swc_common::DUMMY_SP,
                type_ann: Box::new(TsType::TsTypeLit(swc_ecma_ast::TsTypeLit {
                    span: swc_common::DUMMY_SP,
                    members: vec![TsTypeElement::TsIndexSignature(store_signature)],
                })),
            })),
            is_static: false,
            decorators: Vec::new(),
            accessibility: None,
            is_abstract: false,
            is_optional: false,
            is_override: false,
            readonly: false,
            declare: false,
            definite: false,
        }));
    }
    module
}

const INDEX_KEY_PREFIX: &str = "__thaw_idx_key_";

impl FnLowerer<'_> {
    /// A dynamic key on an index-signature class that also declares fields may name one of those fields at
    /// run time. Returns the declared names, the receiver and its key when `member` is such an access.
    fn index_store_dynamic_member(&mut self, member: &MemberExpr) -> Option<Vec<(String, HirType)>> {
        let MemberProp::Computed(computed) = &member.prop else { return None };
        if !INDEX_STORES_SEEN.with(Cell::get) {
            return None;
        }
        if matches!(computed.expr.as_ref(), Expr::Lit(Lit::Str(_)))
            || matches!(computed.expr.as_ref(), Expr::Ident(key) if key.sym.starts_with(INDEX_KEY_PREFIX))
            || !matches!(member.obj.as_ref(), Expr::Ident(_) | Expr::This(_))
        {
            return None;
        }
        let receiver = self.lower_member_receiver(&member.obj).ok()?;
        let HirType::Object(fields) = self.infer_expr_type(&receiver).ok()? else { return None };
        if !has_index_store(&HirType::Object(fields.clone())) {
            return None;
        }
        let names: Vec<(String, HirType)> = fields
            .iter()
            .filter(|(name, _)| !name.starts_with("__thaw"))
            .map(|(name, ty)| (name.to_string(), ty.clone()))
            .collect();
        (!names.is_empty()).then_some(names)
    }

    /// Rewrites `recv[key] <op>`-style expressions as `(k = key) === "x" ? recv.x.. : ... : recv[k]..` so a key
    /// naming a declared field reaches its typed slot. `rebuild` produces the expression for one member.
    fn index_store_dispatch(
        &mut self,
        member: &MemberExpr,
        names: &[String],
        extra: Vec<(Symbol, HirType, HirExpr)>,
        rebuild: &dyn Fn(MemberExpr) -> Expr,
    ) -> Result<HirExpr, String> {
        let MemberProp::Computed(computed) = &member.prop else { return Err("index dispatch needs a computed key".into()) };
        let span = member.span;
        let key = self.lower_expr(&computed.expr)?;
        let key = self.coerce_primitive_to_string(key)?;
        let name = format!("{INDEX_KEY_PREFIX}{}", self.next_binding);
        self.next_binding += 1;
        self.scope.insert(name.clone(), HirType::Str);
        let ident = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(name.clone().into(), span));
        let with_prop = |prop: MemberProp| MemberExpr { span, obj: member.obj.clone(), prop };
        let mut chain = rebuild(with_prop(MemberProp::Computed(swc_ecma_ast::ComputedPropName {
            span,
            expr: Box::new(ident.clone()),
        })));
        for declared in names.iter().rev() {
            let test = Expr::Bin(swc_ecma_ast::BinExpr {
                span,
                op: swc_ecma_ast::BinaryOp::EqEqEq,
                left: Box::new(ident.clone()),
                right: Box::new(Expr::Lit(Lit::Str(swc_ecma_ast::Str { span, value: declared.as_str().into(), raw: None }))),
            });
            let hit = rebuild(with_prop(MemberProp::Ident(swc_ecma_ast::IdentName::new(declared.as_str().into(), span))));
            chain = Expr::Cond(swc_ecma_ast::CondExpr {
                span,
                test: Box::new(test),
                cons: Box::new(hit),
                alt: Box::new(chain),
            });
        }
        let lowered = self.lower_expr(&chain)?;
        let mut bindings = vec![(name, HirType::Str, key)];
        bindings.extend(extra);
        self.wrap_call_argument_bindings(lowered, &bindings)
    }

    /// An index-signature class instance seen as `any` (declared fields, then the store's keys), for the
    /// enumeration paths that work on dynamic objects; any other value is returned unchanged.
    fn index_store_json_view(&mut self, value: HirExpr) -> Result<HirExpr, String> {
        if !INDEX_STORES_SEEN.with(Cell::get) {
            return Ok(value);
        }
        let value_type = self.infer_expr_type(&value)?;
        if !has_index_store(&value_type) {
            return Ok(value);
        }
        // A snapshot through the native encoder (declared fields, then the store's keys).
        self.wrap_native_value_as_json(value, value_type)
    }

    /// Whether `name` is a method of the instance's class. A generic instantiation or a `this`-typed receiver
    /// registers methods under another class name, so any `__thaw_class_*_method_<name>` counts.
    fn index_store_class_has_method(&self, object_type: &HirType, name: &str) -> bool {
        class_name_from_type(object_type).is_some_and(|class| self.signatures.contains_key(&class_method_symbol(class, name)))
            || {
                let suffix = format!("_method_{name}");
                self.signatures.keys().any(|symbol| symbol.starts_with("__thaw_class_") && symbol.ends_with(&suffix))
            }
    }

    /// The hidden store of an index-signature class instance, typed as its dictionary.
    fn index_store_dictionary(&self, object: HirExpr, object_type: &HirType) -> Option<(HirExpr, HirType)> {
        let HirType::Object(fields) = object_type else { return None };
        let (_, store_type @ HirType::Dictionary(_)) = fields.iter().find(|(name, _)| name == INDEX_STORE_FIELD)? else {
            return None;
        };
        Some((
            HirExpr::PropAccess(Box::new(object), object_type.clone(), INDEX_STORE_FIELD.to_string()),
            store_type.clone(),
        ))
    }

    /// `c.extra` / `c[key]` read of an undeclared name on a class instance with an index signature.
    fn lower_index_store_read(
        &mut self,
        span: swc_common::Span,
        object: HirExpr,
        object_type: &HirType,
        key: HirExpr,
    ) -> Result<HirExpr, String> {
        let Target::Dictionary(store, key, element) = self.index_store_target(object, object_type, key)? else {
            return Err("class index store is not a dictionary".into());
        };
        self.dictionary_read_observing_absence(span, store, *key, &element)
    }
}
