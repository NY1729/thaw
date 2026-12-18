// Real BCP-47 locale resolution for `Intl` (`thaw-js/src/web/intl.js`),
// backed by `icu4x` + `thaw-icu-data`'s curated CLDR dataset -- see
// `docs/design/intl-polyfill.md`'s "Real CLDR data via icu4x" section.
//
// Every `Intl.*` constructor's `locale` argument is resolved through this
// one native primitive before anything locale-sensitive happens: it turns
// an arbitrary requested BCP-47 tag into the *curated* locale actually
// used for data lookups (this crate only ships baked data for a fixed,
// ~41-tag list -- `thaw-icu-data/src/lib.rs`'s doc comment has the exact
// list and the reasoning behind each entry), plus the resolved
// calendar/numbering-system/collation Unicode extension subtags. A tag
// outside the curated list degrades gracefully to the nearest curated
// ancestor (matching language, then matching language+region ignoring
// script, then language+script ignoring region, then bare language),
// finally `en-US` -- never a thrown error, matching this polyfill's
// existing graceful-degradation philosophy (an unrecognized `timeZone`
// is the one thing that legitimately throws, per `intl.rs`).
//
// Default calendar/numbering-system resolution here is deliberately
// simple (`"gregory"`/`"latn"` unless the request's own `-u-ca-`/`-u-nu-`
// subtag says otherwise) -- a locale-appropriate default calendar (e.g.
// real Node's `th-TH` defaults to `"buddhist"`) is M5's job, once
// non-Gregorian `DateTimeFormatter` support exists to make that
// meaningful; `thaw-icu-data` already vendors the `CalendarPreferredV1`
// marker M5 will need for it.

const CURATED_LOCALES: &[&str] = &[
    "en-US", "en-GB", "es", "es-419", "fr", "de", "it", "pt", "pt-BR", "nl", "sv", "pl", "ru",
    "uk", "tr", "ar", "ar-SA", "he", "hi", "bn", "ja", "ko", "zh-Hans", "zh-Hant", "th", "vi",
    "id", "ms", "fil", "el", "ro", "cs", "hu", "da", "fi", "nb", "ca", "hr", "sk", "bg",
    "fa",
];

/// Region variants of curated languages that carry their own data (decimal symbols, date names
/// and patterns, ...). Requests for them use the region (`ar-EG`, `en-AU`); the generated tables
/// store them as a diff against the nearest curated sibling. Keep in sync with the datagen list in
/// `thaw-icu-data/src/lib.rs` and `tools/gen_datetime_skeletons.py`.
const REGION_LOCALES: &[&str] = &[
    "en-AU", "en-CA", "en-IN", "en-NZ", "en-ZA", "en-IE", "en-SG", "en-001", "es-MX", "es-AR",
    "es-CO", "es-CL", "es-US", "fr-CA", "fr-CH", "fr-BE", "de-AT", "de-CH", "pt-PT", "zh-HK",
    "nl-BE", "it-CH", "ar-EG", "ar-AE", "ar-MA", "ar-IQ", "ar-DZ", "ar-TN", "ar-JO", "ar-KW",
    "ar-LB", "ar-QA", "ar-OM", "ar-YE", "ar-SY", "ar-SD", "ar-LY", "ru-UA", "sv-FI",
];

const DEFAULT_CURATED_LOCALE: &str = "en-US";

// Not cached in a `static`: `LocaleExpander`'s `DataPayload` type isn't
// `Sync` (one of its internal cart variants, unused by our baked-data
// path, is `Rc`-based), and constructing it is cheap regardless -- it
// only wraps references into `thaw-icu-data`'s already-`'static` baked
// tables, no I/O or allocation of its own.
fn locale_expander() -> icu_locale::LocaleExpander {
    icu_locale::LocaleExpander::try_new_common_unstable(&thaw_icu_data::ThawIcuDataProvider)
        .expect("thaw-icu-data should carry locale likely-subtags data")
}

