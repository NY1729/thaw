// Lambda lifting of classes declared inside a function that capture locals of that function.
//
// `function f(label: string) { class Made { tag(): string { return label; } } return new Made(); }` becomes a
// module-level class `Made__thaw_local1` that receives the captured values (and a per-evaluation token) as hidden
// leading constructor arguments, keeps them in hidden private fields, and is constructed with them at every
// `new Made(...)`. Each evaluation of the declaration takes a fresh token, so `x instanceof Made` between two
// evaluations (a class declared in a loop, a function called twice) is false as in JavaScript.
//
// Only captures that are never reassigned (a for-loop header update excepted) are lifted by value; anything else
// (reassigned captures, captured functions or classes, statics that read captures, nested `function` bodies that
// read captures) keeps the explicit "captures a local" diagnostic. See `class_capture_report`.
//
// This file is `include!`d into `lower.rs` after `local_classes.rs`.

const CAPTURE_FIELD_PREFIX: &str = "__thaw_cap_";

fn capture_snippet_module(text: &str) -> Module {
    thaw_parser::parse_typescript(text).expect("compiler-generated class lifting snippet parses")
}

fn capture_snippet_stmt(text: &str) -> Stmt {
    match capture_snippet_module(text).body.remove(0) {
        ModuleItem::Stmt(statement) => statement,
        ModuleItem::ModuleDecl(_) => unreachable!("snippet is a statement"),
    }
}

fn capture_snippet_expr(text: &str) -> Expr {
    match capture_snippet_stmt(&format!("({text});")) {
        Stmt::Expr(statement) => match *statement.expr {
            Expr::Paren(paren) => *paren.expr,
            other => other,
        },
        _ => unreachable!("snippet is an expression"),
    }
}

fn capture_snippet_member(text: &str) -> ClassMember {
    match capture_snippet_stmt(&format!("class __ThawSnippet {{ {text} }}")) {
        Stmt::Decl(Decl::Class(mut declaration)) => declaration.class.body.remove(0),
        _ => unreachable!("snippet is a class member"),
    }
}

fn capture_private_name(name: &str) -> String {
    format!("{CAPTURE_FIELD_PREFIX}{name}")
}

#[derive(Clone, Default)]
struct CaptureBinding {
    type_ann: Option<Box<swc_ecma_ast::TsTypeAnn>>,
}

/// The bindings of one function scope and the names assigned anywhere inside it (closures included).
#[derive(Default)]
struct CaptureScope {
    vars: HashMap<String, CaptureBinding>,
    callables: HashSet<String>,
    assigned: HashSet<String>,
    declared: HashSet<String>,
}

#[derive(Default)]
struct CaptureBindings {
    vars: HashMap<String, CaptureBinding>,
    callables: HashSet<String>,
    /// Variables declared by a plain `let x = ...` / `var x` / `const x` declarator (not parameters).
    declared: HashSet<String>,
}

impl Visit for CaptureBindings {
    fn visit_var_declarator(&mut self, declarator: &swc_ecma_ast::VarDeclarator) {
        if let Pat::Ident(binding) = &declarator.name {
            self.declared.insert(binding.id.sym.to_string());
            self.vars.insert(
                binding.id.sym.to_string(),
                CaptureBinding { type_ann: binding.type_ann.clone() },
            );
        }
        declarator.visit_children_with(self);
    }
    fn visit_param(&mut self, parameter: &swc_ecma_ast::Param) {
        if let Pat::Ident(binding) = &parameter.pat {
            self.vars.insert(
                binding.id.sym.to_string(),
                CaptureBinding { type_ann: binding.type_ann.clone() },
            );
        }
        parameter.visit_children_with(self);
    }
    fn visit_binding_ident(&mut self, binding: &swc_ecma_ast::BindingIdent) {
        self.vars.entry(binding.id.sym.to_string()).or_insert_with(|| CaptureBinding { type_ann: binding.type_ann.clone() });
    }
    fn visit_fn_decl(&mut self, declaration: &FnDecl) {
        self.callables.insert(declaration.ident.sym.to_string());
    }
    fn visit_class_decl(&mut self, declaration: &ClassDecl) {
        self.callables.insert(declaration.ident.sym.to_string());
    }
    fn visit_simple_assign_target(&mut self, target: &SimpleAssignTarget) {
        if !matches!(target, SimpleAssignTarget::Ident(_)) {
            target.visit_children_with(self);
        }
    }
    fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}
    fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}
    fn visit_class(&mut self, _: &swc_ecma_ast::Class) {}
}

#[derive(Default)]
struct CaptureAssigned {
    names: HashSet<String>,
    /// Loop-header variables whose `update` expression (`i++`) is not a reassignment of the per-iteration binding.
    header_names: Vec<HashSet<String>>,
    in_update: bool,
}

impl CaptureAssigned {
    fn note(&mut self, name: &str) {
        if self.in_update && self.header_names.last().is_some_and(|names| names.contains(name)) {
            return;
        }
        self.names.insert(name.to_string());
    }
}

impl Visit for CaptureAssigned {
    fn visit_assign_expr(&mut self, assignment: &swc_ecma_ast::AssignExpr) {
        match &assignment.left {
            // `x = ...` reassigns `x`; `x.f = ...` / `x[i] = ...` only mutates the object it holds
            AssignTarget::Simple(SimpleAssignTarget::Ident(binding)) => self.note(binding.id.sym.as_ref()),
            AssignTarget::Simple(_) => {}
            AssignTarget::Pat(pattern) => {
                let mut bindings = BoundAndMentioned::default();
                pattern.visit_with(&mut bindings);
                for name in bindings.mentioned.iter().chain(bindings.bound.iter()) {
                    self.note(name);
                }
            }
        }
        assignment.visit_children_with(self);
    }
    fn visit_update_expr(&mut self, update: &swc_ecma_ast::UpdateExpr) {
        if let Expr::Ident(ident) = update.arg.as_ref() {
            self.note(ident.sym.as_ref());
        }
        update.visit_children_with(self);
    }
    fn visit_for_stmt(&mut self, statement: &swc_ecma_ast::ForStmt) {
        let mut declared = ScopeBindings::default();
        if let Some(swc_ecma_ast::VarDeclOrExpr::VarDecl(declaration)) = &statement.init {
            declaration.visit_with(&mut declared);
        }
        statement.init.visit_with(self);
        statement.test.visit_with(self);
        self.header_names.push(declared.0);
        self.in_update = true;
        statement.update.visit_with(self);
        self.in_update = false;
        self.header_names.pop();
        statement.body.visit_with(self);
    }
}

fn capture_scope(parameters: &[&Pat], body: Option<&swc_ecma_ast::FunctionBody>) -> CaptureScope {
    let mut bindings = CaptureBindings::default();
    for pattern in parameters {
        if let Pat::Ident(binding) = pattern {
            bindings.vars.insert(binding.id.sym.to_string(), CaptureBinding { type_ann: binding.type_ann.clone() });
        } else {
            pattern.visit_with(&mut bindings);
        }
    }
    if let Some(body) = body {
        body.visit_with(&mut bindings);
    }
    let mut assigned = CaptureAssigned::default();
    if let Some(body) = body {
        body.visit_with(&mut assigned);
    }
    CaptureScope { vars: bindings.vars, callables: bindings.callables, assigned: assigned.names, declared: bindings.declared }
}

/// Names of the enclosing function's reassigned `let` variables that a class declared anywhere inside it reads:
/// those are shared mutable state between the function and the class instances, so they are boxed in a cell.
fn boxable_captures(scope: &CaptureScope, body: &swc_ecma_ast::FunctionBody) -> Vec<String> {
    #[derive(Default)]
    struct ClassMentions(HashSet<String>);
    impl Visit for ClassMentions {
        fn visit_class(&mut self, class: &swc_ecma_ast::Class) {
            let mut usage = BoundAndMentioned::default();
            class.visit_with(&mut usage);
            self.0.extend(usage.mentioned.into_iter().filter(|name| !usage.bound.contains(name)));
        }
    }
    let mut mentions = ClassMentions::default();
    body.visit_with(&mut mentions);
    let mut names = scope
        .assigned
        .iter()
        .filter(|name| scope.declared.contains(*name) && mentions.0.contains(*name) && !scope.callables.contains(*name))
        .cloned()
        .collect::<Vec<_>>();
    names.sort();
    names
}

