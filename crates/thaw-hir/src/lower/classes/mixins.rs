// Per-call-site specialisation of class mixins.
//
// `const Loud = (B) => class extends B { ... }` and `function Loud<T extends Ctor>(B: T) { return class extends B { ... } }`
// are functions from a class to a class. A native class must name its base statically, so each call `Loud(Base)`
// whose argument is a class declared at module level becomes its own module-level class
// `class __thaw_mixin_Loud_0 extends Base { ... }` (one per distinct base, shared by repeated calls), and the call is
// replaced by that class's name. Calls nest (`Loud(Tagged(Base))`: the inner one is replaced first) and the result may be
// bound (`const C = Loud(Base)`) or extended (`class Final extends Loud(Base) {}`).
//
// A mixin whose class reads another parameter or local of the mixin function (`(B, name) => class extends B { who() { return name; } }`)
// is not specialised (the class would capture it), and a call whose argument is not a module-level class is rejected:
// both with an error that names the mixin. Mixin definitions that are no longer called are dropped.
//
// This file is `include!`d into `lower.rs` after `normalization.rs`; the pass runs before class lifting.

struct MixinDefinition {
    class: swc_ecma_ast::ClassExpr,
    param_count: usize,
    /// Why this mixin cannot be specialised, when it cannot.
    unsupported: Option<String>,
}

#[derive(Default)]
struct IdentUses(HashSet<String>);

impl Visit for IdentUses {
    fn visit_ident(&mut self, ident: &swc_ecma_ast::Ident) {
        self.0.insert(ident.sym.to_string());
    }
}

/// The class a mixin function returns and its parameter names, when the function is exactly `(B) => class extends B {..}`
/// or a body that is a single `return class extends B {..}`.
fn mixin_from_function(
    name: &str,
    params: Vec<String>,
    body: MixinBody<'_>,
) -> Option<MixinDefinition> {
    let class = match body {
        MixinBody::Expr(expression) => match peel_parens(expression) {
            Expr::Class(class) => class.clone(),
            _ => return None,
        },
        MixinBody::Statements(statements) => match statements {
            [Stmt::Return(swc_ecma_ast::ReturnStmt { arg: Some(value), .. })] => match peel_parens(value) {
                Expr::Class(class) => class.clone(),
                _ => return None,
            },
            _ => return None,
        },
    };
    let Some(Expr::Ident(base)) = class.class.super_class.as_deref() else {
        return None;
    };
    let base_index = params.iter().position(|param| *param == *base.sym)?;
    let mut uses = IdentUses::default();
    class.class.visit_with(&mut uses);
    let other = params
        .iter()
        .enumerate()
        .find(|(index, param)| *index != base_index && uses.0.contains(param.as_str()))
        .map(|(_, param)| param.clone());
    let name = display_mixin_name(name);
    let unsupported = if params.len() != 1 {
        Some(format!(
            "class mixin `{name}` takes more than its base class; only `(Base) => class extends Base {{ .. }}` is specialised"
        ))
    } else {
        other.map(|param| format!("class mixin `{name}` reads its parameter `{param}`, which a specialised class cannot capture"))
    };
    Some(MixinDefinition { class, param_count: params.len(), unsupported })
}

