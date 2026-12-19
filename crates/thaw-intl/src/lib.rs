//! Native (AOT) ECMA-402 subset: `String.prototype.localeCompare`,
//! `Number.prototype.toLocaleString` and `Date.prototype.toLocale*String`.
//!
//! The icu4x primitives (the `intl*.rs` files here, `include!`d below) are the ones the shared
//! `Intl` polyfill reaches through the `__thaw_intl_*` natives; this file only
//! adds the option resolution that polyfill does in JavaScript. thaw-cli links this
//! archive only when the generated program references a `thaw_intl_*` symbol.
//!
//! Calling convention: every string is a NUL-terminated WTF-8 pointer, `locales` is
//! the first requested tag ("" = process default), `opts` is `key=value` pairs
//! joined by U+001F, as lowered by thaw-hir's `lower_intl_arguments`.

#![allow(dead_code, clippy::too_many_arguments, clippy::manual_map)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, CStr};
use thaw_arena::wtf8_decode_utf16 as arena_wtf8_decode_utf16;

include!("intl.rs");
include!("intl_time_zone_names.rs");
include!("intl_locale.rs");
include!("intl_datetime_skeleton.rs");
include!("intl_datetime.rs");
include!("intl_number.rs");
include!("intl_number_style.rs");
include!("intl_collator.rs");
include!("intl_list.rs");
include!("intl_plurals.rs");
include!("intl_relative_time.rs");
include!("intl_segmenter.rs");
include!("intl_display_names.rs");

unsafe fn bytes<'a>(value: *const c_char) -> &'a [u8] {
    if value.is_null() {
        &[]
    } else {
        unsafe { CStr::from_ptr(value) }.to_bytes()
    }
}

unsafe fn text(value: *const c_char) -> String {
    wtf8_to_icu_text(unsafe { bytes(value) })
}

fn to_native(value: &str) -> *const c_char {
    thaw_arena::arena_string(value.as_bytes()).cast_const()
}

const HALF_EXPAND: fixed_decimal::SignedRoundingMode =
    fixed_decimal::SignedRoundingMode::Unsigned(fixed_decimal::UnsignedRoundingMode::HalfExpand);

type Options = HashMap<String, String>;

fn parse_options(raw: &str) -> Options {
    raw.split('\u{1f}')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// The first requested tag, else the process default (LC_ALL, LC_MESSAGES, LANG),
/// like Node's ICU default locale.
// ponytail: an invalid tag silently falls back to the default (Node throws RangeError).
fn resolve_locale(locales: &str) -> String {
    let requested = locales
        .split(',')
        .map(str::trim)
        .find(|tag| !tag.is_empty());
    if let Some(tag) = requested {
        if tag.parse::<icu_locale::Locale>().is_ok() {
            return tag.to_string();
        }
    }
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = std::env::var(name) else {
            continue;
        };
        let tag = value
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .replace('_', "-");
        if tag.is_empty() || tag == "C" || tag == "POSIX" {
            break;
        }
        if tag.parse::<icu_locale::Locale>().is_ok() {
            return tag;
        }
    }
    "en-US".to_string()
}

// ---------------------------------------------------------------- collation

thread_local! {
    // A sort calls compare O(n log n) times with one option set; building a collator
    // loads its data tables, so keep the last one.
    static COLLATOR: RefCell<Option<(String, Option<icu_collator::Collator>)>> = const { RefCell::new(None) };
}

/// `a.localeCompare(b, locales, options)`: negative, zero or positive.
///
/// # Safety
/// All pointers must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_compare(
    a: *const c_char,
    b: *const c_char,
    locales: *const c_char,
    opts: *const c_char,
) -> i32 {
    let (a, b) = unsafe { (bytes(a), bytes(b)) };
    if a == b {
        return 0;
    }
    let locale = resolve_locale(&unsafe { text(locales) });
    let raw = unsafe { text(opts) };
    let options = parse_options(&raw);
    let key = format!("{locale}\u{1f}{raw}");
    let (a_text, b_text) = (wtf8_to_icu_text(a), wtf8_to_icu_text(b));
    let order = COLLATOR.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let collator = intl_collator_build(
                &locale,
                options.get("sensitivity").map_or("variant", String::as_str),
                options
                    .get("ignorePunctuation")
                    .map(|value| value == "true"),
                options.get("numeric").map(|value| value == "true"),
                options.get("caseFirst").map_or("default", String::as_str),
                false,
            );
            *cell = Some((key, collator));
        }
        cell.as_ref()
            .and_then(|(_, collator)| collator.as_ref())
            .map(|collator| collator.as_borrowed().compare(&a_text, &b_text))
    });
    match order.unwrap_or_else(|| arena_wtf8_decode_utf16(a).cmp(&arena_wtf8_decode_utf16(b))) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

