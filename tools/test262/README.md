# test262 conformance ratchet for thaw-js

Runs the tc39/test262 suite (`test/built-ins`, `test/language`, `test/annexB`; staging and intl402 are out of scope)
against `thaw-js-node` and fails if a test that passed in the committed baseline now fails.

| file | purpose |
|---|---|
| `TEST262_COMMIT` | pinned test262 commit; `fetch.sh DIR` fetches exactly that sha (depth 1) |
| `run.py` | runner: per-test jsonl `{path,status,message}`, status pass/fail/crash/timeout/skip; resumable |
| `shards.json` | disjoint directory shards (used by CI and by `run-shard.sh`) |
| `run-shard.sh` | `run-shard.sh SHARD|all OUT.jsonl [jobs]` |
| `compare.py` | ratchet: regressions, improvements, per-area deltas, `--update-baseline` |
| `baseline.json` | engine commit, per-area (two levels, e.g. `language/expressions`) pass/fail/skip counts, totals |
| `failing.txt.gz` | every failing test id of the baseline (~7k ids, ~60 KB gzipped; a pass list would be 5x larger) |

## Run locally

    cargo build --release -p thaw-js --bin thaw-js-node
    bash tools/test262/fetch.sh /path/to/test262
    export TEST262_DIR=/path/to/test262 THAW_JS_NODE=$PWD/target/release/thaw-js-node
    bash tools/test262/run-shard.sh lang-statements /tmp/r.jsonl 3     # or `all` (~1 h at 3 jobs)
    python3 -I tools/test262/compare.py /tmp/r.jsonl                   # exit 1 on regression
    python3 -I tools/test262/compare.py /tmp/r.jsonl --update-baseline # after a deliberate change; commit both files

`run.py --dirs test/built-ins/Array --out x.jsonl` runs any directory list. `compare.py` only compares the areas
present in the results, so partial runs are fine, and `--update-baseline` only rewrites those areas.

## Method

Per test: harness prelude (`print`, a `$262` stub with a native-Script `evalScript` (`__thaw_eval_script`)/`detachArrayBuffer`/`gc`), `assert.js`, `sta.js`
(+ `doneprintHandle.js` for async), the `includes`, then the test. Default flags run sloppy then strict, both must pass;
`raw`, `onlyStrict`, `noStrict` are honoured. Negative tests pass if the engine exits non-zero (parse phase) or prints
the expected error type. 20 s wall timeout and a 2 GB `RLIMIT_AS` per engine process. A `module` test runs as `import()` of the test file itself (fixtures resolve relative to it and may import the test by name; the harness is defined as globals in the entry script). Skipped (counted as `skip`):
features Intl, ShadowRealm, IsHTMLDDA, tail-call-optimization, error-stack-accessor (a proposal-stage feature), tests flagged CanBlockIsFalse (this host's main thread can block), and the `$262.createRealm` tests listed in `host/cross_realm_pending.txt` (they still fail on realm-fidelity engine gaps; delete a line when its test passes). See `SKIP` in `run.py`.
Host support under `host/`: `agent.js` (`$262.agent` over worker threads: start, broadcast, getReport, sleep, monotonicNow; the agents and the main thread share a mailbox SharedArrayBuffer), `create_realm.js` (`$262.createRealm` over `node:vm` realms); `$262.AbstractModuleSource` is the engine's own %AbstractModuleSource% (`__thaw_abstract_module_source()`), the intrinsic behind the `<module source>` specifier's source-phase import.
Harness workaround (`harness()` in `run.py`): `propertyHelper.js` gets `var __String = String;` and `_isCanonicalNumericIndexString` calls it, because `verifyProperty(this, "String", ...)` (`built-ins/String/prop-desc.js`) deletes the global `String` and this harness revision then calls the global again; real Node/V8 fail that test with the same ReferenceError. Drop the patch once the pinned test262 captures the primordial itself.
Temporal runs for `test/built-ins/Temporal` except PlainYearMonth, PlainMonthDay, ZonedDateTime and the namespace-shape files (`SKIP_TEMPORAL`); Temporal tests outside that directory stay skipped. The engine is built with default features (no `intl`).

Flaky tolerance: `compare.py` re-runs every would-be regression once and drops those that pass the second time.

## CI

`.github/workflows/test262.yml`: label `thaw-js-measure` or manual dispatch; one build job, one matrix job per shard,
a failing shard fails the `ratchet` aggregate job (the required check), details in the job summary. To bump test262, edit `TEST262_COMMIT` and regenerate
the baseline with `--update-baseline` in the same change.

## Negative tests (stricter since the honest-negative change)

A negative test passes only if the engine exits non-zero, prints the expected error type, and (for `parse` / `resolution`
phases) runs none of the test's code. Before, any non-zero exit passed, so an early error the engine does not detect
(the script ran and threw `$DONOTEVALUATE`) counted as a pass. The totals therefore fell once, by an apparent drop, not a
regression: pass 46215 -> 44685 (-1530; language/ -1336, built-ins/RegExp -192, annexB -2), fail 1857 -> 3354 (the 33 `error-stack-accessor` tests moved to skip: 731 -> 764).
The tests that fell are the real list of early errors the parser does not report.