enum MixinBody<'a> {
    Expr(&'a Expr),
    Statements(&'a [Stmt]),
}

fn mixin_definition_of(item: &ModuleItem) -> Option<(String, MixinDefinition)> {
    let ModuleItem::Stmt(Stmt::Decl(declaration)) = item else {
        return None;
    };
    match declaration {
        Decl::Fn(function) => {
            let params = function
                .function
                .params
                .iter()
                .map(|param| match &param.pat {
                    Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            let body = function.function.body.as_ref()?;
            let name = function.ident.sym.to_string();
            let definition = mixin_from_function(&name, params, MixinBody::Statements(&body.stmts))?;
            Some((name, definition))
        }
        Decl::Var(variable) => {
            let [declarator] = variable.decls.as_slice() else {
                return None;
            };
            let Pat::Ident(binding) = &declarator.name else {
                return None;
            };
            let name = binding.id.sym.to_string();
            let (params, body): (Vec<String>, MixinBody<'_>) = match declarator.init.as_deref()? {
                Expr::Arrow(arrow) => {
                    let params = arrow
                        .params
                        .iter()
                        .map(|param| match param {
                            Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?;
                    let body = match arrow.body.as_ref() {
                        swc_ecma_ast::ArrowFunctionBody::Expr(expression) => MixinBody::Expr(expression),
                        swc_ecma_ast::ArrowFunctionBody::FunctionBody(block) => MixinBody::Statements(&block.stmts),
                    };
                    (params, body)
                }
                Expr::Fn(function) => {
                    let params = function
                        .function
                        .params
                        .iter()
                        .map(|param| match &param.pat {
                            Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?;
                    let body = function.function.body.as_ref()?;
                    (params, MixinBody::Statements(&body.stmts))
                }
                _ => return None,
            };
            let definition = mixin_from_function(&name, params, body)?;
            Some((name, definition))
        }
        _ => None,
    }
}

#[derive(Default)]
struct BindingCounts(HashMap<String, usize>);

impl Visit for BindingCounts {
    fn visit_binding_ident(&mut self, binding: &swc_ecma_ast::BindingIdent) {
        *self.0.entry(binding.id.sym.to_string()).or_default() += 1;
    }
    fn visit_fn_decl(&mut self, declaration: &swc_ecma_ast::FnDecl) {
        *self.0.entry(declaration.ident.sym.to_string()).or_default() += 1;
        declaration.function.visit_with(self);
    }
    fn visit_class_decl(&mut self, declaration: &ClassDecl) {
        *self.0.entry(declaration.ident.sym.to_string()).or_default() += 1;
        declaration.class.visit_with(self);
    }
}

/// `const X = <specialised class>` declarations whose name is bound exactly once in the module.
struct AliasCollector<'a> {
    specialised: &'a HashSet<String>,
    counts: &'a HashMap<String, usize>,
    found: HashMap<String, String>,
}

impl Visit for AliasCollector<'_> {
    fn visit_var_decl(&mut self, declaration: &swc_ecma_ast::VarDecl) {
        if declaration.kind == swc_ecma_ast::VarDeclKind::Const {
            if let [declarator] = declaration.decls.as_slice() {
                if let (Pat::Ident(binding), Some(Expr::Ident(value))) = (&declarator.name, declarator.init.as_deref()) {
                    let name = binding.id.sym.to_string();
                    if self.specialised.contains(value.sym.as_ref()) && self.counts.get(&name) == Some(&1) {
                        self.found.insert(name, value.sym.to_string());
                    }
                }
            }
        }
        declaration.visit_children_with(self);
    }
}

fn is_alias_declaration(item: &ModuleItem, aliases: &HashMap<String, String>) -> bool {
    matches!(item, ModuleItem::Stmt(statement) if is_alias_statement(statement, aliases))
}

fn is_alias_statement(statement: &Stmt, aliases: &HashMap<String, String>) -> bool {
    matches!(statement, Stmt::Decl(Decl::Var(declaration))
        if declaration.kind == swc_ecma_ast::VarDeclKind::Const
            && matches!(declaration.decls.as_slice(), [declarator]
                if matches!(&declarator.name, Pat::Ident(binding) if aliases.contains_key(binding.id.sym.as_ref())
                    && matches!(declarator.init.as_deref(), Some(Expr::Ident(value)) if aliases.get(binding.id.sym.as_ref()).is_some_and(|class| *class == *value.sym)))))
}

struct AliasRenamer<'a>(&'a HashMap<String, String>);

impl VisitMut for AliasRenamer<'_> {
    fn visit_mut_stmts(&mut self, statements: &mut Vec<Stmt>) {
        statements.retain(|statement| !is_alias_statement(statement, self.0));
        statements.visit_mut_children_with(self);
    }

    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        expression.visit_mut_children_with(self);
        if let Expr::Ident(ident) = expression {
            if let Some(class) = self.0.get(ident.sym.as_ref()) {
                ident.sym = class.as_str().into();
            }
        }
    }
}

struct MixinSpecialiser<'a> {
    definitions: &'a HashMap<String, MixinDefinition>,
    /// Module-level names that denote a class, and the class declaration each one resolves to.
    classes: HashMap<String, String>,
    specialised: HashSet<String>,
    next: usize,
    pending: Vec<ModuleItem>,
    error: Option<String>,
}

impl VisitMut for MixinSpecialiser<'_> {
    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        expression.visit_mut_children_with(self);
        let Expr::Call(call) = expression else { return };
        let swc_ecma_ast::Callee::Expr(callee) = &call.callee else { return };
        let Expr::Ident(mixin) = callee.as_ref() else { return };
        let Some(definition) = self.definitions.get(mixin.sym.as_ref()) else { return };
        let name = mixin.sym.to_string();
        if let Some(reason) = &definition.unsupported {
            self.error.get_or_insert_with(|| reason.clone());
            return;
        }
        let base_class = match call.args.as_slice() {
            [argument] if argument.spread.is_none() && definition.param_count == 1 => {
                match peel_type_wrappers(&argument.expr) {
                    Expr::Ident(base) => self.classes.get(base.sym.as_ref()).cloned(),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(base_class) = base_class else {
            self.error.get_or_insert_with(|| {
                format!(
                    "class mixin `{}` needs a class declared at module level as its base at every call; a dynamic base class cannot be compiled",
                    display_mixin_name(&name)
                )
            });
            return;
        };
        // one class per call site: JavaScript makes a new class at every call, so two calls with the same base
        // are two classes (`instanceof` tells them apart); a call that runs repeatedly shares its site's class
        let synthetic = format!("__thaw_mixin_{}_{}", display_mixin_name(&name), self.next);
        self.next += 1;
        let mut class = definition.class.class.as_ref().clone();
        class.super_class = Some(Box::new(Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
            base_class.as_str().into(),
            swc_common::DUMMY_SP,
        ))));
        let original = definition
            .class
            .ident
            .as_ref()
            .map_or(String::new(), |ident| ident.sym.to_string());
        if !original.is_empty() {
            class.visit_mut_with(&mut ClassSelfReferenceRenamer {
                from: &original,
                to: &synthetic,
                shadowed: Vec::new(),
            });
        }
        let has_name = class.body.iter().any(|member| {
            matches!(member, swc_ecma_ast::ClassMember::ClassProp(property)
                if property.is_static
                    && matches!(&property.key, swc_ecma_ast::PropName::Ident(key) if key.sym == *"name"))
        });
        if !has_name {
            class.body.push(static_name_member(&original));
        }
        self.pending.push(ModuleItem::Stmt(Stmt::Decl(Decl::Class(ClassDecl {
            ident: swc_ecma_ast::Ident::new_no_ctxt(synthetic.as_str().into(), swc_common::DUMMY_SP),
            declare: false,
            class: Box::new(class),
        }))));
        self.classes.insert(synthetic.clone(), synthetic.clone());
        self.specialised.insert(synthetic.clone());
        *expression = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(synthetic.as_str().into(), swc_common::DUMMY_SP));
    }

    fn visit_mut_var_decl(&mut self, declaration: &mut swc_ecma_ast::VarDecl) {
        declaration.visit_mut_children_with(self);
        // `const C = Loud(Base)` is now `const C = __thaw_mixin_Loud_0`: later mixin calls may take `C` as their
        // base. Only a `const` is an alias; a `let` may be reassigned.
        if declaration.kind != swc_ecma_ast::VarDeclKind::Const {
            return;
        }
        for declarator in &declaration.decls {
            if let (Pat::Ident(binding), Some(Expr::Ident(value))) = (&declarator.name, declarator.init.as_deref()) {
                if let Some(class) = self.classes.get(value.sym.as_ref()).cloned() {
                    self.classes.insert(binding.id.sym.to_string(), class);
                }
            }
        }
    }
}