// ------------------------------------------------------------------- number

fn integer_option(options: &Options, key: &str) -> Option<i16> {
    options
        .get(key)?
        .parse::<f64>()
        .ok()
        .map(|value| value as i16)
}

/// The locale's NaN symbol: CLDR's `nan` differs from "NaN" in a few of the curated locales.
fn nan_symbol(locale: &str) -> &'static str {
    use std::str::FromStr;
    let Ok(requested) = icu_locale::Locale::from_str(locale) else {
        return "NaN";
    };
    match resolve_curated_locale(&requested.id) {
        "ru" => "не\u{a0}число",
        "ar" | "ar-SA" => "ليس\u{a0}رقمًا",
        "zh-Hant" => "非數值",
        "fi" => "epäluku",
        "fa" => "ناعدد",
        _ => "NaN",
    }
}

/// `UNITS` links the `style: "unit"` data (CLDR unit patterns, ~180 KB) in: only the `_unit` C exports set it, so
/// a program that formats no unit does not carry that table.
fn format_number<const UNITS: bool>(value: f64, locale: &str, options: &Options) -> String {
    format_number_in::<UNITS>(value, None, locale, options)
}

/// `format_number`, with the decimal digits given exactly (a BigInt) instead of read from the f64.
fn format_number_in<const UNITS: bool>(
    value: f64,
    exact: Option<&str>,
    locale: &str,
    options: &Options,
) -> String {
    if !value.is_finite() {
        // The symbol takes the place of the digits of a formatted stand-in, so the style, the currency, the
        // sign display and the locale's patterns apply to it as they do in ECMA-402. NaN carries no sign
        // except under `always`.
        let mut probe = options.clone();
        for key in [
            "minimumSignificantDigits",
            "maximumSignificantDigits",
            "minimumIntegerDigits",
        ] {
            probe.remove(key);
        }
        probe.insert("minimumFractionDigits".into(), "0".into());
        probe.insert("maximumFractionDigits".into(), "0".into());
        probe.insert("__nonFinite".into(), "1".into());
        if value.is_nan() && probe.get("signDisplay").map(String::as_str) != Some("always") {
            probe.insert("signDisplay".into(), "never".into());
        }
        let text = format_number::<UNITS>(
            if value == f64::NEG_INFINITY {
                -2.0
            } else {
                2.0
            },
            locale,
            &probe,
        );
        let symbol = if value.is_nan() {
            nan_symbol(locale)
        } else {
            "∞"
        };
        let start = text.find(|c: char| c.is_numeric()).unwrap_or(0);
        let end = text[start..]
            .find(|c: char| !c.is_numeric())
            .map_or(text.len(), |at| start + at);
        // a currency formatter pads to the currency's own fraction digits whatever the options say: drop them
        let mut end = end;
        let rest: Vec<char> = text[end..].chars().take(2).collect();
        if rest.len() == 2
            && !rest[0].is_whitespace()
            && !rest[0].is_alphanumeric()
            && rest[1].is_numeric()
        {
            end += rest[0].len_utf8();
            end += text[end..]
                .find(|c: char| !c.is_numeric())
                .unwrap_or(text.len() - end);
        }
        let (mut before, mut after) = (&text[..start], &text[end..]);
        // ICU's currency spacing puts a no-break space between a lettered currency (`USD`) and a digit only;
        // beside `NaN` or `∞` it is not inserted. A space that is part of the locale's own pattern stays.
        if options.get("style").map(String::as_str) == Some("currency") {
            let mut narrow = probe.clone();
            narrow.insert("currency".into(), "USD".into());
            narrow.insert("currencyDisplay".into(), "narrowSymbol".into());
            let pattern_has_space = format_number::<UNITS>(2.0, locale, &narrow).contains('\u{a0}');
            if !pattern_has_space {
                before = before.strip_suffix('\u{a0}').unwrap_or(before);
                after = after.strip_prefix('\u{a0}').unwrap_or(after);
            }
        }
        return format!("{before}{symbol}{after}");
    }
    if options.get("notation").map(String::as_str) == Some("compact") {
        // Decimal style only (the caller keeps other styles and digit options on the engine): the compact
        // pattern chooses the mantissa's precision, so the value goes in unrounded.
        let mut decimal: fixed_decimal::Decimal = exact
            .map_or_else(|| format!("{value}"), str::to_string)
            .parse()
            .unwrap_or_default();
        decimal.apply_sign_display(match options.get("signDisplay").map(String::as_str) {
            Some("never") => fixed_decimal::SignDisplay::Never,
            Some("always") => fixed_decimal::SignDisplay::Always,
            Some("exceptZero") => fixed_decimal::SignDisplay::ExceptZero,
            Some("negative") => fixed_decimal::SignDisplay::Negative,
            _ => fixed_decimal::SignDisplay::Auto,
        });
        let long = options.get("compactDisplay").map(String::as_str) == Some("long");
        return intl_compact_number(locale, &decimal.to_string(), long);
    }
    let style = options.get("style").map_or("decimal", String::as_str);
    let currency = options
        .get("currency")
        .map(|code| code.to_ascii_uppercase());
    let mut decimal: fixed_decimal::Decimal = exact
        .map_or_else(|| format!("{value}"), str::to_string)
        .parse()
        .unwrap_or_default();
    if style == "percent" {
        decimal.multiply_pow10(2);
    }
    let (default_min, default_max) = match style {
        "currency" => {
            let digits = currency
                .as_deref()
                .and_then(intl_currency_fraction_digits)
                .map_or(2, i16::from);
            (digits, digits)
        }
        "percent" => (0, 0),
        _ => (0, 3),
    };
    let min_sig = integer_option(options, "minimumSignificantDigits");
    let max_sig = integer_option(options, "maximumSignificantDigits");
    if min_sig.is_some() || max_sig.is_some() {
        let min_sig = min_sig.unwrap_or(1);
        let max_sig = max_sig.unwrap_or(21);
        if !decimal.absolute.is_zero() {
            // rounding at a position below the last digit would pad the number with zeros
            let position = decimal.absolute.nonzero_magnitude_start() - max_sig + 1;
            if position > *decimal.absolute.magnitude_range().start() {
                decimal.round_with_mode(position, HALF_EXPAND);
            }
        }
        let start = if decimal.absolute.is_zero() {
            0
        } else {
            decimal.absolute.nonzero_magnitude_start()
        };
        decimal.pad_end(start - min_sig + 1);
    } else {
        let min_frac = integer_option(options, "minimumFractionDigits");
        let max_frac = integer_option(options, "maximumFractionDigits");
        let min_frac_resolved =
            min_frac.unwrap_or_else(|| default_min.min(max_frac.unwrap_or(default_min)));
        let max_frac_resolved = max_frac.unwrap_or_else(|| default_max.max(min_frac_resolved));
        decimal.round_with_mode(-max_frac_resolved, HALF_EXPAND);
        decimal.pad_end(-min_frac_resolved);
    }
    decimal.pad_start(integer_option(options, "minimumIntegerDigits").unwrap_or(1));
    let sign_display = match options.get("signDisplay").map(String::as_str) {
        Some("never") => fixed_decimal::SignDisplay::Never,
        Some("always") => fixed_decimal::SignDisplay::Always,
        Some("exceptZero") => fixed_decimal::SignDisplay::ExceptZero,
        Some("negative") => fixed_decimal::SignDisplay::Negative,
        _ => fixed_decimal::SignDisplay::Auto,
    };
    decimal.apply_sign_display(sign_display);
    let digits = decimal.to_string();
    let grouping = !matches!(
        options.get("useGrouping").map(String::as_str),
        Some("false")
    );
    match style {
        "percent" => intl_percent_format(locale, &digits, grouping),
        "unit" if UNITS => options.get("unit").and_then(|unit| {
            let width = options.get("unitDisplay").map_or("short", String::as_str);
            if options.contains_key("__nonFinite") {
                intl_unit_format_non_finite(locale, &digits, unit, width, grouping)
            } else {
                intl_unit_format(locale, &digits, unit, width, grouping)
            }
        }),
        "currency" => currency.as_deref().and_then(|code| {
            let display = options
                .get("currencyDisplay")
                .map_or("symbol", String::as_str);
            // The currency formatter rounds and pads to the currency's own fraction digits, ignoring the
            // options. Take its pattern for a stand-in number and put the number formatted under the options
            // in the digits' place. (`name` display pluralises on the number: the caller keeps it to the
            // option-free case, where the formatter's own digits are the right ones.)
            let (sign, unsigned) = match digits.chars().next() {
                Some(c @ ('-' | '+')) => (c.to_string(), &digits[1..]),
                _ => (String::new(), digits.as_str()),
            };
            if display == "name" {
                return intl_currency_format(locale, &digits, code, display, grouping);
            }
            let template =
                intl_currency_format(locale, &format!("{sign}2"), code, display, grouping)?;
            let number = intl_number_format(locale, unsigned, grouping);
            let start = template.find(|c: char| c.is_numeric())?;
            let mut end = start
                + template[start..]
                    .find(|c: char| !c.is_numeric())
                    .unwrap_or(template.len() - start);
            let rest: Vec<char> = template[end..].chars().take(2).collect();
            if rest.len() == 2
                && !rest[0].is_whitespace()
                && !rest[0].is_alphanumeric()
                && rest[1].is_numeric()
            {
                end += rest[0].len_utf8();
                end += template[end..]
                    .find(|c: char| !c.is_numeric())
                    .unwrap_or(template.len() - end);
            }
            Some(format!(
                "{}{number}{}",
                &template[..start],
                &template[end..]
            ))
        }),
        _ => None,
    }
    .unwrap_or_else(|| intl_number_format(locale, &digits, grouping))
}

