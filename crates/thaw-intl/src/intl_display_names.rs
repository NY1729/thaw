// `Intl.DisplayNames`: names from baked CLDR data (icu4x `displaynames` markers for language/region/script and
// `CurrencyDisplaynameV1` for currencies). Calendar and dateTimeField names come from the generated
// `display_names_data` table (CLDR `localeDisplayNames/types/calendar` and `dates/fields`).

use icu_experimental::displaynames::{
    multi::{RegionDisplayNames, ScriptDisplayNames},
    DisplayNamesOptions, DisplayNamesPreferences, LanguageDisplay, Style,
};

/// `__thaw_intl_display_name(locale, type, style, languageDisplay, code)`: JSON `{"v":"name"}` when CLDR has a
/// name, `{"c":"code"}` with the canonical code when it has none, `{"e":1}` for a code that is not well formed.
fn intl_display_name(locale_tag: &str, kind: &str, style: &str, language_display: &str, code: &str) -> String {
    use serde_json::json;
    let Ok(requested) = icu_locale::Locale::try_from_str(locale_tag) else { return json!({"e": 1}).to_string() };
    let Ok(locale) = resolve_curated_locale(&requested.id).parse::<icu_locale::Locale>() else { return json!({"e": 1}).to_string() };
    let prefs = DisplayNamesPreferences::from(&locale);
    let style_option = match style {
        "short" => Style::Short,
        "narrow" => Style::Narrow,
        _ => Style::Long,
    };
    let mut options = DisplayNamesOptions::default();
    // ICU maps `narrow` to its short names and `long` to the plain names (not CLDR's `-alt-long` variants).
    options.style = if style_option == Style::Long { None } else { Some(Style::Short) };
    options.language_display = if language_display == "standard" { LanguageDisplay::Standard } else { LanguageDisplay::Dialect };
    let found = |name: Option<String>, canonical: String| match name {
        Some(name) => json!({"v": name}).to_string(),
        None => json!({"c": canonical}).to_string(),
    };
    match kind {
        "language" => {
            let Some(parsed) = intl_display_language_id(code) else { return json!({"e": 1}).to_string() };
            match intl_language_display_name(&locale, &parsed, style_option == Style::Short || style_option == Style::Narrow, language_display == "standard") {
                Some(name) => json!({"v": name}).to_string(),
                None => json!({"c": parsed.to_string()}).to_string(),
            }
        }
        "region" => {
            let Ok(region) = icu_locale::subtags::Region::try_from_str(&code.to_ascii_uppercase()) else { return json!({"e": 1}).to_string() };
            let Ok(names) = RegionDisplayNames::try_new_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs, options) else {
                return json!({"c": region.to_string()}).to_string();
            };
            let short = options.style == Some(Style::Short);
            let short_identity = short && intl_name_is_code(&locale, "rs", region.as_str());
            let name = if short_identity { Some(region.to_string()) } else { names.of(region).map(str::to_string) };
            found(name.or_else(|| intl_name_is_code(&locale, "r", region.as_str()).then(|| region.to_string())), region.to_string())
        }
        "script" => {
            let mut chars = code.chars();
            let normalized: String = match chars.next() {
                Some(first) if code.len() == 4 => first.to_ascii_uppercase().to_string() + &chars.as_str().to_ascii_lowercase(),
                _ => return json!({"e": 1}).to_string(),
            };
            let Ok(script) = icu_locale::subtags::Script::try_from_str(&normalized) else { return json!({"e": 1}).to_string() };
            let Ok(names) = ScriptDisplayNames::try_new_unstable(&thaw_icu_data::ThawIcuDataProvider, prefs, options) else {
                return json!({"c": script.to_string()}).to_string();
            };
            let short = options.style == Some(Style::Short);
            let short_identity = short && intl_name_is_code(&locale, "ss", script.as_str());
            let name = if short_identity { Some(script.to_string()) } else { names.of(script).map(str::to_string) };
            found(name.or_else(|| intl_name_is_code(&locale, "s", script.as_str()).then(|| script.to_string())), script.to_string())
        }
        "currency" => {
            if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
                return json!({"e": 1}).to_string();
            }
            let upper = code.to_ascii_uppercase();
            found(intl_currency_display_name(&locale, &upper), upper)
        }
        "calendar" | "dateTimeField" => match intl_display_names_table(&locale, kind, style, code) {
            Err(()) => json!({"e": 1}).to_string(),
            Ok(name) => found(name, code.to_string()),
        },
        _ => json!({"e": 1}).to_string(),
    }
}

