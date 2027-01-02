/// Names bound directly in one function scope (params, declarations, nested
/// function/class names); does not descend into nested functions.
#[derive(Default)]
struct ScopeBindings(HashSet<String>);

impl Visit for ScopeBindings {
    fn visit_binding_ident(&mut self, binding: &swc_ecma_ast::BindingIdent) {
        self.0.insert(binding.id.sym.to_string());
    }
    /// `x = 1` writes an existing binding; it does not declare one.
    fn visit_simple_assign_target(&mut self, target: &SimpleAssignTarget) {
        if !matches!(target, SimpleAssignTarget::Ident(_)) {
            target.visit_children_with(self);
        }
    }
    fn visit_fn_decl(&mut self, declaration: &FnDecl) {
        self.0.insert(declaration.ident.sym.to_string());
    }
    fn visit_class_decl(&mut self, declaration: &ClassDecl) {
        self.0.insert(declaration.ident.sym.to_string());
    }
    fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}
    fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}
    fn visit_class(&mut self, _: &swc_ecma_ast::Class) {}
}

/// Names bound at module level: like `ScopeBindings`, but a class, function, `let` or `const` inside a nested block
/// is scoped to that block (only `var` hoists out of it).
#[derive(Default)]
struct TopBindings {
    names: HashSet<String>,
    block_depth: usize,
    var_depth: usize,
}

impl Visit for TopBindings {
    fn visit_binding_ident(&mut self, binding: &swc_ecma_ast::BindingIdent) {
        if self.block_depth == 0 || self.var_depth > 0 {
            self.names.insert(binding.id.sym.to_string());
        }
    }
    fn visit_simple_assign_target(&mut self, target: &SimpleAssignTarget) {
        if !matches!(target, SimpleAssignTarget::Ident(_)) {
            target.visit_children_with(self);
        }
    }
    fn visit_block_stmt(&mut self, block: &swc_ecma_ast::BlockStmt) {
        self.block_depth += 1;
        block.visit_children_with(self);
        self.block_depth -= 1;
    }
    fn visit_var_decl(&mut self, declaration: &swc_ecma_ast::VarDecl) {
        let hoisted = declaration.kind == VarDeclKind::Var;
        self.var_depth += usize::from(hoisted);
        declaration.visit_children_with(self);
        self.var_depth -= usize::from(hoisted);
    }
    fn visit_fn_decl(&mut self, declaration: &FnDecl) {
        if self.block_depth == 0 {
            self.names.insert(declaration.ident.sym.to_string());
        }
    }
    fn visit_class_decl(&mut self, declaration: &ClassDecl) {
        if self.block_depth == 0 {
            self.names.insert(declaration.ident.sym.to_string());
        }
    }
    fn visit_function(&mut self, _: &swc_ecma_ast::Function) {}
    fn visit_arrow_expr(&mut self, _: &swc_ecma_ast::ArrowExpr) {}
    fn visit_class(&mut self, _: &swc_ecma_ast::Class) {}
}

/// Every name bound anywhere inside a node, and every identifier it mentions.
#[derive(Default)]
struct BoundAndMentioned {
    bound: HashSet<String>,
    mentioned: HashSet<String>,
}

impl Visit for BoundAndMentioned {
    fn visit_binding_ident(&mut self, binding: &swc_ecma_ast::BindingIdent) {
        self.bound.insert(binding.id.sym.to_string());
        binding.visit_children_with(self);
    }
    fn visit_ident(&mut self, ident: &swc_ecma_ast::Ident) {
        self.mentioned.insert(ident.sym.to_string());
    }
    /// `x = 1` writes an existing binding: the identifier is a use (a binding identifier only by AST accident).
    fn visit_simple_assign_target(&mut self, target: &SimpleAssignTarget) {
        if let SimpleAssignTarget::Ident(binding) = target {
            self.mentioned.insert(binding.id.sym.to_string());
            return;
        }
        target.visit_children_with(self);
    }
}

struct LocalClassLifter {
    top_names: HashSet<String>,
    class_counts: HashMap<String, usize>,
    scopes: Vec<HashSet<String>>,
    lifted: Vec<ModuleItem>,
    /// Classes lifted out of a module-level block: they stay in front of the statement that held them.
    in_place: Vec<ModuleItem>,
    /// Names bound in each enclosing block (a module-level block has no function scope of its own).
    block_scopes: Vec<HashSet<String>>,
    renamed: usize,
}