/// Likely-subtags expansion plus the two cases the baked data leaves out: `nb` (stored under its alias `no`) and
/// `und` (CLDR's `und` -> `en-Latn-US`).
fn maximize_likely(expander: &icu_locale::LocaleExpander, id: &mut icu_locale::LanguageIdentifier) {
    expander.maximize(id);
    if id.region.is_some() {
        return;
    }
    if id.language.as_str() == "nb" {
        let mut alias = id.clone();
        alias.language = icu_locale::subtags::language!("no");
        expander.maximize(&mut alias);
        id.script = alias.script;
        id.region = alias.region;
    } else if id.language.is_unknown() && id.script.is_none() {
        if let Ok(en) = icu_locale::LanguageIdentifier::try_from_str("en-Latn-US") {
            *id = en;
        }
    }
}

/// `(language, script, region)` of a tag's *maximized* form -- script/
/// region are empty strings when likely-subtags expansion doesn't fill
/// them in (shouldn't happen for a valid `language` subtag, but a plain
/// string comparison stays simple either way).
/// The expander with the extended (rare-language) likely-subtags data, for `Intl.Locale` itself; the formatters
/// only need the common set and do not pay for the extended table.
fn locale_expander_extended() -> icu_locale::LocaleExpander {
    icu_locale::LocaleExpander::try_new_extended_unstable(&thaw_icu_data::ThawIcuDataProvider)
        .expect("thaw-icu-data should carry the extended locale likely-subtags data")
}

fn maximized_triple(id: &icu_locale::LanguageIdentifier) -> (String, String, String) {
    let mut id = id.clone();
    locale_expander().maximize(&mut id);
    (
        id.language.to_string(),
        id.script.map(|s| s.to_string()).unwrap_or_default(),
        id.region.map(|r| r.to_string()).unwrap_or_default(),
    )
}

/// Resolves an arbitrary requested tag to one of `CURATED_LOCALES`,
/// falling back progressively rather than ever failing -- see this
/// file's own doc comment for the exact fallback order.
fn resolve_curated_locale(requested: &icu_locale::LanguageIdentifier) -> &'static str {
    let (req_lang, req_script, req_region) = maximized_triple(requested);
    let curated: Vec<(&'static str, (String, String, String))> = CURATED_LOCALES
        .iter()
        .map(|tag| {
            let id: icu_locale::LanguageIdentifier =
                tag.parse().expect("CURATED_LOCALES entries must be valid tags");
            (*tag, maximized_triple(&id))
        })
        .collect();

    // (a) exact language+script+region match.
    if let Some((tag, _)) = curated
        .iter()
        .find(|(_, (lang, script, region))| *lang == req_lang && *script == req_script && *region == req_region)
    {
        return tag;
    }
    // (b) language+region match, ignoring script.
    if let Some((tag, _)) = curated
        .iter()
        .find(|(_, (lang, _, region))| *lang == req_lang && *region == req_region)
    {
        return tag;
    }
    // (c) language+script match, ignoring region.
    if let Some((tag, _)) = curated
        .iter()
        .find(|(_, (lang, script, _))| *lang == req_lang && *script == req_script)
    {
        return tag;
    }
    // (d) bare language match.
    if let Some((tag, _)) = curated.iter().find(|(_, (lang, _, _))| *lang == req_lang) {
        return tag;
    }
    DEFAULT_CURATED_LOCALE
}

/// The locale to request data with: the nearest curated locale, narrowed to the requested region
/// when it has the same language (`ar-EG` -> `ar-EG`, `en-AU` -> `en-AU`, `de-AT` -> `de-AT`).
/// The baked provider falls back through the locale parents (`en-AU` -> `en-001` -> `en`), so a
/// region without its own entries still resolves, now to the regional parent instead of the
/// curated sibling (`en-AU` used to format as `en-US`). A different language keeps the curated
/// locale, as before.
fn data_locale(requested: &icu_locale::Locale) -> icu_locale::Locale {
    let mut locale: icu_locale::Locale =
        resolve_curated_locale(&requested.id).parse().expect("resolve_curated_locale returns a valid tag");
    if locale.id.language == requested.id.language && requested.id.region.is_some() {
        locale.id.region = requested.id.region;
    }
    locale
}

