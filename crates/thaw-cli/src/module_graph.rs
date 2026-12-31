use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use swc_ecma_visit::{Visit, VisitMut, VisitMutWith, VisitWith};
use thaw_parser::ast::{
    CallExpr, Callee, Decl, Expr, Ident, ImportSpecifier, MemberProp, Module, ModuleDecl,
    ModuleExportName, ModuleItem, Pat, TsEntityName, TsInterfaceDecl, TsTypeRef,
};
use thaw_parser::common::Spanned;

/// The native `node:worker_threads` plan of the build in progress (this thread): a virtual shim module standing in for
/// `node:worker_threads` in every module of the graph, plus the rewritten source of the modules that use it.
pub(crate) struct NativeWorkerGraph {
    pub shim_path: PathBuf,
    pub sources: HashMap<PathBuf, String>,
    /// Separate worker files, entry id = index + 1.
    pub worker_files: Vec<PathBuf>,
}

thread_local! {
    static NATIVE_WORKERS: RefCell<Option<std::rc::Rc<NativeWorkerGraph>>> = const { RefCell::new(None) };
}

pub(crate) fn set_native_workers(plan: Option<NativeWorkerGraph>) {
    NATIVE_WORKERS.with(|slot| *slot.borrow_mut() = plan.map(std::rc::Rc::new));
}

fn native_workers() -> Option<std::rc::Rc<NativeWorkerGraph>> {
    NATIVE_WORKERS.with(|slot| slot.borrow().clone())
}

type SourceTransform<'a> = dyn Fn(&str, &Path, bool) -> Result<String, String> + 'a;
pub(crate) const EXTERNAL_MODULE_OFFSET: usize = 1_000_000;
/// The `external_exports` key under which the shim binds a thaw-js builtin's own module value. A bare
/// `import * as X from 'node:..'` used as a value becomes that handle instead of a per-export object.
/// The NUL byte keeps it out of every real export name.
pub(crate) const BARE_NAMESPACE_EXPORT: &str = "\u{0}bare-namespace";

/// `import fs from "node:fs"; const { existsSync, join: j } = fs;` becomes
/// `const existsSync = fs.existsSync, j = fs.join;` (source text, before the registry
/// rewrites, so the member reads are resolved like hand-written ones). A builtin's module
/// object is not a value. `node:path` is skipped: its members are variadic JS shims that
/// silently misbehave when aliased (`const j = path.join; j("a", "b")` returns "."). Patterns with defaults, rest or nested patterns are left alone.
fn destructure_builtin_module_objects(source: &str) -> String {
    use thaw_parser::ast::{ObjectPatProp, PropName, VarDeclarator};
    if !source.contains("node:") {
        return source.to_string();
    }
    let Ok((module, map)) = thaw_parser::parse_typescript_with_source_map(source) else {
        return source.to_string();
    };
    let mut names = HashSet::new();
    for item in &module.body {
        if let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item {
            if import
                .src
                .value
                .as_str()
                .is_some_and(|src| src.starts_with("node:") && !src.starts_with("node:path"))
            {
                for specifier in &import.specifiers {
                    match specifier {
                        ImportSpecifier::Default(s) => names.insert(s.local.sym.to_string()),
                        ImportSpecifier::Namespace(s) => names.insert(s.local.sym.to_string()),
                        ImportSpecifier::Named(_) => false,
                    };
                }
            }
        }
    }
    if names.is_empty() {
        return source.to_string();
    }
    // (module names, edits, byte offset, `local -> ns.member` aliases of const bindings, inside a `const`)
    struct Find<'a>(
        &'a HashSet<String>,
        Vec<(u32, u32, String)>,
        &'a dyn Fn(thaw_parser::common::BytePos) -> u32,
        Vec<(String, String)>,
        bool,
    );
    impl Visit for Find<'_> {
        fn visit_var_decl(&mut self, decl: &thaw_parser::ast::VarDecl) {
            let outer = std::mem::replace(
                &mut self.4,
                decl.kind == thaw_parser::ast::VarDeclKind::Const,
            );
            decl.visit_children_with(self);
            self.4 = outer;
        }
        fn visit_var_declarator(&mut self, declarator: &VarDeclarator) {
            declarator.visit_children_with(self);
            // `const f = fs.readFileSync`: calls of `f` are read as `fs.readFileSync(..)` below
            if let (Pat::Ident(local), Some(Expr::Member(member))) =
                (&declarator.name, declarator.init.as_deref())
            {
                if let (Expr::Ident(namespace), MemberProp::Ident(prop)) =
                    (member.obj.as_ref(), &member.prop)
                {
                    // An annotated alias (`const sleep: any = tp.setTimeout`) keeps the type its author gave it.
                    if self.4 && local.type_ann.is_none() && self.0.contains(namespace.sym.as_ref())
                    {
                        self.3.push((
                            local.id.sym.to_string(),
                            format!("{}.{}", namespace.sym, prop.sym),
                        ));
                    }
                }
                return;
            }
            let (Pat::Object(object), Some(init)) = (&declarator.name, declarator.init.as_deref())
            else {
                return;
            };
            let Expr::Ident(namespace) = init else { return };
            if !self.0.contains(namespace.sym.as_ref()) {
                return;
            }
            let mut reads = Vec::new();
            let mut aliases = Vec::new();
            for property in &object.props {
                match property {
                    ObjectPatProp::Assign(p) if p.value.is_none() => {
                        reads.push(format!("{0} = {1}.{0}", p.key.id.sym, namespace.sym));
                        aliases.push((
                            p.key.id.sym.to_string(),
                            format!("{}.{}", namespace.sym, p.key.id.sym),
                        ));
                    }
                    ObjectPatProp::KeyValue(p) => match (&p.key, p.value.as_ref()) {
                        (PropName::Ident(key), Pat::Ident(local)) => {
                            reads.push(format!("{} = {}.{}", local.id.sym, namespace.sym, key.sym));
                            aliases.push((
                                local.id.sym.to_string(),
                                format!("{}.{}", namespace.sym, key.sym),
                            ));
                        }
                        _ => return,
                    },
                    _ => return,
                }
            }
            if self.4 {
                self.3.extend(aliases);
            }
            let (lo, hi) = ((self.2)(declarator.span.lo), (self.2)(declarator.span.hi));
            self.1.push((lo, hi, reads.join(", ")));
        }
    }
    // How many times each name is bound: an alias is only followed when its name has one binding.
    #[derive(Default)]
    struct Bindings(HashMap<String, usize>);
    impl Visit for Bindings {
        fn visit_binding_ident(&mut self, ident: &thaw_parser::ast::BindingIdent) {
            *self.0.entry(ident.id.sym.to_string()).or_default() += 1;
        }
    }
    // `f(..)` of an alias becomes `ns.member(..)`: the registry then sees the call's real arity, so an
    // overloaded builtin resolves per call (an alias used as a value keeps only its first overload).
    struct Calls<'a>(
        &'a HashMap<String, String>,
        Vec<(u32, u32, String)>,
        &'a dyn Fn(thaw_parser::common::BytePos) -> u32,
    );
    impl Visit for Calls<'_> {
        fn visit_call_expr(&mut self, call: &CallExpr) {
            call.visit_children_with(self);
            if let Callee::Expr(callee) = &call.callee {
                if let Expr::Ident(id) = callee.as_ref() {
                    if let Some(target) = self.0.get(id.sym.as_ref()) {
                        self.1
                            .push(((self.2)(id.span.lo), (self.2)(id.span.hi), target.clone()));
                    }
                }
            }
        }
    }
    let offset = |pos: thaw_parser::common::BytePos| map.lookup_byte_offset(pos).pos.0;
    let mut find = Find(&names, Vec::new(), &offset, Vec::new(), false);
    module.visit_with(&mut find);
    let mut bindings = Bindings::default();
    module.visit_with(&mut bindings);
    let aliases: HashMap<String, String> = find
        .3
        .drain(..)
        .filter(|(local, _)| bindings.0.get(local) == Some(&1))
        .collect();
    let mut calls = Calls(&aliases, Vec::new(), &offset);
    module.visit_with(&mut calls);
    let mut edits = find.1;
    edits.extend(calls.1);
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut out = source.to_string();
    for (lo, hi, text) in edits {
        out.replace_range(lo as usize..hi as usize, &text);
    }
    out
}

#[derive(Debug)]
struct LoadedModule {
    path: PathBuf,
    source: String,
    module: Module,
    dependencies: HashMap<String, usize>,
    runtime_dependencies: HashSet<usize>,
    static_dependencies: HashSet<usize>,
    specifiers: Vec<(String, bool, bool)>,
    created_require_helper: Option<String>,
}

/// The `node:timers` exports that are the realm's own globals (Node: `timers.setTimeout === globalThis.setTimeout`).
const NODE_TIMERS_GLOBALS: &[&str] = &[
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "setImmediate",
    "clearImmediate",
];

/// Rewrites value reads of `node:timers` exports (`timers.setTimeout`, `import { setTimeout as t }` used
/// as a value) to the realm global name, which thaw-hir reads through `getDynamicValue`. The shim binding
/// is a typed wrapper, a different function object, so identity with `globalThis.setTimeout` and mocks of
/// the realm global would not hold. Callees keep the shim, so timer calls keep their native lowering.
/// A local that is bound again anywhere in the module is left alone.
pub(crate) fn rewrite_node_timers_value_reads(module: &mut Module) {
    let mut named: HashMap<String, String> = HashMap::new();
    let mut namespaces: HashSet<String> = HashSet::new();
    for item in &module.body {
        let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item else {
            continue;
        };
        if !matches!(import.src.value.as_str(), Some("node:timers" | "timers")) {
            continue;
        }
        for specifier in &import.specifiers {
            match specifier {
                ImportSpecifier::Named(binding) if !binding.is_type_only => {
                    let local = binding.local.sym.to_string();
                    let imported = binding
                        .imported
                        .as_ref()
                        .map(export_name)
                        .transpose()
                        .ok()
                        .flatten();
                    let imported = imported.unwrap_or_else(|| local.clone());
                    if NODE_TIMERS_GLOBALS.contains(&imported.as_str()) {
                        named.insert(local, imported);
                    }
                }
                ImportSpecifier::Namespace(binding) => {
                    namespaces.insert(binding.local.sym.to_string());
                }
                ImportSpecifier::Default(binding) => {
                    namespaces.insert(binding.local.sym.to_string());
                }
                _ => {}
            }
        }
    }
    if named.is_empty() && namespaces.is_empty() {
        return;
    }
    #[derive(Default)]
    struct BoundNames(HashSet<String>);
    impl Visit for BoundNames {
        fn visit_binding_ident(&mut self, binding: &thaw_parser::ast::BindingIdent) {
            self.0.insert(binding.id.sym.to_string());
        }
        fn visit_fn_decl(&mut self, declaration: &thaw_parser::ast::FnDecl) {
            self.0.insert(declaration.ident.sym.to_string());
            declaration.visit_children_with(self);
        }
        fn visit_class_decl(&mut self, declaration: &thaw_parser::ast::ClassDecl) {
            self.0.insert(declaration.ident.sym.to_string());
            declaration.visit_children_with(self);
        }
    }
    let mut bound = BoundNames::default();
    module.visit_with(&mut bound);
    named.retain(|local, _| !bound.0.contains(local));
    namespaces.retain(|local| !bound.0.contains(local));
    if named.is_empty() && namespaces.is_empty() {
        return;
    }

    struct TimerValueReads<'a> {
        named: &'a HashMap<String, String>,
        namespaces: &'a HashSet<String>,
    }
    impl VisitMut for TimerValueReads<'_> {
        fn visit_mut_call_expr(&mut self, call: &mut thaw_parser::ast::CallExpr) {
            // The callee keeps the shim binding; only a member callee's object can hold a value read.
            match &mut call.callee {
                Callee::Expr(callee) => match callee.as_mut() {
                    Expr::Ident(_) => {}
                    Expr::Member(member) => member.obj.visit_mut_with(self),
                    other => other.visit_mut_with(self),
                },
                other => other.visit_mut_with(self),
            }
            call.args.visit_mut_with(self);
        }
        fn visit_mut_expr(&mut self, expr: &mut Expr) {
            match expr {
                Expr::Ident(ident) => {
                    if let Some(global) = self.named.get(ident.sym.as_ref()) {
                        *expr = Expr::Ident(Ident::new_no_ctxt(global.clone().into(), ident.span));
                        return;
                    }
                }
                Expr::Member(member) => {
                    if let (Expr::Ident(namespace), MemberProp::Ident(property)) =
                        (member.obj.as_ref(), &member.prop)
                    {
                        if self.namespaces.contains(namespace.sym.as_ref())
                            && NODE_TIMERS_GLOBALS.contains(&property.sym.as_ref())
                        {
                            *expr =
                                Expr::Ident(Ident::new_no_ctxt(property.sym.clone(), member.span));
                            return;
                        }
                    }
                }
                _ => {}
            }
            expr.visit_mut_children_with(self);
        }
    }
    module.visit_mut_with(&mut TimerValueReads {
        named: &named,
        namespaces: &namespaces,
    });
}

fn export_name(name: &ModuleExportName) -> Result<String, String> {
    match name {
        ModuleExportName::Ident(ident) => Ok(ident.sym.to_string()),
        ModuleExportName::Str(value) => value
            .value
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "module export names must be valid UTF-8".to_string()),
    }
}

pub(crate) fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_string_lossy().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            url.push(char::from(*byte));
        } else {
            use std::fmt::Write;
            write!(url, "%{byte:02X}").unwrap();
        }
    }
    url
}

fn normalize_absolute_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            std::path::Component::RootDir => normalized.push(Path::new("/")),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if normalized != Path::new("/") {
                    normalized.pop();
                }
            }
            std::path::Component::Normal(component) => normalized.push(component),
        }
    }
    normalized
}

fn resolve_import_meta(
    module_path: &Path,
    specifier: &str,
    external_resolutions: &HashMap<String, String>,
) -> Option<String> {
    if specifier.starts_with("file://") {
        return Some(specifier.to_string());
    }
    let suffix_at = specifier
        .char_indices()
        .find_map(|(index, character)| matches!(character, '?' | '#').then_some(index));
    let (path, suffix) = suffix_at
        .map(|index| specifier.split_at(index))
        .unwrap_or((specifier, ""));
    if !path.starts_with('.') && !path.starts_with('/') {
        return external_resolutions
            .get(path)
            .map(|resolution| format!("{resolution}{suffix}"));
    }
    let target = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        module_path
            .parent()
            .unwrap_or_else(|| Path::new("/"))
            .join(path)
    };
    Some(format!(
        "{}{suffix}",
        file_url(&normalize_absolute_path(&target))
    ))
}

fn constant_string(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(thaw_parser::ast::Lit::Str(value)) => {
            Some(value.value.to_string_lossy().into_owned())
        }
        Expr::Tpl(template) if template.quasis.len() == template.exprs.len() + 1 => {
            let mut value = String::new();
            for (index, quasi) in template.quasis.iter().enumerate() {
                value.push_str(
                    &quasi
                        .cooked
                        .as_ref()
                        .map(|part| part.to_string_lossy().into_owned())
                        .unwrap_or_else(|| quasi.raw.to_string()),
                );
                if let Some(expr) = template.exprs.get(index) {
                    value.push_str(&constant_string(expr)?);
                }
            }
            Some(value)
        }
        Expr::Paren(parenthesized) => constant_string(&parenthesized.expr),
        Expr::Bin(binary) if binary.op == thaw_parser::ast::BinaryOp::Add => Some(format!(
            "{}{}",
            constant_string(&binary.left)?,
            constant_string(&binary.right)?
        )),
        Expr::TsAs(assertion) => constant_string(&assertion.expr),
        Expr::TsTypeAssertion(assertion) => constant_string(&assertion.expr),
        _ => None,
    }
}

