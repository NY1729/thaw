// Real `Intl.Collator` (M9 of docs/design/intl-polyfill.md's "Real
// CLDR data via icu4x" plan), via `icu_collator` -- entirely new
// capability. `String.prototype.localeCompare` (`thaw-runtime`'s
// `thaw_string_compare`, plain UTF-16 codepoint ordering) is
// deliberately left untouched: `thaw-runtime` is linked into *every*
// compiled program unconditionally (unlike the engine crates, only linked
// when a program actually needs them), and
// `thaw-icu-data` bundles every vendored marker as one crate --
// pulling collation data into `thaw-runtime` would drag in the whole
// dataset (including the multi-megabyte segmenter dictionaries) into
// every single Lambda binary regardless of whether it ever calls
// `localeCompare`. This needs its own real size measurement before
// deciding whether/how to fold it in (splitting `thaw-icu-data` by
// concern, a scoped collation-only sub-crate, etc.) rather than being
// bundled into this milestone as a side effect.
//
// `usage: 'search'` selects the `search` collation type (ICU's
// fuzzy-matching tailoring, `-u-co-search`): `thaw-icu-data` vendors
// that data (`--include-collations search`), and `search` is set as
// the collation type explicitly, since `-u-co-search` in a curated
// tag is dropped by `resolve_curated_locale`.

/// Builds the collator for one resolved option set (None if the locale
/// fails to resolve). Split out so a native host can cache it across the
/// many comparisons of a sort.
fn intl_collator_build(
    locale_tag: &str,
    sensitivity: &str,
    ignore_punctuation: Option<bool>,
    numeric: Option<bool>,
    case_first: &str,
    search: bool,
) -> Option<icu_collator::Collator> {
    use std::str::FromStr;

    let mut locale = icu_locale::Locale::from_str(locale_tag).ok()?;
    if search {
        locale.extensions.unicode.keywords.set(
            icu_locale::extensions::unicode::key!("co"),
            icu_locale::extensions::unicode::value!("search"),
        );
    }
    let mut prefs = icu_collator::CollatorPreferences::from(&locale);
    if let Some(numeric) = numeric {
        prefs.numeric_ordering = Some(if numeric {
            icu_collator::preferences::CollationNumericOrdering::True
        } else {
            icu_collator::preferences::CollationNumericOrdering::False
        });
    }
    prefs.case_first = match case_first {
        "upper" => Some(icu_collator::preferences::CollationCaseFirst::Upper),
        "lower" => Some(icu_collator::preferences::CollationCaseFirst::Lower),
        "false" => Some(icu_collator::preferences::CollationCaseFirst::False),
        _ => None,
    };

    let mut options = icu_collator::options::CollatorOptions::default();
    options.strength = Some(match sensitivity {
        "base" => icu_collator::options::Strength::Primary,
        "accent" => icu_collator::options::Strength::Secondary,
        "case" => icu_collator::options::Strength::Primary,
        _ => icu_collator::options::Strength::Tertiary,
    });
    if sensitivity == "case" {
        options.case_level = Some(icu_collator::options::CaseLevel::On);
    }
    match ignore_punctuation {
        Some(true) => {
            options.alternate_handling = Some(icu_collator::options::AlternateHandling::Shifted);
            options.max_variable = Some(icu_collator::options::MaxVariable::Punctuation);
        }
        Some(false) => {
            options.alternate_handling = Some(icu_collator::options::AlternateHandling::NonIgnorable);
        }
        None => {}
    }
    icu_collator::Collator::try_new_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs, options).ok()
}

/// `__thaw_intl_collator_compare(locale, sensitivity, ignore_punctuation,
/// numeric, case_first, a, b, usage) -> i32` (negative/zero/positive, matching
/// `Intl.Collator.prototype.compare`'s own contract -- real ECMA-402
/// doesn't guarantee exactly `-1`/`0`/`1`). Falls back to plain UTF-16
/// codepoint ordering (the same behavior `localeCompare` already has)
/// if the locale fails to resolve. `usage` is `"search"` or `"sort"`.
#[allow(clippy::too_many_arguments)]
fn intl_collator_compare(
    locale_tag: &str,
    sensitivity: &str,
    ignore_punctuation: bool,
    numeric: bool,
    case_first: &str,
    a: &[u8],
    b: &[u8],
    usage: &str,
) -> i32 {
    // A lone surrogate is substituted with U+FFFD for icu4x; the
    // codepoint fallback compares the real UTF-16 units.
    let a_text = wtf8_to_icu_text(a);
    let b_text = wtf8_to_icu_text(b);
    let codepoint_fallback = || match wtf8_decode_utf16(a).cmp(&wtf8_decode_utf16(b)) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };

    let Some(collator) = intl_collator_build(
        locale_tag,
        sensitivity,
        Some(ignore_punctuation),
        Some(numeric),
        case_first,
        usage == "search",
    ) else {
        return codepoint_fallback();
    };
    match collator.as_borrowed().compare(&a_text, &b_text) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// The locales Node's ICU has collation data of its own for (`Intl.Collator.supportedLocalesOf` and the resolved