/// `value.toLocaleString(locales, options)` for a number.
///
/// # Safety
/// `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_number(
    value: f64,
    locales: *const c_char,
    opts: *const c_char,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&format_number::<false>(value, &locale, &options))
}

/// `thaw_intl_number` that also formats `style: "unit"` (the compiler picks it when an options literal has `unit`).
///
/// # Safety
/// `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_number_unit(
    value: f64,
    locales: *const c_char,
    opts: *const c_char,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&format_number::<true>(value, &locale, &options))
}

/// `bigint.toLocaleString(locales, options)`: the BigInt's decimal digits formatted exactly.
///
/// # Safety
/// `digits`, `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_number_text(
    digits: *const c_char,
    locales: *const c_char,
    opts: *const c_char,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&format_number_in::<false>(
        0.0,
        Some(&unsafe { text(digits) }),
        &locale,
        &options,
    ))
}

/// `thaw_intl_number_text` that also formats `style: "unit"`.
///
/// # Safety
/// `digits`, `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_number_text_unit(
    digits: *const c_char,
    locales: *const c_char,
    opts: *const c_char,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&format_number_in::<true>(
        0.0,
        Some(&unsafe { text(digits) }),
        &locale,
        &options,
    ))
}

/// `Intl.NumberFormat.prototype.formatToParts` for the styles `format_number` covers: the formatted text split
/// into typed parts. The group and decimal symbols are learned from a probe in the same locale and options, so
/// the split follows the locale's data rather than assuming `,` and `.`.
fn number_parts<const UNITS: bool>(value: f64, locale: &str, options: &Options) -> String {
    let text = format_number::<UNITS>(value, locale, options);
    let style = options.get("style").map_or("decimal", String::as_str);
    let mut parts: Vec<(&'static str, String)> = Vec::new();
    let compact = options.get("notation").map(String::as_str) == Some("compact");
    {
        let mut probe = options.clone();
        probe.insert("style".into(), "decimal".into());
        probe.insert("notation".into(), "standard".into());
        probe.insert("useGrouping".into(), "true".into());
        probe.insert("minimumFractionDigits".into(), "1".into());
        probe.insert("maximumFractionDigits".into(), "1".into());
        probe.remove("minimumSignificantDigits");
        probe.remove("maximumSignificantDigits");
        let sample: Vec<char> = format_number::<UNITS>(1111111.5, locale, &probe)
            .chars()
            .collect();
        let decimal = sample.len().checked_sub(2).map(|at| sample[at]);
        let group = sample.iter().copied().find(|c| !c.is_numeric());
        let mut seen_decimal = false;
        let mut pending = String::new();
        let flush = |pending: &mut String, parts: &mut Vec<(&'static str, String)>| {
            if pending.is_empty() {
                return;
            }
            let kind = if style == "currency" && !pending.chars().all(char::is_whitespace) {
                "currency"
            } else if style == "unit" && !pending.chars().all(char::is_whitespace) {
                "unit"
            } else if compact && !pending.chars().all(char::is_whitespace) {
                "compact"
            } else {
                "literal"
            };
            parts.push((kind, std::mem::take(pending)));
        };
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_numeric() {
                flush(&mut pending, &mut parts);
                let mut run = String::new();
                while i < chars.len() && chars[i].is_numeric() {
                    run.push(chars[i]);
                    i += 1;
                }
                parts.push((if seen_decimal { "fraction" } else { "integer" }, run));
                continue;
            }
            let nan: Vec<char> = nan_symbol(locale).chars().collect();
            if chars[i..].starts_with(&nan) {
                flush(&mut pending, &mut parts);
                parts.push(("nan", nan.iter().collect()));
                i += nan.len();
                continue;
            }
            let between_digits = i > 0
                && chars[i - 1].is_numeric()
                && chars.get(i + 1).is_some_and(|next| next.is_numeric());
            let single = match c {
                _ if between_digits && Some(c) == decimal && !seen_decimal => {
                    seen_decimal = true;
                    Some("decimal")
                }
                _ if between_digits && Some(c) == group && !seen_decimal => Some("group"),
                '-' | '\u{2212}' => Some("minusSign"),
                '+' => Some("plusSign"),
                '%' if style != "unit" => Some("percentSign"),
                '\u{221e}' => Some("infinity"),
                _ if c.is_whitespace() && pending.is_empty() => Some("literal"),
                _ => None,
            };
            match single {
                Some(kind) => {
                    flush(&mut pending, &mut parts);
                    parts.push((kind, c.to_string()));
                }
                None => pending.push(c),
            }
            i += 1;
        }
        flush(&mut pending, &mut parts);
    }
    parts
        .into_iter()
        .map(|(kind, value)| format!("{kind}\u{1f}{value}"))
        .collect::<Vec<_>>()
        .join("\u{1e}")
}

