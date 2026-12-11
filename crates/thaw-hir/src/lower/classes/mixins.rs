// Per-call-site specialisation of class mixins.
//
// `const Loud = (B) => class extends B { ... }` and `function Loud<T extends Ctor>(B: T) { return class extends B { ... } }`
// are functions from a class to a class. A native class must name its base statically, so each call `Loud(Base)`
// whose argument is a class declared at module level becomes its own class
// `class __thaw_mixin_Loud_0 extends Base { ... }` (one per call site) and the call is replaced by that class's name.
// Calls nest (`Loud(Tagged(Base))`: the inner one is replaced first) and the result may be bound (`const C = Loud(Base)`)
// or extended (`class Final extends Loud(Base) {}`). The definition may be exported (flattened modules are one module).
//
// Where the class is declared decides its identity, as in JavaScript (a new class per evaluation of the call):
// a call that runs once at module level gets a module-level class; a call inside a function or block gets a *local*
// class declared right before the statement that holds the call, which the local-class lifting then gives its
// per-evaluation token (`mk() instanceof` is distinct between two calls of the enclosing function). A call in a place
// with no statement list (an expression-bodied arrow, a field initialiser) is a build error naming the mixin.
//
// Extra parameters (`(B, name) => class extends B { who() { return name; } }`) are substituted per call site when the
// argument is a literal or a module-level constant; any other argument, and a call whose base is not a class declared at
// module level, is a build error naming the mixin. Mixin definitions that are no longer called are dropped.
//
// This file is `include!`d into `lower.rs` after `normalization.rs`; the pass runs before class lifting.

struct MixinDefinition {
    class: swc_ecma_ast::ClassExpr,
    params: Vec<String>,
    base_index: usize,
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
fn mixin_from_function(params: Vec<String>, body: MixinBody<'_>) -> Option<MixinDefinition> {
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
    Some(MixinDefinition { class, params, base_index })
}

enum MixinBody<'a> {
    Expr(&'a Expr),
    Statements(&'a [Stmt]),
}

fn mixin_definition_of(item: &ModuleItem) -> Option<(String, MixinDefinition)> {
    let declaration = match item {
        ModuleItem::Stmt(Stmt::Decl(declaration)) => declaration,
        // `export const M = ...` / `export function M(...)`: the definition of an exported mixin
        ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => &export.decl,
        _ => return None,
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
            let definition = mixin_from_function(params, MixinBody::Statements(&body.stmts))?;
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
            let definition = mixin_from_function(params, body)?;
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
    /// Module-level `const` names: the arguments, besides literals, that may be substituted into a specialised class.
    constants: HashSet<String>,
    next: usize,
    pending: Vec<ModuleItem>,
    /// Local classes for the calls of the statement being visited, declared right before it.
    pending_local: Vec<Stmt>,
    /// Nesting of functions, blocks and loops: zero for a call that runs once at module level.
    local_depth: usize,
    /// Nesting of places with no statement list (expression-bodied arrows, field initialisers).
    no_statements_depth: usize,
    error: Option<String>,
}

/// Whether `value` can be copied into a specialised class in place of a mixin parameter.
fn is_static_mixin_argument(value: &Expr, constants: &HashSet<String>) -> bool {
    match value {
        Expr::Lit(swc_ecma_ast::Lit::Regex(_)) => false,
        Expr::Lit(_) => true,
        Expr::Tpl(template) => template.exprs.is_empty(),
        Expr::Unary(unary) => {
            matches!(unary.op, swc_ecma_ast::UnaryOp::Minus | swc_ecma_ast::UnaryOp::Plus)
                && matches!(peel_parens(&unary.arg), Expr::Lit(swc_ecma_ast::Lit::Num(_)))
        }
        Expr::Ident(ident) => constants.contains(ident.sym.as_ref()),
        _ => false,
    }
}

/// Replaces reads of a mixin parameter with the call's argument.
struct MixinParamSubstituter<'a> {
    name: &'a str,
    value: &'a Expr,
    shadowed: Vec<bool>,
}

impl VisitMut for MixinParamSubstituter<'_> {
    fn visit_mut_function(&mut self, function: &mut swc_ecma_ast::Function) {
        let mut bindings = ClassSelfBindingCollector::default();
        for parameter in &function.params {
            parameter.pat.visit_with(&mut bindings);
        }
        if let Some(body) = &function.body {
            body.visit_with(&mut bindings);
        }
        self.shadowed.push(bindings.names.contains(self.name));
        function.visit_mut_children_with(self);
        self.shadowed.pop();
    }

    fn visit_mut_arrow_expr(&mut self, arrow: &mut swc_ecma_ast::ArrowExpr) {
        let mut bindings = ClassSelfBindingCollector::default();
        for parameter in &arrow.params {
            parameter.visit_with(&mut bindings);
        }
        arrow.body.visit_with(&mut bindings);
        self.shadowed.push(bindings.names.contains(self.name));
        arrow.visit_mut_children_with(self);
        self.shadowed.pop();
    }

    fn visit_mut_prop(&mut self, property: &mut swc_ecma_ast::Prop) {
        if let swc_ecma_ast::Prop::Shorthand(ident) = property {
            if ident.sym == *self.name && !self.shadowed.iter().any(|shadowed| *shadowed) {
                *property = swc_ecma_ast::Prop::KeyValue(swc_ecma_ast::KeyValueProp {
                    key: swc_ecma_ast::PropName::Ident(swc_ecma_ast::IdentName::new(
                        ident.sym.clone(),
                        swc_common::DUMMY_SP,
                    )),
                    value: Box::new(self.value.clone()),
                });
                return;
            }
        }
        property.visit_mut_children_with(self);
    }

    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        expression.visit_mut_children_with(self);
        if let Expr::Ident(ident) = expression {
            if ident.sym == *self.name && !self.shadowed.iter().any(|shadowed| *shadowed) {
                *expression = self.value.clone();
            }
        }
    }
}

