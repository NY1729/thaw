// The natives behind `Headers` (thaw-js: web/headers.rs), in script: V8 runs this faster than a native crossing.
(function () {
  const store = new WeakMap(); // Headers -> { list: [name, value][], frozen }
  const data = (h) => {
    const d = store.get(h);
    if (!d) throw new TypeError('invalid Headers receiver');
    return d;
  };
  const name = (v) => {
    const text = `${v}`, lower = text.toLowerCase();
    if (!/^[a-z0-9!#$%&'*+.^_`|~-]+$/.test(lower)) throw new TypeError(`invalid header name: ${text}`);
    return lower;
  };
  const value = (v) => {
    const text = `${v}`;
    if (/[\0\r\n\u0100-\uffff]/.test(text)) throw new TypeError(`invalid header value: ${text}`);
    return text.replace(/^[\t ]+|[\t ]+$/g, '');
  };
  const writable = (d) => { if (d.frozen) throw new TypeError('Headers are immutable'); return d; };
  const all = (d, n) => d.list.filter((e) => e[0] === n).map((e) => e[1]);
  globalThis.__thaw_hdr_new = (h) => { store.set(h, { list: [], frozen: false }); };
  globalThis.__thaw_hdr_is = (h) => store.has(h);
  globalThis.__thaw_hdr_copy = (to, from) => { const d = data(to), entries = data(from).list.slice(); writable(d).list.push(...entries); };
  globalThis.__thaw_hdr_freeze = (h) => { const d = store.get(h); if (d) d.frozen = true; };
  globalThis.__thaw_hdr_frozen = (h) => !!store.get(h)?.frozen;
  globalThis.__thaw_hdr_entries = (h) => {
    const d = data(h), out = [];
    for (const n of [...new Set(d.list.map((e) => e[0]))].sort()) {
      const values = all(d, n);
      if (n === 'set-cookie') for (const v of values) out.push([n, v]);
      else out.push([n, values.join(', ')]);
    }
    return out;
  };
  globalThis.__thaw_hdr_methods = {
    append(n, v) { const d = data(this), entry = [name(n), value(v)]; writable(d).list.push(entry); },
    delete(n) { const key = name(n), d = writable(data(this)); d.list = d.list.filter((e) => e[0] !== key); },
    get(n) { const key = name(n), values = all(data(this), key); return values.length ? values.join(', ') : null; },
    has(n) { const key = name(n); return data(this).list.some((e) => e[0] === key); },
    set(n, v) { const key = name(n), val = value(v), d = writable(data(this)); d.list = d.list.filter((e) => e[0] !== key); d.list.push([key, val]); },
    getSetCookie() { return all(data(this), 'set-cookie'); },
  };
})();
