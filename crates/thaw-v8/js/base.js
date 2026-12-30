// What a bare V8 context lacks, before thaw-js's preludes run. Natives: src/host.rs.
// Natives of thaw-js's dynamic prelude that V8 has no use for.
// ponytail: no extras records and no weak native-symbol table; alias extras of a collected wrapper are lost.
globalThis.__thaw_extras_pin = () => {};
globalThis.__thaw_eval_link_on = () => {};
globalThis.__thaw_symbol_by_wire = () => undefined;
globalThis.global = globalThis;
// live timers, for `getActiveResourcesInfo`
const timers = new Set();
class Timeout {
  constructor(f, ms, every) {
    this.ms = ms > 0 ? ms : 0; this.every = every; this.refed = true; this._destroyed = false;
    this.run = () => {
      this.armed = false;
      try { Reflect.apply(f, this, []); } finally { if (!every && !this.armed) this.destroy(); }
    };
    this.arm();
  }
  arm() { this.armed = true; this.id = __timer_add(this.run, this.ms, this.every); if (!this.refed) __timer_ref(this.id, false); timers.add(this); }
  destroy() { this._destroyed = true; __timer_remove(this.id); timers.delete(this); }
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
globalThis.setInterval = timer('setInterval', true);
// ponytail: a 0 ms timer and the microtask queue stand in for Node's check phase and nextTick queue
const immediate = timer('setImmediate', false, Immediate);
globalThis.setImmediate = (f, ...args) => immediate(f, 0, ...args);
globalThis.clearTimeout = globalThis.clearInterval = globalThis.clearImmediate = (t) => {
  if (t instanceof Timeout) t.destroy();
  else if (t) __timer_remove(+t);
};
globalThis.queueMicrotask = (f) => { Promise.resolve().then(f); };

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
const line = (fd) => (...args) => __write(fd, args.map((a) => inspect(a, new Set(), true)).join(' ') + '\n');
globalThis.console = { log: line(1), info: line(1), debug: line(1), error: line(2), warn: line(2), trace: line(2) };
// Ticks have their own queue, not V8's: compiled code may wait synchronously inside a microtask, where V8 runs no
// further microtask, and the loop it turns must still deliver what streams queued with `nextTick`.
{
// a block: scripts share the global lexical scope
const ticks = [];
globalThis.__thaw_run_ticks = () => {
  let ran = false;
  while (ticks.length) { const [f, args] = ticks.shift(); ran = true; f(...args); }
  return ran;
};
// drained by the host only (never from inside a microtask), after the pending microtasks
const nextTick = (f, ...args) => {
  if (typeof f !== 'function') throw Object.assign(new TypeError('The "callback" argument must be of type function'), { code: 'ERR_INVALID_ARG_TYPE' });
  ticks.push([f, args]);
};
globalThis.process = {
  env: {}, argv: ['thaw'], version: 'v22.23.1',
  // the fields thaw-js reports that Node's test harness reads
  versions: { node: '22.23.1', modules: '127', napi: '10', openssl: '3.5.9', uv: '1.52.1', v8: '12.4.254.21-node.33' },
  config: { variables: { node_module_version: 127 }, target_defaults: {} }, platform: 'linux', arch: 'x64', execArgv: [],
  exitCode: undefined, _exiting: false, nextTick,
  stdout: { write: (s) => (__write(1, String(s)), true) }, stderr: { write: (s) => (__write(2, String(s)), true) },
};
// ponytail: the process members Node's tests reach first; no handles or requests in the resource lists.
{
  const invalid = (Type, code, message) => Object.assign(new Type(message), { code });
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
}
// `process` events; the host emits `exit`, `uncaughtException` and `unhandledRejection`.
{
  const events = new Map();
  const list = (name) => events.get(name) ?? [];
  const add = (name, f, once, first) => {
    const added = { f, once };
    events.set(name, first ? [added, ...list(name)] : [...list(name), added]);
    return process;
  };
  const remove = (name, f) => {
    const at = list(name).findLastIndex((l) => l.f === f);
    if (at >= 0) events.set(name, list(name).filter((_, i) => i !== at));
    return process;
  };
  const emit = (name, ...args) => {
    const found = list(name);
    for (const l of found) {
      if (l.once) remove(name, l.f);
      Reflect.apply(l.f, process, args);
    }
    return found.length > 0;
  };
  Object.assign(process, {
    on: (n, f) => add(n, f), addListener: (n, f) => add(n, f), once: (n, f) => add(n, f, true),
    prependListener: (n, f) => add(n, f, false, true), prependOnceListener: (n, f) => add(n, f, true, true),
    off: remove, removeListener: remove,
    removeAllListeners: (n) => { if (n === undefined) events.clear(); else events.delete(n); return process; },
    emit, listeners: (n) => list(n).map((l) => l.f), listenerCount: (n) => list(n).length,
  });
  globalThis.__thaw_emit_uncaught = (error, origin) => {
    emit('uncaughtExceptionMonitor', error, origin);
    return emit('uncaughtException', error, origin);
  };
  globalThis.__thaw_before_exit_event = () => { if (!process._exiting) emit('beforeExit', Number(process.exitCode ?? 0)); };
  // the natural end of the program: emits `exit` once and gives the status
  globalThis.__thaw_exit_event = () => {
    if (!process._exiting) {
      process._exiting = true;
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
globalThis.__thaw_node_code = (error, code) => { error.code = code; return error; };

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