/// A loop body that is not a block becomes one, so a mixin call in it has a statement list to declare its class in.
fn wrap_loop_body(body: &mut Box<Stmt>) {
    if !matches!(body.as_ref(), Stmt::Block(_)) {
        let inner = std::mem::replace(body.as_mut(), Stmt::Empty(swc_ecma_ast::EmptyStmt { span: swc_common::DUMMY_SP }));
        **body = Stmt::Block(swc_ecma_ast::BlockStmt {
            span: swc_common::DUMMY_SP,
            ctxt: swc_common::SyntaxContext::empty(),
            stmts: vec![inner],
        });
    }
}

impl MixinSpecialiser<'_> {
    fn fail(&mut self, message: String) {
        self.error.get_or_insert(message);
    }
}

impl VisitMut for MixinSpecialiser<'_> {
    fn visit_mut_stmts(&mut self, statements: &mut Vec<Stmt>) {
        // the local classes of a statement's mixin calls are declared right before that statement
        let mut rewritten = Vec::with_capacity(statements.len());
        for mut statement in std::mem::take(statements) {
            let outer = std::mem::take(&mut self.pending_local);
            statement.visit_mut_with(self);
            rewritten.append(&mut self.pending_local);
            self.pending_local = outer;
            rewritten.push(statement);
        }
        *statements = rewritten;
    }

    fn visit_mut_function(&mut self, function: &mut swc_ecma_ast::Function) {
        self.local_depth += 1;
        function.visit_mut_children_with(self);
        self.local_depth -= 1;
    }

    fn visit_mut_arrow_expr(&mut self, arrow: &mut swc_ecma_ast::ArrowExpr) {
        self.local_depth += 1;
        let expression_body = matches!(arrow.body.as_ref(), swc_ecma_ast::ArrowFunctionBody::Expr(_));
        if expression_body {
            self.no_statements_depth += 1;
        }
        arrow.visit_mut_children_with(self);
        if expression_body {
            self.no_statements_depth -= 1;
        }
        self.local_depth -= 1;
    }

    fn visit_mut_block_stmt(&mut self, block: &mut swc_ecma_ast::BlockStmt) {
        self.local_depth += 1;
        block.visit_mut_children_with(self);
        self.local_depth -= 1;
    }

    fn visit_mut_class_prop(&mut self, property: &mut swc_ecma_ast::ClassProp) {
        self.no_statements_depth += 1;
        property.visit_mut_children_with(self);
        self.no_statements_depth -= 1;
    }

    fn visit_mut_for_stmt(&mut self, statement: &mut swc_ecma_ast::ForStmt) {
        wrap_loop_body(&mut statement.body);
        statement.visit_mut_children_with(self);
    }

    fn visit_mut_for_in_stmt(&mut self, statement: &mut swc_ecma_ast::ForInStmt) {
        wrap_loop_body(&mut statement.body);
        statement.visit_mut_children_with(self);
    }

    fn visit_mut_for_of_stmt(&mut self, statement: &mut swc_ecma_ast::ForOfStmt) {
        wrap_loop_body(&mut statement.body);
        statement.visit_mut_children_with(self);
    }

    fn visit_mut_while_stmt(&mut self, statement: &mut swc_ecma_ast::WhileStmt) {
        wrap_loop_body(&mut statement.body);
        statement.visit_mut_children_with(self);
    }

    fn visit_mut_do_while_stmt(&mut self, statement: &mut swc_ecma_ast::DoWhileStmt) {
        wrap_loop_body(&mut statement.body);
        statement.visit_mut_children_with(self);
    }

    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        expression.visit_mut_children_with(self);
        // `new (Loud(Base))(..)`: the parenthesised call is now a class name; `new C(..)` names the class directly
        if let Expr::New(construction) = expression {
            if let Expr::Paren(paren) = construction.callee.as_ref() {
                if matches!(paren.expr.as_ref(), Expr::Ident(ident) if self.specialised.contains(ident.sym.as_ref())) {
                    let inner = paren.expr.clone();
                    construction.callee = inner;
                }
            }
        }
        let Expr::Call(call) = expression else { return };
        let swc_ecma_ast::Callee::Expr(callee) = &call.callee else { return };
        let Expr::Ident(mixin) = callee.as_ref() else { return };
        let Some(definition) = self.definitions.get(mixin.sym.as_ref()) else { return };
        let name = mixin.sym.to_string();
        let display = display_mixin_name(&name).to_string();
        let arguments_fit = call.args.len() == definition.params.len() && call.args.iter().all(|argument| argument.spread.is_none());
        let base_class = if arguments_fit {
            match peel_type_wrappers(&call.args[definition.base_index].expr) {
                Expr::Ident(base) => self.classes.get(base.sym.as_ref()).cloned(),
                _ => None,
            }
        } else {
            None
        };
        let Some(base_class) = base_class else {
            self.fail(format!(
                "class mixin `{display}` needs a class declared at module level as its base at every call; a dynamic base class cannot be compiled"
            ));
            return;
        };
        // the other parameters are copied into the class: the argument must be a literal or a module-level constant
        let mut substitutions: Vec<(String, Expr)> = Vec::new();
        for (index, argument) in call.args.iter().enumerate() {
            if index == definition.base_index {
                continue;
            }
            let value = peel_type_wrappers(&argument.expr);
            if !is_static_mixin_argument(value, &self.constants) {
                self.fail(format!(
                    "class mixin `{display}` takes the extra parameter `{}`; its argument must be a literal or a module-level constant at every call",
                    definition.params[index]
                ));
                return;
            }
            substitutions.push((definition.params[index].clone(), value.clone()));
        }
        let local = self.local_depth > 0;
        if local && self.no_statements_depth > 0 {
            self.fail(format!(
                "class mixin `{display}` is called where no statement can hold its class (an expression-bodied arrow or a field initialiser); use a block body so each evaluation gets its own class"
            ));
            return;
        }
        // one class per evaluation of the call, as in JavaScript: a module-level class for a call that runs once,
        // a local class (lifted with a per-evaluation token) for a call in a function, block or loop
        let synthetic = format!("__thaw_mixin_{display}_{}", self.next);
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
        for (parameter, value) in &substitutions {
            class.visit_mut_with(&mut MixinParamSubstituter { name: parameter, value, shadowed: Vec::new() });
        }
        // A local class that captures nothing would be hoisted and shared by every evaluation. A private field
        // initialised from a local constant makes it a capturing class, so the class lifting gives each evaluation
        // its own class identity (a token), as JavaScript does.
        let site = format!("__thaw_mixin_site_{}", self.next);
        if local {
            class.body.push(capture_snippet_member(&format!("#thaw_mixin_site: number = {site};")));
        }
        let declaration = Decl::Class(ClassDecl {
            ident: swc_ecma_ast::Ident::new_no_ctxt(synthetic.as_str().into(), swc_common::DUMMY_SP),
            declare: false,
            class: Box::new(class),
        });
        if local {
            self.pending_local.push(capture_snippet_stmt(&format!("const {site} = {};", self.next)));
            self.pending_local.push(Stmt::Decl(declaration));
        } else {
            self.pending.push(ModuleItem::Stmt(Stmt::Decl(declaration)));
        }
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
        } else if let ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration)))
        | ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(swc_ecma_ast::ExportDecl {
            decl: Decl::Class(declaration),
            ..
        })) = item
        {
            classes.insert(declaration.ident.sym.to_string(), declaration.ident.sym.to_string());
        }
    }
    if definitions.is_empty() {
        return Ok(module.clone());
    }
    let mut constants = HashSet::new();
    for item in &module.body {
        let declaration = match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => declaration,
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(swc_ecma_ast::ExportDecl { decl: Decl::Var(declaration), .. })) => declaration,
            _ => continue,
        };
        if declaration.kind == swc_ecma_ast::VarDeclKind::Const {
            for declarator in &declaration.decls {
                if let Pat::Ident(binding) = &declarator.name {
                    constants.insert(binding.id.sym.to_string());
                }
            }
        }
    }
    let mut specialiser = MixinSpecialiser {
        definitions: &definitions,
        classes,
        specialised: HashSet::new(),
        constants,
        next: 0,
        pending: Vec::new(),
        pending_local: Vec::new(),
        local_depth: 0,
        no_statements_depth: 0,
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
        // a local class with no statement list around it (a loop header): declared at module level instead
        body.extend(specialiser.pending_local.drain(..).map(ModuleItem::Stmt));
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
