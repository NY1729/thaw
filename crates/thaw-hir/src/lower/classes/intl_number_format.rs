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
    /// `const f = new Intl.NumberFormat(..)` bindings used only as `f.format` / `f.formatToParts`.
    bindings: HashSet<String>,
}

impl NativeNumberFormats {
    fn plain_text(text: &str) -> bool {
        text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
    }

    /// `("locale-literal-or-undefined", "{ key: literal, ... }")` as source text; `None` if not literal.
    fn arguments(args: &[swc_ecma_ast::ExprOrSpread]) -> Option<LiteralArguments> {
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
        let mut pairs: Vec<(String, OptionValue)> = Vec::new();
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
                    let (value, raw) = match value.as_ref() {
                        Expr::Lit(Lit::Str(text)) => {
                            let text = text.value.to_string_lossy().into_owned();
                            if !Self::plain_text(&text) {
                                return None;
                            }
                            (format!("\"{text}\""), OptionValue::Text(text))
                        }
                        Expr::Lit(Lit::Num(number)) => (format!("{}", number.value), OptionValue::Number(number.value)),
                        Expr::Lit(Lit::Bool(flag)) => (flag.value.to_string(), OptionValue::Flag(flag.value)),
                        _ => return None,
                    };
                    pairs.push((key.clone(), raw));
                    options.push(format!("\"{key}\": {value}"));
                }
            }
            Some(_) => return None,
        }
        Some((locale, format!("{{ {} }}", options.join(", ")), pairs))
    }
}

fn is_intl_number_format(expr: &Expr) -> bool {
    let Expr::New(new) = expr else { return false };
    let Expr::Member(member) = new.callee.as_ref() else { return false };
    matches!((member.obj.as_ref(), &member.prop),
        (Expr::Ident(namespace), MemberProp::Ident(class)) if namespace.sym == *"Intl" && class.sym == *"NumberFormat")
}

fn is_number_format_method(prop: &MemberProp) -> bool {
    matches!(prop, MemberProp::Ident(name) if name.sym == *"format" || name.sym == *"formatToParts" || name.sym == *"resolvedOptions")
}

/// Finds the `const f = new Intl.NumberFormat(..)` candidates and drops any whose name is used in another way
/// (passed on, typed `any`, `instanceof`, reassigned, `f.resolvedOptions()`...): such a formatter keeps the engine.
struct NumberFormatBindings {
    candidates: HashSet<String>,
    rejected: HashSet<String>,
}

impl Visit for NumberFormatBindings {
    fn visit_var_declarator(&mut self, declarator: &swc_ecma_ast::VarDeclarator) {
        if let (Pat::Ident(binding), Some(init)) = (&declarator.name, &declarator.init) {
            if binding.type_ann.is_none() && is_intl_number_format(init) {
                self.candidates.insert(binding.id.sym.to_string());
                init.visit_with(self);
                return;
            }
        }
        declarator.visit_children_with(self);
    }
    fn visit_member_expr(&mut self, member: &MemberExpr) {
        if let Expr::Ident(name) = member.obj.as_ref() {
            if is_number_format_method(&member.prop) {
                return;
            }
            self.rejected.insert(name.sym.to_string());
        }
        member.visit_children_with(self);
    }
    fn visit_ident(&mut self, ident: &swc_ecma_ast::Ident) {
        self.rejected.insert(ident.sym.to_string());
    }
    fn visit_binding_ident(&mut self, _: &swc_ecma_ast::BindingIdent) {}
}