pub(crate) fn resolve_relative(from: &Path, specifier: &str) -> Result<PathBuf, String> {
    if !specifier.starts_with('.') {
        return Err(format!(
            "user modules only support relative imports, not `{specifier}`; use `--use` for registry packages"
        ));
    }
    let candidates = relative_candidates(from, specifier);
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate
                .canonicalize()
                .map_err(|error| format!("failed to resolve `{}`: {error}", candidate.display()));
        }
    }
    Err(format!(
        "cannot resolve `{specifier}` from `{}` (tried {})",
        from.display(),
        candidates
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

fn relative_candidates(from: &Path, specifier: &str) -> Vec<PathBuf> {
    let raw = normalize_absolute_path(
        &from
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(specifier),
    );
    // TypeScript ESM style: `./x.js` also names `x.ts` (or `.tsx`/`.mts`/`.cts`).
    // The raw path stays first so specifiers that already resolve do not change.
    let counterparts: &[&str] = match raw.extension().and_then(|extension| extension.to_str()) {
        Some("js") => &["ts", "tsx"],
        Some("mjs") => &["mts"],
        Some("cjs") => &["cts"],
        _ => &[],
    };
    if raw.extension().is_some() {
        std::iter::once(raw.clone())
            .chain(
                counterparts
                    .iter()
                    .map(|extension| raw.with_extension(extension)),
            )
            .collect()
    } else {
        vec![raw.with_extension("ts"), raw.join("index.ts")]
    }
}

#[cfg(test)]
mod relative_candidates_tests {
    use super::*;

    #[test]
    fn typescript_esm_extensions_try_their_source_counterparts() {
        let from = Path::new("/project/src/main.ts");
        assert_eq!(
            relative_candidates(from, "./x.js"),
            [
                PathBuf::from("/project/src/x.js"),
                PathBuf::from("/project/src/x.ts"),
                PathBuf::from("/project/src/x.tsx"),
            ]
        );
        assert_eq!(
            relative_candidates(from, "./y.mjs"),
            [
                PathBuf::from("/project/src/y.mjs"),
                PathBuf::from("/project/src/y.mts")
            ]
        );
        assert_eq!(
            relative_candidates(from, "./z.cjs"),
            [
                PathBuf::from("/project/src/z.cjs"),
                PathBuf::from("/project/src/z.cts")
            ]
        );
        assert_eq!(
            relative_candidates(from, "./w.json"),
            [PathBuf::from("/project/src/w.json")]
        );
    }
}

/// `import('node:fs')` of a Node builtin becomes `Promise.resolve(<namespace>)` over a hoisted
/// `import * as <namespace> from 'node:fs'`: builtins have no load-time side effects, and the static
/// namespace has the same named + default members the dynamic import yields.
///
/// `await import('node:fs')` becomes the namespace itself: an alias of a static namespace keeps overload
/// resolution per call (`ns.readFileSync(p, 'utf8')`), which a namespace read as a value loses. This is
/// a source-text rewrite (import appended at the end, where hoisting makes it equivalent) so that every
/// consumer of the source (registry shim arity observation, the module graph) sees the static import.
pub(crate) fn rewrite_builtin_dynamic_imports(source: &str) -> String {
    struct Find<'a> {
        found: Vec<(String, String)>,
        edits: Vec<(u32, u32, String)>,
        offset: &'a dyn Fn(thaw_parser::common::BytePos) -> u32,
    }
    impl Find<'_> {
        /// The namespace name for `import('<builtin>')`, registering the hoisted import.
        fn namespace(&mut self, call: &CallExpr) -> Option<String> {
            if !matches!(call.callee, Callee::Import(_))
                || call.args.len() != 1
                || call.args[0].spread.is_some()
            {
                return None;
            }
            let specifier = constant_string(&call.args[0].expr)?;
            let builtin = if specifier.starts_with("node:") {
                specifier
            } else {
                thaw_registry::bare_node_builtin_specifier(&specifier)?
            };
            let name = format!(
                "__thaw_dynamic_import_{}",
                builtin.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            );
            if !self.found.iter().any(|(existing, _)| existing == &name) {
                self.found.push((name.clone(), builtin));
            }
            Some(name)
        }
    }
    impl Visit for Find<'_> {
        fn visit_expr(&mut self, expr: &Expr) {
            let (call, awaited) = match expr {
                Expr::Await(awaited) => match awaited.arg.as_ref() {
                    Expr::Call(call) => (Some(call), true),
                    _ => (None, false),
                },
                Expr::Call(call) => (Some(call), false),
                _ => (None, false),
            };
            if let Some(name) = call.and_then(|call| self.namespace(call)) {
                let span = expr.span();
                let text = if awaited {
                    name
                } else {
                    format!("Promise.resolve({name})")
                };
                self.edits
                    .push(((self.offset)(span.lo), (self.offset)(span.hi), text));
                return;
            }
            expr.visit_children_with(self);
        }
    }
    if !source.contains("import(") {
        return source.to_string();
    }
    let Ok((module, map)) = thaw_parser::parse_typescript_with_source_map(source) else {
        return source.to_string();
    };
    let offset = |pos: thaw_parser::common::BytePos| map.lookup_byte_offset(pos).pos.0;
    let mut find = Find {
        found: Vec::new(),
        edits: Vec::new(),
        offset: &offset,
    };
    module.visit_with(&mut find);
    if find.found.is_empty() {
        return source.to_string();
    }
    let mut edits = find.edits;
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    let mut out = source.to_string();
    for (lo, hi, text) in edits {
        out.replace_range(lo as usize..hi as usize, &text);
    }
    for (name, builtin) in find.found {
        out.push_str(&format!("\nimport * as {name} from '{builtin}';"));
    }
    out
}

fn dependency_specifiers(module: &Module) -> Result<Vec<(String, bool, bool)>, String> {
    let mut specs = Vec::new();
    let mut runtime = HashSet::new();
    let mut static_runtime = HashSet::new();
    for item in &module.body {
        let ModuleItem::ModuleDecl(decl) = item else {
            continue;
        };
        let source = match decl {
            ModuleDecl::Import(import) => Some((&import.src, !import.type_only
                && (import.specifiers.is_empty() || import.specifiers.iter().any(|specifier| {
                    !matches!(specifier, ImportSpecifier::Named(named) if named.is_type_only)
                })))),
            ModuleDecl::ExportNamed(export) => export.src.as_ref().map(|source| (source,
                !export.type_only && (export.specifiers.is_empty()
                    || export.specifiers.iter().any(|specifier| {
                        !matches!(specifier, thaw_parser::ast::ExportSpecifier::Named(named) if named.is_type_only)
                    })))),
            ModuleDecl::ExportAll(export) => Some((&export.src, !export.type_only)),
            _ => None,
        };
        if let Some((source, is_runtime)) = source {
            let specifier = source
                .value
                .as_str()
                .ok_or_else(|| "module specifiers must be valid UTF-8".to_string())?;
            if !specs.iter().any(|existing| existing == specifier) {
                specs.push(specifier.to_string());
            }
            if is_runtime {
                runtime.insert(specifier.to_string());
                static_runtime.insert(specifier.to_string());
            }
        }
    }
    struct DynamicImportSpecs {
        specs: Vec<String>,
    }
    impl Visit for DynamicImportSpecs {
        fn visit_call_expr(&mut self, call: &thaw_parser::ast::CallExpr) {
            if matches!(call.callee, Callee::Import(_)) {
                if let Some(specifier) = call.args.first().and_then(|argument| {
                    argument
                        .spread
                        .is_none()
                        .then(|| constant_string(&argument.expr))
                        .flatten()
                }) {
                    if !self.specs.contains(&specifier) {
                        self.specs.push(specifier);
                    }
                }
            }
            call.visit_children_with(self);
        }
    }
    let mut dynamic_imports = DynamicImportSpecs { specs: Vec::new() };
    module.visit_with(&mut dynamic_imports);
    for specifier in dynamic_imports.specs {
        runtime.insert(specifier.clone());
        if !specs.contains(&specifier) {
            specs.push(specifier);
        }
    }
    Ok(specs
        .into_iter()
        .map(|specifier| {
            let is_runtime = runtime.contains(&specifier);
            let is_static = static_runtime.contains(&specifier);
            (specifier, is_runtime, is_static)
        })
        .collect())
}

#[derive(Default)]
struct IdentifierNames(HashSet<String>);
impl Visit for IdentifierNames {
    fn visit_ident(&mut self, ident: &Ident) {
        self.0.insert(ident.sym.to_string());
    }
    fn visit_binding_ident(&mut self, binding: &thaw_parser::ast::BindingIdent) {
        self.0.insert(binding.id.sym.to_string());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BindingRole {
    ImportedCreator,
    ImportedModuleNamespace,
    CreatedImmutable,
    CreatedMutable,
    Ordinary,
}

type BindingFrame = HashMap<String, BindingRole>;

#[derive(Default)]
struct LexicalBindingCollector {
    names: HashSet<String>,
}
impl Visit for LexicalBindingCollector {
    fn visit_block_stmt(&mut self, _: &thaw_parser::ast::BlockStmt) {}
    fn visit_function(&mut self, _: &thaw_parser::ast::Function) {}
    fn visit_arrow_expr(&mut self, _: &thaw_parser::ast::ArrowExpr) {}
    fn visit_catch_clause(&mut self, _: &thaw_parser::ast::CatchClause) {}
    fn visit_for_stmt(&mut self, _: &thaw_parser::ast::ForStmt) {}
    fn visit_for_in_stmt(&mut self, _: &thaw_parser::ast::ForInStmt) {}
    fn visit_for_of_stmt(&mut self, _: &thaw_parser::ast::ForOfStmt) {}
    fn visit_switch_stmt(&mut self, _: &thaw_parser::ast::SwitchStmt) {}
    fn visit_var_decl(&mut self, declaration: &thaw_parser::ast::VarDecl) {
        if declaration.kind != thaw_parser::ast::VarDeclKind::Var {
            for binding in &declaration.decls {
                binding
                    .name
                    .visit_with(&mut PatternBindingCollector(&mut self.names));
            }
        }
    }
    fn visit_fn_decl(&mut self, declaration: &thaw_parser::ast::FnDecl) {
        self.names.insert(declaration.ident.sym.to_string());
    }
    fn visit_class_decl(&mut self, declaration: &thaw_parser::ast::ClassDecl) {
        self.names.insert(declaration.ident.sym.to_string());
    }
}

fn nearest_role(scopes: &[BindingFrame], name: &str) -> Option<BindingRole> {
    scopes
        .iter()
        .rev()
        .find_map(|scope| scope.get(name).copied())
}

fn creator_role(expr: &Expr, scopes: &[BindingFrame]) -> Option<BindingRole> {
    let Expr::Call(call) = expr else { return None };
    let Callee::Expr(callee) = &call.callee else {
        return None;
    };
    match callee.as_ref() {
        Expr::Ident(function)
            if nearest_role(scopes, function.sym.as_ref())
                == Some(BindingRole::ImportedCreator) =>
        {
            Some(BindingRole::CreatedImmutable)
        }
        Expr::Member(member) => match (member.obj.as_ref(), &member.prop) {
            (Expr::Ident(namespace), MemberProp::Ident(method))
                if method.sym == *"createRequire"
                    && nearest_role(scopes, namespace.sym.as_ref())
                        == Some(BindingRole::ImportedModuleNamespace) =>
            {
                Some(BindingRole::CreatedImmutable)
            }
            _ => None,
        },
        _ => None,
    }
}

struct HoistedVarAliases {
    scopes: Vec<BindingFrame>,
    roles: BindingFrame,
}
impl HoistedVarAliases {
    fn with_scope(&mut self, frame: BindingFrame, visit: impl FnOnce(&mut Self)) {
        self.scopes.push(frame);
        visit(self);
        self.scopes.pop();
    }
}
impl Visit for HoistedVarAliases {
    fn visit_function(&mut self, _: &thaw_parser::ast::Function) {}
    fn visit_fn_expr(&mut self, _: &thaw_parser::ast::FnExpr) {}
    fn visit_arrow_expr(&mut self, _: &thaw_parser::ast::ArrowExpr) {}
    fn visit_class_decl(&mut self, _: &thaw_parser::ast::ClassDecl) {}
    fn visit_class_expr(&mut self, _: &thaw_parser::ast::ClassExpr) {}
    fn visit_block_stmt(&mut self, block: &thaw_parser::ast::BlockStmt) {
        let mut locals = LexicalBindingCollector::default();
        for statement in &block.stmts {
            statement.visit_with(&mut locals);
        }
        let frame = locals
            .names
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        self.with_scope(frame, |this| block.visit_children_with(this));
    }
    fn visit_var_decl(&mut self, declaration: &thaw_parser::ast::VarDecl) {
        if declaration.kind == thaw_parser::ast::VarDeclKind::Var {
            for binding in &declaration.decls {
                let Pat::Ident(alias) = &binding.name else {
                    continue;
                };
                let Some(init) = binding.init.as_deref() else {
                    continue;
                };
                if creator_role(init, &self.scopes).is_some() {
                    self.roles
                        .insert(alias.id.sym.to_string(), BindingRole::CreatedMutable);
                }
            }
        }
    }
    fn visit_for_stmt(&mut self, statement: &thaw_parser::ast::ForStmt) {
        let mut frame = BindingFrame::new();
        if let Some(thaw_parser::ast::VarDeclOrExpr::VarDecl(declaration)) = &statement.init {
            if declaration.kind != thaw_parser::ast::VarDeclKind::Var {
                let mut names = HashSet::new();
                declaration.visit_with(&mut PatternBindingCollector(&mut names));
                frame.extend(names.into_iter().map(|name| (name, BindingRole::Ordinary)));
            }
        }
        self.with_scope(frame, |this| statement.visit_children_with(this));
    }
    fn visit_for_in_stmt(&mut self, statement: &thaw_parser::ast::ForInStmt) {
        let frame = loop_left_frame(&statement.left);
        self.with_scope(frame, |this| statement.visit_children_with(this));
    }
    fn visit_for_of_stmt(&mut self, statement: &thaw_parser::ast::ForOfStmt) {
        let frame = loop_left_frame(&statement.left);
        self.with_scope(frame, |this| statement.visit_children_with(this));
    }
    fn visit_catch_clause(&mut self, clause: &thaw_parser::ast::CatchClause) {
        let mut frame = BindingFrame::new();
        if let Some(parameter) = &clause.param {
            let mut names = HashSet::new();
            parameter.visit_with(&mut PatternBindingCollector(&mut names));
            frame.extend(names.into_iter().map(|name| (name, BindingRole::Ordinary)));
        }
        self.with_scope(frame, |this| clause.visit_children_with(this));
    }
    fn visit_switch_stmt(&mut self, statement: &thaw_parser::ast::SwitchStmt) {
        let mut locals = LexicalBindingCollector::default();
        for case in &statement.cases {
            for consequent in &case.cons {
                consequent.visit_with(&mut locals);
            }
        }
        let frame = locals
            .names
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        self.with_scope(frame, |this| statement.visit_children_with(this));
    }
}

fn loop_left_frame(left: &thaw_parser::ast::ForHead) -> BindingFrame {
    let mut frame = BindingFrame::new();
    if let thaw_parser::ast::ForHead::VarDecl(declaration) = left {
        if declaration.kind != thaw_parser::ast::VarDeclKind::Var {
            let mut names = HashSet::new();
            declaration.visit_with(&mut PatternBindingCollector(&mut names));
            frame.extend(names.into_iter().map(|name| (name, BindingRole::Ordinary)));
        }
    }
    frame
}

struct CreatedRequireCallRewriter<'a> {
    helper: &'a str,
    scopes: Vec<BindingFrame>,
    specifiers: Vec<String>,
    used: bool,
}
impl CreatedRequireCallRewriter<'_> {
    fn collect_function_body_scope(&self, body: &thaw_parser::ast::FunctionBody) -> BindingFrame {
        let mut lexical = LexicalBindingCollector::default();
        for statement in &body.stmts {
            statement.visit_with(&mut lexical);
        }
        let mut hoisted = HoistedBindingCollector::default();
        body.visit_with(&mut hoisted);
        lexical.names.extend(hoisted.0.names);
        let mut frame: BindingFrame = lexical
            .names
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        let mut outer = self.scopes.clone();
        outer.push(frame.clone());
        let mut aliases = ScopeCreatedAliases {
            scopes: &outer,
            roles: HashMap::new(),
        };
        for statement in &body.stmts {
            statement.visit_with(&mut aliases);
        }
        frame.extend(aliases.roles);
        let mut outer = self.scopes.clone();
        outer.push(frame.clone());
        let mut hoisted_vars = HoistedVarAliases {
            scopes: outer,
            roles: HashMap::new(),
        };
        body.visit_with(&mut hoisted_vars);
        frame.extend(hoisted_vars.roles);
        frame
    }

    fn collect_scope(&self, statements: &[thaw_parser::ast::Stmt]) -> BindingFrame {
        let mut locals = LexicalBindingCollector::default();
        for statement in statements {
            statement.visit_with(&mut locals);
        }
        let mut frame: BindingFrame = locals
            .names
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        let mut outer = self.scopes.clone();
        outer.push(frame.clone());
        let mut aliases = ScopeCreatedAliases {
            scopes: &outer,
            roles: HashMap::new(),
        };
        for statement in statements {
            statement.visit_with(&mut aliases);
        }
        frame.extend(aliases.roles);
        frame
    }
}

struct ScopeCreatedAliases<'a> {
    scopes: &'a [BindingFrame],
    roles: BindingFrame,
}
impl Visit for ScopeCreatedAliases<'_> {
    fn visit_block_stmt(&mut self, _: &thaw_parser::ast::BlockStmt) {}
    fn visit_function(&mut self, _: &thaw_parser::ast::Function) {}
    fn visit_arrow_expr(&mut self, _: &thaw_parser::ast::ArrowExpr) {}
    fn visit_catch_clause(&mut self, _: &thaw_parser::ast::CatchClause) {}
    fn visit_class_decl(&mut self, declaration: &thaw_parser::ast::ClassDecl) {
        let frame = HashMap::from([(declaration.ident.sym.to_string(), BindingRole::Ordinary)]);
        let mut scopes = self.scopes.to_vec();
        scopes.push(frame);
        let mut nested = ScopeCreatedAliases {
            scopes: &scopes,
            roles: HashMap::new(),
        };
        declaration.class.visit_with(&mut nested);
        self.roles.extend(nested.roles);
    }
    fn visit_class_expr(&mut self, expression: &thaw_parser::ast::ClassExpr) {
        let mut scopes = self.scopes.to_vec();
        if let Some(name) = &expression.ident {
            scopes.push(HashMap::from([(
                name.sym.to_string(),
                BindingRole::Ordinary,
            )]));
        }
        let mut nested = ScopeCreatedAliases {
            scopes: &scopes,
            roles: HashMap::new(),
        };
        expression.class.visit_with(&mut nested);
        self.roles.extend(nested.roles);
    }
    fn visit_for_stmt(&mut self, _: &thaw_parser::ast::ForStmt) {}
    fn visit_for_in_stmt(&mut self, _: &thaw_parser::ast::ForInStmt) {}
    fn visit_for_of_stmt(&mut self, _: &thaw_parser::ast::ForOfStmt) {}
    fn visit_switch_stmt(&mut self, _: &thaw_parser::ast::SwitchStmt) {}
    fn visit_var_decl(&mut self, declaration: &thaw_parser::ast::VarDecl) {
        if declaration.kind == thaw_parser::ast::VarDeclKind::Var {
            return;
        }
        for binding in &declaration.decls {
            let Pat::Ident(alias) = &binding.name else {
                continue;
            };
            let Some(init) = binding.init.as_deref() else {
                continue;
            };
            let mut role = creator_role(init, self.scopes);
            if role.is_some() {
                role = Some(
                    if declaration.kind == thaw_parser::ast::VarDeclKind::Const {
                        BindingRole::CreatedImmutable
                    } else {
                        BindingRole::CreatedMutable
                    },
                );
                self.roles.insert(alias.id.sym.to_string(), role.unwrap());
            }
        }
    }
}