/// `Intl.NumberFormat(locales, options).formatToParts(value)` as `type US value` records joined by RS (the
/// generated class splits them; decoding JSON would pull the engine's JSON machinery into the program).
///
/// # Safety
/// `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_number_parts(
    value: f64,
    locales: *const c_char,
    opts: *const c_char,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&number_parts::<false>(value, &locale, &options))
}

/// `thaw_intl_number_parts` that also formats `style: "unit"`.
///
/// # Safety
/// `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_number_parts_unit(
    value: f64,
    locales: *const c_char,
    opts: *const c_char,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&number_parts::<true>(value, &locale, &options))
}

// --------------------------------------------------------------------- date

fn local_time_zone() -> String {
    if let Ok(name) = std::env::var("TZ") {
        let name = name.trim_start_matches(':');
        if !name.is_empty() {
            return name.to_string();
        }
    }
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|target| {
            let target = target.to_string_lossy().into_owned();
            target
                .split_once("zoneinfo/")
                .map(|(_, name)| name.to_string())
        })
        .unwrap_or_else(|| "UTC".to_string())
}

fn parts_text(parts_json: &str) -> Option<String> {
    let parts: serde_json::Value = serde_json::from_str(parts_json).ok()?;
    let parts = parts.as_array().filter(|parts| !parts.is_empty())?;
    Some(
        parts
            .iter()
            .filter_map(|part| part["value"].as_str())
            .collect(),
    )
}