/// locale draw from this set; every other tag resolves to its longest prefix in it).
const COLLATOR_LOCALES: &[&str] = &[
  "af", "am", "ar", "ar-SA", "as", "az", "be", "bg", "blo", "bn", "bo", "br", "bs", "bs-Cyrl", "ca", "ceb",
  "chr", "cs", "cy", "da", "de", "de-AT", "dsb", "dz", "ee", "el", "en", "en-US", "eo", "es", "et", "fa",
  "fa-AF", "ff", "ff-Adlm", "fi", "fil", "fo", "fr", "fr-CA", "fy", "ga", "gl", "gu", "ha", "haw", "he",
  "he-IL", "hi", "hr", "hsb", "hu", "hy", "id", "id-ID", "ig", "is", "it", "ja", "ka", "kk", "kk-Arab", "kl",
  "km", "kn", "ko", "kok", "ku", "ky", "lb", "lij", "lkt", "ln", "lo", "lt", "lv", "mk", "ml", "mn", "mr",
  "ms", "mt", "my", "nb", "nb-NO", "ne", "nl", "nn", "no", "nso", "om", "or", "pa", "pa-Guru", "pa-IN", "pl",
  "ps", "pt", "ro", "ru", "sa", "se", "si", "sk", "sl", "smn", "sq", "sr", "sr-BA", "sr-Cyrl", "sr-Cyrl-BA",
  "sr-Cyrl-ME", "sr-Cyrl-RS", "sr-Latn", "sr-Latn-BA", "sr-Latn-RS", "sr-ME", "sr-RS", "st", "sv", "sw", "ta",
  "te", "th", "tk", "tn", "to", "tr", "ug", "uk", "ur", "uz", "vi", "wae", "wo", "xh", "yi", "yo", "zh",
  "zh-CN", "zh-HK", "zh-Hans", "zh-Hans-CN", "zh-Hans-SG", "zh-Hant", "zh-Hant-HK", "zh-Hant-MO",
  "zh-Hant-TW", "zh-MO", "zh-SG", "zh-TW", "zu",
];

/// `__thaw_intl_collator_locale(tag) -> String`: the locale `Intl.Collator` resolves `tag` to (`de-AT` stays,
/// `de-CH` -> `de`), or `""` for a language without collation data.
fn intl_collator_locale(locale_tag: &str) -> String {
    use std::str::FromStr;
    let Ok(locale) = icu_locale::Locale::from_str(locale_tag) else {
        return String::new();
    };
    let mut parts = vec![locale.id.language.to_string()];
    parts.extend(locale.id.script.map(|script| script.to_string()));
    parts.extend(locale.id.region.map(|region| region.to_string()));
    while !parts.is_empty() {
        let candidate = parts.join("-");
        if COLLATOR_LOCALES.contains(&candidate.as_str()) {
            return candidate;
        }
        parts.pop();
    }
    String::new()
}

/// `__thaw_intl_collator_defaults(tag) -> JSON`: the `caseFirst` ("upper"/"lower"/"false") and `ignorePunctuation`
/// the locale's own collation data defaults to (`da`: upper, `th`: ignore punctuation).
fn intl_collator_defaults(locale_tag: &str) -> String {
    use std::str::FromStr;
    let default = r#"{"caseFirst":"false","ignorePunctuation":false}"#.to_string();
    let Ok(locale) = icu_locale::Locale::from_str(locale_tag) else { return default };
    let prefs = icu_collator::CollatorPreferences::from(&locale);
    let Ok(collator) = icu_collator::Collator::try_new_unstable(
        &thaw_icu_data::ThawIcuDataProvider,
        prefs,
        icu_collator::options::CollatorOptions::default(),
    ) else {
        return default;
    };
    let resolved = collator.as_borrowed().resolved_options();
    let case_first = match resolved.case_first {
        icu_collator::preferences::CollationCaseFirst::Upper => "upper",
        icu_collator::preferences::CollationCaseFirst::Lower => "lower",
        _ => "false",
    };
    let shifted = resolved.alternate_handling == icu_collator::options::AlternateHandling::Shifted;
    format!(r#"{{"caseFirst":"{case_first}","ignorePunctuation":{shifted}}}"#)
}