/// The element type of a cell for `declaration`: a simple annotation, else the literal initialiser's type, else `any`.
fn cell_element_type(
    binding: &CaptureBinding,
    init: Option<&Expr>,
    types: &HashMap<String, CaptureBinding>,
) -> &'static str {
    let keyword_type = |annotation: &swc_ecma_ast::TsTypeAnn| match annotation.type_ann.as_ref() {
        swc_ecma_ast::TsType::TsKeywordType(keyword) => match keyword.kind {
            TsKeywordTypeKind::TsNumberKeyword => "number",
            TsKeywordTypeKind::TsStringKeyword => "string",
            TsKeywordTypeKind::TsBooleanKeyword => "boolean",
            _ => "any",
        },
        _ => "any",
    };
    if let Some(annotation) = &binding.type_ann {
        return keyword_type(annotation);
    }
    match init {
        Some(Expr::Lit(Lit::Num(_))) => "number",
        Some(Expr::Lit(Lit::Str(_))) => "string",
        Some(Expr::Lit(Lit::Bool(_))) => "boolean",
        // `let count = start;` takes the declared type of the variable it copies
        Some(Expr::Ident(source)) => types
            .get(source.sym.as_ref())
            .and_then(|binding| binding.type_ann.as_deref())
            .map_or("any", keyword_type),
        _ => "any",
    }
}

/// Moves reassigned captured variables into `__ThawCell` objects: the declaration allocates the cell, every read
/// is `name.v` and every write is `name.v = ...`.
struct CaptureBoxRewriter<'a> {
    names: &'a HashSet<String>,
    types: &'a HashMap<String, CaptureBinding>,
    /// The cell element types that were allocated.
    used: Vec<&'static str>,
}

impl CaptureBoxRewriter<'_> {
    fn cell_access(name: &str) -> Expr {
        capture_snippet_expr(&format!("{name}.v"))
    }
}

impl VisitMut for CaptureBoxRewriter<'_> {
    fn visit_mut_var_declarator(&mut self, declarator: &mut swc_ecma_ast::VarDeclarator) {
        // the element type is read from the declaration as written, before its initialiser is rewritten
        let element = match &declarator.name {
            Pat::Ident(binding) if self.names.contains(binding.id.sym.as_ref()) => Some(cell_element_type(
                &CaptureBinding { type_ann: binding.type_ann.clone() },
                declarator.init.as_deref(),
                self.types,
            )),
            _ => None,
        };
        declarator.init.visit_mut_with(self);
        let (Pat::Ident(binding), Some(element)) = (&mut declarator.name, element) else { return };
        self.used.push(element);
        let init = match declarator.init.take() {
            Some(expression) => expression,
            None => Box::new(capture_snippet_expr("undefined")),
        };
        let mut cell = capture_snippet_expr(&format!("new __ThawCell_{element}(0)"));
        if let Expr::New(new) = &mut cell {
            new.args = Some(vec![swc_ecma_ast::ExprOrSpread { spread: None, expr: init }]);
        }
        declarator.init = Some(Box::new(cell));
        let annotation = capture_snippet_stmt(&format!("let __thaw_cell: __ThawCell_{element};"));
        if let Stmt::Decl(Decl::Var(mut declaration)) = annotation {
            if let Pat::Ident(snippet) = &mut declaration.decls[0].name {
                binding.type_ann = snippet.type_ann.take();
            }
        }
    }

    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        if let Expr::Ident(ident) = expression {
            if self.names.contains(ident.sym.as_ref()) {
                *expression = Self::cell_access(ident.sym.as_ref());
            }
            return;
        }
        expression.visit_mut_children_with(self);
    }

    fn visit_mut_assign_expr(&mut self, assignment: &mut swc_ecma_ast::AssignExpr) {
        assignment.right.visit_mut_with(self);
        match &mut assignment.left {
            AssignTarget::Simple(SimpleAssignTarget::Ident(binding)) => {
                if self.names.contains(binding.id.sym.as_ref()) {
                    if let Expr::Member(member) = Self::cell_access(binding.id.sym.as_ref()) {
                        assignment.left = AssignTarget::Simple(SimpleAssignTarget::Member(member));
                    }
                }
            }
            other => other.visit_mut_with(self),
        }
    }

    fn visit_mut_prop(&mut self, property: &mut Prop) {
        if let Prop::Shorthand(ident) = property {
            if self.names.contains(ident.sym.as_ref()) {
                let key = PropName::Ident(IdentName::new(ident.sym.clone(), ident.span));
                *property = Prop::KeyValue(KeyValueProp { key, value: Box::new(Self::cell_access(ident.sym.as_ref())) });
                return;
            }
        }
        property.visit_mut_children_with(self);
    }

    fn visit_mut_function(&mut self, function: &mut swc_ecma_ast::Function) {
        // a nested function that declares the same name has its own variable
        let mut bindings = ScopeBindings::default();
        for parameter in &function.params {
            parameter.visit_with(&mut bindings);
        }
        if let Some(body) = &function.body {
            body.visit_with(&mut bindings);
        }
        if bindings.0.iter().any(|name| self.names.contains(name)) {
            return;
        }
        function.visit_mut_children_with(self);
    }
}

/// Rewrites every use of a lifted class in its enclosing statements.
struct CaptureUseRewriter<'a> {
    old: &'a str,
    new: &'a str,
    /// Hidden leading constructor arguments, in constructor order (captured locals, then tokens).
    arguments: &'a [String],
    token: &'a str,
    token_method: &'a str,
    /// The per-evaluation constructor value standing for the class name outside `new`, `instanceof` and `extends`
    /// (set when the module reads constructors or prototypes).
    value_name: Option<&'a str>,
    value_names: &'a HashMap<String, String>,
    /// Each `new` links the instance to its evaluation's prototype (see `link_evaluation_text`).
    link: bool,
}

/// `made` (a `new` of `lifted`), viewed as `any` once. The evaluation's prototype is held only by the constructor
/// value and by instances' records, and a record is made by the first view: without one here, a collection before
/// the program's first view drops the prototype and `.constructor` of the instance is lost.
fn link_evaluation_text(lifted: &str, made: &str) -> String {
    format!("((__thaw_made: {lifted}): {lifted} => {{ const __thaw_view: any = __thaw_made; return __thaw_made; }})({made})")
}

