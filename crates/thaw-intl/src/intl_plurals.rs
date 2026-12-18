// Real `Intl.PluralRules` (M8 of docs/design/intl-polyfill.md's "Real
// CLDR data via icu4x" plan), via `icu_plurals` -- entirely new
// capability, no prior English-only version existed.
//
// `intl.js` formats the operand with the requested `minimum`/
// `maximumFractionDigits`/`SignificantDigits` before handing it here, so
// the ICU rules see the real visible-fraction-digit count (the `v`
// operand, which is what distinguishes e.g. `en` `one` for `1` from
// `other` for `1.0`); this file only resolves the category from the
// already-formatted ASCII decimal string.

/// `__thaw_intl_plural_category(locale, kind, digits) -> String`.
/// `kind` is `"cardinal"`/`"ordinal"`; `digits` is `String(number)`
/// (JS-side). Returns the CLDR plural category (`"zero"`/`"one"`/
/// `"two"`/`"few"`/`"many"`/`"other"`), or `"other"` (a real, valid
/// category, always present in every locale's rule set) if the locale/
/// value fails to resolve -- graceful degradation, matching this
/// polyfill's existing philosophy.
fn intl_plural_category(locale_tag: &str, kind: &str, digits: &str) -> String {
    use std::str::FromStr;

    let fallback = "other".to_string();
    let Ok(decimal) = icu_decimal::input::Decimal::from_str(digits) else {
        return fallback;
    };
    let Ok(locale) = icu_locale::Locale::from_str(locale_tag) else {
        return fallback;
    };
    let prefs = icu_plurals::PluralRulesPreferences::from(&locale);

    let rules = if kind == "ordinal" {
        icu_plurals::PluralRules::try_new_ordinal_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs)
    } else {
        icu_plurals::PluralRules::try_new_cardinal_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs)
    };
    let Ok(rules) = rules else {
        return fallback;
    };

    match rules.category_for(&decimal) {
        icu_plurals::PluralCategory::Zero => "zero",
        icu_plurals::PluralCategory::One => "one",
        icu_plurals::PluralCategory::Two => "two",
        icu_plurals::PluralCategory::Few => "few",
        icu_plurals::PluralCategory::Many => "many",
        icu_plurals::PluralCategory::Other => "other",
    }
    .to_string()
}

fn plural_category_name(category: icu_plurals::PluralCategory) -> &'static str {
    match category {
        icu_plurals::PluralCategory::Zero => "zero",
        icu_plurals::PluralCategory::One => "one",
        icu_plurals::PluralCategory::Two => "two",
        icu_plurals::PluralCategory::Few => "few",
        icu_plurals::PluralCategory::Many => "many",
        icu_plurals::PluralCategory::Other => "other",
    }
}

/// `__thaw_intl_plural_categories(locale, kind) -> String` (a JSON array).
/// Backs `Intl.PluralRules.prototype.resolvedOptions().pluralCategories`,
/// which real ECMA-402 populates with the locale's own categories in
/// canonical order (`["one","other"]` for `en`, `["few","many","one",
/// "other"]` for `ru` (cardinal), ...) -- previously hardcoded to
/// `["other"]` regardless of locale. Falls back to `["other"]` (the one
/// category every locale always has) if the locale/kind fails to resolve.
fn intl_plural_categories(locale_tag: &str, kind: &str) -> String {
    use std::str::FromStr;

    let fallback = Some(vec![icu_plurals::PluralCategory::Other]);
    let categories = (|| {
        let locale = icu_locale::Locale::from_str(locale_tag).ok()?;
        let prefs = icu_plurals::PluralRulesPreferences::from(&locale);
        let rules = if kind == "ordinal" {
            icu_plurals::PluralRules::try_new_ordinal_unstable(
                &thaw_icu_data::ThawIcuDataProvider,
                prefs,
            )
        } else {
            icu_plurals::PluralRules::try_new_cardinal_unstable(
                &thaw_icu_data::ThawIcuDataProvider,
                prefs,
            )
        }
        .ok()?;
        Some(rules.categories().collect::<Vec<_>>())
    })()
    .or(fallback)
    .unwrap_or_else(|| vec![icu_plurals::PluralCategory::Other]);
    // Match V8/Node's own `pluralCategories` ordering (confirmed
    // empirically): `["few","many","one","two","zero","other"]` with
    // absent categories skipped, e.g. `["one","other"]` for `en`.
    let order = |name: &str| match name {
        "few" => 0,
        "many" => 1,
        "one" => 2,
        "two" => 3,
        "zero" => 4,
        _ => 5,
    };
    let mut names: Vec<&str> = categories.into_iter().map(plural_category_name).collect();
    names.sort_by_key(|name| order(name));
    serde_json::to_string(&names).unwrap_or_else(|_| "[\"other\"]".to_string())
}

