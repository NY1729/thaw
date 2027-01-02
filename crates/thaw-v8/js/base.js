// What a bare V8 context lacks, before thaw-js's preludes run. Natives: src/host.rs.
// Natives of thaw-js's dynamic prelude that V8 has no use for.
// ponytail: no extras records and no weak native-symbol table; alias extras of a collected wrapper are lost.
globalThis.__thaw_extras_pin = () => {};
globalThis.__thaw_eval_link_on = () => {};
globalThis.__thaw_symbol_by_wire = () => undefined;
globalThis.global = globalThis;
// what async_hooks.js takes as its context bridge; the natives under it are registered after the snapshot restore
globalThis.__thaw_async_context_bootstrap = { get: () => __thaw_context_get(), swap: (frame) => __thaw_context_swap(frame) };
const inContext = (frame, f, self, args) => {
  const previous = __thaw_context_swap(frame);
  try { return Reflect.apply(f, self, args); } finally { __thaw_context_swap(previous); }
};
// async_hooks.js's dispatcher, while a hook is enabled
const hookBus = () => (globalThis.__thaw_async_hook_bus?.enabled ? globalThis.__thaw_async_hook_bus : undefined);
// live timers, for `getActiveResourcesInfo`
const timers = new Set();
class Timeout {
  // the async context it was made in, and its async_hooks id
  #frame = __thaw_context_get();
  #asyncId;
  // `_idleTimeout`, `_onTimeout` and `_repeat` are Node's: programs write them to stop or repeat a timer
  constructor(f, ms, every, internal) {
    // as Node: anything outside 1..2^31-1 is 1 ms
    ms *= 1;
    this._idleTimeout = ms >= 1 && ms <= 2147483647 ? ms : 1;
    this._onTimeout = f; this._repeat = every ? this._idleTimeout : null;
    this.refed = true; this._destroyed = false;
    this.run = () => {
      this.armed = false;
      if (this.constructor === Immediate) timers.delete(this);
      if (this._idleTimeout === -1 || typeof this._onTimeout !== 'function') return this.destroy();
      const id = this.#asyncId, bus = id === undefined ? undefined : hookBus();
      bus?.before(id);
      try { inContext(this.#frame, this._onTimeout, this, []); } finally {
        bus?.after(id);
        if (this.armed) { /* refreshed by the callback */ } else if (this._repeat && this._idleTimeout !== -1 && !this._destroyed) this.arm(this._repeat);
        else this.destroy();
      }
    };
    if (!internal) this.#asyncId = hookBus()?.init(this.constructor.name, this);
    this.arm();
  }
  arm(ms = this._idleTimeout) { this.armed = true; this.id = __timer_add(this.run, ms); if (!this.refed) __timer_ref(this.id, false); timers.add(this); }
  destroy() { if (this.#asyncId !== undefined) globalThis.__thaw_async_hook_bus.destroy(this.#asyncId); this._destroyed = true; __timer_remove(this.id); timers.delete(this); }
  refresh() { if (!this._destroyed) { __timer_remove(this.id); this.arm(); } return this; }
  close() { this.destroy(); return this; }
  ref() { this.refed = true; __timer_ref(this.id, true); return this; }
  unref() { this.refed = false; __timer_ref(this.id, false); return this; }
  hasRef() { return this.refed; }
  [Symbol.toPrimitive]() { return this.id; }
  [Symbol.dispose]() { this.destroy(); }
}
class Immediate extends Timeout {}
const timer = (name, every, Type = Timeout) => (f, ms, ...args) => {
  if (typeof f !== 'function') throw Object.assign(new TypeError(`The "callback" argument of ${name} must be of type function`), { code: 'ERR_INVALID_ARG_TYPE' });
  return new Type(args.length ? function () { Reflect.apply(f, this, args); } : f, ms, every);
};
globalThis.setTimeout = timer('setTimeout', false);
// async_hooks' deferred `destroy` flush: no hook sees it
globalThis.__thaw_set_timeout_internal = (f, ms) => new Timeout(f, ms, false, true);
// V8 posts a `waitAsync` timeout as a delayed task, which wakes no `poll`: an unref'd timer for the same instant
// bounds the loop's sleep without keeping the program alive (Node's does not).
{
  const { waitAsync } = Atomics;
  const { setTimeout } = globalThis;
  Atomics.waitAsync = { waitAsync(typedArray, index, value, timeout) {
    const result = waitAsync(typedArray, index, value, timeout);
    const ms = result.async ? Number(timeout) : NaN;
    if (ms < 2 ** 31 - 1) {
      const timer = setTimeout(() => {}, Math.ceil(ms) + 1);
      timer.unref();
      result.value.then(() => clearTimeout(timer));
    }
    return result;
  } }.waitAsync;
}
globalThis.setInterval = timer('setInterval', true);
// ponytail: a 0 ms timer and the microtask queue stand in for Node's check phase and nextTick queue
const immediate = timer('setImmediate', false, Immediate);
globalThis.setImmediate = (f, ...args) => immediate(f, 0, ...args);
globalThis.clearTimeout = globalThis.clearInterval = globalThis.clearImmediate = (t) => {
  if (t instanceof Timeout) t.destroy();
  else if (t) __timer_remove(+t);
};
globalThis.queueMicrotask = (f) => {
  const muted = hookBus() !== undefined;
  if (muted) __thaw_async_hook_mute(true);
  try { Promise.resolve().then(f); } finally { if (muted) __thaw_async_hook_mute(false); }
};

// ponytail: a small stand-in for thaw-js's native inspect (no line breaking, no depth limit, no format specifiers)
const inspect = (v, seen, top) => {
  if (typeof v === 'string') return top ? v : `'${v.replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/\n/g, '\\n')}'`;
  if (typeof v === 'bigint') return `${v}n`;
  if (typeof v === 'function') return `[Function: ${v.name || '(anonymous)'}]`;
  if (typeof v !== 'object' || v === null) return Object.is(v, -0) ? '-0' : String(v);
  if (v instanceof Error) return String(v.stack);
  if (seen.has(v)) return '[Circular *1]';
  seen.add(v);
  const items = Array.isArray(v) ? v.map((x) => inspect(x, seen)) : Object.keys(v).map((k) => `${/^[A-Za-z_$][\w$]*$/.test(k) ? k : inspect(k, seen)}: ${inspect(v[k], seen)}`);
  seen.delete(v);
  const [open, close] = Array.isArray(v) ? '[]' : '{}';
  return items.length ? `${open} ${items.join(', ')} ${close}` : open + close;
};
globalThis.__thaw_inspect = (v) => (typeof v === 'bigint' ? `${v}n` : inspect(v, new Set(), true));
// the one native of thaw-js's web/console.js: `util.format`'s specifiers over the stand-in above
globalThis.__thaw_console_format = (...args) => {
  const text = (v) => inspect(v, new Set(), true);
  let next = 0;
  let out = '';
  if (args.length > 1 && typeof args[0] === 'string') {
    next = 1;
    out = args[0].replace(/%([%sdifjoOc])/g, (all, spec) => {
      if (spec === '%') return '%';
      if (next >= args.length) return all;
      const v = args[next++];
      if (spec === 'c') return '';
      if (spec === 'o' || spec === 'O') return inspect(v, new Set());
      if (spec === 'j') return JSON.stringify(v);
      if (spec === 's') return typeof v === 'object' && v !== null ? inspect(v, new Set()) : String(v);
      if (typeof v === 'bigint') return `${v}n`;
      const n = typeof v === 'object' || typeof v === 'symbol' ? NaN : spec === 'f' ? parseFloat(v) : Number(v);
      return text(spec === 'i' ? Math.trunc(n) : n);
    });
  }
  const rest = args.slice(next).map(text);
  return (next ? [out, ...rest] : rest).join(' ');
};
// Ticks have their own queue, not V8's: compiled code may wait synchronously inside a microtask, where V8 runs no
// further microtask, and the loop it turns must still deliver what streams queued with `nextTick`.
{
// a block: scripts share the global lexical scope
const ticks = [];
globalThis.__thaw_run_ticks = () => {
  let ran = false;
  while (ticks.length) { const [f, args, frame] = ticks.shift(); ran = true; inContext(frame, f, undefined, args); }
  return ran;
};
// drained by the host only (never from inside a microtask), after the pending microtasks
const nextTick = (f, ...args) => {
  if (typeof f !== 'function') throw Object.assign(new TypeError('The "callback" argument must be of type function'), { code: 'ERR_INVALID_ARG_TYPE' });
  ticks.push([f, args, __thaw_context_get()]);
};
globalThis.process = {
  // as Node's: values are stored as strings, symbols are refused, and writes reach the real environment, which
  // compiled code reads
  env: new Proxy({}, {
    set: (env, key, value) => {
      if (typeof key === 'symbol' || typeof value === 'symbol') throw new TypeError('Cannot convert a Symbol value to a string');
      env[key] = `${value}`;
      __thaw_env_set(key, env[key]);
      return true;
    },
    deleteProperty: (env, key) => {
      if (typeof key === 'string') __thaw_env_set(key);
      return delete env[key];
    },
  }),
  release: {
    name: 'node', lts: 'Jod',
    sourceUrl: 'https://nodejs.org/download/release/v22.23.1/node-v22.23.1.tar.gz',
    headersUrl: 'https://nodejs.org/download/release/v22.23.1/node-v22.23.1-headers.tar.gz',
  },
  features: {
    inspector: false, debug: false, uv: true, ipv6: true, tls_alpn: true, tls_sni: true, tls_ocsp: true, tls: true,
    openssl_is_boringssl: false, cached_builtins: true, require_module: true, typescript: 'strip',
  },
  argv: ['thaw'], version: 'v22.23.1',
  // the fields thaw-js reports that Node's test harness reads
  versions: { node: '22.23.1', modules: '127', napi: '10', openssl: '3.5.9', uv: '1.52.1', v8: '12.4.254.21-node.33' },
  config: { variables: { node_module_version: 127 }, target_defaults: {} }, platform: 'linux', arch: 'x64', execArgv: [],
  exitCode: undefined, _exiting: false, nextTick,
  stdout: {}, stderr: {},
};
// ponytail: the process members Node's tests reach first; no handles or requests in the resource lists.
{
  const invalid = (Type, code, message) => __thaw_node_code(new Type(message), code);
  const received = (v) => (v === null || v === undefined ? ` Received ${v}`
    : typeof v === 'object' ? ` Received an instance of ${v.constructor?.name ?? 'Object'}`
      : ` Received type ${typeof v} (${typeof v === 'string' ? `'${v}'` : String(v)})`);
  const cpu = (thread) => function (previous) {
    if (previous !== undefined && previous !== null) {
      for (const key of ['user', 'system']) {
        if (typeof previous !== 'object') throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', `The "prevValue" argument must be of type object.${received(previous)}`);
        const n = previous[key];
        if (typeof n !== 'number') throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', `The "prevValue.${key}" property must be of type number.${received(n)}`);
        if (n < 0 || !Number.isFinite(n)) throw invalid(RangeError, 'ERR_INVALID_ARG_VALUE', `The property 'prevValue.${key}' is invalid. Received ${n}`);
      }
    }
    const [user, system] = __thaw_rusage(thread);
    return { user: Math.max(user - (previous?.user ?? 0), 0), system: Math.max(system - (previous?.system ?? 0), 0) };
  };
  const info = () => JSON.parse(__thaw_os_info());
  Object.assign(process, {
    cpuUsage: cpu(false), threadCpuUsage: cpu(true),
    resourceUsage: () => {
      const [userCPUTime, systemCPUTime, maxRSS, minorPageFault, majorPageFault, swappedOut, fsRead, fsWrite, ipcSent, ipcReceived, signalsCount, voluntaryContextSwitches, involuntaryContextSwitches] = __thaw_rusage(false);
      return { userCPUTime, systemCPUTime, maxRSS, sharedMemorySize: 0, unsharedDataSize: 0, unsharedStackSize: 0, minorPageFault, majorPageFault, swappedOut, fsRead, fsWrite, ipcSent, ipcReceived, signalsCount, voluntaryContextSwitches, involuntaryContextSwitches };
    },
    getuid: () => __thaw_ids()[0], geteuid: () => __thaw_ids()[1], getgid: () => __thaw_ids()[2], getegid: () => __thaw_ids()[3],
    availableMemory: () => info().freemem, constrainedMemory: () => 0,
    uptime: () => __thaw_uptime(),
    getActiveResourcesInfo: () => [...timers].filter((t) => t.refed).map((t) => t.constructor.name),
    _getActiveHandles: () => [], _getActiveRequests: () => [],
  });
  // `[seconds, nanoseconds]`, or the difference from `previous`; offset by 1s as thaw-js's
  const hrtimeNs = () => BigInt(Math.floor(__thaw_uptime() * 1e9)) + 1000000000n;
  process.hrtime = function hrtime(previous) {
    const ns = hrtimeNs();
    let s = Number(ns / 1000000000n), n = Number(ns % 1000000000n);
    if (previous !== undefined) {
      if (!Array.isArray(previous)) throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', `The "time" argument must be an instance of Array.${received(previous)}`);
      if (previous.length !== 2) throw invalid(RangeError, 'ERR_OUT_OF_RANGE', `The value of "time" is out of range. It must be 2. Received ${previous.length}`);
      s -= previous[0]; n -= previous[1];
      if (n < 0) { s -= 1; n += 1e9; }
    }
    return [s, n];
  };
  process.hrtime.bigint = function hrtimeBigInt() { return hrtimeNs(); };
  const memoryUsage = () => {
    const [rss, heapTotal, heapUsed, external] = __thaw_memory_usage();
    return { rss, heapTotal, heapUsed, external, arrayBuffers: 0 };
  };
  memoryUsage.rss = function rss() { return __thaw_memory_usage()[0]; };
  process.memoryUsage = memoryUsage;
  // as thaw-js's: Node's default settings, and a report without stacks or libuv handles
  const report = {
    writeReport: () => '',
    getReport: () => ({
      header: { reportVersion: 3, event: 'JavaScript API', trigger: 'GetReport', nodejsVersion: process.version, arch: process.arch, platform: process.platform },
      javascriptStack: { message: 'No stack.', stack: [] }, nativeStack: [], libuv: [], workers: [], sharedObjects: [],
    }),
    directory: '', filename: '', compact: false, excludeNetwork: false, signal: 'SIGUSR2', reportOnFatalError: false,
    reportOnSignal: false, reportOnUncaughtException: false, excludeEnv: false,
  };
  let sourceMaps = false;
  Object.defineProperties(process, {
    report: { get: () => report, enumerable: true, configurable: true },
    sourceMapsEnabled: { get: () => sourceMaps, enumerable: true, configurable: true },
  });
  // the rest of Node's members, as thaw-js's; the natives are process.rs
  const nothing = () => {};
  let capture = null;
  Object.assign(process, {
    title: 'node', debugPort: 9229, domain: null, mainModule: undefined, _preload_modules: [],
    _fatalException: nothing, _debugProcess: nothing, _debugEnd: nothing, _startProfilerIdleNotifier: nothing,
    _stopProfilerIdleNotifier: nothing,
    _tickCallback: () => { __thaw_run_ticks(); },
    binding: (name) => { throw new Error(`No such module: ${name}`); },
    _linkedBinding: (name) => { throw invalid(Error, 'ERR_INVALID_MODULE', `No such binding was linked: ${name}`); },
    _rawDebug: (...args) => { __write(2, `${args.map(String).join(' ')}\n`); },
    abort: () => { __thaw_abort(); },
    reallyExit: (code) => { __thaw_really_exit(code); },
    _kill: (pid, signal) => -__thaw_kill(pid, signal),
    kill: (pid, signal) => {
      if (!Number.isInteger(pid)) throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', 'The "pid" argument must be of type number.');
      const signals = __thaw_signals();
      const number = signal === undefined ? signals.SIGTERM : typeof signal === 'number' ? Math.trunc(signal) : signals[String(signal)];
      if (number === undefined) throw invalid(TypeError, 'ERR_UNKNOWN_SIGNAL', `Unknown signal: ${signal}`);
      // a signal to this process with a listener is delivered as the listener's event
      const name = Object.keys(signals).find((key) => signals[key] === number);
      if (name !== undefined && pid === process.pid && process.listenerCount(name) > 0) {
        process.nextTick(() => process.emit(name, name, number));
        return true;
      }
      const errno = __thaw_kill(pid, number);
      if (errno) {
        const code = errno === 3 ? 'ESRCH' : errno === 1 ? 'EPERM' : 'EINVAL';
        throw Object.assign(new Error(`kill ${code}`), { errno: -(code === 'EINVAL' ? 22 : errno), code, syscall: 'kill' });
      }
      return true;
    },
    umask: (mask) => {
      if (mask === undefined || typeof mask === 'number') return __thaw_umask(mask);
      const text = String(mask).trim();
      if (!/^[0-7]+$/.test(text)) throw invalid(TypeError, 'ERR_INVALID_ARG_VALUE', `The argument 'mask' must be an octal string. Received '${mask}'`);
      return __thaw_umask(parseInt(text, 8));
    },
    getgroups: () => __thaw_getgroups(),
    setuid: (id) => { __thaw_setuid(id); },
    seteuid: (id) => { __thaw_seteuid(id); },
    setgid: (id) => { __thaw_setgid(id); },
    setegid: (id) => { __thaw_setegid(id); },
    setgroups: (groups) => { __thaw_setgroups(groups); },
    initgroups: (user, group) => { __thaw_initgroups(user, group); },
    loadEnvFile: (path) => {
      if (path !== undefined && path !== null && typeof path !== 'string') throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', `The "path" argument must be of type string or an instance of Buffer or URL.${received(path)}`);
      for (const [name, value] of __thaw_load_env_file(path ?? '.env')) process.env[name] = value;
    },
    hasUncaughtExceptionCaptureCallback: () => capture !== null,
    setUncaughtExceptionCaptureCallback: (fn) => {
      if (fn !== null && typeof fn !== 'function') throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', `The "fn" argument must be of type function or null.${received(fn)}`);
      if (fn !== null && capture !== null) throw invalid(Error, 'ERR_UNCAUGHT_EXCEPTION_CAPTURE_ALREADY_SET', '`process.setupUncaughtExceptionCapture()` was called while a capture callback was already active');
      capture = fn;
    },
  });
  // what takes an uncaught exception instead of the `uncaughtException` listeners
  globalThis.__thaw_capture = () => capture;
  process.setSourceMapsEnabled = function setSourceMapsEnabled(value) {
    if (typeof value !== 'boolean') throw invalid(TypeError, 'ERR_INVALID_ARG_TYPE', `The "enabled" argument must be of type boolean.${received(value)}`);
    sourceMaps = value;
  };
}
// Listener methods over a map of their own, for `process` and its standard streams.
const listening = (target) => {
  const events = new Map();
  const list = (name) => events.get(name) ?? [];
  // `process` hooks a signal while it has a listener
  const changed = (name) => { if (target === process && typeof name === 'string' && name.startsWith('SIG')) __thaw_signal_listen(name, list(name).length > 0); };
  const add = (name, f, once, first) => {
    const added = { f, once };
    events.set(name, first ? [added, ...list(name)] : [...list(name), added]);
    changed(name);
    return target;
  };
  const remove = (name, f) => {
    const at = list(name).findLastIndex((l) => l.f === f);
    if (at >= 0) events.set(name, list(name).filter((_, i) => i !== at));
    changed(name);
    return target;
  };
  const emit = (name, ...args) => {
    const found = list(name);
    for (const l of found) {
      if (l.once) remove(name, l.f);
      Reflect.apply(l.f, target, args);
    }
    return found.length > 0;
  };
  Object.assign(target, {
    on: (n, f) => add(n, f), addListener: (n, f) => add(n, f), once: (n, f) => add(n, f, true),
    prependListener: (n, f) => add(n, f, false, true), prependOnceListener: (n, f) => add(n, f, true, true),
    off: remove, removeListener: remove,
    removeAllListeners: (n) => {
      for (const name of n === undefined ? [...events.keys()] : [n]) { events.delete(name); changed(name); }
      return target;
    },
    emit, listeners: (n) => list(n).map((l) => l.f), listenerCount: (n) => list(n).length,
  });
  return emit;
};
{
  // its own prototype, which the bridge links under `EventEmitter.prototype`
  const constructor = function process() {};
  constructor.prototype = Object.create(Object.prototype, { constructor: { value: constructor, writable: true, configurable: true } });
  Object.setPrototypeOf(process, constructor.prototype);
  const emit = listening(process);
  // enough of a stream for `pipe` and `pipeline`; writes are synchronous
  for (const [fd, stream] of [[1, process.stdout], [2, process.stderr]]) {
    const emitted = listening(stream);
    const done = (cb) => { if (typeof cb === 'function') nextTick(cb); };
    stream.fd = fd;
    stream.write = (chunk, encoding, cb) => { __write(fd, ArrayBuffer.isView(chunk) ? chunk : String(chunk)); done(typeof encoding === 'function' ? encoding : cb); return true; };
    // as Node: the standard streams are never closed
    stream.end = (chunk, encoding, cb) => {
      const callback = [chunk, encoding, cb].find((a) => typeof a === 'function');
      if (chunk !== undefined && chunk !== null && typeof chunk !== 'function') stream.write(chunk, encoding);
      nextTick(() => { emitted('finish'); done(callback); });
      return stream;
    };
    stream.destroy = (error) => { nextTick(() => { if (error) emitted('error', error); emitted('close'); }); return stream; };
  }
  // a signal from outside (host.rs)
  globalThis.__thaw_signal_event = (name, number) => { emit(name, name, number); };
  globalThis.__thaw_emit_uncaught = (error, origin) => {
    emit('uncaughtExceptionMonitor', error, origin);
    const capture = __thaw_capture();
    if (capture !== null) { capture(error); return true; }
    return emit('uncaughtException', error, origin);
  };
  // a script promise still unhandled after a drain (host.rs); gives back the error nothing took
  globalThis.__thaw_unhandled = (reason, promise) => {
    if (process.listenerCount('unhandledRejection') > 0) { emit('unhandledRejection', reason, promise); return; }
    let error = reason;
    if (typeof reason !== 'object' || reason === null || reason.message === undefined) {
      error = Object.assign(new Error(`This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason "${__thaw_inspect(reason)}".`), { name: 'UnhandledPromiseRejection', code: 'ERR_UNHANDLED_REJECTION' });
    }
    return __thaw_emit_uncaught(error, 'unhandledRejection') ? undefined : error;
  };
  globalThis.__thaw_rejection_handled = (promise) => { emit('rejectionHandled', promise); };
  // `process.finalization`, as thaw-js's (process_members.rs): each callback runs once, before the event's listeners
  let finalizers = [];
  const finalize = (event) => {
    const due = finalizers.filter((f) => f.event === event);
    finalizers = finalizers.filter((f) => f.event !== event);
    for (let i = 0; i < due.length; i++) Reflect.apply(due[i].callback, undefined, [due[i].target, event]);
  };
  const registerAt = (event) => (obj, onFinalization) => {
    if (typeof obj !== 'object' || obj === null) throw __thaw_node_code(new TypeError('The "obj" argument must be of type object.'), 'ERR_INVALID_ARG_TYPE');
    if (typeof onFinalization !== 'function') throw __thaw_node_code(new TypeError('The "onFinalization" argument must be of type function.'), 'ERR_INVALID_ARG_TYPE');
    finalizers.push({ target: obj, callback: onFinalization, event });
  };
  const register = registerAt('exit'), registerBeforeExit = registerAt('beforeExit');
  process.finalization = {
    register: (obj, onFinalization) => register(obj, onFinalization),
    registerBeforeExit: (obj, onFinalization) => registerBeforeExit(obj, onFinalization),
    unregister: (obj) => { finalizers = finalizers.filter((f) => f.target !== obj); },
  };
  globalThis.__thaw_before_exit_event = () => { if (!process._exiting) { finalize('beforeExit'); emit('beforeExit', Number(process.exitCode ?? 0)); } };
  // the natural end of the program: emits `exit` once and gives the status
  globalThis.__thaw_exit_event = () => {
    if (!process._exiting) {
      // `destroy` for the promises still live, as thaw-js
      if (globalThis.__thaw_async_hook_bus?.enabled) __thaw_async_hooks_promise(4);
      process._exiting = true;
      finalize('exit');
      emit('exit', Number(process.exitCode ?? 0));
    }
    return Number(process.exitCode ?? 0);
  };
  // as thaw-js's: the warning is emitted, then printed, on the next tick
  let hinted = false;
  process.emitWarning = (warning, type, code) => {
    if (type !== null && typeof type === 'object') ({ type, code } = type);
    if (typeof warning === 'string') { warning = new Error(warning); warning.name = 'Warning'; }
    else if (!(warning instanceof Error)) throw Object.assign(new TypeError('The "warning" argument must be of type string or an instance of Error'), { code: 'ERR_INVALID_ARG_TYPE' });
    if (typeof type === 'string') warning.name = type;
    if (typeof code === 'string') warning.code = code;
    nextTick(() => {
      emit('warning', warning);
      const flag = warning.name === 'DeprecationWarning' ? '--trace-deprecation' : '--trace-warnings';
      const hint = hinted ? '' : `\n(Use \`node ${flag} ...\` to show where the warning was created)`;
      hinted = true;
      __write(2, `(node:${process.pid}) ${warning.code === undefined ? '' : `[${warning.code}] `}${warning.name}: ${warning.message}${hint}\n`);
    });
  };
  process.exit = (code) => {
    if (code !== undefined) process.exitCode = code;
    __exit(__thaw_exit_event());
  };
}
}
// internals thaw-js's preludes reach for
globalThis.__thaw_report_uncaught = (error) => { if (!process.emit('uncaughtException', error, 'uncaughtException')) throw error; };
globalThis.__thaw_set_timeout_ref = (f, delay, refed) => { const t = setTimeout(f, delay); if (!refed) t.unref(); return t; };
globalThis.__thaw_set_timer_ref = (t, refed) => { if (t) { if (refed) t.ref(); else t.unref(); } };
globalThis.__thaw_ta_nsub = function (start, end) {
  const n = this.length;
  const at = (v, d) => { if (v === undefined) return d; v = Math.trunc(+v) || 0; return v < 0 ? Math.max(n + v, 0) : Math.min(v, n); };
  const s = at(start, 0), e = at(end, n);
  return Object.setPrototypeOf(new Uint8Array(this.buffer, this.byteOffset + s, Math.max(e - s, 0)), Object.getPrototypeOf(this));
};
globalThis.__thaw_brand = (v) => Object.prototype.toString.call(v).slice(8, -1);
// sets the hidden flag too, so a runtime-made error keeps printing its code after a trip through compiled code
globalThis.__thaw_node_code = (error, code) => { error.code = code; Object.defineProperty(error, '\0node', { value: '1', configurable: true }); return error; };
// an error the builtins flagged (`__thawCode`) prints `Name [ERR_X]: message`, as with thaw-js's toString
{
  const plain = Error.prototype.toString;
  Object.defineProperty(Error.prototype, 'toString', {
    writable: true, configurable: true,
    value: { toString() {
      const code = typeof this === 'object' && this !== null && Object.hasOwn(this, '\0node') ? this.code : undefined;
      if (typeof code !== 'string' || !code.startsWith('ERR_')) return Reflect.apply(plain, this, []);
      const { name = 'Error', message = '' } = this;
      return `${name} [${code}]${message === '' ? '' : `: ${message}`}`;
    } }.toString,
  });
}

// the header-text natives of thaw-js's web/http_native.rs, in script; a null parse takes node:http's own path
globalThis.__thaw_http_parse_head = () => null;
globalThis.__thaw_http_head = (status, message, map, names) => {
  const lines = [];
  for (const key in map) {
    const v = map[key];
    if (Array.isArray(v)) for (const item of v) lines.push(names[key] + ': ' + item);
    else lines.push(names[key] + ': ' + v);
  }
  return 'HTTP/1.1 ' + status + ' ' + message + '\r\n' + lines.join('\r\n') + '\r\n\r\n';
};
globalThis.__thaw_http_has = (map, name) => Object.prototype.hasOwnProperty.call(map, String(name).toLowerCase());
globalThis.__thaw_http_token = (s) => typeof s === 'string' && /^[A-Za-z0-9!#$%&'*+.^_`|~-]+$/.test(s);
globalThis.__thaw_http_value_ok = (s) => typeof s === 'string' && /^[\t\x20-\x7e\x80-\xff]*$/.test(s);