/// Tag of the skeleton/hour-cycle tables for `requested`: its own region tag when it is one of the
/// `REGION_LOCALES`, else the nearest curated locale.
pub(crate) fn skeleton_locale_tag(requested: &icu_locale::Locale) -> String {
    if let Some(region) = requested.id.region {
        let tag = format!("{}-{}", requested.id.language, region);
        if REGION_LOCALES.contains(&tag.as_str()) {
            return tag;
        }
    }
    resolve_curated_locale(&requested.id).to_string()
}

fn json_string_or_null(value: Option<&str>) -> String {
    value
        .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()))
        .unwrap_or_else(|| "null".to_string())
}

/// The Unicode extension keywords ECMA-402 cares about, each falling
/// back to the ECMA-402 default when the tag doesn't specify one --
/// *not* a locale-appropriate default (e.g. real Node's `th-TH` defaults
/// to `"buddhist"`, not `"gregory"`); that's M5's job, once
/// non-Gregorian `DateTimeFormatter` support exists to make a real
/// per-locale default calendar meaningful (`thaw-icu-data` already
/// vendors the `CalendarPreferredV1` marker M5 will need for it).
struct UnicodeKeywords {
    calendar: String,
    numbering_system: String,
    collation: Option<String>,
}

fn unicode_keywords(locale: &icu_locale::Locale) -> UnicodeKeywords {
    let get = |key: &str| {
        locale
            .extensions
            .unicode
            .keywords
            .get(&key.parse().expect("a 2-letter ASCII key is a valid unicode extension key"))
            .map(|value| value.to_string())
    };
    UnicodeKeywords {
        calendar: get("ca").unwrap_or_else(|| "gregory".to_string()),
        numbering_system: get("nu").unwrap_or_else(|| "latn".to_string()),
        collation: get("co"),
    }
}

/// `__thaw_intl_locale_parse(tag)`: the requested tag's own canonical
/// identity -- `{"valid":true,"language":..,"script":..,"region":..,
/// "calendar":..,"numberingSystem":..,"collation":..}`, or
/// `{"valid":false}` for a tag that doesn't parse as BCP-47 syntax (a
/// `RangeError` in `Intl.Locale`'s constructor). Deliberately **not**
/// resolved against the curated locale list -- `Intl.Locale` is a pure
/// BCP-47/likely-subtags identity object in real ECMA-402, entirely
/// independent of which locales this polyfill actually ships formatting
/// data for (confirmed against real Node: `new Intl.Locale("zz-Zzzz-
/// ZZ")` doesn't throw, and `new Intl.Locale("ja").script` is `null`,
/// *not* auto-maximized to `"Jpan"` -- `maximize()`/`minimize()` are
/// separate, explicit methods). `calendar`/`numberingSystem`/`collation`
/// are `null` (JS `undefined`, per real `Intl.Locale`) when the tag
/// doesn't specify them -- unlike `intl_locale_resolve_json`, this does
/// **not** fill in an ECMA-402 default, since real `new Intl.Locale
/// ("de").calendar` is `undefined`, not `"gregory"` (confirmed against
/// real Node). Use `intl_locale_resolve_json` instead when a *formatter*
/// needs a concrete calendar/numbering system to pick data with.
fn intl_locale_parse_json(tag: &str) -> String {
    let Some(locale) = parse_bcp47(tag) else {
        return r#"{"valid":false}"#.to_string();
    };
    let get = |key: &str| {
        locale
            .extensions
            .unicode
            .keywords
            .get(&key.parse().expect("a 2-letter ASCII key is a valid unicode extension key"))
            .map(|value| value.to_string())
    };
    format!(
        r#"{{"valid":true,"tag":{},"baseName":{},"language":"{}","script":{},"region":{},"calendar":{},"numberingSystem":{},"collation":{},"hourCycle":{},"caseFirst":{},"numeric":{}}}"#,
        serde_json::to_string(&locale.to_string()).unwrap(),
        serde_json::to_string(&locale.id.to_string()).unwrap(),
        locale.id.language,
        json_string_or_null(locale.id.script.as_ref().map(|s| s.as_str())),
        json_string_or_null(locale.id.region.as_ref().map(|r| r.as_str())),
        json_string_or_null(get("ca").as_deref()),
        json_string_or_null(get("nu").as_deref()),
        json_string_or_null(get("co").as_deref()),
        json_string_or_null(get("hc").as_deref()),
        json_string_or_null(get("kf").as_deref()),
        json_string_or_null(get("kn").as_deref()),
    )
}

