//! Small ES2015+ library functions written in JS on top of the native core (run after the preludes).

pub(crate) const EXTRAS: &str = r#"
(function () {
  // the intrinsics the runtime path below calls: a script may replace the global `Object`
  var objectGetOwnPropertyNames = Object.getOwnPropertyNames, objectGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
  function def(o, name, f) {
    Object.defineProperty(o, name, { value: f, writable: true, enumerable: false, configurable: true });
  }
  var AP = Array.prototype;
  // ArraySpeciesCreate for the JS-defined methods: [] unless a script installed another constructor
  function arrSpecies(o, n) {
    if (!Array.isArray(o)) return [];
    var c = o.constructor;
    if ((typeof c === 'object' && c !== null) || typeof c === 'function') { c = c[Symbol.species]; if (c === null) c = undefined; }
    if (c === undefined || c === Array) return [];
    if (typeof c !== 'function') throw new TypeError('object.constructor[Symbol.species] is not a constructor');
    return new c(n);
  }
  function addTo(r, def, n, v) {
    if (def) r.push(v); else Object.defineProperty(r, n, { value: v, writable: true, enumerable: true, configurable: true });
  }
  def(AP, 'flatMap', function flatMap(f, t) {
    'use strict';
    var o = arrThis(this, 'flatMap'), len = arrLen(o);
    if (typeof f !== 'function') throw new TypeError('flatMap mapper function is not callable');
    if (Array.isArray(o) && __thaw_array_has_tail(o)) throw new RangeError('Invalid array length');
    var r = arrSpecies(o, 0), plain = Array.isArray(r) && Object.getPrototypeOf(r) === Array.prototype && r.length === 0, n = 0;
    for (var i = 0; i < len; i++) {
      if (!(i in o)) continue;
      var v = f.call(t, o[i], i, o);
      if (Array.isArray(v)) { var vl = arrLen(v); for (var j = 0; j < vl; j++) if (j in v) addTo(r, plain, n++, v[j]); } else addTo(r, plain, n++, v);
    }
    return r;
  });
  var objToString = Object.prototype.toString;
  def(AP, 'toString', function toString() { 'use strict'; var o = arrThis(this, 'toString'), j = o.join; return typeof j === 'function' ? j.call(o) : objToString.call(o); });
  def(AP, 'entries', function () { var r = []; for (var i = 0; i < this.length; i++) r.push([i, this[i]]); return r; });
  def(AP, 'keys', function () { var r = []; for (var i = 0; i < this.length; i++) r.push(i); return r; });
  def(AP, 'values', function () { return this.slice(); });
  function arrThis(t, name) { if (t === null || t === undefined) throw new TypeError('Array.prototype.' + name + ' called on null or undefined'); return Object(t); }
  function arrLen(o) { var n = +o.length; return n !== n ? 0 : Math.min(Math.max(Math.trunc(n), 0), 9007199254740991); }
  def(AP, 'at', function at(i) {
    'use strict';
    var o = arrThis(this, 'at'), len = arrLen(o), rel = +i; rel = rel !== rel ? 0 : Math.trunc(rel);
    var k = rel >= 0 ? rel : len + rel;
    return k < 0 || k >= len ? undefined : o[k];
  });
  [['findLast', false], ['findLastIndex', true]].forEach(function (d) {
    def(AP, d[0], { [d[0]]: function (f, t) {
      'use strict';
      var o = arrThis(this, d[0]), len = arrLen(o);
      if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function');
      for (var i = len - 1; i >= 0; i--) { var v = o[i]; if (f.call(t, v, i, o)) return d[1] ? i : v; }
      return d[1] ? -1 : undefined;
    } }[d[0]]);
  });
  def(AP, 'flat', function flat() {
    'use strict';
    var o = arrThis(this, 'flat'), len = arrLen(o), d = arguments[0];
    if (Array.isArray(o) && __thaw_array_has_tail(o)) throw new RangeError('Invalid array length');
    var depth = 1;
    if (d !== undefined) { d = +d; depth = d !== d ? 0 : Math.trunc(d); }
    var r = arrSpecies(o, 0), plain = Array.isArray(r) && Object.getPrototypeOf(r) === Array.prototype && r.length === 0, n = 0;
    (function walk(a, alen, dep) {
      for (var i = 0; i < alen; i++) {
        if (!(i in a)) continue;
        var e = a[i];
        if (dep > 0 && Array.isArray(e)) walk(e, arrLen(e), dep - 1); else addTo(r, plain, n++, e);
      }
    })(o, len, depth);
    return r;
  });
  // The copying methods start from `slice` (which refuses a sparse tail) and turn each hole into undefined:
  // the spec reads every index through Get, so their result has no holes.
  function relInt(x) { x = +x; return x !== x ? 0 : Math.trunc(x); }
  // ArrayCreate(n) for the copying methods: the length bound, and a refused sparse tail
  function copyLen(o, len) { if (__thaw_array_has_tail(o)) Array.prototype.slice.call(o, 0, 0); if (len > 4294967295) throw new RangeError('Invalid array length'); return len; }
  def(AP, 'toReversed', function toReversed() {
    'use strict';
    var o = arrThis(this, 'toReversed'), n = copyLen(o, arrLen(o)), c = [];
    for (var k = 0; k < n; k++) c.push(o[n - k - 1]);
    return c;
  });
  def(AP, 'toSorted', function toSorted(cmp) {
    'use strict';
    if (cmp !== undefined && typeof cmp !== 'function') throw new TypeError('The comparison function must be either a function or undefined');
    var o = arrThis(this, 'toSorted'), n = copyLen(o, arrLen(o)), c = [];
    for (var k = 0; k < n; k++) c.push(o[k]);
    return c.sort(cmp);
  });
  def(AP, 'toSpliced', function toSpliced(start, skipCount) {
    'use strict';
    var o = arrThis(this, 'toSpliced'), len = arrLen(o), rs = relInt(start);
    var from = rs === -Infinity ? 0 : rs < 0 ? Math.max(len + rs, 0) : Math.min(rs, len);
    var ins = Math.max(arguments.length - 2, 0), skip;
    if (arguments.length === 0) skip = 0;
    else if (arguments.length === 1) skip = len - from;
    else skip = Math.min(Math.max(relInt(skipCount), 0), len - from);
    var newLen = len + ins - skip;
    if (newLen > 9007199254740991) throw new TypeError('Invalid array length');
    copyLen(o, newLen);
    var c = [], i = 0;
    for (; i < from; i++) c.push(o[i]);
    for (var j = 2; j < arguments.length; j++) c.push(arguments[j]);
    for (var r = from + skip; r < len; r++) c.push(o[r]);
    return c;
  });
  def(AP, 'with', function (index, value) {
    'use strict';
    var o = arrThis(this, 'with'), len = arrLen(o), rel = relInt(index), at = rel >= 0 ? rel : len + rel;
    if (at >= len || at < 0) throw new RangeError('Invalid index : ' + index);
    var n = copyLen(o, len), c = [];
    for (var k = 0; k < n; k++) c.push(k === at ? value : o[k]);
    return c;
  });
  // Array.fromAsync (ES2026): a plain function (so its [[Prototype]] is Function.prototype) returning the promise of the
  // async body, which follows the spec's operation order; the intrinsic iterator symbols are captured here.
  var SYM_ITER = Symbol.iterator, SYM_AITER = Symbol.asyncIterator;
  function isCtor(f) { if (typeof f !== 'function') return false; try { Reflect.construct(Object, [], f); return true; } catch (e) { return false; } }
  // Set(A, 'length', n, true): prelude code assigns silently, so the failure is raised here
  function setLength(A, n) { if (!Reflect.set(A, 'length', n)) throw new TypeError("Cannot assign to read only property 'length' of object"); }
  function getMethod(o, key) { var f = o[key]; if (f === undefined || f === null) return undefined; if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function'); return f; }
  def(Array, 'fromAsync', function fromAsync(asyncItems) {
    'use strict';
    var C = this, mapfn = arguments[1], thisArg = arguments[2];
    return (async function () {
      'use strict';
      var mapping = mapfn !== undefined;
      if (mapping && typeof mapfn !== 'function') throw new TypeError(String(mapfn) + ' is not a function');
      var am = getMethod(asyncItems, SYM_AITER), sm = am === undefined ? getMethod(asyncItems, SYM_ITER) : undefined;
      var A, k = 0, define = function (i, v) { Object.defineProperty(A, i, { value: v, writable: true, enumerable: true, configurable: true }); };
      if (am !== undefined || sm !== undefined) {
        var sync = am === undefined;
        A = isCtor(C) ? Reflect.construct(C, []) : [];
        var iter = (sync ? sm : am).call(asyncItems);
        if (Object(iter) !== iter) throw new TypeError('Result of the iterator method is not an object');
        var next = iter.next;
        var close = async function () {
          try { var rf = iter.return; if (rf !== undefined && rf !== null) { var rr = rf.call(iter); if (!sync) await rr; } } catch (e) { }
        };
        for (;;) {
          var r = sync ? next.call(iter) : await next.call(iter);
          if (Object(r) !== r) throw new TypeError('Iterator result is not an object');
          var done = !!r.done, v = r.value;
          if (done) { setLength(A, k); return A; }
          if (sync) { try { v = await v; } catch (e) { await close(); throw e; } }
          try {
            if (mapping) v = await mapfn.call(thisArg, v, k);
            define(k, v);
          } catch (e) { await close(); throw e; }
          k++;
        }
      }
      var o = Object(asyncItems), n = +o.length;
      var len = n !== n ? 0 : Math.min(Math.max(Math.trunc(n), 0), 9007199254740991);
      A = isCtor(C) ? Reflect.construct(C, [len]) : new Array(len);
      for (; k < len; k++) {
        var kv = await o[k];
        if (mapping) kv = await mapfn.call(thisArg, kv, k);
        define(k, kv);
      }
      setLength(A, len);
      return A;
    })();
  });
  var SP = String.prototype;
  // RequireObjectCoercible(this) then ToString(this) (a Symbol throws)
  function thisStr(t, name) {
    if (t === null || t === undefined) throw new TypeError('String.prototype.' + name + ' called on null or undefined');
    return '' + t;
  }
  def(SP, 'at', function (i) { 'use strict'; var s = thisStr(this, 'at'); i = Math.trunc(i) || 0; if (i < 0) i += s.length; return i >= 0 && i < s.length ? s[i] : undefined; });
  def(SP, 'trimLeft', SP.trimStart);
  def(SP, 'trimRight', SP.trimEnd);
  var spLower = SP.toLowerCase, spUpper = SP.toUpperCase;
  def(SP, 'toLocaleLowerCase', function toLocaleLowerCase() { 'use strict'; return spLower.call(this); });
  def(SP, 'toLocaleUpperCase', function toLocaleUpperCase() { 'use strict'; return spUpper.call(this); });
  function strThis(self, name) {
    if (self == null) throw new TypeError('String.prototype.' + name + ' called on null or undefined');
    return String(self);
  }
  def(SP, 'toWellFormed', function () {
    'use strict';
    var s = strThis(this, 'toWellFormed'), out = '';
    for (var i = 0; i < s.length; i++) {
      var c = s.charCodeAt(i), lead = c >= 0xD800 && c <= 0xDBFF, trail = c >= 0xDC00 && c <= 0xDFFF;
      if (lead && i + 1 < s.length && s.charCodeAt(i + 1) >= 0xDC00 && s.charCodeAt(i + 1) <= 0xDFFF) out += s[i] + s[++i];
      else out += lead || trail ? '�' : s[i];
    }
    return out;
  });
  def(SP, 'isWellFormed', function () { 'use strict'; var s = strThis(this, 'isWellFormed'); return s === SP.toWellFormed.call(s); });
  Object.defineProperty(SP, 'length', { value: 0, writable: false, enumerable: false, configurable: false });
  var HTML = [['anchor', 'a', 'name'], ['big', 'big'], ['blink', 'blink'], ['bold', 'b'], ['fixed', 'tt'], ['fontcolor', 'font', 'color'],
    ['fontsize', 'font', 'size'], ['italics', 'i'], ['link', 'a', 'href'], ['small', 'small'], ['strike', 'strike'], ['sub', 'sub'], ['sup', 'sup']];
  for (var hi = 0; hi < HTML.length; hi++) {
    (function (name, tag, attr) {
      def(SP, name, function (v) {
        'use strict';
        var open = '<' + tag;
        if (attr) open += ' ' + attr + '="' + String(v).replace(/"/g, '&quot;') + '"';
        return open + '>' + strThis(this, name) + '</' + tag + '>';
      });
    })(HTML[hi][0], HTML[hi][1], HTML[hi][2]);
  }
  def(Object, 'hasOwn', function hasOwn(o, k) {
    if (o === undefined || o === null) throw new TypeError('Cannot convert undefined or null to object');
    return Object.prototype.hasOwnProperty.call(Object(o), k);
  });
  def(Object, 'fromEntries', function fromEntries(iterable) {
    if (iterable === undefined || iterable === null) throw new TypeError(String(iterable) + ' is not iterable');
    var method = iterable[Symbol.iterator];
    if (typeof method !== 'function') throw new TypeError('object is not iterable');
    var iter = Reflect.apply(method, iterable, []);
    if (iter === null || (typeof iter !== 'object' && typeof iter !== 'function')) throw new TypeError('Result of the Symbol.iterator method is not an object');
    var next = iter.next, obj = {};
    for (;;) {
      var r = Reflect.apply(next, iter, []);
      if (r === null || (typeof r !== 'object' && typeof r !== 'function')) throw new TypeError('Iterator result ' + String(r) + ' is not an object');
      if (r.done) return obj;
      var item = r.value;
      try {
        if (item === null || (typeof item !== 'object' && typeof item !== 'function')) throw new TypeError('Iterator value ' + String(item) + ' is not an entry object');
        Object.defineProperty(obj, item[0], { value: item[1], writable: true, enumerable: true, configurable: true });
      } catch (e) {
        try { var ret = iter.return; if (ret !== undefined && ret !== null) Reflect.apply(ret, iter, []); } catch (_) {}
        throw e;
      }
    }
  });
  // SetIntegrityLevel / TestIntegrityLevel for a Proxy: every key goes through the traps, in [[OwnPropertyKeys]] order
  var rOwnKeys = Reflect.ownKeys, oGopd = Object.getOwnPropertyDescriptor, oDefine = Object.defineProperty, oIsExt = Object.isExtensible;
  def(globalThis, '__thaw_proxy_integrity', function (o, frozen) {
    var keys = rOwnKeys(o);
    for (var i = 0; i < keys.length; i++) {
      var nd = { configurable: false };
      if (frozen) {
        var d = oGopd(o, keys[i]);
        if (d === undefined) continue;
        if (!('get' in d) && !('set' in d)) nd.writable = false;
      }
      oDefine(o, keys[i], nd);
    }
  });
  def(globalThis, '__thaw_proxy_test_integrity', function (o, frozen) {
    if (oIsExt(o)) return false;
    var keys = rOwnKeys(o);
    for (var i = 0; i < keys.length; i++) {
      var d = oGopd(o, keys[i]);
      if (d === undefined) continue;
      if (d.configurable) return false;
      if (frozen && 'value' in d && d.writable) return false;
    }
    return true;
  });
  def(Object, 'groupBy', function (items, f) {
    if (items === undefined || items === null) throw new TypeError('Object.groupBy called on non-iterable');
    if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function');
    var out = Object.create(null), i = 0;
    for (var x of items) { var k = f(x, i++); (out[k] = out[k] || []).push(x); }
    return out;
  });
  // Math.sumPrecise: the exact sum as a BigInt in units of 2^-1074, rounded once (ties to even)
  var MS = {
    sumPrecise(items) {
      var nan = false, pinf = false, ninf = false, negZero = true, S = 0n;
      for (var x of items) {
        if (typeof x !== 'number') throw new TypeError('Math.sumPrecise: value is not a number');
        if (x !== x) { nan = true; continue; }
        if (x === Infinity) { pinf = true; negZero = false; continue; }
        if (x === -Infinity) { ninf = true; negZero = false; continue; }
        if (x === 0) { if (1 / x > 0) negZero = false; continue; }
        negZero = false;
        var e = 0;
        while (!Number.isInteger(x)) { x *= 2; e--; }
        S += BigInt(x) << BigInt(1074 + e);
      }
      if (nan || (pinf && ninf)) return NaN;
      if (pinf) return Infinity;
      if (ninf) return -Infinity;
      if (negZero) return -0;
      if (S === 0n) return 0;
      var neg = S < 0n;
      if (neg) S = -S;
      var L = S.toString(2).length, shift = L > 53 ? L - 53 : 0, m = S >> BigInt(shift);
      if (shift > 0) {
        var rem = S - (m << BigInt(shift)), half = 1n << BigInt(shift - 1);
        if (rem > half || (rem === half && (m & 1n) === 1n)) m += 1n;
      }
      var p = shift - 1074, h = Math.trunc(p / 2), r = Number(m) * 2 ** h * 2 ** (p - h);
      return neg ? -r : r;
    },
  };
  def(Math, 'sumPrecise', MS.sumPrecise);
  def(Math, 'clz32', function (x) { x = x >>> 0; if (x === 0) return 32; var n = 0; while (!(x & 0x80000000)) { x <<= 1; n++; } return n; });
  var consts = { LN10: Math.log(10), LN2: Math.log(2), LOG10E: 1 / Math.log(10), LOG2E: 1 / Math.log(2), SQRT2: Math.sqrt(2), SQRT1_2: Math.sqrt(0.5) };
  for (var cn in consts) Object.defineProperty(Math, cn, { value: consts[cn], writable: false, enumerable: false, configurable: false });
  if (Number.MIN_VALUE === undefined) Object.defineProperty(Number, 'MIN_VALUE', { value: 5e-324, writable: false, enumerable: false, configurable: false });
  var SetP = Set.prototype;
  // ES2025 set methods: GetSetRecord, then the spec's loops over the receiver (live) or the other set's keys iterator.
  var sSize = Object.getOwnPropertyDescriptor(SetP, 'size').get, sHas = SetP.has, sAdd = SetP.add, sDel = SetP['delete'], sValues = SetP.values;
  var sNext = Object.getPrototypeOf(new Set().values()).next, SetC = Set;
  function setRecord(o) {
    if (o === null || (typeof o !== 'object' && typeof o !== 'function')) throw new TypeError('The "other" argument must be an object');
    var n = +o.size;
    if (n !== n) throw new TypeError("The 'size' property must be a number");
    n = Math.trunc(n);
    if (n < 0) throw new RangeError("The 'size' property must not be negative");
    var has = o.has;
    if (typeof has !== 'function') throw new TypeError("The 'has' property must be a function");
    var keys = o.keys;
    if (typeof keys !== 'function') throw new TypeError("The 'keys' property must be a function");
    return { set: o, size: n, has: has, keys: keys };
  }
  // iterate `fn(value)` over the other set's keys; fn returns true to stop (the iterator is then closed)
  function eachKey(rec, fn) {
    var it = rec.keys.call(rec.set);
    if (it === null || (typeof it !== 'object' && typeof it !== 'function')) throw new TypeError('keys() must return an object');
    var next = it.next;
    for (;;) {
      var r = next.call(it);
      if (r === null || (typeof r !== 'object' && typeof r !== 'function')) throw new TypeError('iterator result is not an object');
      if (r.done) return false;
      var v = r.value;
      if (fn(v === 0 ? 0 : v)) {
        var ret = it['return'];
        if (ret !== undefined && ret !== null) ret.call(it);
        return true;
      }
    }
  }
  // the receiver's elements in order, live: elements added during the walk are visited, deleted ones are not
  function eachThis(self, fn) {
    var it = sValues.call(self);
    for (;;) {
      var r = sNext.call(it);
      if (r.done) return false;
      if (fn(r.value)) return true;
    }
  }
  function copyOf(self) { var r = new SetC(); eachThis(self, function (v) { sAdd.call(r, v); }); return r; }
  var SM = {
    union(other) {
      sSize.call(this);
      var rec = setRecord(other), r = copyOf(this);
      eachKey(rec, function (v) { sAdd.call(r, v); });
      return r;
    },
    intersection(other) {
      var thisSize = sSize.call(this), rec = setRecord(other), self = this, r = new SetC();
      if (thisSize <= rec.size) eachThis(self, function (e) { if (rec.has.call(rec.set, e)) sAdd.call(r, e); });
      else eachKey(rec, function (v) { if (sHas.call(self, v)) sAdd.call(r, v); });
      return r;
    },
    difference(other) {
      var thisSize = sSize.call(this), rec = setRecord(other), self = this, r = copyOf(this);
      if (thisSize <= rec.size) eachThis(self, function (e) { if (rec.has.call(rec.set, e)) sDel.call(r, e); });
      else eachKey(rec, function (v) { sDel.call(r, v); });
      return r;
    },
    symmetricDifference(other) {
      sSize.call(this);
      var rec = setRecord(other), self = this, r = copyOf(this);
      eachKey(rec, function (v) { if (sHas.call(self, v)) sDel.call(r, v); else sAdd.call(r, v); });
      return r;
    },
    isSubsetOf(other) {
      var thisSize = sSize.call(this), rec = setRecord(other);
      if (thisSize > rec.size) return false;
      return !eachThis(this, function (e) { return !rec.has.call(rec.set, e); });
    },
    isSupersetOf(other) {
      var thisSize = sSize.call(this), rec = setRecord(other), self = this;
      if (thisSize < rec.size) return false;
      return !eachKey(rec, function (v) { return !sHas.call(self, v); });
    },
    isDisjointFrom(other) {
      var thisSize = sSize.call(this), rec = setRecord(other), self = this;
      if (thisSize <= rec.size) return !eachThis(self, function (e) { return !!rec.has.call(rec.set, e); });
      return !eachKey(rec, function (v) { return sHas.call(self, v); });
    },
  };
  for (var smName in SM) def(SetP, smName, SM[smName]);
  def(Object, 'is', function (a, b) {
    if (a !== a) return b !== b;
    if (a === 0 && b === 0) return 1 / a === 1 / b;
    return a === b;
  });
  var reflectOwnKeys = Reflect.ownKeys, defineProp = Object.defineProperty, toObjectFn = Object;
  def(Object, 'getOwnPropertyDescriptors', function (o) {
    if (o === undefined || o === null) throw new TypeError('Cannot convert undefined or null to object');
    var obj = toObjectFn(o), keys = reflectOwnKeys(obj), out = {};
    for (var i = 0; i < keys.length; i++) {
      var d = objectGetOwnPropertyDescriptor(obj, keys[i]);
      if (d !== undefined) defineProp(out, keys[i], { value: d, writable: true, enumerable: true, configurable: true });
    }
    return out;
  });
  var SR = {
    raw(template, ...subs) {
      if (template === undefined || template === null) throw new TypeError('Cannot convert undefined or null to object');
      var raw = Object(template).raw;
      if (raw === undefined || raw === null) throw new TypeError('Cannot convert undefined or null to object');
      raw = Object(raw);
      var n = +raw.length, out = '';
      n = n !== n ? 0 : Math.min(Math.trunc(n), 9007199254740991);
      for (var i = 0; i < n; i++) {
        out += `${raw[i]}`;
        if (i + 1 < n && i < subs.length) out += `${subs[i]}`;
      }
      return out;
    },
    fromCodePoint(...codes) {
      var out = '';
      for (var i = 0; i < codes.length; i++) {
        var c = +codes[i];
        if (c !== Math.trunc(c) || c < 0 || c > 0x10ffff) throw new RangeError('Invalid code point ' + String(codes[i]));
        if (c > 0xffff) { c -= 0x10000; out += String.fromCharCode(0xd800 + (c >> 10), 0xdc00 + (c & 0x3ff)); }
        else out += String.fromCharCode(c);
      }
      return out;
    },
  };
  def(String, 'raw', SR.raw);
  def(String, 'fromCodePoint', SR.fromCodePoint);
  var spCCA = String.prototype.charCodeAt;
  def(String.prototype, 'codePointAt', function codePointAt(pos) {
    'use strict';
    if (this === undefined || this === null) throw new TypeError('String.prototype.codePointAt called on null or undefined');
    var s = `${this}`, i = +pos;
    i = i !== i ? 0 : Math.trunc(i);
    if (i < 0 || i >= s.length) return undefined;
    var c = spCCA.call(s, i);
    if (c >= 0xd800 && c < 0xdc00 && i + 1 < s.length) {
      var d = spCCA.call(s, i + 1);
      if (d >= 0xdc00 && d < 0xe000) return (c - 0xd800) * 0x400 + (d - 0xdc00) + 0x10000;
    }
    return c;
  });
  function b64error(msg) { return typeof DOMException === 'function' ? new DOMException(msg, 'InvalidCharacterError') : new Error(msg); }
  function missingArg(name) { var e = new TypeError('The "' + name + '" argument must be specified'); e.code = 'ERR_MISSING_ARGS'; return e; }
  btoa = function (s) {
    if (arguments.length === 0) throw missingArg('input');
    var out = __thaw_btoa(String(s));
    if (out === undefined) throw b64error('Invalid character');
    return out;
  };
  atob = function (s) {
    if (arguments.length === 0) throw missingArg('input');
    var out = __thaw_atob(String(s));
    if (out === undefined) throw b64error('The string to be decoded is not correctly encoded.');
    return out;
  };
  // WeakMap / WeakSet / WeakRef: entries live in the key (`weak.rs`), so they die with it.
  // `__store` stays an empty Map/Set only as the brand `util.types` reads.
  var wkNew = __thaw_wk_new, wkGet = __thaw_wk_get, wkHas = __thaw_wk_has, wkSet = __thaw_wk_set, wkDel = __thaw_wk_del;
  var wkFast = __thaw_wk_fast;
  var wrNew = __thaw_wr_new, wrDeref = __thaw_wr_deref;
  function isObject(v) { return (typeof v === 'object' && v !== null) || typeof v === 'function'; }
  var brandOf = __thaw_brand;
  var weakBrand = function (o, b) { return o !== null && typeof o === 'object' && brandOf(o) === b; };
  // CanBeHeldWeakly: an object, or a symbol that is not in the global registry
  function canBeHeldWeakly(v) { return isObject(v) || (typeof v === 'symbol' && Symbol.keyFor(v) === undefined); }
  function weakCollection(name, isMap) {
    var C = function (iterable) {
      if (new.target === undefined && !(this instanceof C)) throw new TypeError("Constructor " + name + " requires 'new'");
      // the store's kind is the brand `util.types.isWeakMap` / `isWeakSet` read (builtins.rs plain_brand)
      def(this, '__store', isMap ? new Map() : new Set());
      def(this, '__wk', wkNew());
      if (iterable !== undefined && iterable !== null) {
        var adder = this[isMap ? 'set' : 'add'];
        if (typeof adder !== 'function') throw new TypeError("'" + String(adder) + "' returned for property '" + (isMap ? 'set' : 'add') + "' of object '#<" + name + ">' is not a function");
        // a throw in the body closes the iterator (for-of)
        for (var item of iterable) {
          if (isMap) {
            if (!isObject(item)) throw new TypeError('Iterator value ' + String(item) + ' is not an entry object');
            adder.call(this, item[0], item[1]);
          } else adder.call(this, item);
        }
      }
    };
    var bad = isMap ? 'Invalid value used as weak map key' : 'Invalid value used in weak set';
    function need(o) { if (!weakBrand(o, name)) throw new TypeError('Method ' + name + '.prototype method called on incompatible receiver ' + String(o)); }
    var P = C.prototype;
    def(C, 'name', name);
    def(P, 'constructor', C);
    if (isMap) {
      def(P, 'set', wkFast('wm_set', function set(k, v) { need(this); if (!canBeHeldWeakly(k)) throw new TypeError(bad); wkSet(this.__wk, k, v); return this; }));
      def(P, 'get', wkFast('wm_get', function get(k) { need(this); return wkGet(this.__wk, k); }));
      var up = {
        getOrInsert(k, v) {
          if (!weakBrand(this, 'WeakMap') || !canBeHeldWeakly(k)) throw new TypeError(weakBrand(this, 'WeakMap') ? bad : 'Method WeakMap.prototype.getOrInsert called on incompatible receiver');
          if (wkHas(this.__wk, k)) return wkGet(this.__wk, k);
          wkSet(this.__wk, k, v);
          return v;
        },
        getOrInsertComputed(k, f) {
          if (!weakBrand(this, 'WeakMap')) throw new TypeError('Method WeakMap.prototype.getOrInsertComputed called on incompatible receiver');
          if (!canBeHeldWeakly(k)) throw new TypeError(bad);
          if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function');
          if (wkHas(this.__wk, k)) return wkGet(this.__wk, k);
          var v = f(k);
          wkSet(this.__wk, k, v);
          return v;
        },
      };
      def(P, 'getOrInsert', up.getOrInsert);
      def(P, 'getOrInsertComputed', up.getOrInsertComputed);
    } else {
      def(P, 'add', wkFast('ws_add', function add(k) { need(this); if (!canBeHeldWeakly(k)) throw new TypeError(bad); wkSet(this.__wk, k, true); return this; }));
    }
    def(P, 'has', wkFast(isMap ? 'wm_has' : 'ws_has', function has(k) { need(this); return wkHas(this.__wk, k); }));
    def(P, 'delete', wkFast(isMap ? 'wm_del' : 'ws_del', function (k) { need(this); return wkDel(this.__wk, k); }));
    def(P, Symbol.toStringTag, name);
    return C;
  }
  WeakMap = weakCollection('WeakMap', true);
  WeakSet = weakCollection('WeakSet', false);
  WeakRef = function WeakRef(target) {
    if (new.target === undefined && !(this instanceof WeakRef)) throw new TypeError("Constructor WeakRef requires 'new'");
    if (!canBeHeldWeakly(target)) throw new TypeError('WeakRef: invalid target');
    def(this, '@@wrtarget', wrNew(target));
  };
  def(WeakRef.prototype, 'deref', function deref() {
    if (!weakBrand(this, 'WeakRef')) throw new TypeError('Method WeakRef.prototype.deref called on incompatible receiver ' + String(this));
    return wrDeref(this['@@wrtarget']);
  });
  def(WeakRef.prototype, 'constructor', WeakRef);
  def(WeakRef.prototype, Symbol.toStringTag, 'WeakRef');
  FinalizationRegistry = function FinalizationRegistry(cleanup) {
    if (new.target === undefined && !(this instanceof FinalizationRegistry)) throw new TypeError("Constructor FinalizationRegistry requires 'new'");
    if (typeof cleanup !== 'function') throw new TypeError('FinalizationRegistry: cleanup must be callable');
    wkSet(frTok, this, []);
  };
  // the unregister tokens of each registry (a cleanup callback is never called); kept in the registry's weak table, no own property
  var frTok = wkNew();
  function frNeed(o, m) { if (o === null || typeof o !== 'object' || !wkHas(frTok, o)) throw new TypeError('Method FinalizationRegistry.prototype.' + m + ' called on incompatible receiver ' + String(o)); }
  def(FinalizationRegistry.prototype, 'register', function register(target, heldValue, unregisterToken) {
    frNeed(this, 'register');
    if (!canBeHeldWeakly(target)) throw new TypeError('FinalizationRegistry.prototype.register: invalid target');
    if (Object.is(target, heldValue)) throw new TypeError('FinalizationRegistry.prototype.register: target and holdings must not be same');
    if (!canBeHeldWeakly(unregisterToken)) {
      if (unregisterToken !== undefined) throw new TypeError('FinalizationRegistry.prototype.register: invalid unregister token');
    } else wkGet(frTok, this).push(unregisterToken);
  });
  def(FinalizationRegistry.prototype, 'unregister', function unregister(unregisterToken) {
    frNeed(this, 'unregister');
    if (!canBeHeldWeakly(unregisterToken)) throw new TypeError('Invalid unregisterToken (' + String(unregisterToken) + ')');
    var cells = wkGet(frTok, this), n = cells.length;
    for (var i = cells.length - 1; i >= 0; i--) if (cells[i] === unregisterToken) cells.splice(i, 1);
    return cells.length !== n;
  });
  def(FinalizationRegistry.prototype, 'constructor', FinalizationRegistry);
  def(FinalizationRegistry.prototype, Symbol.toStringTag, 'FinalizationRegistry');

  // ----- iterators over arrays / strings, matchAll, normalize, misc numeric helpers -----
  var IterProto = {};
  def(IterProto, Symbol.iterator, function () { 'use strict'; return this; });
  // One prototype per iterator kind (%ArrayIteratorPrototype% and friends): a shared `next` reads the
  // state kept on each iterator under the internal '@@it' key.
  var iterProtos = {}, hasOwnIt = Object.prototype.hasOwnProperty;
  function iterProto(tag) {
    if (iterProtos[tag]) return iterProtos[tag];
    var p = Object.create(IterProto);
    def(p, 'next', function next() {
      var s = this !== null && this !== undefined && hasOwnIt.call(this, '@@it') ? this['@@it'] : undefined;
      if (!s) throw new TypeError('Method ' + tag + '.prototype.next called on incompatible receiver ' + String(this));
      if (s.live !== undefined) {
        // an array iterator: reads the live array on each step; `live` becomes null once it is done
        var o = s.live;
        if (o !== null && __thaw_ta_oob(o)) throw new TypeError('Cannot perform %ArrayIteratorPrototype%.next on a detached or out-of-bounds typed array');
        if (o === null || s.i >= o.length) { s.live = null; return { value: undefined, done: true }; }
        var i = s.i++;
        return { value: s.kind === 'keys' ? i : s.kind === 'values' ? o[i] : [i, o[i]], done: false };
      }
      return s.i < s.items.length ? { value: s.items[s.i++], done: false } : { value: undefined, done: true };
    });
    Object.defineProperty(p, Symbol.toStringTag, { value: tag, configurable: true });
    iterProtos[tag] = p;
    return p;
  }
  def(globalThis, '__thaw_array_iterator_proto', iterProto('Array Iterator'));
  function makeIter(items, tag) {
    var it = Object.create(iterProto(tag));
    Object.defineProperty(it, '@@it', { value: { items: items, i: 0 } });
    return it;
  }
  function arrayIter(o, kind) {
    var it = Object.create(iterProto('Array Iterator'));
    Object.defineProperty(it, '@@it', { value: { live: o, kind: kind, i: 0 } });
    return it;
  }
  function liveArray(self, name) {
    if (self === null || self === undefined) throw new TypeError('Array.prototype.' + name + ' called on null or undefined');
    return Object(self);
  }
  def(AP, 'entries', function entries() { 'use strict'; return arrayIter(liveArray(this, 'entries'), 'entries'); });
  def(AP, 'keys', function keys() { 'use strict'; return arrayIter(liveArray(this, 'keys'), 'keys'); });
  def(AP, 'values', function values() { 'use strict'; return arrayIter(liveArray(this, 'values'), 'values'); });
  def(AP, Symbol.iterator, AP.values);
  var origValues = AP.values, origNext = iterProto('Array Iterator').next;
  // whether an array may be read directly: its iteration protocol is unmodified (collections.rs array_iter_intact)
  // the originals, for the native fast check (collections.rs array_iter_intact)
  def(globalThis, '__thaw_array_iter_orig', [origValues, origNext, iterProto('Array Iterator')]);
  def(globalThis, '__thaw_array_iter_intact', function () {
    return AP[Symbol.iterator] === origValues && iterProto('Array Iterator').next === origNext;
  });
  // (in this file, after @@iterator: own symbol keys list in V8's order)
  var unscopables = Object.create(null);
  var unscopableNames = ['at', 'copyWithin', 'entries', 'fill', 'find', 'findIndex', 'findLast', 'findLastIndex', 'flat', 'flatMap', 'includes', 'keys', 'toReversed', 'toSorted', 'toSpliced', 'values'];
  for (var u = 0; u < unscopableNames.length; u++) unscopables[unscopableNames[u]] = true;
  Object.defineProperty(AP, Symbol.unscopables, { value: unscopables, writable: false, enumerable: false, configurable: true });
  def(SP, Symbol.iterator, function () { 'use strict'; var str = thisStr(this, '[Symbol.iterator]'), cps = [];
    // code points by index, not Array.from: that would re-enter a user-defined String.prototype[Symbol.iterator]
    for (var i = 0; i < str.length; i++) {
      var c = str.charCodeAt(i), d;
      if (c >= 0xD800 && c < 0xDC00 && i + 1 < str.length && (d = str.charCodeAt(i + 1)) >= 0xDC00 && d < 0xE000) { cps.push(str.slice(i, i + 2)); i++; }
      else cps.push(str[i]);
    }
    return makeIter(cps, 'String Iterator'); });
  Object.defineProperty(Object.prototype, '__proto__', {
    get: function () { 'use strict'; return Object.getPrototypeOf(this); },
    set: function (p) {
      'use strict';
      if (this === undefined || this === null) throw new TypeError('Object.prototype.__proto__ called on null or undefined');
      // a non-object value, or a primitive receiver, is ignored
      if (p !== null && typeof p !== 'object' && typeof p !== 'function') return;
      if (typeof this !== 'object' && typeof this !== 'function') return;
      Object.setPrototypeOf(this, p);
    },
    enumerable: false, configurable: true
  });
  def(Map.prototype, Symbol.iterator, Map.prototype.entries);
  def(Set.prototype, Symbol.iterator, Set.prototype.values);
  def(Map.prototype, Symbol.toStringTag, 'Map');
  def(Set.prototype, Symbol.toStringTag, 'Set');
  def(AP, 'copyWithin', function (target, start, end) {
    'use strict';
    var o = arrThis(this, 'copyWithin');
    // ToLength(Symbol) throws; thaw's arithmetic on a Symbol does not yet, so this step is explicit
    if (typeof o.length === 'symbol') throw new TypeError('Cannot convert a Symbol value to a number');
    var len = arrLen(o);
    function rel(v, dflt) { if (v === undefined) return dflt; var n = +v; n = n !== n ? 0 : Math.trunc(n); return n < 0 ? Math.max(len + n, 0) : Math.min(n, len); }
    var to = rel(target, 0), from = rel(start, 0), fin = rel(end, len);
    var count = Math.min(fin - from, len - to), copy = [], has = [];
    if (Array.isArray(o)) Array.prototype.slice.call(o, 0, 0); // refuses a sparse tail (`sparse_unsupported`)
    if (count > 0 && Array.isArray(o) && Object.isFrozen(o)) throw new TypeError("Cannot assign to read only property '" + (from < to && to < from + count ? to + count - 1 : to) + "' of object '[object Array]'");
    // the source's presence is read before any write (HasProperty); a hole deletes the target, it does not copy undefined
    for (var k = 0; k < count; k++) { has[k] = (from + k) in o; copy[k] = o[from + k]; }
    for (var i = 0; i < count; i++) {
      if (has[i]) o[to + i] = copy[i];
      else if (!delete o[to + i]) throw new TypeError("Cannot delete property '" + (to + i) + "' of [object Array]");
    }
    return o;
  });
  // RegExp.prototype[Symbol.match / replace / matchAll]: the spec algorithms over RegExpExec, so a user `exec`,
  // `flags`, `lastIndex` or species constructor is honoured. A pristine RegExp instance takes the native String
  // implementation (captured here so a user override of String.prototype.x cannot change them; those natives never
  // dispatch to a Symbol method, so no loop).
  var RXP = RegExp.prototype, spMatch = SP.match, spSearch = SP.search, spSplit = SP.split, spReplace = SP.replace;
  var origExec = RXP.exec, srcGet = Object.getOwnPropertyDescriptor(RXP, 'source').get;
  var hasOwn = Object.prototype.hasOwnProperty, gpo = Object.getPrototypeOf, gopn = Object.getOwnPropertyNames, gops = Object.getOwnPropertySymbols, gopd = Object.getOwnPropertyDescriptor;
  var sIdx = SP.indexOf, sSlice = SP.slice, sCPA = SP.codePointAt;
  function has(str, c) { return sIdx.call(str, c) >= 0; }
  function isObj(v) { return (typeof v === 'object' && v !== null) || typeof v === 'function'; }
  // an instance's only own key is `lastIndex`; any other (exec, flags, global, ...) means a user override
  function pristine(rx) {
    if (gpo(rx) !== RXP || RXP.exec !== origExec) return false;
    var names = gopn(rx);
    if (names.length > 1 || gops(rx).length > 0) return false;
    var d = gopd(rx, 'lastIndex');
    return !!d && d.writable;
  }
  function isRX(v) {
    if (!isObj(v) || v === RXP) return false;
    try { srcGet.call(v); return true; } catch (e) { return false; }
  }
  function toLength(v) {
    var n = +v;
    n = n !== n ? 0 : Math.trunc(n);
    return n <= 0 ? 0 : Math.min(n, 9007199254740991);
  }
  function setLI(rx, v) { if (!Reflect.set(rx, 'lastIndex', v)) throw new TypeError('Cannot assign to read only property \'lastIndex\' of object'); }
  function advance(S, i, unicode) {
    if (!unicode || i + 1 >= S.length) return i + 1;
    return i + (sCPA.call(S, i) > 0xFFFF ? 2 : 1);
  }
  function needObj(v, what) {
    if (!isObj(v)) throw new TypeError('RegExp.prototype.' + what + ' called on incompatible receiver');
    return v;
  }
  function regExpExec(R, S) {
    var exec = R.exec;
    if (typeof exec === 'function') {
      var r = exec.call(R, S);
      if (r !== null && !isObj(r)) throw new TypeError('object null or function expected from exec');
      return r;
    }
    if (!isRX(R)) throw new TypeError('RegExp.prototype.exec called on incompatible receiver');
    return origExec.call(R, S);
  }
  def(RXP, Symbol.match, function (string) {
    'use strict';
    var rx = needObj(this, '@@match');
    if (pristine(rx)) return spMatch.call(`${string}`, rx);
    var S = `${string}`, flags = `${rx.flags}`;
    if (!has(flags, 'g')) return regExpExec(rx, S);
    var fullUnicode = has(flags, 'u') || has(flags, 'v');
    setLI(rx, 0);
    var A = [], n = 0;
    for (;;) {
      var result = regExpExec(rx, S);
      if (result === null) return n === 0 ? null : A;
      var m = `${result[0]}`;
      A[n++] = m;
      if (m === '') setLI(rx, advance(S, toLength(rx.lastIndex), fullUnicode));
    }
  });
  function getSub(matched, str, position, captures, named, tpl) {
    var m = captures.length, out = '', i = 0, len = tpl.length;
    while (i < len) {
      var c = tpl[i];
      if (c !== '$' || i + 1 >= len) { out += c; i++; continue; }
      var d = tpl[i + 1];
      if (d === '$') { out += '$'; i += 2; }
      else if (d === '&') { out += matched; i += 2; }
      else if (d === '`') { out += sSlice.call(str, 0, position); i += 2; }
      else if (d === "'") { var tail = position + matched.length; out += tail < str.length ? sSlice.call(str, tail) : ''; i += 2; }
      else if (d >= '0' && d <= '9') {
        var digits = 1, idx = +d;
        if (i + 2 < len && tpl[i + 2] >= '0' && tpl[i + 2] <= '9') {
          var two = +(d + tpl[i + 2]);
          if (two >= 1 && two <= m) { idx = two; digits = 2; }
        }
        if (idx >= 1 && idx <= m) { if (captures[idx - 1] !== undefined) out += captures[idx - 1]; i += 1 + digits; }
        else { out += '$'; i++; }
      }
      else if (d === '<') {
        var gt = named === undefined ? -1 : sIdx.call(tpl, '>', i + 2);
        if (gt < 0) { out += '$'; i++; }
        else { var cv = named[sSlice.call(tpl, i + 2, gt)]; if (cv !== undefined) out += `${cv}`; i = gt + 1; }
      }
      else { out += '$'; i++; }
    }
    return out;
  }
  def(RXP, Symbol.replace, function (string, replaceValue) {
    'use strict';
    var rx = needObj(this, '@@replace');
    if (pristine(rx)) return spReplace.call(`${string}`, rx, replaceValue);
    var S = `${string}`, lengthS = S.length, functional = typeof replaceValue === 'function';
    if (!functional) replaceValue = `${replaceValue}`;
    var flags = `${rx.flags}`, global = has(flags, 'g'), fullUnicode = false;
    if (global) { fullUnicode = has(flags, 'u') || has(flags, 'v'); setLI(rx, 0); }
    var results = [];
    for (;;) {
      var result = regExpExec(rx, S);
      if (result === null) break;
      results.push(result);
      if (!global) break;
      if (`${result[0]}` === '') setLI(rx, advance(S, toLength(rx.lastIndex), fullUnicode));
    }
    var acc = '', next = 0;
    for (var r = 0; r < results.length; r++) {
      var res = results[r], nCaps = Math.max(toLength(res.length) - 1, 0), matched = `${res[0]}`;
      var position = +res.index;
      position = position !== position ? 0 : Math.trunc(position);
      position = Math.max(Math.min(position, lengthS), 0);
      var caps = [];
      for (var n = 1; n <= nCaps; n++) { var cap = res[n]; if (cap !== undefined) cap = `${cap}`; caps.push(cap); }
      var named = res.groups, replacement;
      if (functional) {
        var args = [matched].concat(caps, [position, S]);
        if (named !== undefined) args.push(named);
        replacement = `${replaceValue.apply(undefined, args)}`;
      } else {
        if (named !== undefined) { if (named === null) throw new TypeError('Cannot convert undefined or null to object'); named = Object(named); }
        replacement = getSub(matched, S, position, caps, named, replaceValue);
      }
      if (position >= next) { acc += sSlice.call(S, next, position) + replacement; next = position + matched.length; }
    }
    return next >= lengthS ? acc : acc + sSlice.call(S, next);
  });
  var IterProto = gpo(gpo([][Symbol.iterator]()));
  var RSIProto = Object.create(IterProto);
  var rsiState = new WeakMap();
  def(RSIProto, 'next', function next() {
    var st = rsiState.get(this);
    if (!st) throw new TypeError('next method called on incompatible receiver');
    if (st.done) return { value: undefined, done: true };
    var match = regExpExec(st.R, st.S);
    if (match === null) { st.done = true; return { value: undefined, done: true }; }
    if (!st.global) { st.done = true; return { value: match, done: false }; }
    if (`${match[0]}` === '') setLI(st.R, advance(st.S, toLength(st.R.lastIndex), st.unicode));
    return { value: match, done: false };
  });
  Object.defineProperty(RSIProto, Symbol.toStringTag, { value: 'RegExp String Iterator', configurable: true });
  def(RXP, Symbol.matchAll, function (string) {
    'use strict';
    var R = needObj(this, '@@matchAll'), S = `${string}`;
    var C = R.constructor, sp = RegExp;
    if (C !== undefined) {
      if (!isObj(C)) throw new TypeError('object.constructor is not an object');
      var sc = C[Symbol.species];
      if (sc !== undefined && sc !== null) { if (typeof sc !== 'function') throw new TypeError('object.constructor[Symbol.species] is not a constructor'); sp = sc; }
    }
    var flags = `${R.flags}`, matcher = new sp(R, flags);
    setLI(matcher, toLength(R.lastIndex));
    var it = Object.create(RSIProto);
    rsiState.set(it, { R: matcher, S: S, global: has(flags, 'g'), unicode: has(flags, 'u') || has(flags, 'v'), done: false });
    return it;
  });
  def(SP, 'matchAll', function (re) {
    'use strict';
    if (this === undefined || this === null) throw new TypeError('String.prototype.matchAll called on null or undefined');
    if (isObj(re)) {
      var mm = re[Symbol.match], isRe = mm !== undefined ? !!mm : isRX(re);
      if (isRe) {
        var fl = re.flags;
        if (fl === undefined || fl === null) throw new TypeError('String.prototype.matchAll called with a non-global RegExp argument');
        if (!has(`${fl}`, 'g')) throw new TypeError('String.prototype.matchAll called with a non-global RegExp argument');
      }
      var matcher = re[Symbol.matchAll];
      if (matcher !== undefined && matcher !== null) {
        if (typeof matcher !== 'function') throw new TypeError('RegExp.prototype[Symbol.matchAll] is not a function');
        return matcher.call(re, this);
      }
    }
    var S = `${this}`, rx = new RegExp(re, 'g');
    return rx[Symbol.matchAll](S);
  });
  // RegExp.prototype[@@search] / [@@split]: the spec algorithms over RegExpExec (user exec, flags, species honoured);
  // a pristine instance keeps the native String implementation.
  def(RXP, Symbol.search, function (string) {
    'use strict';
    var rx = needObj(this, '@@search');
    if (pristine(rx)) return spSearch.call(`${string}`, rx);
    var S = `${string}`, prev = rx.lastIndex;
    if (!Object.is(prev, 0)) setLI(rx, 0);
    var result = regExpExec(rx, S);
    var cur = rx.lastIndex;
    if (!Object.is(cur, prev)) setLI(rx, prev);
    return result === null ? -1 : result.index;
  });
  def(RXP, Symbol.split, function (string, limit) {
    'use strict';
    var rx = needObj(this, '@@split');
    if (pristine(rx)) return spSplit.call(`${string}`, rx, limit);
    var S = `${string}`;
    var C = rx.constructor, Ctor = RegExp;
    if (C !== undefined) {
      if (!isObj(C)) throw new TypeError('object.constructor is not an object');
      var sp = C[Symbol.species];
      if (sp !== undefined && sp !== null) {
        if (typeof sp !== 'function') throw new TypeError('object.constructor[Symbol.species] is not a constructor');
        Ctor = sp;
      }
    }
    var flags = `${rx.flags}`, unicode = has(flags, 'u') || has(flags, 'v');
    var splitter = new Ctor(rx, has(flags, 'y') ? flags : flags + 'y');
    var A = [], lim = limit === undefined ? 4294967295 : limit >>> 0;
    if (lim === 0) return A;
    var size = S.length;
    if (size === 0) {
      if (regExpExec(splitter, S) !== null) return A;
      A.push(S);
      return A;
    }
    var p = 0, q = 0;
    while (q < size) {
      setLI(splitter, q);
      var z = regExpExec(splitter, S);
      if (z === null) { q = advance(S, q, unicode); continue; }
      var e = Math.min(toLength(splitter.lastIndex), size);
      if (e === p) { q = advance(S, q, unicode); continue; }
      A.push(sSlice.call(S, p, q));
      if (A.length === lim) return A;
      p = e;
      var caps = Math.max(toLength(z.length) - 1, 0);
      for (var i = 1; i <= caps; i++) {
        A.push(z[i]);
        if (A.length === lim) return A;
      }
      q = p;
    }
    A.push(sSlice.call(S, p, size));
    return A;
  });
  var NP = Number.prototype;
  def(NP, 'toPrecision', function (p) {
    var x = Number.prototype.valueOf.call(this);
    if (p === undefined) return String(x);
    p = +p; p = p !== p ? 0 : Math.trunc(p);
    if (!isFinite(x)) return String(x);
    if (p < 1 || p > 100) throw new RangeError('toPrecision() argument must be between 1 and 100');
    if (x === 0) return p > 1 ? '0.' + '0'.repeat(p - 1) : '0';
    var m = /^(-?)(\d)(?:\.(\d+))?e([+-]\d+)$/.exec(x.toExponential(p - 1));
    var e = +m[4], digits = m[2] + (m[3] || '');
    if (e < -6 || e >= p) return m[1] + m[2] + (m[3] ? '.' + m[3] : '') + 'e' + (e < 0 ? '-' : '+') + Math.abs(e);
    if (e >= 0) return m[1] + digits.slice(0, e + 1) + (p > e + 1 ? '.' + digits.slice(e + 1) : '');
    return m[1] + '0.' + '0'.repeat(-e - 1) + digits;
  });
  def(Math, 'fround', function (x) { return new Float32Array([x])[0]; });
  def(Math, 'f16round', function f16round(x) { return new Float16Array([x])[0]; });
  def(Map, 'groupBy', function (items, f) {
    if (items === undefined || items === null) throw new TypeError('Map.groupBy called on non-iterable');
    if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function');
    var out = new Map(), i = 0;
    for (var x of items) { var k = f(x, i++); if (out.has(k)) out.get(k).push(x); else out.set(k, [x]); }
    return out;
  });
})();
"#;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hint {
    Default,
    Number,
    String,
}

impl crate::Interp {
    /// ToPrimitive: `Symbol.toPrimitive`, then `valueOf` / `toString` in hint order.
    pub(crate) fn primitive_of(&mut self, v: &crate::Value, hint: Hint) -> crate::R<crate::Value> {
        use crate::{find_in_chain, Ctl, Value};
        let Value::Object(o) = v else {
            return Ok(v.clone());
        };
        let key = match self.rt.to_prim_key.clone() {
            Some(k) => k,
            None => {
                let sym = self
                    .lookup(&self.global.clone(), "Symbol")
                    .unwrap_or(Value::Undefined);
                let tp = self.get(&sym, "toPrimitive")?;
                let k = self.key_of(&tp);
                self.rt.to_prim_key = Some(k.clone());
                k
            }
        };
        // A symbol is a primitive here (a Symbol object, not a wrapper), so `Symbol.prototype[@@toPrimitive]`
        // never applies to it: String(sym) and friends take `toString`, as before that method existed.
        let is_symbol = matches!(&*o.kind.borrow(), crate::Kind::Symbol { .. });
        // [[Get]] (not a chain lookup): Proxy `get` traps and accessors see the lookup.
        let f = if is_symbol {
            crate::Value::Undefined
        } else {
            self.get(v, &key)?
        };
        if f.is_callable() {
            let h = match hint {
                Hint::Default => "default",
                Hint::Number => "number",
                Hint::String => "string",
            };
            let r = self.call(&f, v, &[Value::str(h)])?;
            if !matches!(r, Value::Object(_)) || crate::is_symbol_object(&r) {
                return Ok(r);
            }
            return self.throw_error("TypeError", "Cannot convert object to primitive value");
        }
        if !matches!(f, Value::Undefined | Value::Null) {
            return self.throw_error("TypeError", "Cannot convert object to primitive value");
        }
        // a Date prefers its string form unless a number is asked for explicitly
        let is_date = find_in_chain(o, "__time").is_some();
        let string_first = hint == Hint::String || (hint == Hint::Default && is_date);
        let order = if string_first {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        for name in order {
            let f = self.get(v, name)?;
            if f.is_callable() {
                match self.call(&f, v, &[]) {
                    Ok(r) if !matches!(r, Value::Object(_)) || crate::is_symbol_object(&r) => {
                        return Ok(r)
                    }
                    Ok(_) => {}
                    Err(e @ Ctl::Throw(_)) => return Err(e),
                    Err(e) => return Err(e),
                }
            }
        }
        self.throw_error("TypeError", "Cannot convert object to primitive value")
    }
}

/// Globals that need the typed arrays, Buffer and URL installed first (run after them).
pub(crate) const EXTRAS_LATE: &str = r#"
(function () {
  function def(o, name, f) {
    Object.defineProperty(o, name, { value: f, writable: true, enumerable: false, configurable: true });
  }
  var protoFrom = __thaw_proto_from;
  // ----- DataView -----
  function DataView(buffer, byteOffset, byteLength) {
    if (new.target === undefined) throw new TypeError("Constructor DataView requires 'new'");
    if (!(buffer instanceof ArrayBuffer || buffer instanceof SharedArrayBuffer)) throw new TypeError('First argument to DataView constructor must be an ArrayBuffer');
    var off = toIndex(byteOffset), total = buffer.byteLength;
    if (off < 0 || off > total) throw new RangeError('Start offset ' + off + ' is outside the bounds of the buffer');
    var len = byteLength === undefined ? total - off : toIndex(byteLength);
    if (len < 0 || off + len > total) throw new RangeError('Invalid DataView length ' + len);
    if (buffer instanceof ArrayBuffer && detGet.call(buffer)) throw new TypeError('Cannot perform DataView constructor on a detached ArrayBuffer');
    // GetPrototypeFromConstructor comes after the argument checks (the engine leaves it to us, see `@@lateproto`)
    if (new.target !== DataView) {
      Object.setPrototypeOf(this, protoFrom(new.target, DataView));
      if (buffer instanceof ArrayBuffer && detGet.call(buffer)) throw new TypeError('Cannot perform DataView constructor on a detached ArrayBuffer');
    }
    // no length on a resizable buffer: the view tracks the buffer's end (spec: length-tracking)
    var track = byteLength === undefined && buffer instanceof ArrayBuffer && resizableGet.call(buffer);
    def(this, '__buf', buffer);
    def(this, '__off', off);
    def(this, '__len', len);
    def(this, '__track', track);
    def(this, '__bytes', track ? new Uint8Array(buffer, off) : new Uint8Array(buffer, off, len));
  }
  // The current length: the buffer's tail for a length-tracking view, else the fixed one.
  function dvLen(dv) { return dv.__track ? dv.__buf.byteLength - dv.__off : dv.__len; }
  // Detached or out of bounds (a fixed window that no longer fits, or an offset past a shrunk end): TypeError.
  // `oobWhat` is the name V8 gives an out-of-bounds (not detached) view: a setter reports its getter's name there.
  // (the getters byteLength / byteOffset report 0 for such a view instead of throwing: ES2026, test262 DataView/prototype/byte*)
  function dvOob(dv) {
    var b = dv.__buf;
    if (!(b instanceof ArrayBuffer)) return false;
    return detGet.call(b) || dv.__off > b.byteLength || (!dv.__track && dv.__off + dv.__len > b.byteLength);
  }
  function dvLive(dv, what, oobWhat) {
    var b = dv.__buf;
    if (!(b instanceof ArrayBuffer)) return;
    if (detGet.call(b)) throw new TypeError('Cannot perform ' + what + ' on a detached ArrayBuffer');
    if (dv.__off > b.byteLength || (!dv.__track && dv.__off + dv.__len > b.byteLength)) throw new TypeError('Cannot perform ' + (oobWhat || what) + ' on a detached ArrayBuffer');
  }
  Object.defineProperty(DataView.prototype, 'buffer', { enumerable: false, configurable: true, get: function () { if (!Object.prototype.hasOwnProperty.call(this, '__buf')) throw new TypeError('Method get DataView.prototype.buffer called on incompatible receiver'); return this.__buf; } });
  Object.defineProperty(DataView.prototype, 'byteLength', { enumerable: false, configurable: true, get: function () { dvBrand(this, 'get DataView.prototype.byteLength'); return dvOob(this) ? 0 : dvLen(this); } });
  Object.defineProperty(DataView.prototype, 'byteOffset', { enumerable: false, configurable: true, get: function () { dvBrand(this, 'get DataView.prototype.byteOffset'); return dvOob(this) ? 0 : this.__off; } });
  var detGet = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'detached').get;
  var resizableGet = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'resizable').get;
  var scratch = new Uint8Array(8);
  var kinds = {
    Int8: [1, Int8Array], Uint8: [1, Uint8Array], Int16: [2, Int16Array], Uint16: [2, Uint16Array],
    Int32: [4, Int32Array], Uint32: [4, Uint32Array], Float16: [2, Float16Array], Float32: [4, Float32Array], Float64: [8, Float64Array]
  };
  var hasOwn = Object.prototype.hasOwnProperty;
  function dvBrand(dv, what) {
    if (typeof dv !== 'object' || dv === null || !hasOwn.call(dv, '__buf')) throw new TypeError('Method ' + what + ' called on incompatible receiver');
  }
  // ToIndex (RangeError for a negative or too large integer), before any detach / bounds check
  function toIndex(v) {
    var n = v === undefined ? 0 : +v;
    n = n !== n ? 0 : Math.trunc(n) + 0;
    if (n < 0 || n > 9007199254740991) throw new RangeError('Offset is outside the bounds of the DataView');
    return n;
  }
  function check(dv, index, size) {
    if (index + size > dvLen(dv)) throw new RangeError('Offset is outside the bounds of the DataView');
    return index;
  }
  Object.keys(kinds).forEach(function (name) {
    var size = kinds[name][0], View = kinds[name][1], view = new View(scratch.buffer, 0, 1);
    def(DataView.prototype, 'get' + name, { ['get' + name](index, little) {
      dvBrand(this, 'DataView.prototype.get' + name);
      index = toIndex(index);
      dvLive(this, 'DataView.prototype.get' + name);
      index = check(this, index, size);
      for (var i = 0; i < size; i++) scratch[little ? i : size - 1 - i] = this.__bytes[index + i];
      return view[0];
    } }['get' + name]);
    def(DataView.prototype, 'set' + name, { ['set' + name](index, value, little) {
      dvBrand(this, 'DataView.prototype.set' + name);
      if (__thaw_ta_imm(this.__bytes)) throw new TypeError('Cannot modify an immutable ArrayBuffer');
      index = toIndex(index);
      value = +value;
      dvLive(this, 'DataView.prototype.set' + name, 'DataView.prototype.get' + name);
      index = check(this, index, size);
      view[0] = value;
      for (var i = 0; i < size; i++) this.__bytes[index + i] = scratch[little ? i : size - 1 - i];
    } }['set' + name]);
  });
  ['get', 'set'].forEach(function (p) {
    var f = DataView.prototype[p + 'Float16'];
    Object.defineProperty(f, 'name', { value: p + 'Float16', configurable: true });
    Object.defineProperty(f, 'length', { value: p === 'get' ? 1 : 2, configurable: true });
  });
  [['BigInt64', true], ['BigUint64', false]].forEach(function (k) {
    def(DataView.prototype, 'get' + k[0], { ['get' + k[0]](index, little) {
      dvBrand(this, 'DataView.prototype.get' + k[0]);
      index = toIndex(index);
      dvLive(this, 'DataView.prototype.get' + k[0]);
      index = check(this, index, 8);
      var v = 0n;
      for (var i = 0; i < 8; i++) v = (v << 8n) | BigInt(this.__bytes[index + (little ? 7 - i : i)]);
      return k[1] ? BigInt.asIntN(64, v) : v;
    } }['get' + k[0]]);
    def(DataView.prototype, 'set' + k[0], { ['set' + k[0]](index, value, little) {
      dvBrand(this, 'DataView.prototype.set' + k[0]);
      if (__thaw_ta_imm(this.__bytes)) throw new TypeError('Cannot modify an immutable ArrayBuffer');
      index = toIndex(index);
      var v = BigInt.asUintN(64, BigInt(value));
      dvLive(this, 'DataView.prototype.set' + k[0], 'DataView.prototype.get' + k[0]);
      index = check(this, index, 8);
      for (var i = 7; i >= 0; i--) { this.__bytes[index + (little ? 7 - i : i)] = Number(v & 255n); v >>= 8n; }
    } }['set' + k[0]]);
  });
  def(DataView.prototype, Symbol.toStringTag, 'DataView');
  def(DataView.prototype, 'constructor', DataView);
  Object.defineProperty(DataView, '@@lateproto', { value: true });
  globalThis.DataView = DataView;
  // ArrayBuffer.isView is native (typed arrays only); DataView is a JS class, so widen it here.
  var nativeIsView = ArrayBuffer.isView;
  def(ArrayBuffer, 'isView', function isView(v) { return nativeIsView(v) || v instanceof DataView; });

  // ----- structuredClone (plain data, Map, Set, Date, RegExp, typed arrays, Error; cycles preserved) -----
  // node:worker_threads markAsUntransferable / markAsUncloneable add to these marks (worker_threads.js reads them).
  var untransferableMarks = new WeakSet(), uncloneableMarks = new WeakSet();
  Object.defineProperty(globalThis, '__thaw_clone_marks', {
    value: { untransferable: untransferableMarks, uncloneable: uncloneableMarks }, writable: false, enumerable: false, configurable: false
  });
  // ----- transfer lists: postMessage, Worker and structuredClone share these checks (Node's messages) -----
  var iterableObject = function (v) { return v !== null && typeof v === 'object' && typeof v[Symbol.iterator] === 'function'; };
  var cloneErr = function (msg) {
    if (typeof DOMException === 'function') return new DOMException(msg, 'DataCloneError');
    var e = new Error(msg); e.name = 'DataCloneError'; return e;
  };
  var argErr = function (msg) { var e = new TypeError(msg); e.code = 'ERR_INVALID_ARG_TYPE'; return e; };
  // A MessagePort (messaging.js) is a valid entry too: it moves with its queue and entanglement (transferClone below).
  var isPort = function (v) { return typeof globalThis.__thaw_is_message_port === 'function' && globalThis.__thaw_is_message_port(v); };
  // The validated entries of a list (ArrayBuffers and ports, in list order). The first bad entry throws; nothing is
  // detached here: the caller moves them once its clone has succeeded.
  var transferCheck = function (items) {
    var list = [];
    items.forEach(function (b) {
      if (isPort(b)) {
        // an end is live while it has an in-realm peer or a cross-thread one (messaging.js)
        if (b.__thawClosed || (!b.__thawPeer && b.__thawPeerAddr === null)) throw cloneErr('MessagePort in transfer list is already detached');
        if (list.indexOf(b) >= 0) throw cloneErr('Transfer list contains duplicate MessagePort');
        list.push(b);
        return;
      }
      if (!(b instanceof ArrayBuffer)) throw cloneErr('Found invalid value in transferList.');
      if (untransferableMarks.has(b) || detGet.call(b)) throw cloneErr('Cannot transfer object of unsupported type.');
      if (list.indexOf(b) >= 0) throw cloneErr('Transfer list contains duplicate ArrayBuffer');
      list.push(b);
    });
    return list;
  };
  globalThis.__thaw_transfer_check = transferCheck;
  // postMessage's second argument: a transfer list, or an options object whose `transfer` is one
  globalThis.__thaw_transfer_of = function (arg) {
    if (arg === undefined || arg === null) return [];
    if (iterableObject(arg)) return transferCheck(Array.from(arg));
    if (typeof arg !== 'object') throw argErr('Optional transferList argument must be an iterable');
    if (arg.transfer === undefined) return [];
    if (!iterableObject(arg.transfer)) throw argErr('Optional options.transfer argument must be an iterable');
    return transferCheck(Array.from(arg.transfer));
  };

  // Clones `value` with the validated `moves` (transferCheck). Each buffer's copy is what the clone gets and each port
  // is replaced by a new MessagePort; the sources move only after the whole clone succeeds, so a throwing value
  // leaves them intact. A port in the value that is not in `moves` is refused. Returns { value, ports } (the new ports
  // in list order).
  var transferClone = function (value, moves) {
    var seen = new Map(), handles = [];
    function dataCloneError(msg) { return cloneErr(msg); }
    moves.forEach(function (b) {
      if (isPort(b)) { var handle = new MessagePort(); handles.push(handle); seen.set(b, handle); }
      else seen.set(b, clone(b));
    });
    function clone(v) {
      if (typeof v === 'function' || typeof v === 'symbol') {
        var msg = (typeof v === 'function' ? String(v) : String(v.toString())) + ' could not be cloned.';
        var e;
        if (typeof DOMException === 'function') e = new DOMException(msg, 'DataCloneError');
        else { e = new Error(msg); e.name = 'DataCloneError'; }
        throw e;
      }
      if (typeof v !== 'object' || v === null) return v;
      if (seen.has(v)) return seen.get(v);
      if (isPort(v)) throw cloneErr(v.__thawClosed ? 'Cannot clone object of unsupported type.' : 'Object that needs transfer was found in message but not listed in transferList');
      var out;
      if (__thaw_is_proxy(v)) { var pa = false; try { pa = Array.isArray(v); } catch (e) {} throw dataCloneError((pa ? '[object Array]' : '#<Object>') + ' could not be cloned.'); }
      // brand checks (not instanceof / .constructor): a reset prototype or a getter must neither hide nor be read
      var vb = __thaw_brand(v);
      if (vb === 'WeakMap' || vb === 'WeakSet' || vb === 'WeakRef' || vb === 'Promise') throw dataCloneError((Object.getPrototypeOf(v) === null ? '[object ' + (vb === 'WeakMap' || vb === 'WeakSet' ? vb : 'Object') + ']' : '#<' + vb + '>') + ' could not be cloned.');
      var boxed = v instanceof Number ? Number.prototype.valueOf : v instanceof String ? String.prototype.valueOf : v instanceof Boolean ? Boolean.prototype.valueOf : v instanceof BigInt ? BigInt.prototype.valueOf : null;
      if (boxed) { out = Object(boxed.call(v)); seen.set(v, out); return out; }
      if (Array.isArray(v)) { out = []; seen.set(v, out); for (var i = 0; i < v.length; i++) out[i] = clone(v[i]); return out; }
      if (v instanceof Date) { out = new Date(v.getTime()); seen.set(v, out); return out; }
      if (v instanceof RegExp) { out = new RegExp(v.source, v.flags); seen.set(v, out); return out; }
      if (v instanceof Map) { out = new Map(); seen.set(v, out); v.forEach(function (x, k) { out.set(clone(k), clone(x)); }); return out; }
      if (v instanceof Set) { out = new Set(); seen.set(v, out); v.forEach(function (x) { out.add(clone(x)); }); return out; }
      // a built-in host object (net.BlockList) names its own clone
      var own = v[Symbol.for('thaw.clone')];
      if (typeof own === 'function') { out = own.call(v); seen.set(v, out); return out; }
      if (typeof globalThis.__thaw_blob_clone === 'function') { out = globalThis.__thaw_blob_clone(v); if (out) { seen.set(v, out); return out; } }
      var backing = v instanceof DataView || ArrayBuffer.isView(v) ? v.buffer : v;
      if (backing instanceof ArrayBuffer && detGet.call(backing)) {
        var dce = typeof DOMException === 'function' ? new DOMException('An ArrayBuffer is detached and could not be cloned.', 'DataCloneError') : new Error('An ArrayBuffer is detached and could not be cloned.');
        throw dce;
      }
      // a SharedArrayBuffer clones to the same block (not a copy); a view over one keeps its window on that block
      if (v instanceof SharedArrayBuffer) { out = __thaw_sab_import(__thaw_sab_export(v)); seen.set(v, out); return out; }
      if (v instanceof ArrayBuffer) {
        if (v.resizable) { out = new ArrayBuffer(v.byteLength, { maxByteLength: v.maxByteLength }); new Uint8Array(out).set(new Uint8Array(v)); }
        else out = v.slice(0);
        seen.set(v, out); return out;
      }
      if (v instanceof DataView) { var cb = clone(v.buffer); out = new DataView(cb, v.byteOffset, v.__track ? undefined : v.byteLength); seen.set(v, out); return out; }
      // a typed array clones to the intrinsic type (a Buffer becomes a Uint8Array) over the clone of its whole backing
      // buffer, so views of one buffer keep sharing a single copy; a view over a resizable buffer keeps its tracking
      if (ArrayBuffer.isView(v)) {
        var Ctor = globalThis[vb] || v.constructor;
        var track = v.buffer instanceof ArrayBuffer && v.buffer.resizable && __thaw_ta_track(v);
        out = new Ctor(clone(v.buffer), v.byteOffset, track ? undefined : v.length); seen.set(v, out); return out;
      }
      // an uncloneable object is refused as a plain object or an Error (Node: the Date, Map, Array, RegExp, typed-array,
      // ArrayBuffer and boxed-primitive cases still clone)
      if (v instanceof Error) {
        if (uncloneableMarks.has(v)) throw dataCloneError('Cannot clone object of unsupported type.');
        out = Object.create(Object.getPrototypeOf(v)); seen.set(v, out);
        ['message', 'stack', 'cause'].forEach(function (k) { if (Object.prototype.hasOwnProperty.call(v, k)) def(out, k, clone(v[k])); });
        return out;
      }
      if (uncloneableMarks.has(v)) throw dataCloneError('Cannot clone object of unsupported type.');
      out = {}; seen.set(v, out);
      Object.keys(v).forEach(function (k) { out[k] = clone(v[k]); });
      return out;
    }
    var result = clone(value);
    moves.forEach(function (b) { if (isPort(b)) b.__thawTransferTo(seen.get(b)); else b.transfer(); });
    return { value: result, ports: handles };
  };
  globalThis.__thaw_transfer_clone = transferClone;

  globalThis.structuredClone = function structuredClone(value, options) {
    var moves = [];
    if (options != null && options.transfer !== undefined) {
      if (!iterableObject(options.transfer)) throw argErr("Failed to execute 'structuredClone': transfer in Options can not be converted to sequence.");
      moves = transferCheck(Array.from(options.transfer));
    }
    return transferClone(value, moves).value;
  };

  // ----- util.types (the registry's node:util polyfill reads globalThis.__thaw_util_types) -----
  // Each check is a brand check on the internal class (`__thaw_brand`, builtins.rs), so fakes and other realms
  // answer as in Node. Not representable yet, so always false: isSymbolObject (a boxed Symbol is the symbol
  // itself here), isArgumentsObject (arguments is an Array), isExternal, isModuleNamespaceObject, isKeyObject,
  // isCryptoKey (no KeyObject / CryptoKey in thaw-js), isFloat16Array (no Float16Array).
  var brand = __thaw_brand;
  function one(name) { return function (v) { return brand(v) === name; }; }
  function any(names) { return function (v) { return names.indexOf(brand(v)) !== -1; }; }
  var TYPED = ['Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'Float16Array', 'Float32Array', 'Float64Array', 'BigInt64Array', 'BigUint64Array'];
  var never = function () { return false; };
  var utilTypes = {
    isDate: one('Date'),
    isRegExp: one('RegExp'),
    isMap: one('Map'),
    isSet: one('Set'),
    isWeakMap: one('WeakMap'),
    isWeakSet: one('WeakSet'),
    isPromise: one('Promise'),
    isArrayBuffer: one('ArrayBuffer'),
    isSharedArrayBuffer: one('SharedArrayBuffer'),
    isAnyArrayBuffer: any(['ArrayBuffer', 'SharedArrayBuffer']),
    isArrayBufferView: any(TYPED.concat(['DataView'])),
    isDataView: one('DataView'),
    isTypedArray: any(TYPED),
    isUint8Array: one('Uint8Array'),
    isUint8ClampedArray: one('Uint8ClampedArray'),
    isUint16Array: one('Uint16Array'),
    isUint32Array: one('Uint32Array'),
    isInt8Array: one('Int8Array'),
    isInt16Array: one('Int16Array'),
    isInt32Array: one('Int32Array'),
    isFloat16Array: never,
    isFloat32Array: one('Float32Array'),
    isFloat64Array: one('Float64Array'),
    isBigInt64Array: one('BigInt64Array'),
    isBigUint64Array: one('BigUint64Array'),
    isNativeError: one('Error'),
    isArgumentsObject: never,
    isNumberObject: one('Number'),
    isStringObject: one('String'),
    isBooleanObject: one('Boolean'),
    isBigIntObject: one('BigInt'),
    isSymbolObject: never,
    isBoxedPrimitive: any(['Number', 'String', 'Boolean', 'BigInt']),
    isAsyncFunction: any(['AsyncFunction', 'AsyncGeneratorFunction']),
    isGeneratorFunction: any(['GeneratorFunction', 'AsyncGeneratorFunction']),
    isGeneratorObject: one('Generator'),
    isMapIterator: one('MapIterator'),
    isSetIterator: one('SetIterator'),
    isExternal: never,
    isProxy: function (v) { return __thaw_is_proxy(v); },
    isModuleNamespaceObject: never,
    isKeyObject: never,
    isCryptoKey: never
  };
  // Not enumerable (Node's util.types has no default / __esModule); the registry's util polyfill assigns them again.
  def(utilTypes, 'default', utilTypes);
  def(utilTypes, '__esModule', true);
  def(globalThis, '__thaw_util_types', utilTypes);

  // ----- util.promisify.custom on setTimeout / setImmediate: Node 22 has an enumerable, non-configurable accessor
  // whose getter returns the timers/promises function (setInterval has none). ponytail: the promise forms are a
  // compact copy of node:timers/promises (value, AbortSignal, ref), not the registry's module object. -----
  if (typeof setTimeout === 'function' && typeof setImmediate === 'function') {
    const abortError = signal => { const e = new Error('The operation was aborted'); e.name = 'AbortError'; e.code = 'ABORT_ERR'; e.cause = signal.reason; return e; };
    const timerPromise = (start, stop, value, options) => new Promise((resolve, reject) => {
      const signal = options && options.signal;
      if (signal && signal.aborted) { reject(abortError(signal)); return; }
      const aborted = () => { stop(id); reject(abortError(signal)); };
      const id = start(() => { if (signal) signal.removeEventListener('abort', aborted); resolve(value); });
      if (options && options.ref === false) id.unref();
      if (signal) signal.addEventListener('abort', aborted, { once: true });
    });
    const promisifiedTimeout = (delay, value, options) => timerPromise(f => setTimeout(f, delay), id => clearTimeout(id), value, options);
    const promisifiedImmediate = (value, options) => timerPromise(f => setImmediate(f), id => clearImmediate(id), value, options);
    const promisifyCustom = Symbol.for('nodejs.util.promisify.custom');
    for (const [timer, promised] of [[setTimeout, promisifiedTimeout], [setImmediate, promisifiedImmediate]]) {
      Object.defineProperty(timer, promisifyCustom, { enumerable: true, configurable: false, get: function () { return promised; } });
    }
  }

  // ----- Iterator global and iterator helpers. Iterator.prototype is the IterProto base of the
  // array/String/RegExp iterators (EXTRAS above), the prototype of generator objects and of the
  // native Map/Set iterators (collections.rs). -----
  var ITP = Object.getPrototypeOf(Object.getPrototypeOf([].values()));
  var GENP = Object.getPrototypeOf(Object.getPrototypeOf((function* () {})()));
  function isObj(v) { return v !== null && (typeof v === 'object' || typeof v === 'function'); }
  function Iterator() {
    if (new.target === undefined || new.target === Iterator) throw new TypeError('Abstract class Iterator not directly constructable');
  }
  Iterator.prototype = ITP;
  // Node 22: Iterator.prototype's @@toStringTag and constructor are accessors whose setter ignores the
  // prototype (SetterThatIgnoresPrototypeProperties): assigning on a derived object makes an own property.
  function ignoringProtoAccessor(home, key, value) {
    var pair = {
      get [key]() { return value; },
      set [key](v) {
        'use strict';
        if (!isObj(this)) throw new TypeError('Iterator.prototype setter called on non-object');
        if (this === home) throw new TypeError("Cannot assign to read only property '" + String(key) + "' of object '[object Iterator]'");
        if (Object.getOwnPropertyDescriptor(this, key) === undefined) Object.defineProperty(this, key, { value: v, writable: true, enumerable: true, configurable: true });
        else this[key] = v;
      },
    };
    var d = Object.getOwnPropertyDescriptor(pair, key);
    Object.defineProperty(home, key, { get: d.get, set: d.set, enumerable: false, configurable: true });
  }
  ignoringProtoAccessor(ITP, 'constructor', Iterator);
  ignoringProtoAccessor(ITP, Symbol.toStringTag, 'Iterator');
  Object.setPrototypeOf(GENP, ITP);
  var MapIterP = Object.getPrototypeOf(new Map().keys()), SetIterP = Object.getPrototypeOf(new Set().values());
  [[MapIterP, 'Map Iterator'], [SetIterP, 'Set Iterator']].forEach(function (p) {
    Object.defineProperty(p[0], Symbol.toStringTag, { value: p[1], writable: false, enumerable: false, configurable: true });
    Object.defineProperty(p[0].next, 'length', { value: 0, writable: false, enumerable: false, configurable: true });
    Object.defineProperty(p[0].next, 'name', { value: 'next', writable: false, enumerable: false, configurable: true });
  });
  Object.setPrototypeOf(MapIterP, ITP);
  Object.setPrototypeOf(SetIterP, ITP);
  def(globalThis, 'Iterator', Iterator);
  function requireObj(v, name) {
    if (!isObj(v)) throw new TypeError('Iterator.prototype.' + name + ' called on non-object');
    return v;
  }
  function requireFn(f) {
    if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function');
  }
  function toLimit(limit) {
    var n = Number(limit);
    if (n !== n || (n = Math.trunc(n)) < 0 || (n !== Infinity && n > 9007199254740991)) throw new RangeError(String(limit) + ' is out of range');
    return n;
  }
  // `this` is an object; `validate()` checks the arguments and, when it throws, the receiver is closed
  // (a close error is masked by the validation error) before GetIteratorDirect reads `next`.
  function direct(self, name, validate) {
    var it = requireObj(self, name);
    if (validate) {
      try { validate(); } catch (e) { try { closeIt(it); } catch (_) {} throw e; }
    }
    return it;
  }
  // close after an abrupt completion: the original error wins over a throwing `return`
  function closeQuiet(it) {
    try { closeIt(it); } catch (_) {}
  }
  function closeIt(it) {
    var r = it.return;
    if (r !== undefined && r !== null && !isObj(r.call(it))) throw new TypeError('iterator return() result is not an object');
  }
  function stepOf(it) {
    var next = it.next;
    return function () {
      var r = next.call(it);
      if (!isObj(r)) throw new TypeError('Iterator result ' + String(r) + ' is not an object');
      return r;
    };
  }
  // a lazy helper: `pull()` yields {value, done}; `under` (and `cur()`, the active inner iterator) are closed by return()
  var HelperProto = Object.create(ITP);
  def(HelperProto, Symbol.toStringTag, 'Iterator Helper');
  var hstate = new WeakMap();
  function helperState(h) {
    var st = hstate.get(h);
    if (st === undefined) throw new TypeError('method called on incompatible receiver');
    return st;
  }
  def(HelperProto, 'next', function next() {
    'use strict';
    var st = helperState(this);
    if (st.done) return { value: undefined, done: true };
    if (st.running) throw new TypeError('Generator is already running');
    st.running = st.started = true;
    var r;
    try { r = st.pull(); } catch (e) { st.done = true; throw e; } finally { st.running = false; }
    if (r.done) { st.done = true; return { value: undefined, done: true }; }
    return r;
  });
  def(HelperProto, 'return', function () {
    'use strict';
    var st = helperState(this);
    if (st.running) throw new TypeError('Generator is already running');
    if (!st.done) {
      // a suspended-start generator completes first; a suspended-yield one is "executing" while it closes
      if (st.started) st.running = true; else st.done = true;
      try {
        var c = st.cur && st.cur();
        if (c) {
          // an inner close error wins, but the outer source is still closed (its own error is suppressed)
          try { closeIt(c); } catch (e) { try { closeIt(st.under); } catch (_) {} throw e; }
        }
        closeIt(st.under);
      } finally { st.running = false; st.done = true; }
    }
    return { value: undefined, done: true };
  });
  function helper(under, pull, cur) {
    var h = Object.create(HelperProto);
    hstate.set(h, { under: under, pull: pull, cur: cur, done: false, running: false, started: false });
    return h;
  }
  var DONE = { value: undefined, done: true };
  def(ITP, 'map', function map(fn) {
    'use strict';
    var it = direct(this, 'map', function () { requireFn(fn); });
    var step = stepOf(it), n = 0;
    return helper(it, function () {
      var r = step();
      if (r.done) return DONE;
      var v = r.value;
      try { return { value: fn(v, n++), done: false }; } catch (e) { closeQuiet(it); throw e; }
    });
  });
  def(ITP, 'filter', function filter(fn) {
    'use strict';
    var it = direct(this, 'filter', function () { requireFn(fn); });
    var step = stepOf(it), n = 0;
    return helper(it, function () {
      for (;;) {
        var r = step();
        if (r.done) return DONE;
        var ok, v = r.value;
        try { ok = fn(v, n++); } catch (e) { closeQuiet(it); throw e; }
        if (ok) return { value: r.value, done: false };
      }
    });
  });
  def(ITP, 'take', function take(limit) {
    'use strict';
    var left, it = direct(this, 'take', function () { left = toLimit(limit); }), step = stepOf(it);
    return helper(it, function () {
      if (left <= 0) { closeIt(it); return DONE; }
      left--;
      var r = step();
      return r.done ? DONE : { value: r.value, done: false };
    });
  });
  def(ITP, 'drop', function drop(limit) {
    'use strict';
    var left, it = direct(this, 'drop', function () { left = toLimit(limit); }), step = stepOf(it);
    return helper(it, function () {
      while (left > 0) { left--; if (step().done) return DONE; }
      var r = step();
      return r.done ? DONE : { value: r.value, done: false };
    });
  });
  def(ITP, 'flatMap', function flatMap(fn) {
    'use strict';
    var it = direct(this, 'flatMap', function () { requireFn(fn); });
    var step = stepOf(it), n = 0, inner = null;
    return helper(it, function () {
      for (;;) {
        if (inner) {
          var s;
          try { s = inner.step(); } catch (e) { closeQuiet(it); throw e; }
          if (!s.done) return { value: s.value, done: false };
          inner = null;
        }
        var r = step();
        if (r.done) return DONE;
        var v = r.value;
        try {
          var m = fn(v, n++);
          if (!isObj(m)) throw new TypeError(String(m) + ' is not an object');
          var f = m[Symbol.iterator];
          var src = f === undefined || f === null ? m : f.call(m);
          if (!isObj(src)) throw new TypeError(String(src) + ' is not an object');
          inner = { it: src, step: stepOf(src) };
        } catch (e) { closeQuiet(it); throw e; }
      }
    }, function () { return inner && inner.it; });
  });
  def(ITP, 'reduce', function reduce(fn) {
    'use strict';
    var it = direct(this, 'reduce', function () { requireFn(fn); });
    var step = stepOf(it), acc, c = 0;
    if (arguments.length < 2) {
      var first = step();
      if (first.done) throw new TypeError('Reduce of empty iterator with no initial value');
      acc = first.value; c = 1;
    } else acc = arguments[1];
    for (;;) {
      var r = step();
      if (r.done) return acc;
      var v = r.value;
      try { acc = fn(acc, v, c++); } catch (e) { closeQuiet(it); throw e; }
    }
  });
  def(ITP, 'toArray', function toArray() {
    'use strict';
    var step = stepOf(requireObj(this, 'toArray')), out = [];
    for (;;) {
      var r = step();
      if (r.done) return out;
      out.push(r.value);
    }
  });
  def(ITP, 'forEach', function forEach(fn) {
    'use strict';
    var it = direct(this, 'forEach', function () { requireFn(fn); });
    var step = stepOf(it), n = 0;
    for (;;) {
      var r = step();
      if (r.done) return undefined;
      var v = r.value;
      try { fn(v, n++); } catch (e) { closeQuiet(it); throw e; }
    }
  });
  // some / every / find: stop at the first decisive value and close the iterator
  function search(self, name, fn, decide) {
    var it = direct(self, name, function () { requireFn(fn); });
    var step = stepOf(it), n = 0;
    for (;;) {
      var r = step();
      if (r.done) return decide.none;
      var ok, v = r.value;
      try { ok = fn(v, n++); } catch (e) { closeQuiet(it); throw e; }
      if (!!ok === decide.on) { closeIt(it); return decide.hit(r.value); }
    }
  }
  def(ITP, 'some', function some(fn) {
    'use strict';
    return search(this, 'some', fn, { on: true, none: false, hit: function () { return true; } });
  });
  def(ITP, 'every', function every(fn) {
    'use strict';
    return search(this, 'every', fn, { on: false, none: true, hit: function () { return false; } });
  });
  def(ITP, 'find', function find(fn) {
    'use strict';
    return search(this, 'find', fn, { on: true, none: undefined, hit: function (v) { return v; } });
  });

  // ---- iterator-includes / iterator-join / iterator-chunking (windows, chunks) ----
  var MAX_SAFE = 9007199254740991;
  var meth = {
    includes(value) {
      'use strict';
      var skipped = arguments[1];
      var it = direct(this, 'includes', function () {
        if (skipped === undefined) { skipped = 0; return; }
        if (typeof skipped !== 'number' || skipped !== skipped) throw new TypeError('skippedElements must be an integral Number');
        if (skipped === Infinity) return;
        if (skipped === -Infinity) throw new RangeError('skippedElements must not be negative');
        if (Math.trunc(skipped) !== skipped) throw new TypeError('skippedElements must be an integral Number');
        if (skipped < 0 || skipped > MAX_SAFE) throw new RangeError('skippedElements is out of range');
      });
      var step = stepOf(it);
      while (skipped > 0) { if (step().done) return false; skipped--; }
      for (;;) {
        var r = step();
        if (r.done) return false;
        var v = r.value;
        if (v === value || (v !== v && value !== value)) { closeIt(it); return true; }
      }
    },
    join(separator) {
      'use strict';
      var sep;
      var it = direct(this, 'join', function () { sep = separator === undefined ? ',' : `${separator}`; });
      var step = stepOf(it), out = '', first = true;
      for (;;) {
        var r = step();
        if (r.done) return out;
        var part = '', v = r.value;
        if (v !== undefined && v !== null) {
          try { part = `${v}`; } catch (e) { closeQuiet(it); throw e; }
        }
        out = first ? part : out + sep + part;
        first = false;
      }
    },
    chunks(chunkSize) {
      'use strict';
      var size = sizeArg(this, 'chunks', chunkSize, 'chunkSize');
      var it = size.it, n = size.n, step = stepOf(it), ended = false;
      return helper(it, function () {
        if (ended) return DONE;
        var buf = [];
        while (buf.length < n) {
          var r = step();
          if (r.done) { ended = true; break; }
          buf.push(r.value);
        }
        return buf.length === 0 ? DONE : { value: buf, done: false };
      });
    },
    windows(windowSize) {
      'use strict';
      var mode = arguments[1], partial = false;
      var size = sizeArg(this, 'windows', windowSize, 'windowSize', function () {
        if (mode === undefined || mode === 'only-full') return;
        if (mode === 'allow-partial') { partial = true; return; }
        throw new TypeError('undersized must be "only-full" or "allow-partial"');
      });
      var it = size.it, n = size.n, step = stepOf(it), buf = [], ended = false;
      return helper(it, function () {
        if (ended) return DONE;
        for (;;) {
          var r = step();
          if (r.done) {
            ended = true;
            if (partial && buf.length > 0 && buf.length < n) return { value: buf.slice(), done: false };
            return DONE;
          }
          buf.push(r.value);
          if (buf.length > n) buf.shift();
          if (buf.length === n) return { value: buf.slice(), done: false };
        }
      });
    },
  };
  function sizeArg(self, name, v, label, extra) {
    var n;
    var it = direct(self, name, function () {
      if (typeof v !== 'number' || v !== v || v === Infinity || v === -Infinity || Math.trunc(v) !== v) {
        throw new TypeError(label + ' must be an integral Number');
      }
      if (v < 1 || v > 4294967295) throw new RangeError(label + ' must be between 1 and 2^32 - 1');
      n = v;
      if (extra) extra();
    });
    return { it: it, n: n };
  }
  def(ITP, 'includes', meth.includes);
  def(ITP, 'join', meth.join);
  def(ITP, 'chunks', meth.chunks);
  def(ITP, 'windows', meth.windows);
  // %WrapForValidIteratorPrototype%: one shared prototype, the wrapped record lives in a WeakMap
  var wraps = new WeakMap();
  var WrapProto = Object.create(ITP);
  def(WrapProto, 'next', function next() {
    'use strict';
    var rec = wraps.get(this);
    if (rec === undefined) throw new TypeError('next method called on incompatible receiver');
    return rec.next.call(rec.it);
  });
  def(WrapProto, 'return', function () {
    'use strict';
    var rec = wraps.get(this);
    if (rec === undefined) throw new TypeError('return method called on incompatible receiver');
    var r = rec.it.return;
    return r === undefined || r === null ? { value: undefined, done: true } : r.call(rec.it);
  });
  def(Iterator, 'from', function from(o) {
    'use strict';
    var it;
    if (typeof o === 'string' || isObj(o)) {
      var m = o[Symbol.iterator];
      it = m === undefined || m === null ? o : m.call(o);
    }
    if (!isObj(it)) throw new TypeError(String(o) + ' is not an object');
    var nx = it.next;
    if (ITP.isPrototypeOf(it)) return it;
    var w = Object.create(WrapProto);
    wraps.set(w, { it: it, next: nx });
    return w;
  });

  // ---- Iterator.prototype[Symbol.dispose] ----
  if (Symbol.dispose) {
    def(ITP, Symbol.dispose, {
      [Symbol.dispose]() {
        'use strict';
        var r = this.return;
        if (r !== undefined && r !== null) r.call(this);
      },
    }[Symbol.dispose]);
  }
  // ---- %AsyncIteratorPrototype%[Symbol.asyncDispose] ----
  if (Symbol.asyncDispose) {
    var AIP = Object.getPrototypeOf(Object.getPrototypeOf(async function* () {}.prototype));
    def(AIP, Symbol.asyncDispose, {
      [Symbol.asyncDispose]() {
        'use strict';
        try {
          var r = this.return;
          if (r === undefined || r === null) return Promise.resolve(undefined);
          if (typeof r !== 'function') throw new TypeError('return is not a function');
          return Promise.resolve(r.call(this)).then(function () { return undefined; });
        } catch (e) {
          return Promise.reject(e);
        }
      },
    }[Symbol.asyncDispose]);
  }
  // GetIteratorFlattenable(obj, reject-strings): an object that is its own iterator or has @@iterator
  function flatten(o) {
    if (!isObj(o)) throw new TypeError('value is not an object');
    var m = o[Symbol.iterator], it = o;
    if (m !== undefined && m !== null) {
      if (typeof m !== 'function') throw new TypeError('@@iterator is not callable');
      it = m.call(o);
    }
    if (!isObj(it)) throw new TypeError('iterator is not an object');
    return { it: it, step: stepOf(it) };
  }
  // IteratorCloseAll: reverse order; the first error (or the given one) is rethrown after every close ran
  function closeAll(list, hasErr, err) {
    for (var i = list.length - 1; i >= 0; i--) {
      try { closeIt(list[i].it); } catch (e) { if (!hasErr) { hasErr = true; err = e; } }
    }
    if (hasErr) throw err;
  }
  function without(list, rec) {
    var i = list.indexOf(rec);
    if (i >= 0) list.splice(i, 1);
  }
  function zipImpl(iterables, opts, keyed, name) {
    if (!isObj(iterables)) throw new TypeError('Iterator.' + name + ' requires an object');
    if (opts !== undefined && !isObj(opts)) throw new TypeError('options must be an object');
    var mode = opts === undefined ? undefined : opts.mode;
    if (mode === undefined) mode = 'shortest';
    else if (mode !== 'shortest' && mode !== 'longest' && mode !== 'strict') throw new TypeError('invalid mode');
    var padOpt;
    if (mode === 'longest' && opts !== undefined) {
      padOpt = opts.padding;
      if (padOpt !== undefined && !isObj(padOpt)) throw new TypeError('padding must be an object');
    }
    var recs = [], keys = [];
    if (!keyed) {
      var m = iterables[Symbol.iterator];
      if (typeof m !== 'function') throw new TypeError('iterables is not iterable');
      var inIt = m.call(iterables);
      if (!isObj(inIt)) throw new TypeError('iterator is not an object');
      var inRec = { it: inIt, step: stepOf(inIt) };
      for (;;) {
        var r, v;
        try { r = inRec.step(); if (r.done) break; v = r.value; } catch (e) { closeAll(recs, true, e); }
        try { recs.push(flatten(v)); } catch (e) { closeAll([inRec].concat(recs), true, e); }
      }
    } else {
      var all = Reflect.ownKeys(iterables);
      for (var n = 0; n < all.length; n++) {
        try {
          var key = all[n], d = Object.getOwnPropertyDescriptor(iterables, key);
          if (d === undefined || !d.enumerable) continue;
          var val = iterables[key];
          if (val === undefined) continue;
          recs.push(flatten(val));
          keys.push(key);
        } catch (e) { closeAll(recs, true, e); }
      }
    }
    var count = recs.length, pad = [];
    if (mode === 'longest') {
      if (padOpt === undefined) { for (var q = 0; q < count; q++) pad.push(undefined); }
      else if (keyed) {
        try { for (var q = 0; q < count; q++) pad.push(padOpt[keys[q]]); } catch (e) { closeAll(recs, true, e); }
      } else {
        var pIt, pStep, using = true;
        try {
          var pm = padOpt[Symbol.iterator];
          if (typeof pm !== 'function') throw new TypeError('padding is not iterable');
          pIt = pm.call(padOpt);
          if (!isObj(pIt)) throw new TypeError('iterator is not an object');
          pStep = stepOf(pIt);
        } catch (e) { closeAll(recs, true, e); }
        for (var q = 0; q < count; q++) {
          if (using) {
            try {
              var pr = pStep();
              if (pr.done) { using = false; pad.push(undefined); } else pad.push(pr.value);
            } catch (e) { closeAll(recs, true, e); }
          } else pad.push(undefined);
        }
        if (using) { try { closeIt(pIt); } catch (e) { closeAll(recs, true, e); } }
      }
    }
    var open = recs.slice();
    var owner = { return: function () { closeAll(open, false); return {}; } };
    return helper(owner, function () {
      if (count === 0) return DONE;
      var results = [];
      for (var i = 0; i < count; i++) {
        var rec = recs[i], value;
        if (rec === null) { results.push(pad[i]); continue; }
        var r, finished;
        try { r = rec.step(); finished = r.done; if (!finished) value = r.value; } catch (e) { without(open, rec); closeAll(open, true, e); }
        if (finished) {
          without(open, rec);
          if (mode === 'shortest') { closeAll(open, false); return DONE; }
          if (mode === 'strict') {
            if (i !== 0) closeAll(open, true, new TypeError('iterators have different lengths'));
            for (var k = 1; k < count; k++) {
              var rk = recs[k], kd;
              try { kd = rk.step().done; } catch (e) { without(open, rk); closeAll(open, true, e); }
              if (kd) without(open, rk); else closeAll(open, true, new TypeError('iterators have different lengths'));
            }
            return DONE;
          }
          if (open.length === 0) return DONE;
          recs[i] = null;
          results.push(pad[i]);
          continue;
        }
        results.push(value);
      }
      if (!keyed) return { value: results, done: false };
      var out = Object.create(null);
      for (var j = 0; j < count; j++) out[keys[j]] = results[j];
      return { value: out, done: false };
    });
  }
  var statics = {
    concat() {
      'use strict';
      var items = arguments, list = [];
      for (var x = 0; x < items.length; x++) {
        var item = items[x];
        if (!isObj(item)) throw new TypeError('concat argument is not an object');
        var m = item[Symbol.iterator];
        if (typeof m !== 'function') throw new TypeError('concat argument is not iterable');
        list.push({ o: item, m: m });
      }
      var idx = 0, cur = null, step = null;
      return helper({}, function () {
        for (;;) {
          if (cur === null) {
            if (idx >= list.length) return DONE;
            var e = list[idx++], it = e.m.call(e.o);
            if (!isObj(it)) throw new TypeError('iterator is not an object');
            cur = it;
            step = stepOf(it);
          }
          var r = step();
          if (r.done) { cur = null; continue; }
          return { value: r.value, done: false };
        }
      }, function () { return cur; });
    },
    zip(iterables) { 'use strict'; return zipImpl(iterables, arguments[1], false, 'zip'); },
    zipKeyed(iterables) { 'use strict'; return zipImpl(iterables, arguments[1], true, 'zipKeyed'); },
  };
  def(Iterator, 'concat', statics.concat);
  def(Iterator, 'zip', statics.zip);
  def(Iterator, 'zipKeyed', statics.zipKeyed);
  // the native lowering of `Iterator.from` calls this platform global (thaw-hir static_builtins.rs)
  globalThis.__thaw_iterator_from = function (source) {
    // a projected native generator keeps its `next(value)` / `return(value)` / `throw(reason)` protocol
    if (source && source.__thawNativeIterator) {
      return Object.assign(Object.create(Iterator.prototype), source, {
        next: function () { return arguments.length ? source.__thawNext(arguments[0]) : source.next(); },
        return: function () { return arguments.length ? source.__thawReturn(arguments[0]) : source.return(); },
        throw: function (value) { return source.__thawThrow(String(value)); }
      });
    }
    var method = source[Symbol.iterator];
    var iterator = method == null ? undefined : method.call(source);
    if (iterator == null) iterator = source;
    if (typeof iterator.return !== 'function') {
      var sourceIterator = iterator;
      iterator = Object.assign(Object.create(Iterator.prototype), {
        next: sourceIterator.next.bind(sourceIterator),
        return: function (value) { return { value: value, done: true }; }
      });
    }
    return Iterator.from(iterator);
  };

  // ----- Atomics. A SharedArrayBuffer goes to the natives (`__thaw_atomic`, `__thaw_atomics_wait/notify`, atomics.rs):
  // real atomic ops on the shared block (8-, 16-, 32- and 64-bit elements), with waiters parked across threads. Any other
  // buffer is one agent, so the plain read-modify-write below is already atomic. The argument checks follow the spec's
  // order: ValidateIntegerTypedArray (the length is read here), ValidateAtomicAccess (ToIndex, RangeError past the length),
  // the value conversion, then a revalidation (a buffer detached by a conversion is a TypeError) before the memory access. -----
  var Atomics = {};
  var taTagGet = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Int8Array.prototype), Symbol.toStringTag).get;
  var taLenGet = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Int8Array.prototype), 'length').get;
  var taBufGet = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(Int8Array.prototype), 'buffer').get;
  var abDetGet = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'detached').get;
  var abImmGet = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'immutable').get;
  var INT_KINDS = { Int8Array: 1, Uint8Array: 1, Int16Array: 1, Uint16Array: 1, Int32Array: 1, Uint32Array: 1, BigInt64Array: 1, BigUint64Array: 1 };
  function isShared(ta) { return taBufGet.call(ta) instanceof SharedArrayBuffer; }
  function isBig(ta) { var k = taTagGet.call(ta); return k === 'BigInt64Array' || k === 'BigUint64Array'; }
  function taDetached(ta) { var b = taBufGet.call(ta); return !(b instanceof SharedArrayBuffer) && abDetGet.call(b); }
  // ValidateIntegerTypedArray; `waitable`: Int32Array / BigInt64Array only; `write`: not over an immutable buffer
  function intTA(ta, op, waitable, write) {
    var kind = taTagGet.call(ta);
    if (kind === undefined || INT_KINDS[kind] !== 1) throw new TypeError('Atomics.' + op + ' requires an integer typed array');
    if (waitable && kind !== 'Int32Array' && kind !== 'BigInt64Array') throw new TypeError('Atomics.' + op + ' requires an Int32Array or BigInt64Array');
    if (taDetached(ta)) throw new TypeError('Atomics.' + op + ' cannot operate on a detached ArrayBuffer');
    if (write) { var b = taBufGet.call(ta); if (!(b instanceof SharedArrayBuffer) && abImmGet.call(b)) throw new TypeError('Atomics.' + op + ' cannot write to an immutable ArrayBuffer'); }
    return taLenGet.call(ta);
  }
  function toIntOrInf(v) { var n = +v; return n !== n ? 0 : Math.trunc(n) + 0; }
  // ValidateAtomicAccess: ToIndex(requestIndex), then a RangeError when it is not an element of the array (`length`
  // was read before the coercion)
  function atomicIndex(length, i) {
    var n = i === undefined ? 0 : toIntOrInf(i);
    if (n < 0 || n > 9007199254740991) throw new RangeError('Invalid atomic access index');
    if (n >= length) throw new RangeError('Invalid atomic access index');
    return n;
  }
  // the converted operand: ToBigInt for a BigInt64Array / BigUint64Array, else ToIntegerOrInfinity
  function operand(ta, v) { return isBig(ta) ? __thaw_to_bigint(v) : toIntOrInf(v); }
  function revalidate(ta, op) { if (taDetached(ta)) throw new TypeError('Atomics.' + op + ' cannot operate on a detached ArrayBuffer'); }
  // the element-typed value of `v` (wraps like a store), so compareExchange compares what memory would hold
  function elementOf(ta, v) { var t = new ta.constructor(1); t[0] = v; return t[0]; }
  function rmw(name, combine) {
    def(Atomics, name, function (ta, i, v) {
      var length = intTA(ta, name, false, true);
      var k = atomicIndex(length, i);
      var n = operand(ta, v);
      revalidate(ta, name);
      if (isShared(ta)) return __thaw_atomic(name, ta, k, n, 0);
      var old = ta[k];
      ta[k] = combine(old, isBig(ta) ? n : elementOf(ta, n));
      return old;
    });
  }
  rmw('add', function (a, b) { return a + b; });
  rmw('sub', function (a, b) { return a - b; });
  rmw('and', function (a, b) { return a & b; });
  rmw('or', function (a, b) { return a | b; });
  rmw('xor', function (a, b) { return a ^ b; });
  rmw('exchange', function (a, b) { return b; });
  def(Atomics, 'load', function (ta, i) {
    var length = intTA(ta, 'load', false, false);
    var k = atomicIndex(length, i);
    revalidate(ta, 'load');
    if (isShared(ta)) return __thaw_atomic('load', ta, k, 0, 0);
    return ta[k];
  });
  def(Atomics, 'store', function (ta, i, v) {
    var length = intTA(ta, 'store', false, true);
    var k = atomicIndex(length, i), n = operand(ta, v);
    revalidate(ta, 'store');
    if (isShared(ta)) __thaw_atomic('store', ta, k, n, 0);
    else ta[k] = n;
    return n;
  });
  def(Atomics, 'compareExchange', function (ta, i, expected, replacement) {
    var length = intTA(ta, 'compareExchange', false, true);
    var k = atomicIndex(length, i), e = operand(ta, expected), r = operand(ta, replacement);
    revalidate(ta, 'compareExchange');
    if (isShared(ta)) return __thaw_atomic('compareExchange', ta, k, e, r);
    var old = ta[k];
    if (old === elementOf(ta, e)) ta[k] = r;
    return old;
  });
  def(Atomics, 'isLockFree', function (n) { n = toIntOrInf(n); return n === 1 || n === 2 || n === 4 || n === 8; });
  // the timeout of wait / waitAsync: ToNumber, NaN is +Infinity, a negative is 0
  function timeoutMs(timeout) {
    var ms = timeout === undefined ? Infinity : +timeout;
    return ms !== ms ? Infinity : Math.max(ms, 0);
  }
  def(Atomics, 'wait', function (ta, i, v, timeout) {
    var length = intTA(ta, 'wait', true, false);
    if (!isShared(ta)) throw new TypeError('Atomics.wait requires a shared typed array');
    var k = atomicIndex(length, i), n = operand(ta, v);
    var ms = timeoutMs(timeout);
    return __thaw_atomics_wait(ta, k, n, ms);
  });
  // Object.assign by the spec steps: ToObject target, [[OwnPropertyKeys]] / [[GetOwnProperty]] of every non-nullish source
  // (proxy traps observed), Get, and a Set that throws when it fails (prelude assignments are silent, so Reflect.set).
  var reflectOwnKeys = Reflect.ownKeys, reflectSet = Reflect.set, objectGopd = Object.getOwnPropertyDescriptor;
  def(Object, 'assign', function assign(target, source) {
    'use strict';
    if (target === undefined || target === null) throw new TypeError('Cannot convert undefined or null to object');
    var to = Object(target);
    for (var i = 1; i < arguments.length; i++) {
      var src = arguments[i];
      // a Symbol is a primitive here (no wrapper object): it has no own keys
      if (src === undefined || src === null || typeof src === 'symbol') continue;
      var from = Object(src), keys = reflectOwnKeys(from);
      for (var j = 0; j < keys.length; j++) {
        var d = objectGopd(from, keys[j]);
        if (d !== undefined && d.enumerable) {
          if (!reflectSet(to, keys[j], from[keys[j]])) throw new TypeError("Cannot assign to read only property '" + String(keys[j]) + "' of object");
        }
      }
    }
    return to;
  });
  // Atomics.pause (ES2026): a spin-loop hint; the argument is undefined or an integral Number. Not in Node 22 (ledgered
  // in tests/differential/KNOWN_NODE_DIVERGENCES.md).
  def(Atomics, 'pause', function pause() {
    'use strict';
    var n = arguments[0];
    if (n !== undefined && !(typeof n === 'number' && isFinite(n) && Math.trunc(n) === n)) throw new TypeError('Atomics.pause requires an integral Number or undefined');
  });
  // waitAsync: a queued waiter's promise settles from the loop (`__thaw_waitasync_dispatch`, fed by atomics.rs
  // poll_async), and a finite timeout is an unref'd timer, so a pending waitAsync alone keeps nothing alive (Node 22).
  var waitAsyncPending = {};
  globalThis.__thaw_waitasync_dispatch = function (json) {
    var ids = JSON.parse(json);
    for (var j = 0; j < ids.length; j++) {
      var p = waitAsyncPending[ids[j]];
      if (!p) continue;
      delete waitAsyncPending[ids[j]];
      if (p.timer) clearTimeout(p.timer);
      p.resolve('ok');
    }
  };
  def(Atomics, 'waitAsync', function waitAsync(ta, i, v, timeout) {
    var length = intTA(ta, 'waitAsync', true, false);
    if (!isShared(ta)) throw new TypeError('Atomics.waitAsync requires a shared typed array');
    var k = atomicIndex(length, i), n = operand(ta, v);
    var ms = timeoutMs(timeout);
    var r = __thaw_atomics_wait_async(ta, k, n, ms <= 0);
    if (typeof r === 'string') return { async: false, value: r };
    var entry = { timer: null, resolve: null };
    var promise = new Promise(function (resolve) { entry.resolve = resolve; });
    waitAsyncPending[r] = entry;
    if (ms !== Infinity) {
      entry.timer = setTimeout(function () {
        entry.timer = null;
        if (__thaw_atomics_cancel(r)) {
          delete waitAsyncPending[r];
          entry.resolve('timed-out');
        }
      }, ms);
      entry.timer.unref();
    }
    return { async: true, value: promise };
  });
  def(Atomics, 'notify', function (ta, i, count) {
    var length = intTA(ta, 'notify', true, false);
    var k = atomicIndex(length, i);
    var c = count === undefined ? Infinity : Math.max(toIntOrInf(count), 0);
    if (!isShared(ta)) return 0;
    return __thaw_atomics_notify(ta, k, c);
  });
  Object.defineProperty(Atomics, Symbol.toStringTag, { value: 'Atomics', configurable: true });
  def(globalThis, 'Atomics', Atomics);
  // ----- ES2025+ library additions (absent from Node 22, present in the retired-engine lane this engine replaces):
  // RegExp.escape, SuppressedError, DisposableStack, AsyncDisposableStack, Iterator.concat / zip / zipKeyed. -----
  (function () {
    var isObject = function (v) { return v !== null && (typeof v === 'object' || typeof v === 'function'); };
    var callable = function (v) { return typeof v === 'function'; };
    var hex = function (n, width) { var h = n.toString(16); while (h.length < width) h = '0' + h; return h; };
    // RegExp.escape(string): a string safe to embed in a pattern (leading alphanumerics as \xHH).
    def(RegExp, 'escape', function escape(S) {
      if (typeof S !== 'string') throw new TypeError('RegExp.escape requires a string');
      var out = '', first = true;
      var syntax = '^$\\.*+?()[]{}|/', punct = ',-=<>#&!%:;@~\'`"';
      var controls = { '\t': '\\t', '\n': '\\n', '\v': '\\v', '\f': '\\f', '\r': '\\r' };
      for (var i = 0; i < S.length; i++) {
        var unit = S.charCodeAt(i), c = S.charAt(i);
        if (first && ((unit >= 48 && unit <= 57) || (unit >= 65 && unit <= 90) || (unit >= 97 && unit <= 122))) {
          out += '\\x' + hex(unit, 2);
        } else if (syntax.indexOf(c) >= 0) {
          out += '\\' + c;
        } else if (controls[c] !== undefined) {
          out += controls[c];
        } else if (punct.indexOf(c) >= 0 || /[\s﻿]/.test(c) || (unit >= 0xd800 && unit <= 0xdfff &&
            !(unit <= 0xdbff && i + 1 < S.length && S.charCodeAt(i + 1) >= 0xdc00 && S.charCodeAt(i + 1) <= 0xdfff) &&
            !(unit >= 0xdc00 && i > 0 && S.charCodeAt(i - 1) >= 0xd800 && S.charCodeAt(i - 1) <= 0xdbff))) {
          out += unit <= 0xff ? '\\x' + hex(unit, 2) : '\\u' + hex(unit, 4);
        } else {
          out += c;
        }
        first = false;
      }
      return out;
    });

    // SuppressedError(error, suppressed, message): the error a disposal failure is wrapped in.
    function SuppressedError(error, suppressed, message) {
      var target = new.target === undefined ? SuppressedError : new.target;
      var o = Reflect.construct(Error, message === undefined ? [] : [message], target);
      Object.setPrototypeOf(o, protoFrom(target, SuppressedError));
      // `error` and `suppressed` follow `message` directly: `stack` (set by the Error constructor) moves behind them
      var stackDesc = Object.getOwnPropertyDescriptor(o, 'stack');
      if (stackDesc && stackDesc.configurable) delete o.stack;
      Object.defineProperty(o, 'error', { value: error, writable: true, enumerable: false, configurable: true });
      Object.defineProperty(o, 'suppressed', { value: suppressed, writable: true, enumerable: false, configurable: true });
      if (stackDesc && stackDesc.configurable) Object.defineProperty(o, 'stack', stackDesc);
      return o;
    }
    Object.setPrototypeOf(SuppressedError, Error);
    SuppressedError.prototype = Object.create(Error.prototype);
    def(SuppressedError.prototype, 'constructor', SuppressedError);
    def(SuppressedError.prototype, 'name', 'SuppressedError');
    def(SuppressedError.prototype, 'message', '');
    Object.defineProperty(SuppressedError, 'prototype', { writable: false, enumerable: false, configurable: false });
    if (typeof globalThis.SuppressedError === 'undefined') def(globalThis, 'SuppressedError', SuppressedError);
    var SuppressedErrorCtor = globalThis.SuppressedError;

    // The disposal bookkeeping shared by both stacks: the first failure is thrown, later ones wrap it.
    function combine(failure, error) {
      return failure.has ? { has: true, error: new SuppressedErrorCtor(error, failure.error) } : { has: true, error: error };
    }
    // The helpers the parser's lowering of `using` / `await using` calls (see thaw-parser `using.rs`): a stack is a
    // plain array of records, `has`/`err` hold the completion's pending error.
    function hidden(name, f) { Object.defineProperty(globalThis, name, { value: f, writable: true, enumerable: false, configurable: true }); }
    function usingFail(failure, error) { failure.has = true; failure.error = error; }
    hidden('__thaw_using_fail', function (stack, e) { stack.has = true; stack.error = e; });
    hidden('__thaw_using_add', function (stack, v, isAwait) {
      if (v === null || v === undefined) { if (isAwait) stack.push({ v: undefined, m: undefined, a: true }); return v; }
      if (!isObject(v)) throw new TypeError('A using declaration needs an object, null or undefined');
      var m = isAwait ? v[Symbol.asyncDispose] : v[Symbol.dispose], awaitIt = isAwait;
      if (isAwait && (m === undefined || m === null)) { m = v[Symbol.dispose]; awaitIt = false; }
      if (typeof m !== 'function') throw new TypeError('The value of a using declaration has no ' + (isAwait ? '@@asyncDispose or ' : '') + '@@dispose method');
      stack.push({ v: v, m: m, a: awaitIt });
      return v;
    });
    function usingErr(stack, d) {
      var f = combine({ has: !!stack.has, error: stack.error }, d);
      stack.has = true; stack.error = f.error;
    }
    hidden('__thaw_using_end', function (stack) {
      for (var i = stack.length - 1; i >= 0; i--) {
        var r = stack[i];
        if (r.m === undefined) continue;
        try { Reflect.apply(r.m, r.v, []); } catch (d) { usingErr(stack, d); }
      }
      if (stack.has) throw stack.error;
    });
    hidden('__thaw_using_end_async', async function (stack) {
      var awaited = false;
      for (var i = stack.length - 1; i >= 0; i--) {
        var r = stack[i];
        if (r.m === undefined) { if (!awaited) { awaited = true; await undefined; } continue; }
        try { var x = Reflect.apply(r.m, r.v, []); if (r.a) { awaited = true; await x; } } catch (d) { usingErr(stack, d); }
      }
      if (stack.has) throw stack.error;
    });

    function stackClass(name, isAsync) {
      var states = new WeakMap();
      function state(self) {
        var s = isObject(self) ? states.get(self) : undefined;
        if (s === undefined) throw new TypeError('Method ' + name + '.prototype method called on incompatible receiver');
        return s;
      }
      function alive(self) {
        var s = state(self);
        if (s.disposed) throw new ReferenceError(name + ' already disposed');
        return s;
      }
      function Stack() {
        if (new.target === undefined) throw new TypeError("Constructor " + name + " requires 'new'");
        var self = Reflect.construct(Object, [], new.target);
        Object.setPrototypeOf(self, protoFrom(new.target, Stack));
        states.set(self, { disposed: false, resources: [] });
        return self;
      }
      Object.defineProperty(Stack, 'name', { value: name, configurable: true });
      var P = Stack.prototype;
      def(P, 'use', function use(value) {
        var s = alive(this);
        if (value === null || value === undefined) {
          // an `await using null`: the disposal still awaits once, unless some other resource awaited
          if (isAsync) s.resources.push({ value: undefined, method: undefined, sync: false, nullish: true });
          return value;
        }
        if (!isObject(value)) throw new TypeError('The value is not an object');
        var method = isAsync ? value[Symbol.asyncDispose] : value[Symbol.dispose];
        var asyncFromSync = false;
        if (isAsync && (method === undefined || method === null)) { method = value[Symbol.dispose]; asyncFromSync = true; }
        if (!callable(method)) throw new TypeError('The value is not disposable');
        s.resources.push({ value: value, method: method, sync: asyncFromSync });
        return value;
      });
      def(P, 'adopt', function adopt(value, onDispose) {
        var s = alive(this);
        if (!callable(onDispose)) throw new TypeError('The dispose callback is not a function');
        s.resources.push({ value: undefined, method: function () { return onDispose(value); }, sync: false });
        return value;
      });
      def(P, 'defer', function defer(onDispose) {
        var s = alive(this);
        if (!callable(onDispose)) throw new TypeError('The dispose callback is not a function');
        s.resources.push({ value: undefined, method: onDispose, sync: false });
        return undefined;
      });
      def(P, 'move', function move() {
        var s = alive(this);
        var moved = Reflect.construct(Stack, [], Stack);
        var t = states.get(moved);
        t.resources = s.resources; s.resources = []; s.disposed = true;
        return moved;
      });
      Object.defineProperty(P, 'disposed', {
        get: Object.getOwnPropertyDescriptor({ get disposed() { return state(this).disposed; } }, 'disposed').get,
        enumerable: false, configurable: true,
      });
      var dispose = isAsync ? function disposeAsync() {
        var self = this, s;
        try { s = state(self); } catch (e) { return Promise.reject(e); }
        if (s.disposed) return Promise.resolve(undefined);
        s.disposed = true;
        var failure = { has: false };
        var resources = s.resources; s.resources = [];
        var needsAwait = false, hasAwaited = false;
        var run = function (i) {
          if (i < 0) {
            if (needsAwait && !hasAwaited) {
              return Promise.resolve(undefined).then(function () { if (failure.has) throw failure.error; });
            }
            return failure.has ? Promise.reject(failure.error) : Promise.resolve(undefined);
          }
          var r = resources[i];
          var done = function () { return run(i - 1); };
          if (r.nullish) { needsAwait = true; return done(); }
          var fail = function (e) { failure = combine(failure, e); return run(i - 1); };
          try {
            var result = r.method.call(r.value);
            if (r.sync) return done();
            hasAwaited = true;
            return Promise.resolve(result).then(done, fail);
          } catch (e) { return fail(e); }
        };
        return run(resources.length - 1);
      } : function dispose() {
        var s = state(this);
        if (s.disposed) return undefined;
        s.disposed = true;
        var failure = { has: false };
        var resources = s.resources; s.resources = [];
        for (var i = resources.length - 1; i >= 0; i--) {
          try { resources[i].method.call(resources[i].value); } catch (e) { failure = combine(failure, e); }
        }
        if (failure.has) throw failure.error;
        return undefined;
      };
      def(P, isAsync ? 'disposeAsync' : 'dispose', dispose);
      def(P, isAsync ? Symbol.asyncDispose : Symbol.dispose, dispose);
      Object.defineProperty(P, Symbol.toStringTag, { value: name, configurable: true });
      Object.defineProperty(Stack, 'prototype', { writable: false, enumerable: false, configurable: false });
      def(globalThis, name, Stack);
    }
    if (typeof globalThis.DisposableStack === 'undefined') stackClass('DisposableStack', false);
    if (typeof globalThis.AsyncDisposableStack === 'undefined') stackClass('AsyncDisposableStack', true);

  })();

  // ----- ShadowRealm (an inner node:vm realm; values cross as primitives or wrapped callables) -----
  if (typeof __thaw_vm_create === 'function') {
    var vmCreate = __thaw_vm_create, vmRun = __thaw_vm_run, vmSyntax = __thaw_vm_eval, vmLoader = __thaw_vm_loader;
    var HostTypeError = TypeError, HostSyntaxError = SyntaxError, HostPromise = Promise;
    // a realm record: `evalIn(src)` runs indirect-eval code in it, `mk(invoke)` makes a wrapper function in it
    var MAKER = '(function (invoke) { return ({ w() { \'use strict\'; return invoke(this, [].slice.call(arguments)); } }).w; })';
    function hostRecord() {
      return { TypeError: HostTypeError, mk: function (invoke) { return ({ w() { 'use strict'; return invoke(this, [].slice.call(arguments)); } }).w; } };
    }
    var HOST = hostRecord();
    function innerRecord(id) {
      function run(src) { return vmRun(id, src, 'shadow-realm.js', 0, undefined, undefined); }
      return { id: id, run: run, TypeError: run('TypeError'), SyntaxErrorProto: run('SyntaxError.prototype'), mk: run(MAKER) };
    }
    function isObj(v) { return (typeof v === 'object' && v !== null) || typeof v === 'function'; }
    // GetWrappedValue: a primitive crosses as is, a callable gets a wrapper made in `dst`, anything else is a TypeError of `dst`
    function wrapValue(v, src, dst) {
      if (!isObj(v)) return v;
      if (typeof v !== 'function') throw new dst.TypeError('Cannot wrap a non-callable object across realms');
      return wrapFn(v, src, dst);
    }
    function wrapFn(target, src, dst) {
      var w = dst.mk(function (thisArg, args) {
        var res;
        try {
          var a = [];
          for (var i = 0; i < args.length; i++) a.push(wrapValue(args[i], dst, src));
          res = Reflect.apply(target, wrapValue(thisArg, dst, src), a);
        } catch (e) {
          throw new dst.TypeError('Wrapped function call failed');
        }
        return wrapValue(res, src, dst);
      });
      try {
        var len = 0;
        if (Object.prototype.hasOwnProperty.call(target, 'length')) {
          var L = target.length;
          if (typeof L === 'number') len = L === Infinity ? Infinity : L === -Infinity ? 0 : Math.max(0, Math.trunc(L) || 0);
        }
        var nm = target.name;
        Object.defineProperty(w, 'length', { value: len, writable: false, enumerable: false, configurable: true });
        Object.defineProperty(w, 'name', { value: typeof nm === 'string' ? nm : '', writable: false, enumerable: false, configurable: true });
      } catch (e) {
        throw new dst.TypeError('Cannot copy the name and length of the function');
      }
      return w;
    }
    function ShadowRealm() {
      if (new.target === undefined) throw new TypeError("Constructor ShadowRealm requires 'new'");
      var self = Reflect.construct(Object, [], new.target);
      Object.setPrototypeOf(self, protoFrom(new.target, ShadowRealm));
      // the record lives under a hidden `@@` key, so another realm's ShadowRealm methods accept this instance too
      Object.defineProperty(self, '@@shadowrealm', { value: innerRecord(vmCreate()), writable: false, enumerable: false, configurable: false });
      return self;
    }
    Object.defineProperty(ShadowRealm, 'name', { value: 'ShadowRealm', configurable: true });
    function slotOf(o, what) {
      var r = isObj(o) && Object.prototype.hasOwnProperty.call(o, '@@shadowrealm') ? o['@@shadowrealm'] : undefined;
      if (r === undefined) throw new TypeError('ShadowRealm.prototype.' + what + ' called on incompatible receiver');
      return r;
    }
    var SP = ShadowRealm.prototype;
    var methods = {
      evaluate(sourceText) {
        var rec = slotOf(this, 'evaluate');
        if (typeof sourceText !== 'string') throw new TypeError('ShadowRealm.prototype.evaluate requires a string');
        var result;
        vmSyntax(sourceText, 'shadow-realm.js', true);
        try {
          result = rec.run(sourceText);
        } catch (e) {
          throw new HostTypeError('ShadowRealm evaluation threw');
        }
        return wrapValue(result, rec, HOST);
      },
      importValue(specifier, exportName) {
        var rec = slotOf(this, 'importValue');
        var spec = String(specifier);
        if (typeof exportName !== 'string') throw new TypeError('exportName must be a string');
        return new HostPromise(function (resolve, reject) {
          var fail = function (e) { reject(new HostTypeError('Cannot import the module into the ShadowRealm')); };
          var p;
          try {
            if (rec.importer === undefined) rec.importer = rec.run('(function (__thaw_esm_import) { return function (s) { return import(s); }; })')(vmLoader(rec.id));
            p = rec.importer(spec);
          } catch (e) { fail(e); return; }
          p.then(function (ns) {
            try {
              if (!Object.prototype.hasOwnProperty.call(ns, exportName)) throw 0;
              resolve(wrapValue(ns[exportName], rec, HOST));
            } catch (e) { fail(e); }
          }, fail);
        });
      }
    };
    def(SP, 'constructor', ShadowRealm);
    def(SP, 'evaluate', methods.evaluate);
    def(SP, 'importValue', methods.importValue);
    Object.defineProperty(SP, Symbol.toStringTag, { value: 'ShadowRealm', writable: false, enumerable: false, configurable: true });
    Object.defineProperty(ShadowRealm, 'prototype', { writable: false, enumerable: false, configurable: false });
    def(globalThis, 'ShadowRealm', ShadowRealm);
  }
})();
"#;
