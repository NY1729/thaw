# Node's own test suite as a Node-vs-thaw(AOT) yardstick

Runs eligible tests of `nodejs/node` `test/parallel` (pinned in `TEST_COMMIT`, tag v22.23.1) as `thaw build` programs and
ratchets the per-module pass counts, like `tools/test262`. Manual only, not wired into CI.

| file | purpose |
|---|---|
| `TEST_COMMIT` | pinned nodejs/node commit; `fetch.sh DIR` sparse-fetches `test/parallel`, `test/common`, `test/fixtures` (88 MB) |
| `run.py` | `select` (eligibility) and `run` (build + run, cached by thaw-binary hash + shim + test source) |
| `shim/` | ESM/TS ports of `test/common` (`index.ts`, `countdown.ts`, `fixtures.ts`, `tmpdir.ts`), same contract as upstream |
| `gate/` | Node-only overlay used by `select`: the upstream-faithful `mustCall` family + `expectWarning` on top of the shim |
| `eligible.txt` / `skip.txt` | selected tests / every excluded test with its reason (counts in the `#` header) |
| `shards.json`, `run-shard.sh` | prefix shards covering every eligible test (`http`, `stream`, `buffer`, `whatwg-fetch`, `events`, `path-url`, `fs`, `net`, `zlib`, `timers`, `process`, and `rest` = all others) |
| `compare.py`, `baseline.json`, `failing.txt.gz` | ratchet: regressions = a test not in the baseline failing list that now fails |

## Run

    bash tools/node-tests/fetch.sh ~/.cache/node-tests-src
    export NODE_TESTS_DIR=~/.cache/node-tests-src NODE_TESTS_WORK=/path/to/scratch THAW=/path/to/thaw
    python3 -I tools/node-tests/run.py select --jobs 8          # only after a TEST_COMMIT bump or a transform/shim change
    bash tools/node-tests/run-shard.sh all /tmp/r.jsonl 3       # build is heavy: use the heavytests slice
    python3 -I tools/node-tests/compare.py /tmp/r.jsonl [--update-baseline]

## Method

thaw does not support CommonJS `require`, so each test is mechanically rewritten to ESM (top-level `const x = require('m')`,
`const {a} = require('m')`, bare `require('m')` become imports; `__filename`/`__dirname` are provided) and run as
`WORK/test/parallel/<name>.js` (`"type":"module"`), with `../common` resolving to `shim/`. Eligibility (`run.py select`):
upstream source passes twice standalone on Node 22, no `// Flags:`, no internals, child processes, cluster/worker, tls/crypto,
external network, CJS-only APIs, un-shimmed `common.*`, and the transformed ESM version also passes twice on Node (run with
the `gate/` overlay, so `mustCall()`, `mustCall(n)` and `this` forwarding are judged by upstream semantics, not by AOT-shim
limits). The static patterns are matched against the source with comments removed (a `// https://github.com/...` link is
not a network use). Besides the three top-level statement forms, `require('m').X` / `require('m').f()` on an unindented line is
rewritten with a hoisted default import. Tests are excluded only for reasons independent of thaw (internals, flags,
child processes, tls/crypto, worker/cluster/inspector/repl/vm, CJS-only APIs, network, a test that fails on Node itself).
Statuses: pass / build-fail (normalised `thaw build` error) / runtime-fail (first assertion line) / crash (signal) / timeout.

## Shim limits (AOT)

The shim keeps upstream function bodies; deviations forced by the AOT compiler are marked `ponytail:` in `shim/index.ts`:
`mustCall(fn, n)` needs a function first argument (`mustCall()`/`mustCall(n)` are eligible, because Node accepts them, and
build-fail on thaw), the wrapper does not forward `this` and does not copy `name`/`length`, and `expectWarning` is omitted
(its users are eligible and build-fail on thaw). `tmpdir.ts` uses a per-process `test/.tmp.<pid>` directory (removed when a run
ends) and plain string concatenation, because `path.join` in a non-entry module's top-level initializer returns `.` on thaw.