/// `ToDateTimeOptions` (ECMA-402 11.1.1): `required`/`defaults` are 0 = any/all,
/// 1 = date, 2 = time.
fn resolve_date_fields(options: &mut Options, kind: i32) {
    const DATE: [&str; 4] = ["weekday", "year", "month", "day"];
    const TIME: [&str; 5] = [
        "dayPeriod",
        "hour",
        "minute",
        "second",
        "fractionalSecondDigits",
    ];
    let styled = options.contains_key("dateStyle") || options.contains_key("timeStyle");
    if styled {
        let date: &[(&str, &str)] = match options.get("dateStyle").map(String::as_str) {
            Some("full") => &[
                ("weekday", "long"),
                ("year", "numeric"),
                ("month", "long"),
                ("day", "numeric"),
            ],
            Some("long") => &[("year", "numeric"), ("month", "long"), ("day", "numeric")],
            Some("medium") => &[("year", "numeric"), ("month", "short"), ("day", "numeric")],
            Some(_) => &[
                ("year", "2-digit"),
                ("month", "numeric"),
                ("day", "numeric"),
            ],
            None => &[],
        };
        let time: &[(&str, &str)] = match options.get("timeStyle").map(String::as_str) {
            Some("full") => &[
                ("hour", "numeric"),
                ("minute", "2-digit"),
                ("second", "2-digit"),
                ("timeZoneName", "long"),
            ],
            Some("long") => &[
                ("hour", "numeric"),
                ("minute", "2-digit"),
                ("second", "2-digit"),
                ("timeZoneName", "short"),
            ],
            Some("medium") => &[
                ("hour", "numeric"),
                ("minute", "2-digit"),
                ("second", "2-digit"),
            ],
            Some(_) => &[("hour", "numeric"), ("minute", "2-digit")],
            None => &[],
        };
        for (key, value) in date.iter().chain(time) {
            options.insert((*key).to_string(), (*value).to_string());
        }
        return;
    }
    let has = |keys: &[&str]| keys.iter().any(|key| options.contains_key(*key));
    let need_defaults = !((kind != 2 && has(&DATE)) || (kind != 1 && has(&TIME)));
    if need_defaults {
        let mut fill = |keys: &[&str]| {
            for key in keys {
                options.insert((*key).to_string(), "numeric".to_string());
            }
        };
        if kind != 2 {
            fill(&["year", "month", "day"]);
        }
        if kind != 1 {
            fill(&["hour", "minute", "second"]);
        }
    }
}

