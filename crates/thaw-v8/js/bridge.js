// The `thaw_tjs_*` semantics of thaw-js's host.rs, in script: handles, the graph wire, calls, host queries and
// compiled callbacks. Rust (bridge.rs) only marshals. Evaluates to the object bridge.rs calls into.
// ponytail: one realm; no script byte stores aliased by compiled code ("xj": byte results are copied), no
// native-error identity packets.
(function () {
  // taken before program code runs, which may replace them
  const objectKeys = Object.keys;
  const U1 = '\u0001', U2 = '\u0002', U3 = '\u0003';

  // ----- handles: id = generation * 2^32 + slot + 1; one live id per object; 0 is undefined -----
  const slots = [], free = [], deferred = [];
  // A `WeakMap`, not a `Map`: a deleted `Map` entry stays in its hash chain until the whole table is rehashed, so
  // storing and releasing one object over and over in a large table walks thousands of dead entries each time.
  // Symbols (registered ones are no `WeakMap` keys) are few.
  const objectIds = new WeakMap(), symbolIds = new Map();
  const idsOf = (v) => (typeof v === 'symbol' ? symbolIds : objectIds);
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
      const id = idsOf(value).get(value);
      if (id !== undefined) { slotOf(id); addRef((id % 0x100000000) - 1, 1); return id; }
    }
    let index = free.pop();
    if (index === undefined) { index = slots.length; slots.push({ value: undefined }); }
    slots[index].value = value;
    const c = counts(index), at = (index & 0xffff) * 2;
    c[at + 1] = 1;
    const id = c[at] * 0x100000000 + index + 1;
    if (isRef(value)) idsOf(value).set(value, id);
    return id;
  };
  const value = (id) => (id === 0 ? undefined : slotOf(id)?.value);
  // the last reference is gone (handles.rs counted it down, or `release` below)
  const reclaim = (index) => {
    const slot = slots[index];
    idsOf(slot.value).delete(slot.value);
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

  // ----- what compiled code pins for script objects, released once V8 has collected them -----
  // A pin can hold a whole arena generation, and a small V8 heap never collects by itself: sweep often and ask for
  // the collection (`__collect`). Swept as the tables grow, not by a FinalizationRegistry: its tasks need a pumped platform, which user
  // registries would see too. The maps hold WeakRefs; a dead entry gives its native pin back.
  let grown = 0, bound = 32;
  const sweeps = [];
  const grew = (cost = 1) => {
    if ((grown += cost) < bound) return;
    grown = 0;
    __collect(); // first, so the sweeps below see the dead refs
    let live = 0;
    for (const sweep of sweeps) live += sweep();
    bound = Math.max(32, live >> 2); // entries newer than the last major GC count as live
  };
  const prune = (map, gone) => {
    for (const [key, ref] of map) {
      if (!ref.deref()) { map.delete(key); gone?.(key); }
    }
    return map.size;
  };

  // ----- errors: the framed text compiled code reads -----
  const describe = (e) => {
    if (typeof e === 'object' && e !== null && typeof e.message === 'string') {
      const code = typeof e.code === 'string' ? U3 + e.code : '';
      const notes = {};
      for (const key of ['\0id', '\0node']) if (Object.hasOwn(e, key)) notes[key] = e[key];
      // its other properties (`error.code = 9`, `status`), as thaw-js's frame_error sends them
      const own = __thaw_error_properties_json(e);
      const fields = { ...(own && JSON.parse(own)), ...notes };
      const bag = objectKeys(fields).length ? '\u0005' + JSON.stringify(fields) : '';
      return U1 + (typeof e.name === 'string' ? e.name : 'Error') + U1 + e.message + code + bag;
    }
    return String(e);
  };
  // `\u0001name\u0001message`, or thaw-arena's tagged `\u0001name\u0001\u001eE1:<units>:<units|->:message[original]`
  // (error_wire.rs), then `\u0003code` and `\u0005<json own properties>`
  // one script Error per native Error (the bag's `\0id`), so a repeat crossing is the same object
  // ponytail: a freed native id reused by an Error with the same name and message gives the old object
  const natives = new Map();
  const fromFramed = (text) => {
    if (text[0] === U2) text = text.slice(1);
    if (text[0] !== U1) return new Error(text);
    let name, message, suffix;
    const tagged = /^\u0001([^\u0001]*)\u0001\u001eE1:(\d+):(-|\d+):/.exec(text);
    if (tagged) {
      const at = tagged[0].length, end = at + Number(tagged[2]);
      name = tagged[1];
      message = text.slice(at, end);
      suffix = text.slice(end + (tagged[3] === '-' ? 0 : Number(tagged[3])));
    } else {
      const at = text.indexOf(U1, 1);
      name = text.slice(1, at < 0 ? undefined : at);
      const rest = at < 0 ? '' : text.slice(at + 1);
      const end = rest.search(/[\u0002-\u0006]/);
      message = end < 0 ? rest : rest.slice(0, end);
      suffix = end < 0 ? '' : rest.slice(end);
    }
    const segment = (mark) => suffix.split(mark)[1]?.split(/[\u0002-\u0006]/)[0];
    const code = segment(U3), bag = segment('\u0005');
    const fields = bag ? JSON.parse(bag) : {}, id = fields['\0id'];
    const cached = natives.get(id)?.deref();
    if (cached && cached.name === name && cached.message === message) return cached;
    // `\u001e<name>\u001f…\u001fError`: a native error's ancestry chain (thaw-std's atob)
    const chain = name[0] === '\u001e' ? name.slice(1).split('\u001f') : null;
    const dom = chain?.includes('DOMException');
    if (dom) name = chain[0];
    const Type = typeof globalThis[name] === 'function' && globalThis[name].prototype instanceof Error ? globalThis[name] : Error;
    const error = dom ? new DOMException(message, name) : new Type(message);
    if (error.name !== name) Object.defineProperty(error, 'name', { value: name, writable: true, configurable: true });
    if (code !== undefined) error.code = code;
    for (const [k, v] of Object.entries(fields)) {
      if (k[0] === '\0') continue;
      // `cause` crosses under a hidden key: a non-enumerable own property, as the constructor makes it
      if (k === '\u0002cause') Object.defineProperty(error, 'cause', { value: fromJson(v, new Map()), writable: true, configurable: true });
      else error[k] = v;
    }
    if (fields['\0node']) __thaw_node_code(error, error.code);
    if (id >= 1) {
      natives.set(id, new WeakRef(error));
      // hidden, as thaw-js's: compiled code compares the object with its own Error by this
      Object.defineProperty(error, '\0id', { value: id, configurable: true });
    }
    return error;
  };

  // ----- compiled byte stores (`{"x":{p,sl,o,l,k,pin,u}}`), aliased -----
  const stores = new Map(), views = new Map();
  const viewTypes = [, Int8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array, globalThis.Float16Array];
  sweeps.push(() => prune(stores), () => prune(views));
  const external = ({ p, sl, o, l, k, pin, u }) => {
    let store = stores.get(p)?.deref();
    if (store && store.byteLength === sl) __unpin(u, pin);
    else {
      // the pin is dropped when V8 frees this store's memory block
      stores.set(p, new WeakRef(store = __native_store(p, sl, u, pin)));
      grew(1 + (sl >>> 16));
    }
    if (k === 1) return store;
    if (k === 2) return new DataView(store, o, l);
    const key = `${p}:${o}:${l}:${k}`;
    let view = views.get(key)?.deref();
    if (!view || view.buffer !== store) {
      view = k === 0 ? Buffer.from(store, o, l) : new (k >= 16 ? viewTypes[k - 16] : Uint8Array)(store, o, l);
      views.set(key, new WeakRef(view));
    }
    return view;
  };

  // what compiled code threw (bridge.rs `take_result`): a framed Error, or `\u0004` and the value itself
  const fromThrown = (text) => {
    if (text[0] !== '\u0004') return fromFramed(text);
    const rest = text.slice(2);
    switch (text[1]) {
      case 'h': { const v = value(Number(rest)); release(Number(rest)); return v; }
      case 'n': return rest === 'inf' ? Infinity : rest === '-inf' ? -Infinity : Number(rest);
      case 'i': return BigInt(rest);
      case 's': return rest;
      case 't': return true;
      case 'f': return false;
      case 'z': return null;
      default: return undefined;
    }
  };

  // ----- graph wire -> values -----
  // a compiled unique or registered symbol crosses as `\u0003[R]<id>[:description]`: one symbol per text, and it goes
  // back as that text
  // ponytail: never evicted; thaw-js holds these weakly
  const symbols = new Map(), symbolTexts = new Map();
  const symbolText = (s) => {
    if (typeof s !== 'string') return s;
    if (s.startsWith('\u001f@@')) return Symbol[s.slice(3)] ?? s;
    const unique = s.charCodeAt(0) === 3 && /^\u0003(R?)\d+(?::([^]*))?$/.exec(s);
    if (!unique) return s;
    let made = symbols.get(s);
    if (made === undefined) {
      made = unique[1] ? Symbol.for(unique[2] ?? '') : Symbol(unique[2]);
      symbols.set(s, made);
      symbolTexts.set(made, s);
    }
    return made;
  };
  // a wire string that is a framed native Error revives; anything else is itself
  const revive = (s) => (typeof s === 'string' && s[0] === U1 && s[1] !== undefined && s.indexOf(U1, 1) > 0 ? fromFramed(s) : symbolText(s));
  const wellKnown = (s) => typeof s === 'symbol' && s.description?.startsWith('Symbol.');
  const decode = (text) => {
    const { root, nodes } = JSON.parse(text);
    const memo = [];
    const token = (t) => {
      if ('v' in t) return revive(t.v);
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
      if (n.x) return (memo[i] = external(n.x));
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
      throw new TypeError('thaw-v8: unsupported wire node ' + JSON.stringify(objectKeys(n)));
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
          const text = symbolTexts.get(v);
          if (text !== undefined) return { v: text };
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
      // `Buffer.prototype` and its heirs pass instanceof but are no typed array: their `toJSON` would throw
      if (v instanceof Uint8Array) return note(lease(v));
      // (a class instance keeps its identity and methods even when it defines `toJSON`, as in thaw-js)
      const proto = Object.getPrototypeOf(v);
      if (!live && (proto === Object.prototype || proto === null) && !isPlain(v) && typeof v.toJSON === 'function') return token(v.toJSON(''), top);
      if (typeof v === 'function' || objectIds.has(v) || !isPlain(v)) return note(lease(v));
      const index = push(null);
      seen.set(v, index);
      if (Array.isArray(v)) {
        const items = [];
        for (let i = 0; i < v.length; i++) items.push(i in v ? token(v[i]) : { h: 1 });
        nodes[index] = { a: items };
      } else {
        const entries = objectKeys(v).map((k) => [k, token(v[k]), 7]);
        if (Object.getPrototypeOf(v) === null) entries.push(['__thaw_tjs_nullproto__', { v: true }, 7]);
        nodes[index] = { o: entries };
      }
      return { r: index };
    };
    const root = token(result, true);
    return JSON.stringify({ root, nodes, leases, napiLeases: [] });
  };

  // a message for another thread (host query 60): everything is copied, nothing stays behind a handle
  const encodeCopy = (result) => {
    const nodes = [], seen = new Map();
    const token = (v) => {
      switch (typeof v) {
        case 'undefined': return { u: 1 };
        case 'boolean':
        case 'string': return { v };
        case 'number': return Object.is(v, -0) ? { nf: '-0' } : Number.isFinite(v) ? { v } : { nf: String(v) };
        case 'bigint': return { bi: String(v) };
      }
      if (v === null) return { v };
      // (a SharedArrayBuffer made by a script has no id compiled code could share it by)
      if (typeof v !== 'object' || v instanceof SharedArrayBuffer) throw new DOMException(`${String(v)} could not be cloned.`, 'DataCloneError');
      const at = seen.get(v);
      if (at !== undefined) return { r: at };
      const index = nodes.push(null) - 1;
      seen.set(v, index);
      if (v instanceof Uint8Array) nodes[index] = { b: Array.from(v), k: 'Uint8Array' };
      else if (v instanceof ArrayBuffer) nodes[index] = { b: Array.from(new Uint8Array(v)), k: 'ArrayBuffer' };
      else if (v instanceof Date) nodes[index] = { d: Number.isNaN(v.getTime()) ? null : v.getTime() };
      else if (v instanceof RegExp) nodes[index] = { re: [v.source, v.flags, v.lastIndex] };
      else if (v instanceof Map) nodes[index] = { m: token([...v]) };
      else if (v instanceof Set) nodes[index] = { s: token([...v]) };
      else if (Array.isArray(v)) nodes[index] = { a: Array.from({ length: v.length }, (_, i) => (i in v ? token(v[i]) : { h: 1 })) };
      else nodes[index] = { o: objectKeys(v).map((k) => [k, token(v[k]), 7]) };
      return { r: index };
    };
    const root = token(result);
    return JSON.stringify({ root, nodes, leases: [], napiLeases: [] });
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
    // the last turn may settle it from a tick and have nothing left to wait for
    while (__promise_state(p) === 0) if (!__loop_turn() && __promise_state(p) === 0) throw new Error('promise never settled');
    const result = __promise_result(p);
    if (__promise_state(p) === 2) throw result;
    return result;
  };

  // ----- packages -----
  const packages = new Map();
  // the realm `fetch` (thaw-js's web/fetch.js) takes its HTTP client from the linked node:http / node:https bundles
  globalThis.__thaw_fetch_transport = (name) => packages.get(`node:${name}`);
  const register = (name, bundle) => {
    // the prelude's module (the bundle is thaw-js's plain-script form of it)
    if (name === 'node:worker_threads') {
      packages.set(name, globalThis.__thaw_worker_side_exports || globalThis.__thaw_worker_threads_exports);
      return;
    }
    const module = { exports: {} };
    // Packages (the bundled node:* modules above all) deliver I/O with `queueMicrotask`; compiled code reached from
    // there may wait synchronously, which inside a microtask never ends. Theirs goes to the host's tick queue.
    // ponytail: so it runs after pending promise jobs, not among them.
    const later = (f) => process.nextTick(f);
    __compile_package(name, bundle)(module, module.exports, later);
    awaited(module.exports?.__thaw_module_ready);
    packages.set(name, module.exports);
    // Node's `process` is an EventEmitter: link its prototype once the program has the class
    const emitter = (name === 'events' || name === 'node:events') && module.exports?.EventEmitter;
    if (emitter) Object.setPrototypeOf(Object.getPrototypeOf(process), emitter.prototype);
  };
  // the global `require` of an `eval` worker: `worker_threads`, then the `node:*` bundles the program carries
  const workerRequire = (load) => {
    const side = globalThis.__thaw_worker_side_exports;
    globalThis.require = (name) => {
      const text = String(name);
      const key = `node:${text.replace(/^node:/, '')}`;
      if (key === 'node:worker_threads') return side;
      if (!packages.has(key)) {
        const bundle = load(key);
        if (bundle !== undefined) register(key, bundle);
      }
      if (packages.has(key)) return packages.get(key);
      const builtin = text.startsWith('node:');
      throw Object.assign(new Error(builtin ? `No such built-in module: ${text}` : `Cannot find module '${text}'`),
        { code: builtin ? 'ERR_UNKNOWN_BUILTIN_MODULE' : 'MODULE_NOT_FOUND' });
    };
  };
  const walk = (from, path) => {
    let self, at = from;
    for (const part of path) {
      self = at;
      at = at?.[part];
    }
    return [at, self];
  };
  const namespace = (value) => {
    const names = value !== null && (typeof value === 'object' || typeof value === 'function') ? Object.keys(value).filter((name) => name !== 'default') : [];
    const ns = {};
    for (const name of [...names, 'default'].sort()) Object.defineProperty(ns, name, { value: name === 'default' ? value : value[name], enumerable: true, writable: true });
    Object.defineProperty(ns, Symbol.toStringTag, { value: 'Module' });
    return Object.preventExtensions(ns);
  };
  const member = (pkg, path) => {
    const root = packages.get(pkg);
    let [found, self] = walk(root, path);
    if (found === undefined && path.length > 1) [found, self] = walk(root, path.slice(1));
    // `import * as m from 'node:..'` used as a value: the module's namespace object, as thaw-js's CJS_NAMESPACE_RUNTIME
    if (path.length === 1 && path[0] === '__namespace') return [namespace(root), undefined];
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
    const self = value(handle), f = self?.[propertyKey(name)];
    if (typeof f !== 'function') throw new TypeError(`${name} is not a function`);
    return [f, self];
  };
  // Node's overloaded native `http.Server` methods: a dynamic call picks the field by method name and argument
  // shape, as the compiler does for a typed receiver (thaw-js `native_server_overload`). `args` may be adjusted.
  const serverOverload = (self, name, args) => {
    const fn = (i) => typeof args[i] === 'function', field = (f) => (typeof self?.[f] === 'function' ? self[f] : undefined);
    const n = args.length;
    // `listen(callback)` has no port: the typed methods take one first, 0 being "any free port".
    if (name === 'listen' && n === 1 && fn(0)) {
      const f = field('__thaw_listenWithCallback');
      if (f) args.unshift(0);
      return f;
    }
    if ((name === 'on' || name === 'addListener') && n === 2 && fn(1) && ['request', 'checkContinue', 'checkExpectation'].includes(args[0])) {
      // Node calls a listener with the server as `this`; the native dispatch has none to give.
      const f = field('__thaw_onRequest');
      if (f) args[1] = args[1].bind(self);
      return f;
    }
    if (name === 'listen') {
      if (n >= 3 && fn(2)) return field('__thaw_listenWithHostCallback');
      if (n !== 2 || !fn(1)) return undefined;
      // a non-numeric string is a unix socket path
      const path = typeof args[0] === 'string' && (args[0] === '' || Number.isNaN(Number(args[0])));
      return field(path ? '__thaw_listenPathWithCallback' : '__thaw_listenWithCallback');
    }
    if (name === 'close') return n === 1 && fn(0) ? field('__thaw_closeWithCallback') : undefined;
    if (name === 'setTimeout') return n === 2 && fn(1) ? field('__thaw_setTimeoutWithCallback') : undefined;
    if (name === 'end') return n === 0 ? field('__thaw_endNow') : undefined;
    if (name === 'on' && n === 2) {
      const events = { timeout: '__thaw_onTimeout', error: '__thaw_onError', connection: '__thaw_onConnection', clientError: '__thaw_onClientError' };
      return Object.hasOwn(events, args[0]) ? field(events[args[0]]) : undefined;
    }
    return undefined;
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
  // `{k, b64 | data}` (compiled bytes as a copy) or `{x}` (the store aliased)
  const bytesOf = ({ x, k, b64, data }) => {
    if (x) return external(x);
    const bytes = b64 === undefined ? Uint8Array.from(data ?? []) : new Uint8Array(Buffer.from(b64, 'base64'));
    if (k === 'ArrayBuffer') return bytes.buffer;
    if (k === 'DataView') return new DataView(bytes.buffer);
    return k === 'Uint8Array' ? bytes : Buffer.from(bytes.buffer);
  };
  const fromJson = (v, dates) => {
    if (typeof v === 'string') return revive(v);
    if (typeof v !== 'object' || v === null) return v;
    if (Array.isArray(v)) {
      const out = new Array(v.length);
      v.forEach((x, i) => { if (!x?.__thaw_tjs_hole__) out[i] = fromJson(x, dates); });
      return out;
    }
    const keys = objectKeys(v), only = keys.length === 1 ? keys[0] : undefined;
    if (only === '__thaw_tjs_cb__' || only === '__thaw_tjs_handle__') return value(v[only]);
    if (only === '__thaw_tjs_str__') return v[only];
    if (only === '__thaw_tjs_bigint__') return BigInt(v[only]);
    if (only === '__thaw_tjs_num__') return Number(v[only]);
    if (only === '__thaw_tjs_map__') return new Map(fromJson(v[only], dates));
    if (only === '__thaw_tjs_set__') return new Set(fromJson(v[only], dates));
    if (only === '$__thaw_napi_undefined$') return undefined;
    if (only === '__thaw_regexp__') {
      const { source, flags, lastIndex } = v[only];
      const re = new RegExp(source, flags);
      re.lastIndex = lastIndex ?? 0;
      return re;
    }
    if (only === '__thaw_tjs_bytes__') return bytesOf(v[only]);
    if ('__thaw_tjs_date__' in v) {
      const n = v.__thaw_tjs_id__;
      if (n !== undefined && dates.has(n)) return dates.get(n);
      const date = new Date(v.__thaw_tjs_date__ ?? NaN);
      dates.set(n, date);
      return date;
    }
    const out = {};
    if (v.__thaw_tjs_nullproto__ === true) Object.setPrototypeOf(out, null);
    for (const key of keys) if (key !== '__thaw_tjs_nullproto__') Object.defineProperty(out, symbolText(key), { value: fromJson(v[key], dates), writable: true, enumerable: true, configurable: true });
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
    for (const key of objectKeys(v)) if (typeof v[key] !== 'function') out[key] = toJson(v[key], depth + 1);
    if (Object.getPrototypeOf(v) === null) out.__thaw_tjs_nullproto__ = true;
    return out;
  };

  let thrown = 0;
  const callTyped = (symbol, argsJson, fastWant) => {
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
      // a primitive call's number (0), boolean (1) or ignored (2) result needs no JSON
      if (fastWant === 0 && typeof result === 'number') return result;
      if (fastWant === 1 && typeof result === 'boolean') return Number(result);
      if (fastWant === 2) return 0;
      const live = typeof result === 'object' && result !== null && !Array.isArray(result) && !(result instanceof Error) && !isPlain(result) && !(result instanceof Uint8Array) && !(result instanceof ArrayBuffer);
      const liveMembers = liveAny && typeof result === 'object' && result !== null && (result instanceof Uint8Array || Object.values(result).some((x) => typeof x === 'function'));
      if (((live || liveMembers || typeof result === 'function') && !(date && result instanceof Date)) || idsOf(result).has(result) || (bytes && result instanceof Uint8Array)) {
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

  // ----- typed arrays -----
  const typedOf = (v) => (ArrayBuffer.isView(v) && !(v instanceof DataView) ? v : undefined);
  // `{"n":name,"v":[text, ..]}` for compiled code's inspector, else ''
  // ponytail: no extra own properties, no SharedArrayBuffer bytes
  const typedProbe = (v) => {
    const t = typedOf(v);
    if (!t) return '';
    const n = Buffer.isBuffer(t) ? 'Buffer' : t[Symbol.toStringTag];
    return JSON.stringify({ n, v: Array.from(t, (x) => (typeof x === 'bigint' ? `${x}n` : Object.is(x, -0) ? '-0' : String(x))) });
  };
  // the number at an in-range index of a typed array, else undefined
  const element = (handle, index) => {
    const t = typedOf(value(handle));
    return t && Number.isInteger(index) && index >= 0 && index < t.length && typeof t[index] === 'number' ? t : undefined;
  };
  // an array is data only if no element is a non-plain object
  const plainData = (v, above = new Set()) => {
    if (typeof v !== 'object' || v === null) return false;
    const proto = Object.getPrototypeOf(v);
    if (!Array.isArray(v)) return (proto === Object.prototype || proto === null) && !(Symbol.toStringTag in v);
    if (above.has(v)) return true;
    above.add(v);
    const all = v.every((x) => typeof x !== 'object' && typeof x !== 'function' ? true : x === null || plainData(x, above));
    above.delete(v);
    return all;
  };

  // ----- host queries -----
  const flag = (b) => (b ? '1' : '0');
  const numberText = (v) => (typeof v === 'bigint' ? String(v) : Object.is(v, -0) ? '-0' : String(Number(v)));
  const mustStayLive = (v) => v instanceof ArrayBuffer || v instanceof SharedArrayBuffer || v instanceof Map || v instanceof Set || v instanceof RegExp || (ArrayBuffer.isView(v) && !Buffer.isBuffer(v));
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
      // the class name a projected instance was made with (dynamic_prelude.js)
      case 23: return globalThis.__thaw_json_host_query(v, 23);
      case 24: {
        if (v instanceof Map) return 'map';
        if (v instanceof Set) return 'set';
        return v instanceof RegExp ? 'regexp' : '';
      }
      case 25: return '0';
      case 27: return typedProbe(v);
      case 26: return flag(isRef(v) && Object.getPrototypeOf(v) === null);
      case 28: return '{}';
      case 29: return flag(mustStayLive(v));
      case 30: return flag(typeof v === 'object' && v !== null && isPlain(v));
      case 31: return v instanceof ArrayBuffer || v instanceof SharedArrayBuffer ? JSON.stringify(Array.from(new Uint8Array(v))) : 'null';
      case 32: return Object.prototype.toString.call(v);
      case 33: return JSON.stringify(Array.isArray(v) ? [...v.keys()].filter((i) => !(i in v)) : []);
      case 34: return JSON.stringify(v) ?? 'null';
      case 35: return String(v?.message ?? '');
      case 36: return v instanceof Uint8Array ? Buffer.from(v).toString('hex') : '';
      case 37: return 'null';
      case 60: return encodeCopy(v);
      // `W<name>` well-known, `R<key>` registered, `U<text>` unique, '' for a non-symbol
      case 61: {
        if (typeof v !== 'symbol') return '';
        let text = symbolTexts.get(v);
        if (text !== undefined) return 'U' + text;
        const name = v.description?.startsWith('Symbol.') ? v.description.slice(7) : undefined;
        if (name !== undefined && Symbol[name] === v) return 'W' + name;
        const key = Symbol.keyFor(v);
        if (key !== undefined) return 'R' + key;
        // above any id compiled code makes
        text = U3 + (2 ** 52 + symbols.size) + (v.description === undefined ? '' : ':' + v.description);
        symbols.set(text, v);
        symbolTexts.set(v, text);
        return 'U' + text;
      }
      default: throw new TypeError(`thaw-v8 does not support host query ${op}`);
    }
  };
  // a symbol key compiled code made is stored under its wire text: no string key of the object
  const symbolKeyWire = (key) => /^\u0003R?\d+(:|$)/.test(key);
  const forIn = (v) => {
    const out = [], seen = new Set();
    for (let o = v; o !== null; o = Reflect.getPrototypeOf(o)) {
      const enumerable = new Set(objectKeys(o));
      for (const k of Reflect.ownKeys(o)) {
        if (typeof k !== 'string' || seen.has(k)) continue;
        seen.add(k);
        if (enumerable.has(k) && !symbolKeyWire(k)) out.push(k);
      }
    }
    return out;
  };
  const enumerations = [
    Object.entries, Reflect.ownKeys, (v) => objectKeys(v).filter((key) => !symbolKeyWire(key)),
    (v) => objectKeys(v).filter((key) => !symbolKeyWire(key)).map((key) => v[key]),
    (v) => Array.from(Map.prototype.keys.call(v)), (v) => Array.from(Set.prototype.values.call(v)), (v) => Array.from(Map.prototype.values.call(v)),
    (v) => [...v], (v) => [Reflect.getPrototypeOf(v)], forIn,
    (v) => Array.from(Map.prototype.entries.call(v)), (v) => Array.from(Set.prototype.values.call(v)),
  ];
  const enumerate = (handle, op) => {
    if (!enumerations[op]) throw new TypeError(`thaw-v8 does not support host enumeration ${op}`);
    return encode(enumerations[op](value(handle)), { live: true, copyRoot: true });
  };

  // ----- compiled callbacks -----
  const identities = new Map(), slotsOf = new Map();
  sweeps.push(() => prune(identities, (key) => { __drop_callback(slotsOf.get(key)); slotsOf.delete(key); }));
  const callback = (key, params, hasRest, jsvalueMask, errorMask, make, label) => {
    'use strict'; // a callback called with no receiver sees `this` as undefined, as a module's function does
    const cached = identities.get(key)?.deref();
    if (cached) { __drop_callback(make); return store(cached); }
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
      const failed = (out) => out !== null && (out[0] === U1 || out[0] === U2 || out[0] === '\u0004');
      if (__is_async(make)) {
        return new Promise((resolve, reject) => {
          __invoke(make, wire, (rejected, out) => {
            void f; // the closure's environment stays pinned until its Promise settles
            if (failed(out || null)) reject(fromThrown(out));
            else if (rejected) reject(new Error('native Promise rejected'));
            else resolve(out ? decode(out) : undefined);
          });
        });
      }
      const out = __invoke(make, wire);
      if (out === null) return undefined;
      if (failed(out)) throw fromThrown(out);
      return decode(out);
    };
    Object.defineProperty(f, 'length', { value: hasRest ? params - 1 : params, configurable: true });
    if (label) {
      Object.defineProperty(f, 'name', { value: label.slice(1), configurable: true });
      Object.defineProperty(f, '__thaw_label__', { value: label, writable: true, configurable: true });
    }
    const stale = slotsOf.get(key);
    if (stale !== undefined) __drop_callback(stale);
    identities.set(key, new WeakRef(f));
    slotsOf.set(key, make);
    const id = store(f);
    grew();
    return id;
  };

  // ----- native wrapper identity: one live script wrapper per native object and layout -----
  const wrappers = new Map(), owners = new WeakMap();
  const liveWrapper = (pointer, layout) => wrappers.get(pointer)?.get(layout)?.deref();
  sweeps.push(() => {
    for (const [pointer, layouts] of wrappers) {
      if (!prune(layouts)) { wrappers.delete(pointer); __unroot_native(pointer); }
    }
    return wrappers.size;
  });

  // ----- AOT classes extending a script class (thaw-js's aot_derived.rs) -----
  // ponytail: a pair lives as long as the process, like every interned native object; collect with a V8 weak
  // finalizer if programs that build many such objects show the growth.
  // the key `__thaw_eval_class_fill` (dynamic_prelude.js) walks and copies
  const AOT_LAYOUT = '@@aot_layout';
  const pairs = new Map(), bases = new WeakMap(), pending = [], evalOwned = new Set();
  const bind = (pointer, layout, b) => {
    if (!wrappers.has(pointer)) wrappers.set(pointer, new Map());
    wrappers.get(pointer).set(layout, new WeakRef(b));
    owners.set(b, [[pointer, layout]]);
    const pair = { b, layout, handle: store(b), constructed: false, written: new Set() };
    pairs.set(pointer, pair);
    bases.set(b, pointer);
  };
  const teardown = (pointer) => {
    const pair = pairs.get(pointer);
    pairs.delete(pointer);
    bases.delete(pair.b);
    wrappers.get(pointer)?.delete(pair.layout);
    owners.delete(pair.b);
    release(pair.handle);
  };
  // binds the instance under construction, for an override its base constructor calls before `super()` returned
  const resolveSelf = (self) => {
    if (bases.has(self)) return true;
    for (let i = pending.length - 1; i >= 0; i--) {
      const p = pending[i];
      if (p.bound || !p.proto.isPrototypeOf(self)) continue;
      bind(p.pointer, p.layout, self);
      p.bound = true;
      return true;
    }
    return false;
  };
  const registerAotClass = (base, name, layout, members) => {
    const C = class extends value(base) {};
    Object.defineProperty(C, 'name', { value: name, configurable: true });
    Object.defineProperty(C, AOT_LAYOUT, { value: layout });
    for (const [kind, key, id] of JSON.parse(members)) {
      const f = value(id);
      if (kind > 5 || typeof f !== 'function') throw new TypeError(`register_aot_class: member \`${key}\` is not callable`);
      const { [key]: wrapper } = {
        [key](...args) {
          if (kind < 3 && !resolveSelf(this)) throw new TypeError('Illegal invocation');
          return Reflect.apply(f, this, args);
        },
      };
      const target = kind >= 3 ? C : C.prototype;
      if (kind % 3 === 0) {
        Object.defineProperty(target, key, { value: wrapper, writable: true, configurable: true });
      } else {
        const d = Object.getOwnPropertyDescriptor(target, key) || {};
        Object.defineProperty(target, key, { get: kind % 3 === 1 ? wrapper : d.get, set: kind % 3 === 2 ? wrapper : d.set, configurable: true });
      }
    }
    return store(C);
  };
  const constructDerived = (base, args, newTarget, pointer) => {
    const owned = evalOwned.delete(newTarget);
    try {
      if (pairs.has(pointer)) throw new ReferenceError('Super constructor may only be called once');
      const nt = value(newTarget), layout = nt?.[AOT_LAYOUT];
      if (layout === undefined) throw new TypeError('new.target is not a registered AOT class');
      const entry = { pointer, layout, proto: nt.prototype, bound: false };
      const list = decode(args);
      let b;
      pending.push(entry);
      try {
        b = Reflect.construct(value(base), list, nt);
        if (!isObject(b)) throw new TypeError('base constructor did not return an object');
        if (entry.bound && bases.get(b) !== pointer) throw new TypeError('base constructor returned a different object');
      } catch (e) {
        if (entry.bound) teardown(pointer);
        throw e;
      } finally {
        pending.pop();
      }
      if (!entry.bound) bind(pointer, layout, b);
      const pair = pairs.get(pointer);
      pair.constructed = true;
      pair.written.clear();
      return pair.handle;
    } catch (e) {
      if (owned) release(newTarget);
      throw e;
    }
  };
  const aot = {
    registerAotClass,
    constructDerived,
    aotConstructed: (pointer) => (pairs.get(pointer)?.constructed ? 1 : 0),
    aotWritten: (pointer, key, mark) => {
      const pair = pairs.get(pointer);
      if (!pair) return 0;
      if (!mark) return pair.written.has(key) ? 1 : 0;
      if (!pair.constructed) pair.written.add(key);
      return 1;
    },
    // a new lease on the base instance
    aotBaseHandle: (pointer) => { const pair = pairs.get(pointer); return pair ? store(pair.b) : 0; },
    aotEvalClass: (shared, token) => {
      const cprime = value(shared);
      if (!cprime) return 0;
      let found = cprime;
      try { found = globalThis.__thaw_eval_class_fill(cprime, token) ?? cprime; } catch {}
      const id = store(found);
      evalOwned.add(id);
      return id;
    },
    aotSelf: (handle) => { try { return bases.get(value(handle)) ?? 0; } catch { return 0; } },
  };

  // ----- iteration -----
  const isObject = (v) => (typeof v === 'object' && v !== null) || typeof v === 'function';
  // [result handle, exception handle, the exception is an object]
  const exact = (work) => {
    try { return [store(work()), 0, 0]; } catch (e) { return [0, store(e), isObject(e) ? 1 : 0]; }
  };
  const iteratorHelpers = globalThis.__thaw_iterator_helpers;
  delete globalThis.__thaw_iterator_helpers;
  const iteratorStep = (handle, mode, thrownText) => {
    if (mode > 23 || (mode >= 6 && mode < 12)) throw new Error('Invalid iterator step mode');
    const begin = mode >= 12 && mode < 18, finish = mode >= 18;
    if (begin || finish) mode -= begin ? 12 : 18;
    const capture = mode >= 3;
    if (capture) mode -= 3;
    const iterator = value(handle);
    return exact(() => {
      let step = iterator;
      if (!finish) {
        const next = iterator[['next', 'return', 'throw'][mode]];
        if (mode === 1 && (next === undefined || next === null)) return capture ? { done: true, value: undefined } : { done: true };
        if (typeof next !== 'function') throw new TypeError('Iterator method is not callable');
        step = Reflect.apply(next, iterator, mode === 2 ? [thrownText] : []);
        if (begin) return step;
      }
      if (!isObject(step)) throw new TypeError('Iterator result is not an object');
      if (mode === 1 && !capture) return { done: true };
      const out = { done: !!step.done };
      if (!out.done || capture) out.value = step.value;
      return out;
    });
  };
  const propertyKey = globalThis.__thaw_property_key;

  // ----- the interface bridge.rs calls; each throws, and `describe` frames it -----
  return {
    ...aot,
    slots, describe, classCall, store, reclaim, release, releaseAll, register, workerRequire, callback, query, enumerate, callTyped,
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
      const failed = (reason) => __settle(index, false, describe(reason));
      const state = __promise_state(p);
      if (state === 1) done();
      // at once, as a fulfilled one: a later tick would let an already due compiled timer run first
      else if (state === 2) { p.catch(() => {}); failed(__promise_result(p)); }
      else p.then(() => process.nextTick(done), (reason) => process.nextTick(failed, reason));
      return true;
    },
    consoleText: (handle) => __thaw_inspect(value(handle)),
    // 1 when a `process` listener took it
    emitUncaught: (text) => (__thaw_emit_uncaught(fromFramed(text), 'uncaughtException') ? 1 : 0),
    emitRejection: (text) => {
      const framed = text[0] === U1, reason = framed ? fromFramed(text) : text;
      if (process.listenerCount('unhandledRejection') > 0) {
        const promise = Promise.reject(reason);
        promise.catch(() => {});
        process.emit('unhandledRejection', reason, promise);
        return 1;
      }
      // Node's default: the rejection becomes an uncaught exception
      const error = framed ? reason : Object.assign(new Error(`This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason "${__thaw_inspect(reason)}".`), { name: 'UnhandledPromiseRejection', code: 'ERR_UNHANDLED_REJECTION' });
      return __thaw_emit_uncaught(error, 'unhandledRejection') ? 1 : 0;
    },
    emitRejectionHandled: () => (process.emit('rejectionHandled', undefined) ? 1 : 0),
    // ponytail: without thaw-js's own-property listing and 'error' event note
    reportText: (handle) => {
      const v = value(handle);
      if (typeof v?.name !== 'string' || typeof v.message !== 'string') return String(v);
      return v.message ? `${v.name}: ${v.message}` : v.name;
    },
    isNumber: (handle) => (typeof value(handle) === 'number' ? 1 : 0),
    numberValue: (handle) => { const v = value(handle); return typeof v === 'number' ? v : NaN; },
    typedProbe: (handle) => typedProbe(value(handle)),
    typedLength: (handle) => typedOf(value(handle))?.length ?? -1,
    typedIsNumber: (handle, index) => (element(handle, index) ? 1 : 0),
    typedGet: (handle, index) => element(handle, index)?.[index] ?? NaN,
    typedSet: (handle, index, x) => { const t = element(handle, index); if (t) t[index] = x; return t ? 1 : 0; },
    isPlainData: (handle) => (plainData(value(handle)) ? 1 : 0),
    newFunction: (args) => store(Reflect.construct(Function, JSON.parse(args).map((a) => fromJson(a, new Map())))),
    deleteProperty: (handle, name) => (Reflect.deleteProperty(value(handle), propertyKey(name)) ? 1 : 0),
    setHandleProperty: (handle, name, v) => { 'use strict'; value(handle)[propertyKey(name)] = value(v); return 1; },
    handleText: (handle) => String(value(handle)),
    hasProperty: (handle, name) => (Reflect.has(value(handle), propertyKey(name)) ? 1 : 0),
    // a Promise the jobs fulfil is unwrapped; one still pending is kept, and the caller suspends on it
    handleGraph: (handle, args) => encode(data(invoke(value(handle), undefined, decode(args)))),
    methodGraph: (handle, name, args) => {
      const self = value(handle), key = propertyKey(name), f = self?.[key];
      const list = decode(args), g = serverOverload(self, key, list) ?? f;
      if (typeof g !== 'function') throw new TypeError(`${String(key)} is not a function`);
      return encode(data(Reflect.apply(g, self, list)), { receiver: self });
    },
    thisGraph: (handle, args) => {
      const [self, ...rest] = decode(args);
      return encode(data(invoke(value(handle), self, rest)));
    },
    valueGraph: (handle, argument) => encode(data(invoke(value(handle), undefined, [value(argument)]))),
    setJson: (handle, name, args) => {
      'use strict';
      const assigned = decode(args)[0];
      value(handle)[propertyKey(name)] = assigned;
      return encode(assigned);
    },
    eventKey: (json, isSymbol) => {
      const items = JSON.parse(json);
      if (!Array.isArray(items) || items.length !== 1) throw new Error('native scalar wire array must contain one string');
      const [item] = items;
      if (!isSymbol) {
        if (item !== null && typeof item !== 'string') throw new Error('native scalar wire element must be a string or null');
        return store(item);
      }
      const symbol = propertyKey(item);
      if (typeof symbol !== 'symbol') throw new Error('native Symbol token did not decode to a Symbol');
      return store(symbol);
    },
    lookupNative: (pointer, layout) => {
      let found = liveWrapper(pointer, layout);
      if (!found) {
        for (const [actual, ref] of wrappers.get(pointer) ?? []) {
          if (__layout_contains(actual, layout) && (found = ref.deref())) break;
        }
      }
      return found ? store(found) : 0;
    },
    internNative: (pointer, layout, candidate) => {
      const wrapper = value(candidate);
      let canonical = liveWrapper(pointer, layout);
      if (!canonical) {
        canonical = wrapper;
        if (!wrappers.has(pointer)) wrappers.set(pointer, new Map());
        wrappers.get(pointer).set(layout, new WeakRef(wrapper));
        if (!owners.has(wrapper)) owners.set(wrapper, []);
        owners.get(wrapper).push([pointer, layout]);
        grew();
      }
      const id = store(canonical);
      release(candidate);
      return id;
    },
    nativePointer: (handle, expected) => {
      const found = owners.get(value(handle))?.find(([, layout]) => __layout_contains(layout, expected));
      return found ? found[0] : 0;
    },
    toIterator: (handle) => { const source = value(handle); return exact(() => iteratorHelpers.sync(source)); },
    toAsyncIterator: (handle) => { const source = value(handle); return exact(() => iteratorHelpers.async(source)); },
    iteratorStep,
    callPrimitive: (symbol, args, want) => callTyped(symbol, args, want),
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
      const [f, self] = method(handle, name), list = decode(args);
      return store(Reflect.apply(serverOverload(self, name, list) ?? f, self, list));
    },
    selectedGraph: (receiver, selected, name, args) => {
      const self = value(receiver), list = decode(args);
      return encode(invoke(serverOverload(self, name, list) ?? value(selected), self, list), { receiver: self });
    },
    selectedHandle: (receiver, selected, name, args) => {
      const self = value(receiver), list = decode(args);
      return store(invoke(serverOverload(self, name, list) ?? value(selected), self, list));
    },
  };
})()