impl LocalClassLifter {
    fn clashes(&self, name: &str) -> bool {
        self.top_names.contains(name) || self.class_counts.get(name) != Some(&1)
    }

    /// A class that shares its name with another class or a module-level binding gets a unique name; its
    /// references in the block are renamed with it and a static `name` keeps the original visible.
    fn rename_clashing_classes(&mut self, statements: &mut [Stmt]) {
        for index in 0..statements.len() {
            let Stmt::Decl(Decl::Class(declaration)) = &statements[index] else { continue };
            let name = declaration.ident.sym.to_string();
            if !self.clashes(&name) {
                continue;
            }
            // another binding of the name in this block keeps the original statement (and its diagnostic)
            let mut usage = BoundAndMentioned::default();
            statements.visit_with(&mut usage);
            if usage.bound.contains(&name) {
                continue;
            }
            let renamed = format!("{name}__thaw_block{}", self.renamed);
            self.renamed += 1;
            let mut renamer = ClassSelfReferenceRenamer { from: &name, to: &renamed, shadowed: Vec::new() };
            for (position, statement) in statements.iter_mut().enumerate() {
                match statement {
                    Stmt::Decl(Decl::Class(declaration)) if position == index => {
                        declaration.class.visit_mut_with(&mut renamer);
                        declaration.ident.sym = renamed.as_str().into();
                        let has_name = declaration.class.body.iter().any(|member| {
                            matches!(member, swc_ecma_ast::ClassMember::ClassProp(property)
                                if property.is_static
                                    && matches!(&property.key, swc_ecma_ast::PropName::Ident(key) if key.sym == *"name"))
                        });
                        if !has_name {
                            declaration.class.body.push(static_name_member(&name));
                        }
                    }
                    other => other.visit_mut_with(&mut renamer),
                }
            }
            self.class_counts.insert(renamed, 1);
        }
    }

    fn liftable(&self, declaration: &ClassDecl) -> bool {
        let name = declaration.ident.sym.to_string();
        if self.clashes(&name) {
            return false;
        }
        let mut usage = BoundAndMentioned::default();
        declaration.class.visit_with(&mut usage);
        usage.mentioned.iter().all(|mention| {
            *mention == name
                || usage.bound.contains(mention)
                || self.class_counts.get(mention) == Some(&1)
                || !self.scopes.iter().chain(&self.block_scopes).any(|scope| scope.contains(mention))
        })
    }

    fn enter(&mut self, bindings: ScopeBindings) {
        self.scopes.push(bindings.0);
    }
}

impl VisitMut for LocalClassLifter {
    fn visit_mut_function(&mut self, function: &mut swc_ecma_ast::Function) {
        let mut bindings = ScopeBindings::default();
        for parameter in &function.params {
            parameter.visit_with(&mut bindings);
        }
        if let Some(body) = &function.body {
            body.visit_with(&mut bindings);
        }
        self.enter(bindings);
        function.visit_mut_children_with(self);
        self.scopes.pop();
    }

    fn visit_mut_arrow_expr(&mut self, arrow: &mut swc_ecma_ast::ArrowExpr) {
        let mut bindings = ScopeBindings::default();
        for parameter in &arrow.params {
            parameter.visit_with(&mut bindings);
        }
        arrow.body.visit_with(&mut bindings);
        self.enter(bindings);
        arrow.visit_mut_children_with(self);
        self.scopes.pop();
    }

    fn visit_mut_constructor(&mut self, constructor: &mut swc_ecma_ast::Constructor) {
        let mut bindings = ScopeBindings::default();
        for parameter in &constructor.params {
            parameter.visit_with(&mut bindings);
        }
        if let Some(body) = &constructor.body {
            body.visit_with(&mut bindings);
        }
        self.enter(bindings);
        constructor.visit_mut_children_with(self);
        self.scopes.pop();
    }

