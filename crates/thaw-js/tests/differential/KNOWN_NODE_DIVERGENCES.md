# Known divergences from Node 22

Differential expectations are recorded from real Node. These are the deliberate exceptions where Thaw follows the
spec / test262 instead (decided: spec first).

| Test | Node 22 output | Thaw output | Reason |
|---|---|---|---|
| `tests::with_probe_proxyorder` | `has:p\|get:Symbol(Symbol.unscopables)\|get:p\|has:p\|get:Symbol(Symbol.unscopables)\|set:p4` | `has:p\|get:Symbol(Symbol.unscopables)\|has:p\|get:Symbol(Symbol.unscopables)\|get:p\|set:p4` | V8 resolves the name again at the store for `p = p + 1`; the spec and test262 (`S11.13.*_A5/A6`, `compound-assignment-operator-calls-putvalue-lref--v--*`) resolve the reference before the right-hand side. |
| `typeof Atomics.pause` | `undefined` (Node 22 / V8 12.4) | `function` | Atomics.pause is ES2026 (test262 `built-ins/Atomics/pause`); it is not in `builtin_table.tsv` (generated from Node 22), so the table check stays byte-identical. |