/// BCP-47 separates subtags with `-` only; icu4x's lenient parser also takes `_` (`en_US`),
/// which `Intl.Locale` and `Intl.getCanonicalLocales` must reject.
fn parse_bcp47(tag: &str) -> Option<icu_locale::Locale> {
    use std::str::FromStr;
    if tag.contains('_') {
        return None;
    }
    let mut locale = icu_locale::Locale::from_str(tag).ok()?;
    canonicalize_locale(&mut locale);
    Some(locale)
}

/// UTS #35 canonicalization (`iw` -> `he`, `sr-CS` -> `sr-RS`, `cmn` -> `zh`, deprecated variants and regions)
/// of the language identifier, plus the Unicode extension values CLDR renames (`ca-islamicc`,
/// `ks-primary`, `kn-true`).
fn canonicalize_locale(locale: &mut icu_locale::Locale) {
    thread_local! {
        static CANONICALIZER: Option<icu_locale::LocaleCanonicalizer<icu_locale::LocaleExpander>> =
            icu_locale::LocaleCanonicalizer::try_new_extended_unstable(&thaw_icu_data::ThawIcuDataProvider).ok();
    }
    // The baked data carries every marker the canonicalizer needs; without it the tag stays as parsed.
    CANONICALIZER.with(|canonicalizer| {
        if let Some(canonicalizer) = canonicalizer {
            canonicalizer.canonicalize(locale);
        }
    });
    use icu_locale::extensions::unicode::key;
    let rename = |locale: &mut icu_locale::Locale, key: icu_locale::extensions::unicode::Key, from: &str, to: &str| {
        let Some(current) = locale.extensions.unicode.keywords.get(&key) else { return };
        if current.to_string() == from {
            if let Ok(new) = to.parse::<icu_locale::extensions::unicode::Value>() {
                locale.extensions.unicode.keywords.set(key, new);
            }
        }
    };
    rename(locale, key!("ca"), "islamicc", "islamic-civil");
    rename(locale, key!("ca"), "ethiopic-amete-alem", "ethioaa");
    rename(locale, key!("ks"), "primary", "level1");
    rename(locale, key!("ks"), "secondary", "level2");
    rename(locale, key!("ks"), "tertiary", "level3");
    rename(locale, key!("ks"), "quaternary", "level4");
    rename(locale, key!("ks"), "identical", "identic");
    // A boolean key's `yes`/`true` is the key's default: `en-u-kb-yes` -> `en-u-kb`.
    for boolean in [key!("kb"), key!("kc"), key!("kh"), key!("kk"), key!("kn")] {
        rename(locale, boolean, "yes", "");
        rename(locale, boolean, "true", "");
    }
    // The `posix` variant is `-u-va-posix`.
    if let Ok(posix) = icu_locale::subtags::Variant::try_from_str("posix") {
        if locale.id.variants.contains(&posix) {
            let remaining: Vec<_> = locale.id.variants.iter().copied().filter(|variant| *variant != posix).collect();
            locale.id.variants = icu_locale::subtags::Variants::from_vec_unchecked(remaining);
            if let Ok(value) = "posix".parse::<icu_locale::extensions::unicode::Value>() {
                locale.extensions.unicode.keywords.set(key!("va"), value);
            }
        }
    }
}

