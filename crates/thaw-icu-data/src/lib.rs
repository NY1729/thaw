//! Baked (compile-time-embedded) `icu4x` CLDR/ICU data, scoped to a curated
//! locale list, for Thaw's multi-locale `Intl` polyfill
//! (`crates/thaw-intl/src/intl*.rs`).
//!
//! This crate contains **only generated data** (`src/data/*.rs.data`, plus
//! the generated `src/data/mod.rs` module they're `include!`d from) --
//! there is no hand-written logic here beyond this file, which just wires
//! the generated `impl_data_provider!` macro onto `ThawIcuDataProvider`.
//! Mirrors why `crates/thaw-intl/src/intl_time_zone_names.rs`
//! is its own file: mechanically generated, separately diffable and
//! regeneratable from hand-written logic.
//!
//! # Why baked data, not `compiled_data` or a runtime blob
//!
//! Every `icu_*` crate's default `compiled_data` Cargo feature bakes in
//! data for the *entire* CLDR locale set (~700 locales) -- explicitly
//! documented upstream as adding "tens of megabytes" for exactly this
//! reason. Thaw targets a single statically-linked Lambda executable with
//! an existing binary-size/RSS discipline (see `benchmarks/runtime/`), so
//! this crate instead vendors a *curated* locale list's worth of data,
//! generated once via the separate `icu4x-datagen` CLI and committed as
//! plain Rust source -- the same "fetch/generate once, commit the result,
//! no runtime file, no build-time network access" shape already used by
//! `jiff`'s `tzdb-bundle-always` feature (see `crates/thaw-runtime/Cargo.
//! toml`) and by `intl_time_zone_names.rs`'s own hand-extracted table.
//!
//! # How this was generated (2026-09-12, `icu4x-datagen` 2.3.0)
//!
//! 1. Installed the generator: `cargo install icu4x-datagen --version
//!    2.3.0 --locked --features unstable` (the `unstable` feature is
//!    required to export `icu_experimental::relativetime`'s markers for
//!    `Intl.RelativeTimeFormat`; the *runtime* dependency on
//!    `icu_experimental` in `crates/thaw-intl/Cargo.toml` stays
//!    pinned tightly regardless, since that crate's own API can move in
//!    a semver-*minor* release).
//! 2. Built a throwaway probe binary (not part of this workspace) that
//!    actually calls every icu4x API this polyfill effort plans to use:
//!    `DateTimeFormatter` (both a plain field set and a
//!    `fieldsets::zone::SpecificLong` zone-name field set, so the
//!    generic *and* the timezone-name-rendering marker sets are both
//!    covered), `DecimalFormatter`, `ListFormatter` (`and`, wide),
//!    `PluralRules` (cardinal and ordinal), `Collator`,
//!    `WordSegmenter`/`SentenceSegmenter`/`LineSegmenter`/
//!    `GraphemeClusterSegmenter`, `RelativeTimeFormatter`
//!    (`try_new_long_day`), and `LocaleExpander::new_common().maximize
//!    (...)` (BCP-47 likely-subtags expansion) -- confirmed each one
//!    actually runs and produces correct real-locale output (e.g. `ja-JP`
//!    renders `"2026年9月12日"`, maximizes to `"ja-Jpan-JP"`, and
//!    `RelativeTimeFormatter` renders `"1日前"` for -1 day).
//! 3. Ran `icu4x-datagen --format baked --markers-for-bin
//!    <probe binary>` against that probe to get its reachable marker
//!    set. This under-counts one thing: the probe used `LocaleExpander::
//!    new_common()` (the crate's own default-compiled-data constructor,
//!    which bakes in ALL locales' likely-subtags data internally rather
//!    than going through any `DataProvider` this tool's binary analysis
//!    can trace), so `LocaleLikelySubtagsLanguageV1`/
//!    `LocaleLikelySubtagsScriptRegionV1`/`LocaleLikelySubtagsExtendedV1`/
//!    `LocaleParentsV1` were added back explicitly by name (this crate's
//!    own `LocaleExpander::try_new_common_unstable` -- see
//!    `intl_locale.rs`'s eventual real use, and this file's own test
//!    below -- does go through `ThawIcuDataProvider` for real, so those
//!    four markers are genuinely needed). Final generation, one shot:
//!    ```text
//!    icu4x-datagen \
//!      --format baked \
//!      --locales en-US en-GB es es-419 fr de it pt pt-BR nl sv pl ru uk \
//!                tr ar ar-SA he hi bn ja ko zh-Hans zh-Hant th vi id ms \
//!                fil el ro cs hu da fi nb \
//!      --markers <the 61 names --markers-for-bin reported> \
//!                LocaleLikelySubtagsLanguageV1 \
//!                LocaleLikelySubtagsScriptRegionV1 \
//!                LocaleLikelySubtagsExtendedV1 LocaleParentsV1 \
//!      --use-separate-crates \
//!      --cldr-tag latest --icuexport-tag latest \
//!      --segmenter-lstm-tag latest --tzdb-tag latest \
//!      -o out_final
//!    ```
//!    `--cldr-tag latest`/`--icuexport-tag latest` resolved to CLDR
//!    `48.2.1` at generation time (recorded here since `latest` is not
//!    reproducible by itself -- re-pin to this exact tag, or a newer one
//!    deliberately, when regenerating). Note `--markers-for-bin` and
//!    `-m/--markers` do **not** combine when passed together in the same
//!    invocation (the later one silently wins) -- if regenerating,
//!    either list every needed marker name explicitly (as above) or run
//!    `--markers-for-bin` alone and manually re-add any marker reached
//!    only through a `compiled_data`-style constructor the probe used
//!    instead of `ThawIcuDataProvider` directly.
//! 4. Copied `out_final/*.rs.data` and `out_final/mod.rs` into
//!    `src/data/` verbatim (no hand edits).
//! 5. (M4, same day) Building the actual `DateTimeFormatter` field-set
//!    dispatch in `crates/thaw-intl/src/intl_datetime.rs`
//!    surfaced 4 more required markers the probe hadn't reached
//!    (`DatetimePatternsTimeV1`/`DatetimePatternsGlueV1`/
//!    `DatetimeNamesWeekdayV1`/`DatetimeNamesDayperiodV1` -- the probe
//!    never exercised a *time*-inclusive or *weekday*/day-period-
//!    inclusive field set). Added by re-running step 3 with those 4
//!    names appended to the `--markers` list (this is exactly the
//!    "manually re-add any marker reached only through a compiled_data-
//!    style constructor" case from step 3's own note -- except here the
//!    probe simply hadn't called that code path at all yet, not that it
//!    used `compiled_data`). If a future milestone's real usage needs
//!    still more markers, the fastest way to find out which is the same
//!    as this: try building the real Rust code against the current
//!    dataset and read the compiler's "trait not implemented" errors,
//!    which name the exact missing marker type.
//! 6. (M7, same day) `ListOrV1`/`ListUnitV1` added the same way --
//!    the M1 probe only exercised `ListFormatter::try_new_and`.
//! 7. (M9, same day) `CollationSpecialPrimariesV1`/`CollationRootV1`/
//!    `CollationJamoV1`/`NormalizerNfdDataV1`/`NormalizerNfdTablesV1`
//!    added the same way for `Intl.Collator` -- `icu_collator` needs
//!    real NFD normalization data internally (added `icu_normalizer`
//!    as a `thaw-icu-data` dependency for this reason), which the M1
//!    probe never touched at all.
//! 8. (M11, 2026-09-13) All 24 `{Long,Short,Narrow}{Second,Minute,Hour,
//!    Day,Week,Month,Quarter,Year}RelativeV1` markers added for `Intl.
//!    RelativeTimeFormat`, the same way -- `icu_experimental`'s
//!    `RelativeTimeFormatter` has one constructor per (style, unit)
//!    pair, not a single dynamic field set the way `icu_datetime` does,
//!    so every combination needs its own marker. `src/data/mod.rs` was
//!    regenerated wholesale for this step (the intended, canonical way
//!    to add markers -- see "Regenerating" below), so it's the
//!    authoritative source for everything through M11.
//! 9. (M12, 2026-09-13) Currency/percent/unit markers (`Currency*V1`,
//!    `PercentEssentialsV1`; the `UnitsNames*V1` markers were replaced by `unit_names.rs.data`, see step 15) plus
//!    `TimezoneIdentifiersIanaCoreV1`/`TimezoneNamesGenericLongV1` (for
//!    M13's real per-locale zone names) were added via a **separate**
//!    file, `src/m12_data.rs` (`include!`d from this file, after
//!    `impl_data_provider!`), rather than by regenerating `src/data/
//!    mod.rs` wholesale like every step above. This is a deliberate
//!    deviation, not an oversight discovered later: regenerating `data/
//!    mod.rs` again would re-derive *every* already-vendored marker
//!    fresh against whatever `--cldr-tag latest`/`--icuexport-tag
//!    latest` resolve to *at that moment* -- a real, already-observed
//!    risk (the M4/M9-era `en-US` hour+day-period rendering and one
//!    zone's `longGeneric` name both genuinely shifted between separate
//!    "latest"-tagged generations days apart, needing their own
//!    honest-limitation writeups/general fixes in `intl_datetime.rs`
//!    rather than a moving target every unrelated marker addition
//!    could re-trigger) -- so M12 avoided re-touching the M0-M11 data
//!    that was already verified against real Node. The tradeoff: this
//!    crate now has two parallel data-registration mechanisms (`data/
//!    mod.rs`'s `impl_data_provider!` and `m12_data.rs`'s per-marker
//!    `impl_X!` calls) that must both be kept in mind when regenerating.
//!    **Recommendation for whoever next needs to regenerate for a new
//!    locale or a new API surface**: fold `m12_data.rs`'s 25 markers
//!    into a single step-3-style wholesale regeneration at that point
//!    (pinning explicit, not `latest`, CLDR/icuexport tags this time,
//!    and re-verifying every existing real-Node cross-check test
//!    afterward) rather than adding a third parallel file -- the
//!    two-mechanism state should be temporary, not the new norm.
//! 10. (2026-09-28) `DecimalSymbolsV1` regenerated **alone** (same
//!     `--use-separate-crates`, `-m icu::decimal::provider::
//!     DecimalSymbolsV1`, maximal dedup) with `fa` appended to the
//!     curated list, to vendor the `arabext` numbering system's symbols.
//!     `Intl.NumberFormat`'s explicit `numberingSystem` resolves a system
//!     whose symbols differ from Latin through a representative locale
//!     (`intl_number.rs`), and none of the original 35 defined
//!     `arabext` -- so `en` + `numberingSystem: 'arabext'` localized its
//!     digits but kept Latin separators. Only this one marker file
//!     changed; `fa` is *not* a curated locale for any other marker.
//! 11. (2026-09-28) `DecimalCompactShortV1`/`DecimalCompactLongV1` added
//!     (same `--use-separate-crates`, `-m`, curated locale list without
//!     `fa`) for `Intl.NumberFormat`'s `notation: 'compact'`, and
//!     `icu_decimal` now enables its `unstable` feature in both this
//!     crate and `thaw-intl` (`CompactDecimalFormatter` is unstable).
//!     icu4x rounds compact mantissas half-to-even while ECMA-402's
//!     default is `halfExpand`, so exact ties differ -- a documented
//!     divergence in `thaw-intl/src/intl_number.rs`.
//!
//! 15. (2026-12-13) `UnitsNames*V1` removed: icu4x covers only area/duration/length/mass/volume (no digital,
//!     temperature, angle, percent, speed, consumption or compound units) and its data lacked `en`.
//!     `src/unit_names.rs.data` (generated by `tools/gen_unit_names.py` from CLDR `48.2.1` cldr-json) holds
//!     all 45 sanctioned units, the CLDR speed/consumption units and the `per` composition patterns.
//!
//! 12. (2026-09-28) `datetime_skeletons_data.rs.data` is **not** an
//!     `icu4x-datagen` output: it's generated by
//!     `tools/gen_datetime_skeletons.py` from the CLDR JSON
//!     `availableFormats` + `dateFormats`/`timeFormats` tables, mirroring
//!     ICU's `DateTimePatternGenerator` `PatternMap` construction
//!     (canonical items, `override=false` base-skeleton de-dup, available
//!     formats) for the runtime UTS-35 skeleton matching
//!     (which icu4x only implements behind its `datagen` feature). Re-run
//!     it against the same `cldr-48.2.1-json-full.zip` cached under
//!     `/tmp/icu4x-source-cache/...` (or the release zip) when the
//!     curated locale list changes.
//!
//! 13. (2026-09-28) `ca`/`hr`/`sk`/`bg` appended to the curated list, and
//!     the **date-path** markers (`CalendarPreferredV1`,
//!     `CalendarJapaneseModernV1`, `DatetimeNames{Dayperiod,Weekday}V1`,
//!     `DatetimeNames{Month,Year}<Cal>V1`, `DatetimePatternsDate<Cal>V1`,
//!     `DatetimePatterns{Glue,Time}V1`, `DecimalDigitsV1`,
//!     `LocaleLikelySubtags*V1`, `LocaleParentsV1`) regenerated for the
//!     expanded list with `--cldr-tag 48.2.1` (the exact tag the original
//!     `latest` resolved to -- confirmed byte-identical for the old
//!     locales) and `--use-separate-crates`. `DecimalSymbolsV1` was
//!     regenerated separately with `fa` still appended (see step 10).
//!     Only those `.rs.data` files were replaced; `data/mod.rs` is
//!     unchanged (marker names match). Time-zone/segmenter/collation
//!     markers were deliberately left alone (they come from other
//!     sources and would risk drift).
//! 14. (2026-09-28) `DatetimeNamesDayperiodV1` regenerated **alone** with
//!     `--cldr-tag 48.0.0` (not 48.2.1): Node's ICU 78 bundles CLDR 48.0,
//!     where ko's `dayPeriods.format.abbreviated` `am`/`pm` are `AM`/`PM`,
//!     whereas 48.2.1 changed them to `오전`/`오후`. This is the only
//!     observed 48.0/48.2.1 difference that reached the `formatToParts`
//!     output; pinning just this marker makes the full locale x month-
//!     style matrix match Node exactly.
//! 15. (2026-09-28) `fa` appended to the curated list; the same 47
//!     date-path markers regenerated with 48.2.1 for the 41 locales, and
//!     `DatetimeNamesDayperiodV1` again with 48.0.0 (see step 14).
//!     `fa` defaults to the Persian calendar and `arabext` numbering, so
//!     it also exercises the non-Gregorian path.
//! 16. (2026-11-17) `CollationTailoringV1` and `CollationMetadataV1`
//!     regenerated with `--include-collations search` (the `search`
//!     collation type behind `Intl.Collator`'s `usage: 'search'`; the
//!     vendored data had none of it). Same curated locale list, same
//!     seven collation markers as step 3, `--cldr-tag 48.2.1`, and the
//!     icuexport tag pinned to `release-78.1rc` (what `--icuexport-tag
//!     latest` resolved to; pin it, not `latest`, when regenerating).
//!     Only these two files changed: a no-search run reproduces the
//!     other five collation `.rs.data` files byte-for-byte. Source
//!     delta: tailoring +101,558 B (+4.1%), metadata +224 B. The
//!     datagen embedded data grows +38,028 B before linker dedup; the
//!     linked binary grows by about 35 KB.
//!
//! ## Regenerating (e.g. to extend the curated locale list)
//!
//! Re-run step 3 with a longer `--locales` list (and, if new API surface
//! is added to the polyfill, a probe binary exercising it too, so its
//! markers are included), then replace `src/data/*.rs.data` and
//! `src/data/mod.rs` with the new output. No other crate needs to change
//! for a locale/API combination the regenerated data now covers.
//!
//! ## Curated locale list (41 tags)
//!
//! `en-US en-GB es es-419 fr de it pt pt-BR nl sv pl ru uk tr ar ar-SA he
//! hi bn ja ko zh-Hans zh-Hant th vi id ms fil el ro cs hu da fi nb ca hr
//! sk bg fa` -- see `docs/design/intl-polyfill.md` for the rationale
//! behind each locale's inclusion.
#![allow(clippy::redundant_static_lifetimes, clippy::octal_escapes)]

