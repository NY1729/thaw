// Builtins written in the language itself, so the compiler treats them like any other code. Methods use method
// syntax: not constructible, strict, and named after their key. `core` holds what needs the VM.
(function (core) {
  'use strict';
  const install = core.install;
  const floor = core.floor;
  const keys = Object.keys;
  const isArray = Array.isArray;
  const fromCharCode = core.fromCharCode;
  const hasOwn = core.hasOwn;
  const iterator = core.iterator;
  const symbolMatch = core.symbol('Symbol.match');
  const symbolMatchAll = core.symbol('Symbol.matchAll');
  const symbolReplace = core.symbol('Symbol.replace');
  const symbolSearch = core.symbol('Symbol.search');
  const symbolSplit = core.symbol('Symbol.split');

  const toObject = (v) => {
    if (v === null || v === undefined) throw new TypeError('Cannot convert undefined or null to object');
    return v;
  };
  const toInteger = (v) => {
    const n = +v;
    if (n !== n) return 0;
    if (n === 0 || n === Infinity || n === -Infinity) return n;
    return n < 0 ? -floor(-n) : floor(n);
  };
  const toLength = (v) => {
    const n = toInteger(v);
    return n > 0 ? n : 0;
  };
  // an index argument counted from the end when negative, kept within 0 and `n`
  const relative = (v, n, otherwise) => {
    if (v === undefined) return otherwise;
    const i = toInteger(v);
    return i < 0 ? (i + n > 0 ? i + n : 0) : i < n ? i : n;
  };
  const callable = (f) => {
    if (typeof f !== 'function') throw new TypeError(typeof f + ' is not a function');
    return f;
  };
  const weakKey = (v) => {
    const t = typeof v;
    if (t !== 'symbol' && t !== 'function' && (t !== 'object' || v === null)) {
      throw new TypeError('Invalid value used as weak collection key');
    }
  };
  const sameValueZero = (a, b) => a === b || (a !== a && b !== b);

  function Function(...parts) {
    const body = parts.length ? parts.pop() : '';
    return core.compile(parts.join(','), `${body}`);
  }
  install(Function, { prototype: core.functionProto });
  core.global('Function', Function);
  install(core.functionProto, {
    constructor: Function,
    call: core.call,
    apply: core.apply,
    bind(self, ...bound) {
      const target = callable(this);
      // `new` on a bound function constructs the target
      // ponytail: `name`, `length` and `instanceof` of a bound function differ; make bound functions a class if used
      const wrapper = function (...args) {
        if (this instanceof wrapper) return new target(...bound, ...args);
        return target.apply(self, [...bound, ...args]);
      };
      return wrapper;
    },
  });

  const merge = (a, compare) => {
    const n = a.length;
    let from = a;
    let to = [];
    for (let i = 0; i < n; i++) to.push(undefined);
    for (let width = 1; width < n; width *= 2) {
      for (let low = 0; low < n; low += 2 * width) {
        const mid = low + width < n ? low + width : n;
        const high = low + 2 * width < n ? low + 2 * width : n;
        let i = low;
        let j = mid;
        for (let k = low; k < high; k++) {
          if (i < mid && (j >= high || !(compare(from[j], from[i]) < 0))) to[k] = from[i++];
          else to[k] = from[j++];
        }
      }
      const spare = from;
      from = to;
      to = spare;
    }
    return from;
  };
  const byString = (a, b) => {
    const x = String(a);
    const y = String(b);
    return x < y ? -1 : y < x ? 1 : 0;
  };

  install(Array.prototype, {
    forEach(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      for (let i = 0; i < n; i++) if (i in o) (self === undefined ? f(o[i], i, o) : f.call(self, o[i], i, o));
    },
    map(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      const out = [];
      for (let i = 0; i < n; i++) out.push((self === undefined ? f(o[i], i, o) : f.call(self, o[i], i, o)));
      return out;
    },
    filter(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      const out = [];
      for (let i = 0; i < n; i++) {
        if (i in o) {
          const v = o[i];
          if ((self === undefined ? f(v, i, o) : f.call(self, v, i, o))) out.push(v);
        }
      }
      return out;
    },
    some(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      for (let i = 0; i < n; i++) if (i in o && (self === undefined ? f(o[i], i, o) : f.call(self, o[i], i, o))) return true;
      return false;
    },
    every(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      for (let i = 0; i < n; i++) if (i in o && !(self === undefined ? f(o[i], i, o) : f.call(self, o[i], i, o))) return false;
      return true;
    },
    find(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      for (let i = 0; i < n; i++) {
        const v = o[i];
        if ((self === undefined ? f(v, i, o) : f.call(self, v, i, o))) return v;
      }
    },
    findIndex(f, self = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      for (let i = 0; i < n; i++) if ((self === undefined ? f(o[i], i, o) : f.call(self, o[i], i, o))) return i;
      return -1;
    },
    findLast(f, self = undefined) {
      const o = toObject(this);
      callable(f);
      for (let i = toLength(o.length) - 1; i >= 0; i--) {
        const v = o[i];
        if ((self === undefined ? f(v, i, o) : f.call(self, v, i, o))) return v;
      }
    },
    findLastIndex(f, self = undefined) {
      const o = toObject(this);
      callable(f);
      for (let i = toLength(o.length) - 1; i >= 0; i--) if ((self === undefined ? f(o[i], i, o) : f.call(self, o[i], i, o))) return i;
      return -1;
    },
    reduce(f, ...rest) {
      const o = toObject(this);
      const n = toLength(o.length);
      callable(f);
      let i = 0;
      let acc;
      if (rest.length) acc = rest[0];
      else if (n) acc = o[i++];
      else throw new TypeError('Reduce of empty array with no initial value');
      for (; i < n; i++) if (i in o) acc = f(acc, o[i], i, o);
      return acc;
    },
    reduceRight(f, ...rest) {
      const o = toObject(this);
      callable(f);
      let i = toLength(o.length) - 1;
      let acc;
      if (rest.length) acc = rest[0];
      else if (i >= 0) acc = o[i--];
      else throw new TypeError('Reduce of empty array with no initial value');
      for (; i >= 0; i--) if (i in o) acc = f(acc, o[i], i, o);
      return acc;
    },
    indexOf(v, from = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      for (let i = relative(from, n, 0); i < n; i++) if (i in o && o[i] === v) return i;
      return -1;
    },
    lastIndexOf(v, ...rest) {
      const o = toObject(this);
      const n = toLength(o.length);
      let i = n - 1;
      if (rest.length) {
        const from = toInteger(rest[0]);
        i = from < 0 ? n + from : from < i ? from : i;
      }
      for (; i >= 0; i--) if (i in o && o[i] === v) return i;
      return -1;
    },
    includes(v, from = undefined) {
      const o = toObject(this);
      const n = toLength(o.length);
      for (let i = relative(from, n, 0); i < n; i++) {
        const x = o[i];
        if (x === v || (x !== x && v !== v)) return true;
      }
      return false;
    },
    at(index) {
      const o = toObject(this);
      const n = toLength(o.length);
      let i = toInteger(index);
      if (i < 0) i += n;
      return i < 0 || i >= n ? undefined : o[i];
    },
    reverse() {
      const o = toObject(this);
      const n = toLength(o.length);
      for (let i = 0, j = n - 1; i < j; i++, j--) {
        const v = o[i];
        o[i] = o[j];
        o[j] = v;
      }
      return o;
    },
    slice(start, end) {
      const o = toObject(this);
      const n = toLength(o.length);
      const to = relative(end, n, n);
      const out = [];
      for (let i = relative(start, n, 0); i < to; i++) out.push(o[i]);
      return out;
    },
    concat(...args) {
      const out = [];
      const add = (v) => {
        if (isArray(v)) for (let i = 0; i < v.length; i++) out.push(v[i]);
        else out.push(v);
      };
      add(toObject(this));
      for (let i = 0; i < args.length; i++) add(args[i]);
      return out;
    },
    splice(start, ...rest) {
      const o = toObject(this);
      if (!isArray(o)) throw new Error('unsupported: splice of a non-array');
      const n = o.length;
      const from = relative(start, n, 0);
      let count = 0;
      if (rest.length) {
        count = toLength(rest[0]);
        if (count > n - from) count = n - from;
      } else if (start !== undefined) count = n - from;
      const removed = [];
      for (let i = 0; i < count; i++) removed.push(o[from + i]);
      const tail = [];
      for (let i = from + count; i < n; i++) tail.push(o[i]);
      o.length = from;
      for (let i = 1; i < rest.length; i++) o.push(rest[i]);
      for (let i = 0; i < tail.length; i++) o.push(tail[i]);
      return removed;
    },
    shift() {
      const o = toObject(this);
      if (!isArray(o)) throw new Error('unsupported: shift of a non-array');
      if (!o.length) return undefined;
      const first = o[0];
      for (let i = 1; i < o.length; i++) o[i - 1] = o[i];
      o.length = o.length - 1;
      return first;
    },
    unshift(...items) {
      const o = toObject(this);
      if (!isArray(o)) throw new Error('unsupported: unshift of a non-array');
      const k = items.length;
      if (k) {
        const n = o.length;
        o.length = n + k;
        for (let i = n - 1; i >= 0; i--) o[i + k] = o[i];
        for (let i = 0; i < k; i++) o[i] = items[i];
      }
      return o.length;
    },
    fill(v, ...rest) {
      const o = toObject(this);
      const n = toLength(o.length);
      const to = relative(rest[1], n, n);
      for (let i = relative(rest[0], n, 0); i < to; i++) o[i] = v;
      return o;
    },
    sort(compare) {
      if (compare !== undefined) callable(compare);
      const o = toObject(this);
      const n = toLength(o.length);
      const values = [];
      let undefinedCount = 0;
      for (let i = 0; i < n; i++) {
        if (o[i] === undefined) undefinedCount++;
        else values.push(o[i]);
      }
      const sorted = merge(values, compare === undefined ? byString : compare);
      let i = 0;
      for (; i < sorted.length; i++) o[i] = sorted[i];
      for (let j = 0; j < undefinedCount; j++) o[i++] = undefined;
      return o;
    },
    flat(...rest) {
      const out = [];
      const add = (a, depth) => {
        for (let i = 0; i < a.length; i++) {
          const v = a[i];
          if (depth > 0 && isArray(v)) add(v, depth - 1);
          else out.push(v);
        }
      };
      add(toObject(this), rest[0] === undefined ? 1 : toInteger(rest[0]));
      return out;
    },
    flatMap(f, ...rest) {
      return this.map(callable(f), rest[0]).flat();
    },
  });

  install(Array, {
    of(...items) {
      return items;
    },
    from(source, ...rest) {
      const f = rest[0];
      const self = rest[1];
      if (f !== undefined) callable(f);
      const o = toObject(source);
      let out = [];
      if (o[iterator] !== undefined) out = [...o];
      else {
        const n = toLength(o.length);
        for (let i = 0; i < n; i++) out.push(o[i]);
      }
      if (f !== undefined) for (let i = 0; i < out.length; i++) out[i] = f.call(self, out[i], i);
      return out;
    },
  });

  const defineProperties = (o, properties) => {
    const from = toObject(properties);
    const names = [...keys(from), ...core.ownKeys(from, true)];
    for (let i = 0; i < names.length; i++) core.defineProperty(o, names[i], from[names[i]]);
    return o;
  };
  const create = Object.create;
  install(Object, {
    create(proto, ...properties) {
      const o = create(proto);
      return properties[0] === undefined ? o : defineProperties(o, properties[0]);
    },
    defineProperty: core.defineProperty,
    defineProperties: defineProperties,
    getOwnPropertyDescriptor: core.getOwnPropertyDescriptor,
    getOwnPropertyDescriptors(o) {
      const out = {};
      const names = [...core.ownKeys(toObject(o), false), ...core.ownKeys(o, true)];
      for (let i = 0; i < names.length; i++) out[names[i]] = core.getOwnPropertyDescriptor(o, names[i]);
      return out;
    },
    getOwnPropertyNames(o) {
      return core.ownKeys(toObject(o), false);
    },
    getOwnPropertySymbols(o) {
      return core.ownKeys(toObject(o), true);
    },
    preventExtensions(o) {
      return core.restrict(o, 0);
    },
    seal(o) {
      return core.restrict(o, 1);
    },
    freeze(o) {
      return core.restrict(o, 2);
    },
    isExtensible(o) {
      return (typeof o === 'object' && o !== null || typeof o === 'function') && !core.restricted(o, 0);
    },
    isSealed(o) {
      return core.restricted(o, 1);
    },
    isFrozen(o) {
      return core.restricted(o, 2);
    },
    getPrototypeOf: core.getPrototypeOf,
    setPrototypeOf: core.setPrototypeOf,
    hasOwn(o, key) {
      return hasOwn.call(toObject(o), key);
    },
    assign(target, ...sources) {
      const to = toObject(target);
      for (let i = 0; i < sources.length; i++) {
        const from = sources[i];
        if (from === null || from === undefined) continue;
        const k = keys(from);
        for (let j = 0; j < k.length; j++) to[k[j]] = from[k[j]];
      }
      return to;
    },
    values(o) {
      const k = keys(o);
      const out = [];
      for (let i = 0; i < k.length; i++) out.push(o[k[i]]);
      return out;
    },
    entries(o) {
      const k = keys(o);
      const out = [];
      for (let i = 0; i < k.length; i++) out.push([k[i], o[k[i]]]);
      return out;
    },
    fromEntries(entries) {
      const out = {};
      for (const [k, v] of entries) out[k] = v;
      return out;
    },
    is(a, b) {
      if (a === b) return a !== 0 || 1 / a === 1 / b;
      return a !== a && b !== b;
    },
  });
  install(Object.prototype, {
    hasOwnProperty: hasOwn,
    isPrototypeOf(v) {
      if (v === null || (typeof v !== 'object' && typeof v !== 'function')) return false;
      for (let p = core.getPrototypeOf(v); p !== null; p = core.getPrototypeOf(p)) if (p === this) return true;
      return false;
    },
  });

  const text = (v) => (typeof v === 'string' ? v : String(v));
  const thisString = (v) => {
    if (typeof v === 'string') return v;
    if (v === null || v === undefined) throw new TypeError('String.prototype method called on null or undefined');
    return String(v);
  };
  const space = (c) =>
    c === 32 ||
    (c >= 9 && c <= 13) ||
    c === 160 ||
    c === 0x1680 ||
    (c >= 0x2000 && c <= 0x200a) ||
    c === 0x2028 ||
    c === 0x2029 ||
    c === 0x202f ||
    c === 0x205f ||
    c === 0x3000 ||
    c === 0xfeff;
  const trim = (s, start, end) => {
    let i = 0;
    let j = s.length;
    if (start) while (i < j && space(s.charCodeAt(i))) i++;
    if (end) while (j > i && space(s.charCodeAt(j - 1))) j--;
    return s.slice(i, j);
  };
  const pad = (s, length, fill, atStart) => {
    const want = toLength(length) - s.length;
    const f = fill === undefined ? ' ' : String(fill);
    if (want <= 0 || f === '') return s;
    let p = f;
    while (p.length < want) p += p;
    p = p.slice(0, want);
    return atStart ? p + s : s + p;
  };
  const plain = (pattern) => {
    if (typeof pattern === 'object' && pattern !== null) throw new Error('unsupported: a pattern object');
  };
  const replacement = (value, match, at, s, captures, groups) => {
    if (typeof value === 'function') {
      const args = [match, ...captures, at, s];
      if (groups !== undefined) args.push(groups);
      return String(value(...args));
    }
    if (!value.includes('$')) return value;
    let out = '';
    for (let i = 0; i < value.length; i++) {
      const c = value[i];
      const next = value[i + 1];
      if (c !== '$' || next === undefined) {
        out += c;
        continue;
      }
      if (next === '$') out += '$';
      else if (next === '&') out += match;
      else if (next === '`') out += s.slice(0, at);
      else if (next === "'") out += s.slice(at + match.length);
      else if (next >= '0' && next <= '9') {
        // two digits when there is such a group, else one
        let n = +next;
        let used = 1;
        const after = value[i + 2];
        if (after >= '0' && after <= '9' && n * 10 + +after >= 1 && n * 10 + +after <= captures.length) {
          n = n * 10 + +after;
          used = 2;
        }
        if (n < 1 || n > captures.length) {
          out += c;
          continue;
        }
        if (captures[n - 1] !== undefined) out += captures[n - 1];
        i += used;
        continue;
      } else if (next === '<' && groups !== undefined && value.indexOf('>', i) !== -1) {
        const end = value.indexOf('>', i);
        const group = groups[value.slice(i + 2, end)];
        if (group !== undefined) out += group;
        i = end;
        continue;
      } else {
        out += c;
        continue;
      }
      i++;
    }
    return out;
  };
  const replace = (s, pattern, value, all) => {
    const p = String(pattern);
    const v = typeof value === 'function' ? value : String(value);
    if (typeof v === 'string') {
      const whole = core.stringReplace(s, p, v, all);
      if (whole !== undefined) return whole;
    }
    let out = '';
    let done = 0;
    let at = s.indexOf(p);
    while (at !== -1) {
      out += s.slice(done, at) + replacement(v, p, at, s, [], undefined);
      done = at + p.length;
      if (!all) break;
      at = s.indexOf(p, p === '' ? at + 1 : done);
      if (p === '' && at < done) break;
    }
    return out + s.slice(done);
  };

  install(core.stringProto, {
    lastIndexOf(search, ...rest) {
      const s = thisString(this);
      const p = String(search);
      const position = +rest[0];
      let i = position !== position ? s.length : toInteger(position);
      if (i > s.length - p.length) i = s.length - p.length;
      if (i < 0) i = p === '' ? 0 : -1;
      for (; i >= 0; i--) if (s.slice(i, i + p.length) === p) return i;
      return -1;
    },
    substring(start, end) {
      const s = thisString(this);
      let a = relative(start < 0 ? 0 : start, s.length, 0);
      let b = relative(end < 0 ? 0 : end, s.length, s.length);
      if (a > b) {
        const t = a;
        a = b;
        b = t;
      }
      return s.slice(a, b);
    },
    substr(start, length) {
      const s = thisString(this);
      const a = relative(start, s.length, 0);
      const n = length === undefined ? s.length : toLength(length);
      return s.slice(a, a + n);
    },
    at(index) {
      const s = thisString(this);
      let i = toInteger(index);
      if (i < 0) i += s.length;
      return i < 0 || i >= s.length ? undefined : s[i];
    },
    codePointAt(index) {
      const s = thisString(this);
      const i = toInteger(index);
      if (i < 0 || i >= s.length) return undefined;
      const a = s.charCodeAt(i);
      if (a < 0xd800 || a > 0xdbff) return a;
      const b = s.charCodeAt(i + 1);
      return b >= 0xdc00 && b <= 0xdfff ? (a - 0xd800) * 0x400 + b - 0xdc00 + 0x10000 : a;
    },
    concat(...args) {
      let s = thisString(this);
      for (let i = 0; i < args.length; i++) s += String(args[i]);
      return s;
    },
    repeat(count) {
      let s = thisString(this);
      let n = toInteger(count);
      if (n < 0 || n === Infinity) throw new RangeError('Invalid count value: ' + count);
      let out = '';
      for (; n > 0; n = floor(n / 2)) {
        if (n % 2) out += s;
        if (n > 1) s += s;
      }
      return out;
    },
    padStart(length, fill) {
      return pad(thisString(this), length, fill, true);
    },
    padEnd(length, fill) {
      return pad(thisString(this), length, fill, false);
    },
    trim() {
      return trim(thisString(this), true, true);
    },
    trimStart() {
      return trim(thisString(this), true, false);
    },
    trimEnd() {
      return trim(thisString(this), false, true);
    },
    toUpperCase: core.toUpperCase,
    toLowerCase: core.toLowerCase,
    toString() {
      if (typeof this !== 'string') throw new TypeError('String.prototype.toString requires a string');
      return this;
    },
    valueOf() {
      if (typeof this !== 'string') throw new TypeError('String.prototype.valueOf requires a string');
      return this;
    },
    split(separator, limit) {
      if (separator !== null && separator !== undefined && separator[symbolSplit] !== undefined) {
        return separator[symbolSplit](thisString(this), limit);
      }
      const s = thisString(this);
      const max = limit === undefined ? 0xffffffff : limit >>> 0;
      const out = [];
      if (max === 0) return out;
      if (separator === undefined) return [s];
      return core.stringSplit(s, String(separator), max);
    },
    replace(pattern, value) {
      if (pattern !== null && pattern !== undefined && pattern[symbolReplace] !== undefined) {
        return pattern[symbolReplace](thisString(this), value);
      }
      return replace(thisString(this), pattern, value, false);
    },
    replaceAll(pattern, value) {
      if (pattern !== null && pattern !== undefined && pattern[symbolReplace] !== undefined) {
        if (pattern instanceof RegExp && !pattern.flags.includes('g')) {
          throw new TypeError('replaceAll must be called with a global RegExp');
        }
        return pattern[symbolReplace](thisString(this), value);
      }
      return replace(thisString(this), pattern, value, true);
    },
    match(pattern) {
      const s = thisString(this);
      if (pattern !== null && pattern !== undefined && pattern[symbolMatch] !== undefined) return pattern[symbolMatch](s);
      return new RegExp(pattern)[symbolMatch](s);
    },
    matchAll(pattern) {
      const s = thisString(this);
      if (pattern !== null && pattern !== undefined && pattern[symbolMatchAll] !== undefined) {
        if (pattern instanceof RegExp && !pattern.flags.includes('g')) {
          throw new TypeError('String.prototype.matchAll called with a non-global RegExp argument');
        }
        return pattern[symbolMatchAll](s);
      }
      return new RegExp(pattern, 'g')[symbolMatchAll](s);
    },
    search(pattern) {
      const s = thisString(this);
      if (pattern !== null && pattern !== undefined && pattern[symbolSearch] !== undefined) return pattern[symbolSearch](s);
      return new RegExp(pattern)[symbolSearch](s);
    },
  });
  install(String, {
    prototype: core.stringProto,
    fromCharCode: fromCharCode,
    raw(template, ...values) {
      const raw = template.raw;
      const n = toLength(raw.length);
      let out = '';
      for (let i = 0; i < n; i++) {
        out += `${raw[i]}`;
        if (i + 1 < n && i < values.length) out += `${values[i]}`;
      }
      return out;
    },
  });

  install(Number, {
    prototype: core.numberProto,
    MAX_SAFE_INTEGER: 9007199254740991,
    MIN_SAFE_INTEGER: -9007199254740991,
    MAX_VALUE: 1.7976931348623157e308,
    MIN_VALUE: 5e-324,
    EPSILON: 2.220446049250313e-16,
    POSITIVE_INFINITY: Infinity,
    NEGATIVE_INFINITY: -Infinity,
    NaN: NaN,
    parseInt: core.parseInt,
    parseFloat: core.parseFloat,
    isNaN(v) {
      return v !== v;
    },
    isFinite(v) {
      return typeof v === 'number' && v - v === 0;
    },
    isInteger(v) {
      return typeof v === 'number' && v - v === 0 && floor(v) === v;
    },
    isSafeInteger(v) {
      return typeof v === 'number' && v - v === 0 && floor(v) === v && v <= 9007199254740991 && v >= -9007199254740991;
    },
  });
  core.global('parseInt', core.parseInt);
  core.global('parseFloat', core.parseFloat);
  core.global('isFinite', (v) => {
    const n = +v;
    return n - n === 0;
  });
  install(core.numberProto, { toString: core.numberToString, toFixed: core.toFixed, valueOf: core.numberValue });

  install(Math, {
    PI: 3.141592653589793,
    E: 2.718281828459045,
    LN2: 0.6931471805599453,
    LN10: 2.302585092994046,
    LOG2E: 1.4426950408889634,
    LOG10E: 0.4342944819032518,
    SQRT2: 1.4142135623730951,
    SQRT1_2: 0.7071067811865476,
    pow(a, b) {
      return a ** b;
    },
    sign(v) {
      const n = +v;
      return n > 0 ? 1 : n < 0 ? -1 : n;
    },
    log: core.log,
    log2: core.log2,
    log10: core.log10,
    exp: core.exp,
    random: core.random,
  });

  // `Object`, `Array` and `Boolean` as functions, with what the VM had put on the plain objects of those names
  const promote = (name, constructor, prototype) => {
    const holder = name === 'Object' ? Object : Array;
    const members = core.ownKeys(holder, false);
    for (let i = 0; i < members.length; i++) install(constructor, { [members[i]]: holder[members[i]] });
    install(constructor, { prototype: prototype });
    install(prototype, { constructor: constructor });
    core.global(name, constructor);
  };
  promote(
    'Object',
    function Object(...value) {
      const v = value[0];
      if (v === null || v === undefined) return {};
      if (typeof v === 'object' || typeof v === 'function') return v;
      throw new Error('unsupported: wrapper objects');
    },
    core.objectProto,
  );
  promote(
    'Array',
    function Array(...items) {
      if (this !== undefined && core.getPrototypeOf(this) !== core.arrayProto) {
        throw new Error('unsupported: extending Array');
      }
      if (items.length !== 1 || typeof items[0] !== 'number') return items;
      // ponytail: the elements are `undefined`, not holes, so `map` and `forEach` visit them
      const out = [];
      out.length = items[0];
      return out;
    },
    core.arrayProto,
  );
  function Boolean(...value) {
    if (this !== undefined) throw new Error('unsupported: wrapper objects');
    return !!value[0];
  }
  install(core.booleanProto, {
    constructor: Boolean,
    toString() {
      return this ? 'true' : 'false';
    },
    valueOf() {
      return this;
    },
  });
  install(Boolean, { prototype: core.booleanProto });
  core.global('Boolean', Boolean);

  // Symbol; method syntax, so `new Symbol()` throws
  const { Symbol } = {
    Symbol(...description) {
      return core.symbol(description[0]);
    },
  };
  const registry = Object.create(null);
  const registered = [];
  install(Symbol, {
    prototype: core.symbolProto,
    iterator: iterator,
    match: symbolMatch,
    matchAll: symbolMatchAll,
    replace: symbolReplace,
    search: symbolSearch,
    split: symbolSplit,
    asyncIterator: core.symbol('Symbol.asyncIterator'),
    for(key) {
      const k = `${key}`;
      let s = registry[k];
      if (s === undefined) {
        s = registry[k] = core.symbol(k);
        registered.push(s);
      }
      return s;
    },
    keyFor(s) {
      const d = core.description(s);
      return registered.includes(s) ? d : undefined;
    },
  });
  core.global('Symbol', Symbol);
  install(core.symbolProto, {
    constructor: Symbol,
    toString() {
      return String(this);
    },
    valueOf() {
      return this;
    },
    get description() {
      return core.description(this);
    },
  });

  const iteratorProto = {};
  install(iteratorProto, {
    [iterator]() {
      return this;
    },
  });
  const makeIterator = (next) => {
    const it = Object.create(iteratorProto);
    install(it, { next: next });
    return it;
  };
  const arrayIterator = (source, item) => {
    const o = toObject(source);
    let i = 0;
    let done = false;
    return makeIterator(() => {
      if (done || i >= toLength(o.length)) {
        done = true;
        return { value: undefined, done: true };
      }
      const value = item(o, i);
      i++;
      return { value: value, done: false };
    });
  };
  const values = {
    values() {
      return arrayIterator(this, (o, i) => o[i]);
    },
  }.values;
  install(Array.prototype, {
    values: values,
    [iterator]: values,
    keys() {
      return arrayIterator(this, (o, i) => i);
    },
    entries() {
      return arrayIterator(this, (o, i) => [i, o[i]]);
    },
  });
  install(core.stringProto, {
    [iterator]() {
      // ponytail: splits the whole string up front
      const chars = [...`${toObject(this)}`];
      return arrayIterator(chars, (o, i) => o[i]);
    },
  });

  // Map and Set: classes, so that they can be extended; the entries live in a table only `core` reaches
  // ponytail: the weak ones hold their keys strongly; weak cells when a heap profile shows the leak
  const tableIterator = (source, item) => {
    core.tableSize(source);
    let from = 0;
    let done = false;
    return makeIterator(() => {
      const found = done ? undefined : core.tableEntry(source, from);
      if (found === undefined) {
        done = true;
        return { value: undefined, done: true };
      }
      from = found[0] + 1;
      return { value: item(found[1], found[2]), done: false };
    });
  };
  const each = (source, callback, self, item) => {
    core.tableSize(source);
    callable(callback);
    let from = 0;
    for (;;) {
      const found = core.tableEntry(source, from);
      if (found === undefined) return;
      from = found[0] + 1;
      callback.call(self, item(found[1], found[2]), found[1], source);
    }
  };
  const first = (k) => k;
  const second = (k, v) => v;

  class Map {
    constructor(...init) {
      core.tableNew(this);
      const entries = init[0];
      if (entries !== null && entries !== undefined) {
        for (const e of entries) {
          if (typeof e !== 'object' || e === null) throw new TypeError('Iterator value is not an entry object');
          this.set(e[0], e[1]);
        }
      }
    }
    get size() {
      return core.tableSize(this);
    }
    get(key) {
      return core.tableGet(this, key);
    }
    has(key) {
      return core.tableHas(this, key);
    }
    set(key, value) {
      core.tableSet(this, key, value);
      return this;
    }
    delete(key) {
      return core.tableDelete(this, key);
    }
    clear() {
      core.tableClear(this);
    }
    forEach(callback, ...rest) {
      each(this, callback, rest[0], second);
    }
    entries() {
      return tableIterator(this, (k, v) => [k, v]);
    }
    keys() {
      return tableIterator(this, first);
    }
    values() {
      return tableIterator(this, second);
    }
  }
  install(Map.prototype, { [iterator]: Map.prototype.entries });
  core.global('Map', Map);

  class Set {
    constructor(...init) {
      core.tableNew(this);
      const values = init[0];
      if (values !== null && values !== undefined) for (const v of values) this.add(v);
    }
    get size() {
      return core.tableSize(this);
    }
    has(value) {
      return core.tableHas(this, value);
    }
    add(value) {
      core.tableSet(this, value, value);
      return this;
    }
    delete(value) {
      return core.tableDelete(this, value);
    }
    clear() {
      core.tableClear(this);
    }
    forEach(callback, ...rest) {
      each(this, callback, rest[0], first);
    }
    entries() {
      return tableIterator(this, (k) => [k, k]);
    }
    values() {
      return tableIterator(this, first);
    }
  }
  install(Set.prototype, { keys: Set.prototype.values, [iterator]: Set.prototype.values });
  core.global('Set', Set);

  class WeakMap {
    constructor(...init) {
      core.tableNew(this);
      const entries = init[0];
      if (entries !== null && entries !== undefined) for (const e of entries) this.set(e[0], e[1]);
    }
    get(key) {
      return core.tableGet(this, key);
    }
    has(key) {
      return core.tableHas(this, key);
    }
    set(key, value) {
      weakKey(key);
      core.tableSet(this, key, value);
      return this;
    }
    delete(key) {
      return core.tableDelete(this, key);
    }
  }
  core.global('WeakMap', WeakMap);

  class WeakSet {
    constructor(...init) {
      core.tableNew(this);
      const values = init[0];
      if (values !== null && values !== undefined) for (const v of values) this.add(v);
    }
    has(value) {
      return core.tableHas(this, value);
    }
    add(value) {
      weakKey(value);
      core.tableSet(this, value, value);
      return this;
    }
    delete(value) {
      return core.tableDelete(this, value);
    }
  }
  core.global('WeakSet', WeakSet);

  // RegExp: the matching is native, the rest is here
  function RegExp(...args) {
    const pattern = args[0];
    let flags = args[1];
    const is = pattern !== null && typeof pattern === 'object' && pattern[symbolMatch] !== undefined;
    if (this === undefined && is && flags === undefined && pattern.constructor === RegExp) return pattern;
    const o = this === undefined ? Object.create(RegExp.prototype) : this;
    let source = pattern === undefined ? '' : pattern;
    if (pattern instanceof RegExp) {
      source = core.regexpSource(pattern);
      if (flags === undefined) flags = core.regexpFlags(pattern);
    }
    source = String(source);
    core.regexpNew(o, source === '' ? '(?:)' : source, flags === undefined ? '' : flags);
    core.defineProperty(o, 'lastIndex', { value: 0, writable: true });
    return o;
  }
  const next = (s, i, unicode) => {
    if (!unicode || i + 1 >= s.length) return i + 1;
    const c = s.charCodeAt(i);
    const d = s.charCodeAt(i + 1);
    return c >= 0xd800 && c < 0xdc00 && d >= 0xdc00 && d < 0xe000 ? i + 2 : i + 1;
  };
  const unicodeFlags = (flags) => flags.includes('u') || flags.includes('v');
  // whether `exec` is the built-in one, so a native loop does what calling it would
  const plainExec = (re) => re.exec === builtinExec && !re.flags.includes('y');
  // every match of a global expression, or the first one of another
  const matches = (re, s) => {
    const flags = re.flags;
    if (!flags.includes('g')) {
      const m = re.exec(s);
      return m === null ? [] : [m];
    }
    re.lastIndex = 0;
    const out = [];
    if (plainExec(re)) {
      const found = core.regexpAll(re, s);
      for (let i = 0; i < found.length; i++) {
        const m = found[i];
        const n = m.length - 2;
        const index = m[n];
        const groups = m[n + 1];
        m.length = n;
        m.index = index;
        m.input = s;
        m.groups = groups;
        out.push(m);
      }
      return out;
    }
    for (let m = re.exec(s); m !== null; m = re.exec(s)) {
      out.push(m);
      if (String(m[0]) === '') re.lastIndex = next(s, toLength(re.lastIndex), unicodeFlags(flags));
    }
    return out;
  };
  const flag = (letter) =>
    Object.getOwnPropertyDescriptor(
      {
        get f() {
          return core.regexpFlags(this).includes(letter);
        },
      },
      'f',
    ).get;
  install(RegExp.prototype, {
    exec(string) {
      const tracked = core.regexpTracked(this);
      const s = `${string}`;
      let last = toLength(this.lastIndex);
      if (!tracked) last = 0;
      const out = last > s.length ? null : core.regexpExec(this, s, last);
      if (tracked) this.lastIndex = out === null ? 0 : out.index + out[0].length;
      return out;
    },
    test(string) {
      const s = `${string}`;
      if (this.exec === builtinExec) {
        const found = core.regexpTest(this, s);
        if (found !== null) return found;
      }
      return this.exec(s) !== null;
    },
    toString() {
      return '/' + this.source + '/' + this.flags;
    },
    get source() {
      return core.regexpSource(this).replace(/\//g, (m, at, s) => (s[at - 1] === '\\' ? m : '\\/'));
    },
    get flags() {
      return core.regexpFlags(this);
    },
    [symbolReplace](string, value) {
      const s = `${string}`;
      const v = typeof value === 'function' ? value : String(value);
      const flags = this.flags;
      // the built-in global search: take each match as the native code gives it, the captures then `index` and `groups`
      if (this.exec === builtinExec && flags.includes('g') && !flags.includes('y')) {
        this.lastIndex = 0;
        const all = core.regexpAll(this, s);
        let out = '';
        let done = 0;
        for (let i = 0; i < all.length; i++) {
          const found = all[i];
          const n = found.length - 2;
          const at = found[n];
          const match = found[0];
          const groups = found[n + 1];
          const put =
            typeof v === 'function' && n === 1 && groups === undefined
              ? String(v(match, at, s))
              : replacement(v, match, at, s, found.slice(1, n), groups);
          out += s.slice(done, at) + put;
          done = at + match.length;
        }
        return out + s.slice(done);
      }
      const found = matches(this, s);
      let out = '';
      let done = 0;
      for (let i = 0; i < found.length; i++) {
        const m = found[i];
        const match = String(m[0]);
        const at = m.index;
        const captures = [];
        for (let j = 1; j < m.length; j++) captures.push(m[j]);
        const text = replacement(v, match, at, s, captures, m.groups);
        if (at >= done) {
          out += s.slice(done, at) + text;
          done = at + match.length;
        }
      }
      return out + s.slice(done);
    },
    [symbolMatch](string) {
      const s = `${string}`;
      const flags = this.flags;
      if (!flags.includes('g')) return this.exec(s);
      if (this.exec === builtinExec && !flags.includes('y')) {
        this.lastIndex = 0;
        return core.regexpMatch(this, s);
      }
      const found = matches(this, s);
      return found.length === 0 ? null : found.map((m) => String(m[0]));
    },
    [symbolMatchAll](string) {
      const s = `${string}`;
      const flags = this.flags;
      const re = new RegExp(this, flags);
      re.lastIndex = this.lastIndex;
      let done = false;
      return makeIterator(() => {
        const m = done ? null : re.exec(s);
        if (m === null) {
          done = true;
          return { value: undefined, done: true };
        }
        if (!flags.includes('g')) done = true;
        else if (String(m[0]) === '') re.lastIndex = next(s, toLength(re.lastIndex), unicodeFlags(flags));
        return { value: m, done: false };
      });
    },
    [symbolSearch](string) {
      const previous = this.lastIndex;
      this.lastIndex = 0;
      const m = this.exec(`${string}`);
      this.lastIndex = previous;
      return m === null ? -1 : m.index;
    },
    [symbolSplit](string, limit) {
      const s = `${string}`;
      const max = limit === undefined ? 0xffffffff : limit >>> 0;
      if (this.exec === builtinExec) return core.regexpSplit(this, s, max);
      const out = [];
      if (max === 0) return out;
      const flags = this.flags;
      const re = new RegExp(this, flags.includes('y') ? flags : flags + 'y');
      if (s.length === 0) {
        if (re.exec(s) === null) out.push(s);
        return out;
      }
      let done = 0;
      let at = 0;
      while (at < s.length) {
        re.lastIndex = at;
        const m = re.exec(s);
        const end = m === null ? 0 : re.lastIndex < s.length ? re.lastIndex : s.length;
        if (m === null || end === done) {
          at = next(s, at, unicodeFlags(flags));
          continue;
        }
        out.push(s.slice(done, at));
        if (out.length === max) return out;
        for (let j = 1; j < m.length; j++) {
          out.push(m[j]);
          if (out.length === max) return out;
        }
        done = at = end;
      }
      out.push(s.slice(done));
      return out;
    },
  });
  const builtinExec = RegExp.prototype.exec;
  for (const [name, letter] of [
    ['global', 'g'],
    ['ignoreCase', 'i'],
    ['multiline', 'm'],
    ['dotAll', 's'],
    ['unicode', 'u'],
    ['unicodeSets', 'v'],
    ['sticky', 'y'],
  ]) {
    core.defineProperty(RegExp.prototype, name, { get: flag(letter), configurable: true });
  }
  install(RegExp.prototype, { constructor: RegExp });
  core.global('RegExp', RegExp);
  core.intrinsic(0, RegExp.prototype);

  // generators
  Object.setPrototypeOf(core.generatorProto, iteratorProto);
  install(core.generatorProto, {
    next(...value) {
      return core.resume(this, 0, value[0]);
    },
    throw(error) {
      return core.resume(this, 1, error);
    },
    return(...value) {
      return core.resume(this, 2, value[0]);
    },
  });
  // `yield*`: one step of the inner iterator for how the outer generator was resumed
  core.intrinsic(2, (source) => {
    const it = source[iterator]();
    const next = it.next;
    const object = (r) => {
      if (typeof r !== 'object' || r === null) throw new TypeError('Iterator result is not an object');
      return r;
    };
    return (mode, sent) => {
      if (mode === 0) return object(next.call(it, sent));
      const method = mode === 1 ? it.throw : it.return;
      if (method !== null && method !== undefined) {
        const r = object(method.call(it, sent));
        return mode === 2 && r.done ? { done: true, value: r.value, returning: true } : r;
      }
      if (mode === 2) return { done: true, value: sent, returning: true };
      if (it.return !== undefined) object(it.return());
      throw new TypeError("The iterator does not provide a 'throw' method");
    };
  });

  // Promise, and the queue of its jobs
  let jobs = [];
  let head = 0;
  const rejected = [];
  const enqueue = (job) => {
    jobs.push(job);
  };
  const runJobs = () => {
    while (head < jobs.length) {
      const job = jobs[head];
      jobs[head++] = undefined;
      job();
      if (head === jobs.length) {
        jobs = [];
        head = 0;
      }
    }
    for (const record of rejected) if (!record.handled) throw record.value;
  };

  // timers: after the jobs, what is due runs, then the immediates, then there is a wait for the next
  // ponytail: a scan of every timer per turn; a heap when a program holds thousands
  const timers = new Map();
  let immediates = [];
  let lastTimer = 0;
  class Timeout {
    #id;
    constructor(id) {
      this.#id = id;
    }
    static idOf(handle) {
      return typeof handle === 'object' && handle !== null && #id in handle ? handle.#id : +handle;
    }
    ref() {
      const t = timers.get(this.#id);
      if (t !== undefined) t.ref = true;
      return this;
    }
    unref() {
      const t = timers.get(this.#id);
      if (t !== undefined) t.ref = false;
      return this;
    }
    hasRef() {
      const t = timers.get(this.#id);
      return t === undefined || t.ref;
    }
    refresh() {
      const t = timers.get(this.#id);
      if (t !== undefined) t.due = core.now() + t.delay;
      return this;
    }
    [core.toPrimitive]() {
      return this.#id;
    }
  }
  const schedule = (callback, delay, args, repeat) => {
    callable(callback);
    let ms = Math.trunc(+delay);
    if (!(ms >= 1 && ms <= 2147483647)) ms = 1;
    const id = ++lastTimer;
    const handle = new Timeout(id);
    timers.set(id, { callback, args, handle, delay: ms, due: core.now() + ms, repeat, ref: true });
    return handle;
  };
  const clear = (handle) => {
    timers.delete(Timeout.idOf(handle));
  };
  core.global('setTimeout', (callback, delay, ...args) => schedule(callback, delay, args, false));
  core.global('setInterval', (callback, delay, ...args) => schedule(callback, delay, args, true));
  core.global('clearTimeout', clear);
  core.global('clearInterval', clear);
  core.global('setImmediate', (callback, ...args) => {
    callable(callback);
    const immediate = { callback, args };
    immediates.push(immediate);
    return immediate;
  });
  core.global('clearImmediate', (immediate) => {
    if (typeof immediate === 'object' && immediate !== null) immediate.callback = undefined;
  });
  const fire = (t) => {
    t.callback.apply(t.handle, t.args);
    runJobs();
  };
  core.intrinsic(3, () => {
    runJobs();
    for (;;) {
      const now = core.now();
      const due = [];
      let first = Infinity;
      let alive = immediates.length > 0;
      for (const [id, t] of timers) {
        if (t.ref) alive = true;
        if (t.due <= now) due.push([t.due, id]);
        if (t.due < first) first = t.due;
      }
      if (!alive) return;
      due.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
      for (const [, id] of due) {
        const t = timers.get(id);
        if (t === undefined) continue;
        if (t.repeat) t.due = core.now() + t.delay;
        else timers.delete(id);
        fire(t);
      }
      const batch = immediates;
      immediates = [];
      for (const immediate of batch) {
        if (immediate.callback === undefined) continue;
        immediate.callback(...immediate.args);
        runJobs();
      }
      if (due.length === 0 && batch.length === 0) core.sleep(first - now);
    }
  });
  const slot = core.symbol('promise');
  const record = (p) => {
    const r = typeof p === 'object' && p !== null ? p[slot] : undefined;
    if (r === undefined) throw new TypeError('Receiver is not a Promise');
    return r;
  };
  const isPromise = (p) => typeof p === 'object' && p !== null && hasOwn.call(p, slot);
  const react = (r, reaction) => {
    const handler = r.state === 1 ? reaction.fulfilled : reaction.rejected;
    const value = r.value;
    const state = r.state;
    enqueue(() => {
      let result = value;
      let ok = state === 1;
      if (typeof handler === 'function') {
        if (reaction.resolve === undefined) return void handler(value);
        try {
          result = handler(value);
          ok = true;
        } catch (e) {
          result = e;
          ok = false;
        }
      }
      if (ok) reaction.resolve(result);
      else reaction.reject(result);
    });
  };
  const settle = (r, state, value) => {
    r.state = state;
    r.value = value;
    const reactions = r.reactions;
    r.reactions = undefined;
    for (let i = 0; i < reactions.length; i++) react(r, reactions[i]);
    if (state === 2 && !r.handled) rejected.push(r);
  };
  const resolvers = (p) => {
    const r = p[slot];
    let already = false;
    const reject = (reason) => {
      if (already) return;
      already = true;
      settle(r, 2, reason);
    };
    const resolve = (value) => {
      if (already) return;
      if (value === p) return reject(new TypeError('Chaining cycle detected for promise'));
      let then;
      if (value !== null && (typeof value === 'object' || typeof value === 'function')) {
        try {
          then = value.then;
        } catch (e) {
          return reject(e);
        }
      }
      already = true;
      if (typeof then !== 'function') return settle(r, 1, value);
      enqueue(() => {
        const again = resolvers(p);
        try {
          then.call(value, again.resolve, again.reject);
        } catch (e) {
          again.reject(e);
        }
      });
    };
    return { resolve: resolve, reject: reject };
  };
  const subscribe = (r, reaction) => {
    r.handled = true;
    if (r.state === 0) r.reactions.push(reaction);
    else react(r, reaction);
  };
  // a promise of the constructor `C` and the functions that settle it
  const capability = (C) => {
    let resolve;
    let reject;
    const promise = new C((a, b) => {
      resolve = a;
      reject = b;
    });
    return { promise: promise, resolve: callable(resolve), reject: callable(reject) };
  };
  const promiseResolve = (C, value) => {
    if (isPromise(value) && value.constructor === C) return value;
    const c = capability(C);
    c.resolve(value);
    return c.promise;
  };
  const combine = (C, items, start) => {
    const c = capability(C);
    try {
      let remaining = 1;
      let index = 0;
      const results = [];
      const settleOne = () => --remaining === 0;
      for (const item of items) {
        const i = index++;
        results.push(undefined);
        remaining++;
        start(C.resolve(item), c, i, results, settleOne);
      }
      if (--remaining === 0) start.finish(c, results);
    } catch (e) {
      c.reject(e);
    }
    return c.promise;
  };
  const once = (f) => {
    let called = false;
    return (v) => {
      if (called) return;
      called = true;
      f(v);
    };
  };
  const aggregate = (errors) => {
    const e = new Error('All promises were rejected');
    e.name = 'AggregateError';
    e.errors = errors;
    return e;
  };

  class Promise {
    constructor(executor) {
      callable(executor);
      core.defineProperty(this, slot, { value: { state: 0, value: undefined, reactions: [], handled: false } });
      const r = resolvers(this);
      try {
        executor(r.resolve, r.reject);
      } catch (e) {
        r.reject(e);
      }
    }
    then(fulfilled, rejected) {
      const r = record(this);
      const C = this.constructor === undefined ? Promise : this.constructor;
      const c = capability(C);
      subscribe(r, { fulfilled: fulfilled, rejected: rejected, resolve: c.resolve, reject: c.reject });
      return c.promise;
    }
    catch(rejected) {
      return this.then(undefined, rejected);
    }
    finally(done) {
      if (typeof done !== 'function') return this.then(done, done);
      const C = this.constructor === undefined ? Promise : this.constructor;
      return this.then(
        (value) => promiseResolve(C, done()).then(() => value),
        (reason) =>
          promiseResolve(C, done()).then(() => {
            throw reason;
          }),
      );
    }
    static resolve(value) {
      return promiseResolve(this, value);
    }
    static reject(reason) {
      const c = capability(this);
      c.reject(reason);
      return c.promise;
    }
    static withResolvers() {
      return capability(this);
    }
    static race(items) {
      const c = capability(this);
      try {
        for (const item of items) this.resolve(item).then(c.resolve, c.reject);
      } catch (e) {
        c.reject(e);
      }
      return c.promise;
    }
    static all(items) {
      const start = (p, c, i, results, last) => {
        p.then(
          once((v) => {
            results[i] = v;
            if (last()) c.resolve(results);
          }),
          c.reject,
        );
      };
      start.finish = (c, results) => c.resolve(results);
      return combine(this, items, start);
    }
    static allSettled(items) {
      const start = (p, c, i, results, last) => {
        const record = once((result) => {
          results[i] = result;
          if (last()) c.resolve(results);
        });
        p.then(
          (value) => record({ status: 'fulfilled', value: value }),
          (reason) => record({ status: 'rejected', reason: reason }),
        );
      };
      start.finish = (c, results) => c.resolve(results);
      return combine(this, items, start);
    }
    static any(items) {
      const start = (p, c, i, errors, last) => {
        p.then(
          c.resolve,
          once((e) => {
            errors[i] = e;
            if (last()) c.reject(aggregate(errors));
          }),
        );
      };
      start.finish = (c, errors) => c.reject(aggregate(errors));
      return combine(this, items, start);
    }
  }
  core.global('Promise', Promise);
  core.global('queueMicrotask', (job) => {
    callable(job);
    enqueue(() => job());
  });
  // an async function is a generator that this resumes with what each awaited value settles to
  core.intrinsic(1, (generator) => {
    const c = capability(Promise);
    const step = (mode, value) => {
      try {
        const r = core.resume(generator, mode, value);
        if (r.done) return c.resolve(r.value);
        subscribe(record(promiseResolve(Promise, r.value)), { fulfilled: fulfilled, rejected: failed });
      } catch (e) {
        c.reject(e);
      }
    };
    const fulfilled = (v) => step(0, v);
    const failed = (e) => step(1, e);
    step(0, undefined);
    return c.promise;
  });

  const toStringTag = core.symbol('Symbol.toStringTag');
  install(Symbol, { toStringTag: toStringTag });
  install(core.objectProto, {
    toString() {
      const builtin = core.classOf(this);
      const tag = this === null || this === undefined ? undefined : this[toStringTag];
      return '[object ' + (typeof tag === 'string' ? tag : builtin) + ']';
    },
  });
  for (const [prototype, name] of [
    [Map.prototype, 'Map'],
    [Set.prototype, 'Set'],
    [WeakMap.prototype, 'WeakMap'],
    [WeakSet.prototype, 'WeakSet'],
    [Promise.prototype, 'Promise'],
    [core.symbolProto, 'Symbol'],
  ]) {
    core.defineProperty(prototype, toStringTag, { value: name, configurable: true });
  }
  core.intrinsic(4, (cooked, raw) => {
    core.defineProperty(cooked, 'raw', { value: Object.freeze(raw) });
    return Object.freeze(cooked);
  });

  // the global object under its names
  for (const name of ['globalThis', 'global']) core.global(name, core.globalObject);

  // Reflect
  const target = (o) => {
    if (typeof o !== 'object' && typeof o !== 'function' || o === null) throw new TypeError('Reflect called on non-object');
    return o;
  };
  const ownReceiver = (o, rest, at) => {
    if (rest.length > at && rest[at] !== o) throw new Error('unsupported: a Reflect receiver');
  };
  const succeeds = (f) => {
    try {
      f();
      return true;
    } catch (e) {
      return false;
    }
  };
  const Reflect = {};
  install(Reflect, {
    apply(f, self, args) {
      return callable(f).apply(self, [...args]);
    },
    construct(f, args, ...rest) {
      ownReceiver(f, rest, 0);
      return new f(...args);
    },
    get(o, key, ...rest) {
      ownReceiver(o, rest, 0);
      return target(o)[key];
    },
    set(o, key, value, ...rest) {
      ownReceiver(o, rest, 0);
      return succeeds(() => {
        target(o)[key] = value;
      });
    },
    has(o, key) {
      return key in target(o);
    },
    ownKeys(o) {
      return [...core.ownKeys(target(o), false), ...core.ownKeys(o, true)];
    },
    defineProperty(o, key, descriptor) {
      target(o);
      return succeeds(() => core.defineProperty(o, key, descriptor));
    },
    getOwnPropertyDescriptor(o, key) {
      return core.getOwnPropertyDescriptor(target(o), key);
    },
    getPrototypeOf(o) {
      return core.getPrototypeOf(target(o));
    },
    setPrototypeOf(o, proto) {
      target(o);
      return succeeds(() => core.setPrototypeOf(o, proto));
    },
    deleteProperty(o, key) {
      target(o);
      return succeeds(() => delete o[key]);
    },
    preventExtensions(o) {
      core.restrict(target(o), 0);
      return true;
    },
    isExtensible(o) {
      return !core.restricted(target(o), 0);
    },
  });
  core.global('Reflect', Reflect);

  // URI escapes: UTF-8 bytes as %XX
  const upper = '0123456789ABCDEF';
  const byte = (b) => '%' + upper[b >> 4] + upper[b & 15];
  const encoder = (unescaped) =>
    function (value) {
      const s = `${value}`;
      let out = '';
      for (let i = 0; i < s.length; i++) {
        const ch = s[i];
        let c = s.charCodeAt(i);
        if (c >= 48 && c <= 57 || c >= 65 && c <= 90 || c >= 97 && c <= 122 || unescaped.indexOf(ch) !== -1) {
          out += ch;
          continue;
        }
        if (c >= 0xd800 && c <= 0xdfff) {
          const low = s.charCodeAt(i + 1);
          if (c >= 0xdc00 || !(low >= 0xdc00 && low <= 0xdfff)) throw new URIError('URI malformed');
          c = 0x10000 + ((c - 0xd800) << 10) + (low - 0xdc00);
          i++;
        }
        if (c < 0x80) out += byte(c);
        else if (c < 0x800) out += byte(0xc0 | (c >> 6)) + byte(0x80 | (c & 63));
        else if (c < 0x10000) out += byte(0xe0 | (c >> 12)) + byte(0x80 | ((c >> 6) & 63)) + byte(0x80 | (c & 63));
        else {
          out +=
            byte(0xf0 | (c >> 18)) + byte(0x80 | ((c >> 12) & 63)) + byte(0x80 | ((c >> 6) & 63)) + byte(0x80 | (c & 63));
        }
      }
      return out;
    };
  const decoder = (reserved) =>
    function (value) {
      const s = `${value}`;
      const fail = () => {
        throw new URIError('URI malformed');
      };
      let i = 0;
      const next = () => {
        const h = s.slice(i + 1, i + 3);
        if (s[i] !== '%' || h.length !== 2 || !/^[0-9a-fA-F]{2}$/.test(h)) fail();
        i += 3;
        return parseInt(h, 16);
      };
      let out = '';
      while (i < s.length) {
        if (s[i] !== '%') {
          out += s[i++];
          continue;
        }
        const start = i;
        const first = next();
        if (first < 0x80) {
          const ch = core.fromCharCode(first);
          out += reserved.indexOf(ch) !== -1 ? s.slice(start, i) : ch;
          continue;
        }
        const count = first >= 0xf0 ? 3 : first >= 0xe0 ? 2 : 1;
        if (first < 0xc2 || first > 0xf4) fail();
        let c = first & (0x3f >> count);
        for (let j = 0; j < count; j++) {
          const b = next();
          if ((b & 0xc0) !== 0x80) fail();
          c = (c << 6) | (b & 63);
        }
        if (c < [0x80, 0x800, 0x10000][count - 1] || c > 0x10ffff || (c >= 0xd800 && c <= 0xdfff)) fail();
        if (c < 0x10000) out += core.fromCharCode(c);
        else out += core.fromCharCode(0xd800 + ((c - 0x10000) >> 10), 0xdc00 + ((c - 0x10000) & 1023));
      }
      return out;
    };
  core.global('encodeURIComponent', encoder("-_.!~*'()"));
  core.global('encodeURI', encoder("-_.!~*'();/?:@&=+$,#"));
  core.global('decodeURIComponent', decoder(''));
  core.global('decodeURI', decoder(';/?:@&=+$,#'));

  // Date: the arithmetic of the specification; only the clock and the zone's offset are native
  const DAY = 86400000;
  const weekdays = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  // [year, month, date, hours, minutes, seconds, milliseconds, weekday]
  const dateField = core.dateField;
  const parts = (t) => [0, 1, 2, 3, 4, 5, 6, 7].map((at) => dateField(t, at));
  const make = core.dateMake;
  const finite = (v) => v - v === 0;
  const clip = (t) => (finite(t) && t <= 8.64e15 && t >= -8.64e15 ? toInteger(t) + 0 : NaN);
  const toLocal = core.toLocal;
  const toUtc = core.toUtc;
  const fields = (args) => {
    const n = args.length;
    let year = n > 0 ? +args[0] : 0;
    const month = n > 1 ? +args[1] : 0;
    const date = n > 2 ? +args[2] : 1;
    const hours = n > 3 ? +args[3] : 0;
    const minutes = n > 4 ? +args[4] : 0;
    const seconds = n > 5 ? +args[5] : 0;
    const ms = n > 6 ? +args[6] : 0;
    const whole = toInteger(year);
    if (year === year && whole >= 0 && whole <= 99) year = 1900 + whole;
    return make(year, month, date, hours, minutes, seconds, ms);
  };
  const padded = (n, width) => {
    let s = `${n < 0 ? -n : n}`;
    while (s.length < width) s = '0' + s;
    return n < 0 ? '-' + s : s;
  };
  const isoYear = (y) => (y >= 0 && y <= 9999 ? padded(y, 4) : (y < 0 ? '-' : '+') + padded(y < 0 ? -y : y, 6));
  const dateText = (p) => `${weekdays[p[7]]} ${months[p[1]]} ${padded(p[2], 2)} ${padded(p[0], 4)}`;
  const clock = (p) => `${padded(p[3], 2)}:${padded(p[4], 2)}:${padded(p[5], 2)}`;
  const zoneText = (t) => {
    const minutes = core.zoneOffset(t);
    const a = minutes < 0 ? -minutes : minutes;
    // ponytail: the zone's long name needs ICU's data; only UTC has one here
    if (minutes !== 0) throw new Error('unsupported: the time zone name in a date string');
    return `GMT${minutes < 0 ? '-' : '+'}${padded(floor(a / 60), 2)}${padded(a % 60, 2)} (Coordinated Universal Time)`;
  };
  const full = (t) => {
    if (t !== t) return 'Invalid Date';
    const p = parts(toLocal(t));
    return `${dateText(p)} ${clock(p)} ${zoneText(t)}`;
  };

  const isoForm =
    /^([+-]\d{6}|\d{4})(?:-(\d\d)(?:-(\d\d))?)?(?:[T ](\d\d):(\d\d)(?::(\d\d)(?:\.(\d+))?)?(Z|[+-]\d\d:?\d\d)?)?$/i;
  const written = /^(?:[A-Z][a-z]{2},? )?(?:(\d\d) ([A-Z][a-z]{2})|([A-Z][a-z]{2}) (\d\d)),? (\d{4}) (\d\d):(\d\d):(\d\d) GMT(?:([+-])(\d\d)(\d\d))?(?: \(.*\))?$/;
  const parseDate = (text) => {
    const s = `${text}`;
    let m = isoForm.exec(s);
    if (m !== null) {
      const year = +m[1];
      const month = m[2] === undefined ? 1 : +m[2];
      const date = m[3] === undefined ? 1 : +m[3];
      const hours = m[4] === undefined ? 0 : +m[4];
      const minutes = m[5] === undefined ? 0 : +m[5];
      const seconds = m[6] === undefined ? 0 : +m[6];
      const ms = m[7] === undefined ? 0 : +(m[7] + '00').slice(0, 3);
      if (month < 1 || month > 12 || date < 1 || date > 31 || minutes > 59 || seconds > 59) return NaN;
      if (hours > 24 || (hours === 24 && minutes + seconds + ms > 0) || m[1] === '-000000') return NaN;
      const t = make(year, month - 1, date, hours, minutes, seconds, ms);
      // a date alone is UTC, a date and time without a zone is local
      if (m[8] === undefined) return clip(m[4] === undefined ? t : toUtc(t));
      if (m[8] === 'Z' || m[8] === 'z') return clip(t);
      const sign = m[8][0] === '-' ? -1 : 1;
      return clip(t - sign * (+m[8].slice(1, 3) * 60 + +m[8].slice(-2)) * 60000);
    }
    m = written.exec(s);
    if (m !== null) {
      const month = months.indexOf(m[2] || m[3]);
      if (month >= 0) {
        const t = make(+m[5], month, +(m[1] || m[4]), +m[6], +m[7], +m[8], 0);
        const sign = m[9] === '-' ? -1 : 1;
        return clip(m[9] === undefined ? t : t - sign * (+m[10] * 60 + +m[11]) * 60000);
      }
    }
    // V8 accepts many other shapes; guessing at them would give wrong times
    if (/\d/.test(s)) throw new Error('unsupported: this date string format');
    return NaN;
  };

  function Date(...args) {
    if (this === undefined) return full(core.now());
    let t;
    if (args.length === 0) t = core.now();
    else if (args.length === 1) {
      let v = args[0];
      if (typeof v === 'object' && v !== null) {
        if (core.classOf(v) === 'Date') v = core.dateGet(v);
        else v = v[core.toPrimitive] !== undefined ? v[core.toPrimitive]('default') : `${v}`;
      }
      t = typeof v === 'string' ? parseDate(v) : clip(+v);
    } else t = clip(toUtc(fields(args)));
    core.dateSet(this, t);
  }
  const prototype = Date.prototype;
  const time = (d) => core.dateGet(d);
  install(Date, {
    now: core.now,
    parse(text) {
      return parseDate(text);
    },
    UTC(...args) {
      return args.length === 0 ? NaN : clip(fields(args));
    },
  });
  const names = ['FullYear', 'Month', 'Date', 'Hours', 'Minutes', 'Seconds', 'Milliseconds'];
  const dateRead = core.dateRead;
  const getter = (at, utc) =>
    function () {
      return dateRead(this, at, utc);
    };
  // a setter takes its own field and those after it in the same group (date or time)
  const setter = (at, count, utc) =>
    function (...args) {
      let t = time(this);
      const values = [];
      for (let i = 0; i < count && i < args.length; i++) values.push(+args[i]);
      if (args.length === 0) values.push(NaN);
      if (t !== t) {
        if (at !== 0) return NaN;
        t = 0;
      } else if (!utc) t = toLocal(t);
      const p = parts(t);
      for (let i = 0; i < values.length; i++) p[at + i] = values[i];
      const made = make(p[0], p[1], p[2], p[3], p[4], p[5], p[6]);
      return core.dateSet(this, clip(utc ? made : toUtc(made)));
    };
  const counts = [3, 2, 1, 4, 3, 2, 1];
  for (let i = 0; i < 7; i++) {
    install(prototype, {
      ['get' + names[i]]: getter(i, false),
      ['getUTC' + names[i]]: getter(i, true),
      ['set' + names[i]]: setter(i, counts[i], false),
      ['setUTC' + names[i]]: setter(i, counts[i], true),
    });
  }
  const iso = (t) => {
    if (t !== t) throw new RangeError('Invalid time value');
    const p = parts(t);
    return `${isoYear(p[0])}-${padded(p[1] + 1, 2)}-${padded(p[2], 2)}T${clock(p)}.${padded(p[6], 3)}Z`;
  };
  const localOrInvalid = (text) =>
    function () {
      const t = time(this);
      return t !== t ? 'Invalid Date' : text(t, parts(toLocal(t)));
    };
  install(prototype, {
    getDay: getter(7, false),
    getUTCDay: getter(7, true),
    getTime() {
      return time(this);
    },
    valueOf() {
      return time(this);
    },
    setTime(v) {
      time(this);
      return core.dateSet(this, clip(+v));
    },
    getTimezoneOffset() {
      const t = time(this);
      return t !== t ? NaN : (t - toLocal(t)) / 60000;
    },
    getYear() {
      const t = time(this);
      return t !== t ? NaN : parts(toLocal(t))[0] - 1900;
    },
    toISOString() {
      return iso(time(this));
    },
    toJSON() {
      const t = +this;
      return t - t === 0 ? this.toISOString() : null;
    },
    toString: localOrInvalid((t, p) => `${dateText(p)} ${clock(p)} ${zoneText(t)}`),
    toDateString: localOrInvalid((t, p) => dateText(p)),
    toTimeString: localOrInvalid((t, p) => `${clock(p)} ${zoneText(t)}`),
    toUTCString() {
      const t = time(this);
      if (t !== t) return 'Invalid Date';
      const p = parts(t);
      return `${weekdays[p[7]]}, ${padded(p[2], 2)} ${months[p[1]]} ${padded(p[0], 4)} ${clock(p)} GMT`;
    },
    toLocaleString() {
      throw new Error('unsupported: toLocaleString of a date');
    },
    toLocaleDateString() {
      throw new Error('unsupported: toLocaleDateString of a date');
    },
    toLocaleTimeString() {
      throw new Error('unsupported: toLocaleTimeString of a date');
    },
  });
  install(prototype, { toGMTString: prototype.toUTCString, constructor: Date });
  core.defineProperty(prototype, core.toPrimitive, {
    value(hint) {
      const string = hint === 'string' || hint === 'default';
      const order = string ? ['toString', 'valueOf'] : ['valueOf', 'toString'];
      for (const name of order) {
        const method = this[name];
        if (typeof method === 'function') {
          const result = method.call(this);
          if (typeof result !== 'object' || result === null) return result;
        }
      }
      throw new TypeError('Cannot convert object to primitive value');
    },
    configurable: true,
  });
  install(Symbol, { toPrimitive: core.toPrimitive });
  core.global('Date', Date);

  // ArrayBuffer and the typed arrays; the elements are native, the methods are here
  class ArrayBuffer {
    constructor(length = 0) {
      core.bytesNew(this, toInteger(length));
    }
    get byteLength() {
      return core.bytesLength(this);
    }
    slice(start, end) {
      const n = core.bytesLength(this);
      const from = relative(start, n, 0);
      const to = relative(end, n, n);
      const out = new ArrayBuffer(to > from ? to - from : 0);
      new Uint8Array(out).set(new Uint8Array(this, from, out.byteLength));
      return out;
    }
    static isView(v) {
      return core.viewOf(v) !== undefined;
    }
  }
  core.defineProperty(ArrayBuffer.prototype, toStringTag, { value: 'ArrayBuffer', configurable: true });
  core.global('ArrayBuffer', ArrayBuffer);

  const view = (a) => {
    const v = core.viewOf(a);
    if (v === undefined) throw new TypeError('this is not a typed array.');
    return v;
  };
  function TypedArray() {
    throw new TypeError('Abstract class TypedArray not directly constructable');
  }
  const shared = TypedArray.prototype;
  const sizes = [1, 1, 1, 2, 2, 4, 4, 4, 8];
  const typedNames = [
    'Int8Array',
    'Uint8Array',
    'Uint8ClampedArray',
    'Int16Array',
    'Uint16Array',
    'Int32Array',
    'Uint32Array',
    'Float32Array',
    'Float64Array',
  ];
  const constructors = [];
  // a new array of the same kind
  const same = (a, length) => new constructors[view(a)[0]](length);
  install(shared, {
    get buffer() {
      return view(this)[1];
    },
    get byteOffset() {
      return view(this)[2];
    },
    get byteLength() {
      const v = view(this);
      return v[3] * sizes[v[0]];
    },
    set(source, ...rest) {
      const at = toInteger(rest[0]);
      const n = view(this)[3];
      const from = core.viewOf(source) !== undefined ? [...source] : toObject(source);
      const count = toLength(from.length);
      if (at < 0 || at + count > n) throw new RangeError('offset is out of bounds');
      for (let i = 0; i < count; i++) this[at + i] = from[i];
    },
    subarray(start, end) {
      const v = view(this);
      const from = relative(start, v[3], 0);
      const to = relative(end, v[3], v[3]);
      return new constructors[v[0]](v[1], v[2] + from * sizes[v[0]], to > from ? to - from : 0);
    },
    slice(start, end) {
      const n = view(this)[3];
      const from = relative(start, n, 0);
      const to = relative(end, n, n);
      const out = same(this, to > from ? to - from : 0);
      for (let i = from; i < to; i++) out[i - from] = this[i];
      return out;
    },
    map(callback, ...rest) {
      const n = view(this)[3];
      callable(callback);
      const out = same(this, n);
      for (let i = 0; i < n; i++) out[i] = callback.call(rest[0], this[i], i, this);
      return out;
    },
    filter(callback, ...rest) {
      const n = view(this)[3];
      callable(callback);
      const kept = [];
      for (let i = 0; i < n; i++) if (callback.call(rest[0], this[i], i, this)) kept.push(this[i]);
      const out = same(this, kept.length);
      out.set(kept);
      return out;
    },
    sort(compare) {
      const sorted = [...this].sort(compare === undefined ? (a, b) => a - b : compare);
      for (let i = 0; i < sorted.length; i++) this[i] = sorted[i];
      return this;
    },
    join(...separator) {
      view(this);
      return [...this].join(...separator);
    },
    toString() {
      return this.join();
    },
    [toStringTag]: undefined,
  });
  for (const name of [
    'at',
    'every',
    'some',
    'find',
    'findIndex',
    'findLast',
    'findLastIndex',
    'forEach',
    'reduce',
    'reduceRight',
    'indexOf',
    'lastIndexOf',
    'includes',
    'reverse',
    'fill',
    'entries',
    'keys',
    'values',
    iterator,
  ]) {
    install(shared, { [name]: Array.prototype[name] });
  }
  core.defineProperty(shared, toStringTag, {
    get() {
      const v = core.viewOf(this);
      return v === undefined ? undefined : typedNames[v[0]];
    },
    configurable: true,
  });

  for (let kind = 0; kind < typedNames.length; kind++) {
    const size = sizes[kind];
    const Typed = function (...args) {
      if (this === undefined) throw new TypeError("Constructor " + typedNames[kind] + " requires 'new'");
      const source = args[0];
      if (typeof source === 'object' && source !== null) {
        if (core.bytesLength(source) !== undefined) {
          const total = core.bytesLength(source);
          const offset = toInteger(args[1]);
          if (offset < 0 || offset % size !== 0 || offset > total) {
            throw new RangeError('Start offset of ' + typedNames[kind] + ' is out of bounds');
          }
          if (args[2] === undefined && total % size !== 0) {
            throw new RangeError('byte length of ' + typedNames[kind] + ' should be a multiple of ' + size);
          }
          const length = args[2] === undefined ? (total - offset) / size : toInteger(args[2]);
          core.viewNew(this, kind, source, offset, length);
          return;
        }
        const items = core.viewOf(source) !== undefined || source[iterator] !== undefined ? [...source] : source;
        const n = toLength(items.length);
        core.viewNew(this, kind, new ArrayBuffer(n * size), 0, n);
        for (let i = 0; i < n; i++) this[i] = items[i];
        return;
      }
      const n = toInteger(source);
      if (n < 0) throw new RangeError('Invalid typed array length: ' + n);
      core.viewNew(this, kind, new ArrayBuffer(n * size), 0, n);
    };
    core.defineProperty(Typed, 'name', { value: typedNames[kind], configurable: true });
    core.setPrototypeOf(Typed, TypedArray);
    core.setPrototypeOf(Typed.prototype, shared);
    install(Typed, { BYTES_PER_ELEMENT: size });
    install(Typed.prototype, { BYTES_PER_ELEMENT: size });
    constructors.push(Typed);
    core.global(typedNames[kind], Typed);
  }
  const Uint8Array = constructors[1];
  install(TypedArray, {
    of(...items) {
      const out = new this(items.length);
      for (let i = 0; i < items.length; i++) out[i] = items[i];
      return out;
    },
    from(source, ...rest) {
      return new this(Array.from(source, ...rest));
    },
  });

  // JSON
  const hex = '0123456789abcdef';
  const unicode = (c) => '\\u' + hex[c >> 12] + hex[(c >> 8) & 15] + hex[(c >> 4) & 15] + hex[c & 15];
  const quote = (s) => {
    let out = '"';
    let done = 0;
    for (let i = 0; i < s.length; i++) {
      const c = s.charCodeAt(i);
      let escaped;
      if (c === 34) escaped = '\\"';
      else if (c === 92) escaped = '\\\\';
      else if (c < 32) {
        escaped = c === 8 ? '\\b' : c === 9 ? '\\t' : c === 10 ? '\\n' : c === 12 ? '\\f' : c === 13 ? '\\r' : unicode(c);
      } else if (c >= 0xd800 && c <= 0xdfff) {
        const next = s.charCodeAt(i + 1);
        if (c < 0xdc00 && next >= 0xdc00 && next <= 0xdfff) {
          i++;
          continue;
        }
        escaped = unicode(c);
      } else continue;
      out += s.slice(done, i) + escaped;
      done = i + 1;
    }
    return out + s.slice(done) + '"';
  };

  const stringify = (value, replacer, space) => {
    const replace = typeof replacer === 'function' ? replacer : undefined;
    let allowed;
    if (isArray(replacer)) {
      allowed = [];
      for (const k of replacer) {
        if (typeof k === 'string' || typeof k === 'number') {
          if (!allowed.includes(String(k))) allowed.push(String(k));
        }
      }
    }
    let gap = '';
    if (typeof space === 'number') for (let i = 0; i < space && i < 10; i++) gap += ' ';
    else if (typeof space === 'string') gap = space.slice(0, 10);
    const seen = [];
    let indent = '';
    const wrap = (open, parts, close) => {
      if (!parts.length) return open + close;
      if (!gap) return open + parts.join(',') + close;
      const inner = indent + gap;
      return open + '\n' + inner + parts.join(',\n' + inner) + '\n' + indent + close;
    };
    const serialize = (holder, key) => {
      let v = holder[key];
      if (v !== null && (typeof v === 'object' || typeof v === 'function') && typeof v.toJSON === 'function') {
        v = v.toJSON(key);
      }
      if (replace) v = replace.call(holder, key, v);
      if (v === null) return 'null';
      if (v === true) return 'true';
      if (v === false) return 'false';
      if (typeof v === 'string') return quote(v);
      if (typeof v === 'number') return v - v === 0 ? String(v) : 'null';
      if (typeof v !== 'object') return undefined;
      if (seen.includes(v)) throw new TypeError('Converting circular structure to JSON');
      seen.push(v);
      const before = indent;
      indent += gap;
      const parts = [];
      const array = isArray(v);
      if (array) {
        for (let i = 0; i < v.length; i++) {
          const s = serialize(v, String(i));
          parts.push(s === undefined ? 'null' : s);
        }
      } else {
        const names = allowed || keys(v);
        for (let i = 0; i < names.length; i++) {
          const s = serialize(v, names[i]);
          if (s !== undefined) parts.push(quote(names[i]) + (gap ? ': ' : ':') + s);
        }
      }
      indent = before;
      seen.pop();
      return array ? wrap('[', parts, ']') : wrap('{', parts, '}');
    };
    return serialize({ '': value }, '');
  };

  const parse = (text, reviver) => {
    const s = String(text);
    let at = 0;
    const fail = () => {
      throw new SyntaxError(at < s.length ? 'Unexpected token in JSON at position ' + at : 'Unexpected end of JSON input');
    };
    const skip = () => {
      for (;;) {
        const c = s.charCodeAt(at);
        if (c !== 32 && c !== 10 && c !== 13 && c !== 9) return c;
        at++;
      }
    };
    const string = () => {
      let out = '';
      let done = ++at;
      for (;;) {
        if (at >= s.length) fail();
        const c = s.charCodeAt(at);
        if (c === 34) break;
        if (c < 32) fail();
        if (c !== 92) {
          at++;
          continue;
        }
        out += s.slice(done, at);
        const e = s[at + 1];
        at += 2;
        if (e === '"' || e === '\\' || e === '/') out += e;
        else if (e === 'b') out += '\b';
        else if (e === 'f') out += '\f';
        else if (e === 'n') out += '\n';
        else if (e === 'r') out += '\r';
        else if (e === 't') out += '\t';
        else if (e === 'u') {
          let code = 0;
          for (let i = 0; i < 4; i++) {
            const d = hex.indexOf((s[at] || '?').toLowerCase());
            if (d < 0) fail();
            code = code * 16 + d;
            at++;
          }
          out += fromCharCode(code);
        } else fail();
        done = at;
      }
      out += s.slice(done, at);
      at++;
      return out;
    };
    const digits = () => {
      const start = at;
      while (s.charCodeAt(at) >= 48 && s.charCodeAt(at) <= 57) at++;
      if (at === start) fail();
    };
    const number = () => {
      const start = at;
      if (s[at] === '-') at++;
      if (s[at] === '0') at++;
      else digits();
      if (s[at] === '.') {
        at++;
        digits();
      }
      if (s[at] === 'e' || s[at] === 'E') {
        at++;
        if (s[at] === '+' || s[at] === '-') at++;
        digits();
      }
      return +s.slice(start, at);
    };
    const value = () => {
      const c = skip();
      if (c === 34) return string();
      if (c === 123) {
        at++;
        const o = {};
        if (skip() === 125) {
          at++;
          return o;
        }
        for (;;) {
          if (skip() !== 34) fail();
          const k = string();
          if (skip() !== 58) fail();
          at++;
          if (k === '__proto__') throw new Error('unsupported: __proto__ in JSON');
          o[k] = value();
          const next = skip();
          at++;
          if (next === 125) return o;
          if (next !== 44) {
            at--;
            fail();
          }
        }
      }
      if (c === 91) {
        at++;
        const a = [];
        if (skip() === 93) {
          at++;
          return a;
        }
        for (;;) {
          a.push(value());
          const next = skip();
          at++;
          if (next === 93) return a;
          if (next !== 44) {
            at--;
            fail();
          }
        }
      }
      if (c === 45 || (c >= 48 && c <= 57)) return number();
      if (s.slice(at, at + 4) === 'true') {
        at += 4;
        return true;
      }
      if (s.slice(at, at + 5) === 'false') {
        at += 5;
        return false;
      }
      if (s.slice(at, at + 4) === 'null') {
        at += 4;
        return null;
      }
      fail();
    };
    const result = value();
    skip();
    if (at < s.length) fail();
    if (typeof reviver !== 'function') return result;
    const walk = (holder, key) => {
      const v = holder[key];
      if (v !== null && typeof v === 'object') {
        const names = keys(v);
        for (let i = 0; i < names.length; i++) {
          const next = walk(v, names[i]);
          if (next === undefined) delete v[names[i]];
          else v[names[i]] = next;
        }
      }
      return reviver.call(holder, key, v);
    };
    return walk({ '': result }, '');
  };

  const JSON = {};
  install(JSON, { stringify: stringify, parse: parse });
  core.global('JSON', JSON);
  // the string searches are native for speed; a native function has no `name` or `length` of its own
  for (const name of ['includes', 'startsWith', 'endsWith']) {
    const f = String.prototype[name];
    Object.defineProperty(f, 'name', { value: name, configurable: true });
    Object.defineProperty(f, 'length', { value: 1, configurable: true });
  }
})(__core);