/// `__thaw_intl_locale_resolve(tag)`: resolves a requested BCP-47 tag to
/// `{"valid":true,"locale":"<curated tag>","language":..,"script":..,
/// "region":..,"calendar":..,"numberingSystem":..,"collation":..}`, or
/// `{"valid":false}` only for a tag that doesn't even parse as BCP-47
/// syntax. An *internal* primitive for formatters (`DateTimeFormat`/
/// `NumberFormat`/etc, M4+) to pick which curated dataset to render
/// with -- not what `Intl.Locale` itself reports (see
/// `intl_locale_parse_json`'s doc comment for that distinction). A tag
/// outside the curated list degrades gracefully to the nearest curated
/// ancestor (matching language, then matching language+region ignoring
/// script, then language+script ignoring region, then bare language),
/// finally `en-US` -- never fails, matching this polyfill's existing
/// graceful-degradation philosophy (an unrecognized `timeZone` is the
/// one thing that legitimately throws, per `intl.rs`).
fn intl_locale_resolve_json(tag: &str) -> String {
    let Some(locale) = parse_bcp47(tag) else {
        return r#"{"valid":false}"#.to_string();
    };
    let curated_tag = resolve_curated_locale(&locale.id);
    let curated_id: icu_locale::LanguageIdentifier =
        curated_tag.parse().expect("resolve_curated_locale returns a valid tag");
    let keywords = unicode_keywords(&locale);

    format!(
        r#"{{"valid":true,"locale":"{}","language":"{}","script":{},"region":{},"calendar":"{}","numberingSystem":"{}","collation":{}}}"#,
        curated_tag,
        curated_id.language,
        json_string_or_null(curated_id.script.as_ref().map(|s| s.as_str())),
        json_string_or_null(curated_id.region.as_ref().map(|r| r.as_str())),
        keywords.calendar,
        keywords.numbering_system,
        json_string_or_null(keywords.collation.as_deref()),
    )
}

/// `__thaw_intl_locale_maximize(tag)`: BCP-47 likely-subtags expansion
/// (`Intl.Locale.prototype.maximize()`, M3) -- `{"valid":true,
/// "language":..,"script":..,"region":..}` or `{"valid":false}` for a
/// tag that doesn't parse.
fn intl_locale_maximize_json(tag: &str) -> String {
    intl_locale_transform_json(tag, |expander, id| {
        maximize_likely(expander, id);
    })
}

/// `__thaw_intl_locale_minimize(tag)`: the converse of `maximize` --
/// drops the script/region subtags that are already implied by the
/// language alone (`Intl.Locale.prototype.minimize()`, M3).
fn intl_locale_minimize_json(tag: &str) -> String {
    intl_locale_transform_json(tag, |expander, id| {
        // CLDR "Remove Likely Subtags" starts from the maximized form: `und` is `en-Latn-US`, which removes to `en`.
        if id.language.is_unknown() && id.script.is_none() && id.region.is_none() {
            maximize_likely(expander, id);
        }
        expander.minimize(id);
    })
}

fn intl_locale_transform_json(
    tag: &str,
    transform: impl FnOnce(&icu_locale::LocaleExpander, &mut icu_locale::LanguageIdentifier),
) -> String {
    let Some(mut locale) = parse_bcp47(tag) else {
        return r#"{"valid":false}"#.to_string();
    };
    transform(&locale_expander_extended(), &mut locale.id);
    format!(
        r#"{{"valid":true,"tag":{},"language":"{}","script":{},"region":{}}}"#,
        serde_json::to_string(&locale.to_string()).unwrap(),
        locale.id.language,
        json_string_or_null(locale.id.script.as_ref().map(|s| s.as_str())),
        json_string_or_null(locale.id.region.as_ref().map(|r| r.as_str())),
    )
}

