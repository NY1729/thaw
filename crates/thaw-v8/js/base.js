// What a bare V8 context lacks, before thaw-js's preludes run. Natives: src/host.rs.
// Natives of thaw-js's dynamic prelude that V8 has no use for.
// ponytail: no extras records and no weak native-symbol table; alias extras of a collected wrapper are lost.
globalThis.__thaw_extras_pin = () => {};
globalThis.__thaw_eval_link_on = () => {};
globalThis.__thaw_symbol_by_wire = () => undefined;
globalThis.global = globalThis;
class Timeout {
  constructor(f, ms, every) { this.id = __timer_add(f, ms > 0 ? ms : 0, every); this.refed = true; }
  ref() { this.refed = true; __timer_ref(this.id, true); return this; }
  unref() { this.refed = false; __timer_ref(this.id, false); return this; }
  hasRef() { return this.refed; }
  [Symbol.toPrimitive]() { return this.id; }
}
const timer = (name, every) => (f, ms, ...args) => {
  if (typeof f !== 'function') throw new TypeError(`The "callback" argument of ${name} must be of type function`);
  return new Timeout(args.length ? () => f(...args) : f, ms, every);
};
globalThis.setTimeout = timer('setTimeout', false);
globalThis.setInterval = timer('setInterval', true);
// ponytail: a 0 ms timer and the microtask queue stand in for Node's check phase and nextTick queue
globalThis.setImmediate = (f, ...args) => setTimeout(f, 0, ...args);
globalThis.clearTimeout = globalThis.clearInterval = globalThis.clearImmediate = (t) => { if (t) __timer_remove(+t); };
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
const nextTick = (f, ...args) => { ticks.push([f, args]); };
globalThis.process = {
  env: {}, argv: ['thaw'], version: 'v22.23.1',
  // the fields thaw-js reports that Node's test harness reads
  versions: { node: '22.23.1', modules: '127', napi: '10', openssl: '3.5.9', uv: '1.52.1', v8: '12.4.254.21-node.33' },
  config: { variables: { node_module_version: 127 }, target_defaults: {} }, platform: 'linux', arch: 'x64', execArgv: [],
  exitCode: undefined, _exiting: false, nextTick,
  emitWarning() {},
  stdout: { write: (s) => (__write(1, String(s)), true) }, stderr: { write: (s) => (__write(2, String(s)), true) },
};
// `process` events; only `exit` is emitted by the host.
// ponytail: no uncaughtException/unhandledRejection/warning events yet.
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
  // the natural end of the program: emits `exit` once and gives the status
  globalThis.__thaw_exit_event = () => {
    if (!process._exiting) {
      process._exiting = true;
      emit('exit', Number(process.exitCode ?? 0));
    }
    return Number(process.exitCode ?? 0);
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