impl VisitMut for CaptureUseRewriter<'_> {
    fn visit_mut_class(&mut self, class: &mut swc_ecma_ast::Class) {
        // the base class of a derived class is the lifted class itself, never the constructor function
        if let Some(Expr::Ident(base)) = class.super_class.as_deref_mut() {
            if base.sym == *self.old {
                base.sym = self.new.into();
            }
        } else if let Some(base) = class.super_class.as_mut() {
            base.visit_mut_with(self);
        }
        class.body.visit_mut_with(self);
    }

    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        match expression {
            Expr::New(new) if matches!(new.callee.as_ref(), Expr::Ident(callee) if callee.sym == *self.old) => {
                new.args.get_or_insert_with(Vec::new).visit_mut_with(self);
                let mut arguments = self
                    .arguments
                    .iter()
                    .map(|name| swc_ecma_ast::ExprOrSpread {
                        spread: None,
                        expr: Box::new(capture_snippet_expr(self.value_names.get(name).unwrap_or(name))),
                    })
                    .collect::<Vec<_>>();
                arguments.append(new.args.as_mut().expect("arguments present"));
                new.args = Some(arguments);
                *new.callee = capture_snippet_expr(self.new);
                if self.link {
                    let mut linked = capture_snippet_expr(&link_evaluation_text(self.new, "0"));
                    if let Expr::Call(call) = &mut linked {
                        *call.args[0].expr = std::mem::replace(expression, Expr::Invalid(swc_ecma_ast::Invalid { span: swc_common::DUMMY_SP }));
                    }
                    *expression = linked;
                }
            }
            Expr::Bin(binary)
                if binary.op == BinaryOp::InstanceOf
                    && matches!(binary.right.as_ref(), Expr::Ident(class) if class.sym == *self.old) =>
            {
                binary.left.visit_mut_with(self);
                let left = std::mem::replace(binary.left.as_mut(), Expr::Invalid(swc_ecma_ast::Invalid { span: swc_common::DUMMY_SP }));
                *expression = match &left {
                    // a plain identifier has no side effects to repeat: `x instanceof C && x.token() === tok`
                    Expr::Ident(ident) => {
                        let text = ident.sym.to_string();
                        Expr::Paren(swc_ecma_ast::ParenExpr {
                            span: swc_common::DUMMY_SP,
                            expr: Box::new(capture_snippet_expr(&format!(
                                "{text} instanceof {} && {text}.{}() === {}",
                                self.new, self.token_method, self.token
                            ))),
                        })
                    }
                    _ => Expr::Call(swc_ecma_ast::CallExpr {
                        span: swc_common::DUMMY_SP,
                        ctxt: Default::default(),
                        callee: Callee::Expr(Box::new(capture_snippet_expr(&format!(
                            "((__thaw_probe: any): boolean => __thaw_probe instanceof {} && __thaw_probe.{}() === {})",
                            self.new, self.token_method, self.token
                        )))),
                        args: vec![swc_ecma_ast::ExprOrSpread { spread: None, expr: Box::new(left) }],
                        type_args: None,
                    }),
                };
            }
            Expr::Ident(ident) if ident.sym == *self.old => {
                ident.sym = self.value_name.unwrap_or(self.new).into();
            }
            // `x.constructor` of a lifted instance reads the instance's own evaluation constructor: go through
            // the dynamic view, whose prototype chain names that evaluation
            Expr::Member(member)
                if self.value_name.is_some()
                    && matches!(&member.prop, MemberProp::Ident(property) if property.sym == *"constructor") =>
            {
                member.obj.visit_mut_with(self);
                let object = std::mem::replace(member.obj.as_mut(), Expr::Invalid(swc_ecma_ast::Invalid { span: swc_common::DUMMY_SP }));
                // an `any`-typed parameter makes the instance cross as its dynamic view (a cast would not)
                *member.obj = Expr::Call(swc_ecma_ast::CallExpr {
                    span: swc_common::DUMMY_SP,
                    ctxt: Default::default(),
                    callee: Callee::Expr(Box::new(capture_snippet_expr("(__thaw_probe: any): any => __thaw_probe"))),
                    args: vec![swc_ecma_ast::ExprOrSpread { spread: None, expr: Box::new(object) }],
                    type_args: None,
                });
            }
            _ => expression.visit_mut_children_with(self),
        }
    }

    // `{ Local }` names the class as a value: the property keeps its name and takes the class value
    fn visit_mut_prop(&mut self, property: &mut Prop) {
        if let Prop::Shorthand(ident) = property {
            if ident.sym == *self.old {
                let key = PropName::Ident(IdentName::new(ident.sym.clone(), ident.span));
                let value = capture_snippet_expr(self.value_name.unwrap_or(self.new));
                *property = Prop::KeyValue(KeyValueProp { key, value: Box::new(value) });
                return;
            }
        }
        property.visit_mut_children_with(self);
    }

    fn visit_mut_ts_type_ref(&mut self, reference: &mut swc_ecma_ast::TsTypeRef) {
        reference.visit_mut_children_with(self);
        if let swc_ecma_ast::TsEntityName::Ident(identifier) = &mut reference.type_name {
            if identifier.sym == *self.old {
                identifier.sym = self.new.into();
            }
        }
    }
}

/// Replaces captured identifiers inside a class member by the hidden private field.
struct CaptureFieldReplacer<'a> {
    names: &'a HashSet<String>,
}

impl VisitMut for CaptureFieldReplacer<'_> {
    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        if let Expr::Ident(ident) = expression {
            if self.names.contains(ident.sym.as_ref()) {
                *expression = capture_snippet_expr(&format!("this.#{}", capture_private_name(ident.sym.as_ref())));
            }
            return;
        }
        expression.visit_mut_children_with(self);
    }

    fn visit_mut_prop(&mut self, property: &mut Prop) {
        if let Prop::Shorthand(ident) = property {
            if self.names.contains(ident.sym.as_ref()) {
                let key = PropName::Ident(IdentName::new(ident.sym.clone(), ident.span));
                let value = capture_snippet_expr(&format!("this.#{}", capture_private_name(ident.sym.as_ref())));
                *property = Prop::KeyValue(KeyValueProp { key, value: Box::new(value) });
                return;
            }
        }
        property.visit_mut_children_with(self);
    }
}

/// Whether any non-arrow function expression (its own `this`) inside `class` mentions one of `names`.
fn capture_in_nested_function(class: &swc_ecma_ast::Class, names: &HashSet<String>) -> bool {
    struct Finder<'a> {
        names: &'a HashSet<String>,
        found: bool,
    }
    impl Visit for Finder<'_> {
        fn visit_fn_expr(&mut self, expression: &swc_ecma_ast::FnExpr) {
            let mut usage = BoundAndMentioned::default();
            expression.visit_with(&mut usage);
            if usage.mentioned.iter().any(|name| self.names.contains(name) && !usage.bound.contains(name)) {
                self.found = true;
            }
        }
        fn visit_fn_decl(&mut self, declaration: &FnDecl) {
            let mut usage = BoundAndMentioned::default();
            declaration.visit_with(&mut usage);
            if usage.mentioned.iter().any(|name| self.names.contains(name) && !usage.bound.contains(name)) {
                self.found = true;
            }
        }
    }
    let mut finder = Finder { names, found: false };
    class.visit_with(&mut finder);
    finder.found
}

struct LiftedCaptureClass {
    /// The constructor parameters the class had before the hidden ones were prepended.
    original_params: Vec<ParamOrTsParamProp>,
    /// Constructor-order hidden arguments at every `new` site (captured locals and tokens).
    arguments: Vec<String>,
    token: String,
    token_method: String,
    /// Static members moved out of the lifted class: they are state of one evaluation, set on its constructor value.
    statics: Vec<ClassMember>,
    /// The module reads constructors: instances are linked at construction (`link_evaluation_text`).
    identity: bool,
}

struct CaptureLifter {
    scopes: Vec<CaptureScope>,
    lifted: Vec<ModuleItem>,
    lifted_classes: HashMap<String, LiftedCaptureClass>,
    /// The constructor parameters of every module-level and lifted class (an implicit constructor forwards them).
    class_ctor_params: HashMap<String, Vec<ParamOrTsParamProp>>,
    next: usize,
    /// Element types of the cells allocated for boxed variables: the module needs `__ThawCell_<type>` classes.
    cell_types: BTreeSet<&'static str>,
    /// The module reads `.constructor`/`.prototype`/`getPrototypeOf`: lifted classes then get a per-evaluation
    /// constructor value registered with the engine.
    identity: bool,
    /// Class name -> the constant holding its evaluation's constructor value (hidden-argument uses of the name).
    value_names: HashMap<String, String>,
    /// The constants (of `value_names`) holding the value of a class whose chain ends in a JS-realm base.
    js_base_values: std::collections::HashSet<String>,
    /// The first unsupported use found (reported as the build error).
    error: Option<String>,
}

/// Mentions of a class name other than as the target of `new`; type positions are not value uses.
struct NonNewUses<'a> {
    name: &'a str,
    found: bool,
}

impl Visit for NonNewUses<'_> {
    fn visit_new_expr(&mut self, expression: &swc_ecma_ast::NewExpr) {
        match expression.callee.as_ref() {
            Expr::Ident(callee) if callee.sym == *self.name => expression.args.visit_with(self),
            _ => expression.visit_children_with(self),
        }
    }
    fn visit_ident(&mut self, ident: &swc_ecma_ast::Ident) {
        if ident.sym == *self.name {
            self.found = true;
        }
    }
    fn visit_ts_type(&mut self, _: &swc_ecma_ast::TsType) {}
}

