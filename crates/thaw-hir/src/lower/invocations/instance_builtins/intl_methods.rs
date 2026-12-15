/// Option keys (and, where a wrong value would silently format differently, the
/// accepted literal values) each native locale method understands; anything else is
/// a compile error rather than a silently different result.
const INTL_COMPARE_OPTIONS: &[&str] = &["sensitivity", "ignorePunctuation", "numeric", "caseFirst"];
const INTL_NUMBER_OPTIONS: &[&str] = &[
    "style", "currency", "currencyDisplay", "minimumIntegerDigits", "minimumFractionDigits",
    "maximumFractionDigits", "minimumSignificantDigits", "maximumSignificantDigits",
    "useGrouping", "signDisplay", "notation", "compactDisplay", "unit", "unitDisplay",
];
/// Locales whose compact notation matches Node 22 for the probe values (thousands to quadrillions, negatives,
/// NaN, Infinity), short and long.
const NATIVE_COMPACT_LOCALES: &[&str] = &[
    "en-US", "en-GB", "en-AU", "en-CA", "de-DE", "fr-FR", "es-ES", "ja-JP", "zh-CN", 
    "pt-BR", "it-IT", "ko-KR", "hi-IN", "nl-NL", "sv-SE", "pl-PL", "tr-TR", "th-TH", "id-ID", "vi-VN",
    "he-IL", "uk-UA", "cs-CZ",
];
const INTL_DATE_OPTIONS: &[&str] = &[
    "weekday", "era", "year", "month", "day", "hour", "minute", "second", "hour12", "hourCycle",
    "timeZone", "timeZoneName", "dateStyle", "timeStyle",
];

const INTL_SANCTIONED_UNITS: &[&str] = &[
    "acre", "bit", "byte", "celsius", "centimeter", "day", "degree", "fahrenheit", "fluid-ounce", "foot", "gallon",
    "gigabit", "gigabyte", "gram", "hectare", "hour", "inch", "kilobit", "kilobyte", "kilogram", "kilometer",
    "liter", "megabit", "megabyte", "meter", "microsecond", "mile", "mile-scandinavian", "milliliter",
    "millimeter", "millisecond", "minute", "month", "nanosecond", "ounce", "percent", "petabyte", "pound",
    "second", "stone", "terabit", "terabyte", "week", "yard", "year",
];

/// A sanctioned simple unit, or `<simple>-per-<simple>`.
fn intl_sanctioned_unit(unit: &str) -> bool {
    INTL_SANCTIONED_UNITS.contains(&unit)
        || unit.split_once("-per-").is_some_and(|(a, b)| INTL_SANCTIONED_UNITS.contains(&a) && INTL_SANCTIONED_UNITS.contains(&b))
}

fn intl_literal_values(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "notation" => Some(&["standard", "compact"]),
        "compactDisplay" => Some(&["short", "long"]),
        "signDisplay" => Some(&["auto", "never", "always", "exceptZero", "negative"]),
        "style" => Some(&["decimal", "percent", "currency", "unit"]),
        "unitDisplay" => Some(&["short", "narrow", "long"]),
        "timeZoneName" => Some(&["short", "long", "shortOffset", "longOffset"]),
        _ => None,
    }
}

impl<'a> FnLowerer<'a> {
    fn intl_empty_string() -> HirExpr {
        HirExpr::Lit(HirLit::Str(String::new()))
    }