    fn visit_mut_block_stmt(&mut self, block: &mut swc_ecma_ast::BlockStmt) {
        let mut bindings = ScopeBindings::default();
        block.visit_with(&mut bindings);
        self.block_scopes.push(bindings.0);
        block.visit_mut_children_with(self);
        self.block_scopes.pop();
    }

    fn visit_mut_stmts(&mut self, statements: &mut Vec<Stmt>) {
        statements.visit_mut_children_with(self);
        self.rename_clashing_classes(statements);
        let mut kept = Vec::with_capacity(statements.len());
        for statement in statements.drain(..) {
            match statement {
                Stmt::Decl(Decl::Class(declaration)) if self.liftable(&declaration) => {
                    let item = ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration)));
                    if self.scopes.is_empty() {
                        self.in_place.push(item);
                    } else {
                        self.lifted.push(item);
                    }
                }
                other => kept.push(other),
            }
        }
        *statements = kept;
    }
}

/// Moves class declarations nested in function bodies/blocks to module level
/// when they capture no enclosing local (module-level names, their own
/// bindings and other lifted local classes are fine). Captures of locals are
/// not supported and keep the original statement (and its diagnostic).
fn lift_local_classes(module: &Module) -> Module {
    #[derive(Default)]
    struct LocalClassNames(HashMap<String, usize>);
    impl Visit for LocalClassNames {
        fn visit_stmts(&mut self, statements: &[Stmt]) {
            for statement in statements {
                if let Stmt::Decl(Decl::Class(declaration)) = statement {
                    *self.0.entry(declaration.ident.sym.to_string()).or_default() += 1;
                }
            }
            statements.visit_children_with(self);
        }
    }
    let mut counts = LocalClassNames::default();
    module.visit_with(&mut counts);
    if counts.0.is_empty() {
        return module.clone();
    }
    let mut top = TopBindings::default();
    for item in &module.body {
        match item {
            ModuleItem::Stmt(statement) => statement.visit_with(&mut top),
            ModuleItem::ModuleDecl(declaration) => declaration.visit_with(&mut top),
        }
    }
    // Names declared at module level, plus everything imported or exported.
    let mut top_names = top.names;
    for item in &module.body {
        match item {
            ModuleItem::ModuleDecl(ModuleDecl::Import(import)) => {
                for specifier in &import.specifiers {
                    top_names.insert(match specifier {
                        swc_ecma_ast::ImportSpecifier::Named(named) => named.local.sym.to_string(),
                        swc_ecma_ast::ImportSpecifier::Default(default) => default.local.sym.to_string(),
                        swc_ecma_ast::ImportSpecifier::Namespace(namespace) => namespace.local.sym.to_string(),
                    });
                }
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::TsInterface(declaration))) => {
                top_names.insert(declaration.id.sym.to_string());
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::TsTypeAlias(declaration))) => {
                top_names.insert(declaration.id.sym.to_string());
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::TsEnum(declaration))) => {
                top_names.insert(declaration.id.sym.to_string());
            }
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                let mut bindings = ScopeBindings::default();
                export.decl.visit_with(&mut bindings);
                top_names.extend(bindings.0);
            }
            _ => {}
        }
    }
    let mut lifter = LocalClassLifter {
        top_names,
        class_counts: counts.0,
        scopes: Vec::new(),
        lifted: Vec::new(),
        in_place: Vec::new(),
        block_scopes: Vec::new(),
        renamed: 0,
    };
    let mut result = module.clone();
    let mut items = Vec::with_capacity(result.body.len());
    for mut item in std::mem::take(&mut result.body) {
        item.visit_mut_with(&mut lifter);
        items.append(&mut lifter.in_place);
        items.push(item);
    }
    result.body = items;
    if lifter.lifted.is_empty() {
        return result;
    }
    let mut body = lifter.lifted;
    erase_enclosing_type_parameters(module, &mut body);
    body.append(&mut result.body);
    result.body = body;
    result
}