/// Whether the module reads a constructor or a prototype of some value (`x.constructor`, `C.prototype`, `getPrototypeOf`).
fn module_reads_class_identity(module: &Module) -> bool {
    #[derive(Default)]
    struct Probe(bool);
    impl Visit for Probe {
        fn visit_member_expr(&mut self, member: &swc_ecma_ast::MemberExpr) {
            if matches!(&member.prop, MemberProp::Ident(property) if matches!(property.sym.as_ref(), "constructor" | "prototype" | "getPrototypeOf")) {
                self.0 = true;
            }
            member.visit_children_with(self);
        }
        // `x instanceof C` with a constructor value held in a variable needs the evaluation's prototype too
        fn visit_bin_expr(&mut self, binary: &swc_ecma_ast::BinExpr) {
            if binary.op == BinaryOp::InstanceOf {
                self.0 = true;
            }
            binary.visit_children_with(self);
        }
    }
    let mut probe = Probe::default();
    module.visit_with(&mut probe);
    probe.0
}

/// Gives the first function expression below `expression` the parameters `params`.
struct SetFunctionParams(Vec<swc_ecma_ast::Param>, bool);

impl VisitMut for SetFunctionParams {
    fn visit_mut_function(&mut self, function: &mut swc_ecma_ast::Function) {
        if !self.1 {
            function.params = std::mem::take(&mut self.0);
            self.1 = true;
        }
    }
}

impl CaptureLifter {
    /// Boxes the reassigned variables of `body` that a class declared inside it reads; true when anything changed.
    fn box_assigned_captures(&mut self, scope: &CaptureScope, body: &mut swc_ecma_ast::FunctionBody) -> bool {
        let boxed = boxable_captures(scope, body);
        if boxed.is_empty() {
            return false;
        }
        let names: HashSet<String> = boxed.into_iter().collect();
        let mut rewriter = CaptureBoxRewriter { names: &names, types: &scope.vars, used: Vec::new() };
        body.visit_mut_with(&mut rewriter);
        self.cell_types.extend(rewriter.used);
        true
    }

    fn lookup(&self, name: &str) -> Option<&CaptureScope> {
        self.scopes.iter().rev().find(|scope| scope.vars.contains_key(name) || scope.callables.contains(name))
    }

