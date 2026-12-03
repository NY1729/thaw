# Vendored temporal_rs / timezone_provider

- temporal_rs 0.2.6 and timezone_provider 0.2.6 (boa-dev/temporal, MIT OR Apache-2.0), unmodified sources
  (tests, tools and docs dropped) except: temporal_rs/Cargo.toml points `timezone_provider` at `../timezone_provider`.
- Used by thaw-js with default features off and `tzdb` on (jiff-tzdb data, the same tzdata thaw-js already bundles).
  The default `sys-local` feature (web-time, iana-time-zone) stays off; thaw-js supplies its own clock and host time zone.
- plain_date.rs: `iso_year`/`iso_month`/`iso_day` are `pub` (thaw-js reads the ISO fields of a PlainDate).
- lib.rs of both crates: `#![allow(clippy::all, clippy::pedantic, clippy::restriction, warnings)]` (workspace clippy -D warnings).
- Cargo.toml of both crates: `[lib] test = false, doctest = false` (their tests need features thaw-js leaves off).
- test modules (`#[cfg(test)] mod ...`) and their files removed (workspace clippy/test build every path dependency's tests; they need features thaw-js leaves off).
- plain_year_month.rs / plain_month_day.rs: `iso_year`/`iso_month` are `pub`, new `pub fn iso_day` (thaw-js reads the ISO fields).
