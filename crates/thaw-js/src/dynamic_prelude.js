// Helper globals the compiler's dynamic-value paths look up by name (`getDynamicValue("__thaw_...")`),
// installed once per realm that serves compiled code. The blocks below are verbatim ports of the
// retired-engine bootstrap helpers (the retired engine's `platform_globals/runtime.js`), run against thaw-js with the
// captured intrinsics re-bound here.
(function () {
  'use strict';
  const thawGraphApply = Reflect.apply;
  const thawGraphObjectToString = Object.prototype.toString;
  const thawDateApply = Reflect.apply;
  const thawGraphDefineProperty = Object.defineProperty;
  const thawGraphObjectCreate = Object.create;
  const thawGraphObjectSetPrototypeOf = Object.setPrototypeOf;
  const thawGraphObjectFreeze = Object.freeze;
  const thawGraphObjectIs = Object.is;
  const thawGraphObjectIsFrozen = Object.isFrozen;
  const thawGraphObjectIsSealed = Object.isSealed;
  const thawGraphArraySlice = Array.prototype.slice;
  const thawGraphArrayJoin = Array.prototype.join;
  const thawGraphArrayMap = Array.prototype.map;
  const thawGraphArrayPush = Array.prototype.push;
  const thawStringSplit = String.prototype.split;
  const thawStringStartsWith = String.prototype.startsWith;
  const thawStringIndexOf = String.prototype.indexOf;
  const thawStringSlice = String.prototype.slice;
  const thawGraphMapConstructor = Map;
  const thawGraphSetConstructor = Set;
  const thawGraphMapSet = Map.prototype.set;
  const thawGraphMapGet = Map.prototype.get;
  const thawGraphMapHas = Map.prototype.has;
  const thawGraphGetPrototypeOf = Reflect.getPrototypeOf;
  const thawGraphReflectGet = Reflect.get;
  const thawGraphReflectSet = Reflect.set;
  const thawGraphReflectHas = Reflect.has;
  const thawGraphReflectDeleteProperty = Reflect.deleteProperty;
  const thawGraphReflectOwnKeys = Reflect.ownKeys;
  const thawGraphReflectDefineProperty = Reflect.defineProperty;
  const thawGraphReflectGetOwnPropertyDescriptor = Reflect.getOwnPropertyDescriptor;
  const thawGraphReflectPreventExtensions = Reflect.preventExtensions;
  const thawGraphNumber = Number;
  const thawGraphString = String;
  const thawGraphTypeError = TypeError;
  const thawGraphProxy = Proxy;
  const thawGraphParse = JSON.parse;
  const thawBootstrapIteratorKey = Symbol.iterator;
  const thawProjectedReceivers = new WeakSet();
  const thawNativeViews = new WeakSet();
  const thawLiveIterators = new WeakSet();
  const thawNativeWrapperSet = new WeakSet();
  const thawNativeCollections = new WeakMap();
  const thawNativeIteratorSteps = new WeakMap();
  const thawClassProjectionNames = new WeakMap();
  const thawProjectedReceiverHas = WeakSet.prototype.has;
  const thawProjectedReceiverAdd = WeakSet.prototype.add;
  const thawNapiWeakSetAdd = WeakSet.prototype.add;
  // Keys outside the native layout live on the JS shadow target of the wrapper (its only store). The host keeps the
  // record `{ target, positions, methods, isClass }` of such a wrapper until the native object is reclaimed, and a new
  // wrapper of the same object takes the extras over (`__thaw_adopt_extras`); the wrapper itself is held weakly
  // and rebuilt on demand (host.rs NATIVE_EXTRAS / NATIVE_OBJECTS).
  const thawExtrasPinNative = globalThis.__thaw_extras_pin;
  const thawEvalLinkOn = globalThis.__thaw_eval_link_on;
  const thawStateEpoch = globalThis.__thaw_state_epoch || (() => NaN);
  const thawWeakRefConstructor = WeakRef;
  const thawWeakRefDeref = WeakRef.prototype.deref;
  const thawWeakSetHas = WeakSet.prototype.has;
  const thawWeakSetAdd = WeakSet.prototype.add;
  const thawGraphMapForEach = Map.prototype.forEach;
  const thawGraphMapDelete = Map.prototype.delete;
  // wrapper -> its evaluation linker, run when the wrapper is interned (see `__thaw_adopt_extras`)
  const thawEvalLinkers = new WeakMap();
  const thawProjectionRecords = new WeakMap();
  const thawOriginSerialGet = WeakMap.prototype.get;
  const thawOriginSerialSet = WeakMap.prototype.set;
  const thawClassProjectionSet = WeakMap.prototype.set;
  const thawMapIteratorPrototype = thawGraphGetPrototypeOf(new Map().keys());
  const thawSetIteratorPrototype = thawGraphGetPrototypeOf(new Set().values());
  const thawMapIteratorNext = thawMapIteratorPrototype.next;
  const thawSetIteratorNext = thawSetIteratorPrototype.next;
  // Verbatim port of retired-engine dates.js `thawPropertyKey`: unique/registered Symbol wire text maps to one
  // cached Symbol per text, well-known `\u001f@@name` / `__thaw_symbol_name` text to the intrinsic Symbol.
  const thawSymbols = new Map();
  const nativeSymbol = Symbol;
  const nativeSymbolFor = Symbol.for.bind(Symbol);
  const thawPropertyKey = (value) => {
    if (typeof value !== 'string') return value;
    if (value.startsWith('\u001f@@')) return Symbol[value.slice(3)] || value;
    if (value.startsWith('__thaw_symbol_')) return Symbol[value.slice(14)] || value;
    if (value.charCodeAt(0) !== 3) return value;
    if (!thawSymbols.has(value)) {
      // a unique symbol text: this realm's own symbol that crossed to native code and back, or the weakly cached
      // symbol of a native-made one (a registered `\u0003R` text falls through to `Symbol.for` below)
      const unique = globalThis.__thaw_symbol_by_wire(value);
      if (unique !== undefined) {
        thawSymbolTexts.set(unique, value);
        return unique;
      }
      const separator = value.indexOf(':');
      const registered = value.charCodeAt(1) === 82; // native `\u0003R{id}:description`
      if (registered && !/^\u0003R[0-9]+:/.test(value)) return value;
      const description = separator < 0 ? undefined : value.slice(separator + 1);
      const made = registered ? nativeSymbolFor(description) : nativeSymbol(description);
      thawSymbols.set(value, made);
      if (!registered) thawSymbolTexts.set(made, value);
    }
    return thawSymbols.get(value);
  };
  // the text a compiled-made unique symbol crossed as, so it reads back to compiled code as the same key
  const thawSymbolTexts = new WeakMap();
  thawGraphDefineProperty(globalThis, '__thaw_symbol_native_text', {
    value: (symbol) => thawSymbolTexts.get(symbol), writable: false, configurable: false, enumerable: false,
  });
  thawGraphDefineProperty(globalThis, '__thaw_property_key', {
    value: thawPropertyKey, writable: false, configurable: false, enumerable: true,
  });
  // Verbatim ports of the retired-engine bootstrap helpers (runtime.js ~2662-2735, ~268, ~39, ~649-656).
  // Symbol-keyed wire properties are dropped from every stringify, as retired-engine does.
  const thawSymbolKeyWire = (key) => /^\u0003R?\d+(:|$)/.test(key);
  const thawGraphStringify = JSON.stringify;
  const thawStringifyWithoutSymbolKeys = (value, replacer, space) => {
    if (Array.isArray(replacer)) return thawGraphStringify(value, replacer, space);
    return thawGraphStringify(value, function (key, item) {
      if (typeof key === 'string' && thawSymbolKeyWire(key)) return undefined;
      return typeof replacer === 'function' ? thawGraphApply(replacer, this, [key, item]) : item;
    }, space);
  };
  thawGraphDefineProperty(globalThis, '__thaw_accessor_descriptor', {
    value: (readable, writable, flags, getter, setter) => ({
      get: readable ? getter : undefined,
      set: writable ? setter : undefined,
      enumerable: !!(flags & 2),
      configurable: !!(flags & 4),
    }),
    writable: false, configurable: false, enumerable: true,
  });
  thawGraphDefineProperty(globalThis, '__thaw_data_descriptor', {
    value: (value, flags = 7) => ({
      value,
      writable: !!(flags & 1),
      enumerable: !!(flags & 2),
      configurable: !!(flags & 4),
    }),
    writable: false, configurable: false, enumerable: true,
  });
  thawGraphDefineProperty(globalThis, '__thaw_json_stringify_native_accessors', {
    value: (replacer, space, value) => thawStringifyWithoutSymbolKeys(value, replacer, space),
    writable: false, configurable: false, enumerable: true,
  });
  // A native function replacer receives the live native owner as its `this`.
  thawGraphDefineProperty(globalThis, '__thaw_json_stringify_live_replacer', {
    value: (space, value, replacer) => thawStringifyWithoutSymbolKeys(value, function (key, item) {
      return thawGraphApply(replacer, this, [key, item]);
    }, space),
    writable: false, configurable: false, enumerable: true,
  });
  // A retained replacer may be either a function or an array: the captured stringify decides.
  thawGraphDefineProperty(globalThis, '__thaw_json_stringify_live_dynamic_replacer', {
    value: (space, value, replacer) => thawStringifyWithoutSymbolKeys(value, replacer, space),
    writable: false, configurable: false, enumerable: true,
  });
  const thawGraphNumberCtor = Number;
  thawGraphDefineProperty(globalThis, '__thaw_number_constructor', {
    value: value => thawGraphNumberCtor(value),
    writable: false, configurable: false,
  });
  const thawDateConstructor = Date;
  const thawDateGetTime = Date.prototype.getTime;
  thawGraphDefineProperty(globalThis, '__thaw_date_from_live_value', {
    value: value => thawDateApply(thawDateGetTime, new thawDateConstructor(value), []),
    writable: false, configurable: false,
  });
  globalThis.__thaw_storage_value = (values) => values;
  const thawFunctionBind = Function.prototype.bind;
  const thawOwnNames = Object.getOwnPropertyNames;
  const thawOwnDescriptor = Object.getOwnPropertyDescriptor;
  globalThis.__thaw_bind_preserving_statics = (fn, receiver) => {
    if (typeof fn !== 'function') return fn;
    const bound = thawDateApply(thawFunctionBind, fn, [receiver]);
    const names = thawOwnNames(fn);
    for (let index = 0; index < names.length; index++) {
      const prop = names[index];
      if (prop === 'length' || prop === 'name' || prop === 'prototype'
        || prop === 'arguments' || prop === 'caller') continue;
      try {
        thawGraphDefineProperty(bound, prop, thawOwnDescriptor(fn, prop));
      } catch (error) { /* non-configurable on `fn` itself -- leave unset */ }
    }
    return bound;
  };
  // `value instanceof constructor`. An imported class reached through its generated dispatcher
  // (`__thaw_class_ctor_<hex of "$new$pkg::Class">`) is a plain function with no `prototype`: it stands for the class
  // named by its symbol, so the value's chain is matched by constructor name instead of throwing.
  // The live view of a caught Error (`catch (e)` handed on as `any`) takes an Error's shape: `message` and a
  // default `name` are not own enumerable properties, and it converts to `name: message`.
  globalThis.__thaw_error_view = (view) => {
    thawGraphDefineProperty(view, 'message', { enumerable: false });
    if (view.name === 'Error' || view.name === 'TypeError' || view.name === 'RangeError' || view.name === 'SyntaxError') {
      thawGraphDefineProperty(view, 'name', { enumerable: false });
    }
    Object.setPrototypeOf(view, Error.prototype);
    thawGraphDefineProperty(view, 'stack', { configurable: true, writable: true, value: `${view.name}: ${view.message}` });
  };
  globalThis.__thaw_json_host_instanceof = (value, constructor) => {
    if (typeof constructor === 'function' && thawGraphApply(thawStringStartsWith, constructor.name, ['__thaw_class_ctor_'])) {
      const prototype = constructor.prototype;
      if (prototype === null || (typeof prototype !== 'object' && typeof prototype !== 'function')) {
        const hex = thawGraphApply(thawStringSlice, constructor.name, ['__thaw_class_ctor_'.length]);
        let symbol = '';
        for (let i = 0; i + 1 < hex.length; i += 2) symbol += String.fromCharCode(parseInt(thawGraphApply(thawStringSlice, hex, [i, i + 2]), 16));
        const name = thawGraphApply(thawStringSlice, symbol, [thawGraphApply(thawStringIndexOf, symbol, ['::']) + 2]);
        for (let o = value; o !== null && (typeof o === 'object' || typeof o === 'function'); o = thawGraphGetPrototypeOf(o)) {
          const own = thawGraphReflectGetOwnPropertyDescriptor(o, 'constructor');
          if (own !== undefined && typeof own.value === 'function' && own.value.name === name) return true;
        }
        return false;
      }
    }
    return value instanceof constructor;
  };
  // Per-evaluation class identity of a lifted class that captures locals: token -> the prototype that evaluation's
  // instances inherit from (it inherits the lifted class's own prototype and names the evaluation's constructor).
  // Token -> WeakRef(prototype): the prototype lives as long as its constructor value or a linked instance (the
  // instance's extras record holds it, see `linkEval`); dead entries are swept when the table doubles.
  let thawEvalSweepAt = 256;
  const thawEvalPrototypes = new thawGraphMapConstructor();
  // Token -> WeakRef(the evaluation's JS class) for a class with a JS-realm base; swept when the table doubles.
  let thawEvalClassSweepAt = 256;
  const thawEvalClasses = new thawGraphMapConstructor();
  const thawEvalFilled = new WeakSet();
  const thawEvalSweepClasses = () => {
    if (thawEvalClasses.size < thawEvalClassSweepAt) return;
    const dead = [];
    thawGraphApply(thawGraphMapForEach, thawEvalClasses, [(ref, key) => {
      if (thawGraphApply(thawWeakRefDeref, ref, []) === undefined) thawGraphApply(thawGraphArrayPush, dead, [key]);
    }]);
    for (let i = 0; i < dead.length; i++) thawGraphApply(thawGraphMapDelete, thawEvalClasses, [dead[i]]);
    thawEvalClassSweepAt = thawEvalClasses.size * 2 > 256 ? thawEvalClasses.size * 2 : 256;
  };
  const thawCopyOwn = (from, to, skip) => {
    const keys = thawGraphReflectOwnKeys(from);
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      if (skip(key) || thawGraphReflectGetOwnPropertyDescriptor(to, key) !== undefined) continue;
      thawGraphReflectDefineProperty(to, key, thawGraphReflectGetOwnPropertyDescriptor(from, key));
    }
  };
  // The class `new.target` of one evaluation's `super()`: that evaluation's JS class when its value was registered
  // (filled once with the members of `C'` and of the local classes it extends), else the shared `C'`.
  thawGraphDefineProperty(globalThis, '__thaw_eval_class_fill', {
    value: (shared, token) => {
      const ref = thawGraphApply(thawGraphMapGet, thawEvalClasses, [token]);
      const evalClass = ref === undefined ? undefined : thawGraphApply(thawWeakRefDeref, ref, []);
      if (evalClass === undefined) return shared;
      if (!thawGraphApply(thawWeakSetHas, thawEvalFilled, [evalClass])) {
        thawGraphApply(thawWeakSetAdd, thawEvalFilled, [evalClass]);
        for (let k = shared; typeof k === 'function' && thawGraphReflectGetOwnPropertyDescriptor(k, '@@aot_layout') !== undefined; k = thawGraphGetPrototypeOf(k)) {
          thawCopyOwn(k.prototype, evalClass.prototype, key => key === 'constructor');
          thawCopyOwn(k, evalClass, key => key === 'length' || key === 'name' || key === 'prototype' || key === '@@aot_layout');
        }
        thawGraphDefineProperty(evalClass, '@@aot_layout', { value: shared['@@aot_layout'], writable: true, configurable: true });
      }
      return evalClass;
    },
    writable: false, configurable: false,
  });
  thawGraphDefineProperty(globalThis, '__thaw_register_eval_ctor', {
    value: (token, name, liftedName, constructor, base, jsBase) => {
      if (typeof jsBase === 'function') {
        // a class with a JS-realm base: the value is the evaluation's own JS class, extending that base (a local
        // JS-base class's value for a derived local class), so `getPrototypeOf(A) === base`. The AOT members are
        // copied onto it when the first instance is built (`__thaw_eval_class_fill`).
        const evalClass = class extends jsBase {
          constructor(...args) { return constructor(...args); }
        };
        thawGraphDefineProperty(evalClass, 'name', { value: name, configurable: true });
        thawEvalSweepClasses();
        thawGraphApply(thawGraphMapSet, thawEvalClasses, [token, new thawWeakRefConstructor(evalClass)]);
        return evalClass;
      }
      // linked below to the lifted class's wrapper prototype chain when its first instance is projected
      const proto = thawGraphObjectCreate(Object.prototype);
      thawGraphDefineProperty(proto, 'constructor', { value: constructor, writable: true, configurable: true });
      thawGraphDefineProperty(constructor, 'prototype', { value: proto, writable: false, enumerable: false, configurable: false });
      thawGraphDefineProperty(constructor, 'name', { value: name, configurable: true });
      // a derived class inherits the statics of its base's constructor value
      if (typeof base === 'function') thawGraphObjectSetPrototypeOf(constructor, base);
      if (thawEvalPrototypes.size >= thawEvalSweepAt) {
        const dead = [];
        thawGraphApply(thawGraphMapForEach, thawEvalPrototypes, [(ref, key) => {
          if (thawGraphApply(thawWeakRefDeref, ref, []) === undefined) thawGraphApply(thawGraphArrayPush, dead, [key]);
        }]);
        for (let i = 0; i < dead.length; i++) thawGraphApply(thawGraphMapDelete, thawEvalPrototypes, [dead[i]]);
        thawEvalSweepAt = thawEvalPrototypes.size * 2 > 256 ? thawEvalPrototypes.size * 2 : 256;
      }
      thawGraphApply(thawGraphMapSet, thawEvalPrototypes, [token, new thawWeakRefConstructor(proto)]);
      if (thawEvalLinkOn !== undefined) thawEvalLinkOn();
      return constructor;
    },
    writable: false, configurable: false,
  });
  // Stand-in class prototypes by suffix ancestry (`Derived\u001fBase`), shared by all wrappers.
  const thawProjectionChains = new thawGraphMapConstructor();
  thawGraphDefineProperty(globalThis, '__thaw_adopt_extras', {
    value: (wrapper, old) => {
      const record = thawGraphApply(thawOriginSerialGet, thawProjectionRecords, [wrapper]);
      if (old === undefined) {
        // a new object without extras: link its evaluation prototypes now, while the constructor value is still alive
        const link = thawGraphApply(thawOriginSerialGet, thawEvalLinkers, [wrapper]);
        if (link !== undefined) link();
        return undefined;
      }
      if (record === undefined || old.target === record.target) return old;
      record.protos = old.protos;
      const keys = thawGraphReflectOwnKeys(old.target);
      for (let i = 0; i < keys.length; i++) {
        const index = thawGraphApply(thawGraphMapGet, record.positions, [keys[i]]);
        // a declared field is native state; only a method shadowed by an own property carries over
        if (index !== undefined && !(record.isClass && record.methods[index])) continue;
        thawGraphReflectDefineProperty(record.target, keys[i], thawGraphReflectGetOwnPropertyDescriptor(old.target, keys[i]));
      }
      return record;
    },
    writable: false, configurable: false,
  });
  // The own enumerable string keys a class-instance wrapper gained beyond its declared fields, as JSON text in
  // `Reflect.ownKeys` order (`''` when there are none). Native code (the typed JSON encoder) asks for it by pointer.
  thawGraphDefineProperty(globalThis, '__thaw_native_extras_json', {
    value: record => {
      const declared = record.positions;
      const wrapper = record.target;
      const keys = thawGraphReflectOwnKeys(wrapper);
      const extras = {};
      let found = false;
      for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        if (typeof key !== 'string' || thawGraphApply(thawGraphMapGet, declared, [key]) !== undefined) continue;
        const descriptor = thawGraphReflectGetOwnPropertyDescriptor(wrapper, key);
        if (!descriptor || !descriptor.enumerable) continue;
        extras[key] = thawGraphReflectGet(wrapper, key);
        found = true;
      }
      return found ? thawGraphStringify(extras) : '';
    },
    writable: false, configurable: false,
  });
  // The templates of the fixed-layout wrappers: per compile site, the metadata and callbacks every wrapper of it shares.
  const thawNativeLayouts = new thawGraphMapConstructor();
  thawGraphDefineProperty(globalThis, '__thaw_native_layout_ready', {
    value: id => thawGraphApply(thawGraphMapHas, thawNativeLayouts, [id]),
    writable: false, configurable: false,
  });
  thawGraphDefineProperty(globalThis, '__thaw_native_layout_wrapper', {
    // `state` is the wrapper's own integrity/descriptor callback (it captures its owner); the rest is the site's.
    value: (id, state) => {
      const entry = thawGraphApply(thawGraphMapGet, thawNativeLayouts, [id]);
      return thawGraphApply(globalThis.__thaw_object_with_native_getters, { entry, state }, entry.template);
    },
    writable: false, configurable: false,
  });
  thawGraphDefineProperty(globalThis, '__thaw_object_with_native_getters', {
    value: function (...all) {
      // A numeric first argument is the compile site: its arguments become that site's shared template.
      let template = all;
      // `this` is the site's entry when a later wrapper is built from it: what is derived from the template alone
      // (keys, positions, class names) is computed once per site.
      let entry = this;
      let stateOverride;
      if (entry !== undefined && entry !== globalThis && typeof entry === 'object' && entry.entry !== undefined) {
        stateOverride = entry.state;
        entry = entry.entry;
      }
      if (typeof all[0] === 'number') {
        template = thawGraphApply(thawGraphArraySlice, all, [1]);
        entry = { template, shared: undefined };
        thawGraphApply(thawGraphMapSet, thawNativeLayouts, [all[0], entry]);
      }
      let shared = entry !== undefined && entry !== globalThis && typeof entry === 'object' ? entry.shared : undefined;
      if (shared === undefined) {
        const [wireKeys, readable, writable, accessors, methods, ...rest] = template;
        // Symbol-keyed members arrive as wire text (`\u001f@@name`, registered/unique
        // symbol text): the JS-visible keys are the mapped Symbols, native callbacks keep wire text.
        const sharedKeys = thawGraphApply(thawGraphArrayMap, wireKeys, [thawPropertyKey]);
        // A class instance passes its class name before the callbacks: its method
        // keys become non-enumerable members of a prototype that names the class.
        const sharedAncestry = typeof rest[0] === 'string' ? rest[0] : undefined;
        const sharedPositions = new thawGraphMapConstructor();
        for (let i = 0; i < sharedKeys.length; i++) thawGraphApply(thawGraphMapSet, sharedPositions, [sharedKeys[i], i]);
        const sharedCallbacks = sharedAncestry === undefined ? rest : thawGraphApply(thawGraphArraySlice, rest, [1]);
        const sharedState = thawGraphApply(thawGraphArraySlice, sharedCallbacks, [sharedKeys.length * 2]);
        let sharedHasAccessor = false;
        for (let i = 0; i < sharedKeys.length; i++) if (accessors[i]) sharedHasAccessor = true;
        shared = {
          wireKeys, readable, writable, accessors, methods, state: sharedState,
          defineWrites: thawGraphApply(thawGraphArraySlice, sharedState, [1]),
          hasAccessor: sharedHasAccessor && true, closedAccessors: accessors[sharedKeys.length] !== true,
          keys: sharedKeys, ancestry: sharedAncestry, positions: sharedPositions,
          callbacks: sharedCallbacks,
          names: undefined, displayName: sharedAncestry,
        };
        if (entry !== undefined && entry !== globalThis && typeof entry === 'object' && entry.template === template) entry.shared = shared;
      }
      const { wireKeys, readable, writable, accessors, methods } = shared;
      const keys = shared.keys;
      const ancestry = shared.ancestry;
      const callbacks = shared.callbacks;
      const isClass = ancestry !== undefined;
      const target = {};
      let displayName = shared.displayName;
      // `chain[k]` is the prototype of `names[k]`; `real` is the first level with a real JS class.
      let names;
      let chain;
      let real;
      if (isClass) {
        names = shared.names ??= thawGraphApply(thawStringSplit, ancestry, ['\u001f']);
        const display = name => {
          // Module-scoped classes are mangled `__thawmod<N>_Name`.
          if (thawGraphApply(thawStringStartsWith, name, ['__thawmod'])) {
            const cut = thawGraphApply(thawStringIndexOf, name, ['_', 9]);
            if (cut > 9) return thawGraphApply(thawStringSlice, name, [cut + 1]);
          }
          return name;
        };
        displayName = shared.displayName = display(names[0]);
        // A real class keeps `instanceof` and `constructor` exact and its own chain covers the
        // ancestors above it. Levels below it get named stand-ins, cached per suffix ancestry so
        // every wrapper of the class shares one chain.
        real = names.length;
        for (let k = 0; k < names.length; k++) {
          const realClass = globalThis['__thaw_class_value_' + names[k]];
          if (typeof realClass === 'function' && realClass.prototype) { real = k; break; }
        }
        chain = [];
        let parent = Object.prototype;
        if (real < names.length) {
          parent = globalThis['__thaw_class_value_' + names[real]].prototype;
          chain[real] = parent;
        }
        for (let k = real - 1; k >= 0; k--) {
          const key = thawGraphApply(thawGraphArrayJoin, thawGraphApply(thawGraphArraySlice, names, [k]), ['\u001f']);
          let proto = thawGraphApply(thawGraphMapGet, thawProjectionChains, [key]);
          if (proto === undefined) {
            proto = thawGraphObjectCreate(parent);
            const constructor = thawGraphDefineProperty(function () {}, 'name', { value: display(names[k]), configurable: true });
            thawGraphDefineProperty(proto, 'constructor', { value: constructor, writable: true, configurable: true });
            thawGraphDefineProperty(constructor, 'prototype', { value: proto });
            thawGraphApply(thawGraphMapSet, thawProjectionChains, [key, proto]);
          }
          chain[k] = proto;
          parent = proto;
        }
        thawGraphObjectSetPrototypeOf(target, chain[0]);
      }
      const positions = shared.positions;
      for (let i = 0; i < keys.length; i++) {
        // A class method is a prototype member in Node: it is reachable through `get`/`in`
        // below but is not an own property of the instance.
        if (isClass && methods[i]) {
          if (accessors[i]) {
            // `methods[i]` names the declaring class: its accessor lives on that level's prototype.
            let level = 0;
            for (let k = 0; k < names.length; k++) if (names[k] === methods[i]) { level = k; break; }
            const top = Math.min(level, chain.length - 1);
            const proto = chain[top];
            if (top === real && real < names.length
              && thawGraphReflectGetOwnPropertyDescriptor(proto, keys[i])) continue;
            thawGraphDefineProperty(proto, keys[i], {
              get: readable[i] ? callbacks[i * 2] : undefined,
              set: writable[i] ? callbacks[i * 2 + 1] : undefined,
              enumerable: false, configurable: true,
            });
          }
          continue;
        } else if (accessors[i]) {
          thawGraphDefineProperty(target, keys[i], {
            get: readable[i] ? callbacks[i * 2] : undefined,
            set: writable[i] ? callbacks[i * 2 + 1] : undefined,
            enumerable: true, configurable: true,
          });
        } else {
          thawGraphDefineProperty(target, keys[i], {
            value: undefined, writable: true, enumerable: true, configurable: true,
          });
        }
      }
      // state: the integrity/descriptor callback (see `ask`), then one defining write per field
      const stateCallback = stateOverride !== undefined ? stateOverride : shared.state[0];
      // operation 0..3: extensible, sealed, frozen, entirely default; 4: set the state; 5..7: get/set/can-set a flags word
      // The callback captures its owner and has no receiver: supplying this wrapper as its JS `this` would make the
      // graph callback encode the whole Proxy holder and recursively enter sync(), so a private empty holder is used.
      const stateReceiver = thawGraphObjectCreate(null);
      const ask = (operation, key, bits) => thawGraphApply(stateCallback, stateReceiver, [operation, key === undefined ? '' : key, bits === undefined ? 0 : bits]);
      const defineWrites = shared.defineWrites;
      let wrapper;
      const record = { target, positions, methods, isClass, protos: undefined };
      let extrasPinned = false;
      const pinExtras = () => {
        if (extrasPinned || thawExtrasPinNative === undefined) return;
        extrasPinned = true;
        thawGraphApply(thawExtrasPinNative, undefined, [wrapper, record]);
      };
      const read = index => thawGraphApply(callbacks[index * 2], wrapper, []);
      // A receiver-aware method reads as one stable function per wrapper. Each call rebinds to
      // the call's own receiver when that is another projected owner (`m.call(otherView)`).
      const methodFunctions = [];
      const method = index => methodFunctions[index] ??= thawGraphDefineProperty(function (...args) {
        const receiver = isClass || thawGraphApply(thawProjectedReceiverHas, thawProjectedReceivers, [this])
          ? this : wrapper;
        return thawGraphApply(thawGraphApply(callbacks[index * 2], receiver, []), undefined, args);
      }, 'name', { value: keys[index], configurable: true });
      const value = index => methods[index] ? method(index) : read(index);
      const write = (index, value) => thawGraphApply(callbacks[index * 2 + 1], wrapper, [value]);
      const defineWrite = (index, value, requested) =>
        thawGraphApply(defineWrites[index], wrapper, [value, requested]);
      // State callbacks take their owner as the receiver, like the field callbacks (the wrapper resolves to its native owner).
      const flags = key => thawGraphNumber(ask(5, key));
      let syncing = false;
      // The native state epoch this wrapper last brought over: while it is unchanged nothing can differ.
      let syncedEpoch = -1;
      // A new wrapper's shadow target starts with the default descriptors, so a still-default native owner needs no first pass.
      let syncedClean = true;
      const sync = () => {
        if (syncing) return;
        const epoch = thawStateEpoch();
        if (epoch === syncedEpoch) return;
        // An object whose native state is still entirely default (and was synced so) has nothing to bring over.
        if (ask(3)) {
          if (syncedClean) { syncedEpoch = epoch; return; }
          syncedClean = true;
        } else syncedClean = false;
        syncing = true;
        try {
        // A direct native Object.freeze/seal/preventExtensions can run after
        // this wrapper was created. Bring the Proxy target into the same
        // state before reporting descriptors or extensibility; Proxy
        // invariants require the target to carry non-configurable flags.
        const nativeFrozen = ask(2);
        const nativeSealed = nativeFrozen || ask(1);
        for (let i = 0; i < keys.length; i++) {
          if (isClass && methods[i]) continue;
          const key = keys[i];
          let current = thawGraphReflectGetOwnPropertyDescriptor(target, key);
          const bits = flags(wireKeys[i]);
          if (!accessors[i]) {
            // A field the alias deleted (`delete p.name`) is absent from the wrapper until it is written again.
            if (bits & 8) {
              if (current) thawGraphReflectDeleteProperty(target, key);
              continue;
            }
            if (!current) {
              thawGraphDefineProperty(target, key, { value: undefined, writable: true, enumerable: true, configurable: true });
              current = thawGraphReflectGetOwnPropertyDescriptor(target, key);
            }
          }
          const configurable = !!(bits & 4) && !nativeSealed;
          const enumerable = !!(bits & 2);
          if (accessors[i]) {
            if (current.configurable && (!configurable || current.enumerable !== enumerable)) {
              thawGraphReflectDefineProperty(target, key, { configurable, enumerable });
            }
          } else if (current.configurable || current.writable) {
            const writableNow = !!(bits & 1) && !nativeFrozen;
            const update = { configurable, enumerable, writable: writableNow };
            if (!writableNow || !configurable) update.value = value(i);
            thawGraphReflectDefineProperty(target, key, update);
          }
        }
        if (!ask(0)) {
          thawGraphReflectPreventExtensions(target);
        }
        syncedEpoch = epoch;
        } finally { syncing = false; }
      };
      // A lifted class that captures locals carries its evaluation token: the wrapper inherits from that
      // evaluation's prototype (so `x.constructor` and `x instanceof F` are per evaluation). The token is read
      // on first use of the constructor or prototype, once the wrapper is interned (its methods need the owner).
      let evalLinked = !isClass;
      const linkEval = () => {
        if (evalLinked || (thawEvalPrototypes.size === 0 && record.protos === undefined)) return;
        evalLinked = true;
        const used = [];
        if (record.protos !== undefined) {
          // a rebuilt wrapper of an object linked before: the record carries the prototypes
          for (let i = 0; i < record.protos.length; i++) thawGraphApply(thawGraphArrayPush, used, [record.protos[i]]);
        } else {
          // every lifted level of the class chain has an evaluation token method `__thaw_tokof_N` (N grows with the
          // declaration order, base first): the prototypes of the evaluations chain base -> derived above the
          // stand-in prototype
          for (let i = 0; i < keys.length; i++) {
            if (typeof keys[i] !== 'string' || !isClass || !methods[i] || !thawGraphApply(thawStringStartsWith, keys[i], ['__thaw_tokof_'])) continue;
            let token;
            try { token = thawGraphApply(thawGraphApply(callbacks[i * 2], wrapper, []), wrapper, []); } catch (error) { evalLinked = false; return; }
            // a wrapper read before it is interned has no owner yet: try again on the next use
            if (typeof token !== 'number') { evalLinked = false; return; }
            const ref = thawGraphApply(thawGraphMapGet, thawEvalPrototypes, [token]);
            const proto = ref === undefined ? undefined : thawGraphApply(thawWeakRefDeref, ref, []);
            if (proto !== undefined) thawGraphApply(thawGraphArrayPush, used, [proto]);
          }
        }
        let parent = chain[0];
        for (let i = 0; i < used.length; i++) {
          thawGraphObjectSetPrototypeOf(used[i], parent);
          parent = used[i];
        }
        if (parent !== chain[0]) {
          thawGraphObjectSetPrototypeOf(target, parent);
          // the instance's extras record keeps the prototypes for as long as the native object lives
          record.protos = used;
          pinExtras();
        }
      };
      wrapper = new thawGraphProxy(target, {
        getPrototypeOf() { linkEval(); return thawGraphGetPrototypeOf(target); },
        get(_target, key, receiver) {
          if (key === 'constructor') linkEval();
          sync();
          const index = thawGraphApply(thawGraphMapGet, positions, [key]);
          if (index === undefined) return thawGraphReflectGet(target, key, receiver);
          if (accessors[index]) return thawGraphReflectGet(target, key, receiver);
          if (isClass && methods[index]) {
            // An own property assigned over the method shadows it.
            return thawGraphReflectGetOwnPropertyDescriptor(target, key)
              ? thawGraphReflectGet(target, key, receiver) : method(index);
          }
          const descriptor = thawGraphReflectGetOwnPropertyDescriptor(target, key);
          if (!descriptor) return thawGraphReflectGet(target, key, receiver);
          return descriptor.configurable || descriptor.writable ? value(index) : descriptor.value;
        },
        set(_target, key, value, receiver) {
          sync();
          const index = thawGraphApply(thawGraphMapGet, positions, [key]);
          // A key outside the fixed native layout lives on the JS shadow target only.
          if (index === undefined) {
            pinExtras();
            return thawGraphReflectSet(target, key, value);
          }
          if (accessors[index]) return thawGraphReflectSet(target, key, value, receiver);
          if (isClass && methods[index]) {
            pinExtras();
            return thawGraphReflectSet(target, key, value);
          }
          if (flags(wireKeys[index]) & 8) {
            // Writing a deleted field adds it back (last in key order).
            ask(6, wireKeys[index], 16);
            sync();
          }
          if (!(flags(wireKeys[index]) & 1)) return false;
          write(index, value);
          return true;
        },
        deleteProperty(_target, key) {
          sync();
          // Native fixed-layout fields cannot be removed from the owner.
          // Leaving the Proxy default would delete only its shadow slot.
          const index = thawGraphApply(thawGraphMapGet, positions, [key]);
          if (index !== undefined && !(isClass && methods[index])) {
            // A configurable data field of a class instance is deleted on the native owner (it turns absent).
            if (!isClass || accessors[index]) return false;
            if (flags(wireKeys[index]) & 8) return true;
            if (!ask(7, wireKeys[index], 8)) return false;
            if (!ask(6, wireKeys[index], 8)) return false;
            sync();
            return true;
          }
          return thawGraphReflectDeleteProperty(target, key);
        },
        has(_target, key) {
          sync();
          const index = thawGraphApply(thawGraphMapGet, positions, [key]);
          if (isClass && index !== undefined && methods[index]) return true;
          return thawGraphReflectHas(target, key);
        },
        ownKeys() { sync(); return thawGraphReflectOwnKeys(target); },
        getOwnPropertyDescriptor(_target, key) {
          sync();
          const descriptor = thawGraphReflectGetOwnPropertyDescriptor(target, key);
          const index = thawGraphApply(thawGraphMapGet, positions, [key]);
          if (index === undefined || accessors[index] || !descriptor || (isClass && methods[index])) return descriptor;
          return { value: descriptor.configurable || descriptor.writable ? value(index) : descriptor.value,
            writable: descriptor.writable, enumerable: descriptor.enumerable,
            configurable: descriptor.configurable };
        },
        isExtensible() { sync(); return ask(0); },
        preventExtensions() {
          sync();
          if (!ask(4, '', keys.length ? 1 : 3)) return false;
          return thawGraphReflectPreventExtensions(target);
        },
        defineProperty(_target, key, descriptor) {
          sync();
          const index = thawGraphApply(thawGraphMapGet, positions, [key]);
          if (index === undefined) {
            pinExtras();
            return thawGraphReflectDefineProperty(target, key, descriptor);
          }
          if (isClass && methods[index]) {
            pinExtras();
            return thawGraphReflectDefineProperty(target, key, descriptor);
          }
          if (!accessors[index] && flags(wireKeys[index]) & 8) {
            ask(6, wireKeys[index], 16);
            sync();
          }
          const before = thawGraphReflectGetOwnPropertyDescriptor(target, key);
          const updated = { ...descriptor };
          if (!accessors[index]) {
            if ('get' in descriptor || 'set' in descriptor) return false;
          } else if ('get' in descriptor || 'set' in descriptor || 'value' in descriptor
              || 'writable' in descriptor) {
            // Replacing the native accessor itself needs a distinct owner
            // metadata mutation, not merely a change to this JS target.
            return false;
          }
          const requested = ((updated.writable ?? before.writable) ? 1 : 0)
            | ((updated.enumerable ?? before.enumerable) ? 2 : 0)
            | ((updated.configurable ?? before.configurable) ? 4 : 0);
          if (!ask(7, wireKeys[index], requested)) return false;
          // Check the JS target transition without changing it. The native
          // value write may still throw; committing target attributes first
          // would leave the alias with a descriptor the owner never accepted.
          const probe = thawGraphObjectCreate(null);
          if (!thawGraphReflectDefineProperty(probe, key, before)
              || !thawGraphReflectDefineProperty(probe, key, updated)) return false;
          if (!accessors[index] && 'value' in descriptor) {
            const current = flags(wireKeys[index]);
            // A frozen, non-writable field accepts the same value without a
            // write. Configurable non-writable fields accept a new value via
            // DefineOwnProperty, unlike ordinary assignment.
            if (!(current & 1) && !(current & 4)) {
              if (!thawGraphObjectIs(descriptor.value, value(index))) return false;
            } else {
              if (!defineWrite(index, descriptor.value, requested)) return false;
            }
          }
          // A fixed field can coerce the written value. Once the target
          // becomes non-configurable and non-writable, Proxy invariants need
          // its actual stored value, including for an attributes-only update.
          if (!accessors[index]) updated.value = value(index);
          if (!ask(6, wireKeys[index], requested)) return false;
          if (!thawGraphReflectDefineProperty(target, key, updated)) return false;
          if (thawGraphObjectIsFrozen(target)) ask(4, '', 3);
          else if (thawGraphObjectIsSealed(target)) ask(4, '', 2);
          return true;
        },
      });
      if (!shared.hasAccessor && shared.closedAccessors) thawGraphApply(thawNapiWeakSetAdd, thawNativeWrapperSet, [wrapper]);
      thawGraphApply(thawProjectedReceiverAdd, thawProjectedReceivers, [wrapper]);
      thawGraphApply(thawClassProjectionSet, thawProjectionRecords, [wrapper, record]);
      if (isClass) thawGraphApply(thawClassProjectionSet, thawEvalLinkers, [wrapper, linkEval]);
      if (isClass) {
        thawGraphApply(thawClassProjectionSet, thawClassProjectionNames, [wrapper, displayName]);
      }
      return wrapper;
    },
    writable: false, configurable: false,
  });
  thawGraphDefineProperty(globalThis, '__thaw_array_with_native_view', {
    value: (canWrite, lenCb, getCb, setCb, pushCb, resizeCb, holeCb, presentCb, rawCb) => {
      const target = [];
      const receiver = thawGraphObjectCreate(null);
      const len = () => thawGraphApply(lenCb, receiver, []);
      const at = index => thawGraphApply(getCb, receiver, [index]);
      const has = index => index < len() && thawGraphApply(presentCb, receiver, [index]);
      const indexOf = key => {
        if (typeof key !== 'string') return -1;
        const number = thawGraphNumber(key);
        return number >>> 0 === number && number !== 4294967295
          && thawGraphString(number) === key ? number : -1;
      };
      const write = (index, value) => {
        if (!canWrite) return false;
        const length = len();
        // An owner-backed element callback answers `false` for a value that is not storable.
        if (index < length) return thawGraphApply(setCb, receiver, [index, value]) !== false;
        if (index === length) return thawGraphApply(pushCb, receiver, [value]) !== false;
        thawGraphApply(resizeCb, receiver, [index + 1]);
        return thawGraphApply(setCb, receiver, [index, value]) !== false;
      };
      const resize = value => {
        const length = thawGraphNumber(value);
        if (length >>> 0 !== length) throw new RangeError('Invalid array length');
        thawGraphApply(resizeCb, receiver, [length]);
        return true;
      };
      // A tagged template's strings array: `.raw` is the registered sibling, frozen like the array.
      let raw;
      const rawArray = () => {
        if (raw === undefined) {
          const found = typeof rawCb === 'function' ? thawGraphApply(rawCb, receiver, []) : null;
          raw = found && found.length > 0 ? thawGraphObjectFreeze(found) : null;
        }
        return raw;
      };
      const view = new thawGraphProxy(target, {
        get(_target, key, self) {
          if (key === 'length') return len();
          const index = indexOf(key);
          if (index >= 0) return has(index) ? at(index) : undefined;
          if (key === 'raw' && !thawGraphReflectHas(target, key)) {
            const found = rawArray();
            if (found) return found;
          }
          return thawGraphReflectGet(target, key, self);
        },
        set(_target, key, value) {
          if (key === 'length') return resize(value);
          const index = indexOf(key);
          if (index < 0) return thawGraphReflectSet(target, key, value);
          return write(index, value);
        },
        has(_target, key) {
          if (key === 'length') return true;
          const index = indexOf(key);
          return index >= 0 ? has(index) : thawGraphReflectHas(target, key);
        },
        deleteProperty(_target, key) {
          const index = indexOf(key);
          if (index < 0) return thawGraphReflectDeleteProperty(target, key);
          if (index < len()) thawGraphApply(holeCb, receiver, [index]);
          return true;
        },
        ownKeys() {
          const keys = [];
          const length = len();
          for (let index = 0; index < length; index++)
            if (has(index)) thawGraphApply(thawGraphArrayPush, keys, [thawGraphString(index)]);
          thawGraphApply(thawGraphArrayPush, keys, ['length']);
          const extra = thawGraphReflectOwnKeys(target);
          for (let i = 0; i < extra.length; i++)
            if (extra[i] !== 'length') thawGraphApply(thawGraphArrayPush, keys, [extra[i]]);
          return keys;
        },
        getOwnPropertyDescriptor(_target, key) {
          if (key === 'length')
            return { value: len(), writable: true, enumerable: false, configurable: false };
          const index = indexOf(key);
          if (index < 0) return thawGraphReflectGetOwnPropertyDescriptor(target, key);
          if (!has(index)) return undefined;
          return { value: at(index), writable: canWrite, enumerable: true, configurable: true };
        },
        defineProperty(_target, key, descriptor) {
          if ('get' in descriptor || 'set' in descriptor) return false;
          if (key === 'length') return 'value' in descriptor ? resize(descriptor.value) : true;
          const index = indexOf(key);
          if (index < 0) return thawGraphReflectDefineProperty(target, key, descriptor);
          return 'value' in descriptor ? write(index, descriptor.value) : has(index);
        },
      });
      thawGraphApply(thawProjectedReceiverAdd, thawNativeViews, [view]);
      return view;
    },
    writable: false, configurable: false,
  });
  thawGraphDefineProperty(globalThis, '__thaw_collection_with_native_view', {
    value: (isMap, keyKind, valueKind, sizeCb, hasCb, getCb, setCb, deleteCb, clearCb, keysCb, nextKeyCb) => {
      const receiver = thawGraphObjectCreate(null);
      const keyOk = key => keyKind === 'any' || typeof key === keyKind;
      const valueOk = value => valueKind === 'any' || typeof value === valueKind;
      const keys = () => thawGraphApply(keysCb, receiver, []);
      const has = key => keyOk(key) && thawGraphApply(hasCb, receiver, [key]) === true;
      const get = key => keyOk(key) ? thawGraphApply(getCb, receiver, [key]) : undefined;
      const proto = thawGraphObjectCreate(isMap ? thawGraphMapConstructor.prototype : thawGraphSetConstructor.prototype);
      const view = thawGraphObjectCreate(proto);
      const define = (name, fn) => thawGraphDefineProperty(proto, name,
        { value: fn, writable: true, configurable: true, enumerable: false });
      const iterate = mode => {
        let cursor = 0;
        let done = false;
        const iterator = thawGraphObjectCreate(isMap ? thawMapIteratorPrototype : thawSetIteratorPrototype);
        const advance = () => {
          if (done) return { value: undefined, done: true };
          // Retain the view along with its callbacks while an iterator outlives its receiver.
          const step = thawGraphApply(nextKeyCb, view, [cursor]);
          if (step.length === 0) {
            done = true;
            return { value: undefined, done: true };
          }
          cursor = step[0];
          const key = step[1];
          const value = mode === 0 ? key : isMap ? get(key) : key;
          return { value: mode === 2 ? [key, value] : value, done: false };
        };
        thawGraphApply(thawOriginSerialSet, thawNativeIteratorSteps, [iterator, { isMap, advance }]);
        thawGraphDefineProperty(iterator, 'next', { value: function () {
          const state = thawGraphApply(thawOriginSerialGet, thawNativeIteratorSteps, [this]);
          if (state && state.isMap === isMap) return state.advance();
          return thawGraphApply(isMap ? thawMapIteratorNext : thawSetIteratorNext, this, []);
        }, writable: true, configurable: true });
        thawGraphApply(thawProjectedReceiverAdd, thawNativeViews, [iterator]);
        thawGraphApply(thawProjectedReceiverAdd, thawLiveIterators, [iterator]);
        return iterator;
      };
      const reject = () => new thawGraphTypeError(
        'Cannot store this value in a native ' + (isMap ? 'Map' : 'Set') + ' view');
      thawGraphDefineProperty(proto, 'size', {
        get: () => thawGraphApply(sizeCb, receiver, []), configurable: true, enumerable: false,
      });
      define('has', has);
      define('delete', key => keyOk(key) && thawGraphApply(deleteCb, receiver, [key]) === true);
      define('clear', () => { thawGraphApply(clearCb, receiver, []); });
      define('forEach', (callback, thisArg) => {
        if (typeof callback !== 'function') throw new thawGraphTypeError(String(callback) + ' is not a function');
        const iterator = iterate(2);
        for (let step = iterator.next(); !step.done; step = iterator.next()) {
          thawDateApply(callback, thisArg, [step.value[1], step.value[0], view]);
        }
      });
      if (isMap) {
        define('get', get);
        define('set', (key, value) => {
          if (!keyOk(key) || !valueOk(value)) throw reject();
          thawGraphApply(setCb, receiver, [key, value]);
          return view;
        });
        define('keys', () => iterate(0));
        define('values', () => iterate(1));
        define('entries', () => iterate(2));
        define(thawBootstrapIteratorKey, () => iterate(2));
      } else {
        define('add', value => {
          if (!keyOk(value)) throw reject();
          thawGraphApply(setCb, receiver, [value]);
          return view;
        });
        define('values', () => iterate(0));
        define('keys', () => iterate(0));
        define('entries', () => iterate(2));
        define(thawBootstrapIteratorKey, () => iterate(0));
      }
      thawGraphApply(thawOriginSerialSet, thawNativeCollections, [view, { isMap, keys, get }]);
      thawGraphApply(thawProjectedReceiverAdd, thawNativeViews, [view]);
      return view;
    },
    writable: false, configurable: false,
  });
  globalThis.__thaw_object_from_operations = (kinds, keysText, keyKinds, values, ...callbacks) => {
    const keys = thawGraphParse(keysText);
    const object = {};
    let callback = 0;
    for (let i = 0; i < kinds.length; i++) {
      const kind = kinds[i];
      if (kind === 'spread') {
        const source = values[i];
        if (source == null) continue;
        for (const key of Reflect.ownKeys(Object(source))) {
          if (!Object.getOwnPropertyDescriptor(source, key)?.enumerable) continue;
          Object.defineProperty(object, key, {
            value: source[key], writable: true, enumerable: true, configurable: true,
          });
        }
        continue;
      }
      if (kind === 'proto') {
        const prototype = values[i];
        if (prototype === null || typeof prototype === 'object' || typeof prototype === 'function') {
          Object.setPrototypeOf(object, prototype);
        }
        continue;
      }
      const key = keyKinds[i] ? globalThis.__thaw_property_key(keys[i]) : keys[i];
      if (kind === 'data') {
        Object.defineProperty(object, key, {
          value: values[i], writable: true, enumerable: true, configurable: true,
        });
        continue;
      }
      const fn = callbacks[callback++];
      if (kind === 'method') {
        // Name the wrapper after its key (verbatim from retired-engine runtime.js; the descriptor would name it `value`).
        const method = function (...args) { return fn(this, ...args); };
        thawGraphDefineProperty(method, 'name', { value: typeof key === 'symbol' ? '[' + (key.description || '') + ']' : thawGraphString(key), configurable: true });
        Object.defineProperty(object, key, {
          value: method,
          writable: true, enumerable: true, configurable: true,
        });
        continue;
      }
      const previous = Object.getOwnPropertyDescriptor(object, key);
      const accessor = previous && !('value' in previous) ? previous : {};
      Object.defineProperty(object, key, {
        get: kind === 'getter' ? function () { return fn(this); } : accessor.get,
        set: kind === 'setter' ? function (value) { fn(this, value); } : accessor.set,
        enumerable: true,
        configurable: true,
      });
    }
    return object;
  };
  // Host enumeration (`__thaw_json_host_enumerate`): own keys / values / entries, Map and Set contents,
  // a native collection view's live snapshot, and the prototype.
  const symbolKeyWire = (key) => /^\u0003R?\d+(:|$)/.test(key);
  // Set-like protocol snapshot (`thaw_tjs_dynamic_object_query`): validates size/has/keys like GetSetRecord and
  // returns the keys as a JSON object of `key: true`.
  globalThis.__thaw_set_like_snapshot = (value) => {
    const size = Number(value.size); const has = value.has; const keys = value.keys;
    if (Number.isNaN(size) || size < 0 || typeof has !== 'function' || typeof keys !== 'function') throw new TypeError('Set-like object requires non-negative size, has(), and keys()');
    const iterator = keys.call(value);
    if ((typeof iterator !== 'object' && typeof iterator !== 'function') || iterator === null || typeof iterator.next !== 'function') throw new TypeError('Set-like keys() must return an iterator');
    const out = Object.create(null);
    for (;;) {
      const step = iterator.next();
      if ((typeof step !== 'object' && typeof step !== 'function') || step === null) throw new TypeError('Set-like iterator result must be an object');
      if (step.done) break;
      out[String(step.value)] = true;
    }
    return JSON.stringify(out);
  };
  globalThis.__thaw_json_host_enumerate = (value, operation) => {
    const view = value !== null && typeof value === 'object' ? thawGraphApply(thawOriginSerialGet, thawNativeCollections, [value]) : undefined;
    if (view && operation >= 4 && operation <= 6) {
      const keys = view.keys();
      if (operation !== 6) return keys;
      return keys.map((key) => view.get(key));
    }
    switch (operation) {
      case 0: {
        const entries = Object.entries(value);
        // an enumerable symbol compiled code made is listed under its native text, which native code reads as a symbol key
        if (value !== null && typeof value === 'object') {
          for (const key of Reflect.ownKeys(value)) {
            if (typeof key !== 'symbol') continue;
            const text = thawSymbolTexts.get(key);
            if (text !== undefined && Object.prototype.propertyIsEnumerable.call(value, key)) entries.push([text, value[key]]);
          }
        }
        return entries;
      }
      case 1: return Reflect.ownKeys(value);
      case 2: return Object.keys(value).filter((key) => !symbolKeyWire(key));
      case 3: { const keys = Object.keys(value); return Object.values(value).filter((_, index) => !symbolKeyWire(keys[index])); }
      case 4: return Array.from(Map.prototype.keys.call(value));
      case 5: return Array.from(Set.prototype.values.call(value));
      case 6: return Array.from(Map.prototype.values.call(value));
      case 7: return [...value];
      case 8: return [Reflect.getPrototypeOf(value)];
      // for-in keys: enumerable string keys along the prototype chain; a name is decided by the
      // nearest object that has it, even when that property is non-enumerable.
      case 9: {
        const out = [], seen = new Set();
        for (let o = value; o !== null; o = Reflect.getPrototypeOf(o)) {
          const enumerable = new Set(Object.keys(o));
          for (const k of Reflect.ownKeys(o)) {
            if (typeof k !== 'string' || seen.has(k)) continue;
            seen.add(k);
            if (enumerable.has(k) && !symbolKeyWire(k)) out.push(k);
          }
        }
        return out;
      }
      case 10: return Array.from(Map.prototype.entries.call(value));
      case 11: return Array.from(Set.prototype.values.call(value));
      default: throw new TypeError('Invalid native host enumeration');
    }
  };
  // Host queries thaw-js answers in JS: native wrapper / integrity state, class projection name, collection kind.
  globalThis.__thaw_json_host_query = (value, operation) => {
    switch (operation) {
      case 17: return thawGraphApply(thawProjectedReceiverHas, thawNativeWrapperSet, [value]) ? '1' : '0';
      case 18: return Object.isFrozen(value) ? '1' : '0';
      case 19: return Object.isSealed(value) ? '1' : '0';
      case 20: return Reflect.isExtensible(value) ? '0' : '1';
      case 22: return Error.prototype.isPrototypeOf(value) ? '1' : '0';
      case 23: return thawGraphApply(thawOriginSerialGet, thawClassProjectionNames, [value]) ?? '';
      case 24: {
        const native = value !== null && typeof value === 'object' ? thawGraphApply(thawOriginSerialGet, thawNativeCollections, [value]) : undefined;
        if (native) return native.isMap ? 'map' : 'set';
        try { Map.prototype.has.call(value, undefined); return 'map'; } catch (_) {}
        try { Set.prototype.has.call(value, undefined); return 'set'; } catch (_) {}
        if (value !== null && typeof value === 'object') {
          try { Object.getOwnPropertyDescriptor(RegExp.prototype, 'flags').get.call(value); if (Object.prototype.toString.call(value) === '[object RegExp]') return 'regexp'; } catch (_) {}
        }
        return '';
      }
      // 32: the value's Object.prototype.toString tag (`[object Map]`, ...), from the captured realm intrinsic.
      case 32: return thawGraphApply(thawGraphObjectToString, value, []);
      default: throw new TypeError('Invalid native host query');
    }
  };
})();
