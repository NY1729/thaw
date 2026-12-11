// Native `Intl.NumberFormat`: a `new Intl.NumberFormat(locale?, { literal options })` becomes a use of a
// generated class whose `format` and `formatToParts` call the thaw-intl number primitives with the locale
// and options baked in as literals (the same path `toLocaleString` takes), so the program needs no engine.
// Anything outside that shape (a non-literal locale or option value, a spread, `Intl` shadowed) is left
// untouched and keeps routing to the engine; an option or member the native path does not know is then a
// lowering error of the generated class, which also falls back to the engine rather than formatting wrongly.
// ponytail: `Intl` shadowed by a local binding is not detected here; the HIR rejects that site later.
/// The generated classes still to be placed at the top of the module.
struct NativeNumberFormats {
    classes: Vec<ModuleItem>,
}

impl NativeNumberFormats {
    fn plain_text(text: &str) -> bool {
        text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
    }

    /// `("locale-literal-or-undefined", "{ key: literal, ... }")` as source text; `None` if not literal.
    fn arguments(args: &[swc_ecma_ast::ExprOrSpread]) -> Option<(String, String)> {
        if args.len() > 2 || args.iter().any(|argument| argument.spread.is_some()) {
            return None;
        }
        let locale = match args.first().map(|argument| argument.expr.as_ref()) {
            None => "undefined".to_string(),
            Some(Expr::Ident(name)) if name.sym == *"undefined" => "undefined".to_string(),
            Some(Expr::Lit(Lit::Str(text))) => {
                let text = text.value.to_string_lossy().into_owned();
                if !Self::plain_text(&text) {
                    return None;
                }
                format!("\"{text}\"")
            }
            Some(_) => return None,
        };
        let mut options = Vec::new();
        match args.get(1).map(|argument| argument.expr.as_ref()) {
            None => {}
            Some(Expr::Object(literal)) => {
                for property in &literal.props {
                    let PropOrSpread::Prop(property) = property else { return None };
                    let Prop::KeyValue(KeyValueProp { key, value }) = property.as_ref() else { return None };
                    let key = match key {
                        PropName::Ident(name) => name.sym.to_string(),
                        PropName::Str(name) => name.value.to_string_lossy().into_owned(),
                        _ => return None,
                    };
                    if !Self::plain_text(&key) {
                        return None;
                    }
                    let value = match value.as_ref() {
                        Expr::Lit(Lit::Str(text)) => {
                            let text = text.value.to_string_lossy().into_owned();
                            if !Self::plain_text(&text) {
                                return None;
                            }
                            format!("\"{text}\"")
                        }
                        Expr::Lit(Lit::Num(number)) => format!("{}", number.value),
                        Expr::Lit(Lit::Bool(flag)) => flag.value.to_string(),
                        _ => return None,
                    };
                    options.push(format!("\"{key}\": {value}"));
                }
            }
            Some(_) => return None,
        }
        Some((locale, format!("{{ {} }}", options.join(", "))))
    }
}

impl swc_ecma_visit::VisitMut for NativeNumberFormats {
    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        expr.visit_mut_children_with(self);
        let Expr::New(new) = expr else { return };
        let Expr::Member(member) = new.callee.as_ref() else { return };
        let (Expr::Ident(namespace), MemberProp::Ident(class)) = (member.obj.as_ref(), &member.prop) else {
            return;
        };
        if namespace.sym != *"Intl" || class.sym != *"NumberFormat" {
            return;
        }
        let Some((locale, options)) = Self::arguments(new.args.as_deref().unwrap_or(&[])) else { return };
        let name = format!("__ThawNumberFormat_{}", self.classes.len());
        let source = format!(
            "class {name} {{
               format(x: number): string {{ return x.toLocaleString({locale}, {options}); }}
               formatToParts(x: number): {{ type: string; value: string }}[] {{
                 const out: {{ type: string; value: string }}[] = [];
                 for (const record of x.__thawNumberParts({locale}, {options}).split(\"\\u001e\")) {{
                   const at = record.indexOf(\"\\u001f\");
                   if (at > 0) out.push({{ type: record.slice(0, at), value: record.slice(at + 1) }});
                 }}
                 return out;
               }}
             }}"
        );
        self.classes.extend(capture_snippet_module(&source).body);
        *expr = capture_snippet_expr(&format!("new {name}()"));
    }
}

fn native_number_formats(module: &Module) -> Module {
    let mut module = module.clone();
    if !NATIVE_NUMBER_FORMAT.with(Cell::get) {
        return module;
    }
    let mut pass = NativeNumberFormats { classes: Vec::new() };
    module.visit_mut_with(&mut pass);
    if !pass.classes.is_empty() {
        NATIVE_NUMBER_FORMAT_USED.with(|used| used.set(true));
        pass.classes.append(&mut module.body);
        module.body = pass.classes;
    }
    module
}