/// Structurally valid `unicode_language_id` (no extensions), canonicalised like `Intl.getCanonicalLocales`.
fn intl_display_language_id(code: &str) -> Option<icu_locale::LanguageIdentifier> {
    if code.is_empty() || code.contains('_') {
        return None;
    }
    let id = icu_locale::LanguageIdentifier::try_from_str(code).ok()?;
    Some(id)
}

/// ICU's `LocaleDisplayNames::localeDisplayName` (UTS 35 locale display name algorithm): the longest dialect name for
/// `language[_script][_region]`, then the remaining script/region/variants as qualifiers in the locale's own
/// `localePattern`/`localeSeparator`. `None` when CLDR has no name for the language.
fn intl_language_display_name(locale: &icu_locale::Locale, id: &icu_locale::LanguageIdentifier, short: bool, standard: bool) -> Option<String> {
    use icu_experimental::displaynames::provider::{
        LanguageDisplayNamesV1, LocaleDisplayNamesV1, RegionDisplayNamesV1, ScriptDisplayNamesV1, VariantDisplayNamesV1,
    };
    use icu_provider::prelude::*;
    let provider = &thaw_icu_data::ThawIcuDataProvider;
    let data_locale = DataLocale::from(locale);
    let request = || DataRequest { id: DataIdentifierBorrowed::for_locale(&data_locale), ..Default::default() };
    let locale_names = DataProvider::<LocaleDisplayNamesV1>::load(provider, request()).ok()?.payload;
    let language_names = DataProvider::<LanguageDisplayNamesV1>::load(provider, request()).ok()?.payload;
    let script_names = DataProvider::<ScriptDisplayNamesV1>::load(provider, request()).ok()?.payload;
    let region_names = DataProvider::<RegionDisplayNamesV1>::load(provider, request()).ok()?.payload;
    let variant_names = DataProvider::<VariantDisplayNamesV1>::load(provider, request()).ok()?.payload;

    let mut script = id.script;
    let mut region = id.region;
    let mut name: Option<String> = None;
    if !standard {
        let lookup = |candidate: icu_locale::LanguageIdentifier| {
            let data = locale_names.get();
            let first = if short { data.short_names.get_by(|key| candidate.strict_cmp(key).reverse()) } else { None };
            first.or_else(|| data.names.get_by(|key| candidate.strict_cmp(key).reverse())).map(str::to_string)
        };
        // ICU tries one dialect key: `lang_script_region` when both qualifiers exist, else the single qualifier's.
        if script.is_some() && region.is_some() {
            name = lookup(icu_locale::LanguageIdentifier::from((id.language, script, region)));
            if name.is_some() {
                script = None;
                region = None;
            }
        } else if script.is_some() {
            name = lookup(icu_locale::LanguageIdentifier::from((id.language, script, None)));
            if name.is_some() {
                script = None;
            }
        } else if region.is_some() {
            name = lookup(icu_locale::LanguageIdentifier::from((id.language, None, region)));
            if name.is_some() {
                region = None;
            }
        }
    }
    let name = name.or_else(|| {
        let data = language_names.get();
        let key = id.language.to_tinystr().to_unvalidated();
        let first = if short { data.short_names.get(&key) } else { None };
        first.or_else(|| data.names.get(&key)).map(str::to_string)
    })?;
    let mut qualifiers: Vec<String> = Vec::new();
    if let Some(script) = script {
        let key = script.to_tinystr().to_unvalidated();
        let data = script_names.get();
        let first = if short { data.short_names.get(&key) } else { None };
        let identity = (short && intl_name_is_code(locale, "ss", script.as_str())).then(|| script.to_string());
        qualifiers.push(identity.or_else(|| first.or_else(|| data.names.get(&key)).map(str::to_string)).unwrap_or_else(|| script.to_string()));
    }
    if let Some(region) = region {
        let key = region.to_tinystr().to_unvalidated();
        let data = region_names.get();
        let first = if short { data.short_names.get(&key) } else { None };
        let identity = (short && intl_name_is_code(locale, "rs", region.as_str())).then(|| region.to_string());
        qualifiers.push(identity.or_else(|| first.or_else(|| data.names.get(&key)).map(str::to_string)).unwrap_or_else(|| region.to_string()));
    }
    for variant in id.variants.iter() {
        let key = variant.to_tinystr().to_unvalidated();
        qualifiers.push(variant_names.get().names.get(&key).map_or_else(|| variant.to_string(), str::to_string));
    }
    if qualifiers.is_empty() {
        return Some(name);
    }
    let tag = locale.to_string();
    let (pattern, separator) = thaw_icu_data::locale_display_patterns(&tag)
        .or_else(|| thaw_icu_data::locale_display_patterns(resolve_curated_locale(&locale.id)))
        .unwrap_or(("{0} ({1})", "{0}, {1}"));
    let mut joined = qualifiers[0].clone();
    for qualifier in &qualifiers[1..] {
        joined = separator.replacen("{0}", &joined, 1).replacen("{1}", qualifier, 1);
    }
    Some(pattern.replacen("{0}", &name, 1).replacen("{1}", &joined, 1))
}

