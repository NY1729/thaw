module.exports = (function () {
var __thaw_bundle_entry_key = "probe"; var __thaw_bundle_require_maps = { "probe": {} };
var __thaw_bundle_factories = { "probe": function (module) {
// A hand-written package for the `--engine=v8` smoke test.
module.exports = {
  run: (callback) => new Promise((resolve) => {
    // as I/O in the bundled node:* modules arrives: the callback waits synchronously inside it
    queueMicrotask(() => resolve(callback(20)));
  }),
  later: (value) => new Promise((resolve) => setTimeout(() => resolve(value + 1), 5)),
};
} };
var module = { exports: {} }; __thaw_bundle_factories.probe(module); return module.exports;
})();