/// A mixin's name as written (module flattening prefixes bindings with `__thawmod<N>_`).
fn display_mixin_name(name: &str) -> &str {
    match name.strip_prefix("__thawmod").and_then(|rest| rest.split_once('_')) {
        Some((digits, original)) if digits.bytes().all(|byte| byte.is_ascii_digit()) => original,
        _ => name,
    }
}

fn specialize_class_mixins(module: &Module) -> Result<Module, String> {
    let mut definitions: HashMap<String, MixinDefinition> = HashMap::new();
    let mut classes: HashMap<String, String> = HashMap::new();
    for item in &module.body {
        if let Some((name, definition)) = mixin_definition_of(item) {
            definitions.insert(name, definition);
        } else if let ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) = item {
            classes.insert(declaration.ident.sym.to_string(), declaration.ident.sym.to_string());
        }
    }
    if definitions.is_empty() {
        return Ok(module.clone());
    }
    let mut specialiser = MixinSpecialiser {
        definitions: &definitions,
        classes,
        specialised: HashSet::new(),
        next: 0,
        pending: Vec::new(),
        error: None,
    };
    let mut body = Vec::with_capacity(module.body.len());
    let mut held = Vec::new();
    for item in &module.body {
        if mixin_definition_of(item).is_some() {
            held.push(item.clone());
            continue;
        }
        let mut item = item.clone();
        item.visit_mut_with(&mut specialiser);
        body.append(&mut specialiser.pending);
        // `const C = Loud(Base)` is now `const C = __thaw_mixin_Loud_0`: C names that class too
        if let ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) = &item {
            for declarator in &declaration.decls {
                if let (Pat::Ident(binding), Some(Expr::Ident(value))) = (&declarator.name, declarator.init.as_deref()) {
                    if let Some(class) = specialiser.classes.get(value.sym.as_ref()).cloned() {
                        specialiser.classes.insert(binding.id.sym.to_string(), class);
                    }
                }
            }
        }
        body.push(item);
    }
    if let Some(error) = specialiser.error {
        return Err(error);
    }
    // `const C = Loud(Base)` became `const C = __thaw_mixin_Loud_0`: every use of `C` names that class instead
    // (`x instanceof C`, `new C()`, `C.stat`, `class D extends C`), and the alias declaration goes.
    let specialised = std::mem::take(&mut specialiser.specialised);
    let mut binding_counts = BindingCounts::default();
    body.visit_with(&mut binding_counts);
    let mut collector = AliasCollector { specialised: &specialised, counts: &binding_counts.0, found: HashMap::new() };
    body.visit_with(&mut collector);
    let aliases = collector.found;
    if !aliases.is_empty() {
        body.visit_mut_with(&mut AliasRenamer(&aliases));
        body.retain(|item| !is_alias_declaration(item, &aliases));
    }
    // a mixin that is still referenced (passed as a value) keeps its definition
    let mut uses = IdentUses::default();
    body.visit_with(&mut uses);
    let mut result = Vec::with_capacity(body.len() + held.len());
    for item in held {
        if let Some((name, _)) = mixin_definition_of(&item) {
            if uses.0.contains(&name) {
                result.push(item);
            }
        }
    }
    result.append(&mut body);
    Ok(Module { body: result, ..module.clone() })
}
