// What a bare V8 context lacks, before thaw-js's preludes run. Natives: src/host.rs.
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
globalThis.process = {
  env: {}, argv: ['thaw'], versions: { node: '22.0.0' }, version: 'v22.0.0', platform: 'linux', arch: 'x64', execArgv: [],
  exitCode: undefined, exit: (code) => __exit(code ?? process.exitCode ?? 0), nextTick: (f, ...args) => queueMicrotask(() => f(...args)),
  on() { return this; }, once() { return this; }, off() { return this; }, emit: () => false, listeners: () => [], listenerCount: () => 0,
  emitWarning() {}, cwd: () => '/',
  stdout: { write: (s) => (__write(1, String(s)), true) }, stderr: { write: (s) => (__write(2, String(s)), true) },
};
// internals thaw-js's preludes reach for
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