    fn is_undefined_argument(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Ident(ident) if ident.sym == *"undefined" && !self.scope.contains_key("undefined"))
    }

    /// Lowers `(locales?, options?)` into two string operands for the thaw-intl
    /// runtime: the requested locale(s) and `key=value` pairs joined by U+001F.
    fn lower_intl_arguments(
        &mut self,
        arguments: &[swc_ecma_ast::ExprOrSpread],
        allowed: &[&str],
        label: &str,
    ) -> Result<(HirExpr, HirExpr), String> {
        if arguments.len() > 2 || arguments.iter().any(|argument| argument.spread.is_some()) {
            return Err(format!("native `{label}` expects at most a locales and an options argument"));
        }
        let locales = match arguments.first() {
            Some(argument) if !self.is_undefined_argument(&argument.expr) => {
                let value = self.lower_expr(&argument.expr)?;
                self.coerce_primitive_to_string(value)?
            }
            _ => Self::intl_empty_string(),
        };
        let mut options = Self::intl_empty_string();
        let Some(argument) = arguments.get(1).filter(|argument| !self.is_undefined_argument(&argument.expr)) else {
            return Ok((locales, options));
        };
        let Expr::Object(literal) = argument.expr.as_ref() else {
            return Err(format!("native `{label}` requires its options to be an object literal ({:?})", format!("{:?}", argument.expr).chars().take(200).collect::<String>()));
        };
        let concat = |left: HirExpr, right: HirExpr| {
            HirExpr::Call(Box::new(HirExpr::Var("__thaw_string_concat".into())), vec![left, right])
        };
        // `currencyDisplay: "name"` pluralises on the formatted number, which the native formatter only gets right
        // for its own default digits: with digit options (or a display that is not a literal) the engine decides.
        let digit_options = ["minimumFractionDigits", "maximumFractionDigits", "minimumSignificantDigits", "maximumSignificantDigits"];
        let mut has_digits = false;
        let mut name_display = false;
        let mut compact = false;
        let (mut style_unit, mut has_unit) = (false, false);
        let mut other_style = false;
        let mut int_or_grouping = false;
        for property in &literal.props {
            if let PropOrSpread::Prop(property) = property {
                if let Prop::KeyValue(KeyValueProp { key, value }) = property.as_ref() {
                    let name = match key {
                        PropName::Ident(name) => name.sym.to_string(),
                        PropName::Str(name) => name.value.to_string_lossy().into_owned(),
                        _ => String::new(),
                    };
                    has_digits |= digit_options.contains(&name.as_str());
                    int_or_grouping |= matches!(name.as_str(), "minimumIntegerDigits" | "useGrouping");
                    let literal_is = |wanted: &str| matches!(value.as_ref(), Expr::Lit(Lit::Str(text)) if text.value == *wanted);
                    if name == "notation" {
                        compact |= !literal_is("standard");
                    }
                    if name == "style" {
                        other_style |= !literal_is("decimal");
                        style_unit |= literal_is("unit");
                    }
                    has_unit |= name == "unit";
                    if name == "currencyDisplay" {
                        name_display |= !matches!(value.as_ref(), Expr::Lit(Lit::Str(text)) if text.value != *"name");
                    }
                }
            }
        }
        // compact notation is native for the decimal style with the pattern's own precision only
        // and only for locales whose compact patterns were checked against Node (others, such as en-IN's lakh and
        // crore or ru's plural forms, stay on the engine)
        let checked_locale = matches!(arguments.first().map(|argument| argument.expr.as_ref()),
            Some(Expr::Lit(Lit::Str(tag))) if NATIVE_COMPACT_LOCALES.iter().any(|known| tag.value == **known));
        if style_unit && !has_unit {
            return Err(format!("native `{label}` needs a `unit` option for style: \"unit\""));
        }
        if compact && !checked_locale {
            return Err(format!("native `{label}` supports compact notation only for checked locales"));
        }
        if compact && (has_digits || other_style || int_or_grouping) {
            return Err(format!("native `{label}` does not combine compact notation with a style or digit options"));
        }
        if has_digits && name_display {
            return Err(format!("native `{label}` does not combine currencyDisplay: \"name\" with digit options"));
        }
        for property in &literal.props {
            let PropOrSpread::Prop(property) = property else {
                return Err(format!("native `{label}` does not support spread options"));
            };
            let Prop::KeyValue(KeyValueProp { key, value }) = property.as_ref() else {
                return Err(format!("native `{label}` supports only `key: value` options"));
            };
            let key = match key {
                PropName::Ident(name) => name.sym.to_string(),
                PropName::Str(name) => name.value.to_string_lossy().into_owned(),
                _ => return Err(format!("native `{label}` supports only plain option names")),
            };
            if self.is_undefined_argument(value) {
                continue;
            }
            if !allowed.contains(&key.as_str()) {
                return Err(format!("native `{label}` does not support the `{key}` option"));
            }
            if key == "unit" {
                let sanctioned = matches!(value.as_ref(), Expr::Lit(Lit::Str(unit)) if intl_sanctioned_unit(&unit.value.to_string_lossy()));
                if !sanctioned {
                    return Err(format!("native `{label}` supports only literal sanctioned units"));
                }
            }
            if let (Some(values), Expr::Lit(Lit::Str(literal))) = (intl_literal_values(&key), value.as_ref()) {
                if !values.iter().any(|accepted| literal.value == *accepted) {
                    return Err(format!("native `{label}` does not support {key}: {:?}", literal.value));
                }
            }
            let value = self.lower_expr(value)?;
            let value = self.coerce_primitive_to_string(value)?;
            let separator = if matches!(&options, HirExpr::Lit(HirLit::Str(text)) if text.is_empty()) { "" } else { "\u{1f}" };
            options = concat(options, HirExpr::Lit(HirLit::Str(format!("{separator}{key}="))));
            options = concat(options, value);
        }
        Ok((locales, options))
    }
}

impl<'a> FnLowerer<'a> {
    /// The text of a literal `unit` option that is not a sanctioned unit (Node throws a RangeError for it).
    fn intl_invalid_literal_unit(&self, arguments: &[swc_ecma_ast::ExprOrSpread]) -> Option<String> {
        let Expr::Object(literal) = arguments.get(1)?.expr.as_ref() else { return None };
        literal.props.iter().find_map(|property| {
            let PropOrSpread::Prop(property) = property else { return None };
            let Prop::KeyValue(KeyValueProp { key, value }) = property.as_ref() else { return None };
            let named = match key {
                PropName::Ident(name) => name.sym == *"unit",
                PropName::Str(name) => name.value == *"unit",
                _ => false,
            };
            let Expr::Lit(Lit::Str(unit)) = value.as_ref() else { return None };
            let unit = unit.value.to_string_lossy().into_owned();
            (named && !intl_sanctioned_unit(&unit)).then_some(unit)
        })
    }
}