    /// The lifted replacement of `declaration`, or `None` when it captures nothing liftable.
    fn lift(&mut self, declaration: &ClassDecl) -> Option<(ClassDecl, Stmt, String, LiftedCaptureClass)> {
        let class = &declaration.class;
        let original = declaration.ident.sym.to_string();
        let mut usage = BoundAndMentioned::default();
        class.visit_with(&mut usage);
        let mut own = usage
            .mentioned
            .iter()
            .filter(|name| **name != original && !usage.bound.contains(*name) && !self.lifted_classes.contains_key(*name))
            .filter(|name| self.lookup(name).is_some())
            .cloned()
            .collect::<Vec<_>>();
        own.sort();
        let movable_statics = statics_movable(class, &self.class_ctor_params);
        // an instance member that names the class reads the evaluation's constructor value (it carries the statics)
        let names_itself = movable_statics
            && class.body.iter().any(|member| {
                !matches!(member, ClassMember::ClassProp(property) if property.is_static)
                    && !matches!(member, ClassMember::Method(method) if method.is_static)
                    && !matches!(member, ClassMember::StaticBlock(_))
                    && {
                        let mut member_usage = BoundAndMentioned::default();
                        member.visit_with(&mut member_usage);
                        member_usage.mentioned.contains(&original)
                    }
            });
        if names_itself {
            own.push(original.clone());
        }
        // a class extending a lifted class passes that class's hidden arguments through
        let base = match class.super_class.as_deref() {
            Some(Expr::Ident(base)) => self.lifted_classes.get(base.sym.as_ref()),
            _ => None,
        };
        let base_arguments = base.map(|base| base.arguments.clone()).unwrap_or_default();
        if own.is_empty() && base_arguments.is_empty() && !movable_statics {
            return None;
        }
        let mut bindings = HashMap::new();
        for name in &own {
            if names_itself && *name == original {
                bindings.insert(name.clone(), CaptureBinding { type_ann: None });
                continue;
            }
            let scope = self.lookup(name)?;
            if scope.callables.contains(name) || scope.assigned.contains(name) {
                return None;
            }
            bindings.insert(name.clone(), scope.vars.get(name)?.clone());
        }
        let names: HashSet<String> = own.iter().cloned().collect();
        if capture_in_nested_function(class, &names) {
            return None;
        }
        // statics are per-evaluation state: they move onto the evaluation's constructor value when that exists (plain
        // constructor parameters, no private statics, no instance member naming the class), else they stay shared
                for member in &class.body {
            if movable_statics {
                break;
            }
            let reads_capture = |member: &ClassMember| {
                let mut member_usage = BoundAndMentioned::default();
                member.visit_with(&mut member_usage);
                member_usage.mentioned.iter().any(|name| names.contains(name))
            };
            match member {
                ClassMember::ClassProp(property) if property.is_static && reads_capture(member) => return None,
                ClassMember::Method(method) if method.is_static && reads_capture(member) => return None,
                ClassMember::StaticBlock(_) => return None,
                _ => {}
            }
        }
        self.next += 1;
        let id = self.next;
        // the `__thaw_` suffix is what class name display strips (as for `Box__thaw_f64`): `constructor.name` is `Made`
        let lifted_name = format!("{original}__thaw_lifted{id}");
        let token = format!("__thaw_tok_{id}");
        let token_method = format!("__thaw_tokof_{id}");
        // hidden constructor arguments: base chain first, then own captures, then own token
        let mut arguments = base_arguments;
        for name in &own {
            if !arguments.contains(name) {
                arguments.push(name.clone());
            }
        }
        arguments.push(token.clone());
        let original_params = class
            .body
            .iter()
            .find_map(|member| match member {
                ClassMember::Constructor(constructor) => Some(constructor.params.clone()),
                _ => None,
            })
            .unwrap_or_else(|| match class.super_class.as_deref() {
                Some(Expr::Ident(base_ident)) => self.class_ctor_params.get(base_ident.sym.as_ref()).cloned()
                    .or_else(|| js_base_ctor_params(base_ident.sym.as_ref())).unwrap_or_default(),
                _ => Vec::new(),
            });
        let mut lifted = class.as_ref().clone();
        let mut statics = Vec::new();
        if movable_statics {
            // static private names live under hidden string keys of the constructor value
            let private_statics: HashSet<String> = lifted
                .body
                .iter()
                .filter_map(|member| match member {
                    ClassMember::PrivateProp(property) if property.is_static => Some(property.key.name.to_string()),
                    ClassMember::PrivateMethod(method) if method.is_static => Some(method.key.name.to_string()),
                    _ => None,
                })
                .collect();
            if !private_statics.is_empty() {
                lifted.body.visit_mut_with(&mut PrivateStaticRewriter(&private_statics));
            }
            let (kept, moved): (Vec<ClassMember>, Vec<ClassMember>) = lifted.body.drain(..).partition(|member| {
                !matches!(member, ClassMember::ClassProp(property) if property.is_static)
                    && !matches!(member, ClassMember::Method(method) if method.is_static)
                    && !matches!(member, ClassMember::PrivateProp(property) if property.is_static)
                    && !matches!(member, ClassMember::PrivateMethod(method) if method.is_static)
                    && !matches!(member, ClassMember::StaticBlock(_))
            });
            lifted.body = kept;
            statics = moved;
        }
        let mut members = Vec::new();
        // hidden fields (own captures and own token only; inherited ones live in the base)
        let mut hidden = own.clone();
        hidden.push(token.clone());
        for name in &hidden {
            let type_ann = if *name == token {
                None
            } else {
                bindings.get(name).and_then(|binding| binding.type_ann.clone())
            };
            let mut member = capture_snippet_member(&format!(
                "#{}: {};",
                capture_private_name(name),
                if *name == token { "number" } else { "any" }
            ));
            if let (ClassMember::PrivateProp(property), Some(type_ann)) = (&mut member, type_ann) {
                property.type_ann = Some(type_ann);
            }
            members.push(member);
        }
        members.push(capture_snippet_member(&format!(
            "{token_method}(): number {{ return this.#{}; }}",
            capture_private_name(&token)
        )));
        let replacer_names: HashSet<String> = own.iter().cloned().collect();
        // locate the constructor
        let mut constructor_index = None;
        for (index, member) in lifted.body.iter().enumerate() {
            if matches!(member, ClassMember::Constructor(_)) {
                constructor_index = Some(index);
            }
        }
        let mut moved_initializers: Vec<Stmt> = Vec::new();
        for member in &mut lifted.body {
            match member {
                ClassMember::Constructor(_) => {}
                ClassMember::ClassProp(property) if !property.is_static => {
                    let mentions = property.value.as_ref().is_some_and(|value| {
                        let mut value_usage = BoundAndMentioned::default();
                        value.visit_with(&mut value_usage);
                        value_usage.mentioned.iter().any(|name| names.contains(name))
                    });
                    if mentions {
                        let key = match &property.key {
                            PropName::Ident(key) => key.sym.to_string(),
                            _ => return None,
                        };
                        let value = property.value.take().expect("checked");
                        // evaluated in the constructor, where the captured names are the constructor parameters
                        let statement = capture_snippet_stmt(&format!("this.{key} = 0;"));
                        let Stmt::Expr(mut statement) = statement else { unreachable!() };
                        if let Expr::Assign(assign) = statement.expr.as_mut() {
                            assign.right = value;
                        }
                        moved_initializers.push(Stmt::Expr(statement));
                    }
                }
                other => other.visit_mut_with(&mut CaptureFieldReplacer { names: &replacer_names }),
            }
        }
        // constructor: hidden leading parameters, hidden field assignments, moved initializers
        let parameter = |name: &str| -> swc_ecma_ast::ParamOrTsParamProp {
            let type_text = if name == token || name.starts_with("__thaw_tok_") { "number" } else { "any" };
            let text = format!("class __ThawSnippet {{ constructor({name}: {type_text}) {{}} }}");
            let Stmt::Decl(Decl::Class(mut snippet)) = capture_snippet_stmt(&text) else { unreachable!() };
            let ClassMember::Constructor(mut constructor) = snippet.class.body.remove(0) else { unreachable!() };
            let mut parameter = constructor.params.remove(0);
            if let ParamOrTsParamProp::Param(param) = &mut parameter {
                if let (Pat::Ident(binding), Some(binding_type)) = (&mut param.pat, bindings.get(name).and_then(|b| b.type_ann.clone())) {
                    binding.type_ann = Some(binding_type);
                }
            }
            parameter
        };
        let assigns = hidden
            .iter()
            .map(|name| capture_snippet_stmt(&format!("this.#{} = {name};", capture_private_name(name))))
            .collect::<Vec<_>>();
        let super_arguments = base.map(|base| base.arguments.clone()).unwrap_or_default();
        match constructor_index {
            Some(index) => {
                let ClassMember::Constructor(constructor) = &mut lifted.body[index] else { unreachable!() };
                let mut parameters = arguments.iter().map(|name| parameter(name)).collect::<Vec<_>>();
                parameters.append(&mut constructor.params);
                constructor.params = parameters;
                let body = constructor.body.as_mut()?;
                let mut position = 0;
                if class.super_class.is_some() {
                    // the first statement must be the `super(...)` call
                    let Some(Stmt::Expr(first)) = body.stmts.first_mut() else { return None };
                    let Expr::Call(call) = first.expr.as_mut() else { return None };
                    if !matches!(call.callee, Callee::Super(_)) {
                        return None;
                    }
                    let mut forwarded = super_arguments
                        .iter()
                        .map(|name| swc_ecma_ast::ExprOrSpread { spread: None, expr: Box::new(capture_snippet_expr(name)) })
                        .collect::<Vec<_>>();
                    forwarded.append(&mut call.args);
                    call.args = forwarded;
                    position = 1;
                }
                let mut inserted = assigns;
                inserted.extend(moved_initializers);
                body.stmts.splice(position..position, inserted);
            }
            None => {
                let mut text = String::from("class __ThawSnippet { constructor(");
                let mut first = true;
                for name in &arguments {
                    if !first {
                        text.push_str(", ");
                    }
                    first = false;
                    text.push_str(&format!("{name}: any"));
                }
                // the implicit constructor of a derived class forwards the base constructor's own parameters
                let inherited = match class.super_class.as_deref() {
                    Some(Expr::Ident(base_ident)) => self.class_ctor_params.get(base_ident.sym.as_ref()).cloned()
                        .or_else(|| js_base_ctor_params(base_ident.sym.as_ref()))?,
                    Some(_) => return None,
                    None => Vec::new(),
                };
                let mut inherited_names = Vec::new();
                for parameter in &inherited {
                    match parameter {
                        ParamOrTsParamProp::Param(param) => match &param.pat {
                            Pat::Ident(binding) => inherited_names.push(binding.id.sym.to_string()),
                            Pat::Rest(rest) => match rest.arg.as_ref() {
                                Pat::Ident(binding) => inherited_names.push(format!("...{}", binding.id.sym)),
                                _ => return None,
                            },
                            _ => return None,
                        },
                        ParamOrTsParamProp::TsParamProp(_) => return None,
                    }
                }
                text.push_str(") {");
                if class.super_class.is_some() {
                    let mut forwarded = super_arguments.clone();
                    forwarded.extend(inherited_names.iter().cloned());
                    text.push_str(&format!(" super({});", forwarded.join(", ")));
                }
                text.push_str(" } }");
                let Stmt::Decl(Decl::Class(mut snippet)) = capture_snippet_stmt(&text) else { unreachable!() };
                let ClassMember::Constructor(mut constructor) = snippet.class.body.remove(0) else { unreachable!() };
                for (slot, name) in constructor.params.iter_mut().zip(&arguments) {
                    if let ParamOrTsParamProp::Param(param) = slot {
                        if let Pat::Ident(binding) = &mut param.pat {
                            binding.type_ann = if *name == token || name.starts_with("__thaw_tok_") {
                                capture_snippet_param_type("number")
                            } else {
                                bindings.get(name).and_then(|b| b.type_ann.clone())
                            }
                            .or(binding.type_ann.take());
                        }
                    }
                }
                constructor.params.extend(inherited);
                let body = constructor.body.as_mut().expect("snippet constructor has a body");
                let position = usize::from(class.super_class.is_some());
                let mut inserted = assigns;
                inserted.extend(moved_initializers);
                body.stmts.splice(position..position, inserted);
                lifted.body.insert(0, ClassMember::Constructor(constructor));
            }
        }
        // static `name`, unless the class declares one
        // (or an instance member called `name`, which the static member would shadow in the member tables)
        let has_name = lifted.body.iter().any(|member| match member {
            ClassMember::ClassProp(property) => matches!(&property.key, PropName::Ident(key) if key.sym == *"name"),
            ClassMember::Method(method) => matches!(&method.key, PropName::Ident(key) if key.sym == *"name"),
            _ => false,
        });
        if !has_name {
            members.push(static_name_member(&original));
        }
        lifted.body.extend(members);
        let class_declaration = ClassDecl {
            ident: swc_ecma_ast::Ident::new_no_ctxt(lifted_name.as_str().into(), declaration.ident.span),
            declare: false,
            class: Box::new(lifted),
        };
        let token_statement = capture_snippet_stmt(&format!("const {token}: number = __ThawClassTokens.next();"));
        Some((
            class_declaration,
            token_statement,
            lifted_name,
            LiftedCaptureClass { original_params, arguments, token, token_method, statics, identity: self.identity },
        ))
    }
}

/// How a constructor parameter is forwarded to the lifted constructor: its name, `...name` for a rest parameter.
fn forwarded_param_name(pat: &Pat) -> Option<String> {
    match pat {
        Pat::Ident(binding) => Some(binding.id.sym.to_string()),
        Pat::Rest(rest) => match rest.arg.as_ref() {
            Pat::Ident(binding) => Some(format!("...{}", binding.id.sym)),
            _ => None,
        },
        _ => None,
    }
}