extern crate alloc;

/// The `icu_provider::DataProvider` implementation backing every icu4x
/// formatter/segmenter/collator this polyfill constructs. Zero runtime
/// state -- all data is `include!`d as `const`s by `impl_data_provider!`
/// below.
pub struct ThawIcuDataProvider;

include!("data/mod.rs");

/// `style: "unit"` patterns, generated by `tools/gen_unit_names.py` from CLDR 48.2.1 (see its docstring).
pub mod unit_names {
    include!("unit_names.rs.data");
}

impl_data_provider!(ThawIcuDataProvider);
include!("m12_data.rs");
include!("datetime_skeletons_data.rs.data");
include!("datetime_intervals_data.rs.data");
include!("datetime_append_data.rs.data");
include!("locale_data.rs.data");
include!("display_names_data.rs.data");

#[cfg(test)]
mod tests {
    use super::ThawIcuDataProvider;
    use icu_datetime::fieldsets::YMD;
    use icu_datetime::{DateTimeFormatter, DateTimeFormatterPreferences};
    use icu_locale::LocaleExpander;
    use icu_locale_core::Locale;
    use icu_plurals::{PluralRules, PluralRulesPreferences};

    #[test]
    fn answers_a_real_curated_locale_via_the_baked_provider() {
        let locale: Locale = "ja-JP".parse().unwrap();

        let prefs = DateTimeFormatterPreferences::from(&locale);
        let formatter =
            DateTimeFormatter::try_new_unstable(&ThawIcuDataProvider, prefs, YMD::long())
                .expect("ja-JP should be in the curated baked dataset");
        let date = icu_calendar::Date::try_new_iso(2026, 9, 12).unwrap();
        assert_eq!(formatter.format(&date).to_string(), "2026年9月12日");

        let prefs = PluralRulesPreferences::from(&locale);
        let rules = PluralRules::try_new_cardinal_unstable(&ThawIcuDataProvider, prefs)
            .expect("ja-JP plural rules should be in the curated baked dataset");
        assert_eq!(
            rules.category_for(1_u32),
            icu_plurals::PluralCategory::Other
        );
    }

    #[test]
    fn expands_a_locale_to_its_likely_subtags_via_the_baked_provider() {
        let mut langid = "ja".parse::<Locale>().unwrap().id;
        let expander = LocaleExpander::try_new_common_unstable(&ThawIcuDataProvider)
            .expect("likely-subtags data should be in the curated baked dataset");
        expander.maximize(&mut langid);
        assert_eq!(langid.to_string(), "ja-Jpan-JP");
    }
}
