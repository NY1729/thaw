// `$262.createRealm()`: a fresh `node:vm` context realm (own intrinsics, via the `__thaw_vm_*` natives) whose global
// object is a plain sandbox object carrying that realm's global bindings, so `realm.global.Array` is the realm's Array.
(function () {
  var NAMES = ['Object', 'Function', 'Array', 'String', 'Number', 'Boolean', 'Symbol', 'BigInt', 'Math', 'JSON', 'Reflect', 'Proxy',
    'Promise', 'Map', 'Set', 'WeakMap', 'WeakSet', 'WeakRef', 'FinalizationRegistry', 'Date', 'RegExp', 'Error', 'EvalError', 'RangeError',
    'ReferenceError', 'SyntaxError', 'TypeError', 'URIError', 'AggregateError', 'SuppressedError', 'ShadowRealm', 'ArrayBuffer', 'SharedArrayBuffer', 'DataView', 'Atomics',
    'Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'Float16Array', 'Float32Array',
    'Float64Array', 'BigInt64Array', 'BigUint64Array', 'Iterator', 'DisposableStack', 'AsyncDisposableStack', 'Intl', 'WebAssembly', 'eval', 'parseInt', 'parseFloat',
    'isNaN', 'isFinite', 'decodeURI', 'decodeURIComponent', 'encodeURI', 'encodeURIComponent', 'escape', 'unescape', 'Infinity', 'NaN', 'undefined'];
  function createRealm() {
    var id = __thaw_vm_create();
    var plain = function (src) { return __thaw_vm_run(id, src, 'realm.js', 0, undefined, undefined); };
    var sandbox = Object.create(plain('Object.prototype'));
    NAMES.forEach(function (name) {
      var v;
      try { v = plain('typeof ' + name + " === 'undefined' ? __missing__ : " + name); } catch (e) { return; }
      if (v === undefined && name !== 'undefined') return;
      Object.defineProperty(sandbox, name, { value: v, writable: name !== 'Infinity' && name !== 'NaN' && name !== 'undefined', configurable: name !== 'Infinity' && name !== 'NaN' && name !== 'undefined', enumerable: false });
    });
    Object.defineProperty(sandbox, 'globalThis', { value: sandbox, writable: true, configurable: true, enumerable: false });
    // `global` stands for the realm's global object: a sloppy function called without `this` sees it
    Object.defineProperty(sandbox, '@@thisglobal', { value: true });
    var realm = {
      global: sandbox,
      evalScript: function (src) { return __thaw_vm_run(id, String(src), 'realm.js', 0, sandbox, undefined); },
      gc: function () {},
      detachArrayBuffer: function (b) { if (!b.detached) b.transfer(); },
      agent: undefined,
      IsHTMLDDA: undefined
    };
    __thaw_vm_run(id, '0', 'realm.js', 0, sandbox, undefined); // the realm's script scope exists from the start
    realm.createRealm = createRealm;
    sandbox.$262 = realm;
    return realm;
  }
  return createRealm;
})()