/// A class lifted out of a generic function cannot see the function's type parameters: its references to them
/// become `any`. A name the module also declares as a type, or the class declares itself, is left alone.
fn erase_enclosing_type_parameters(module: &Module, lifted: &mut [ModuleItem]) {
    #[derive(Default)]
    struct Names {
        parameters: HashSet<String>,
        declared: HashSet<String>,
    }
    impl Visit for Names {
        fn visit_ts_type_param(&mut self, parameter: &swc_ecma_ast::TsTypeParam) {
            self.parameters.insert(parameter.name.sym.to_string());
        }
        fn visit_ts_interface_decl(&mut self, declaration: &swc_ecma_ast::TsInterfaceDecl) {
            self.declared.insert(declaration.id.sym.to_string());
            declaration.visit_children_with(self);
        }
        fn visit_ts_type_alias_decl(&mut self, declaration: &swc_ecma_ast::TsTypeAliasDecl) {
            self.declared.insert(declaration.id.sym.to_string());
            declaration.visit_children_with(self);
        }
        fn visit_class_decl(&mut self, declaration: &ClassDecl) {
            self.declared.insert(declaration.ident.sym.to_string());
            declaration.visit_children_with(self);
        }
        fn visit_ts_enum_decl(&mut self, declaration: &swc_ecma_ast::TsEnumDecl) {
            self.declared.insert(declaration.id.sym.to_string());
        }
        fn visit_import_decl(&mut self, import: &swc_ecma_ast::ImportDecl) {
            self.declared.extend(import.specifiers.iter().map(|specifier| specifier.local().sym.to_string()));
        }
    }
    struct Erase(HashSet<String>);
    impl VisitMut for Erase {
        fn visit_mut_ts_type(&mut self, ty: &mut swc_ecma_ast::TsType) {
            ty.visit_mut_children_with(self);
            if let swc_ecma_ast::TsType::TsTypeRef(reference) = ty {
                if matches!(&reference.type_name, swc_ecma_ast::TsEntityName::Ident(name) if self.0.contains(name.sym.as_ref())) {
                    *ty = swc_ecma_ast::TsType::TsKeywordType(swc_ecma_ast::TsKeywordType {
                        span: reference.span,
                        kind: swc_ecma_ast::TsKeywordTypeKind::TsAnyKeyword,
                    });
                }
            }
        }
    }
    let mut names = Names::default();
    module.visit_with(&mut names);
    if names.parameters.is_empty() {
        return;
    }
    for item in lifted {
        let mut own = Names::default();
        item.visit_with(&mut own);
        let erased = names.parameters.difference(&names.declared).filter(|name| !own.parameters.contains(*name)).cloned().collect();
        item.visit_mut_with(&mut Erase(erased));
    }
}

struct LocalTypeLifter {
    top_names: HashSet<String>,
    counts: HashMap<String, usize>,
    lifted: Vec<ModuleItem>,
}

impl VisitMut for LocalTypeLifter {
    fn visit_mut_stmts(&mut self, statements: &mut Vec<Stmt>) {
        statements.visit_mut_children_with(self);
        let mut kept = Vec::with_capacity(statements.len());
        for statement in statements.drain(..) {
            let name = match &statement {
                Stmt::Decl(Decl::TsInterface(declaration)) => Some(declaration.id.sym.to_string()),
                Stmt::Decl(Decl::TsTypeAlias(declaration)) => Some(declaration.id.sym.to_string()),
                Stmt::Decl(Decl::TsEnum(declaration)) if constant_enum(declaration) => {
                    Some(declaration.id.sym.to_string())
                }
                _ => None,
            };
            match name {
                Some(name) if !self.top_names.contains(&name) && self.counts.get(&name) == Some(&1) => {
                    self.lifted.push(ModuleItem::Stmt(statement));
                }
                _ => kept.push(statement),
            }
        }
        *statements = kept;
    }
}

/// An enum whose values need nothing from the enclosing function: no initializer names anything.
fn constant_enum(declaration: &swc_ecma_ast::TsEnumDecl) -> bool {
    struct Mentions(bool);
    impl Visit for Mentions {
        fn visit_ident(&mut self, _: &swc_ecma_ast::Ident) {
            self.0 = true;
        }
    }
    declaration.members.iter().all(|member| {
        let mut mentions = Mentions(false);
        member.init.visit_with(&mut mentions);
        !mentions.0
    })
}

#[derive(Default)]
struct EnumNames(HashSet<String>);

impl Visit for EnumNames {
    fn visit_ts_enum_decl(&mut self, declaration: &swc_ecma_ast::TsEnumDecl) {
        self.0.insert(declaration.id.sym.to_string());
    }
}