/// The constructor parameters of a JS-realm base class (`extends Transform`): its real signature is unknown here,
/// so a derived class forwards `...__thaw_base_args: any[]` to `super`.
fn js_base_ctor_params(base: &str) -> Option<Vec<ParamOrTsParamProp>> {
    crate::lower::imported_class_key(base)?;
    let Stmt::Decl(Decl::Class(mut snippet)) =
        capture_snippet_stmt("class __ThawSnippet { constructor(...__thaw_base_args: any[]) {} }")
    else {
        unreachable!()
    };
    let ClassMember::Constructor(constructor) = snippet.class.body.remove(0) else { unreachable!() };
    Some(constructor.params)
}

fn capture_snippet_param_type(keyword: &str) -> Option<Box<swc_ecma_ast::TsTypeAnn>> {
    let Stmt::Decl(Decl::Class(mut snippet)) = capture_snippet_stmt(&format!("class __ThawSnippet {{ constructor(x: {keyword}) {{}} }}")) else {
        unreachable!()
    };
    let ClassMember::Constructor(mut constructor) = snippet.class.body.remove(0) else { unreachable!() };
    match constructor.params.remove(0) {
        ParamOrTsParamProp::Param(param) => match param.pat {
            Pat::Ident(binding) => binding.type_ann,
            _ => None,
        },
        ParamOrTsParamProp::TsParamProp(_) => None,
    }
}

impl VisitMut for CaptureLifter {
    fn visit_mut_function(&mut self, function: &mut swc_ecma_ast::Function) {
        let parameters = function.params.iter().map(|parameter| &parameter.pat).collect::<Vec<_>>();
        let mut scope = capture_scope(&parameters, function.body.as_ref());
        if let Some(body) = function.body.as_mut() {
            if self.box_assigned_captures(&scope, body) {
                let parameters = function.params.iter().map(|parameter| &parameter.pat).collect::<Vec<_>>();
                scope = capture_scope(&parameters, function.body.as_ref());
            }
        }
        self.scopes.push(scope);
        // constructor values are local to the function that declares them
        let outer_values = self.value_names.clone();
        function.visit_mut_children_with(self);
        self.value_names = outer_values;
        self.scopes.pop();
    }

    fn visit_mut_arrow_expr(&mut self, arrow: &mut swc_ecma_ast::ArrowExpr) {
        let parameters = arrow.params.iter().collect::<Vec<_>>();
        let body = match arrow.body.as_ref() {
            swc_ecma_ast::ArrowFunctionBody::FunctionBody(block) => Some(block),
            swc_ecma_ast::ArrowFunctionBody::Expr(_) => None,
        };
        let mut scope = capture_scope(&parameters, body);
        if let swc_ecma_ast::ArrowFunctionBody::FunctionBody(block) = arrow.body.as_mut() {
            if self.box_assigned_captures(&scope, block) {
                let parameters = arrow.params.iter().collect::<Vec<_>>();
                let body = match arrow.body.as_ref() {
                    swc_ecma_ast::ArrowFunctionBody::FunctionBody(block) => Some(block),
                    swc_ecma_ast::ArrowFunctionBody::Expr(_) => None,
                };
                scope = capture_scope(&parameters, body);
            }
        }
        self.scopes.push(scope);
        // constructor values are local to the function that declares them
        let outer_values = self.value_names.clone();
        arrow.visit_mut_children_with(self);
        self.value_names = outer_values;
        self.scopes.pop();
    }

    /// A module-level block (`{ const n = 1; class C { f = n } }`) is the scope its classes capture from, like a
    /// function body: it runs once, so the captured values are bound by value as in a function.
    fn visit_mut_block_stmt(&mut self, block: &mut swc_ecma_ast::BlockStmt) {
        if !self.scopes.is_empty() {
            block.visit_mut_children_with(self);
            return;
        }
        let mut body = swc_ecma_ast::FunctionBody { span: block.span, stmts: std::mem::take(&mut block.stmts) };
        let mut scope = capture_scope(&[], Some(&body));
        if self.box_assigned_captures(&scope, &mut body) {
            scope = capture_scope(&[], Some(&body));
        }
        block.stmts = body.stmts;
        self.scopes.push(scope);
        let outer_values = self.value_names.clone();
        block.visit_mut_children_with(self);
        self.value_names = outer_values;
        self.scopes.pop();
    }

