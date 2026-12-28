//! `--engine=v8`: a callback handed to an npm package, and using nothing of the compiled program, runs as
//! JavaScript in V8 instead of being compiled. The package already runs there, so the calls between the two no
//! longer cross into compiled code.
//!
//! The callbacks move into a temporary registry package and the source refers to them there. Only the entry file is
//! rewritten. A callback qualifies when it is an arrow or `function` written directly as an argument of a call on a
//! value of an npm package, and refers only to its own names, [`GLOBALS`], and top-level literal `const`s.
//! Everything else (`console`, `this`, outer variables, imports, `process`) stays compiled.
//! ponytail: captured variables need one cell both sides see; add that before widening past literals.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use swc_common::{sync::Lrc, Mark, SourceMap, Spanned as _, DUMMY_SP};
use swc_ecma_ast::*;
use swc_ecma_codegen::{text_writer::JsWriter, Config, Emitter};
use swc_ecma_visit::{Visit, VisitWith};

/// The name the rewritten source imports the callbacks under.
const BINDING: &str = "__thawV8Callbacks";

/// Built-ins that behave the same in V8 and in compiled code. Not `console`: its formatting differs.
const GLOBALS: &[&str] = &[
    "Array",
    "BigInt",
    "Boolean",
    "Date",
    "Error",
    "Infinity",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Promise",
    "RangeError",
    "RegExp",
    "Set",
    "String",
    "Symbol",
    "TypeError",
    "WeakMap",
    "WeakSet",
    "decodeURIComponent",
    "encodeURIComponent",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "undefined",
];

/// Removes the temporary package when the build is done.
pub(crate) struct PackageDir(PathBuf);

impl Drop for PackageDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The rewritten source and its package, or `None` when nothing qualifies.
pub(crate) fn prepare(source: &str, registry_dir: &Path) -> Option<(String, PackageDir)> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!(
        "thaw-v8-callbacks-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let (rewritten, bundle, count) = rewrite(source, &name, |package| {
        thaw_registry::resolve(registry_dir, package).is_ok_and(|p| {
            p.bundle_js.is_some() && p.native_lib.is_none() && p.native_addon.is_none()
        })
    })?;
    let dir = PackageDir(registry_dir.join(&name));
    std::fs::create_dir_all(&dir.0).ok()?;
    std::fs::write(dir.0.join("bundle.js"), bundle).ok()?;
    std::fs::write(
        dir.0.join("package.d.ts"),
        "export declare const handlers: any;\n",
    )
    .ok()?;
    std::fs::write(dir.0.join("version.txt"), "0.0.0").ok()?;
    eprintln!("thaw: --engine=v8: {count} callback(s) run as JavaScript");
    Some((rewritten, dir))
}