fn offset_string(offset_minutes: i64, two_digit_hour: bool) -> String {
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let absolute = offset_minutes.abs();
    let (hours, minutes) = (absolute / 60, absolute % 60);
    let hour = if two_digit_hour {
        format!("{hours:02}")
    } else {
        hours.to_string()
    };
    let minute = if two_digit_hour || minutes != 0 {
        format!(":{minutes:02}")
    } else {
        String::new()
    };
    format!("GMT{sign}{hour}{minute}")
}

/// Port of `intlTimeZoneName` (intl.js) for the non-generic styles.
fn time_zone_name(style: &str, locale: &str, zoned: &serde_json::Value) -> String {
    let offset = zoned["offsetMinutes"].as_i64().unwrap_or(0);
    match style {
        "longOffset" => offset_string(offset, true),
        "short" | "shortGeneric" => intl_time_zone_name(
            locale,
            zoned["timeZone"].as_str().unwrap_or("UTC"),
            zoned["timestampMs"].as_f64().unwrap_or(0.0),
            offset as i32,
            style,
        )
        .unwrap_or_else(|| offset_string(offset, false)),
        "long" | "longGeneric" => {
            let generic = style == "longGeneric";
            intl_time_zone_name(
                locale,
                zoned["timeZone"].as_str().unwrap_or("UTC"),
                zoned["timestampMs"].as_f64().unwrap_or(0.0),
                offset as i32,
                style,
            )
            .or_else(|| {
                zoned[if generic {
                    "longGenericName"
                } else {
                    "longName"
                }]
                .as_str()
                .map(str::to_string)
            })
            .unwrap_or_else(|| offset_string(offset, true))
        }
        _ => {
            let abbreviation = zoned["abbreviation"].as_str().unwrap_or("");
            if style != "shortOffset"
                && !abbreviation.is_empty()
                && abbreviation.chars().all(|c| c.is_ascii_alphabetic())
            {
                abbreviation.to_string()
            } else {
                offset_string(offset, false)
            }
        }
    }
}