    /// A class expression that captures locals (`return class { l = label }`) becomes a constructor function that
    /// binds the captures and a fresh per-evaluation token: `new C(args)` on the returned value runs
    /// `new Lifted(captures, token, args)` (a constructor function that returns an object yields that object).
    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        expression.visit_mut_children_with(self);
        if self.scopes.is_empty() {
            return;
        }
        let Expr::Class(class_expr) = expression else { return };
        let name = class_expr.ident.as_ref().map(|ident| ident.sym.to_string()).unwrap_or_default();
        // the class body must not refer to the class by its own name (that reference would need the captures)
        if !name.is_empty() {
            let mut usage = BoundAndMentioned::default();
            class_expr.class.visit_with(&mut usage);
            if usage.mentioned.contains(&name) {
                return;
            }
        }
        let declaration = ClassDecl {
            ident: swc_ecma_ast::Ident::new_no_ctxt(name.as_str().into(), swc_common::DUMMY_SP),
            declare: false,
            class: class_expr.class.clone(),
        };
        // a class expression is its own class value: a local JS-base class needs a per-evaluation JS class for that
        if matches!(declaration.class.super_class.as_deref(), Some(Expr::Ident(base)) if js_base_ctor_params(base.sym.as_ref()).is_some()) {
            return;
        }
        let Some((lifted, _token_statement, lifted_name, info)) = self.lift(&declaration) else { return };
        // the constructor function takes the class's own constructor parameters
        let mut parameter_names = Vec::new();
        for parameter in &info.original_params {
            match parameter {
                ParamOrTsParamProp::Param(param) => match forwarded_param_name(&param.pat) {
                    Some(name) => parameter_names.push(name),
                    None => return,
                },
                ParamOrTsParamProp::TsParamProp(_) => return,
            }
        }
        let mut forwarded = info.arguments.clone();
        forwarded.extend(parameter_names);
        let forwarded = forwarded.join(", ").replace(&info.token, "__thaw_ctor_token");
        let mut made = format!("new {lifted_name}({forwarded})");
        if self.identity {
            made = link_evaluation_text(&lifted_name, &made);
        }
        let function = format!("function (): {lifted_name} {{ return {made}; }}");
        let body = if self.identity {
            format!("(globalThis as any).__thaw_register_eval_ctor(__thaw_ctor_token, \"{name}\", \"{lifted_name}\", {function})")
        } else {
            function
        };
        let text = format!("((__thaw_ctor_token: number) => {body})(__ThawClassTokens.next())");
        let mut constructor = capture_snippet_expr(&text);
        // give the function the class's constructor parameters
        let params = info
            .original_params
            .iter()
            .filter_map(|parameter| match parameter {
                ParamOrTsParamProp::Param(param) => Some(param.clone()),
                ParamOrTsParamProp::TsParamProp(_) => None,
            })
            .collect();
        constructor.visit_mut_with(&mut SetFunctionParams(params, false));
        self.lifted.push(ModuleItem::Stmt(Stmt::Decl(Decl::Class(lifted))));
        self.class_ctor_params.insert(lifted_name.clone(), info.original_params.clone());
        self.lifted_classes.insert(lifted_name, info);
        *expression = constructor;
    }

    fn visit_mut_stmts(&mut self, statements: &mut Vec<Stmt>) {
        statements.visit_mut_children_with(self);
        if self.scopes.is_empty() {
            return;
        }
        let mut index = 0;
        while index < statements.len() {
            let Stmt::Decl(Decl::Class(declaration)) = &statements[index] else {
                index += 1;
                continue;
            };
            let declaration = declaration.clone();
            let Some((lifted, token_statement, lifted_name, info)) = self.lift(&declaration) else {
                index += 1;
                continue;
            };
            let original = declaration.ident.sym.to_string();
            // every evaluation of a local JS-base class needs its own JS class, which the shared lifted class cannot
            // give: its class value may only be the target of `new`
            let direct_js_base = match declaration.class.super_class.as_deref() {
                Some(Expr::Ident(base)) if js_base_ctor_params(base.sym.as_ref()).is_some() => Some(base.sym.to_string()),
                _ => None,
            };
            let mut value_used = false;
            if direct_js_base.is_some() {
                let mut uses = NonNewUses { name: &original, found: false };
                for (position, statement) in statements.iter().enumerate() {
                    if position != index {
                        statement.visit_with(&mut uses);
                    }
                }
                value_used = uses.found;
            }
            statements[index] = token_statement;
            // the per-evaluation constructor value (needs plain parameters and no statics to forward)
            let constructor_value = format!("{lifted_name}__ctor");
            // an earlier rewrite turned `extends Base` into `extends <lifted Base>`: find its constructor value either way
            let base_value = match declaration.class.super_class.as_deref() {
                Some(Expr::Ident(base)) => {
                    let lifted_value = format!("{}__ctor", base.sym);
                    self.value_names
                        .get(base.sym.as_ref())
                        .cloned()
                        .or_else(|| self.value_names.values().find(|value| **value == lifted_value).cloned())
                }
                _ => None,
            };
            let inherits_value = base_value.is_some();
            // the JS class an evaluation's class value extends: the JS-realm base itself, or the (JS-base) local base's value
            let js_base_arg = direct_js_base.clone().or_else(|| {
                base_value.clone().filter(|value| self.js_base_values.contains(value))
            });
            let constructor_statement = if (self.identity || value_used || !info.statics.is_empty() || inherits_value)
                && !(declaration.class.body.iter().any(|member| matches!(member,
                    ClassMember::ClassProp(property) if property.is_static)
                    || matches!(member, ClassMember::Method(method) if method.is_static)
                    || matches!(member, ClassMember::StaticBlock(_))) && info.statics.is_empty())
                && info.original_params.iter().all(|parameter| matches!(parameter, ParamOrTsParamProp::Param(param) if forwarded_param_name(&param.pat).is_some()))
            {
                Some(eval_constructor_statement(&constructor_value, &original, &lifted_name, &info, &self.value_names, base_value.as_deref(), js_base_arg.as_deref()))
            } else {
                None
            };
            if constructor_statement.is_some() && js_base_arg.is_some() {
                self.js_base_values.insert(constructor_value.clone());
            }
            if constructor_statement.is_some() {
                self.value_names.insert(original.clone(), constructor_value.clone());
            }
            let value_names = self.value_names.clone();
            let mut rewriter = CaptureUseRewriter {
                old: &original,
                new: &lifted_name,
                arguments: &info.arguments,
                token: &info.token,
                token_method: &info.token_method,
                value_name: constructor_statement.as_ref().map(|_| constructor_value.as_str()),
                value_names: &value_names,
                link: self.identity && constructor_statement.is_some(),
            };
            if let Some(statement) = constructor_statement {
                statements.insert(index + 1, statement);
                index += 1;
                // the statics follow the constructor value; the rewriter below turns their class-name uses into it
                for static_statement in static_statements(&constructor_value, &info.statics) {
                    statements.insert(index + 1, static_statement);
                    index += 1;
                }
            }
            for statement in statements.iter_mut() {
                statement.visit_mut_with(&mut rewriter);
            }
            self.lifted.push(ModuleItem::Stmt(Stmt::Decl(Decl::Class(lifted))));
            self.class_ctor_params.insert(lifted_name.clone(), info.original_params.clone());
            self.lifted_classes.insert(lifted_name, info);
            index += 1;
        }
    }
}

/// `const <value>: any = register(token, "Name", "Lifted", function (params): Lifted { return new Lifted(captures, token, params); })`:
/// the constructor value of one evaluation of a lifted class, registered with the engine (see `__thaw_register_eval_ctor`).
fn eval_constructor_statement(
    value: &str,
    original: &str,
    lifted_name: &str,
    info: &LiftedCaptureClass,
    value_names: &HashMap<String, String>,
    base_value: Option<&str>,
    js_base: Option<&str>,
) -> Stmt {
    // the class's own name stands for this very constructor value
    let mut forwarded: Vec<String> = info
        .arguments
        .iter()
        .map(|name| if name == original { value.to_string() } else { value_names.get(name).cloned().unwrap_or_else(|| name.clone()) })
        .collect();
    for parameter in &info.original_params {
        if let ParamOrTsParamProp::Param(param) = parameter {
            if let Some(name) = forwarded_param_name(&param.pat) {
                forwarded.push(name);
            }
        }
    }
    let mut made = format!("new {lifted_name}({})", forwarded.join(", "));
    if info.identity {
        made = link_evaluation_text(lifted_name, &made);
    }
    let mut statement = capture_snippet_stmt(&format!(
        "const {value}: any = (globalThis as any).__thaw_register_eval_ctor({}, \"{original}\", \"{lifted_name}\", function (): {lifted_name} {{ return {made}; }}, {}, {});",
        info.token,
        base_value.unwrap_or("undefined"),
        js_base.unwrap_or("undefined"),
    ));
    let params = info
        .original_params
        .iter()
        .filter_map(|parameter| match parameter {
            ParamOrTsParamProp::Param(param) => Some(param.clone()),
            ParamOrTsParamProp::TsParamProp(_) => None,
        })
        .collect();
    statement.visit_mut_with(&mut SetFunctionParams(params, false));
    statement
}

/// Whether the static members of `class` can move onto the per-evaluation constructor value: every static is a plain
/// field, method, accessor or block with a name known at compile time, no static is private, and the constructor parameters are plain identifiers (the constructor value forwards them).
fn statics_movable(class: &swc_ecma_ast::Class, ctor_params: &HashMap<String, Vec<ParamOrTsParamProp>>) -> bool {
    let mut any = false;
    for member in &class.body {
        match member {
            ClassMember::ClassProp(property) if property.is_static => {
                any = true;
                if matches!(property.key, PropName::BigInt(_)) {
                    return false;
                }
            }
            ClassMember::Method(method) if method.is_static => {
                any = true;
                if matches!(method.key, PropName::BigInt(_)) {
                    return false;
                }
            }
            ClassMember::StaticBlock(_) => any = true,
            ClassMember::PrivateProp(property) if property.is_static => any = true,
            ClassMember::PrivateMethod(method) if method.is_static => any = true,
            ClassMember::AutoAccessor(accessor) if accessor.is_static => return false,
            _ => {}
        }
    }
    let params = class
        .body
        .iter()
        .find_map(|member| match member {
            ClassMember::Constructor(constructor) => Some(constructor.params.clone()),
            _ => None,
        })
        .unwrap_or_else(|| match class.super_class.as_deref() {
            Some(Expr::Ident(base)) => ctor_params.get(base.sym.as_ref()).cloned().unwrap_or_default(),
            _ => Vec::new(),
        });
    any && params.iter().all(|parameter| matches!(parameter, ParamOrTsParamProp::Param(param) if matches!(param.pat, Pat::Ident(_))))
}

/// `this` of a static member is the constructor value: replaces it outside nested functions and classes.
struct ThisToValue<'a>(&'a str);

impl VisitMut for ThisToValue<'_> {
    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        if matches!(expression, Expr::This(_)) {
            *expression = capture_snippet_expr(self.0);
        } else {
            expression.visit_mut_children_with(self);
        }
    }
    fn visit_mut_function(&mut self, _: &mut swc_ecma_ast::Function) {}
    fn visit_mut_class(&mut self, _: &mut swc_ecma_ast::Class) {}
    fn visit_mut_getter_prop(&mut self, _: &mut swc_ecma_ast::GetterProp) {}
    fn visit_mut_setter_prop(&mut self, _: &mut swc_ecma_ast::SetterProp) {}
}

/// Replaces the identifier `name` by `with` (once).
struct ReplaceIdent<'a>(&'a str, Option<Expr>);