/// `__thaw_intl_locale_data(baseName)`: the data behind `Intl.Locale`'s `calendars`, `collations`, `hourCycles`,
/// `numberingSystems`, `textInfo`, `timeZones` and `weekInfo` getters for a locale without Unicode extensions
/// (the caller substitutes a `-u-ca/co/hc/nu` value when the tag has one).
fn intl_locale_data_json(tag: &str) -> String {
    use serde_json::json;
    let Some(locale) = parse_bcp47(tag) else {
        return r#"{"valid":false}"#.to_string();
    };
    let mut maximized = locale.id.clone();
    maximize_likely(&locale_expander_extended(), &mut maximized);
    let language = locale.id.language.to_string();
    let script = maximized.script.map(|s| s.to_string());
    // The tag's own region when it has one (`en-ZZ` stays `ZZ`, whose data is the world default), else the likely one.
    let region = locale
        .id
        .region
        .or(maximized.region)
        .map(|r| r.to_string())
        .unwrap_or_else(|| "001".to_string());
    // `lang-Script-Region`, `lang-Script`, `lang` of the maximized tag, then the tag's own chain.
    let mut chain: Vec<String> = Vec::new();
    if let (Some(script), Some(region)) = (&script, maximized.region) {
        chain.push(format!("{language}-{script}-{region}"));
    }
    if let Some(script) = &script {
        chain.push(format!("{language}-{script}"));
    }
    if let Some(region) = locale.id.region {
        chain.push(format!("{language}-{region}"));
    }
    chain.push(language.clone());

    let calendars: Vec<&str> = thaw_icu_data::calendar_preference(&region)
        .or_else(|| thaw_icu_data::calendar_preference("001"))
        .unwrap_or(&["gregory"])
        .to_vec();
    let mut collations: Vec<&str> = thaw_icu_data::collation_types("root").unwrap_or(&[]).to_vec();
    for entry in &chain {
        collations.extend_from_slice(thaw_icu_data::collation_types(entry).unwrap_or(&[]));
    }
    collations.sort_unstable();
    collations.dedup();
    // The locale's own time pattern (curated/region tables) decides; otherwise the region's CLDR preference.
    // A `001` ("world") region has no preference of its own, so the language's curated one applies (`en-001` is h12).
    let explicit_region = locale.id.region.map(|r| r.to_string());
    let exact_tag = explicit_region.as_ref().map(|r| format!("{language}-{r}"));
    let hour_cycle = exact_tag
        .as_deref()
        .and_then(thaw_icu_data::preferred_hour_cycle)
        .or_else(|| match explicit_region.as_deref() {
            None | Some("001") => {
                let curated = resolve_curated_locale(&locale.id);
                // `resolve_curated_locale` falls back to en-US for languages it doesn't carry.
                if curated.split('-').next() == Some(language.as_str()) {
                    thaw_icu_data::preferred_hour_cycle(curated)
                } else {
                    None
                }
            }
            Some(r) => thaw_icu_data::region_hour_cycle(r),
        })
        .or_else(|| thaw_icu_data::region_hour_cycle(&region))
        .or_else(|| thaw_icu_data::region_hour_cycle("001"))
        .unwrap_or("h23");
    let numbering = chain.iter().find_map(|entry| thaw_icu_data::default_numbering(entry)).unwrap_or("latn");
    let rtl = script.as_deref().is_some_and(|s| thaw_icu_data::RTL_SCRIPTS.contains(&s));
    let (first, weekend_start, weekend_end, minimal) = thaw_icu_data::week_data(&region)
        .or_else(|| thaw_icu_data::week_data("001"))
        .unwrap_or((1, 6, 7, 1));
    let mut weekend = vec![weekend_start];
    let mut day = weekend_start;
    while day != weekend_end {
        day = day % 7 + 1;
        weekend.push(day);
    }
    let zones = locale
        .id
        .region
        .map(|r| thaw_icu_data::region_time_zones(r.as_str()).unwrap_or(&[]));
    json!({
        "valid": true,
        "calendars": calendars,
        "collations": collations,
        "hourCycle": hour_cycle,
        "numberingSystem": numbering,
        "direction": if rtl { "rtl" } else { "ltr" },
        "timeZones": zones,
        "weekInfo": { "firstDay": first, "weekend": weekend, "minimalDays": minimal },
    })
    .to_string()
}