fn format_date(timestamp: f64, locale: &str, options: &Options, kind: i32) -> String {
    if !timestamp.is_finite() || timestamp.abs() > 8.64e15 {
        return "Invalid Date".to_string();
    }
    let mut options = options.clone();
    resolve_date_fields(&mut options, kind);
    let zone = options
        .get("timeZone")
        .cloned()
        .unwrap_or_else(local_time_zone);
    // ponytail: an unknown timeZone formats as UTC (Node throws RangeError).
    let zoned_json = [zone.as_str(), "UTC"]
        .into_iter()
        .map(|name| intl_zoned_parts_json(name, timestamp.floor()))
        .find(|json| !json.contains(r#""valid":false"#))
        .unwrap_or_default();
    let zoned: serde_json::Value = serde_json::from_str(&zoned_json).unwrap_or_default();

    let mut json = serde_json::Map::new();
    for key in [
        "weekday",
        "era",
        "year",
        "month",
        "day",
        "hour",
        "minute",
        "second",
        "hourCycle",
    ] {
        if let Some(value) = options.get(key) {
            json.insert(key.to_string(), value.clone().into());
        }
    }
    if let Some(value) = options.get("hour12") {
        json.insert("hour12".to_string(), (value == "true").into());
    }
    let options_json = serde_json::Value::Object(json).to_string();
    let styled = options.contains_key("dateStyle") || options.contains_key("timeStyle");

    let skeleton = (!styled)
        .then(|| {
            parts_text(&intl_datetime_skeleton_parts_native(
                locale,
                &options_json,
                &zoned_json,
            ))
        })
        .flatten();
    let mut rendered = skeleton
        .or_else(|| {
            let mut parts: serde_json::Value = serde_json::from_str(
                &intl_datetime_format_parts_json(locale, &options_json, &zoned_json),
            )
            .ok()?;
            for part in parts.as_array_mut()? {
                let style_of = |key: &str| options.get(key).map(String::as_str);
                let kind_name = part["type"].as_str().unwrap_or("").to_string();
                let value = part["value"].as_str().unwrap_or("").to_string();
                if styled || !value.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                // icu4x renders numeric fields unpadded: apply '2-digit', and strip the
                // calendar-period zero padding that 'numeric' must not have.
                let fixed = match (style_of(&kind_name), value.len()) {
                    (Some("2-digit"), 1) => format!("0{value}"),
                    (Some("numeric"), 2)
                        if matches!(kind_name.as_str(), "month" | "day")
                            && value.starts_with('0') =>
                    {
                        value[1..].to_string()
                    }
                    _ => value,
                };
                part["value"] = fixed.into();
            }
            parts_text(&parts.to_string())
        })
        .unwrap_or_default();
    if let Some(style) = options.get("timeZoneName") {
        if !rendered.is_empty() {
            rendered.push(' ');
        }
        rendered.push_str(&time_zone_name(style, locale, &zoned));
    }
    rendered
}

/// `date.toLocaleString/toLocaleDateString/toLocaleTimeString(locales, options)`;
/// `kind` is 0 (any), 1 (date) or 2 (time).
///
/// # Safety
/// `locales` and `opts` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn thaw_intl_date(
    timestamp: f64,
    locales: *const c_char,
    opts: *const c_char,
    kind: f64,
) -> *const c_char {
    let locale = resolve_locale(&unsafe { text(locales) });
    let options = parse_options(&unsafe { text(opts) });
    to_native(&format_date(timestamp, &locale, &options, kind as i32))
}

/// The `__thaw_intl_*` natives the shared `Intl` polyfill (`thaw-js/src/web/intl.js`)
/// feature-detects, for embedders (thaw-js) that hold JS values themselves. Every argument arrives as a
/// string (numbers in `f64` display form, booleans as `"true"`/`"false"`); `None` = unknown name.
/// `currencyFractionDigits` answers `""` for an unknown currency, `collator_compare` the decimal `-1/0/1`.
pub const JS_NATIVES: &[&str] = &[
    "zoned_parts",
    "locale_parse",
    "locale_resolve",
    "datetime_resolved_options",
    "locale_maximize",
    "locale_minimize",
    "number_format",
    "compact_number",
    "currency_fraction_digits",
    "percent_format",
    "percent_format_large",
    "currency_format",
    "currency_format_large",
    "unit_format",
    "unit_format_large",
    "number_non_finite",
    "nan_symbol",
    "time_zone_name",
    "relative_time_format",
    "segment",
    "collator_compare",
    "plural_category",
    "plural_categories",
    "plural_locale",
    "plural_range",
    "list_format",
    "list_locale",
    "collator_locale",
    "collator_defaults",
    "datetime_format_parts",
    "datetime_skeleton_parts",
    "datetime_interval",
    "locale_data",
    "display_name",
    "default_time_zone",
];

pub fn js_native(name: &str, a: &[String]) -> Option<String> {
    let s = |i: usize| a.get(i).map_or("", String::as_str);
    let f = |i: usize| s(i).parse::<f64>().unwrap_or(f64::NAN);
    let b = |i: usize| s(i) == "true";
    Some(match name {
        "zoned_parts" => intl_zoned_parts_json(s(0), f(1)),
        "locale_parse" => intl_locale_parse_json(s(0)),
        "locale_resolve" => intl_locale_resolve_json(s(0)),
        "datetime_resolved_options" => intl_datetime_resolved_options_json(s(0)),
        "locale_maximize" => intl_locale_maximize_json(s(0)),
        "locale_minimize" => intl_locale_minimize_json(s(0)),
        "number_format" => intl_number_format(s(0), s(1), b(2)),
        "compact_number" => intl_compact_number(s(0), s(1), b(2)),
        "currency_fraction_digits" => {
            intl_currency_fraction_digits(s(0)).map_or(String::new(), |d| d.to_string())
        }
        "percent_format" => intl_percent_format(s(0), s(1), b(2)).unwrap_or_default(),
        "percent_format_large" => {
            intl_percent_format_large(s(0), s(1), s(2), b(3)).unwrap_or_default()
        }
        "currency_format" => intl_currency_format(s(0), s(1), s(2), s(3), b(4)).unwrap_or_default(),
        "currency_format_large" => {
            intl_currency_format_large(s(0), s(1), s(2), s(3), s(4), b(5)).unwrap_or_default()
        }
        // NaN / +-Infinity in the locale's own symbols and the style's pattern: the same text `toLocaleString` gives
        "number_non_finite" => {
            let value = match s(1) {
                "NaN" => f64::NAN,
                "-Infinity" => f64::NEG_INFINITY,
                _ => f64::INFINITY,
            };
            format_number::<true>(value, &resolve_locale(s(0)), &parse_options(s(2)))
        }
        "nan_symbol" => nan_symbol(&resolve_locale(s(0))).to_string(),
        "unit_format" => intl_unit_format(s(0), s(1), s(2), s(3), b(4)).unwrap_or_default(),
        "unit_format_large" => {
            intl_unit_format_large(s(0), s(1), s(2), s(3), s(4), b(5)).unwrap_or_default()
        }
        "time_zone_name" => {
            intl_time_zone_name(s(0), s(1), f(2), f(3) as i32, s(4)).unwrap_or_default()
        }
        "relative_time_format" => intl_relative_time_format(s(0), s(1), s(2), s(3), f(4)),
        "segment" => intl_segment(s(0), s(1), s(2).as_bytes()),
        "collator_compare" => intl_collator_compare(
            s(0),
            s(1),
            b(2),
            b(3),
            s(4),
            s(5).as_bytes(),
            s(6).as_bytes(),
            s(7),
        )
        .to_string(),
        "plural_category" => intl_plural_category(s(0), s(1), s(2)),
        "plural_categories" => intl_plural_categories(s(0), s(1)),
        "plural_locale" => intl_plural_locale(s(0)),
        "plural_range" => intl_plural_range(s(0), s(1), s(2), s(3)),
        "list_format" => intl_list_format(s(0), s(1), s(2), s(3)),
        "list_locale" => intl_list_locale(s(0)),
        "collator_locale" => intl_collator_locale(s(0)),
        "collator_defaults" => intl_collator_defaults(s(0)),
        "datetime_format_parts" => intl_datetime_format_parts_json(s(0), s(1), s(2)),
        "datetime_skeleton_parts" => intl_datetime_skeleton_parts_native(s(0), s(1), s(2)),
        "datetime_interval" => intl_datetime_interval(s(0), s(1), s(2)),
        "locale_data" => intl_locale_data_json(s(0)),
        "display_name" => intl_display_name(s(0), s(1), s(2), s(3), s(4)),
        "default_time_zone" => intl_default_time_zone(),
        _ => return None,
    })
}

/// Referenced by embedders that re-export this crate's `thaw_intl_*` C symbols from their own staticlib,
/// so the linker keeps them.
pub fn keep_c_exports() -> [usize; 8] {
    [
        thaw_intl_number_unit as *const () as usize,
        thaw_intl_number_text_unit as *const () as usize,
        thaw_intl_number_parts_unit as *const () as usize,
        thaw_intl_number_text as *const () as usize,
        thaw_intl_number_parts as *const () as usize,
        thaw_intl_compare as *const () as usize,
        thaw_intl_number as *const () as usize,
        thaw_intl_date as *const () as usize,
    ]
}

#[cfg(test)]
mod collator_search_tests {
    use super::intl_collator_compare;

    fn cmp(locale: &str, usage: &str, sensitivity: &str, a: &str, b: &str) -> i32 {
        intl_collator_compare(
            locale,
            sensitivity,
            false,
            false,
            "false",
            a.as_bytes(),
            b.as_bytes(),
            usage,
        )
    }

    // Node 22 reference values (ICU 78.2).
    #[test]
    fn collator_search_usage_differs_from_sort_in_de() {
        assert_eq!(cmp("de", "search", "base", "a", "ä"), -1);
        assert_eq!(cmp("de", "sort", "base", "a", "ä"), 0);
        assert_eq!(cmp("de", "search", "base", "ä", "ae"), 0);
        assert_eq!(cmp("de", "sort", "base", "ä", "ae"), -1);
        assert_eq!(cmp("de", "search", "variant", "ä", "ae"), 1);
        assert_eq!(cmp("de", "sort", "variant", "ä", "ae"), -1);
    }

    #[test]
    fn collator_search_matches_node_for_other_locales() {
        assert_eq!(cmp("ja", "search", "variant", "か", "が"), -1);
        assert_eq!(cmp("ja", "search", "base", "か", "が"), 0);
        assert_eq!(cmp("en", "search", "base", "a", "A"), 0);
        assert_eq!(cmp("en", "search", "variant", "a", "A"), -1);
        assert_eq!(cmp("ko", "search", "variant", "ㄱ", "가"), -1);
        assert_eq!(cmp("th", "search", "variant", "ก", "ข"), -1);
        // A locale without its own search tailoring uses the root search data.
        assert_eq!(cmp("fr", "search", "variant", "a", "ä"), -1);
        assert_eq!(cmp("fr", "search", "base", "a", "ä"), 0);
    }
}