impl VisitMut for CreatedRequireCallRewriter<'_> {
    fn visit_mut_module(&mut self, module: &mut Module) {
        let mut frame = BindingFrame::new();
        for item in &module.body {
            let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item else {
                continue;
            };
            if import.type_only
                || !matches!(import.src.value.as_str(), Some("module" | "node:module"))
            {
                continue;
            }
            for specifier in &import.specifiers {
                match specifier {
                    ImportSpecifier::Named(named) if !named.is_type_only => {
                        let imported = named
                            .imported
                            .as_ref()
                            .map(export_name)
                            .transpose()
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| named.local.sym.to_string());
                        if imported == "createRequire" {
                            frame.insert(named.local.sym.to_string(), BindingRole::ImportedCreator);
                        }
                    }
                    ImportSpecifier::Namespace(namespace) => {
                        frame.insert(
                            namespace.local.sym.to_string(),
                            BindingRole::ImportedModuleNamespace,
                        );
                    }
                    _ => {}
                }
            }
        }
        let mut locals = LocalBindingCollector::default();
        module.visit_with(&mut locals);
        let mut hoisted = HoistedBindingCollector::default();
        module.visit_with(&mut hoisted);
        locals.names.extend(hoisted.0.names);
        for name in locals.names {
            frame.entry(name).or_insert(BindingRole::Ordinary);
        }
        let mut aliases = ScopeCreatedAliases {
            scopes: std::slice::from_ref(&frame),
            roles: HashMap::new(),
        };
        for item in &module.body {
            item.visit_with(&mut aliases);
        }
        frame.extend(aliases.roles);
        let mut hoisted_vars = HoistedVarAliases {
            scopes: vec![frame.clone()],
            roles: HashMap::new(),
        };
        for item in &module.body {
            item.visit_with(&mut hoisted_vars);
        }
        frame.extend(hoisted_vars.roles);
        self.scopes.push(frame);
        module.visit_mut_children_with(self);
        self.scopes.pop();
    }

    fn visit_mut_block_stmt(&mut self, block: &mut thaw_parser::ast::BlockStmt) {
        let frame = self.collect_scope(&block.stmts);
        self.scopes.push(frame);
        block.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_function(&mut self, function: &mut thaw_parser::ast::Function) {
        let mut parameters = HashSet::new();
        for parameter in &function.params {
            parameter
                .pat
                .visit_with(&mut PatternBindingCollector(&mut parameters));
        }
        let frame: BindingFrame = parameters
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        self.scopes.push(frame);
        function.visit_mut_children_with(self);
        self.scopes.pop();
    }

    fn visit_mut_function_body(&mut self, body: &mut thaw_parser::ast::FunctionBody) {
        // Parameter defaults are visited before the body environment exists.
        // Body vars and lexical aliases are visible only while visiting this
        // FunctionBody, unlike parameter names and outer lexical bindings.
        let frame = self.collect_function_body_scope(body);
        self.scopes.push(frame);
        body.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_fn_expr(&mut self, expression: &mut thaw_parser::ast::FnExpr) {
        let mut frame = BindingFrame::new();
        if let Some(name) = &expression.ident {
            frame.insert(name.sym.to_string(), BindingRole::Ordinary);
        }
        self.scopes.push(frame);
        expression.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_class_expr(&mut self, expression: &mut thaw_parser::ast::ClassExpr) {
        let mut frame = BindingFrame::new();
        if let Some(name) = &expression.ident {
            frame.insert(name.sym.to_string(), BindingRole::Ordinary);
        }
        self.scopes.push(frame);
        expression.class.visit_mut_with(self);
        self.scopes.pop();
    }
    fn visit_mut_arrow_expr(&mut self, arrow: &mut thaw_parser::ast::ArrowExpr) {
        let mut parameters = HashSet::new();
        for parameter in &arrow.params {
            parameter.visit_with(&mut PatternBindingCollector(&mut parameters));
        }
        let frame: BindingFrame = parameters
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        self.scopes.push(frame);
        arrow.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_catch_clause(&mut self, clause: &mut thaw_parser::ast::CatchClause) {
        let mut frame = BindingFrame::new();
        if let Some(param) = &clause.param {
            let mut names = HashSet::new();
            param.visit_with(&mut PatternBindingCollector(&mut names));
            frame.extend(names.into_iter().map(|name| (name, BindingRole::Ordinary)));
        }
        self.scopes.push(frame);
        clause.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_for_stmt(&mut self, statement: &mut thaw_parser::ast::ForStmt) {
        let mut frame = BindingFrame::new();
        if let Some(thaw_parser::ast::VarDeclOrExpr::VarDecl(declaration)) = &statement.init {
            let mut locals = HashSet::new();
            if declaration.kind != thaw_parser::ast::VarDeclKind::Var {
                declaration.visit_with(&mut PatternBindingCollector(&mut locals));
            }
            frame.extend(locals.into_iter().map(|name| (name, BindingRole::Ordinary)));
            let mut outer = self.scopes.clone();
            outer.push(frame.clone());
            let mut aliases = ScopeCreatedAliases {
                scopes: &outer,
                roles: HashMap::new(),
            };
            declaration.visit_with(&mut aliases);
            frame.extend(aliases.roles);
        }
        self.scopes.push(frame);
        statement.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_for_in_stmt(&mut self, statement: &mut thaw_parser::ast::ForInStmt) {
        self.scopes.push(loop_left_frame(&statement.left));
        statement.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_for_of_stmt(&mut self, statement: &mut thaw_parser::ast::ForOfStmt) {
        self.scopes.push(loop_left_frame(&statement.left));
        statement.visit_mut_children_with(self);
        self.scopes.pop();
    }
    fn visit_mut_switch_stmt(&mut self, statement: &mut thaw_parser::ast::SwitchStmt) {
        statement.discriminant.visit_mut_with(self);
        let mut locals = LexicalBindingCollector::default();
        for case in &statement.cases {
            for consequent in &case.cons {
                consequent.visit_with(&mut locals);
            }
        }
        let mut frame: BindingFrame = locals
            .names
            .into_iter()
            .map(|name| (name, BindingRole::Ordinary))
            .collect();
        let mut outer = self.scopes.clone();
        outer.push(frame.clone());
        let mut aliases = ScopeCreatedAliases {
            scopes: &outer,
            roles: HashMap::new(),
        };
        for case in &statement.cases {
            for consequent in &case.cons {
                consequent.visit_with(&mut aliases);
            }
        }
        frame.extend(aliases.roles);
        self.scopes.push(frame);
        statement.cases.visit_mut_with(self);
        self.scopes.pop();
    }
    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        if let Expr::Call(call) = &*expr {
            let role = match &call.callee {
                Callee::Expr(callee) => match callee.as_ref() {
                    Expr::Ident(ident) => nearest_role(&self.scopes, ident.sym.as_ref()),
                    _ => None,
                },
                _ => None,
            };
            if matches!(
                role,
                Some(BindingRole::CreatedImmutable | BindingRole::CreatedMutable)
            ) {
                if let Some(specifier) = call
                    .args
                    .first()
                    .filter(|arg| arg.spread.is_none())
                    .and_then(|arg| constant_string(&arg.expr))
                {
                    if !self.specifiers.contains(&specifier) {
                        self.specifiers.push(specifier);
                    }
                }
                if role == Some(BindingRole::CreatedImmutable)
                    && call.args.len() == 1
                    && call.args[0].spread.is_none()
                {
                    let original = call.clone();
                    let callee = match original.callee {
                        Callee::Expr(callee) => callee,
                        _ => unreachable!(),
                    };
                    let argument = original.args[0].expr.clone();
                    *expr = Expr::Call(thaw_parser::ast::CallExpr {
                        span: original.span,
                        ctxt: Default::default(),
                        callee: Callee::Expr(Box::new(Expr::Ident(Ident::new_no_ctxt(
                            self.helper.to_string().into(),
                            original.span,
                        )))),
                        args: vec![
                            thaw_parser::ast::ExprOrSpread {
                                spread: None,
                                expr: callee,
                            },
                            thaw_parser::ast::ExprOrSpread {
                                spread: None,
                                expr: argument,
                            },
                        ],
                        type_args: None,
                    });
                    self.used = true;
                }
            }
        }
        expr.visit_mut_children_with(self);
    }
}

fn load_module(
    path: PathBuf,
    source_override: Option<&str>,
    transform: Option<&SourceTransform<'_>>,
    modules: &mut Vec<LoadedModule>,
    loaded: &mut HashMap<PathBuf, usize>,
    watched: &mut HashSet<PathBuf>,
) -> Result<usize, String> {
    watched.insert(path.clone());
    if let Some(index) = loaded.get(&path) {
        return Ok(*index);
    }
    let native = native_workers();
    let source = match source_override {
        Some(source) => source.to_string(),
        None => match native.as_ref().and_then(|plan| plan.sources.get(&path)) {
            Some(source) => source.clone(),
            None => std::fs::read_to_string(&path)
                .map_err(|error| format!("failed to read `{}`: {error}", path.display()))?,
        },
    };
    // dynamic imports first: `const { readFileSync } = await import('node:fs')` then reads like a static namespace
    let source = rewrite_builtin_dynamic_imports(&source);
    let source = destructure_builtin_module_objects(&source);
    let source = match transform {
        Some(transform) => transform(&source, &path, source_override.is_some())
            .map_err(|error| format!("failed to transform `{}`: {error}", path.display()))?,
        None => source,
    };
    let source_name = if source_override.is_some() || transform.is_some() {
        thaw_parser::common::FileName::Custom(format!(
            "{} (in-memory module source)",
            path.display()
        ))
    } else {
        thaw_parser::common::FileName::Real(path.clone())
    };
    let module = thaw_parser::parse_typescript_with_shared_source_map_named(&source, source_name)
        .map(|(module, _)| module)
        .map_err(|error| format!("failed to parse `{}`: {error}", path.display()))?;
    let mut module = thaw_hir::normalize_top_level_destructuring(&module)
        .map_err(|error| format!("failed to normalize `{}`: {error}", path.display()))?;
    crate::event_emitter_base::inline_event_emitter_base(&mut module).map_err(|error| {
        format!(
            "failed to inline the EventEmitter base of `{}`: {error}",
            path.display()
        )
    })?;
    for item in &mut module.body {
        let ModuleItem::ModuleDecl(decl) = item else {
            continue;
        };
        let source = match decl {
            ModuleDecl::Import(import) => Some(&mut import.src),
            ModuleDecl::ExportNamed(export) => export.src.as_mut(),
            ModuleDecl::ExportAll(export) => Some(&mut export.src),
            _ => None,
        };
        if let Some(source) = source {
            if let Some(prefixed) = source
                .value
                .as_str()
                .and_then(thaw_registry::bare_node_builtin_specifier)
            {
                source.value = prefixed.as_str().into();
                source.raw = None;
            }
        }
    }
    let mut specifiers = dependency_specifiers(&module)?;
    let mut identifiers = IdentifierNames::default();
    module.visit_with(&mut identifiers);
    let index = modules.len();
    for name in declared_names(&module) {
        identifiers.0.insert(format!("__thawmod{index}_{name}"));
    }
    let stem = format!("__thawmod{index}_created_require_result");
    let mut helper = stem.clone();
    let mut suffix = 0;
    while identifiers.0.contains(&helper) {
        suffix += 1;
        helper = format!("{stem}_{suffix}");
    }
    let mut created_calls = CreatedRequireCallRewriter {
        helper: &helper,
        scopes: Vec::new(),
        specifiers: Vec::new(),
        used: false,
    };
    module.visit_mut_with(&mut created_calls);
    for specifier in created_calls.specifiers {
        if let Some(existing) = specifiers
            .iter()
            .position(|(name, _, _)| name == &specifier)
        {
            specifiers[existing].1 = true;
            specifiers[existing].2 = true;
        } else {
            specifiers.push((specifier, true, true));
        }
    }
    let created_require_helper = created_calls.used.then_some(helper);
    // Reserve identity before descending so a dynamic or type-only back edge
    // can refer to this module. Static cycles are checked separately against
    // the static dependency graph before emission.
    modules.push(LoadedModule {
        path: path.clone(),
        source: source.clone(),
        module,
        dependencies: HashMap::new(),
        runtime_dependencies: HashSet::new(),
        static_dependencies: HashSet::new(),
        specifiers: specifiers.clone(),
        created_require_helper,
    });
    loaded.insert(path.clone(), index);
    let mut dependencies = HashMap::new();
    let mut runtime_dependencies = HashSet::new();
    let mut static_dependencies = HashSet::new();
    for (specifier, is_runtime, is_static) in specifiers.iter().cloned() {
        let native_shim = native
            .as_ref()
            .filter(|_| specifier == "node:worker_threads")
            .map(|plan| plan.shim_path.clone());
        if !specifier.starts_with('.') && native_shim.is_none() {
            continue;
        }
        let dependency_path = match native_shim {
            Some(shim) => shim,
            None => resolve_relative(&path, &specifier).map_err(|error| {
                watched.extend(relative_candidates(&path, &specifier));
                format!("{}: {error}", source_location(&path, &source, &specifier))
            })?,
        };
        let dependency = load_module(dependency_path, None, transform, modules, loaded, watched)?;
        if is_runtime {
            runtime_dependencies.insert(dependency);
        }
        if is_static {
            static_dependencies.insert(dependency);
        }
        dependencies.insert(specifier, dependency);
    }
    if native.is_some() {
        // The shim is a module of the graph, not an external package.
        modules[index]
            .specifiers
            .retain(|(name, _, _)| name != "node:worker_threads");
    }
    modules[index].dependencies = dependencies;
    modules[index].runtime_dependencies = runtime_dependencies;
    modules[index].static_dependencies = static_dependencies;
    Ok(index)
}

fn module_location(module: &LoadedModule, specifier: &str) -> String {
    source_location(&module.path, &module.source, specifier)
}

fn source_location(path: &Path, source: &str, specifier: &str) -> String {
    let quoted = [format!("\"{specifier}\""), format!("'{specifier}'")];
    let offset = quoted
        .iter()
        .find_map(|needle| source.find(needle))
        .unwrap_or(0);
    let before = &source[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = before
        .rsplit_once('\n')
        .map(|(_, tail)| tail.chars().count() + 1)
        .unwrap_or_else(|| before.chars().count() + 1);
    format!("{}:{line}:{column}", path.display())
}

/// External `import * as M` bindings that may also be used as a bare value (`const m = M`).
/// A bare `M` reads a module-level object built from the namespace's exports; it is declared
/// only when a bare use exists, so a namespace used through members alone links no extra export.
#[derive(Default)]
struct BareNamespaces {
    /// `local namespace name -> module-level object name`.
    targets: HashMap<String, String>,
    /// Locals a bare use has named in the module being rewritten.
    used: RefCell<BTreeSet<String>>,
    /// `(namespace local, member)` pairs this module assigns (`fs.openSync = f`). A value read of such a
    /// member stays a dynamic property read of the module object (the current function, as Node), instead
    /// of the compiled export alias, which would resolve the engine function by name and re-enter the patch.
    patched_members: HashSet<(String, String)>,
    /// The member expression that is the callee of the call being visited: a direct call keeps the alias.
    callee_member: std::cell::Cell<Option<(u32, u32)>>,
}

/// The `ns.member = ...` assignments of a module.
fn patched_namespace_members(module: &Module) -> HashSet<(String, String)> {
    #[derive(Default)]
    struct Patched(HashSet<(String, String)>);
    impl Visit for Patched {
        fn visit_assign_expr(&mut self, assignment: &thaw_parser::ast::AssignExpr) {
            if let thaw_parser::ast::AssignTarget::Simple(
                thaw_parser::ast::SimpleAssignTarget::Member(member),
            ) = &assignment.left
            {
                if let (Expr::Ident(namespace), MemberProp::Ident(property)) =
                    (member.obj.as_ref(), &member.prop)
                {
                    self.0
                        .insert((namespace.sym.to_string(), property.sym.to_string()));
                }
            }
            assignment.visit_children_with(self);
        }
    }
    let mut patched = Patched::default();
    module.visit_with(&mut patched);
    patched.0
}

struct RenameReferences<'a> {
    names: &'a HashMap<String, String>,
    namespaces: &'a HashMap<String, HashMap<String, String>>,
    /// `local namespace alias -> { nested namespace name -> { member name
    /// -> real flattened target } }` -- lets a *two*-level member chain
    /// (`z.coerce.number(...)`) rewrite straight to the flattened function
    /// it names, the way `namespaces` already does for one level
    /// (`z.number(...)`). See `thaw_bridge::nested_namespace_members`'s
    /// own doc comment; real example: zod's `z.coerce`, `z.core`, `z.iso`.
    nested_namespaces: &'a HashMap<String, HashMap<String, HashMap<String, String>>>,
    /// Literal import specifier -> guarded initializer and resolved exports.
    /// Both local modules and registry packages have compiler-owned entries.
    /// Computed specifiers still reach HIR's unsupported-import error.
    dynamic_imports: &'a HashMap<String, usize>,
    /// Local names bound from an *external* (npm/registry) import, which
    /// have no declaration in the compiled program under that name -- see
    /// `visit_mut_expr`'s own `InstanceOf` handling.
    external_bindings: &'a HashSet<String>,
    bare_namespaces: &'a BareNamespaces,
    import_meta_url: &'a str,
    import_meta_main: bool,
    module_path: &'a Path,
    external_resolutions: &'a HashMap<String, String>,
    shadowed: HashSet<String>,
    function_depth: usize,
}

impl RenameReferences<'_> {
    /// The flattened export ident that `namespace.member` rewrites to, or
    /// `None` when `namespace` is shadowed or is not a namespace import with
    /// that member. Shared by the expression and type-position rewrites so
    /// `M.URL` names the same target in both.
    fn namespace_member_target(&self, namespace: &str, member: &str) -> Option<&String> {
        if self.shadowed.contains(namespace) {
            return None;
        }
        self.namespaces.get(namespace)?.get(member)
    }

    /// Whether this module assigns `namespace.member`; the namespace may already be renamed to its value alias.
    fn is_patched_member(&self, namespace: &str, member: &str) -> bool {
        let patched = &self.bare_namespaces.patched_members;
        patched.contains(&(namespace.to_string(), member.to_string()))
            || self.names.iter().any(|(original, renamed)| {
                renamed == namespace && patched.contains(&(original.clone(), member.to_string()))
            })
    }

    /// The module-level object a bare value use of `ident` reads, or `None` when `ident` is
    /// shadowed, is renamed as a local binding (`export =` binds the value itself), or is not an
    /// external namespace import. Records the use so the object gets declared.
    fn bare_namespace_object(&self, ident: &str) -> Option<String> {
        if self.shadowed.contains(ident) || self.names.contains_key(ident) {
            return None;
        }
        let object = self.bare_namespaces.targets.get(ident)?;
        self.bare_namespaces
            .used
            .borrow_mut()
            .insert(ident.to_string());
        Some(object.clone())
    }

    /// A destructuring-assignment target (`[a, b] = [b, a]`) names existing bindings, so
    /// they follow the same renaming as a plain `a = b` target.
    fn rename_assignment_pattern(&self, pattern: &mut thaw_parser::ast::Pat) {
        use thaw_parser::ast::Pat;
        match pattern {
            Pat::Ident(binding) => self.rename_ident(&mut binding.id),
            Pat::Array(array) => {
                for element in array.elems.iter_mut().flatten() {
                    self.rename_assignment_pattern(element);
                }
            }
            Pat::Object(object) => {
                for property in &mut object.props {
                    self.rename_assignment_property(property);
                }
            }
            Pat::Rest(rest) => self.rename_assignment_pattern(&mut rest.arg),
            Pat::Assign(assign) => self.rename_assignment_pattern(&mut assign.left),
            _ => {}
        }
    }

    fn rename_assignment_property(&self, property: &mut thaw_parser::ast::ObjectPatProp) {
        use thaw_parser::ast::{ObjectPatProp, Pat};
        match &mut *property {
            ObjectPatProp::KeyValue(entry) => self.rename_assignment_pattern(&mut entry.value),
            ObjectPatProp::Rest(rest) => self.rename_assignment_pattern(&mut rest.arg),
            ObjectPatProp::Assign(entry) => {
                let original = entry.key.id.clone();
                self.rename_ident(&mut entry.key.id);
                if entry.key.id.sym == original.sym {
                    return;
                }
                // `{ a = 1 }` keeps reading property `a` but now assigns the renamed binding.
                let target = Pat::Ident(entry.key.clone());
                let value = match entry.value.take() {
                    Some(default) => Pat::Assign(thaw_parser::ast::AssignPat {
                        span: entry.span,
                        left: Box::new(target),
                        right: default,
                    }),
                    None => target,
                };
                *property = ObjectPatProp::KeyValue(thaw_parser::ast::KeyValuePatProp {
                    key: thaw_parser::ast::PropName::Ident(thaw_parser::ast::IdentName::new(
                        original.sym,
                        original.span,
                    )),
                    value: Box::new(value),
                });
            }
        }
    }

    fn rename_ident(&self, ident: &mut thaw_parser::ast::Ident) {
        if self.shadowed.contains(ident.sym.as_ref()) {
            return;
        }
        if let Some(replacement) = self.names.get(ident.sym.as_ref()) {
            ident.sym = replacement.clone().into();
        }
    }
}

#[derive(Default)]
struct LocalBindingCollector {
    names: HashSet<String>,
}

struct PatternBindingCollector<'a>(&'a mut HashSet<String>);

impl Visit for PatternBindingCollector<'_> {
    fn visit_binding_ident(&mut self, binding: &thaw_parser::ast::BindingIdent) {
        self.0.insert(binding.id.sym.to_string());
    }
}

impl Visit for LocalBindingCollector {
    fn visit_block_stmt(&mut self, _block: &thaw_parser::ast::BlockStmt) {}

    fn visit_var_declarator(&mut self, declaration: &thaw_parser::ast::VarDeclarator) {
        declaration
            .name
            .visit_with(&mut PatternBindingCollector(&mut self.names));
    }

    fn visit_fn_decl(&mut self, declaration: &thaw_parser::ast::FnDecl) {
        self.names.insert(declaration.ident.sym.to_string());
    }

    fn visit_class_decl(&mut self, declaration: &thaw_parser::ast::ClassDecl) {
        self.names.insert(declaration.ident.sym.to_string());
    }

    fn visit_catch_clause(&mut self, _clause: &thaw_parser::ast::CatchClause) {}

    fn visit_function(&mut self, _function: &thaw_parser::ast::Function) {}

    fn visit_arrow_expr(&mut self, _arrow: &thaw_parser::ast::ArrowExpr) {}

    fn visit_for_stmt(&mut self, _statement: &thaw_parser::ast::ForStmt) {}
    fn visit_for_in_stmt(&mut self, _statement: &thaw_parser::ast::ForInStmt) {}
    fn visit_for_of_stmt(&mut self, _statement: &thaw_parser::ast::ForOfStmt) {}
    fn visit_switch_stmt(&mut self, _statement: &thaw_parser::ast::SwitchStmt) {}
}

#[derive(Default)]
struct HoistedBindingCollector(LocalBindingCollector);

impl Visit for HoistedBindingCollector {
    fn visit_var_decl(&mut self, declaration: &thaw_parser::ast::VarDecl) {
        if declaration.kind == thaw_parser::ast::VarDeclKind::Var {
            for binding in &declaration.decls {
                binding
                    .name
                    .visit_with(&mut PatternBindingCollector(&mut self.0.names));
            }
        }
    }
    fn visit_function(&mut self, _function: &thaw_parser::ast::Function) {}
    fn visit_arrow_expr(&mut self, _arrow: &thaw_parser::ast::ArrowExpr) {}
}

impl VisitMut for RenameReferences<'_> {
    fn visit_mut_switch_stmt(&mut self, statement: &mut thaw_parser::ast::SwitchStmt) {
        statement.discriminant.visit_mut_with(self);
        let saved = self.shadowed.clone();
        let mut collector = LocalBindingCollector::default();
        for case in &statement.cases {
            for statement in &case.cons {
                statement.visit_with(&mut collector);
            }
        }
        self.shadowed.extend(collector.names);
        statement.cases.visit_mut_with(self);
        self.shadowed = saved;
    }
    fn visit_mut_for_stmt(&mut self, statement: &mut thaw_parser::ast::ForStmt) {
        let saved = self.shadowed.clone();
        if let Some(thaw_parser::ast::VarDeclOrExpr::VarDecl(declaration)) = &statement.init {
            declaration.visit_with(&mut PatternBindingCollector(&mut self.shadowed));
        }
        statement.visit_mut_children_with(self);
        self.shadowed = saved;
    }

    fn visit_mut_for_in_stmt(&mut self, statement: &mut thaw_parser::ast::ForInStmt) {
        let saved = self.shadowed.clone();
        // `for (x of xs)` assigns to an existing binding: only a declaration head shadows a name.
        if !matches!(statement.left, thaw_parser::ast::ForHead::Pat(_)) {
            statement
                .left
                .visit_with(&mut PatternBindingCollector(&mut self.shadowed));
        }
        if let thaw_parser::ast::ForHead::Pat(pattern) = &mut statement.left {
            self.rename_assignment_pattern(pattern);
        }
        statement.visit_mut_children_with(self);
        self.shadowed = saved;
    }

    fn visit_mut_for_of_stmt(&mut self, statement: &mut thaw_parser::ast::ForOfStmt) {
        let saved = self.shadowed.clone();
        // `for (x of xs)` assigns to an existing binding: only a declaration head shadows a name.
        if !matches!(statement.left, thaw_parser::ast::ForHead::Pat(_)) {
            statement
                .left
                .visit_with(&mut PatternBindingCollector(&mut self.shadowed));
        }
        if let thaw_parser::ast::ForHead::Pat(pattern) = &mut statement.left {
            self.rename_assignment_pattern(pattern);
        }
        statement.visit_mut_children_with(self);
        self.shadowed = saved;
    }
    fn visit_mut_block_stmt(&mut self, block: &mut thaw_parser::ast::BlockStmt) {
        let mut collector = LocalBindingCollector::default();
        for statement in &block.stmts {
            statement.visit_with(&mut collector);
        }
        let saved = self.shadowed.clone();
        self.shadowed.extend(collector.names);
        block.visit_mut_children_with(self);
        self.shadowed = saved;
    }

    /// A function, arrow or constructor body is a `FunctionBody`, not a `BlockStmt`: its own
    /// `let`/`const`/function/class declarations shadow module-level names just like a block's.
    fn visit_mut_function_body(&mut self, body: &mut thaw_parser::ast::FunctionBody) {
        let mut collector = LocalBindingCollector::default();
        for statement in &body.stmts {
            statement.visit_with(&mut collector);
        }
        let saved = self.shadowed.clone();
        self.shadowed.extend(collector.names);
        body.visit_mut_children_with(self);
        self.shadowed = saved;
    }

    fn visit_mut_catch_clause(&mut self, clause: &mut thaw_parser::ast::CatchClause) {
        let saved = self.shadowed.clone();
        if let Some(parameter) = &clause.param {
            parameter.visit_with(&mut PatternBindingCollector(&mut self.shadowed));
        }
        clause.visit_mut_children_with(self);
        self.shadowed = saved;
    }

    fn visit_mut_function(&mut self, function: &mut thaw_parser::ast::Function) {
        let mut collector = LocalBindingCollector::default();
        for parameter in &function.params {
            parameter
                .pat
                .visit_with(&mut PatternBindingCollector(&mut collector.names));
        }
        let mut hoisted = HoistedBindingCollector::default();
        function.body.visit_with(&mut hoisted);
        collector.names.extend(hoisted.0.names);
        let saved = self.shadowed.clone();
        self.shadowed.extend(collector.names);
        self.function_depth += 1;
        function.visit_mut_children_with(self);
        self.function_depth -= 1;
        self.shadowed = saved;
    }

    fn visit_mut_arrow_expr(&mut self, arrow: &mut thaw_parser::ast::ArrowExpr) {
        let mut collector = LocalBindingCollector::default();
        for parameter in &arrow.params {
            parameter.visit_with(&mut PatternBindingCollector(&mut collector.names));
        }
        let mut hoisted = HoistedBindingCollector::default();
        arrow.body.visit_with(&mut hoisted);
        collector.names.extend(hoisted.0.names);
        let saved = self.shadowed.clone();
        self.shadowed.extend(collector.names);
        self.function_depth += 1;
        arrow.visit_mut_children_with(self);
        self.function_depth -= 1;
        self.shadowed = saved;
    }

    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        // The entry guard `process.argv[1] === fileURLToPath(import.meta.url)` (or `import.meta.filename`):
        // a compiled executable has no script path in `argv`, so the guard is the entry-module test.
        // (`node:url`'s `fileURLToPath` reaches here either by name or as its typed-wrapper overload.)
        let is_file_url_to_path = |name: &str| {
            name == "fileURLToPath"
                || name.contains("6e6f64653a75726c3a3a66696c6555524c546f50617468")
        };
        if let Expr::Bin(binary) = &*expr {
            use thaw_parser::ast::BinaryOp::{EqEq, EqEqEq, NotEq, NotEqEq};
            let is_meta = |expr: &Expr, property: &str| {
                matches!(expr, Expr::Member(member)
                if matches!(member.obj.as_ref(), Expr::MetaProp(meta) if meta.kind == thaw_parser::ast::MetaPropKind::ImportMeta)
                    && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(name) if name.sym == *property))
            };
            let is_script_path = |expr: &Expr| match expr {
                Expr::Call(call) => {
                    matches!(&call.callee, Callee::Expr(callee) if matches!(callee.as_ref(), Expr::Ident(name) if is_file_url_to_path(&name.sym)))
                        && matches!(call.args.as_slice(), [argument] if argument.spread.is_none() && is_meta(&argument.expr, "url"))
                }
                other => is_meta(other, "filename"),
            };
            let is_argv_script = |expr: &Expr| {
                matches!(expr, Expr::Member(member)
                if matches!(&member.prop, thaw_parser::ast::MemberProp::Computed(index)
                    if matches!(index.expr.as_ref(), Expr::Lit(thaw_parser::ast::Lit::Num(number)) if number.value == 1.0))
                    && matches!(member.obj.as_ref(), Expr::Member(argv)
                        if matches!(argv.obj.as_ref(), Expr::Ident(process) if process.sym == *"process")
                            && matches!(&argv.prop, thaw_parser::ast::MemberProp::Ident(name) if name.sym == *"argv")))
            };
            if matches!(binary.op, EqEq | EqEqEq | NotEq | NotEqEq)
                && !self.shadowed.contains("process")
                && ((is_argv_script(&binary.left) && is_script_path(&binary.right))
                    || (is_script_path(&binary.left) && is_argv_script(&binary.right)))
            {
                *expr = Expr::Lit(thaw_parser::ast::Lit::Bool(thaw_parser::ast::Bool {
                    span: binary.span,
                    value: self.import_meta_main == matches!(binary.op, EqEq | EqEqEq),
                }));
                return;
            }
        }
        // Resolve a complete external namespace path before a child member
        // can be rewritten on its own. The export table keeps qualified
        // keys such as `Outer.Inner.make` distinct from another `make`.
        if let Expr::Member(member) = &*expr {
            let mut path = Vec::new();
            let mut current: &Expr = expr;
            while let Expr::Member(segment) = current {
                let thaw_parser::ast::MemberProp::Ident(property) = &segment.prop else {
                    break;
                };
                path.push(property.sym.as_ref());
                current = segment.obj.as_ref();
            }
            if let Expr::Ident(root) = current {
                if !self.shadowed.contains(root.sym.as_ref()) && path.len() > 1 {
                    path.reverse();
                    if let Some(target) = self
                        .namespaces
                        .get(root.sym.as_ref())
                        .and_then(|exports| exports.get(&path.join(".")))
                    {
                        let span = member.span;
                        let target = target.clone();
                        *expr =
                            Expr::Ident(thaw_parser::ast::Ident::new_no_ctxt(target.into(), span));
                        return;
                    }
                }
            }
        }
        // A bare external class identifier in `a instanceof B` retains its
        // ambient name so the shim's native class fastpath can resolve it.
        // Local classes use their ordinary renamed declaration reference.
        // A non-identifier RHS is an ordinary value expression (for example
        // `assert.AssertionError`), so visit it normally to rewrite imported
        // objects, computed keys, and nested/call references while leaving
        // noncomputed property names alone.
        if let Expr::Bin(binary) = expr {
            if binary.op == thaw_parser::ast::BinaryOp::InstanceOf {
                binary.left.visit_mut_with(self);
                let bare_external_class = matches!(
                    binary.right.as_ref(),
                    Expr::Ident(ident) if self.external_bindings.contains(ident.sym.as_ref())
                );
                if !bare_external_class {
                    binary.right.visit_mut_with(self);
                }
                return;
            }
        }
        // Resolve a three-level nested-namespace chain (`ns.sub.member`)
        // *before* visiting children. The inner `ns.sub` is often itself
        // resolvable as a single-level namespace member (real trigger:
        // winston's `winston.format.json`/`winston.transports.Console`,
        // where `winston` is the default-imported `export = winston`
        // namespace over its whole export table and both `format` and
        // `transports` are themselves exported namespace aliases), so the
        // child pass below would rewrite `ns.sub` first and leave
        // `.member` dangling on a symbol that no longer names the
        // namespace -- producing e.g. "call to unknown function
        // `__thaw_typed_tjs_....format.json`". The identical lookup is kept
        // after the child pass too, for a chain whose middle segment is
        // *only* a nested namespace (zod's `z.coerce.number`, where
        // `z.coerce` has no single-level target to begin with).
        if let Expr::Member(member) = expr {
            if let thaw_parser::ast::MemberProp::Ident(property) = &member.prop {
                if let Expr::Member(inner) = member.obj.as_ref() {
                    if let (Expr::Ident(namespace), thaw_parser::ast::MemberProp::Ident(sub)) =
                        (inner.obj.as_ref(), &inner.prop)
                    {
                        if !self.shadowed.contains(namespace.sym.as_ref()) {
                            if let Some(target) = self
                                .nested_namespaces
                                .get(namespace.sym.as_ref())
                                .and_then(|namespaces| namespaces.get(sub.sym.as_ref()))
                                .and_then(|members| members.get(property.sym.as_ref()))
                            {
                                *expr = Expr::Ident(thaw_parser::ast::Ident::new_no_ctxt(
                                    target.clone().into(),
                                    member.span,
                                ));
                                return;
                            }
                        }
                    }
                }
            }
        }
        // A default-imported `node:assert` is the namespace itself, so a direct
        // call `assert(x)` means `assert.ok(x)`. Only the namespace table tells
        // these apart: it carries both `ok` and `AssertionError`.
        let assert_call = match &*expr {
            Expr::Call(call) => match &call.callee {
                Callee::Expr(callee) => match callee.as_ref() {
                    Expr::Ident(alias) if !self.shadowed.contains(alias.sym.as_ref()) => self
                        .namespaces
                        .get(alias.sym.as_ref())
                        .filter(|exports| exports.contains_key("AssertionError"))
                        .and_then(|exports| exports.get("ok"))
                        .map(|ok| (alias.span, ok.clone())),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        if let (Some((span, ok)), Expr::Call(call)) = (assert_call, &mut *expr) {
            call.callee = Callee::Expr(Box::new(Expr::Ident(
                thaw_parser::ast::Ident::new_no_ctxt(ok.into(), span),
            )));
        }
        // `import.meta.resolve(...)` keeps its callee until the call is folded below; only a failed fold
        // lets the callee become the value-position function.
        let resolve_call = matches!(&*expr, Expr::Call(call) if matches!(&call.callee, Callee::Expr(callee)
            if matches!(callee.as_ref(), Expr::Member(member)
                if matches!(member.obj.as_ref(), Expr::MetaProp(meta)
                    if meta.kind == thaw_parser::ast::MetaPropKind::ImportMeta)
                && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(property)
                    if property.sym == *"resolve"))));
        // `http.Server(listener)` (called without `new`) is `http.createServer(listener)`.
        if let Expr::Call(call) = expr {
            if let Callee::Expr(callee) = &mut call.callee {
                if let Expr::Member(member) = callee.as_ref() {
                    if let (Expr::Ident(namespace), MemberProp::Ident(property)) =
                        (member.obj.as_ref(), &member.prop)
                    {
                        let create = self
                            .namespaces
                            .get(namespace.sym.as_ref())
                            .filter(|members| {
                                property.sym == *"Server"
                                    && !call.args.is_empty()
                                    && !self.shadowed.contains(namespace.sym.as_ref())
                                    && members.contains_key("__thaw_createServerOnce")
                            })
                            .and_then(|members| members.get("createServer"));
                        if let Some(create) = create {
                            let span = member.span;
                            **callee = Expr::Ident(Ident::new_no_ctxt(create.clone().into(), span));
                        }
                    }
                }
            }
        }
        if let Expr::Call(call) = &*expr {
            if let Callee::Expr(callee) = &call.callee {
                if let Expr::Member(member) = callee.as_ref() {
                    self.bare_namespaces
                        .callee_member
                        .set(Some((member.span.lo.0, member.span.hi.0)));
                }
            }
        }
        if resolve_call {
            if let Expr::Call(call) = expr {
                call.args.visit_mut_with(self);
            }
        } else {
            match expr {
                // A member's object is resolved by the member rewrites below, so it keeps its
                // name here; only a member the rewrites leave alone reads the bare-namespace object.
                Expr::Member(member) if matches!(member.obj.as_ref(), Expr::Ident(_)) => {
                    if let Expr::Ident(object) = member.obj.as_mut() {
                        self.rename_ident(object);
                    }
                    member.prop.visit_mut_with(self);
                }
                _ => expr.visit_mut_children_with(self),
            }
        }
        if let Expr::Call(call) = expr {
            if matches!(call.callee, Callee::Import(_)) {
                if let Some(specifier) = call.args.first().and_then(|argument| {
                    argument
                        .spread
                        .is_none()
                        .then(|| constant_string(&argument.expr))
                        .flatten()
                }) {
                    if let Some(dependency) = self.dynamic_imports.get(&specifier) {
                        // A Promise continuation executes the dependency's
                        // guarded initializer, then returns the stable live
                        // namespace. The generated identifiers come from
                        // compiler-owned module indices.
                        let snippet = format!(
                            "Promise.resolve().then(() => {{ __thaw_lazy_module_{dependency}(); return __thaw_namespace_{dependency}; }})"
                        );
                        if let Ok((mut parsed, _)) =
                            thaw_parser::parse_typescript_with_shared_source_map_named(
                                &snippet,
                                thaw_parser::common::FileName::Custom(
                                    "generated dynamic import initializer.ts".into(),
                                ),
                            )
                        {
                            if let Some(ModuleItem::Stmt(thaw_parser::ast::Stmt::Expr(statement))) =
                                parsed.body.pop()
                            {
                                *expr = *statement.expr;
                                return;
                            }
                        }
                    }
                }
            }
            let is_resolve = matches!(&call.callee, Callee::Expr(callee)
                if matches!(callee.as_ref(), Expr::Member(member)
                    if matches!(member.obj.as_ref(), Expr::MetaProp(meta)
                        if meta.kind == thaw_parser::ast::MetaPropKind::ImportMeta)
                    && matches!(&member.prop, thaw_parser::ast::MemberProp::Ident(property)
                        if property.sym == *"resolve")));
            if is_resolve && call.args.len() == 1 && call.args[0].spread.is_none() {
                if let Some(specifier) = constant_string(&call.args[0].expr) {
                    if let Some(resolved) =
                        resolve_import_meta(self.module_path, &specifier, self.external_resolutions)
                    {
                        *expr = Expr::Lit(thaw_parser::ast::Lit::Str(thaw_parser::ast::Str {
                            span: call.span,
                            value: resolved.into(),
                            raw: None,
                        }));
                        return;
                    }
                }
            }
        }
        if resolve_call {
            if let Expr::Call(call) = expr {
                call.callee.visit_mut_with(self);
            }
            return;
        }
        if let Expr::Ident(ident) = expr {
            if let Some(object) = self.bare_namespace_object(ident.sym.as_ref()) {
                *expr = Expr::Ident(thaw_parser::ast::Ident::new_no_ctxt(
                    object.into(),
                    ident.span,
                ));
                return;
            }
            self.rename_ident(ident);
            return;
        }
        let Expr::Member(member) = expr else {
            return;
        };
        // A *two*-level member chain (`z.coerce.number(...)`) -- `z.coerce`
        // isn't itself a real bound value, so this must match the whole
        // chain at once rather than resolving `z.coerce` to something and
        // then reading `.number` off it (see `nested_namespaces`'s own doc
        // comment). Checked before the single-level case just below, which
        // wouldn't match here anyway (`member.obj` is a `Member`, not an
        // `Ident`).
        if let thaw_parser::ast::MemberProp::Ident(property) = &member.prop {
            if let Expr::Member(inner) = member.obj.as_ref() {
                if let (Expr::Ident(namespace), thaw_parser::ast::MemberProp::Ident(sub)) =
                    (inner.obj.as_ref(), &inner.prop)
                {
                    if !self.shadowed.contains(namespace.sym.as_ref()) {
                        if let Some(target) = self
                            .nested_namespaces
                            .get(namespace.sym.as_ref())
                            .and_then(|namespaces| namespaces.get(sub.sym.as_ref()))
                            .and_then(|members| members.get(property.sym.as_ref()))
                        {
                            *expr = Expr::Ident(thaw_parser::ast::Ident::new_no_ctxt(
                                target.clone().into(),
                                member.span,
                            ));
                            return;
                        }
                    }
                }
            }
        }
        if let (Expr::Ident(namespace), thaw_parser::ast::MemberProp::Ident(property)) =
            (member.obj.as_ref(), &member.prop)
        {
            if self.bare_namespaces.callee_member.get()
                != Some((member.span.lo.0, member.span.hi.0))
                && self.is_patched_member(namespace.sym.as_ref(), property.sym.as_ref())
            {
                member.obj.visit_mut_with(self);
                return;
            }
            if let Some(target) =
                self.namespace_member_target(namespace.sym.as_ref(), property.sym.as_ref())
            {
                *expr = Expr::Ident(thaw_parser::ast::Ident::new_no_ctxt(
                    target.clone().into(),
                    member.span,
                ));
                return;
            }
        }
        // `M.prop` the member rewrites did not resolve (`M['basename']`, `M.unknown`) and `M`
        // used as a value reads the namespace object.
        if let Expr::Ident(object) = member.obj.as_ref() {
            if let Some(name) = self.bare_namespace_object(object.sym.as_ref()) {
                let span = object.span;
                *member.obj = Expr::Ident(thaw_parser::ast::Ident::new_no_ctxt(name.into(), span));
            }
        }
        let Expr::MetaProp(meta) = member.obj.as_ref() else {
            return;
        };
        if meta.kind != thaw_parser::ast::MetaPropKind::ImportMeta {
            return;
        }
        let thaw_parser::ast::MemberProp::Ident(property) = &member.prop else {
            return;
        };
        if property.sym == *"main" {
            *expr = Expr::Lit(thaw_parser::ast::Lit::Bool(thaw_parser::ast::Bool {
                span: member.span,
                value: self.import_meta_main,
            }));
            return;
        }
        let value = match property.sym.as_ref() {
            "url" => self.import_meta_url.to_string(),
            "filename" => self.module_path.to_string_lossy().into_owned(),
            "dirname" => self
                .module_path
                .parent()
                .unwrap_or_else(|| Path::new("/"))
                .to_string_lossy()
                .into_owned(),
            // `import.meta.resolve` read as a value (a call with a constant specifier is folded earlier).
            "resolve" => {
                let source = format!(
                    "(({}) => {});",
                    "specifier: string",
                    format_args!("new URL(specifier, {:?}).href", self.import_meta_url)
                );
                if let Ok(module) = thaw_parser::parse_typescript(&source) {
                    if let Some(thaw_parser::ast::ModuleItem::Stmt(thaw_parser::ast::Stmt::Expr(
                        statement,
                    ))) = module.body.first()
                    {
                        *expr = *statement.expr.clone();
                    }
                }
                return;
            }
            _ => return,
        };
        *expr = Expr::Lit(thaw_parser::ast::Lit::Str(thaw_parser::ast::Str {
            span: member.span,
            value: value.into(),
            raw: None,
        }));
    }

    fn visit_mut_ts_type_ref(&mut self, reference: &mut TsTypeRef) {
        reference.visit_mut_children_with(self);
        match &mut reference.type_name {
            TsEntityName::Ident(ident) => self.rename_ident(ident),
            // `M.URL` in a type position names the same flattened export the
            // expression `M.URL` rewrites to. Other qualified names are left
            // alone.
            TsEntityName::TsQualifiedName(qualified) => {
                let TsEntityName::Ident(namespace) = &qualified.left else {
                    return;
                };
                let span = qualified.span;
                if let Some(target) = self
                    .namespace_member_target(namespace.sym.as_ref(), qualified.right.sym.as_ref())
                {
                    reference.type_name = TsEntityName::Ident(
                        thaw_parser::ast::Ident::new_no_ctxt(target.clone().into(), span),
                    );
                }
            }
        }
    }

    /// `typeof Name` names a value binding, which this module renamed like any other reference.
    fn visit_mut_ts_type_query(&mut self, query: &mut thaw_parser::ast::TsTypeQuery) {
        query.visit_mut_children_with(self);
        if let thaw_parser::ast::TsTypeQueryExpr::TsEntityName(TsEntityName::Ident(ident)) =
            &mut query.expr_name
        {
            self.rename_ident(ident);
        }
    }

    fn visit_mut_ts_interface_decl(&mut self, interface: &mut TsInterfaceDecl) {
        interface.visit_mut_children_with(self);
        self.rename_ident(&mut interface.id);
        for base in &mut interface.extends {
            if let Expr::Ident(ident) = &mut *base.expr {
                self.rename_ident(ident);
            }
        }
    }

    fn visit_mut_ts_type_alias_decl(&mut self, alias: &mut thaw_parser::ast::TsTypeAliasDecl) {
        alias.visit_mut_children_with(self);
        if self.function_depth == 0 {
            self.rename_ident(&mut alias.id);
        }
    }

    fn visit_mut_ts_enum_decl(&mut self, declaration: &mut thaw_parser::ast::TsEnumDecl) {
        declaration.visit_mut_children_with(self);
        if self.function_depth == 0 {
            self.rename_ident(&mut declaration.id);
        }
    }

    fn visit_mut_ts_module_decl(&mut self, declaration: &mut thaw_parser::ast::TsModuleDecl) {
        declaration.visit_mut_children_with(self);
        if self.function_depth == 0 {
            if let thaw_parser::ast::TsModuleName::Ident(name) = &mut declaration.id {
                self.rename_ident(name);
            }
        }
    }

    fn visit_mut_ts_property_signature(
        &mut self,
        property: &mut thaw_parser::ast::TsPropertySignature,
    ) {
        if property.computed {
            property.key.visit_mut_with(self);
        }
        property.type_ann.visit_mut_with(self);
    }

    fn visit_mut_fn_decl(&mut self, function: &mut thaw_parser::ast::FnDecl) {
        function.function.visit_mut_with(self);
        if self.function_depth == 0 {
            if let Some(replacement) = self.names.get(function.ident.sym.as_ref()) {
                function.ident.sym = replacement.clone().into();
            }
        }
    }

    fn visit_mut_class_decl(&mut self, declaration: &mut thaw_parser::ast::ClassDecl) {
        declaration.class.visit_mut_with(self);
        if self.function_depth == 0 {
            if let Some(replacement) = self.names.get(declaration.ident.sym.as_ref()) {
                declaration.ident.sym = replacement.clone().into();
            }
        }
    }

    fn visit_mut_class_expr(&mut self, expression: &mut thaw_parser::ast::ClassExpr) {
        expression.class.visit_mut_with(self);
        if self.function_depth == 0 {
            if let Some(ident) = &mut expression.ident {
                if let Some(replacement) = self.names.get(ident.sym.as_ref()) {
                    ident.sym = replacement.clone().into();
                }
            }
        }
    }

    fn visit_mut_var_declarator(&mut self, declaration: &mut thaw_parser::ast::VarDeclarator) {
        declaration.visit_mut_children_with(self);
        // A block/loop-scoped binding is shadowed (its references are not
        // renamed), so renaming only its declaration would orphan them.
        if self.function_depth == 0 {
            if let thaw_parser::ast::Pat::Ident(binding) = &mut declaration.name {
                if self.shadowed.contains(binding.id.sym.as_ref()) {
                    return;
                }
                if let Some(replacement) = self.names.get(binding.id.sym.as_ref()) {
                    binding.id.sym = replacement.clone().into();
                }
            }
        }
    }

    fn visit_mut_assign_expr(&mut self, assignment: &mut thaw_parser::ast::AssignExpr) {
        assignment.visit_mut_children_with(self);
        if let thaw_parser::ast::AssignTarget::Simple(
            thaw_parser::ast::SimpleAssignTarget::Ident(binding),
        ) = &mut assignment.left
        {
            self.rename_ident(&mut binding.id);
        }
        if let thaw_parser::ast::AssignTarget::Pat(pattern) = &mut assignment.left {
            match pattern {
                thaw_parser::ast::AssignTargetPat::Array(array) => {
                    for element in array.elems.iter_mut().flatten() {
                        self.rename_assignment_pattern(element);
                    }
                }
                thaw_parser::ast::AssignTargetPat::Object(object) => {
                    for property in &mut object.props {
                        self.rename_assignment_property(property);
                    }
                }
                _ => {}
            }
        }
    }

    fn visit_mut_prop(&mut self, property: &mut thaw_parser::ast::Prop) {
        if let thaw_parser::ast::Prop::Shorthand(ident) = property {
            let original = ident.clone();
            self.rename_ident(ident);
            if ident.sym == original.sym {
                if let Some(object) = self.bare_namespace_object(original.sym.as_ref()) {
                    ident.sym = object.into();
                }
            }
            if ident.sym != original.sym {
                *property = thaw_parser::ast::Prop::KeyValue(thaw_parser::ast::KeyValueProp {
                    key: thaw_parser::ast::PropName::Ident(thaw_parser::ast::IdentName::new(
                        original.sym,
                        original.span,
                    )),
                    value: Box::new(thaw_parser::ast::Expr::Ident(ident.clone())),
                });
            }
        } else {
            property.visit_mut_children_with(self);
        }
    }
}

fn declaration_names(declaration: &Decl) -> Vec<String> {
    match declaration {
        Decl::Fn(declaration) if declaration.function.body.is_some() => {
            vec![declaration.ident.sym.to_string()]
        }
        Decl::Class(declaration) => vec![declaration.ident.sym.to_string()],
        Decl::TsInterface(declaration) => vec![declaration.id.sym.to_string()],
        Decl::TsTypeAlias(declaration) => vec![declaration.id.sym.to_string()],
        Decl::TsEnum(declaration) => vec![declaration.id.sym.to_string()],
        Decl::TsModule(declaration) => match &declaration.id {
            thaw_parser::ast::TsModuleName::Ident(name) => vec![name.sym.to_string()],
            thaw_parser::ast::TsModuleName::Str(_) => Vec::new(),
        },
        Decl::Var(declaration) => declaration
            .decls
            .iter()
            .filter_map(|declarator| match &declarator.name {
                thaw_parser::ast::Pat::Ident(binding) => Some(binding.id.sym.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether the module's top-level code (outside any function body) calls `main(..)` itself, as in
/// `if (process.argv[1] === fileURLToPath(import.meta.url)) await main()`. Such an entry must not also
/// have `main` auto-invoked, or it would run twice.
fn top_level_calls_main(module: &Module) -> bool {
    struct Finder(bool);
    impl Visit for Finder {
        fn visit_call_expr(&mut self, call: &CallExpr) {
            if let Callee::Expr(callee) = &call.callee {
                if matches!(callee.as_ref(), Expr::Ident(id) if id.sym.as_ref() == "main") {
                    self.0 = true;
                }
            }
            call.visit_children_with(self);
        }
        fn visit_function(&mut self, _: &thaw_parser::ast::Function) {}
        fn visit_arrow_expr(&mut self, _: &thaw_parser::ast::ArrowExpr) {}
    }
    let mut finder = Finder(false);
    module.visit_with(&mut finder);
    finder.0
}

/// Whether the module's own code calls or passes around its top-level `handler`: it is then an
/// ordinary function of a program, not a Lambda entry point. `export default handler` and
/// `exports.handler = handler` publish the entry point, and a function binding its own `handler`
/// (a parameter or local) is skipped.
fn references_handler(module: &Module) -> bool {
    struct Binds(bool);
    impl Visit for Binds {
        fn visit_binding_ident(&mut self, binding: &thaw_parser::ast::BindingIdent) {
            self.0 |= binding.id.sym.as_ref() == "handler";
        }
        fn visit_fn_decl(&mut self, function: &thaw_parser::ast::FnDecl) {
            self.0 |= function.ident.sym.as_ref() == "handler";
            function.visit_children_with(self);
        }
    }
    fn binds<N: VisitWith<Binds>>(node: &N) -> bool {
        let mut binds = Binds(false);
        node.visit_with(&mut binds);
        binds.0
    }
    struct Finder(bool);
    impl Visit for Finder {
        fn visit_expr(&mut self, expr: &Expr) {
            self.0 |= matches!(expr, Expr::Ident(id) if id.sym.as_ref() == "handler");
            expr.visit_children_with(self);
        }
        fn visit_prop(&mut self, prop: &thaw_parser::ast::Prop) {
            self.0 |= matches!(prop, thaw_parser::ast::Prop::Shorthand(id) if id.sym.as_ref() == "handler");
            prop.visit_children_with(self);
        }
        fn visit_fn_decl(&mut self, function: &thaw_parser::ast::FnDecl) {
            // `handler` calling itself does not make it ordinary.
            if function.ident.sym.as_ref() != "handler" {
                function.visit_children_with(self);
            }
        }
        fn visit_function(&mut self, function: &thaw_parser::ast::Function) {
            if !binds(function) {
                function.visit_children_with(self);
            }
        }
        fn visit_arrow_expr(&mut self, arrow: &thaw_parser::ast::ArrowExpr) {
            if !binds(arrow) {
                arrow.visit_children_with(self);
            }
        }
        fn visit_export_default_expr(&mut self, export: &thaw_parser::ast::ExportDefaultExpr) {
            if !matches!(export.expr.as_ref(), Expr::Ident(_)) {
                export.visit_children_with(self);
            }
        }
        fn visit_assign_expr(&mut self, assign: &thaw_parser::ast::AssignExpr) {
            let mut target = assign
                .left
                .as_simple()
                .and_then(|left| left.as_member())
                .map(|member| member.obj.as_ref());
            while let Some(Expr::Member(member)) = target {
                target = Some(member.obj.as_ref());
            }
            if !matches!(target, Some(Expr::Ident(id)) if matches!(id.sym.as_ref(), "exports" | "module"))
            {
                assign.visit_children_with(self);
            }
        }
    }
    let mut finder = Finder(false);
    module.visit_with(&mut finder);
    finder.0
}

/// The entry module's `main` / `handler` keeps its name, which makes it the program's entry point.
fn is_entry_point_name(module: &Module, name: &str) -> bool {
    match name {
        "main" => !top_level_calls_main(module),
        "handler" => !references_handler(module),
        _ => false,
    }
}

fn declared_names(module: &Module) -> Vec<String> {
    module
        .body
        .iter()
        .flat_map(|item| match item {
            ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(declaration)) => {
                declaration_names(declaration)
            }
            ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                declaration_names(&export.decl)
            }
            ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(export)) => match &export.decl {
                thaw_parser::ast::DefaultDecl::Fn(function) => function
                    .ident
                    .as_ref()
                    .map(|ident| vec![ident.sym.to_string()])
                    .unwrap_or_default(),
                thaw_parser::ast::DefaultDecl::Class(class) => class
                    .ident
                    .as_ref()
                    .map(|ident| vec![ident.sym.to_string()])
                    .unwrap_or_default(),
                thaw_parser::ast::DefaultDecl::TsInterfaceDecl(interface) => {
                    vec![interface.id.sym.to_string()]
                }
            },
            _ => Vec::new(),
        })
        .collect()
}

fn reachable_modules(modules: &[LoadedModule], entry: usize, static_only: bool) -> HashSet<usize> {
    let mut reachable = HashSet::new();
    let mut pending = vec![entry];
    while let Some(index) = pending.pop() {
        if reachable.insert(index) {
            pending.extend(
                if static_only {
                    &modules[index].static_dependencies
                } else {
                    &modules[index].runtime_dependencies
                }
                .iter()
                .copied(),
            );
        }
    }
    reachable
}

fn module_emission_order(modules: &[LoadedModule]) -> Result<Vec<usize>, String> {
    fn visit(
        index: usize,
        modules: &[LoadedModule],
        states: &mut [u8],
        stack: &mut Vec<usize>,
        order: &mut Vec<usize>,
    ) -> Result<(), String> {
        if states[index] == 2 {
            return Ok(());
        }
        if states[index] == 1 {
            let start = stack.iter().position(|item| *item == index).unwrap_or(0);
            let cycle = stack[start..]
                .iter()
                .copied()
                .chain(std::iter::once(index))
                .map(|item| modules[item].path.display().to_string())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(format!("cyclic static user-module import: {cycle}"));
        }
        states[index] = 1;
        stack.push(index);
        let mut dependencies = modules[index]
            .static_dependencies
            .iter()
            .copied()
            .collect::<Vec<_>>();
        dependencies.sort_unstable();
        for dependency in dependencies {
            visit(dependency, modules, states, stack, order)?;
        }
        stack.pop();
        states[index] = 2;
        order.push(index);
        Ok(())
    }
    let mut states = vec![0; modules.len()];
    let mut order = Vec::with_capacity(modules.len());
    let mut stack = Vec::new();
    for index in 0..modules.len() {
        visit(index, modules, &mut states, &mut stack, &mut order)?;
    }
    Ok(order)
}

pub fn runtime_features(
    entry: &Path,
    source: &str,
) -> Result<std::collections::BTreeSet<&'static str>, String> {
    Ok(module_sources(entry, source)?
        .iter()
        .flat_map(|source| thaw_bridge::required_runtime_features(source))
        .collect())
}

/// The text of every user module of the program. Type-only modules are included: they retain their declarations and
/// function bodies for type resolution, so code generation may still need their runtime symbols even though their
/// initializers are not executed.
pub fn module_sources(entry: &Path, source: &str) -> Result<Vec<String>, String> {
    let mut modules = Vec::new();
    load_module(
        entry.canonicalize().map_err(|error| error.to_string())?,
        Some(source),
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut HashSet::new(),
    )?;
    Ok(modules.into_iter().map(|module| module.source).collect())
}

/// The same resolved user-module paths consumed by the build, for `dev`'s
/// watch set. Re-resolving after a rebuild picks up newly imported modules.
pub fn source_paths(entry: &Path) -> Result<(Vec<PathBuf>, bool), String> {
    let entry = entry
        .canonicalize()
        .map_err(|error| format!("failed to resolve `{}`: {error}", entry.display()))?;
    let mut modules = Vec::new();
    let mut watched = HashSet::new();
    // A missing newly imported module is itself a watch target. The build
    // still reports the resolver error; `dev` keeps listening for its creation.
    let complete = load_module(
        entry,
        None,
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut watched,
    )
    .and_then(|_| module_emission_order(&modules).map(|_| ()))
    .is_ok();
    let mut paths = watched.into_iter().collect::<Vec<_>>();
    paths.sort();
    Ok((paths, complete))
}

/// Whether the entry program runs as CommonJS under Node 22 (decides `process.nextTick` vs
/// promise ordering: a CommonJS script runs outside any microtask, so ticks drain first; an ES
/// module body runs inside one, so promises drain first).
///
/// Rule: `.mts` is ESM and `.cts` is CommonJS; otherwise the file is ESM exactly when it has an
/// `import`/`export` declaration that survives type stripping (`import type`, `export type`,
/// `export interface` and `export type X = ..` do not count; `import x = require()` and
/// `export =` are CommonJS forms). This is Node's syntax detection; `package.json` `"type"` is
/// not consulted, and imports in dependencies never matter (only the entry's own syntax does).
pub fn entry_is_commonjs(entry: &Path, source: &str) -> Result<bool, String> {
    match entry.extension().and_then(|ext| ext.to_str()) {
        Some("mts") => return Ok(false),
        Some("cts") => return Ok(true),
        _ => {}
    }
    let module = thaw_parser::parse_typescript(source)?;
    Ok(!module.body.iter().any(|item| {
        let ModuleItem::ModuleDecl(decl) = item else {
            return false;
        };
        match decl {
            ModuleDecl::Import(import) => !import.type_only,
            ModuleDecl::ExportNamed(export) => !export.type_only,
            ModuleDecl::ExportAll(export) => !export.type_only,
            ModuleDecl::ExportDecl(export) => {
                !matches!(export.decl, Decl::TsInterface(_) | Decl::TsTypeAlias(_))
            }
            ModuleDecl::ExportDefaultDecl(_) | ModuleDecl::ExportDefaultExpr(_) => true,
            _ => false,
        }
    }))
}

pub fn external_specifiers(
    entry: &Path,
    entry_source: &str,
) -> Result<Vec<(String, String)>, String> {
    let entry = entry
        .canonicalize()
        .map_err(|error| format!("failed to resolve `{}`: {error}", entry.display()))?;
    let mut modules = Vec::new();
    load_module(
        entry,
        Some(entry_source),
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut HashSet::new(),
    )?;
    let mut result = Vec::new();
    for index in module_emission_order(&modules)? {
        let module = &modules[index];
        for (specifier, _, _) in &module.specifiers {
            if !specifier.starts_with('.')
                && !result.iter().any(|(existing, _)| existing == specifier)
            {
                result.push((specifier.clone(), module_location(module, specifier)));
            }
        }
    }
    Ok(result)
}

/// The source text of every user module of the graph, the entry included.
pub fn graph_sources(entry: &Path, entry_source: &str) -> Result<Vec<String>, String> {
    Ok(graph_module_sources(entry, Some(entry_source))?
        .into_iter()
        .map(|(_, source)| source)
        .collect())
}

/// Every user module of the graph rooted at `entry` as `(canonical path, source)`.
pub(crate) fn graph_module_sources(
    entry: &Path,
    entry_source: Option<&str>,
) -> Result<Vec<(PathBuf, String)>, String> {
    let mut modules = Vec::new();
    load_module(
        entry.canonicalize().map_err(|error| error.to_string())?,
        entry_source,
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut HashSet::new(),
    )?;
    Ok(modules
        .into_iter()
        .map(|module| (module.path, module.source))
        .collect())
}

/// External packages needed at runtime. The complete specifier list above is
/// still used to resolve `.d.ts` exports for type-only imports.
pub fn external_runtime_specifiers(
    entry: &Path,
    entry_source: &str,
) -> Result<HashSet<String>, String> {
    let mut modules = Vec::new();
    load_module(
        entry.canonicalize().map_err(|error| error.to_string())?,
        Some(entry_source),
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut HashSet::new(),
    )?;
    let mut runtime = HashSet::new();
    for module in &modules {
        for (specifier, is_runtime, _) in &module.specifiers {
            if *is_runtime && !specifier.starts_with('.') {
                runtime.insert(specifier.clone());
            }
        }
    }
    Ok(runtime)
}

pub fn external_static_specifiers(
    entry: &Path,
    entry_source: &str,
) -> Result<HashSet<String>, String> {
    let mut modules = Vec::new();
    let entry_index = load_module(
        entry.canonicalize().map_err(|error| error.to_string())?,
        Some(entry_source),
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut HashSet::new(),
    )?;
    let reachable = reachable_modules(&modules, entry_index, true);
    let mut static_packages = HashSet::new();
    for (index, module) in modules.iter().enumerate() {
        if !reachable.contains(&index) {
            continue;
        }
        for (specifier, _, is_static) in &module.specifiers {
            if *is_static && !specifier.starts_with('.') {
                static_packages.insert(specifier.clone());
            }
        }
    }
    Ok(static_packages)
}

pub fn external_dynamic_specifiers(
    entry: &Path,
    entry_source: &str,
) -> Result<HashSet<String>, String> {
    struct DynamicImports {
        specs: HashSet<String>,
    }
    impl Visit for DynamicImports {
        fn visit_call_expr(&mut self, call: &thaw_parser::ast::CallExpr) {
            if matches!(call.callee, Callee::Import(_)) {
                if let Some(specifier) = call
                    .args
                    .first()
                    .filter(|argument| argument.spread.is_none())
                    .and_then(|argument| constant_string(&argument.expr))
                {
                    if !specifier.starts_with('.') {
                        self.specs.insert(specifier);
                    }
                }
            }
            call.visit_children_with(self);
        }
    }
    let mut modules = Vec::new();
    load_module(
        entry.canonicalize().map_err(|error| error.to_string())?,
        Some(entry_source),
        None,
        &mut modules,
        &mut HashMap::new(),
        &mut HashSet::new(),
    )?;
    let mut found = DynamicImports {
        specs: HashSet::new(),
    };
    for module in &modules {
        module.module.visit_with(&mut found);
    }
    Ok(found.specs)
}

/// `nested`'s members name a package's own flattened `.d.ts` function
/// (e.g. `__thaw_ns_coerce_number`, straight from `thaw_bridge::
/// nested_namespace_members`) -- not necessarily the *real* generated
/// wrapper function that name ultimately dispatches through
/// (`dependency_exports`, built the same way `namespaces` resolves an
/// ordinary single-level member, applies a Fallback classification's own
/// package-prefixed rename, e.g. `zod___thaw_ns_coerce_number`). Re-keys
/// every member through `dependency_exports` the same way an ordinary
/// named import already does, falling back to the unresolved name only if
/// `dependency_exports` somehow doesn't have it (shouldn't happen for a
/// real registry package, but leaves a plain rename as harmless rather
/// than silently dropping the member).
fn resolve_nested_namespaces(
    nested: &HashMap<String, HashMap<String, String>>,
    dependency_exports: &HashMap<String, String>,
) -> HashMap<String, HashMap<String, String>> {
    nested
        .iter()
        .map(|(namespace, members)| {
            let resolved = members
                .iter()
                .map(|(member, target)| {
                    // `target` is the member's bare name, which normally
                    // matches a top-level flattened symbol (zod's own
                    // `coerce.number` -> the hoisted `number` function). A
                    // member declared *only* inside a nested namespace has no
                    // top-level declaration though (crypto-js's
                    // `enc.Hex`/`format.Hex` encoder/format consts), so fall
                    // back to the namespace-qualified `namespace.member`
                    // path the shim's value binding is keyed under --
                    // otherwise every such member resolved to the same bare
                    // name and collided.
                    let resolved_target =
                        dependency_exports.get(target).cloned().unwrap_or_else(|| {
                            let qualified = format!("{namespace}.{member}");
                            dependency_exports
                                .get(&qualified)
                                .cloned()
                                .unwrap_or(qualified)
                        });
                    (member.clone(), resolved_target)
                })
                .collect();
            (namespace.clone(), resolved)
        })
        .collect()
}

#[cfg(test)]
pub fn bundle(
    entry: &Path,
    entry_source: &str,
    external_exports: &HashMap<String, HashMap<String, String>>,
    external_namespace_aliases: &HashMap<String, HashSet<String>>,
    external_nested_namespaces: &HashMap<String, HashMap<String, HashMap<String, String>>>,
    external_resolutions: &HashMap<String, String>,
) -> Result<Module, String> {
    bundle_with_source_transform(
        entry,
        entry_source,
        external_exports,
        external_namespace_aliases,
        external_nested_namespaces,
        external_resolutions,
        &HashMap::new(),
        &HashMap::new(),
        &|source| Ok(source.to_string()),
    )
}

#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub fn bundle_with_source_transform(
    entry: &Path,
    entry_source: &str,
    external_exports: &HashMap<String, HashMap<String, String>>,
    external_namespace_aliases: &HashMap<String, HashSet<String>>,
    external_nested_namespaces: &HashMap<String, HashMap<String, HashMap<String, String>>>,
    external_resolutions: &HashMap<String, String>,
    // `package -> the symbol its own `export = X;` assignment names`, so a
    // bare `import * as X from "pkg"` can bind `X` to that value (real
    // esModuleInterop: `import * as Koa from "koa"` -> `new Koa()`).
    external_export_assignments: &HashMap<String, String>,
    external_module_indices: &HashMap<String, usize>,
    transform: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Module, String> {
    let adapter = |source: &str, _path: &Path, _is_override: bool| transform(source);
    bundle_with_named_source_transform(
        entry,
        entry_source,
        external_exports,
        external_namespace_aliases,
        external_nested_namespaces,
        external_resolutions,
        external_export_assignments,
        external_module_indices,
        &adapter,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn bundle_with_named_source_transform(
    entry: &Path,
    entry_source: &str,
    external_exports: &HashMap<String, HashMap<String, String>>,
    external_namespace_aliases: &HashMap<String, HashSet<String>>,
    external_nested_namespaces: &HashMap<String, HashMap<String, HashMap<String, String>>>,
    external_resolutions: &HashMap<String, String>,
    external_export_assignments: &HashMap<String, String>,
    external_module_indices: &HashMap<String, usize>,
    transform: &dyn Fn(&str, &Path, bool) -> Result<String, String>,
) -> Result<Module, String> {
    let entry = entry
        .canonicalize()
        .map_err(|error| format!("failed to resolve `{}`: {error}", entry.display()))?;
    let mut modules = Vec::new();
    let mut loaded = HashMap::new();
    let entry_index = load_module(
        entry,
        Some(entry_source),
        Some(transform),
        &mut modules,
        &mut loaded,
        &mut HashSet::new(),
    )?;
    for loaded_module in &mut modules {
        rewrite_node_timers_value_reads(&mut loaded_module.module);
    }
    let eager_reachable = reachable_modules(&modules, entry_index, true);
    let emission_order = module_emission_order(&modules)?;
    if modules.len() >= EXTERNAL_MODULE_OFFSET {
        return Err("too many local modules for the generated module index space".into());
    }

    let mut exports: Vec<HashMap<String, String>> = vec![HashMap::new(); modules.len()];
    // Direct declarations have stable qualified symbols even when a dynamic
    // or type-only edge points back to an ancestor. Seed these before any
    // module's imports are resolved; sourced re-exports are finalized in the
    // static dependency order below.
    for (index, module) in modules.iter().enumerate() {
        let own = declared_names(&module.module)
            .into_iter()
            .map(|name| {
                let symbol = if index == entry_index && is_entry_point_name(&module.module, &name) {
                    name.clone()
                } else {
                    format!("__thawmod{index}_{name}")
                };
                (name, symbol)
            })
            .collect::<HashMap<_, _>>();
        for item in &module.module.body {
            match item {
                ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => {
                    for name in declaration_names(&export.decl) {
                        if let Some(symbol) = own.get(&name) {
                            exports[index].insert(name, symbol.clone());
                        }
                    }
                }
                ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(export)) => {
                    let name = match &export.decl {
                        thaw_parser::ast::DefaultDecl::Fn(function) => {
                            function.ident.as_ref().map(|id| id.sym.as_ref())
                        }
                        thaw_parser::ast::DefaultDecl::Class(class) => {
                            class.ident.as_ref().map(|id| id.sym.as_ref())
                        }
                        thaw_parser::ast::DefaultDecl::TsInterfaceDecl(interface) => {
                            Some(interface.id.sym.as_ref())
                        }
                    };
                    let symbol = name
                        .and_then(|name| own.get(name))
                        .cloned()
                        .unwrap_or_else(|| format!("__thawmod{index}_default"));
                    exports[index].insert("default".to_string(), symbol);
                }
                ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(export)) => {
                    let symbol = match export.expr.as_ref() {
                        Expr::Ident(name) => own.get(name.sym.as_ref()).cloned(),
                        _ => None,
                    }
                    .unwrap_or_else(|| format!("__thawmod{index}_default_value"));
                    exports[index].insert("default".to_string(), symbol);
                }
                _ => {}
            }
        }
    }
    let directly_exported_names = exports
        .iter()
        .map(|module| module.keys().cloned().collect::<HashSet<_>>())
        .collect::<Vec<_>>();
    for _ in 0..modules.len() {
        let mut changed = false;
        for (index, module) in modules.iter().enumerate() {
            for item in &module.module.body {
                match item {
                    ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(export)) => {
                        let Some(source) = &export.src else {
                            continue;
                        };
                        let Some(specifier) = source.value.as_str() else {
                            continue;
                        };
                        let source_exports = module
                            .dependencies
                            .get(specifier)
                            .map(|dependency| &exports[*dependency])
                            .or_else(|| external_exports.get(specifier));
                        let Some(source_exports) = source_exports.cloned() else {
                            continue;
                        };
                        for member in &export.specifiers {
                            if let thaw_parser::ast::ExportSpecifier::Named(member) = member {
                                let original = export_name(&member.orig)?;
                                let public = member
                                    .exported
                                    .as_ref()
                                    .map(export_name)
                                    .transpose()?
                                    .unwrap_or_else(|| original.clone());
                                if let Some(target) = source_exports.get(&original) {
                                    changed |=
                                        exports[index].insert(public, target.clone()).as_ref()
                                            != Some(target);
                                }
                            }
                        }
                    }
                    ModuleItem::ModuleDecl(ModuleDecl::ExportAll(export)) => {
                        let Some(specifier) = export.src.value.as_str() else {
                            continue;
                        };
                        let source_exports = module
                            .dependencies
                            .get(specifier)
                            .map(|dependency| &exports[*dependency])
                            .or_else(|| external_exports.get(specifier));
                        let Some(source_exports) = source_exports.cloned() else {
                            continue;
                        };
                        for (name, target) in source_exports {
                            if name != "default" && !directly_exported_names[index].contains(&name)
                            {
                                changed |= exports[index].insert(name, target.clone()).as_ref()
                                    != Some(&target);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut namespace_exports: Vec<HashMap<String, HashMap<String, String>>> =
        vec![HashMap::new(); modules.len()];
    let mut ambiguous_exports: Vec<HashSet<String>> = vec![HashSet::new(); modules.len()];
    let mut type_only_export_names: Vec<HashSet<String>> = vec![HashSet::new(); modules.len()];
    let mut bundled_items = Vec::new();
    let mut type_only_targets = HashSet::new();
    let mut module_ranges = Vec::new();
    for index in emission_order {
        let is_entry = index == entry_index;
        let mut names = HashMap::new();
        let mut namespaces = HashMap::new();
        let mut nested_namespaces = HashMap::new();
        let mut bare_namespaces = BareNamespaces {
            patched_members: patched_namespace_members(&modules[index].module),
            ..BareNamespaces::default()
        };
        // Local binding names that come from an *external* (npm/registry)
        // import, as opposed to a local declaration or a relative-module
        // import. Only these are deliberately left unrenamed on an
        // `instanceof` right operand -- see `visit_mut_expr`'s own
        // `InstanceOf` handling.
        let mut external_bindings: HashSet<String> = HashSet::new();
        let import_meta_url = file_url(&modules[index].path);
        for name in declared_names(&modules[index].module) {
            let replacement = if is_entry && is_entry_point_name(&modules[index].module, &name) {
                name.clone()
            } else {
                // Do not contain HIR's reserved `__thaw_` specialization
                // delimiter: specialized names split on that exact marker.
                format!("__thawmod{index}_{name}")
            };
            names.insert(name, replacement);
        }
        for item in &modules[index].module.body {
            let declaration = match item {
                ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(declaration)) => Some(declaration),
                ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(export)) => Some(&export.decl),
                _ => None,
            };
            let name = match declaration {
                Some(Decl::TsInterface(interface)) => Some(interface.id.sym.as_ref()),
                Some(Decl::TsTypeAlias(alias)) => Some(alias.id.sym.as_ref()),
                _ => None,
            };
            if let Some(target) = name.and_then(|name| names.get(name)) {
                type_only_targets.insert(target.clone());
            }
        }

        for item in &modules[index].module.body {
            if let ModuleItem::ModuleDecl(ModuleDecl::Import(import)) = item {
                let specifier = import.src.value.as_str().ok_or_else(|| {
                    format!("invalid import in `{}`", modules[index].path.display())
                })?;
                let dependency_exports = modules[index]
                    .dependencies
                    .get(specifier)
                    .map(|dependency| &exports[*dependency])
                    .or_else(|| external_exports.get(specifier))
                    .ok_or_else(|| {
                        format!(
                            "{}: unresolved module `{specifier}`",
                            module_location(&modules[index], specifier)
                        )
                    })?;
                for imported in &import.specifiers {
                    let is_external_default = !modules[index].dependencies.contains_key(specifier)
                        && matches!(imported, ImportSpecifier::Default(_));
                    let (local, requested) = match imported {
                        ImportSpecifier::Named(named) => (
                            named.local.sym.to_string(),
                            named
                                .imported
                                .as_ref()
                                .map(export_name)
                                .transpose()?
                                .unwrap_or_else(|| named.local.sym.to_string()),
                        ),
                        ImportSpecifier::Default(default) => {
                            (default.local.sym.to_string(), "default".to_string())
                        }
                        ImportSpecifier::Namespace(namespace) => {
                            let local = namespace.local.sym.to_string();
                            // A bare `import * as X from "pkg"` of an
                            // `export = X` package (real example: koa's own
                            // `import * as Koa from "koa"; new Koa()`)
                            // binds `X` to the exported *value itself*,
                            // matching real esModuleInterop. Binding it as
                            // a plain namespace object instead left
                            // `new X()` with nothing to construct. The
                            // namespace table is kept for member access
                            // (`X.staticThing`), keyed under both the local
                            // name and the renamed value symbol.
                            if let Some(value) = external_export_assignments.get(specifier) {
                                names.insert(local.clone(), value.clone());
                                namespaces.insert(value.clone(), dependency_exports.clone());
                            }
                            if !modules[index].dependencies.contains_key(specifier) {
                                bare_namespaces.targets.insert(
                                    local.clone(),
                                    format!("__thawmod{index}_namespace_{local}"),
                                );
                            }
                            namespaces.insert(local.clone(), dependency_exports.clone());
                            if let Some(nested) = external_nested_namespaces.get(specifier) {
                                nested_namespaces.insert(
                                    local,
                                    resolve_nested_namespaces(nested, dependency_exports),
                                );
                            }
                            continue;
                        }
                    };
                    // A named import whose requested name is itself a
                    // synthetic nested-namespace alias from an external
                    // package (`thaw_bridge::nested_namespace_members`,
                    // e.g. winston's own `export import transports =
                    // Transports;`, later used as `transports.Console`)
                    // rather than a real top-level function/class -- bind
                    // it as a namespace over just that alias's own member
                    // table (not the whole package's `dependency_exports`,
                    // unlike a namespace import) so a later dotted access
                    // like `transports.Console` resolves the same way any
                    // other namespace-imported dotted access already does.
                    if !modules[index].dependencies.contains_key(specifier)
                        && !dependency_exports.contains_key(&requested)
                    {
                        if let Some(members) = external_nested_namespaces
                            .get(specifier)
                            .and_then(|nested| nested.get(&requested))
                        {
                            let resolved = members
                                .iter()
                                .map(|(member, target)| {
                                    let resolved_target = dependency_exports
                                        .get(target)
                                        .cloned()
                                        .unwrap_or_else(|| target.clone());
                                    (member.clone(), resolved_target)
                                })
                                .collect();
                            namespaces.insert(local, resolved);
                            continue;
                        }
                    }
                    if let Some(namespace) = modules[index]
                        .dependencies
                        .get(specifier)
                        .and_then(|dependency| namespace_exports[*dependency].get(&requested))
                    {
                        namespaces.insert(local, namespace.clone());
                        continue;
                    }
                    // Registry packages are loaded through CommonJS's
                    // `module.exports`. With synthetic-default-import
                    // semantics, a package that only declares named
                    // exports exposes that whole object as its default.
                    if is_external_default && !dependency_exports.contains_key("default") {
                        if let Some(nested) = external_nested_namespaces.get(specifier) {
                            nested_namespaces.insert(
                                local.clone(),
                                resolve_nested_namespaces(nested, dependency_exports),
                            );
                        }
                        namespaces.insert(local, dependency_exports.clone());
                        continue;
                    }
                    // The external-package equivalent of the local-module
                    // check just above: `requested` doesn't name a real
                    // function/class/interface at all here, it's this
                    // package's own re-export of a self-referential
                    // namespace alias for its whole export table (real
                    // example: zod's own `export { z, z as default };`,
                    // where `z` is bound purely by an `import * as z`
                    // elsewhere in zod's own `.d.ts`) -- see
                    // `thaw_bridge::self_referential_namespace_aliases`'s
                    // own doc comment for why this can't just be another
                    // entry in `dependency_exports` the way an ordinary
                    // function/class name is. `import { z } from "zod"`
                    // then resolves exactly like `import * as z from
                    // "zod"` already does: the whole package's own export
                    // table, not a single symbol.
                    if !modules[index].dependencies.contains_key(specifier)
                        // A concrete export for `requested` (e.g. a
                        // synthetic `default` value for a typeless package
                        // -- `mustache`) wins over binding the whole
                        // (possibly empty) export table as a namespace.
                        && !dependency_exports.contains_key(&requested)
                        && external_namespace_aliases
                            .get(specifier)
                            .is_some_and(|aliases| aliases.contains(&requested))
                    {
                        if let Some(nested) = external_nested_namespaces.get(specifier) {
                            nested_namespaces.insert(
                                local.clone(),
                                resolve_nested_namespaces(nested, dependency_exports),
                            );
                        }
                        namespaces.insert(local, dependency_exports.clone());
                        continue;
                    }
                    let target = dependency_exports.get(&requested).ok_or_else(|| {
                        if modules[index]
                            .dependencies
                            .get(specifier)
                            .is_some_and(|dependency| {
                                ambiguous_exports[*dependency].contains(&requested)
                            })
                        {
                            return format!(
                                "{}: `{specifier}` has an ambiguous star export named `{requested}`",
                                module_location(&modules[index], specifier)
                            );
                        }
                        format!(
                            "{}: `{specifier}` has no export named `{requested}`",
                            module_location(&modules[index], specifier)
                        )
                    })?;
                    names.insert(local.clone(), target.clone());
                    // An alias of a live class value (`import EE from 'events'`) names no class, so
                    // `instanceof` reads the value itself.
                    if !modules[index].dependencies.contains_key(specifier)
                        && !(target.starts_with("__thaw_value_") && local != requested)
                    {
                        external_bindings.insert(local.clone());
                    }
                    // A named export that is *also* a namespace merged
                    // onto its own binding (real example: marked's
                    // exported `marked` function, merged with
                    // `declare namespace marked { var parse; let use;
                    // }`) must resolve `.member` accesses through the
                    // package's own export table as well as being
                    // directly callable -- unlike a pure namespace
                    // import, it stays in `names` above. The member
                    // table is keyed by the renamed `target` too,
                    // because `RenameReferences` renames the member's
                    // object identifier before resolving the access.
                    if let Some(members) = external_nested_namespaces
                        .get(specifier)
                        .and_then(|nested| nested.get(&requested))
                    {
                        let resolved = members
                            .iter()
                            .map(|(member, member_target)| {
                                let resolved_target = dependency_exports
                                    .get(member_target)
                                    .cloned()
                                    .unwrap_or_else(|| member_target.clone());
                                (member.clone(), resolved_target)
                            })
                            .collect::<HashMap<_, _>>();
                        namespaces.insert(target.clone(), resolved.clone());
                        namespaces.entry(local.clone()).or_insert(resolved);
                    }
                    if is_external_default {
                        if let Some(nested) = external_nested_namespaces.get(specifier) {
                            let resolved = resolve_nested_namespaces(nested, dependency_exports);
                            nested_namespaces.insert(local.clone(), resolved.clone());
                            nested_namespaces.insert(target.clone(), resolved);
                        }
                        namespaces.insert(local, dependency_exports.clone());
                        namespaces.insert(target.clone(), dependency_exports.clone());
                    }
                }
            }
        }

        // Local paths use resolved module indices; registry packages use the
        // separately generated initializer indices supplied by the build.
        // Leave import() calls intact through identifier/export resolution.
        // A cycle may point to a module whose re-export table is finalized
        // later; the postpass below rewrites calls after all tables exist.
        let dynamic_import_exports: HashMap<String, usize> = HashMap::new();

        let mut public = HashMap::new();
        let mut public_namespaces = HashMap::new();
        let mut explicit_exports = HashSet::new();
        let mut ambiguous = HashSet::new();
        let mut items = Vec::new();
        for item in modules[index].module.body.clone() {
            match item {
                ModuleItem::Stmt(mut statement) => {
                    statement.visit_mut_with(&mut RenameReferences {
                        names: &names,
                        namespaces: &namespaces,
                        nested_namespaces: &nested_namespaces,
                        dynamic_imports: &dynamic_import_exports,
                        external_bindings: &external_bindings,
                        bare_namespaces: &bare_namespaces,
                        import_meta_url: &import_meta_url,
                        import_meta_main: is_entry,
                        module_path: &modules[index].path,
                        external_resolutions,
                        shadowed: HashSet::new(),
                        function_depth: 0,
                    });
                    items.push(ModuleItem::Stmt(statement));
                }
                ModuleItem::ModuleDecl(ModuleDecl::Import(_)) => {}
                ModuleItem::ModuleDecl(ModuleDecl::ExportDecl(mut export)) => {
                    let originals = declaration_names(&export.decl);
                    export.decl.visit_mut_with(&mut RenameReferences {
                        names: &names,
                        namespaces: &namespaces,
                        nested_namespaces: &nested_namespaces,
                        dynamic_imports: &dynamic_import_exports,
                        external_bindings: &external_bindings,
                        bare_namespaces: &bare_namespaces,
                        import_meta_url: &import_meta_url,
                        import_meta_main: is_entry,
                        module_path: &modules[index].path,
                        external_resolutions,
                        shadowed: HashSet::new(),
                        function_depth: 0,
                    });
                    for original in originals {
                        public.insert(original.clone(), names[&original].clone());
                        explicit_exports.insert(original.clone());
                        ambiguous.remove(&original);
                    }
                    items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(export.decl)));
                }
                ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(export)) => {
                    let export_type_only = export.type_only;
                    let source_exports = if let Some(source) = &export.src {
                        let specifier = source.value.as_str().ok_or("invalid re-export")?;
                        Some(
                            modules[index]
                                .dependencies
                                .get(specifier)
                                .map(|dependency| &exports[*dependency])
                                .or_else(|| external_exports.get(specifier))
                                .ok_or_else(|| format!("unresolved re-export `{specifier}`"))?,
                        )
                    } else {
                        None
                    };
                    for specifier in export.specifiers {
                        match specifier {
                            thaw_parser::ast::ExportSpecifier::Named(named) => {
                                let named_type_only = named.is_type_only;
                                let original = export_name(&named.orig)?;
                                let exported = named
                                    .exported
                                    .as_ref()
                                    .map(export_name)
                                    .transpose()?
                                    .unwrap_or_else(|| original.clone());
                                if export_type_only || named_type_only {
                                    type_only_export_names[index].insert(exported.clone());
                                }
                                if source_exports.is_none() {
                                    if let Some(namespace) = namespaces.get(&original) {
                                        public_namespaces.insert(exported, namespace.clone());
                                        continue;
                                    }
                                } else if let Some(exports_table) = source_exports {
                                    // The re-export equivalent of the
                                    // named-import check in this same
                                    // function's `Import` handling above --
                                    // `export { z } from "zod";` re-
                                    // exporting a self-referential
                                    // namespace alias (see
                                    // `thaw_bridge::self_referential_
                                    // namespace_aliases`'s own doc
                                    // comment), not a real function/class
                                    // name `exports_table` would have.
                                    let external_specifier = export
                                        .src
                                        .as_ref()
                                        .and_then(|source| source.value.as_str());
                                    if let Some(specifier) = external_specifier {
                                        if !modules[index].dependencies.contains_key(specifier)
                                            && external_namespace_aliases
                                                .get(specifier)
                                                .is_some_and(|aliases| aliases.contains(&original))
                                        {
                                            public_namespaces
                                                .insert(exported, exports_table.clone());
                                            continue;
                                        }
                                    }
                                }
                                let target = source_exports
                                    .map(|source| source.get(&original))
                                    .unwrap_or_else(|| names.get(&original))
                                    .ok_or_else(|| {
                                        if let Some(source) = &export.src {
                                            if let Some(specifier) = source.value.as_str() {
                                                if modules[index]
                                                    .dependencies
                                                    .get(specifier)
                                                    .is_some_and(|dependency| {
                                                        ambiguous_exports[*dependency]
                                                            .contains(&original)
                                                    })
                                                {
                                                    return format!(
                                                        "cannot re-export ambiguous star export `{original}` from `{specifier}`"
                                                    );
                                                }
                                            }
                                        }
                                        format!("cannot export unknown name `{original}`")
                                    })?;
                                explicit_exports.insert(exported.clone());
                                ambiguous.remove(&exported);
                                public.insert(exported, target.clone());
                            }
                            thaw_parser::ast::ExportSpecifier::Namespace(namespace) => {
                                let exported = export_name(&namespace.name)?;
                                let source = source_exports.ok_or_else(|| {
                                    "namespace exports require a source module".to_string()
                                })?;
                                explicit_exports.insert(exported.clone());
                                public_namespaces.insert(exported, source.clone());
                            }
                            thaw_parser::ast::ExportSpecifier::Default(default) => {
                                let exported = default.exported.sym.to_string();
                                let source = source_exports.ok_or_else(|| {
                                    "default re-exports require a source module".to_string()
                                })?;
                                let target = source.get("default").ok_or_else(|| {
                                    "re-export source has no default export".to_string()
                                })?;
                                explicit_exports.insert(exported.clone());
                                public.insert(exported, target.clone());
                            }
                        }
                    }
                }
                ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(mut export)) => {
                    match &mut export.decl {
                        thaw_parser::ast::DefaultDecl::Fn(function) => {
                            function.function.visit_mut_with(&mut RenameReferences {
                                names: &names,
                                namespaces: &namespaces,
                                nested_namespaces: &nested_namespaces,
                                dynamic_imports: &dynamic_import_exports,
                                external_bindings: &external_bindings,
                                bare_namespaces: &bare_namespaces,
                                import_meta_url: &import_meta_url,
                                import_meta_main: is_entry,
                                module_path: &modules[index].path,
                                external_resolutions,
                                shadowed: HashSet::new(),
                                function_depth: 0,
                            });
                            let mut ident = function.ident.take().unwrap_or_else(|| {
                                thaw_parser::ast::Ident::new_no_ctxt(
                                    format!("__thawmod{index}_default").into(),
                                    function.function.span,
                                )
                            });
                            if let Some(replacement) = names.get(ident.sym.as_ref()) {
                                ident.sym = replacement.clone().into();
                            }
                            public.insert("default".to_string(), ident.sym.to_string());
                            explicit_exports.insert("default".to_string());
                            items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(Decl::Fn(
                                thaw_parser::ast::FnDecl {
                                    ident,
                                    declare: false,
                                    function: function.function.clone(),
                                },
                            ))));
                        }
                        thaw_parser::ast::DefaultDecl::Class(class) => {
                            class.class.visit_mut_with(&mut RenameReferences {
                                names: &names,
                                namespaces: &namespaces,
                                nested_namespaces: &nested_namespaces,
                                dynamic_imports: &dynamic_import_exports,
                                external_bindings: &external_bindings,
                                bare_namespaces: &bare_namespaces,
                                import_meta_url: &import_meta_url,
                                import_meta_main: is_entry,
                                module_path: &modules[index].path,
                                external_resolutions,
                                shadowed: HashSet::new(),
                                function_depth: 0,
                            });
                            let mut ident = class.ident.take().unwrap_or_else(|| {
                                thaw_parser::ast::Ident::new_no_ctxt(
                                    format!("__thawmod{index}_default").into(),
                                    class.class.span,
                                )
                            });
                            if let Some(replacement) = names.get(ident.sym.as_ref()) {
                                ident.sym = replacement.clone().into();
                            }
                            public.insert("default".to_string(), ident.sym.to_string());
                            explicit_exports.insert("default".to_string());
                            items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(
                                Decl::Class(thaw_parser::ast::ClassDecl {
                                    ident,
                                    declare: false,
                                    class: class.class.clone(),
                                }),
                            )));
                        }
                        thaw_parser::ast::DefaultDecl::TsInterfaceDecl(interface) => {
                            let original = interface.id.sym.to_string();
                            interface.visit_mut_with(&mut RenameReferences {
                                names: &names,
                                namespaces: &namespaces,
                                nested_namespaces: &nested_namespaces,
                                dynamic_imports: &dynamic_import_exports,
                                external_bindings: &external_bindings,
                                bare_namespaces: &bare_namespaces,
                                import_meta_url: &import_meta_url,
                                import_meta_main: is_entry,
                                module_path: &modules[index].path,
                                external_resolutions,
                                shadowed: HashSet::new(),
                                function_depth: 0,
                            });
                            public.insert("default".to_string(), interface.id.sym.to_string());
                            type_only_export_names[index].insert("default".to_string());
                            explicit_exports.insert("default".to_string());
                            items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(
                                Decl::TsInterface(interface.clone()),
                            )));
                            let _ = original;
                        }
                    }
                }
                ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultExpr(mut export)) => {
                    if let Expr::Ident(ident) = export.expr.as_ref() {
                        let original = ident.sym.to_string();
                        if let Some(target) = names.get(&original) {
                            public.insert("default".to_string(), target.clone());
                            explicit_exports.insert("default".to_string());
                            continue;
                        }
                    }

                    export.expr.visit_mut_with(&mut RenameReferences {
                        names: &names,
                        namespaces: &namespaces,
                        nested_namespaces: &nested_namespaces,
                        dynamic_imports: &dynamic_import_exports,
                        external_bindings: &external_bindings,
                        bare_namespaces: &bare_namespaces,
                        import_meta_url: &import_meta_url,
                        import_meta_main: is_entry,
                        module_path: &modules[index].path,
                        external_resolutions,
                        shadowed: HashSet::new(),
                        function_depth: 0,
                    });
                    let symbol = format!("__thawmod{index}_default_value");
                    let ident =
                        thaw_parser::ast::Ident::new_no_ctxt(symbol.clone().into(), export.span);
                    items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Decl(Decl::Var(
                        Box::new(thaw_parser::ast::VarDecl {
                            span: export.span,
                            ctxt: Default::default(),
                            kind: thaw_parser::ast::VarDeclKind::Const,
                            declare: false,
                            decls: vec![thaw_parser::ast::VarDeclarator {
                                span: export.span,
                                name: thaw_parser::ast::Pat::Ident(ident.into()),
                                init: Some(export.expr),
                                definite: false,
                            }],
                        }),
                    ))));
                    public.insert("default".to_string(), symbol);
                    explicit_exports.insert("default".to_string());
                }
                ModuleItem::ModuleDecl(ModuleDecl::ExportAll(export)) => {
                    let specifier = export.src.value.as_str().ok_or("invalid export-all")?;
                    let dependency_ambiguous = modules[index]
                        .dependencies
                        .get(specifier)
                        .map(|dependency| &ambiguous_exports[*dependency]);
                    let dependency_exports = modules[index]
                        .dependencies
                        .get(specifier)
                        .map(|dependency| &exports[*dependency])
                        .or_else(|| external_exports.get(specifier))
                        .ok_or_else(|| format!("unresolved export-all `{specifier}`"))?;
                    for (name, target) in dependency_exports {
                        if name == "default"
                            || name == BARE_NAMESPACE_EXPORT
                            || explicit_exports.contains(name)
                        {
                            continue;
                        }
                        if let Some(existing) = public.get(name) {
                            if existing != target {
                                public.remove(name);
                                ambiguous.insert(name.clone());
                            }
                        } else if !ambiguous.contains(name) {
                            public.insert(name.clone(), target.clone());
                            if export.type_only {
                                type_only_export_names[index].insert(name.clone());
                            }
                        }
                    }
                    if let Some(dependency_ambiguous) = dependency_ambiguous {
                        for name in dependency_ambiguous {
                            if !explicit_exports.contains(name) {
                                public.remove(name);
                                ambiguous.insert(name.clone());
                            }
                        }
                    }
                }
                ModuleItem::ModuleDecl(_) => {
                    return Err("unsupported TypeScript module declaration".to_string())
                }
            }
        }
        exports[index] = public;
        namespace_exports[index] = public_namespaces;
        ambiguous_exports[index] = ambiguous;
        // The marker survives HIR normalization and identifies the owner of
        // each source-ordered initialization step. A module reached only for
        // types retains its declarations without startup effects; if a
        // compiled function later imports it as a value, the guard can still
        // initialize it. Dynamic-only groups run on first import.
        let mut static_dependencies = modules[index]
            .static_dependencies
            .iter()
            .copied()
            .collect::<Vec<_>>();
        for (specifier, _, is_static) in &modules[index].specifiers {
            if *is_static {
                if let Some(external) = external_module_indices.get(specifier) {
                    static_dependencies.push(*external);
                }
            }
        }
        static_dependencies.sort_unstable();
        static_dependencies.dedup();
        let marker = format!(
            "__thaw_internal_module:{}:{}:{}:{}",
            index,
            usize::from(eager_reachable.contains(&index)),
            1,
            static_dependencies
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        bundled_items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Expr(
            thaw_parser::ast::ExprStmt {
                span: Default::default(),
                expr: Box::new(Expr::Lit(thaw_parser::ast::Lit::Str(
                    thaw_parser::ast::Str {
                        span: Default::default(),
                        value: marker.into(),
                        raw: None,
                    },
                ))),
            },
        )));
        // Declare each bare-used namespace object before the module's own statements. Keys are
        // sorted so the emitted declaration is deterministic.
        let mut bare_declarations = String::new();
        for local in bare_namespaces.used.borrow().iter() {
            let Some(exports) = namespaces.get(local) else {
                continue;
            };
            // A thaw-js builtin's own module value is the namespace: one handle, no per-export list.
            if let Some(handle) = exports.get(BARE_NAMESPACE_EXPORT) {
                bare_declarations.push_str(&format!(
                    "const {} = {handle};\n",
                    bare_namespaces.targets[local]
                ));
                continue;
            }
            // Type-only exports (`__thaw_type_*`) name no value, as in the namespace getters.
            let mut fields: Vec<(&String, &String)> = exports
                .iter()
                .filter(|(_, target)| !target.starts_with("__thaw_type_"))
                .collect();
            fields.sort();
            let body = fields
                .iter()
                .map(|(name, target)| {
                    format!(
                        "{}: {target}",
                        serde_json::to_string(name).expect("a string key")
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            bare_declarations.push_str(&format!(
                "const {} = {{ {body} }};\n",
                bare_namespaces.targets[local]
            ));
        }
        if !bare_declarations.is_empty() {
            let mut declared = thaw_parser::parse_typescript(&bare_declarations)?.body;
            declared.append(&mut items);
            items = declared;
        }
        let start = bundled_items.len();
        bundled_items.extend(items);
        module_ranges.push((index, start, bundled_items.len()));
    }

    for (index, start, end) in module_ranges {
        let mut targets = modules[index].dependencies.clone();
        for (specifier, external) in external_module_indices {
            if external_exports.contains_key(specifier) {
                targets.insert(specifier.clone(), *external);
            }
        }
        let empty_names = HashMap::new();
        let empty_namespaces = HashMap::new();
        let empty_nested = HashMap::new();
        let empty_external = HashSet::new();
        let empty_bare = BareNamespaces::default();
        let mut rewriter = RenameReferences {
            names: &empty_names,
            namespaces: &empty_namespaces,
            nested_namespaces: &empty_nested,
            dynamic_imports: &targets,
            external_bindings: &empty_external,
            bare_namespaces: &empty_bare,
            import_meta_url: "",
            import_meta_main: index == entry_index,
            module_path: &modules[index].path,
            external_resolutions,
            shadowed: HashSet::new(),
            function_depth: 0,
        };
        for item in &mut bundled_items[start..end] {
            item.visit_mut_with(&mut rewriter);
        }
    }

    for helper in modules
        .iter()
        .filter_map(|module| module.created_require_helper.as_ref())
    {
        let helper_source = format!(
            "function {helper}(callable: JsValue, specifier: string): JsValue {{ return callDynamicValueHandle(callable, JSON.parse(JSON.stringify([specifier]))); }}"
        );
        let (helper_module, _) = thaw_parser::parse_typescript_with_shared_source_map_named(
            &helper_source,
            thaw_parser::common::FileName::Custom(
                "generated created-require result helper.ts".into(),
            ),
        )?;
        bundled_items.extend(helper_module.body);
    }

    // Allocate namespace objects once during startup. Without their own
    // boundary these declarations would become part of the last (possibly
    // dynamic-only) module's initializer, leaving another import's namespace
    // uninitialized. Promise continuations run after startup initialization.
    let namespace_group = modules.len();
    bundled_items.extend(
        thaw_parser::parse_typescript_with_shared_source_map_named(
            &format!("function __thaw_lazy_module_{namespace_group}(): void {{}}"),
            thaw_parser::common::FileName::Custom("generated namespace initializer.ts".into()),
        )?
        .0
        .body,
    );
    bundled_items.push(ModuleItem::Stmt(thaw_parser::ast::Stmt::Expr(
        thaw_parser::ast::ExprStmt {
            span: Default::default(),
            expr: Box::new(Expr::Lit(thaw_parser::ast::Lit::Str(
                thaw_parser::ast::Str {
                    span: Default::default(),
                    value: format!("__thaw_internal_module:{namespace_group}:1:1:").into(),
                    raw: None,
                },
            ))),
        },
    )));
    // A namespace object is only needed where something actually refers to it
    // (today: a dynamic `import()` target). Generating one for every module made
    // the external ones expose call-only typed externs as property values,
    // which the HIR rejects as "needs a monomorphic native implementation".
    struct NamespaceReferences(HashSet<usize>);
    impl Visit for NamespaceReferences {
        fn visit_ident(&mut self, ident: &Ident) {
            if let Some(index) = ident
                .sym
                .strip_prefix("__thaw_namespace_")
                .and_then(|index| index.parse::<usize>().ok())
            {
                self.0.insert(index);
            }
        }
    }
    let mut referenced = NamespaceReferences(HashSet::new());
    for item in &bundled_items {
        item.visit_with(&mut referenced);
    }
    let referenced_namespaces = referenced.0;
    // Each property reads the export's current binding, preserving live
    // namespace values across repeated imports.
    for index in 0..modules.len() {
        let mut getters = exports[index]
            .iter()
            .filter(|(name, target)| {
                !type_only_export_names[index].contains(*name)
                    && !type_only_targets.contains(*target)
                    && !target.starts_with("__thaw_type_")
            })
            .map(|(name, target)| {
                let key = serde_json::to_string(name).map_err(|error| error.to_string())?;
                Ok(format!("get {key}() {{ return {target}; }}"))
            })
            .collect::<Result<Vec<_>, String>>()?;
        for (name, members) in &namespace_exports[index] {
            let key = serde_json::to_string(name).map_err(|error| error.to_string())?;
            let mut member_getters = members
                .iter()
                .filter(|(_, target)| {
                    !type_only_targets.contains(*target) && !target.starts_with("__thaw_type_")
                })
                .map(|(member, target)| {
                    let member =
                        serde_json::to_string(member).map_err(|error| error.to_string())?;
                    Ok(format!("get {member}() {{ return {target}; }}"))
                })
                .collect::<Result<Vec<_>, String>>()?;
            member_getters.sort();
            getters.push(format!("{key}: {{{}}}", member_getters.join(",")));
        }
        getters.sort();
        let snippet = if referenced_namespaces.contains(&index) {
            format!(
                "function __thaw_lazy_module_{index}(): void {{}}\nconst __thaw_namespace_{index} = {{{}}};",
                getters.join(",")
            )
        } else {
            format!("function __thaw_lazy_module_{index}(): void {{}}")
        };
        let generated = thaw_parser::parse_typescript_with_shared_source_map_named(
            &snippet,
            thaw_parser::common::FileName::Custom("generated namespace object.ts".into()),
        )?
        .0;
        bundled_items.extend(generated.body);
    }
    for (specifier, index) in external_module_indices {
        if !referenced_namespaces.contains(index) {
            continue;
        }
        let Some(export_map) = external_exports.get(specifier) else {
            continue;
        };
        let mut getters = export_map
            .iter()
            .filter(|(name, target)| {
                name.as_str() != BARE_NAMESPACE_EXPORT && !target.starts_with("__thaw_type_")
            })
            .map(|(name, target)| {
                let key = serde_json::to_string(name).map_err(|error| error.to_string())?;
                Ok(format!("get {key}() {{ return {target}; }}"))
            })
            .collect::<Result<Vec<_>, String>>()?;
        getters.sort();
        let generated = thaw_parser::parse_typescript_with_shared_source_map_named(
            &format!(
                "const __thaw_namespace_{index} = {{{}}};",
                getters.join(",")
            ),
            thaw_parser::common::FileName::Custom("generated external namespace object.ts".into()),
        )?
        .0;
        bundled_items.extend(generated.body);
    }

    // `__thawWorkerBoot(id)`: a worker thread of a separate worker file initialises that file's module.
    if let Some(plan) = native_workers().filter(|plan| !plan.worker_files.is_empty()) {
        let mut boot = String::from("function __thawWorkerBoot(id: number): void {\n");
        for (position, file) in plan.worker_files.iter().enumerate() {
            let index = modules
                .iter()
                .position(|module| module.path == *file)
                .ok_or_else(|| {
                    format!(
                        "worker file `{}` is not part of the module graph",
                        file.display()
                    )
                })?;
            boot.push_str(&format!(
                "  if (id === {}) {{ __thaw_lazy_module_{index}(); }}\n",
                position + 1
            ));
        }
        boot.push_str("}\n");
        let generated = thaw_parser::parse_typescript_with_shared_source_map_named(
            &boot,
            thaw_parser::common::FileName::Custom("generated worker boot.ts".into()),
        )?
        .0;
        bundled_items.extend(generated.body);
    }

    Ok(Module {
        span: modules[entry_index].module.span,
        body: bundled_items,
        shebang: None,
    })
}
