// Real per-locale `Intl.ListFormat` conjunction/disjunction rendering
// (M7 of docs/design/intl-polyfill.md's "Real CLDR data via icu4x"
// plan), via `icu_list`, replacing the previous fixed English-only
// joining ("a, b, and c") for any curated locale.

/// `__thaw_intl_list_format(locale, kind, style, items_json) -> String`.
/// `kind` is `"and"`/`"or"`/`"unit"` (ECMA-402's `type` option, already
/// validated JS-side); `style` is `"long"`/`"short"`/`"narrow"`
/// (`icu_list::options::ListLength::{Wide,Short,Narrow}`, matching
/// ECMA-402's naming exactly except `long` -> `Wide`). Falls back to a
/// plain comma-join of the input items if anything about the locale
/// fails to resolve, rather than crashing a program over a locale
/// quirk (matching this polyfill's existing graceful-degradation
/// philosophy).
fn intl_list_format(locale_tag: &str, kind: &str, style: &str, items_json: &str) -> String {
    use std::str::FromStr;

    let items: Vec<String> = serde_json::from_str(items_json).unwrap_or_default();
    let fallback = || items.join(", ");

    let Ok(locale) = icu_locale::Locale::from_str(locale_tag) else {
        return fallback();
    };
    let prefs = icu_list::ListFormatterPreferences::from(&locale);

    let length = match style {
        "short" => icu_list::options::ListLength::Short,
        "narrow" => icu_list::options::ListLength::Narrow,
        _ => icu_list::options::ListLength::Wide,
    };
    let options = icu_list::options::ListFormatterOptions::default().with_length(length);

    let formatter = match kind {
        "or" => icu_list::ListFormatter::try_new_or_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs, options),
        "unit" => icu_list::ListFormatter::try_new_unit_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs, options),
        _ => icu_list::ListFormatter::try_new_and_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs, options),
    };
    let Ok(formatter) = formatter else {
        return fallback();
    };
    // icu4x writes the Hebrew vav conjunction before a non-Hebrew item with U+2011; ICU4C (Node) writes a hyphen-minus.
    formatter.format(items.iter()).to_string().replace("\u{5d5}\u{2011}", "\u{5d5}-")
}

/// `__thaw_intl_list_locale(tag) -> String`: the locale `Intl.ListFormat` resolves `tag` to (`lt` for `lt-LT`),
/// or `""` for a language without list data.
fn intl_list_locale(locale_tag: &str) -> String {
    resolve_data_locale(locale_tag, true, |locale| marker_has_locale::<icu_list::provider::ListAndV1>("W", locale))
}