/// How often each name is declared anywhere in the module, as a value or an enum.
#[derive(Default)]
struct DeclaredValues(HashMap<String, usize>);

impl DeclaredValues {
    fn add(&mut self, name: &str) {
        *self.0.entry(name.to_string()).or_default() += 1;
    }
}

impl Visit for DeclaredValues {
    fn visit_binding_ident(&mut self, binding: &swc_ecma_ast::BindingIdent) {
        self.add(&binding.id.sym);
    }
    fn visit_simple_assign_target(&mut self, target: &SimpleAssignTarget) {
        if !matches!(target, SimpleAssignTarget::Ident(_)) {
            target.visit_children_with(self);
        }
    }
    fn visit_fn_decl(&mut self, declaration: &FnDecl) {
        self.add(&declaration.ident.sym);
        declaration.visit_children_with(self);
    }
    fn visit_class_decl(&mut self, declaration: &ClassDecl) {
        self.add(&declaration.ident.sym);
        declaration.visit_children_with(self);
    }
    fn visit_ts_enum_decl(&mut self, declaration: &swc_ecma_ast::TsEnumDecl) {
        self.add(&declaration.id.sym);
    }
    fn visit_import_decl(&mut self, import: &swc_ecma_ast::ImportDecl) {
        for specifier in &import.specifiers {
            self.add(&specifier.local().sym);
        }
    }
}

/// Moves `type`/`interface` declarations nested in function bodies/blocks to module level. Types
/// are erased and resolved by name, so this is sound when the name is unique in the module; a
/// colliding name keeps the original statement (and its diagnostic). An `enum` with constant
/// values moves the same way when no other declaration in the module has its name.
fn lift_local_type_declarations(module: &Module) -> Module {
    #[derive(Default)]
    struct Names(HashMap<String, usize>);
    impl Visit for Names {
        fn visit_stmts(&mut self, statements: &[Stmt]) {
            for statement in statements {
                if let Stmt::Decl(Decl::TsInterface(d)) = statement {
                    *self.0.entry(d.id.sym.to_string()).or_default() += 1;
                }
                if let Stmt::Decl(Decl::TsTypeAlias(d)) = statement {
                    *self.0.entry(d.id.sym.to_string()).or_default() += 1;
                }
                if let Stmt::Decl(Decl::TsEnum(d)) = statement {
                    *self.0.entry(d.id.sym.to_string()).or_default() += 1;
                }
            }
            statements.visit_children_with(self);
        }
    }
    let mut names = Names::default();
    // Only declarations below the top level are candidates.
    for item in &module.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Fn(declaration))) => declaration.visit_with(&mut names),
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) => declaration.visit_with(&mut names),
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => declaration.visit_with(&mut names),
            ModuleItem::Stmt(Stmt::Expr(statement)) => statement.visit_with(&mut names),
            _ => {}
        }
    }
    if names.0.is_empty() {
        return module.clone();
    }
    let mut top_names = HashSet::new();
    for item in &module.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::TsInterface(d))) => { top_names.insert(d.id.sym.to_string()); }
            ModuleItem::Stmt(Stmt::Decl(Decl::TsTypeAlias(d))) => { top_names.insert(d.id.sym.to_string()); }
            ModuleItem::Stmt(Stmt::Decl(Decl::TsEnum(d))) => { top_names.insert(d.id.sym.to_string()); }
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(d))) => { top_names.insert(d.ident.sym.to_string()); }
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                let mut bindings = ScopeBindings::default();
                export.decl.visit_with(&mut bindings);
                top_names.extend(bindings.0);
                match &export.decl {
                    Decl::TsInterface(d) => { top_names.insert(d.id.sym.to_string()); }
                    Decl::TsTypeAlias(d) => { top_names.insert(d.id.sym.to_string()); }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    // An enum is also a value: any other declaration of its name keeps it where it is.
    let mut values = DeclaredValues::default();
    module.visit_with(&mut values);
    let mut enums = EnumNames::default();
    module.visit_with(&mut enums);
    top_names.extend(enums.0.into_iter().filter(|name| values.0.get(name) != Some(&1)));
    let mut lifter = LocalTypeLifter { top_names, counts: names.0, lifted: Vec::new() };
    let mut result = module.clone();
    // Walk function bodies only (statement lists at the module top level are left alone).
    for item in &mut result.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Fn(declaration))) => declaration.visit_mut_with(&mut lifter),
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(declaration))) => declaration.visit_mut_with(&mut lifter),
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(declaration))) => declaration.visit_mut_with(&mut lifter),
            ModuleItem::Stmt(Stmt::Expr(statement)) => statement.visit_mut_with(&mut lifter),
            _ => {}
        }
    }
    if lifter.lifted.is_empty() {
        return result;
    }
    let mut body = lifter.lifted;
    body.append(&mut result.body);
    result.body = body;
    result
}

