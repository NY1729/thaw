// The `thaw_tjs_*` semantics of thaw-js's host.rs, in script: handles, the graph wire, calls, host queries and
// compiled callbacks. Rust (bridge.rs) only marshals. Evaluates to the object bridge.rs calls into.
// ponytail: one realm; no zero-copy byte stores ("x"/"xj": byte values are copied), no native-error identity
// packets, no async compiled callbacks yet.
(function () {
  const U1 = '\u0001', U2 = '\u0002', U3 = '\u0003';

  // ----- handles: id = generation * 2^32 + slot + 1; one live id per object; 0 is undefined -----
  const slots = [], free = [], ids = new Map(), deferred = [];
  // [generation, references] per slot, in memory Rust also counts in (handles.rs): most retains and releases never
  // enter V8.
  const chunks = [];
  const counts = (index) => chunks[index >>> 16] || (chunks[index >>> 16] = new Uint32Array(__handle_chunk(index >>> 16)));
  const isRef = (v) => (typeof v === 'object' && v !== null) || typeof v === 'function' || typeof v === 'symbol';
  const slotOf = (id) => {
    const index = (id % 0x100000000) - 1, slot = slots[index];
    if (!slot) throw new Error(`invalid JavaScript handle ${id}: released or never allocated`);
    const c = counts(index), at = (index & 0xffff) * 2;
    return c[at] === Math.floor(id / 0x100000000) && c[at + 1] > 0 ? slot : null;
  };
  const addRef = (index, by) => counts(index)[(index & 0xffff) * 2 + 1] += by;
  const store = (value) => {
    if (isRef(value)) {
      const id = ids.get(value);
      if (id !== undefined) { slotOf(id); addRef((id % 0x100000000) - 1, 1); return id; }
    }
    let index = free.pop();
    if (index === undefined) { index = slots.length; slots.push({ value: undefined }); }
    slots[index].value = value;
    const c = counts(index), at = (index & 0xffff) * 2;
    c[at + 1] = 1;
    const id = c[at] * 0x100000000 + index + 1;
    if (isRef(value)) ids.set(value, id);
    return id;
  };
  const value = (id) => (id === 0 ? undefined : slotOf(id)?.value);
  // the last reference is gone (handles.rs counted it down, or `release` below)
  const reclaim = (index) => {
    const slot = slots[index];
    ids.delete(slot.value);
    slot.value = undefined;
    counts(index)[(index & 0xffff) * 2]++;
    free.push(index);
  };
  const release = (id) => {
    if (!id || !slotOf(id)) return false;
    const index = (id % 0x100000000) - 1;
    addRef(index, -1);
    if (counts(index)[(index & 0xffff) * 2 + 1] === 0) reclaim(index);
    return true;
  };
  const releaseAll = () => {
    let count = 0;
    slots.forEach((slot, index) => {
      const c = counts(index), at = (index & 0xffff) * 2;
      if (c[at + 1] > 0) { count++; c[at + 1] = 0; reclaim(index); }
    });
    return count;
  };

  // ----- errors: the framed text compiled code reads -----
  const describe = (e) => {
    if (typeof e === 'object' && e !== null && typeof e.message === 'string') {
      const code = typeof e.code === 'string' ? U3 + e.code : '';
      return U1 + (typeof e.name === 'string' ? e.name : 'Error') + U1 + e.message + code;
    }
    return String(e);
  };
  const fromFramed = (text) => {
    if (text[0] === U2) text = text.slice(1);
    if (text[0] !== U1) return new Error(text);
    const [, name, rest = ''] = text.split(U1);
    const [message, code] = rest.split(U3);
    const Type = typeof globalThis[name] === 'function' && globalThis[name].prototype instanceof Error ? globalThis[name] : Error;
    const error = new Type(message);
    if (error.name !== name) Object.defineProperty(error, 'name', { value: name, writable: true, configurable: true });
    if (code !== undefined) error.code = code.split(/[\u0002\u0005]/)[0];
    return error;
  };

  // ----- graph wire -> values -----
  const symbolText = (s) => (typeof s === 'string' && s.startsWith('\u001f@@') ? Symbol[s.slice(3)] ?? s : s);
  const wellKnown = (s) => typeof s === 'symbol' && s.description?.startsWith('Symbol.');
  const decode = (text) => {
    const { root, nodes } = JSON.parse(text);
    const memo = [];
    const token = (t) => {
      if ('v' in t) return symbolText(t.v);
      if ('r' in t) return node(t.r);
      if ('u' in t || 'h' in t) return undefined;
      if ('nf' in t) return Number(t.nf);
      return BigInt(t.bi);
    };
    const node = (i) => {
      if (i in memo) return memo[i];
      const n = nodes[i];
      if (n.a) {
        const out = (memo[i] = new Array(n.a.length));
        n.a.forEach((t, k) => { if (!('h' in t)) out[k] = token(t); });
        return out;
      }
      if (n.o) {
        if (n.o.length === 1 && 'v' in n.o[0][1]) {
          const [key, t] = n.o[0];
          if (key === '__thaw_tjs_handle__') return (memo[i] = value(t.v));
          if (key === '__thaw_tjs_cb__') return (memo[i] = value(t.v));
          if (key === '$__thaw_napi_undefined$' && t.v === true) return (memo[i] = undefined);
        }
        const out = (memo[i] = {});
        for (const [key, t] of n.o) {
          Object.defineProperty(out, typeof key === 'string' ? symbolText(key) : token(key), { value: token(t), writable: true, enumerable: true, configurable: true });
        }
        return out;
      }
      if ('hdl' in n) {
        const v = value(n.hdl);
        release(n.hdl);
        return (memo[i] = v);
      }
      if ('d' in n) return (memo[i] = new Date(n.d === null ? NaN : n.d));
      if ('bi' in n) return (memo[i] = BigInt(n.bi));
      if (n.re) {
        const out = new RegExp(n.re[0], n.re[1]);
        out.lastIndex = n.re[2] ?? 0;
        return (memo[i] = out);
      }
      if (n.m) return (memo[i] = new Map(token(n.m)));
      if (n.s) return (memo[i] = new Set(token(n.s)));
      if (n.b) {
        const bytes = Uint8Array.from(n.b);
        if (n.k === 'ArrayBuffer') return (memo[i] = bytes.buffer);
        if (n.k === 'DataView') return (memo[i] = new DataView(bytes.buffer));
        return (memo[i] = n.k === 'Uint8Array' ? bytes : Buffer.from(bytes.buffer));
      }
      throw new TypeError('thaw-v8: unsupported wire node ' + JSON.stringify(Object.keys(n)));
    };
    return token(root);
  };

  // ----- values -> graph wire -----
  const isPlain = (v) => {
    const proto = Object.getPrototypeOf(v);
    if (Array.isArray(v)) return proto === Array.prototype;
    if (proto !== Object.prototype && proto !== null) return false;
    for (const key of Reflect.ownKeys(v)) {
      const d = Object.getOwnPropertyDescriptor(v, key);
      if (typeof key === 'symbol' || !d.enumerable || d.get || d.set) return false;
    }
    return true;
  };
  // `live`: every object stays behind a handle (callback arguments, capture); `copyRoot` still copies the outermost.
  const encode = (result, { live = false, copyRoot = false, receiver } = {}) => {
    const nodes = [], leases = [], seen = new Map();
    const push = (node) => nodes.push(node) - 1;
    const lease = (v, key = 'hdo') => {
      const id = store(v);
      leases.push(id);
      return { r: push({ [key]: id }) };
    };
    const token = (v, top) => {
      switch (typeof v) {
        case 'undefined': return { u: 1 };
        case 'boolean':
        case 'string': return { v };
        case 'number': return Object.is(v, -0) ? { nf: '-0' } : Number.isFinite(v) ? { v } : { nf: String(v) };
        case 'bigint': return { bi: String(v) };
        case 'symbol': {
          const at = seen.get(v);
          if (at !== undefined) return { r: at };
          const id = store(v);
          leases.push(id);
          const index = push({ nsy: wellKnown(v) ? v.description.slice(7) : String(leases.length), hdl: id });
          seen.set(v, index);
          return { r: index };
        }
      }
      if (v === null) return { v };
      const at = seen.get(v);
      if (at !== undefined) return { r: at };
      const note = (token) => { seen.set(v, token.r); return token; };
      if (receiver !== undefined && v === receiver) return note(lease(v));
      if (live && !(copyRoot && top)) return note(lease(v));
      if (ArrayBuffer.isView(v) || v instanceof ArrayBuffer) {
        if (v instanceof Uint8Array) return note({ r: push(Buffer.isBuffer(v) ? { b: Array.from(v) } : { b: Array.from(v), k: 'Uint8Array' }) });
        return note(lease(v));
      }
      if (!live && typeof v !== 'function' && !isPlain(v) && typeof v.toJSON === 'function' && !(v instanceof Date)) return token(v.toJSON(''), top);
      if (typeof v === 'function' || ids.has(v) || !isPlain(v)) return note(lease(v));
      const index = push(null);
      seen.set(v, index);
      if (Array.isArray(v)) {
        const items = [];
        for (let i = 0; i < v.length; i++) items.push(i in v ? token(v[i]) : { h: 1 });
        nodes[index] = { a: items };
      } else {
        const entries = Object.keys(v).map((k) => [k, token(v[k]), 7]);
        if (Object.getPrototypeOf(v) === null) entries.push(['__thaw_tjs_nullproto__', { v: true }, 7]);
        nodes[index] = { o: entries };
      }
      return { r: index };
    };
    const root = token(result, true);
    return JSON.stringify({ root, nodes, leases, napiLeases: [] });
  };

  // ----- promises -----
  // held: the value as is. data: a fulfilled promise's value, else the promise. awaited: run until settled.
  const thenable = (v) => isRef(v) && typeof v.then === 'function';
  const data = (v) => {
    if (!(v instanceof Promise)) return v;
    v.catch(() => {});
    if (__promise_state(v) === 0) __drain();
    return __promise_state(v) === 1 ? __promise_result(v) : v;
  };
  const awaited = (v) => {
    if (!thenable(v)) return v;
    const p = Promise.resolve(v);
    p.catch(() => {});
    while (__promise_state(p) === 0) if (!__loop_turn()) throw new Error('promise never settled');
    const result = __promise_result(p);
    if (__promise_state(p) === 2) throw result;
    return result;
  };

  // ----- packages -----
  const packages = new Map();
  const register = (name, bundle) => {
    const module = { exports: {} };
    // Packages (the bundled node:* modules above all) deliver I/O with `queueMicrotask`; compiled code reached from
    // there may wait synchronously, which inside a microtask never ends. Theirs goes to the host's tick queue.
    // ponytail: so it runs after pending promise jobs, not among them.
    const later = (f) => process.nextTick(f);
    new Function('module', 'exports', 'queueMicrotask', bundle + '\n//# sourceURL=' + name)(module, module.exports, later);
    awaited(module.exports?.__thaw_module_ready);
    packages.set(name, module.exports);
  };
  const walk = (from, path) => {
    let self, at = from;
    for (const part of path) {
      self = at;
      at = at?.[part];
    }
    return [at, self];
  };
  const member = (pkg, path) => {
    const root = packages.get(pkg);
    let [found, self] = walk(root, path);
    if (found === undefined && path.length > 1) [found, self] = walk(root, path.slice(1));
    if (found === undefined && path.length === 1) {
      found = typeof root?.default === 'function' ? root.default : root?.__esModule ? undefined : root;
      self = undefined;
    }
    return [found, self];
  };
  const lookup = (name) => {
    const at = name.indexOf('::');
    if (at >= 0) {
      const pkg = name.slice(0, at), path = name.slice(at + 2);
      if (packages.has(pkg)) return member(pkg, path.split('.'));
      if (!path.startsWith('__thaw_')) throw new Error(`package \`${pkg}\` is not loaded`);
      name = path;
    }
    if (name in globalThis) return [globalThis[name], undefined];
    return walk(globalThis, name.split('.'));
  };

  // ----- calls -----
  const callable = (f) => {
    if (typeof f !== 'function') throw new TypeError(`handle call: ${String(f)} is not a function`);
    return f;
  };
  const invoke = (f, self, args) => Reflect.apply(callable(f), self, args);
  const method = (handle, name) => {
    const self = value(handle), f = self?.[name];
    if (typeof f !== 'function') throw new TypeError(`${name} is not a function`);
    return [f, self];
  };
  // `consume`: release the direct handles and the callee whatever happens
  const mixed = (handle, args, direct, consume, then) => {
    try {
      const f = value(handle);
      return then(f, decode(args).concat(direct.map(value)));
    } finally {
      if (consume) { direct.forEach(release); release(handle); }
    }
  };
  const keyOf = (json) => {
    const key = JSON.parse(json);
    return typeof key === 'object' ? Symbol[key.symbol] : key;
  };

  // ----- JSON-text boundary (typed calls) -----
  const fromJson = (v, dates) => {
    if (typeof v === 'string') return v[0] === U1 && v[1] !== undefined && v.indexOf(U1, 1) > 0 ? fromFramed(v) : symbolText(v);
    if (typeof v !== 'object' || v === null) return v;
    if (Array.isArray(v)) {
      const out = new Array(v.length);
      v.forEach((x, i) => { if (!x?.__thaw_tjs_hole__) out[i] = fromJson(x, dates); });
      return out;
    }
    const keys = Object.keys(v), only = keys.length === 1 ? keys[0] : undefined;
    if (only === '__thaw_tjs_cb__' || only === '__thaw_tjs_handle__') return value(v[only]);
    if (only === '__thaw_tjs_str__') return v[only];
    if (only === '__thaw_tjs_bigint__') return BigInt(v[only]);
    if (only === '__thaw_tjs_num__') return Number(v[only]);
    if (only === '__thaw_tjs_map__') return new Map(fromJson(v[only], dates));
    if (only === '__thaw_tjs_set__') return new Set(fromJson(v[only], dates));
    if (only === '$__thaw_napi_undefined$') return undefined;
    if ('__thaw_tjs_date__' in v) {
      const n = v.__thaw_tjs_id__;
      if (n !== undefined && dates.has(n)) return dates.get(n);
      const date = new Date(v.__thaw_tjs_date__ ?? NaN);
      dates.set(n, date);
      return date;
    }
    const out = {};
    for (const key of keys) Object.defineProperty(out, symbolText(key), { value: fromJson(v[key], dates), writable: true, enumerable: true, configurable: true });
    return out;
  };
  const toJson = (v, depth = 0) => {
    if (depth > 64) throw new TypeError('value is nested too deeply to cross into compiled code');
    switch (typeof v) {
      case 'undefined': return { $__thaw_napi_undefined$: true };
      case 'number': return Number.isFinite(v) ? v : { $__thaw_non_finite$: String(v) };
      case 'bigint': throw new TypeError('cannot return a BigInt here');
      case 'function':
      case 'symbol': return { __thaw_tjs_handle__: store(v) };
    }
    if (v === null || typeof v !== 'object') return v;
    if (v instanceof Error) return describe(v);
    if (v instanceof Date) return { __thaw_tjs_date__: Number.isNaN(v.getTime()) ? 'NaN' : v.getTime(), __thaw_tjs_id__: store(v) };
    if (v instanceof ArrayBuffer || v instanceof Uint8Array) return { type: 'Buffer', data: Array.from(v instanceof ArrayBuffer ? new Uint8Array(v) : v) };
    if (v instanceof RegExp) throw new TypeError('cannot return a RegExp here');
    if (Array.isArray(v)) return v.map((x) => (x === undefined || typeof x === 'function' ? null : toJson(x, depth + 1)));
    const out = {};
    for (const key of Object.keys(v)) if (typeof v[key] !== 'function') out[key] = toJson(v[key], depth + 1);
    if (Object.getPrototypeOf(v) === null) out.__thaw_tjs_nullproto__ = true;
    return out;
  };

  let thrown = 0;
  const callTyped = (symbol, argsJson) => {
    let want = 0, date = false, pending = false, liveAny = false, bytes = false;
    for (;; symbol = symbol.slice(1)) {
      if (symbol[0] === U1) throw new Error(symbol.slice(1));
      if (symbol[0] === U2) want = 1;
      else if (symbol[0] === U3) date = true;
      else if (symbol[0] === '\u0004') pending = true;
      else if (symbol[0] === '\u0005') liveAny = true;
      else if (symbol[0] === '\u0006') bytes = true;
      else break;
    }
    try {
      const [f, self] = lookup(symbol);
      const dates = new Map();
      let result = invoke(f, self, JSON.parse(argsJson).map((a) => fromJson(a, dates)));
      if (pending) {
        result = data(result);
        if (result instanceof Promise) return JSON.stringify({ __thaw_tjs_pending__: store(result) });
      } else result = awaited(result);
      if (want) return String(store(result));
      const live = typeof result === 'object' && result !== null && !Array.isArray(result) && !(result instanceof Error) && !isPlain(result) && !(result instanceof Uint8Array) && !(result instanceof ArrayBuffer);
      const liveMembers = liveAny && typeof result === 'object' && result !== null && (result instanceof Uint8Array || Object.values(result).some((x) => typeof x === 'function'));
      if (((live || liveMembers || typeof result === 'function') && !(date && result instanceof Date)) || ids.has(result) || (bytes && result instanceof Uint8Array)) {
        return JSON.stringify({ __thaw_tjs_handle__: store(result) });
      }
      return JSON.stringify(toJson(result));
    } catch (error) {
      if (isRef(error)) thrown = store(error);
      throw error;
    }
  };

  // `$kind$pkg::Class$member$overloadK$arityN`, as thaw-js's class_call
  const classCall = (symbol, argsJson, receiver, flags) => {
    if (symbol[0] === U1) throw new Error(symbol.slice(1));
    const [, kind, cls, ...tail] = symbol.split('$');
    const rest = tail.join('$');
    const sep = cls.indexOf('::');
    const pkg = sep < 0 ? '' : cls.slice(0, sep), path = sep < 0 ? cls : cls.slice(sep + 2);
    const name = kind === 'new' ? '' : rest.includes('$overload') ? rest.slice(0, rest.lastIndexOf('$overload')) : rest;
    const exported = () => (pkg ? member(pkg, path.split('.'))[0] : lookup(path)[0]);
    const dates = new Map();
    const args = JSON.parse(argsJson).map((a) => fromJson(a, dates));
    const call = (self) => {
      const f = self?.[name];
      if (typeof f !== 'function') throw new TypeError(`\`${name}\` is not a function (class operation \`${symbol}\`)`);
      return Reflect.apply(f, self, args);
    };
    const set = (self) => { 'use strict'; self[name] = args[0]; return args[0]; };
    let result;
    switch (kind) {
      case 'new': result = Reflect.construct(callable(exported()), args); break;
      case 'value': result = exported(); break;
      case 'method': case 'methodvoid': result = call(value(receiver)); break;
      case 'setter': result = set(value(receiver)); break;
      case 'getter': result = value(receiver)[name]; break;
      case 'staticgetter': result = exported()[name]; break;
      case 'staticsetter': result = set(exported()); break;
      case 'staticmethod': case 'staticmethodvoid': result = call(exported()); break;
      default: throw new Error(`unsupported class operation \`${kind}\``);
    }
    const wantHandle = flags & 1, settle = flags & 2, union = flags & 4;
    if (flags & 8 && settle && !wantHandle) {
      result = data(result);
      if (result instanceof Promise) return JSON.stringify({ __thaw_tjs_pending__: store(result) });
    } else if (settle || (union && result instanceof Promise)) result = awaited(result);
    return wantHandle ? String(store(result)) : JSON.stringify(toJson(result));
  };

  // ----- host queries -----
  const flag = (b) => (b ? '1' : '0');
  const numberText = (v) => (typeof v === 'bigint' ? String(v) : Object.is(v, -0) ? '-0' : String(Number(v)));
  const mustStayLive = (v) => v instanceof ArrayBuffer || v instanceof Map || v instanceof Set || v instanceof RegExp || (ArrayBuffer.isView(v) && !Buffer.isBuffer(v));
  const query = (handle, op) => {
    const v = value(handle);
    switch (op) {
      case 0: return v === null ? 'object' : typeof v;
      case 1: return flag(v);
      case 2: return String(v);
      case 3: return JSON.stringify(String(v));
      case 4: return flag(Array.isArray(v));
      case 5: return flag(v === undefined);
      case 6: return flag(v === null || v === undefined);
      case 7: return flag(v === null);
      case 8:
        if (isRef(v) && (typeof v !== 'object' || !isPlain(v))) return JSON.stringify({ __thaw_tjs_handle__: store(v) });
        try { return JSON.stringify(toJson(v)); } catch { return 'null'; }
      case 9: return flag(typeof v === 'object' && v !== null);
      case 10: case 16: return numberText(v);
      case 11: return flag(Buffer.isBuffer(v));
      case 12: return flag(v instanceof Date);
      case 13: return String(v.getTime());
      case 14: return flag(typeof v === 'function');
      case 15: { const s = String(v); return JSON.stringify(Array.from({ length: s.length }, (_, i) => s.charCodeAt(i))); }
      case 17: return '0';
      case 18: return flag(Object.isFrozen(v));
      case 19: return flag(Object.isSealed(v));
      case 20: return flag(!Reflect.isExtensible(v));
      case 21: return '';
      case 22: return flag(Error.prototype.isPrototypeOf(v));
      case 23: return '';
      case 24: {
        if (v instanceof Map) return 'map';
        if (v instanceof Set) return 'set';
        return v instanceof RegExp ? 'regexp' : '';
      }
      case 25: return '0';
      case 26: return flag(isRef(v) && Object.getPrototypeOf(v) === null);
      case 28: return '{}';
      case 29: return flag(mustStayLive(v));
      case 30: return flag(typeof v === 'object' && v !== null && isPlain(v));
      case 31: return v instanceof ArrayBuffer ? JSON.stringify(Array.from(new Uint8Array(v))) : 'null';
      case 32: return Object.prototype.toString.call(v).slice(8, -1);
      case 33: return JSON.stringify(Array.isArray(v) ? [...v.keys()].filter((i) => !(i in v)) : []);
      case 34: return JSON.stringify(v) ?? 'null';
      case 35: return String(v?.message ?? '');
      case 36: return v instanceof Uint8Array ? Buffer.from(v).toString('hex') : '';
      case 37: return 'null';
      default: throw new TypeError(`thaw-v8 does not support host query ${op}`);
    }
  };
  const forIn = (v) => {
    const out = [], seen = new Set();
    for (let o = v; o !== null; o = Reflect.getPrototypeOf(o)) {
      const enumerable = new Set(Object.keys(o));
      for (const k of Reflect.ownKeys(o)) {
        if (typeof k !== 'string' || seen.has(k)) continue;
        seen.add(k);
        if (enumerable.has(k)) out.push(k);
      }
    }
    return out;
  };
  const enumerations = [
    Object.entries, Reflect.ownKeys, Object.keys, Object.values,
    (v) => Array.from(Map.prototype.keys.call(v)), (v) => Array.from(Set.prototype.values.call(v)), (v) => Array.from(Map.prototype.values.call(v)),
    (v) => [...v], (v) => [Reflect.getPrototypeOf(v)], forIn,
    (v) => Array.from(Map.prototype.entries.call(v)), (v) => Array.from(Set.prototype.values.call(v)),
  ];
  const enumerate = (handle, op) => {
    if (!enumerations[op]) throw new TypeError(`thaw-v8 does not support host enumeration ${op}`);
    return encode(enumerations[op](value(handle)), { live: true, copyRoot: true });
  };

  // ----- compiled callbacks -----
  const identities = new Map();
  const callback = (key, params, hasRest, jsvalueMask, errorMask, make) => {
    const cached = identities.get(key);
    if (cached) return store(cached);
    const f = function (...args) {
      const fixed = hasRest ? params - 1 : params;
      const items = [this];
      for (let i = 0; i < fixed; i++) items.push(args[i]);
      if (hasRest) items.push(args.slice(fixed));
      const nodes = [], leases = [];
      const merge = (v, position) => {
        const bit = position === 0 ? 0 : 1;
        const p = position - 1;
        const low = bit && p < 32 && ((jsvalueMask >>> p) & 1);
        const high = bit && p < 32 && ((errorMask >>> p) & 1);
        if (low && !high) {
          const id = store(v);
          leases.push(id);
          return { r: nodes.push({ hdl: id }) - 1 };
        }
        if (high && !low && v instanceof Error) return { v: describe(v) };
        const wire = JSON.parse(encode(v, { live: true }));
        const base = nodes.length;
        const shift = (t) => ('r' in t ? { r: t.r + base } : t);
        nodes.push(...wire.nodes);
        leases.push(...wire.leases);
        return shift(wire.root);
      };
      // node 0 is the argument list
      nodes.push(null);
      nodes[0] = { a: items.map(merge) };
      const wire = JSON.stringify({ root: { r: 0 }, nodes, leases, napiLeases: [] });
      const failed = (out) => out !== null && (out[0] === U1 || out[0] === U2);
      if (__is_async(make)) {
        return new Promise((resolve, reject) => {
          __invoke(make, wire, (rejected, out) => {
            if (failed(out || null)) reject(fromFramed(out));
            else if (rejected) reject(new Error('native Promise rejected'));
            else resolve(out ? decode(out) : undefined);
          });
        });
      }
      const out = __invoke(make, wire);
      if (out === null) return undefined;
      if (failed(out)) throw fromFramed(out);
      return decode(out);
    };
    Object.defineProperty(f, 'length', { value: hasRest ? params - 1 : params, configurable: true });
    identities.set(key, f);
    return store(f);
  };

  // ----- the interface bridge.rs calls; each throws, and `describe` frames it -----
  return {
    describe, classCall, store, reclaim, release, releaseAll, register, callback, query, enumerate, callTyped,
    callByName: (name, wire) => {
      const [f, self] = walk(globalThis, name.split('.'));
      if (typeof f !== 'function') throw new TypeError(name + ' is not a function');
      return encode(data(Reflect.apply(f, self, decode(wire))));
    },
    // `mode`: 0 any value, 1 thenables only (both settle with a new handle); 2 settles with the result as JSON
    watch: (handle, index, mode) => {
      const v = value(handle);
      const result = (x) => (mode === 2 ? JSON.stringify(toJson(x)) : String(store(x)));
      if (!thenable(v)) {
        if (mode === 1) return false;
        __settle(index, true, result(v));
        return true;
      }
      const p = Promise.resolve(v);
      const done = () => __settle(index, true, result(__promise_result(p)));
      // Settling resumes compiled code, which may wait synchronously: never from inside a microtask, where V8
      // runs no other. The tick queue is drained by the host.
      if (__promise_state(p) === 1) done();
      else p.then(() => process.nextTick(done), (reason) => process.nextTick(() => __settle(index, false, describe(reason))));
      return true;
    },
    deferMark: () => deferred.length,
    deferPush: (id) => { deferred.push(id); },
    deferDrain: (mark) => { while (deferred.length > mark) release(deferred.pop()); },
    takeThrown: () => { const id = thrown; thrown = 0; return id; },
    retainGraph: (wire) => store(decode(wire)),
    capture: (handle) => encode(value(handle), { live: true, receiver: value(handle) }),
    resolveGraph: (handle) => encode(awaited(value(handle))),
    global: (name) => {
      const [found] = lookup(name);
      return found === undefined && name !== 'undefined' ? 0 : store(found);
    },
    getProperty: (handle, name) => store(value(handle)[symbolText(name)]),
    getPropertyKey: (handle, key) => store(value(handle)[keyOf(key)]),
    getPropertyExact: (handle, name) => {
      try { return [store(value(handle)[symbolText(name)]), 0, 0]; } catch (e) { return [0, store(e), isRef(e) ? 1 : 0]; }
    },
    setProperty: (handle, key, wire) => { 'use strict'; value(handle)[keyOf(key)] = decode(wire); return 1; },
    predicate: (handle, key, op) => {
      const o = value(handle), k = keyOf(key);
      const own = () => Object.prototype.hasOwnProperty.call(o, k);
      if (op === 0) return k in o ? 1 : 0;
      if (op === 1) return own() ? 1 : 0;
      if (op === 2) return Reflect.deleteProperty(o, k) ? 1 : 0;
      if (op === 3) return own() && Object.prototype.propertyIsEnumerable.call(o, k) ? 1 : 0;
      Object.defineProperty(o, k, { enumerable: false });
      return 1;
    },
    errorFromTagged: (text) => store(fromFramed(text)),
    construct: (handle, args) => store(Reflect.construct(callable(value(handle)), decode(args))),
    callHandle: (handle, args, raw) => { const r = invoke(value(handle), undefined, decode(args)); if (!raw && r instanceof Promise) r.catch(() => {}); return store(r); },
    mixedGraph: (handle, args, direct) => mixed(handle, args, direct, false, (f, all) => encode(data(invoke(f, undefined, all)))),
    mixedExact: (handle, args, direct) => mixed(handle, args, direct, true, (f, all) => {
      try { return [store(invoke(f, undefined, all)), 0, 0]; } catch (e) { return [0, store(e), isRef(e) ? 1 : 0]; }
    }),
    mixedHandle: (handle, args, direct, consume) => mixed(handle, args, direct, consume, (f, all) => store(invoke(f, undefined, all))),
    methodHandle: (handle, name, args, raw) => {
      const [f, self] = method(handle, name);
      return store(Reflect.apply(f, self, decode(args)));
    },
    selectedGraph: (receiver, selected, args) => encode(invoke(value(selected), value(receiver), decode(args)), { receiver: value(receiver) }),
    selectedHandle: (receiver, selected, args) => store(invoke(value(selected), value(receiver), decode(args))),
  };
})()