/// `(source, bundle, callbacks moved)`. `runs_as_javascript` says whether a package's functions run in V8.
fn rewrite(
    source: &str,
    name: &str,
    runs_as_javascript: impl Fn(&str) -> bool,
) -> Option<(String, String, usize)> {
    let (module, map) = thaw_parser::parse_typescript_with_source_map(source).ok()?;
    swc_common::GLOBALS.set(&swc_common::Globals::new(), || {
        let (unresolved, top) = (Mark::new(), Mark::new());
        let mut program = Program::Module(module);
        swc_ecma_transforms_base::resolver(unresolved, top, true).process(&mut program);
        let Program::Module(module) = program else { return None };

        let mut foreign = HashSet::new();
        let mut constants = HashMap::new();
        for item in &module.body {
            match item {
                ModuleItem::ModuleDecl(ModuleDecl::Import(import)) if !import.type_only => {
                    let from = import.src.value.to_string_lossy();
                    if from.starts_with(['.', '/']) || from.starts_with("node:") || !runs_as_javascript(&from) {
                        continue;
                    }
                    foreign.extend(import.specifiers.iter().map(|s| s.local().to_id()));
                }
                ModuleItem::Stmt(Stmt::Decl(Decl::Var(var))) if var.kind == VarDeclKind::Const => {
                    for declarator in &var.decls {
                        let (Pat::Ident(binding), Some(init)) = (&declarator.name, &declarator.init) else {
                            continue;
                        };
                        match &**init {
                            Expr::Lit(Lit::Str(_) | Lit::Num(_) | Lit::Bool(_) | Lit::Null(_)) => {
                                constants.insert(binding.to_id(), init.clone());
                            }
                            Expr::New(new) if root(&new.callee).is_some_and(|id| foreign.contains(&id)) => {
                                foreign.insert(binding.to_id());
                            }
                            Expr::Call(_) if root(init).is_some_and(|id| foreign.contains(&id)) => {
                                foreign.insert(binding.to_id());
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }

        let mut calls = Calls { foreign: &foreign, constants: &constants, unresolved, found: Vec::new() };
        module.visit_with(&mut calls);
        if calls.found.is_empty() {
            return None;
        }

        let mut used = HashMap::new();
        let mut handlers = String::new();
        for (index, found) in calls.found.iter().enumerate() {
            handlers.push_str(&format!("h{index}: {},\n", found.javascript));
            used.extend(found.constants.iter().cloned());
        }
        let constants: String =
            used.iter().map(|(name, value): (&String, &String)| format!("const {name} = {value};\n")).collect();
        // the registry bundle form
        let bundle = format!(
            "module.exports = (function () {{\nvar __thaw_bundle_entry_key = \"{name}\"; \
             var __thaw_bundle_require_maps = {{ \"{name}\": {{}} }};\n\
             var __thaw_bundle_factories = {{ \"{name}\": function (module) {{\n{constants}\
             module.exports = {{ handlers: {{\n{handlers}}} }};\n}} }};\n\
             var module = {{ exports: {{}} }}; __thaw_bundle_factories[\"{name}\"](module); return module.exports;\n}})();\n"
        );

        let offset = |position| map.lookup_byte_offset(position).pos.0 as usize;
        let mut rewritten = source.to_string();
        for (index, found) in calls.found.iter().enumerate().rev() {
            let (start, end) = (offset(found.span.lo), offset(found.span.hi));
            // keep the line numbers of what follows
            let lines = "\n".repeat(source[start..end].matches('\n').count());
            rewritten.replace_range(start..end, &format!("{BINDING}.h{index}{lines}"));
        }
        // on the first line, for the same reason
        let import = format!("import {{ handlers as {BINDING} }} from \"{name}\"; ");
        Some((import + &rewritten, bundle, calls.found.len()))
    })
}

/// The binding a callee or initializer chain starts from: `app` of `app.route("/").get`, `Hono` of `new Hono()`.
fn root(expr: &Expr) -> Option<Id> {
    match expr {
        Expr::Ident(ident) => Some(ident.to_id()),
        Expr::Member(member) => root(&member.obj),
        Expr::Call(call) => root(call.callee.as_expr()?),
        Expr::New(new) => root(&new.callee),
        Expr::Paren(paren) => root(&paren.expr),
        _ => None,
    }
}

struct Found {
    span: swc_common::Span,
    javascript: String,
    constants: Vec<(String, String)>,
}

struct Calls<'a> {
    foreign: &'a HashSet<Id>,
    constants: &'a HashMap<Id, Box<Expr>>,
    unresolved: Mark,
    found: Vec<Found>,
}

impl Visit for Calls<'_> {
    fn visit_call_expr(&mut self, call: &CallExpr) {
        call.callee.visit_with(self);
        let ours = call
            .callee
            .as_expr()
            .and_then(|callee| root(callee))
            .is_some_and(|id| self.foreign.contains(&id));
        for argument in &call.args {
            if ours
                && argument.spread.is_none()
                && matches!(*argument.expr, Expr::Arrow(_) | Expr::Fn(_))
            {
                if let Some(found) = self.qualify(&argument.expr) {
                    self.found.push(found);
                    continue;
                }
            }
            argument.visit_with(self);
        }
    }
}

impl Calls<'_> {
    fn qualify(&self, callback: &Expr) -> Option<Found> {
        // types go first: a name used only as a type is not a reference
        let mut program = Program::Module(Module {
            span: DUMMY_SP,
            body: vec![ModuleItem::Stmt(Stmt::Expr(ExprStmt {
                span: DUMMY_SP,
                expr: Box::new(callback.clone()),
            }))],
            shebang: None,
        });
        swc_ecma_transforms_typescript::strip(self.unresolved, Mark::new()).process(&mut program);
        let Program::Module(module) = program else {
            return None;
        };

        let mut names = Names::default();
        module.visit_with(&mut names);
        if names.refused {
            return None;
        }
        let mut constants = Vec::new();
        for id in names.used.difference(&names.declared) {
            if id.1.outer() == self.unresolved {
                if !GLOBALS.contains(&id.0.as_str()) {
                    return None;
                }
            } else {
                let value = self.constants.get(id)?;
                constants.push((id.0.to_string(), emit_expr(value.clone())?));
            }
        }
        let javascript = emit(&module)?;
        Some(Found {
            span: callback.span(),
            javascript: format!("({})", javascript.trim().trim_end_matches(';')),
            constants,
        })
    }
}

/// The names a callback declares and uses, and whether it has something that only compiled code gives its meaning.
#[derive(Default)]
struct Names {
    declared: HashSet<Id>,
    used: HashSet<Id>,
    refused: bool,
}

impl Visit for Names {
    fn visit_ident(&mut self, ident: &Ident) {
        self.used.insert(ident.to_id());
    }
    fn visit_binding_ident(&mut self, ident: &BindingIdent) {
        self.declared.insert(ident.to_id());
    }
    fn visit_fn_expr(&mut self, function: &FnExpr) {
        self.declared
            .extend(function.ident.iter().map(Ident::to_id));
        function.visit_children_with(self);
    }
    fn visit_fn_decl(&mut self, function: &FnDecl) {
        self.declared.insert(function.ident.to_id());
        function.visit_children_with(self);
    }
    fn visit_this_expr(&mut self, _: &ThisExpr) {
        self.refused = true;
    }
    fn visit_class(&mut self, _: &Class) {
        self.refused = true;
    }
    fn visit_meta_prop_expr(&mut self, _: &MetaPropExpr) {
        self.refused = true;
    }
    fn visit_callee(&mut self, callee: &Callee) {
        // `import()` and `super()`
        self.refused |= !matches!(callee, Callee::Expr(_));
        callee.visit_children_with(self);
    }
}

fn emit_expr(expr: Box<Expr>) -> Option<String> {
    let text = emit(&Module {
        span: DUMMY_SP,
        body: vec![ModuleItem::Stmt(Stmt::Expr(ExprStmt {
            span: DUMMY_SP,
            expr,
        }))],
        shebang: None,
    })?;
    Some(text.trim().trim_end_matches(';').to_string())
}

fn emit(module: &Module) -> Option<String> {
    let map: Lrc<SourceMap> = Default::default();
    let mut buffer = Vec::new();
    let writer = JsWriter::new(map.clone(), "\n", &mut buffer, None);
    Emitter {
        cfg: Config::default(),
        cm: map,
        comments: None,
        wr: writer,
    }
    .emit_module(module)
    .ok()?;
    String::from_utf8(buffer).ok()
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn only_self_contained_callbacks_of_package_calls_move() {
        let source = r#"import { Hono } from "hono";
import { local } from "./local";
const app = new Hono();
const GREETING: string = "hi";
let count = 0;
app.get("/", (c) => c.text(GREETING as string));
app.get("/a", async (c) => {
  const body = (await c.req.json()) as { a: number };
  return c.json({ total: body.a + Math.max(1, 2) });
});
app.get("/count", (c) => c.text(String(count++)));
app.get("/log", (c) => { console.log(1); return c.text("x"); });
local((x) => x);
[1].map((x) => x);
"#;
        let (rewritten, bundle, moved) = rewrite(source, "cb", |p| p == "hono").unwrap();
        assert_eq!(moved, 2);
        assert_eq!(rewritten.lines().count(), source.lines().count());
        assert!(rewritten.contains(r#"app.get("/", __thawV8Callbacks.h0);"#));
        assert!(rewritten.contains(r#"app.get("/a", __thawV8Callbacks.h1"#));
        assert!(
            rewritten.contains("count++")
                && rewritten.contains("console.log")
                && rewritten.contains("local((x)")
        );
        assert!(bundle.contains("const GREETING = \"hi\";"));
        assert!(!bundle.contains(" as ") && !bundle.contains(": number"));
        assert!(rewrite("const a = [1].map((x) => x);", "cb", |_| true).is_none());
    }
}