impl VisitMut for ReplaceIdent<'_> {
    fn visit_mut_expr(&mut self, expression: &mut Expr) {
        if matches!(expression, Expr::Ident(ident) if ident.sym == *self.0) {
            if let Some(with) = self.1.take() {
                *expression = with;
            }
        } else {
            expression.visit_mut_children_with(self);
        }
    }
}

/// The property key of a moved static as an expression (a computed key is evaluated where the class was).
fn static_key(key: &PropName) -> Expr {
    match key {
        PropName::Ident(ident) => capture_snippet_expr(&format!("{:?}", ident.sym.as_ref())),
        PropName::Str(text) => capture_snippet_expr(&format!("{:?}", text.value.to_string_lossy())),
        PropName::Num(number) => capture_snippet_expr(&format!("{:?}", number.value.to_string())),
        PropName::Computed(computed) => (*computed.expr).clone(),
        PropName::BigInt(_) => unreachable!("checked by statics_movable"),
    }
}

/// The hidden string key a static private name moves to on the constructor value.
fn private_static_key(name: &str) -> String {
    format!("__thaw_sp_{name}")
}

/// `X.#name` of a moved static private name becomes `X["__thaw_sp_name"]`.
struct PrivateStaticRewriter<'a>(&'a HashSet<String>);

impl VisitMut for PrivateStaticRewriter<'_> {
    fn visit_mut_member_prop(&mut self, property: &mut MemberProp) {
        property.visit_mut_children_with(self);
        if let MemberProp::PrivateName(name) = property {
            if self.0.contains(name.name.as_ref()) {
                *property = MemberProp::Computed(swc_ecma_ast::ComputedPropName {
                    span: swc_common::DUMMY_SP,
                    expr: Box::new(capture_snippet_expr(&format!("{:?}", private_static_key(name.name.as_ref())))),
                });
            }
        }
    }
}

/// The statements that set the moved statics on the constructor value `value`, in declaration order.
fn static_statements(value: &str, statics: &[ClassMember]) -> Vec<Stmt> {
    let define = |key: Expr, descriptor: &str, slot: Expr| -> Stmt {
        let mut statement = capture_snippet_stmt(&format!("Object.defineProperty({value}, __thaw_static_key, {descriptor});"));
        statement.visit_mut_with(&mut ReplaceIdent("__thaw_static_key", Some(key)));
        statement.visit_mut_with(&mut ReplaceIdent("__thaw_static_slot", Some(slot)));
        statement
    };
    let mut result = Vec::new();
    for member in statics {
        match member {
            ClassMember::ClassProp(property) => {
                let mut init = property.value.as_deref().cloned().unwrap_or_else(|| capture_snippet_expr("undefined"));
                init.visit_mut_with(&mut ThisToValue(value));
                result.push(define(
                    static_key(&property.key),
                    "{ value: __thaw_static_slot, writable: true, enumerable: true, configurable: true }",
                    init,
                ));
            }
            ClassMember::Method(method) => {
                let mut function = method.function.clone();
                if let Some(body) = function.body.as_mut() {
                    body.visit_mut_with(&mut ThisToValue(value));
                }
                let slot = Expr::Fn(swc_ecma_ast::FnExpr { ident: None, function });
                let descriptor = match method.kind {
                    swc_ecma_ast::MethodKind::Method => "{ value: __thaw_static_slot, writable: true, enumerable: false, configurable: true }",
                    swc_ecma_ast::MethodKind::Getter => "{ get: __thaw_static_slot, enumerable: false, configurable: true }",
                    swc_ecma_ast::MethodKind::Setter => "{ set: __thaw_static_slot, enumerable: false, configurable: true }",
                };
                result.push(define(static_key(&method.key), descriptor, slot));
            }
            ClassMember::PrivateProp(property) => {
                let mut init = property.value.as_deref().cloned().unwrap_or_else(|| capture_snippet_expr("undefined"));
                init.visit_mut_with(&mut ThisToValue(value));
                result.push(define(
                    capture_snippet_expr(&format!("{:?}", private_static_key(property.key.name.as_ref()))),
                    "{ value: __thaw_static_slot, writable: true, enumerable: false, configurable: true }",
                    init,
                ));
            }
            ClassMember::PrivateMethod(method) => {
                let mut function = method.function.clone();
                if let Some(body) = function.body.as_mut() {
                    body.visit_mut_with(&mut ThisToValue(value));
                }
                let slot = Expr::Fn(swc_ecma_ast::FnExpr { ident: None, function });
                let descriptor = match method.kind {
                    swc_ecma_ast::MethodKind::Method => "{ value: __thaw_static_slot, writable: true, enumerable: false, configurable: true }",
                    swc_ecma_ast::MethodKind::Getter => "{ get: __thaw_static_slot, enumerable: false, configurable: true }",
                    swc_ecma_ast::MethodKind::Setter => "{ set: __thaw_static_slot, enumerable: false, configurable: true }",
                };
                result.push(define(
                    capture_snippet_expr(&format!("{:?}", private_static_key(method.key.name.as_ref()))),
                    descriptor,
                    slot,
                ));
            }
            ClassMember::StaticBlock(block) => {
                let mut block = block.clone();
                block.body.visit_mut_with(&mut ThisToValue(value));
                let mut statement = capture_snippet_stmt("(() => {})();");
                if let Stmt::Expr(expression) = &mut statement {
                    if let Expr::Call(call) = expression.expr.as_mut() {
                        if let Callee::Expr(callee) = &mut call.callee {
                            let inner = match callee.as_mut() {
                                Expr::Paren(paren) => paren.expr.as_mut(),
                                other => other,
                            };
                            if let Expr::Arrow(arrow) = inner {
                                *arrow.body = swc_ecma_ast::ArrowFunctionBody::FunctionBody(swc_ecma_ast::FunctionBody {
                                    span: swc_common::DUMMY_SP,
                                    stmts: block.body.stmts,
                                });
                            }
                        }
                    }
                }
                result.push(statement);
            }
            _ => {}
        }
    }
    result
}

fn lift_capturing_classes(module: &Module) -> Result<Module, String> {
    let mut class_ctor_params: HashMap<String, Vec<ParamOrTsParamProp>> = HashMap::new();
    for item in &module.body {
        if let ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) = item {
            let params = declaration.class.body.iter().find_map(|member| match member {
                ClassMember::Constructor(constructor) => Some(constructor.params.clone()),
                _ => None,
            });
            let inherited = match declaration.class.super_class.as_deref() {
                Some(Expr::Ident(base)) => class_ctor_params.get(base.sym.as_ref()).cloned(),
                _ => Some(Vec::new()),
            };
            if let Some(params) = params.or(inherited) {
                class_ctor_params.insert(declaration.ident.sym.to_string(), params);
            }
        }
    }
    let mut lifter = CaptureLifter {
        scopes: Vec::new(),
        lifted: Vec::new(),
        lifted_classes: HashMap::new(),
        class_ctor_params,
        next: 0,
        cell_types: BTreeSet::new(),
        identity: module_reads_class_identity(module),
        value_names: HashMap::new(),
        js_base_values: std::collections::HashSet::new(),
        error: None,
    };
    let mut result = module.clone();
    result.visit_mut_with(&mut lifter);
    if let Some(error) = lifter.error {
        return Err(error);
    }
    if lifter.lifted.is_empty() && lifter.cell_types.is_empty() {
        return Ok(result);
    }
    let mut body = vec![ModuleItem::Stmt(capture_snippet_stmt(
        "class __ThawClassTokens { static n: number = 0; static next(): number { __ThawClassTokens.n = __ThawClassTokens.n + 1; return __ThawClassTokens.n; } }",
    ))];
    // one non-generic cell class per element type (a generic cell cannot specialise for `any`)
    for element in &lifter.cell_types {
        body.push(ModuleItem::Stmt(capture_snippet_stmt(&format!(
            "class __ThawCell_{element} {{ v: {element}; constructor(v: {element}) {{ this.v = v; }} }}"
        ))));
    }
    body.append(&mut lifter.lifted);
    body.append(&mut result.body);
    result.body = body;
    Ok(result)
}