/// Languages that CLDR ships script-specific locales for (`zh-Hant`, `sr-Latn`, ...): an explicit script is part of
/// the resolved locale there (`zh-Hans`), and dropped elsewhere (`ru-Cyrl` -> `ru`).
const MULTI_SCRIPT_LANGUAGES: &[&str] = &[
    "az", "bal", "bm", "bs", "en", "ff", "ha", "hi", "iu", "kaa", "kk", "kok", "ks", "ku", "kxv", "mn", "mni", "ms",
    "pa", "sat", "sd", "shi", "sr", "suz", "uz", "vai", "yue", "zh",
];

/// The locale a service's data resolves `locale_tag` to. `has_data` says whether the data has an entry of its own
/// for a locale. With `keep_requested` (services whose locale set is ICU's full availability, like `Intl.ListFormat`)
/// the result is the requested language, script and region when the language has data (the script only for
/// `MULTI_SCRIPT_LANGUAGES`, the region only when it is a real one: `lt-LT`, `en-ZZ` -> `en`); otherwise it is the
/// most specific of language-script-region, language-region, language-script, language with data of its own (plural
/// rules: `lt-LT` -> `lt`). `""` when the language is unknown. A language whose data is the root data (`zh`, `ja`
/// plural rules: only `other`) still counts when likely-subtags data knows it.
fn resolve_data_locale(
    locale_tag: &str,
    keep_requested: bool,
    has_data: impl Fn(&icu_provider::DataLocale) -> bool,
) -> String {
    use std::str::FromStr;

    let Ok(locale) = icu_locale::Locale::from_str(locale_tag) else {
        return String::new();
    };
    let expander = locale_expander_extended();
    let known_language = {
        let mut language = icu_locale::LanguageIdentifier::from(locale.id.language);
        expander.maximize(&mut language);
        !locale.id.language.is_unknown() && language.region.is_some()
    };
    let mut found = None;
    for candidate in plural_locale_candidates(&locale) {
        if !candidate.language.is_unknown() && has_data(&icu_provider::DataLocale::from(&candidate)) {
            found = Some(candidate);
            break;
        }
    }
    if found.is_none() && !known_language {
        return String::new();
    }
    if !keep_requested {
        return found.map_or_else(|| locale.id.language.to_string(), |candidate| candidate.to_string());
    }
    let mut resolved = icu_locale::LanguageIdentifier::from(locale.id.language);
    if MULTI_SCRIPT_LANGUAGES.contains(&locale.id.language.as_str()) {
        resolved.script = locale.id.script;
    }
    if let Some(region) = locale.id.region {
        if known_region(region) {
            resolved.region = Some(region);
        }
    }
    resolved.to_string()
}

/// Whether `region` has an English display name (a real CLDR region, not `ZZ` or an unassigned code).
fn known_region(region: icu_locale::subtags::Region) -> bool {
    let english: icu_locale::Locale = "en".parse().expect("valid tag");
    icu_experimental::displaynames::multi::RegionDisplayNames::try_new_unstable(
        &thaw_icu_data::ThawIcuDataProvider,
        icu_experimental::displaynames::DisplayNamesPreferences::from(&english),
        Default::default(),
    )
    .is_ok_and(|names| region.as_str() != "ZZ" && names.of(region).is_some())
}