/// Whether CLDR's name for `code` is the code itself (icu4x prunes those from its baked names).
fn intl_name_is_code(locale: &icu_locale::Locale, kind: &str, code: &str) -> bool {
    let entry = format!("{kind}:{code}");
    thaw_icu_data::display_name_identities(&locale.to_string())
        .or_else(|| thaw_icu_data::display_name_identities(resolve_curated_locale(&locale.id)))
        .is_some_and(|list| list.contains(&entry.as_str()))
}

fn intl_currency_display_name(locale: &icu_locale::Locale, code: &str) -> Option<String> {
    use icu_experimental::dimension::provider::currency::displayname::CurrencyDisplaynameV1;
    use icu_provider::prelude::*;
    let attributes = DataMarkerAttributes::try_from_str(code).ok()?;
    let data_locale = DataLocale::from(locale);
    let response = DataProvider::<CurrencyDisplaynameV1>::load(
        &thaw_icu_data::ThawIcuDataProvider,
        DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(attributes, &data_locale),
            ..Default::default()
        },
    )
    .ok()?;
    Some(response.payload.get().to_string())
}

fn intl_display_names_table(locale: &icu_locale::Locale, kind: &str, style: &str, code: &str) -> Result<Option<String>, ()> {
    let tables = thaw_icu_data::display_names(&locale.to_string())
        .or_else(|| thaw_icu_data::display_names(resolve_curated_locale(&locale.id)));
    if kind == "calendar" {
        // A Unicode `type` value: 3-8 alphanumerics per `-`-separated segment.
        let valid = !code.is_empty()
            && code.split('-').all(|part| (3..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric()));
        if !valid {
            return Err(());
        }
        let key = match code {
            "gregory" => "gregorian",
            "ethioaa" => "ethiopic-amete-alem",
            "islamicc" => "islamic-civil",
            other => other,
        };
        return Ok(tables.and_then(|(calendars, _)| calendars.iter().find(|(name, _)| *name == key).map(|(_, v)| v.to_string())));
    }
    let key = match code {
        "era" | "year" | "quarter" | "month" | "weekday" | "day" | "hour" | "minute" | "second" => code,
        "weekOfYear" => "week",
        "dayPeriod" => "dayperiod",
        "timeZoneName" => "zone",
        _ => return Err(()),
    };
    let suffixed = match style {
        "short" => format!("{key}-short"),
        "narrow" => format!("{key}-narrow"),
        _ => key.to_string(),
    };
    Ok(tables.and_then(|(_, fields)| fields.iter().find(|(name, _)| *name == suffixed).map(|(_, v)| v.to_string())))
}