/// The explanation for an `unknown variable `name`` error that is really a class capturing a local of an enclosing
/// function (`return class { f = name }` inside a factory): a class is lifted to module level, so it cannot see the
/// function's locals. `wanted` restricts the search to captures of that name. Returns the class (`<anonymous class>`
/// for an unnamed expression) and the captured local; `None` when no class captures a local that way.
fn class_capture_report(module: &Module, wanted: Option<&str>) -> Option<(String, String)> {
    struct Finder<'a> {
        wanted: Option<&'a str>,
        scopes: Vec<HashSet<String>>,
        class_names: Vec<String>,
        found: Option<(String, String)>,
    }
    impl Finder<'_> {
        fn check(&mut self, class: &swc_ecma_ast::Class) {
            if self.found.is_some() {
                return;
            }
            let mut usage = BoundAndMentioned::default();
            class.visit_with(&mut usage);
            let mut candidates = usage
                .mentioned
                .iter()
                .filter(|mention| {
                    self.wanted.is_none_or(|wanted| wanted == mention.as_str())
                        && !usage.bound.contains(*mention)
                        && self.scopes.iter().any(|scope| scope.contains(*mention))
                })
                .cloned()
                .collect::<Vec<_>>();
            candidates.sort();
            if let Some(local) = candidates.into_iter().next() {
                let class_name = self.class_names.last().cloned().unwrap_or_default();
                let class_name = if class_name.is_empty() { "<anonymous class>".to_string() } else { class_name };
                self.found = Some((class_name, local));
            }
        }
    }
    impl Visit for Finder<'_> {
        fn visit_function(&mut self, function: &swc_ecma_ast::Function) {
            let mut bindings = ScopeBindings::default();
            for parameter in &function.params {
                parameter.visit_with(&mut bindings);
            }
            if let Some(body) = &function.body {
                body.visit_with(&mut bindings);
            }
            self.scopes.push(bindings.0);
            function.visit_children_with(self);
            self.scopes.pop();
        }
        fn visit_arrow_expr(&mut self, arrow: &swc_ecma_ast::ArrowExpr) {
            let mut bindings = ScopeBindings::default();
            for parameter in &arrow.params {
                parameter.visit_with(&mut bindings);
            }
            arrow.body.visit_with(&mut bindings);
            self.scopes.push(bindings.0);
            arrow.visit_children_with(self);
            self.scopes.pop();
        }
        fn visit_class_decl(&mut self, declaration: &ClassDecl) {
            self.class_names.push(declaration.ident.sym.to_string());
            if !self.scopes.is_empty() {
                self.check(&declaration.class);
            }
            declaration.class.visit_children_with(self);
            self.class_names.pop();
        }
        fn visit_class_expr(&mut self, expression: &swc_ecma_ast::ClassExpr) {
            self.class_names.push(expression.ident.as_ref().map(|ident| ident.sym.to_string()).unwrap_or_default());
            if !self.scopes.is_empty() {
                self.check(&expression.class);
            }
            expression.class.visit_children_with(self);
            self.class_names.pop();
        }
    }
    let mut finder = Finder { wanted, scopes: Vec::new(), class_names: Vec::new(), found: None };
    module.visit_with(&mut finder);
    finder.found
}

/// The build error for a class that captures a local of an enclosing function.
fn class_capture_message(class: &str, local: &str) -> String {
    format!(
        "class `{class}` captures the local `{local}` of an enclosing function; classes that capture locals are \
         not supported yet (declare the class at module level and pass the value to its constructor)"
    )
}
