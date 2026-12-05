# Known divergences from Node 22

Differential expectations are recorded from real Node. These are the deliberate exceptions where Thaw follows the
spec / test262 instead (decided: spec first).

| Test | Node 22 output | Thaw output | Reason |
|---|---|---|---|
| `tests::with_probe_proxyorder` | `has:p\|get:Symbol(Symbol.unscopables)\|get:p\|has:p\|get:Symbol(Symbol.unscopables)\|set:p4` | `has:p\|get:Symbol(Symbol.unscopables)\|has:p\|get:Symbol(Symbol.unscopables)\|get:p\|set:p4` | V8 resolves the name again at the store for `p = p + 1`; the spec and test262 (`S11.13.*_A5/A6`, `compound-assignment-operator-calls-putvalue-lref--v--*`) resolve the reference before the right-hand side. |
| `typeof Atomics.pause` | `undefined` (Node 22 / V8 12.4) | `function` | Atomics.pause is ES2026 (test262 `built-ins/Atomics/pause`); it is not in `builtin_table.tsv` (generated from Node 22), so the table check stays byte-identical. |
| `typeof Promise.try`, `typeof Error.isError`, `typeof Math.sumPrecise`, `typeof Map.prototype.getOrInsert`, `typeof WeakMap.prototype.getOrInsertComputed` | `undefined` (Node 22 / V8 12.4) | `function` | ES2025/ES2026 additions covered by test262 (`built-ins/Promise/try`, `Error/isError`, `Math/sumPrecise`, `Map|WeakMap/prototype/getOrInsert*`); not in `builtin_table.tsv` (generated from Node 22). |
| `typeof Uint8Array.fromBase64`, `Uint8Array.prototype.toHex` (and `fromHex`, `toBase64`, `setFromBase64`, `setFromHex`) | `undefined` (Node 22) | `function` | The base64/hex proposal is tested by test262 (`built-ins/Uint8Array/*`); Node 22 does not ship it. |
| `typeof Intl.DurationFormat` (only with `THAW_JS_EXPOSE=durationformat`, set by the test262 runner) | `undefined` | `function` | Node 22 has no `Intl.DurationFormat`, so it is hidden by default; the switch exposes the spec implementation for the conformance run only. |
| `import defer * as ns from "m"`, `import.defer("m")`, `import "m" with { type: "text" }`, `with { type: "bytes" }` | `SyntaxError` / unsupported attribute (Node 22) | the deferred namespace, the file's text, an immutable-ArrayBuffer `Uint8Array` | Import defer, import-text and import-bytes are tested by test262 (`language/import/import-defer`, `import-attributes/text-*`, `import-bytes`); Node 22 does not ship them. |
| `Atomics.waitAsync(new BigInt64Array(sab), ...)` and `Atomics.wait` / `Atomics.notify` on a `BigInt64Array`; `Atomics.add` on an immutable-ArrayBuffer view | Node 22 accepts the BigInt64 forms; it has no immutable ArrayBuffer | same BigInt64 forms; a `TypeError` for an immutable buffer | test262 `built-ins/Atomics/**/bigint`, `immutable-buffer`. |
| `typeof ShadowRealm` | `undefined` (Node 22) | `function` | ShadowRealm is tested by test262 (`built-ins/ShadowRealm`); Node 22 does not ship it. `importValue` resolves relative to the entry module (`THAW_JS_REFERRER`), not the calling module. |
| `class X extends RegExp {}; X.$1`, `Object.getOwnPropertyDescriptor(RegExp, '$1').get.call({})`, another realm's `RegExp.$1` getter on this realm's constructor | the value (V8 ignores the receiver) | `TypeError` | The legacy RegExp features proposal (test262 `annexB/built-ins/RegExp/legacy-accessors/*/this-*-constructor.js`): the accessors require the realm's own %RegExp% as `this`. |
<<<<<<< HEAD
=======
| `DataView.prototype.byteLength` / `byteOffset` of a detached or out-of-bounds view | `TypeError` | `0` | The getters return 0 instead of throwing (test262 `built-ins/DataView/prototype/byteLength|byteOffset/detached-buffer.js`, `resizable-array-buffer-*.js`); the other DataView methods still throw. |
>>>>>>> origin/main