/// Whether the baked data of marker `M` has an entry of its own for `locale` (no fallback).
fn marker_has_locale<M>(attributes: &str, locale: &icu_provider::DataLocale) -> bool
where
    M: icu_provider::DataMarker,
    thaw_icu_data::ThawIcuDataProvider: icu_provider::DataProvider<M>,
{
    let attributes = icu_provider::DataMarkerAttributes::from_str_or_panic(attributes);
    let mut request = icu_provider::DataRequest {
        id: icu_provider::DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, locale),
        ..Default::default()
    };
    request.metadata.silent = true;
    // The baked provider falls back on its own; the response names the locale it actually used.
    icu_provider::DataProvider::<M>::load(&thaw_icu_data::ThawIcuDataProvider, request)
        .is_ok_and(|response| response.metadata.locale.is_none_or(|used| used == *locale))
}

/// `__thaw_intl_plural_locale(tag) -> String`: the locale `Intl.PluralRules` resolves `tag` to (the locale the
/// plural data falls back to: `lt` for `lt-LT`), or `""` when only the root data applies.
fn intl_plural_locale(locale_tag: &str) -> String {
    use icu_plurals::provider::{PluralsCardinalV1, PluralsOrdinalV1};
    resolve_data_locale(locale_tag, false, |locale| {
        marker_has_locale::<PluralsCardinalV1>("", locale) || marker_has_locale::<PluralsOrdinalV1>("", locale)
    })
}

/// The candidate data locales of `locale` for plural data, most specific first: language-script-region,
/// language-region, language-script, language.
fn plural_locale_candidates(locale: &icu_locale::Locale) -> Vec<icu_locale::LanguageIdentifier> {
    let id = &locale.id;
    let mut candidates: Vec<icu_locale::LanguageIdentifier> = Vec::new();
    for (script, region) in [(id.script, id.region), (None, id.region), (id.script, None), (None, None)] {
        let mut candidate = icu_locale::LanguageIdentifier::from(id.language);
        candidate.script = script;
        candidate.region = region;
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

/// `__thaw_intl_plural_range(locale, kind, start, end) -> String`: `Intl.PluralRules.prototype.selectRange`'s
/// category: the locale's CLDR plural-range entry for the cardinal categories of the two operands (the end
/// category when the table lists none), `"other"` for a locale without ranges, an ordinal range or an operand
/// that does not resolve.
fn intl_plural_range(locale_tag: &str, kind: &str, start: &str, end: &str) -> String {
    use icu_plurals::provider::{PluralsRangesV1, RawPluralCategory, UnvalidatedPluralRange};
    use icu_provider::{DataIdentifierBorrowed, DataLocale, DataProvider, DataRequest};
    use std::str::FromStr;

    let fallback = "other".to_string();
    // CLDR defines plural ranges for cardinal numbers only; ICU's answers for ordinals are artefacts of its
    // table layout, so an ordinal range is `other`.
    if kind == "ordinal" {
        return fallback;
    }
    let (Ok(start), Ok(end)) = (
        icu_decimal::input::Decimal::from_str(start),
        icu_decimal::input::Decimal::from_str(end),
    ) else {
        return fallback;
    };
    let Ok(locale) = icu_locale::Locale::from_str(locale_tag) else {
        return fallback;
    };
    let prefs = icu_plurals::PluralRulesPreferences::from(&locale);
    let Ok(rules) = icu_plurals::PluralRules::try_new_cardinal_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs) else {
        return fallback;
    };
    let (start_category, end_category) = (rules.category_for(&start), rules.category_for(&end));
    let key = UnvalidatedPluralRange::from_range(
        RawPluralCategory::from(start_category),
        RawPluralCategory::from(end_category),
    );
    for candidate in plural_locale_candidates(&locale) {
        let data_locale = DataLocale::from(&candidate);
        let request = DataRequest { id: DataIdentifierBorrowed::for_locale(&data_locale), ..Default::default() };
        if let Ok(response) = DataProvider::<PluralsRangesV1>::load(&thaw_icu_data::ThawIcuDataProvider, request) {
            // The table lists only the pairs whose result is not the end category.
            return match response.payload.get().ranges.get_copied(&key) {
                Some(category) => plural_category_name(category.into()).to_string(),
                None => plural_category_name(end_category).to_string(),
            };
        }
    }
    fallback
}
