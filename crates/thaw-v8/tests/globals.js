// Runs under thaw-v8 and under `node` (which prints `report()`): same text in both.
const out = [];
const say = (...parts) => out.push(parts.join(' '));
const b = Buffer.from('héllo');
say(b.toString('hex'), b.toString('base64'), b.indexOf('l'), b.subarray(1, 3).length);
const h = new Headers({ 'X-B': ' 2 ', 'x-a': '1' });
h.append('x-a', '3');
h.append('set-cookie', 'a=1'); h.append('set-cookie', 'b=2');
say(h.get('X-A'), h.has('nope'), JSON.stringify([...h]), h.getSetCookie().length);
try { h.set('bad name', 1); } catch (e) { say(e.constructor.name); }
const u = new URL('../c?q=1&q=2#f', 'http://u:p@h.example:81/a/b/d');
say(u.href, u.pathname, u.searchParams.getAll('q').join(), u.port, u.host);
say(new URLSearchParams({ a: 'x y', b: '&' }).toString());
const ac = new AbortController();
ac.signal.addEventListener('abort', () => say('aborted'));
ac.abort();
say(new TextDecoder().decode(new TextEncoder().encode('é€')), structuredCloneOk());
function structuredCloneOk() { return typeof Blob === 'function' && typeof ReadableStream === 'function' && typeof DOMException === 'function'; }
say(typeof process.stdout.on, typeof process.stdout.once, typeof process.stdout.emit, typeof WebSocket, structuredClone(new Map([[1, new Date(5)]])).get(1).getTime());
try { structuredClone(new Proxy({}, {})); } catch (e) { say(e.name); }
let ported;
const channel = new MessageChannel();
channel.port1.onmessage = (e) => { ported = e.data.a; channel.port1.close(); };
channel.port2.postMessage({ a: 'port' });
const res = new Response(JSON.stringify({ n: 1 }), { status: 201, headers: { 'content-type': 'application/json' } });
const req = new Request('http://x.test/p', { method: 'POST', body: 'body' });
res.json().then((j) => say('json', j.n, res.status, res.ok));
req.text().then((t) => say('text', t, req.method, req.url));
const order = [];
setTimeout(() => order.push('t10'), 10);
setTimeout(() => { order.push('t1'); Promise.resolve().then(() => order.push('micro')); }, 1);
setTimeout(() => order.push('t1b'), 1);
const gone = setTimeout(() => order.push('cleared'), 1);
clearTimeout(gone);
let ticks = 0;
const every = setInterval(() => { if (++ticks === 3) clearInterval(every); }, 2);
setTimeout(() => order.push('unref'), 5000).unref();
queueMicrotask(() => order.push('q'));
// Node's timer fields: they repeat and stop a timer, and an out-of-range delay is 1 ms
let repeats = 0, idles = 0, huge = 0;
const again = setTimeout(() => { if (++repeats === 2) clearInterval(again); else again._repeat = 1; }, 1);
const idle = setInterval(() => { idles++; idle._idleTimeout = -1; }, 1);
setTimeout(() => huge++, 2 ** 31);
try { new TextDecoder('utf-8\u00a0'); } catch (e) { say(e.name, e.code); }
try { Buffer.prototype.toString.call(Object.create(Buffer.prototype)); } catch (e) { say(e.name); }
setTimeout(() => say(order.join(), ticks, repeats, idles, huge, ported), 30);
// an unhandled rejection is reported after the drain, unless it got a handler in the same tick
process.on('unhandledRejection', (r, p) => {
  say('unhandled', r, p instanceof Promise);
  process.once('rejectionHandled', (q) => say('handled', q === p));
  setTimeout(() => p.catch(() => {}), 1);
});
setTimeout(() => {
  const late = Promise.reject('late');
  queueMicrotask(() => late.catch(() => {}));
  Promise.reject('lost');
}, 40);
globalThis.report = () => out.join('\n');