impl NativeNumberFormats {
    fn rewrite(&mut self, expr: &mut Expr) {
        let Expr::New(new) = expr else { return };
        let Some((locale, options, pairs)) = Self::arguments(new.args.as_deref().unwrap_or(&[])) else { return };
        let resolved = resolved_options_source(&locale, &pairs)
            .map(|literal| format!("resolvedOptions(): {} {{ return {literal}; }}", resolved_options_type(&literal)))
            .unwrap_or_default();
        let name = format!("__ThawNumberFormat_{}", self.classes.len());
        let source = format!(
            "class {name} {{
               {resolved}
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

impl swc_ecma_visit::VisitMut for NativeNumberFormats {
    fn visit_mut_var_declarator(&mut self, declarator: &mut swc_ecma_ast::VarDeclarator) {
        declarator.visit_mut_children_with(self);
        if let (Pat::Ident(binding), Some(init)) = (&declarator.name, &mut declarator.init) {
            if self.bindings.contains(binding.id.sym.as_ref()) {
                self.rewrite(init);
            }
        }
    }
    fn visit_mut_expr(&mut self, expr: &mut Expr) {
        expr.visit_mut_children_with(self);
        // `Intl.NumberFormat.supportedLocalesOf(["en-US", ..])` over supported literal tags is the list itself
        if let Expr::Call(call) = expr {
            if let Some(tags) = supported_locales_of(call) {
                *expr = capture_snippet_expr(&format!("[{}]", tags.iter().map(|tag| format!("\"{tag}\"")).collect::<Vec<_>>().join(", ")));
                return;
            }
        }
        // `new Intl.NumberFormat(..).format(x)`
        if let Expr::Member(member) = expr {
            if is_intl_number_format(&member.obj) && is_number_format_method(&member.prop) {
                self.rewrite(&mut member.obj);
            }
        }
    }
}

/// Counts the `new Intl.NumberFormat(..)` expressions the rewrite left in place.
struct RemainingNumberFormats(usize);

impl Visit for RemainingNumberFormats {
    fn visit_expr(&mut self, expr: &Expr) {
        self.0 += usize::from(is_intl_number_format(expr));
        expr.visit_children_with(self);
    }
}

fn native_number_formats(module: &Module) -> Module {
    let original = module.clone();
    let mut module = module.clone();
    if !NATIVE_NUMBER_FORMAT.with(Cell::get) {
        return module;
    }
    let mut uses = NumberFormatBindings { candidates: HashSet::new(), rejected: HashSet::new() };
    module.visit_with(&mut uses);
    let bindings = uses.candidates.difference(&uses.rejected).cloned().collect();
    let mut pass = NativeNumberFormats { classes: Vec::new(), bindings };
    module.visit_mut_with(&mut pass);
    // all or nothing: a program that still has an engine `Intl.NumberFormat` beside a native one stays on the engine
    let mut remaining = RemainingNumberFormats(0);
    module.visit_with(&mut remaining);
    if remaining.0 > 0 {
        return original;
    }
    if !pass.classes.is_empty() {
        NATIVE_NUMBER_FORMAT_USED.with(|used| used.set(true));
        pass.classes.append(&mut module.body);
        module.body = pass.classes;
    }
    module
}

/// `(locale source, options source, the options as (name, value) pairs)`.
type LiteralArguments = (String, String, Vec<(String, OptionValue)>);

/// A literal option value of a native `new Intl.NumberFormat(..)`.
enum OptionValue {
    Text(String),
    Number(f64),
    Flag(bool),
}

/// Locales whose tag Node 22 resolves to itself with the `latn` numbering system.
const RESOLVED_OPTIONS_LOCALES: &[&str] = &[
    "en-US", "en-GB", "en-AU", "en-CA", "de-DE", "fr-FR", "es-ES", "it-IT", "pt-BR", "ja-JP", "ko-KR", "zh-CN",
    "nl-NL", "sv-SE", "pl-PL", "tr-TR",
];

/// The `resolvedOptions()` object of ECMA-402 for a literal locale and options, as an object-literal source, or
/// `None` where the spec algorithm is not mirrored here (the engine keeps the formatter): other locales, compact
/// notation with digit options, unit style, rounding options, invalid values.
fn resolved_options_source(locale: &str, pairs: &[(String, OptionValue)]) -> Option<String> {
    let locale = locale.trim_matches('"');
    if !RESOLVED_OPTIONS_LOCALES.contains(&locale) {
        return None;
    }
    let text = |key: &str| {
        pairs.iter().rev().find(|(name, _)| name == key).and_then(|(_, value)| match value {
            OptionValue::Text(text) => Some(text.as_str()),
            _ => None,
        })
    };
    let number = |key: &str| {
        pairs.iter().rev().find(|(name, _)| name == key).and_then(|(_, value)| match value {
            OptionValue::Number(number) => Some(*number),
            _ => None,
        })
    };
    const KNOWN: &[&str] = &[
        "style", "currency", "currencyDisplay", "minimumIntegerDigits", "minimumFractionDigits",
        "maximumFractionDigits", "minimumSignificantDigits", "maximumSignificantDigits", "useGrouping",
        "signDisplay", "notation", "compactDisplay", "unit", "unitDisplay",
    ];
    if pairs.iter().any(|(key, _)| !KNOWN.contains(&key.as_str())) {
        return None;
    }
    // a digit option must be a whole number in range; anything else throws in Node, so the engine decides
    let digits = |key: &str, low: f64, high: f64| -> Option<Option<i64>> {
        match number(key) {
            None if pairs.iter().any(|(name, _)| name == key) => None,
            None => Some(None),
            Some(value) if value.fract() == 0.0 && (low..=high).contains(&value) => Some(Some(value as i64)),
            Some(_) => None,
        }
    };
    let choice = |key: &str, allowed: &[&str], default: &'static str| -> Option<String> {
        match text(key) {
            None if pairs.iter().any(|(name, _)| name == key) => None,
            None => Some(default.to_string()),
            Some(value) if allowed.contains(&value) => Some(value.to_string()),
            Some(_) => None,
        }
    };
    let style = choice("style", &["decimal", "percent", "currency", "unit"], "decimal")?;
    let notation = choice("notation", &["standard", "compact"], "standard")?;
    let sign_display = choice("signDisplay", &["auto", "never", "always", "exceptZero", "negative"], "auto")?;
    let min_integer = digits("minimumIntegerDigits", 1.0, 21.0)?.unwrap_or(1);
    let min_fraction = digits("minimumFractionDigits", 0.0, 100.0)?;
    let max_fraction = digits("maximumFractionDigits", 0.0, 100.0)?;
    let min_significant = digits("minimumSignificantDigits", 1.0, 21.0)?;
    let max_significant = digits("maximumSignificantDigits", 1.0, 21.0)?;
    let significant = min_significant.is_some() || max_significant.is_some();
    let fraction = min_fraction.is_some() || max_fraction.is_some();
    if notation == "compact" && (significant || fraction) {
        return None;
    }
    let mut out = format!("{{ \"locale\": \"{locale}\", \"numberingSystem\": \"latn\", \"style\": \"{style}\"");
    let mut currency_digits = 2;
    if style == "currency" {
        let code = text("currency")?.to_ascii_uppercase();
        if code.len() != 3 || !code.chars().all(|c| c.is_ascii_uppercase()) {
            return None;
        }
        currency_digits = match code.as_str() {
            "JPY" | "KRW" | "VND" | "CLP" | "ISK" | "UGX" => 0,
            "USD" | "EUR" | "GBP" | "CAD" | "AUD" | "CHF" | "CNY" | "INR" | "BRL" | "MXN" | "SEK" | "NOK" | "DKK"
            | "PLN" | "RUB" | "TRY" | "NZD" | "SGD" | "HKD" | "ZAR" => 2,
            _ => return None,
        };
        let display = choice("currencyDisplay", &["code", "symbol", "narrowSymbol", "name"], "symbol")?;
        out += &format!(", \"currency\": \"{code}\", \"currencyDisplay\": \"{display}\", \"currencySign\": \"standard\"");
    } else if text("currency").is_some() {
        // a currency with another style is validated but not resolved; leave the odd combination to the engine
        return None;
    }
    if style == "unit" {
        let unit = text("unit").filter(|unit| intl_sanctioned_unit(unit))?;
        let display = choice("unitDisplay", &["short", "narrow", "long"], "short")?;
        out += &format!(", \"unit\": \"{unit}\", \"unitDisplay\": \"{display}\"");
    } else if text("unit").is_some() || text("unitDisplay").is_some() {
        return None;
    }
    out += &format!(", \"minimumIntegerDigits\": {min_integer}");
    let (default_min, default_max) = match style.as_str() {
        "currency" => (currency_digits, currency_digits),
        "percent" => (0, 0),
        _ => (0, 3),
    };
    let rounding_priority = if significant {
        let min = min_significant.unwrap_or(1);
        let max = max_significant.unwrap_or(21);
        if min > max {
            return None;
        }
        out += &format!(", \"minimumSignificantDigits\": {min}, \"maximumSignificantDigits\": {max}");
        "auto"
    } else if notation == "compact" {
        out += ", \"minimumFractionDigits\": 0, \"maximumFractionDigits\": 0, \"minimumSignificantDigits\": 1, \"maximumSignificantDigits\": 2";
        "morePrecision"
    } else {
        let (min, max) = match (min_fraction, max_fraction) {
            (None, None) => (default_min, default_max),
            (Some(min), None) => (min, default_max.max(min)),
            (None, Some(max)) => (default_min.min(max), max),
            (Some(min), Some(max)) if min <= max => (min, max),
            _ => return None,
        };
        out += &format!(", \"minimumFractionDigits\": {min}, \"maximumFractionDigits\": {max}");
        "auto"
    };
    let grouping = match pairs.iter().rev().find(|(key, _)| key == "useGrouping").map(|(_, value)| value) {
        None => if notation == "compact" { "\"min2\"" } else { "\"auto\"" }.to_string(),
        Some(OptionValue::Flag(false)) => "false".to_string(),
        Some(OptionValue::Flag(true)) => "\"always\"".to_string(),
        Some(OptionValue::Text(text)) if matches!(text.as_str(), "always" | "auto" | "min2") => format!("\"{text}\""),
        Some(_) => return None,
    };
    out += &format!(", \"useGrouping\": {grouping}, \"notation\": \"{notation}\"");
    if notation == "compact" {
        let display = choice("compactDisplay", &["short", "long"], "short")?;
        out += &format!(", \"compactDisplay\": \"{display}\"");
    }
    out += &format!(
        ", \"signDisplay\": \"{sign_display}\", \"roundingIncrement\": 1, \"roundingMode\": \"halfExpand\", \"roundingPriority\": \"{rounding_priority}\", \"trailingZeroDisplay\": \"auto\" }}"
    );
    Some(out)
}

/// The tags of an `Intl.NumberFormat.supportedLocalesOf(<literal tag or array of literal tags>)` call whose every
/// tag Node 22 supports as is; `None` for anything else (unsupported or non-literal tags stay on the engine).
fn supported_locales_of(call: &swc_ecma_ast::CallExpr) -> Option<Vec<String>> {
    let Callee::Expr(callee) = &call.callee else { return None };
    let Expr::Member(member) = callee.as_ref() else { return None };
    let MemberProp::Ident(method) = &member.prop else { return None };
    let Expr::Member(inner) = member.obj.as_ref() else { return None };
    let (Expr::Ident(namespace), MemberProp::Ident(class)) = (inner.obj.as_ref(), &inner.prop) else { return None };
    if method.sym != *"supportedLocalesOf" || namespace.sym != *"Intl" || class.sym != *"NumberFormat" || call.args.len() != 1 {
        return None;
    }
    let tag = |expr: &Expr| match expr {
        Expr::Lit(Lit::Str(text)) => Some(text.value.to_string_lossy().into_owned()),
        _ => None,
    };
    let tags: Vec<String> = match call.args[0].expr.as_ref() {
        Expr::Array(array) => array
            .elems
            .iter()
            .map(|element| element.as_ref().filter(|e| e.spread.is_none()).and_then(|e| tag(&e.expr)))
            .collect::<Option<_>>()?,
        other => vec![tag(other)?],
    };
    tags.iter().all(|tag| RESOLVED_OPTIONS_LOCALES.contains(&tag.as_str())).then_some(tags)
}

/// The object type of a `resolved_options_source` literal: a typed object keeps the generated class free of
/// `any` (a class method returning `any` makes the whole class dynamic).
fn resolved_options_type(literal: &str) -> String {
    let inner = literal.trim().trim_start_matches('{').trim_end_matches('}');
    let fields: Vec<String> = inner
        .split(", \"")
        .map(|field| field.trim().trim_start_matches('"'))
        .filter_map(|field| field.split_once("\": "))
        .map(|(name, value)| {
            let kind = if value.starts_with('"') {
                "string"
            } else if value == "true" || value == "false" {
                "boolean"
            } else {
                "number"
            };
            format!("{name}: {kind}")
        })
        .collect();
    format!("{{ {} }}", fields.join("; "))
}

/// The `Intl` constructors a class may extend.
const INTL_CLASS_BASES: &[&str] = &[
    "Collator", "DateTimeFormat", "DisplayNames", "DurationFormat", "ListFormat", "Locale", "NumberFormat",
    "PluralRules", "RelativeTimeFormat", "Segmenter",
];

/// `class C extends Intl.X` names the JS-realm global class through the generated-constructor symbol a package
/// class would have (`__thaw_class_ctor_<hex of "$new$Intl.X">`), so the JS-realm base machinery of family 2
/// (hidden base instance, `super(..)` through the engine, inherited members forwarded to it) applies unchanged.
fn intl_class_bases(module: &Module) -> Module {
    struct Rewrite;
    impl swc_ecma_visit::VisitMut for Rewrite {
        fn visit_mut_class(&mut self, class: &mut swc_ecma_ast::Class) {
            class.visit_mut_children_with(self);
            let Some(base) = class.super_class.as_mut() else { return };
            let Expr::Member(member) = base.as_ref() else { return };
            let (Expr::Ident(namespace), MemberProp::Ident(name)) = (member.obj.as_ref(), &member.prop) else { return };
            if namespace.sym != *"Intl" || !INTL_CLASS_BASES.contains(&name.sym.as_ref()) {
                return;
            }
            let hex = format!("$new$Intl.{}", name.sym).bytes().map(|byte| format!("{byte:02x}")).collect::<String>();
            **base = Expr::Ident(swc_ecma_ast::Ident::new_no_ctxt(
                format!("__thaw_class_ctor_{hex}").into(),
                swc_common::DUMMY_SP,
            ));
        }
    }
    let mut module = module.clone();
    module.visit_mut_with(&mut Rewrite);
    module
}
