// Temporal (TC39 proposal; Duration, Instant, Now, PlainTime, PlainDate, PlainDateTime). The arithmetic, parsing,
// rounding and formatting live in temporal_rs (temporal.rs, `__thaw_temporal(op, ...strings)`); this file is the
// JS surface: brand checks, argument coercion and option reading in the order the spec makes observable.
(function () {
  // intrinsics captured once: user code replacing Number.isFinite / Math.* must not be observable
  const numIsFinite = Number.isFinite, mathTrunc = Math.trunc, mathSign = Math.sign, mathAbs = Math.abs, mathFloor = Math.floor;
  const native = globalThis.__thaw_temporal;
  const call = (op, ...a) => native(op, ...a);
  const slots = new WeakMap();
  const SecretCtor = Symbol('construct');
  const isObject = v => (typeof v === 'object' && v !== null) || typeof v === 'function';
  const brand = (o, kind) => { const s = isObject(o) ? slots.get(o) : undefined; return s && s.kind === kind ? s : undefined; };
  const need = (o, kind) => { const s = brand(o, kind); if (!s) throw new TypeError('Receiver is not a Temporal.' + kind); return s; };
  const create = (proto, slot) => { const o = Object.create(proto); slots.set(o, slot); return o; };

  // ---- primitives ----
  function toPrimitive(v, hint) {
    if (!isObject(v)) return v;
    const ex = v[Symbol.toPrimitive];
    if (ex !== undefined && ex !== null) {
      if (typeof ex !== 'function') throw new TypeError('@@toPrimitive is not callable');
      const r = ex.call(v, hint);
      if (isObject(r)) throw new TypeError('Cannot convert object to primitive value');
      return r;
    }
    for (const m of hint === 'string' ? ['toString', 'valueOf'] : ['valueOf', 'toString']) {
      const f = v[m];
      if (typeof f === 'function') { const r = f.call(v); if (!isObject(r)) return r; }
    }
    throw new TypeError('Cannot convert object to primitive value');
  }
  function toBigInt(v) {
    const p = toPrimitive(v, 'number');
    switch (typeof p) {
      case 'bigint': return p;
      case 'boolean': return p ? 1n : 0n;
      case 'string': return BigInt(p);
      default: throw new TypeError('Cannot convert ' + String(typeof p === 'symbol' ? 'symbol' : p) + ' to a BigInt');
    }
  }
  const toStr = v => { if (typeof v === 'symbol') throw new TypeError('Cannot convert a Symbol value to a string'); return String(v); };
  // ToIntegerIfIntegral: unary plus throws for BigInt and Symbol like ToNumber
  function integral(v) {
    const n = +v;
    if (!numIsFinite(n) || mathTrunc(n) !== n) throw new RangeError('value must be an integer');
    return n === 0 ? 0 : n;
  }
  const dec = n => BigInt(n).toString();

  // ---- options ----
  function getOptions(o) {
    if (o === undefined) return Object.create(null);
    if (!isObject(o)) throw new TypeError('options must be an object or undefined');
    return o;
  }
  const UNITS = {
    year: 'year', years: 'year', month: 'month', months: 'month', week: 'week', weeks: 'week', day: 'day', days: 'day',
    hour: 'hour', hours: 'hour', minute: 'minute', minutes: 'minute', second: 'second', seconds: 'second',
    millisecond: 'millisecond', milliseconds: 'millisecond', microsecond: 'microsecond', microseconds: 'microsecond',
    nanosecond: 'nanosecond', nanoseconds: 'nanosecond', auto: 'auto',
  };
  const DATE_UNITS = ['year', 'month', 'week', 'day'];
  const TIME_UNITS = ['hour', 'minute', 'second', 'millisecond', 'microsecond', 'nanosecond'];
  // GetTemporalUnitValuedOption + ValidateTemporalUnitValue; `group` is 'date' | 'time' | 'datetime'
  function unitOption(options, key, group, required, extra) {
    let v = options[key];
    if (v === undefined) {
      if (required) throw new RangeError(key + ' is required');
      return '';
    }
    v = toStr(v);
    const u = Object.prototype.hasOwnProperty.call(UNITS, v) ? UNITS[v] : undefined;
    if (u === undefined) throw new RangeError('invalid unit ' + v);
    if (u === 'auto') { if (extra !== 'auto') throw new RangeError('invalid unit auto'); return u; }
    unitInGroup(u, group);
    return u;
  }
  // the unit must belong to the operation's group; checked after every option has been read when the caller defers it
  function unitInGroup(u, group) {
    if (u === '' || u === 'auto') return;
    if (group === 'time' && !TIME_UNITS.includes(u)) throw new RangeError('invalid unit ' + u);
    if (group === 'date' && !DATE_UNITS.includes(u)) throw new RangeError('invalid unit ' + u);
  }
  function incrementOption(options) {
    let v = options.roundingIncrement;
    if (v === undefined) return '';
    v = +v;
    if (!numIsFinite(v)) throw new RangeError('invalid roundingIncrement');
    v = mathTrunc(v);
    if (v < 1 || v > 1e9) throw new RangeError('invalid roundingIncrement');
    return String(v);
  }
  const MODES = ['ceil', 'floor', 'expand', 'trunc', 'halfCeil', 'halfFloor', 'halfExpand', 'halfTrunc', 'halfEven'];
  function modeOption(options) {
    let v = options.roundingMode;
    if (v === undefined) return '';
    v = toStr(v);
    if (!MODES.includes(v)) throw new RangeError('invalid roundingMode ' + v);
    return v;
  }
  function digitsOption(options) {
    let v = options.fractionalSecondDigits;
    if (v === undefined) return 'auto';
    if (typeof v !== 'number') {
      if (toStr(v) !== 'auto') throw new RangeError('invalid fractionalSecondDigits');
      return 'auto';
    }
    if (!numIsFinite(v)) throw new RangeError('invalid fractionalSecondDigits');
    const d = mathFloor(v);
    if (d < 0 || d > 9) throw new RangeError('invalid fractionalSecondDigits');
    return String(d);
  }
  // GetTemporalRelativeToOption: only reads the property here; a relativeTo value is applied by the date types
  // GetTemporalRelativeToOption: '' | 'p:<date>' | 'z:<zoned>' (defined with the bag readers below)
  function relativeToOption(options) { return toRelativeTo(options.relativeTo); }

  // [precision, smallestUnit, roundingMode] for toString of a time-bearing type (digits, rounding, unit read in spec order)
  // `after` runs once every option is read (Instant.toString reads `timeZone` there) and before the unit is validated
  function stringOptions(options, after) {
    const digits = digitsOption(options);
    const mode = modeOption(options);
    const unit = unitOption(options, 'smallestUnit', after ? null : 'time', false);
    if (after) { after(); unitInGroup(unit, 'time'); }
    if (unit === 'hour') throw new RangeError('smallestUnit must be minute or smaller');
    return [digits, unit, mode];
  }

  // ---- Duration ----
  const DUR_FIELDS = ['years', 'months', 'weeks', 'days', 'hours', 'minutes', 'seconds', 'milliseconds', 'microseconds', 'nanoseconds'];
  const DUR_SORTED = [...DUR_FIELDS].sort();
  const proto = {};
  function durFromFields(f, p) {
    return create(p, { kind: 'Duration', f: call('dur_new', ...f) });
  }
  function durRecord(s) { return s.split(','); }
  function toDurationRecord(item) {
    if (!isObject(item)) throw new TypeError('duration-like must be an object');
    const out = {}; let any = false;
    for (const k of DUR_SORTED) {
      const v = item[k];
      if (v !== undefined) { out[k] = integral(v); any = true; }
    }
    if (!any) throw new TypeError('duration-like has no duration properties');
    return out;
  }
  // ToTemporalDuration -> field string
  function toDuration(item) {
    const s = brand(item, 'Duration');
    if (s) return s.f;
    if (isObject(item)) {
      const r = toDurationRecord(item);
      return call('dur_new', ...DUR_FIELDS.map(k => (r[k] === undefined ? '0' : dec(r[k]))));
    }
    if (typeof item !== 'string') throw new TypeError('invalid duration');
    return call('dur_parse', item);
  }
  // a Duration field is the mathematical value of a Number (spec: ℝ(𝔽(x))): a result beyond 2**53 rounds to a double
  const f64Fields = f => {
    if (f.length < 16) return f;
    const p = f.split(',');
    for (let i = 0; i < p.length; i++) { if (p[i].length > 15) { const n = Number(p[i]); if (!Number.isSafeInteger(n)) p[i] = BigInt(n).toString(); } }
    return p.join(',');
  };
  const wrapDur = f => create(proto.Duration, { kind: 'Duration', f: f64Fields(f) });

  class Duration {
    constructor(years = undefined, months = undefined, weeks = undefined, days = undefined, hours = undefined,
      minutes = undefined, seconds = undefined, milliseconds = undefined, microseconds = undefined, nanoseconds = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.Duration requires 'new'");
      const f = [years, months, weeks, days, hours, minutes, seconds, milliseconds, microseconds, nanoseconds]
        .map(v => (v === undefined ? '0' : dec(integral(v))));
      slots.set(this, { kind: 'Duration', f: call('dur_new', ...f) });
    }
    static from(item) { return wrapDur(toDuration(item)); }
    static compare(one, two, options = undefined) {
      const a = toDuration(one), b = toDuration(two);
      const rel = relativeToOption(getOptions(options));
      return +(rel === '' ? call('dur_cmp', a, b) : call('dur_cmp_rel', a, b, rel));
    }
    get years() { return +durRecord(need(this, 'Duration').f)[0]; }
    get months() { return +durRecord(need(this, 'Duration').f)[1]; }
    get weeks() { return +durRecord(need(this, 'Duration').f)[2]; }
    get days() { return +durRecord(need(this, 'Duration').f)[3]; }
    get hours() { return +durRecord(need(this, 'Duration').f)[4]; }
    get minutes() { return +durRecord(need(this, 'Duration').f)[5]; }
    get seconds() { return +durRecord(need(this, 'Duration').f)[6]; }
    get milliseconds() { return +durRecord(need(this, 'Duration').f)[7]; }
    get microseconds() { return +durRecord(need(this, 'Duration').f)[8]; }
    get nanoseconds() { return +durRecord(need(this, 'Duration').f)[9]; }
    get sign() { return +call('dur_sign', need(this, 'Duration').f); }
    get blank() { return +call('dur_sign', need(this, 'Duration').f) === 0; }
    with(durationLike) {
      const s = need(this, 'Duration');
      const r = toDurationRecord(durationLike);
      const cur = durRecord(s.f);
      return wrapDur(call('dur_new', ...DUR_FIELDS.map((k, i) => (r[k] === undefined ? cur[i] : dec(r[k])))));
    }
    negated() { return wrapDur(call('dur_neg', need(this, 'Duration').f)); }
    abs() { return wrapDur(call('dur_abs', need(this, 'Duration').f)); }
    add(other) { const s = need(this, 'Duration'); return wrapDur(call('dur_add', s.f, toDuration(other))); }
    subtract(other) { const s = need(this, 'Duration'); return wrapDur(call('dur_sub', s.f, toDuration(other))); }
    round(roundTo) {
      const s = need(this, 'Duration');
      if (roundTo === undefined) throw new TypeError('roundTo is required');
      let o;
      if (typeof roundTo === 'string') { o = Object.create(null); o.smallestUnit = roundTo; } else o = getOptions(roundTo);
      const largest = unitOption(o, 'largestUnit', 'datetime', false, 'auto');
      const rel = relativeToOption(o);
      const inc = incrementOption(o);
      const mode = modeOption(o);
      const smallest = unitOption(o, 'smallestUnit', 'datetime', false);
      if (largest === '' && smallest === '') throw new RangeError('at least one of smallestUnit or largestUnit is required');
      return wrapDur(rel === '' ? call('dur_round', s.f, largest, smallest, inc, mode) : call('dur_round_rel', s.f, largest, smallest, inc, mode, rel));
    }
    total(totalOf) {
      const s = need(this, 'Duration');
      if (totalOf === undefined) throw new TypeError('totalOf is required');
      let o;
      if (typeof totalOf === 'string') { o = Object.create(null); o.unit = totalOf; } else o = getOptions(totalOf);
      const rel = relativeToOption(o);
      const unit = unitOption(o, 'unit', 'datetime', true);
      return +(rel === '' ? call('dur_total', s.f, unit) : call('dur_total_rel', s.f, unit, rel));
    }
    toString(options = undefined) {
      const s = need(this, 'Duration');
      return call('dur_str', s.f, ...stringOptions(getOptions(options)));
    }
    toJSON() { return call('dur_str', need(this, 'Duration').f, 'auto', '', ''); }
    toLocaleString(locales = undefined, options = undefined) { return call('dur_str', need(this, 'Duration').f, 'auto', '', ''); }
    valueOf() { throw new TypeError('Temporal.Duration cannot be converted to a primitive; use compare()'); }
  }
  proto.Duration = Duration.prototype;

  // ---- Instant ----
  const NS_MAX = 8640000000000000000000n;
  function toInstantNs(item) {
    const s = brand(item, 'Instant');
    if (s) return s.ns;
    const z = brand(item, 'ZonedDateTime');
    if (z) return z.ns;
    if (isObject(item)) item = toPrimitive(item, 'string');
    if (typeof item !== 'string') throw new TypeError('invalid instant');
    return call('inst_parse', item);
  }
  const wrapInst = ns => create(proto.Instant, { kind: 'Instant', ns });
  function diffOptions(options) {
    const largest = unitOption(options, 'largestUnit', 'any', false, 'auto');
    const inc = incrementOption(options);
    const mode = modeOption(options);
    const smallest = unitOption(options, 'smallestUnit', 'any', false);
    unitInGroup(largest, 'time');
    unitInGroup(smallest, 'time');
    return [largest, smallest, inc, mode];
  }
  class Instant {
    constructor(epochNanoseconds) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.Instant requires 'new'");
      const ns = toBigInt(epochNanoseconds);
      if (ns < -NS_MAX || ns > NS_MAX) throw new RangeError('epoch nanoseconds out of range');
      slots.set(this, { kind: 'Instant', ns: ns.toString() });
    }
    static from(item) { return wrapInst(toInstantNs(item)); }
    static fromEpochMilliseconds(epochMilliseconds) {
      const n = +epochMilliseconds;
      if (!numIsFinite(n) || mathTrunc(n) !== n) throw new RangeError('epoch milliseconds must be an integer');
      return wrapInst(call('inst_new', (BigInt(n) * 1000000n).toString()));
    }
    static fromEpochNanoseconds(epochNanoseconds) {
      return wrapInst(call('inst_new', toBigInt(epochNanoseconds).toString()));
    }
    static compare(one, two) {
      const a = BigInt(toInstantNs(one)), b = BigInt(toInstantNs(two));
      return a < b ? -1 : a > b ? 1 : 0;
    }
    get epochMilliseconds() {
      const ns = BigInt(need(this, 'Instant').ns);
      let ms = ns / 1000000n;
      if (ns % 1000000n < 0n) ms -= 1n;
      return Number(ms);
    }
    get epochNanoseconds() { return BigInt(need(this, 'Instant').ns); }
    add(temporalDurationLike) { const s = need(this, 'Instant'); return wrapInst(call('inst_add', s.ns, toDuration(temporalDurationLike))); }
    subtract(temporalDurationLike) { const s = need(this, 'Instant'); return wrapInst(call('inst_sub', s.ns, toDuration(temporalDurationLike))); }
    until(other, options = undefined) {
      const s = need(this, 'Instant');
      const o = toInstantNs(other);
      return wrapDur(call('inst_until', s.ns, o, ...diffOptions(getOptions(options))));
    }
    since(other, options = undefined) {
      const s = need(this, 'Instant');
      const o = toInstantNs(other);
      return wrapDur(call('inst_since', s.ns, o, ...diffOptions(getOptions(options))));
    }
    round(roundTo) {
      const s = need(this, 'Instant');
      if (roundTo === undefined) throw new TypeError('roundTo is required');
      let o;
      if (typeof roundTo === 'string') { o = Object.create(null); o.smallestUnit = roundTo; } else o = getOptions(roundTo);
      const inc = incrementOption(o);
      const mode = modeOption(o);
      const smallest = unitOption(o, 'smallestUnit', 'time', true);
      return wrapInst(call('inst_round', s.ns, '', smallest, inc, mode));
    }
    equals(other) { const s = need(this, 'Instant'); return BigInt(s.ns) === BigInt(toInstantNs(other)); }
    toString(options = undefined) {
      const s = need(this, 'Instant');
      const o = getOptions(options);
      let tz;
      const so = stringOptions(o, () => { tz = o.timeZone; });
      if (tz !== undefined) tz = toTimeZoneId(tz);
      return call('inst_str', s.ns, tz === undefined ? '' : tz, ...so);
    }
    toZonedDateTimeISO(timeZone) { const s = need(this, 'Instant'); return wrapZoned(call('inst_tozdt', s.ns, toTimeZoneId(timeZone))); }
    toJSON() { return call('inst_str', need(this, 'Instant').ns, '', 'auto', '', ''); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'Instant'); return localeString(this, () => call('inst_str', s.ns, '', 'auto', '', ''), locales, options); }
    valueOf() { throw new TypeError('Temporal.Instant cannot be converted to a primitive; use compare()'); }
  }
  proto.Instant = Instant.prototype;
  // ToTemporalTimeZoneIdentifier (ZonedDateTime receivers arrive with that type)
  function toTimeZoneId(tz) {
    const z = brand(tz, 'ZonedDateTime');
    if (z) return z.tz;
    if (typeof tz !== 'string') throw new TypeError('time zone must be a string');
    return call('tz_canon', tz);
  }


  // ---- shared by the plain types ----
  const truncInt = v => {
    const n = +v;
    if (!numIsFinite(n)) throw new RangeError('value must be finite');
    const t = mathTrunc(n);
    return t === 0 ? 0 : t;
  };
  const posInt = v => { const n = truncInt(v); if (n <= 0) throw new RangeError('value must be positive'); return n; };
  function overflowOption(options) {
    const v = options.overflow;
    if (v === undefined) return '';
    const s = toStr(v);
    if (s !== 'constrain' && s !== 'reject') throw new RangeError('invalid overflow ' + s);
    return s;
  }
  function showCalendarOption(options) {
    const v = options.calendarName;
    if (v === undefined) return 'auto';
    const s = toStr(v);
    if (s !== 'auto' && s !== 'always' && s !== 'never' && s !== 'critical') throw new RangeError('invalid calendarName ' + s);
    return s;
  }
  const PLAIN_KINDS = ['PlainDate', 'PlainDateTime', 'PlainMonthDay', 'PlainTime', 'PlainYearMonth', 'ZonedDateTime'];
  const hasTemporalSlot = o => { const s = slots.get(o); return s !== undefined && PLAIN_KINDS.includes(s.kind); };
  function isPartial(o) {
    if (!isObject(o)) return false;
    if (hasTemporalSlot(o)) return false;
    if (o.calendar !== undefined) return false;
    if (o.timeZone !== undefined) return false;
    return true;
  }
  // constructors take an identifier, never an ISO string (ParseTemporal*String is for from/with)
  function ctorId(v, bad) { if (bad.test(v)) throw new RangeError('invalid identifier ' + v); return v; }
  // field-time syntax checks (before later fields' types are read)
  function checkField(n, p) {
    if (n === 'monthCode' && !/^M\d\dL?$/.test(p)) throw new RangeError('invalid monthCode ' + p);
    if (n === 'offset' && !/^[+-]\d\d(?::\d\d(?::\d\d(?:[.,]\d{1,9})?)?|\d\d(?:\d\d(?:[.,]\d{1,9})?)?)?$/.test(p)) throw new RangeError('invalid offset ' + p);
    return p;
  }
  function calendarOf(item) { const c = item.calendar; return c === undefined ? 'iso8601' : toCalendarId(c); }
  function toCalendarId(c) {
    if (isObject(c)) { const s = slots.get(c); if (s && s.cal !== undefined) return s.cal; }
    if (typeof c !== 'string') throw new TypeError('calendar must be a string');
    return call('cal_canon', c);
  }
  const ERA_CALENDARS = new Set(['gregory', 'japanese', 'buddhist', 'roc', 'coptic', 'ethiopic', 'ethioaa', 'islamic', 'islamic-civil',
    'islamic-rgsa', 'islamic-tbla', 'islamic-umalqura', 'persian', 'indian', 'hebrew']);
  // PrepareCalendarFields over a property bag: `want` = [dateFields?, timeFields?]. Values come back as strings for the natives
  function readFields(item, cal, withDate, withTime, partial) {
    const names = [];
    if (withDate) names.push(...(withDate === 'ym' ? ['month', 'monthCode', 'year'] : withDate === 'y' ? ['year'] : ['day', 'month', 'monthCode', 'year']));
    if (withDate && ERA_CALENDARS.has(cal)) names.push('era', 'eraYear');
    if (withTime) names.push('hour', 'microsecond', 'millisecond', 'minute', 'nanosecond', 'second');
    names.sort();
    const out = {};
    let any = false;
    for (const n of names) {
      const v = item[n];
      if (v === undefined) continue;
      any = true;
      switch (n) {
        case 'day': case 'month': out[n] = String(Math.min(posInt(v), 255)); break;
        case 'monthCode': {
          const p = toPrimitive(v, 'string');
          if (typeof p !== 'string') throw new TypeError('monthCode must be a string');
          out[n] = checkField(n, p); break;
        }
        case 'era': out[n] = toStr(v); break;
        default: out[n] = dec(truncInt(v));
      }
    }
    return { out, any };
  }
  const f = (o, k) => (o[k] === undefined ? '' : o[k]);
  const dateParts = o => [f(o, 'era'), f(o, 'eraYear'), f(o, 'year'), f(o, 'month'), f(o, 'monthCode'), f(o, 'day')];
  const timeParts = o => ['hour', 'minute', 'second', 'millisecond', 'microsecond', 'nanosecond'].map(k => f(o, k));
  function requireDate(o, cal) {
    const hasYear = o.year !== undefined || (o.era !== undefined && o.eraYear !== undefined);
    if (!hasYear || (o.month === undefined && o.monthCode === undefined) || o.day === undefined) {
      throw new TypeError('date fields are required');
    }
  }
  const diffGroup = (options, group) => {
    const largest = unitOption(options, 'largestUnit', 'any', false, 'auto');
    const inc = incrementOption(options);
    const mode = modeOption(options);
    const smallest = unitOption(options, 'smallestUnit', 'any', false);
    unitInGroup(largest, group);
    unitInGroup(smallest, group);
    return [largest, smallest, inc, mode];
  };
  function roundOptions(roundTo, group) {
    if (roundTo === undefined) throw new TypeError('roundTo is required');
    let o;
    if (typeof roundTo === 'string') { o = Object.create(null); o.smallestUnit = roundTo; } else o = getOptions(roundTo);
    const inc = incrementOption(o);
    const mode = modeOption(o);
    const smallest = unitOption(o, 'smallestUnit', group, true);
    return ['', smallest, inc, mode];
  }

  // ---- PlainTime ----
  const wrapTime = t => create(proto.PlainTime, { kind: 'PlainTime', t });
  function timeFromRecord(item, options) {
    const names = ['hour', 'microsecond', 'millisecond', 'minute', 'nanosecond', 'second'];
    const r = {}; let any = false;
    for (const n of names) { const v = item[n]; if (v !== undefined) { r[n] = dec(truncInt(v)); any = true; } }
    if (!any) throw new TypeError('time-like has no time properties');
    const ov = overflowOption(getOptions(options));
    return call('t_fields', ov, ...timeParts(r));
  }
  function toTime(item, options) {
    if (isObject(item)) {
      const s = slots.get(item);
      if (s && s.kind === 'PlainTime') { overflowOption(getOptions(options)); return s.t; }
      if (s && (s.kind === 'PlainDateTime')) { overflowOption(getOptions(options)); return call('dt_totime', s.dt); }
      if (s && s.kind === 'ZonedDateTime') { overflowOption(getOptions(options)); return call('dt_totime', s.dt()); }
      return timeFromRecord(item, options);
    }
    if (typeof item !== 'string') throw new TypeError('invalid time');
    const t = call('t_parse', item);
    overflowOption(getOptions(options));
    return t;
  }
  const timeField = (o, i) => +need(o, 'PlainTime').t.split(',')[i];
  class PlainTime {
    constructor(hour = undefined, minute = undefined, second = undefined, millisecond = undefined, microsecond = undefined, nanosecond = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.PlainTime requires 'new'");
      const a = [hour, minute, second, millisecond, microsecond, nanosecond].map(v => (v === undefined ? '0' : dec(truncInt(v))));
      slots.set(this, { kind: 'PlainTime', t: call('t_new', ...a) });
    }
    static from(item, options = undefined) { return wrapTime(toTime(item, options)); }
    static compare(one, two) { const a = toTime(one), b = toTime(two); return +call('t_cmp', a, b); }
    get hour() { return timeField(this, 0); }
    get minute() { return timeField(this, 1); }
    get second() { return timeField(this, 2); }
    get millisecond() { return timeField(this, 3); }
    get microsecond() { return timeField(this, 4); }
    get nanosecond() { return timeField(this, 5); }
    add(temporalDurationLike) { const s = need(this, 'PlainTime'); return wrapTime(call('t_add', s.t, toDuration(temporalDurationLike))); }
    subtract(temporalDurationLike) { const s = need(this, 'PlainTime'); return wrapTime(call('t_sub', s.t, toDuration(temporalDurationLike))); }
    with(temporalTimeLike, options = undefined) {
      const s = need(this, 'PlainTime');
      if (!isPartial(temporalTimeLike)) throw new TypeError('invalid time-like');
      const names = ['hour', 'microsecond', 'millisecond', 'minute', 'nanosecond', 'second'];
      const r = {}; let any = false;
      for (const n of names) { const v = temporalTimeLike[n]; if (v !== undefined) { r[n] = dec(truncInt(v)); any = true; } }
      if (!any) throw new TypeError('time-like has no time properties');
      const ov = overflowOption(getOptions(options));
      return wrapTime(call('t_with', s.t, ov, ...timeParts(r)));
    }
    until(other, options = undefined) {
      const s = need(this, 'PlainTime'); const o = toTime(other);
      return wrapDur(call('t_until', s.t, o, ...diffGroup(getOptions(options), 'time')));
    }
    since(other, options = undefined) {
      const s = need(this, 'PlainTime'); const o = toTime(other);
      return wrapDur(call('t_since', s.t, o, ...diffGroup(getOptions(options), 'time')));
    }
    round(roundTo) { const s = need(this, 'PlainTime'); return wrapTime(call('t_round', s.t, ...roundOptions(roundTo, 'time'))); }
    equals(other) { const s = need(this, 'PlainTime'); return s.t === toTime(other); }
    toString(options = undefined) { const s = need(this, 'PlainTime'); return call('t_str', s.t, ...stringOptions(getOptions(options))); }
    toJSON() { return call('t_str', need(this, 'PlainTime').t, 'auto', '', ''); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'PlainTime'); return localeString(this, () => call('t_str', s.t, 'auto', '', ''), locales, options); }
    valueOf() { throw new TypeError('Temporal.PlainTime cannot be converted to a primitive; use compare()'); }
  }
  proto.PlainTime = PlainTime.prototype;
  const midnight = '0,0,0,0,0,0';
  const toTimeOrMidnight = t => (t === undefined ? midnight : toTime(t));

  // ---- PlainDate ----
  const wrapDate = d => create(proto.PlainDate, { kind: 'PlainDate', d, cal: d.slice(d.lastIndexOf(',') + 1) });
  const dateCal = d => d.slice(d.lastIndexOf(',') + 1);
  function toDate(item, options) {
    if (isObject(item)) {
      const s = slots.get(item);
      if (s && s.kind === 'PlainDate') { overflowOption(getOptions(options)); return s.d; }
      if (s && s.kind === 'PlainDateTime') { overflowOption(getOptions(options)); return call('dt_todate', s.dt); }
      if (s && s.kind === 'ZonedDateTime') { overflowOption(getOptions(options)); return call('dt_todate', s.dt()); }
      const c = calendarOf(item);
      const { out } = readFields(item, c, true, false);
      requireDate(out, c);
      const ov = overflowOption(getOptions(options));
      return call('d_fields', ov, c, ...dateParts(out));
    }
    if (typeof item !== 'string') throw new TypeError('invalid date');
    const d = call('d_parse', item);
    overflowOption(getOptions(options));
    return d;
  }
  const dateGet = (o, p) => call('d_get', need(o, 'PlainDate').d, p);
  const numGet = (o, p) => { const v = dateGet(o, p); return v === '' ? undefined : +v; };
  class PlainDate {
    constructor(isoYear, isoMonth, isoDay, calendar = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.PlainDate requires 'new'");
      const y = truncInt(isoYear), m = truncInt(isoMonth), d = truncInt(isoDay);
      if (calendar === undefined) calendar = 'iso8601';
      if (typeof calendar !== 'string') throw new TypeError('calendar must be a string');
      const c = call('cal_canon', ctorId(calendar, /[^A-Za-z0-9-]|^\d/));
      slots.set(this, { kind: 'PlainDate', d: call('d_new', dec(y), dec(m), dec(d), c), cal: c });
    }
    static from(item, options = undefined) { return wrapDate(toDate(item, options)); }
    static compare(one, two) { const a = toDate(one), b = toDate(two); return +call('d_cmp', a, b); }
    get calendarId() { return need(this, 'PlainDate').cal; }
    get era() { const v = dateGet(this, 'era'); return v === '' ? undefined : v; }
    get eraYear() { return numGet(this, 'eraYear'); }
    get year() { return +dateGet(this, 'year'); }
    get month() { return +dateGet(this, 'month'); }
    get monthCode() { return dateGet(this, 'monthCode'); }
    get day() { return +dateGet(this, 'day'); }
    get dayOfWeek() { return +dateGet(this, 'dayOfWeek'); }
    get dayOfYear() { return +dateGet(this, 'dayOfYear'); }
    get weekOfYear() { return numGet(this, 'weekOfYear'); }
    get yearOfWeek() { return numGet(this, 'yearOfWeek'); }
    get daysInWeek() { return +dateGet(this, 'daysInWeek'); }
    get daysInMonth() { return +dateGet(this, 'daysInMonth'); }
    get daysInYear() { return +dateGet(this, 'daysInYear'); }
    get monthsInYear() { return +dateGet(this, 'monthsInYear'); }
    get inLeapYear() { return dateGet(this, 'inLeapYear') === 'true'; }
    toPlainYearMonth() {
      const s = need(this, 'PlainDate');
      return wrapYM(call('ym_fields', 'constrain', s.cal, '', '', dateGet(this, 'year'), '', dateGet(this, 'monthCode')));
    }
    toPlainMonthDay() {
      const s = need(this, 'PlainDate');
      return wrapMD(call('md_fields', 'constrain', s.cal, '', '', '', '', dateGet(this, 'monthCode'), dateGet(this, 'day')));
    }
    toZonedDateTime(item) {
      const s = need(this, 'PlainDate');
      let tz, time;
      if (isObject(item)) {
        const tzLike = item.timeZone;
        if (tzLike === undefined) tz = toTimeZoneId(item);
        else { tz = toTimeZoneId(tzLike); time = item.plainTime; }
      } else tz = toTimeZoneId(item);
      return wrapZoned(call('d_tozdt', s.d, tz, time === undefined ? '' : toTime(time)));
    }
    add(temporalDurationLike, options = undefined) {
      const s = need(this, 'PlainDate'); const d = toDuration(temporalDurationLike);
      return wrapDate(call('d_add', s.d, d, overflowOption(getOptions(options))));
    }
    subtract(temporalDurationLike, options = undefined) {
      const s = need(this, 'PlainDate'); const d = toDuration(temporalDurationLike);
      return wrapDate(call('d_sub', s.d, d, overflowOption(getOptions(options))));
    }
    with(temporalDateLike, options = undefined) {
      const s = need(this, 'PlainDate');
      if (!isPartial(temporalDateLike)) throw new TypeError('invalid date-like');
      const { out, any } = readFields(temporalDateLike, s.cal, true, false);
      if (!any) throw new TypeError('date-like has no date properties');
      const ov = overflowOption(getOptions(options));
      return wrapDate(call('d_with', s.d, ov, ...dateParts(out)));
    }
    withCalendar(calendar) { const s = need(this, 'PlainDate'); return wrapDate(call('d_withcal', s.d, toCalendarId(calendar))); }
    until(other, options = undefined) {
      const s = need(this, 'PlainDate'); const o = toDate(other);
      if (s.cal !== dateCal(o)) throw new RangeError('calendars must match');
      return wrapDur(call('d_until', s.d, o, ...diffGroup(getOptions(options), 'date')));
    }
    since(other, options = undefined) {
      const s = need(this, 'PlainDate'); const o = toDate(other);
      if (s.cal !== dateCal(o)) throw new RangeError('calendars must match');
      return wrapDur(call('d_since', s.d, o, ...diffGroup(getOptions(options), 'date')));
    }
    equals(other) { const s = need(this, 'PlainDate'); return s.d === toDate(other); }
    toPlainDateTime(temporalTime = undefined) { const s = need(this, 'PlainDate'); const t = toTimeOrMidnight(temporalTime); return wrapDateTime(call('d_todt', s.d, t === midnight ? '' : t)); }
    toString(options = undefined) { const s = need(this, 'PlainDate'); return call('d_str', s.d, showCalendarOption(getOptions(options))); }
    toJSON() { return call('d_str', need(this, 'PlainDate').d, 'auto'); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'PlainDate'); return localeString(this, () => call('d_str', s.d, 'auto'), locales, options); }
    valueOf() { throw new TypeError('Temporal.PlainDate cannot be converted to a primitive; use compare()'); }
  }
  proto.PlainDate = PlainDate.prototype;

  // ---- PlainDateTime ----
  const wrapDateTime = dt => create(proto.PlainDateTime, { kind: 'PlainDateTime', dt, cal: dt.slice(dt.lastIndexOf(',') + 1) });
  function toDateTime(item, options) {
    if (isObject(item)) {
      const s = slots.get(item);
      if (s && s.kind === 'PlainDateTime') { overflowOption(getOptions(options)); return s.dt; }
      if (s && s.kind === 'ZonedDateTime') { overflowOption(getOptions(options)); return s.dt(); }
      if (s && s.kind === 'PlainDate') { overflowOption(getOptions(options)); return call('d_todt', s.d, ''); }
      const c = calendarOf(item);
      const { out } = readFields(item, c, true, true);
      requireDate(out, c);
      const ov = overflowOption(getOptions(options));
      return call('dt_fields', ov, c, ...dateParts(out), ...timeParts(out));
    }
    if (typeof item !== 'string') throw new TypeError('invalid date-time');
    const d = call('dt_parse', item);
    overflowOption(getOptions(options));
    return d;
  }
  const dtGet = (o, p) => call('dt_get', need(o, 'PlainDateTime').dt, p);
  const dtNum = (o, p) => { const v = dtGet(o, p); return v === '' ? undefined : +v; };
  class PlainDateTime {
    constructor(isoYear, isoMonth, isoDay, hour = undefined, minute = undefined, second = undefined, millisecond = undefined,
      microsecond = undefined, nanosecond = undefined, calendar = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.PlainDateTime requires 'new'");
      const y = truncInt(isoYear), m = truncInt(isoMonth), d = truncInt(isoDay);
      const t = [hour, minute, second, millisecond, microsecond, nanosecond].map(v => (v === undefined ? '0' : dec(truncInt(v))));
      if (calendar === undefined) calendar = 'iso8601';
      if (typeof calendar !== 'string') throw new TypeError('calendar must be a string');
      const c = call('cal_canon', ctorId(calendar, /[^A-Za-z0-9-]|^\d/));
      slots.set(this, { kind: 'PlainDateTime', dt: call('dt_new', dec(y), dec(m), dec(d), ...t, c), cal: c });
    }
    static from(item, options = undefined) { return wrapDateTime(toDateTime(item, options)); }
    static compare(one, two) { const a = toDateTime(one), b = toDateTime(two); return +call('dt_cmp', a, b); }
    get calendarId() { return need(this, 'PlainDateTime').cal; }
    get era() { const v = dtGet(this, 'era'); return v === '' ? undefined : v; }
    get eraYear() { return dtNum(this, 'eraYear'); }
    get year() { return +dtGet(this, 'year'); }
    get month() { return +dtGet(this, 'month'); }
    get monthCode() { return dtGet(this, 'monthCode'); }
    get day() { return +dtGet(this, 'day'); }
    get hour() { return +dtGet(this, 'hour'); }
    get minute() { return +dtGet(this, 'minute'); }
    get second() { return +dtGet(this, 'second'); }
    get millisecond() { return +dtGet(this, 'millisecond'); }
    get microsecond() { return +dtGet(this, 'microsecond'); }
    get nanosecond() { return +dtGet(this, 'nanosecond'); }
    get dayOfWeek() { return +dtGet(this, 'dayOfWeek'); }
    get dayOfYear() { return +dtGet(this, 'dayOfYear'); }
    get weekOfYear() { return dtNum(this, 'weekOfYear'); }
    get yearOfWeek() { return dtNum(this, 'yearOfWeek'); }
    get daysInWeek() { return +dtGet(this, 'daysInWeek'); }
    get daysInMonth() { return +dtGet(this, 'daysInMonth'); }
    get daysInYear() { return +dtGet(this, 'daysInYear'); }
    get monthsInYear() { return +dtGet(this, 'monthsInYear'); }
    get inLeapYear() { return dtGet(this, 'inLeapYear') === 'true'; }
    with(temporalDateTimeLike, options = undefined) {
      const s = need(this, 'PlainDateTime');
      if (!isPartial(temporalDateTimeLike)) throw new TypeError('invalid date-time-like');
      const { out, any } = readFields(temporalDateTimeLike, s.cal, true, true);
      if (!any) throw new TypeError('date-time-like has no properties');
      const ov = overflowOption(getOptions(options));
      return wrapDateTime(call('dt_with', s.dt, ov, ...dateParts(out), ...timeParts(out)));
    }
    withPlainTime(plainTime = undefined) {
      const s = need(this, 'PlainDateTime');
      return wrapDateTime(call('dt_withtime', s.dt, plainTime === undefined ? '' : toTime(plainTime)));
    }
    withCalendar(calendar) { const s = need(this, 'PlainDateTime'); return wrapDateTime(call('dt_withcal', s.dt, toCalendarId(calendar))); }
    add(temporalDurationLike, options = undefined) {
      const s = need(this, 'PlainDateTime'); const d = toDuration(temporalDurationLike);
      return wrapDateTime(call('dt_add', s.dt, d, overflowOption(getOptions(options))));
    }
    subtract(temporalDurationLike, options = undefined) {
      const s = need(this, 'PlainDateTime'); const d = toDuration(temporalDurationLike);
      return wrapDateTime(call('dt_sub', s.dt, d, overflowOption(getOptions(options))));
    }
    until(other, options = undefined) {
      const s = need(this, 'PlainDateTime'); const o = toDateTime(other);
      if (s.cal !== dateCal(o)) throw new RangeError('calendars must match');
      return wrapDur(call('dt_until', s.dt, o, ...diffGroup(getOptions(options), 'datetime')));
    }
    since(other, options = undefined) {
      const s = need(this, 'PlainDateTime'); const o = toDateTime(other);
      if (s.cal !== dateCal(o)) throw new RangeError('calendars must match');
      return wrapDur(call('dt_since', s.dt, o, ...diffGroup(getOptions(options), 'datetime')));
    }
    round(roundTo) { const s = need(this, 'PlainDateTime'); return wrapDateTime(call('dt_round', s.dt, ...roundOptions(roundTo, 'datetime'))); }
    equals(other) { const s = need(this, 'PlainDateTime'); return s.dt === toDateTime(other); }
    toString(options = undefined) {
      const s = need(this, 'PlainDateTime');
      const o = getOptions(options);
      const cn = showCalendarOption(o);
      return call('dt_str', s.dt, cn, ...stringOptions(o));
    }
    toJSON() { return call('dt_str', need(this, 'PlainDateTime').dt, 'auto', 'auto', '', ''); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'PlainDateTime'); return localeString(this, () => call('dt_str', s.dt, 'auto', 'auto', '', ''), locales, options); }
    valueOf() { throw new TypeError('Temporal.PlainDateTime cannot be converted to a primitive; use compare()'); }
    toZonedDateTime(timeZone, options = undefined) {
      const s = need(this, 'PlainDateTime');
      const tz = toTimeZoneId(timeZone);
      const d = disambiguationOption(getOptions(options));
      return wrapZoned(call('dt_tozdt', s.dt, tz, d));
    }
    toPlainDate() { return wrapDate(call('dt_todate', need(this, 'PlainDateTime').dt)); }
    toPlainTime() { return wrapTime(call('dt_totime', need(this, 'PlainDateTime').dt)); }
  }
  proto.PlainDateTime = PlainDateTime.prototype;


  // ---- options / bags for zoned and relativeTo ----
  function disambiguationOption(options) {
    const v = options.disambiguation;
    if (v === undefined) return '';
    const s = toStr(v);
    if (!['compatible', 'earlier', 'later', 'reject'].includes(s)) throw new RangeError('invalid disambiguation ' + s);
    return s;
  }
  function offsetOption(options, dflt) {
    const v = options.offset;
    if (v === undefined) return dflt;
    const s = toStr(v);
    if (!['use', 'prefer', 'ignore', 'reject'].includes(s)) throw new RangeError('invalid offset ' + s);
    return s;
  }
  function choiceOption(options, key, allowed, dflt) {
    const v = options[key];
    if (v === undefined) return dflt;
    const s = toStr(v);
    if (!allowed.includes(s)) throw new RangeError('invalid ' + key + ' ' + s);
    return s;
  }
  // PrepareCalendarFields for the zoned/relativeTo bag: date + time + offset + timeZone, alphabetical
  function readZonedBag(item, cal, needTz) {
    const names = ['day', 'month', 'monthCode', 'year', 'hour', 'microsecond', 'millisecond', 'minute', 'nanosecond', 'second', 'offset', 'timeZone'];
    if (ERA_CALENDARS.has(cal)) names.push('era', 'eraYear');
    names.sort();
    const out = {};
    for (const n of names) {
      const v = item[n];
      if (v === undefined) continue;
      switch (n) {
        case 'day': case 'month': out[n] = String(Math.min(posInt(v), 255)); break;
        case 'monthCode': {
          const p = toPrimitive(v, 'string');
          if (typeof p !== 'string') throw new TypeError('monthCode must be a string');
          out[n] = checkField(n, p); break;
        }
        case 'era': out[n] = toStr(v); break;
        case 'offset': {
          const p = toPrimitive(v, 'string');
          if (typeof p !== 'string') throw new TypeError('offset must be a string');
          out[n] = checkField(n, p); break;
        }
        case 'timeZone': out[n] = toTimeZoneId(v); break;
        default: out[n] = dec(truncInt(v));
      }
    }
    if (needTz && out.timeZone === undefined) throw new TypeError('timeZone is required');
    requireDate(out, cal);
    return out;
  }
  function toRelativeTo(v) {
    if (v === undefined) return '';
    if (isObject(v)) {
      const s = slots.get(v);
      if (s && s.kind === 'ZonedDateTime') return 'z:' + s.z;
      if (s && s.kind === 'PlainDate') return 'p:' + s.d;
      if (s && s.kind === 'PlainDateTime') return 'p:' + call('dt_todate', s.dt);
      const cal = calendarOf(v);
      const out = readZonedBag(v, cal, false);
      if (out.timeZone === undefined) return 'p:' + call('d_fields', 'constrain', cal, ...dateParts(out));
      return 'z:' + call('z_fields', 'constrain', 'compatible', 'reject', cal, out.timeZone, f(out, 'offset'), ...dateParts(out), ...timeParts(out));
    }
    if (typeof v !== 'string') throw new TypeError('relativeTo must be an object or a string');
    return call('rel_parse', v);
  }
  const wrapZoned = z => {
    const p = z.split('|'), ns = p[0], tz = p[1], cal = p[2]; // indexed: user patches of the array iterator must not be observable
    return create(proto.ZonedDateTime, { kind: 'ZonedDateTime', z, ns, tz, cal, dt: () => call('z_todt', z) });
  };
  function toZoned(item, options) {
    if (isObject(item)) {
      const s = slots.get(item);
      if (s && s.kind === 'ZonedDateTime') {
        const o = getOptions(options);
        disambiguationOption(o); offsetOption(o, 'reject'); overflowOption(o);
        return s.z;
      }
      const cal = calendarOf(item);
      const out = readZonedBag(item, cal, true);
      const o = getOptions(options);
      const d = disambiguationOption(o);
      const off = offsetOption(o, 'reject');
      const ov = overflowOption(o);
      return call('z_fields', ov, d, off, cal, out.timeZone, f(out, 'offset'), ...dateParts(out), ...timeParts(out));
    }
    if (typeof item !== 'string') throw new TypeError('invalid zoned date-time');
    call('z_parse', item, '', 'ignore'); // syntax first; an offset mismatch is judged under the offset option
    const o = getOptions(options);
    const d = disambiguationOption(o);
    const off = offsetOption(o, 'reject');
    overflowOption(o);
    return call('z_parse', item, d, off);
  }
  const zGet = (o, p) => call('z_get', need(o, 'ZonedDateTime').z, p);
  const zNum = (o, p) => { const v = zGet(o, p); return v === '' ? undefined : +v; };

  // ---- PlainYearMonth ----
  const wrapYM = ym => create(proto.PlainYearMonth, { kind: 'PlainYearMonth', ym, cal: ym.slice(ym.lastIndexOf(',') + 1) });
  function toYM(item, options) {
    if (isObject(item)) {
      const s = slots.get(item);
      if (s && s.kind === 'PlainYearMonth') { overflowOption(getOptions(options)); return s.ym; }
      const c = calendarOf(item);
      const { out } = readFields(item, c, 'ym', false);
      if ((out.year === undefined && !(out.era !== undefined && out.eraYear !== undefined)) || (out.month === undefined && out.monthCode === undefined)) throw new TypeError('year-month fields are required');
      const ov = overflowOption(getOptions(options));
      return call('ym_fields', ov, c, f(out, 'era'), f(out, 'eraYear'), f(out, 'year'), f(out, 'month'), f(out, 'monthCode'));
    }
    if (typeof item !== 'string') throw new TypeError('invalid year-month');
    const r = call('ym_parse', item);
    overflowOption(getOptions(options));
    return r;
  }
  const ymGet = (o, p) => call('ym_get', need(o, 'PlainYearMonth').ym, p);
  class PlainYearMonth {
    constructor(isoYear, isoMonth, calendar = undefined, referenceISODay = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.PlainYearMonth requires 'new'");
      if (referenceISODay === undefined) referenceISODay = 1;
      const y = truncInt(isoYear), m = truncInt(isoMonth);
      if (calendar === undefined) calendar = 'iso8601';
      if (typeof calendar !== 'string') throw new TypeError('calendar must be a string');
      const c = call('cal_canon', ctorId(calendar, /[^A-Za-z0-9-]|^\d/));
      const d = truncInt(referenceISODay);
      slots.set(this, { kind: 'PlainYearMonth', ym: call('ym_new', dec(y), dec(m), dec(d), c), cal: c });
    }
    static from(item, options = undefined) { return wrapYM(toYM(item, options)); }
    static compare(one, two) { const a = toYM(one), b = toYM(two); return +call('ym_cmp', a, b); }
    get calendarId() { return need(this, 'PlainYearMonth').cal; }
    get era() { const v = ymGet(this, 'era'); return v === '' ? undefined : v; }
    get eraYear() { const v = ymGet(this, 'eraYear'); return v === '' ? undefined : +v; }
    get year() { return +ymGet(this, 'year'); }
    get month() { return +ymGet(this, 'month'); }
    get monthCode() { return ymGet(this, 'monthCode'); }
    get daysInYear() { return +ymGet(this, 'daysInYear'); }
    get daysInMonth() { return +ymGet(this, 'daysInMonth'); }
    get monthsInYear() { return +ymGet(this, 'monthsInYear'); }
    get inLeapYear() { return ymGet(this, 'inLeapYear') === 'true'; }
    with(temporalYearMonthLike, options = undefined) {
      const s = need(this, 'PlainYearMonth');
      if (!isPartial(temporalYearMonthLike)) throw new TypeError('invalid year-month-like');
      const { out, any } = readFields(temporalYearMonthLike, s.cal, 'ym', false);
      delete out.day;
      if (out.year === undefined && out.month === undefined && out.monthCode === undefined && out.era === undefined && out.eraYear === undefined) throw new TypeError('year-month-like has no properties');
      const ov = overflowOption(getOptions(options));
      return wrapYM(call('ym_with', s.ym, ov, f(out, 'era'), f(out, 'eraYear'), f(out, 'year'), f(out, 'month'), f(out, 'monthCode')));
    }
    add(temporalDurationLike, options = undefined) {
      const s = need(this, 'PlainYearMonth'); const d = toDuration(temporalDurationLike);
      return wrapYM(call('ym_add', s.ym, d, overflowOption(getOptions(options))));
    }
    subtract(temporalDurationLike, options = undefined) {
      const s = need(this, 'PlainYearMonth'); const d = toDuration(temporalDurationLike);
      return wrapYM(call('ym_sub', s.ym, d, overflowOption(getOptions(options))));
    }
    until(other, options = undefined) {
      const s = need(this, 'PlainYearMonth'); const o = toYM(other);
      if (s.cal !== dateCal(o)) throw new RangeError('calendars must match');
      return wrapDur(call('ym_until', s.ym, o, ...diffGroup(getOptions(options), 'date')));
    }
    since(other, options = undefined) {
      const s = need(this, 'PlainYearMonth'); const o = toYM(other);
      if (s.cal !== dateCal(o)) throw new RangeError('calendars must match');
      return wrapDur(call('ym_since', s.ym, o, ...diffGroup(getOptions(options), 'date')));
    }
    equals(other) { const s = need(this, 'PlainYearMonth'); return s.ym === toYM(other); }
    toString(options = undefined) { const s = need(this, 'PlainYearMonth'); return call('ym_str', s.ym, showCalendarOption(getOptions(options))); }
    toJSON() { return call('ym_str', need(this, 'PlainYearMonth').ym, 'auto'); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'PlainYearMonth'); return localeString(this, () => call('ym_str', s.ym, 'auto'), locales, options); }
    valueOf() { throw new TypeError('Temporal.PlainYearMonth cannot be converted to a primitive; use compare()'); }
    toPlainDate(item) {
      const s = need(this, 'PlainYearMonth');
      if (!isObject(item)) throw new TypeError('item must be an object');
      const d = item.day;
      if (d === undefined) throw new TypeError('day is required');
      return wrapDate(call('ym_todate', s.ym, String(posInt(d))));
    }
  }
  proto.PlainYearMonth = PlainYearMonth.prototype;

  // ---- PlainMonthDay ----
  const wrapMD = md => create(proto.PlainMonthDay, { kind: 'PlainMonthDay', md, cal: md.slice(md.lastIndexOf(',') + 1) });
  function toMD(item, options) {
    if (isObject(item)) {
      const s = slots.get(item);
      if (s && s.kind === 'PlainMonthDay') { overflowOption(getOptions(options)); return s.md; }
      const c = calendarOf(item);
      const { out } = readFields(item, c, true, false);
      if (out.day === undefined || (out.month === undefined && out.monthCode === undefined)) throw new TypeError('month-day fields are required');
      // the year only decides leap-ness (a 400-year cycle), it is not range checked
      if (c === 'iso8601' && out.year !== undefined) out.year = String(2000 + Number(((BigInt(out.year) % 400n) + 400n) % 400n));
      const ov = overflowOption(getOptions(options));
      return call('md_fields', ov, c, ...dateParts(out));
    }
    if (typeof item !== 'string') throw new TypeError('invalid month-day');
    const r = call('md_parse', item);
    overflowOption(getOptions(options));
    return r;
  }
  const mdGet = (o, p) => call('md_get', need(o, 'PlainMonthDay').md, p);
  class PlainMonthDay {
    constructor(isoMonth, isoDay, calendar = undefined, referenceISOYear = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.PlainMonthDay requires 'new'");
      if (referenceISOYear === undefined) referenceISOYear = 1972;
      const m = truncInt(isoMonth), d = truncInt(isoDay);
      if (calendar === undefined) calendar = 'iso8601';
      if (typeof calendar !== 'string') throw new TypeError('calendar must be a string');
      const c = call('cal_canon', ctorId(calendar, /[^A-Za-z0-9-]|^\d/));
      const y = truncInt(referenceISOYear);
      slots.set(this, { kind: 'PlainMonthDay', md: call('md_new', dec(y), dec(m), dec(d), c), cal: c });
    }
    static from(item, options = undefined) { return wrapMD(toMD(item, options)); }
    get calendarId() { return need(this, 'PlainMonthDay').cal; }
    get monthCode() { return mdGet(this, 'monthCode'); }
    get day() { return +mdGet(this, 'day'); }
    with(temporalMonthDayLike, options = undefined) {
      const s = need(this, 'PlainMonthDay');
      if (!isPartial(temporalMonthDayLike)) throw new TypeError('invalid month-day-like');
      const { out, any } = readFields(temporalMonthDayLike, s.cal, true, false);
      if (!any) throw new TypeError('month-day-like has no properties');
      const ov = overflowOption(getOptions(options));
      return wrapMD(call('md_with', s.md, ov, ...dateParts(out)));
    }
    equals(other) { const s = need(this, 'PlainMonthDay'); return s.md === toMD(other); }
    toString(options = undefined) { const s = need(this, 'PlainMonthDay'); return call('md_str', s.md, showCalendarOption(getOptions(options))); }
    toJSON() { return call('md_str', need(this, 'PlainMonthDay').md, 'auto'); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'PlainMonthDay'); return localeString(this, () => call('md_str', s.md, 'auto'), locales, options); }
    valueOf() { throw new TypeError('Temporal.PlainMonthDay cannot be converted to a primitive'); }
    toPlainDate(item) {
      const s = need(this, 'PlainMonthDay');
      if (!isObject(item)) throw new TypeError('item must be an object');
      const { out } = readFields(item, s.cal, 'y', false);
      if (out.year === undefined && !(out.era !== undefined && out.eraYear !== undefined)) throw new TypeError('year is required');
      return wrapDate(call('md_todate', s.md, f(out, 'era'), f(out, 'eraYear'), f(out, 'year')));
    }
  }
  proto.PlainMonthDay = PlainMonthDay.prototype;

  // ---- ZonedDateTime ----
  class ZonedDateTime {
    constructor(epochNanoseconds, timeZone, calendar = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Temporal.ZonedDateTime requires 'new'");
      const ns = toBigInt(epochNanoseconds);
      if (typeof timeZone !== 'string') throw new TypeError('timeZone must be a string');
      const tz = call('tz_canon', ctorId(timeZone, /\[|^[+-]?\d{4,}-?\d\d-?\d\d/));
      if (calendar === undefined) calendar = 'iso8601';
      if (typeof calendar !== 'string') throw new TypeError('calendar must be a string');
      const c = call('cal_canon', ctorId(calendar, /[^A-Za-z0-9-]|^\d/));
      const z = call('z_new', ns.toString(), tz, c);
      const p = z.split('|'), n = p[0], t = p[1], k = p[2];
      slots.set(this, { kind: 'ZonedDateTime', z, ns: n, tz: t, cal: k, dt: () => call('z_todt', z) });
    }
    static from(item, options = undefined) { return wrapZoned(toZoned(item, options)); }
    static compare(one, two) {
      const a = BigInt(toZoned(one).split('|')[0]), b = BigInt(toZoned(two).split('|')[0]);
      return a < b ? -1 : a > b ? 1 : 0;
    }
    get calendarId() { return need(this, 'ZonedDateTime').cal; }
    get timeZoneId() { return need(this, 'ZonedDateTime').tz; }
    get era() { const v = zGet(this, 'era'); return v === '' ? undefined : v; }
    get eraYear() { return zNum(this, 'eraYear'); }
    get year() { return +zGet(this, 'year'); }
    get month() { return +zGet(this, 'month'); }
    get monthCode() { return zGet(this, 'monthCode'); }
    get day() { return +zGet(this, 'day'); }
    get hour() { return +zGet(this, 'hour'); }
    get minute() { return +zGet(this, 'minute'); }
    get second() { return +zGet(this, 'second'); }
    get millisecond() { return +zGet(this, 'millisecond'); }
    get microsecond() { return +zGet(this, 'microsecond'); }
    get nanosecond() { return +zGet(this, 'nanosecond'); }
    get epochMilliseconds() { return +zGet(this, 'epochMilliseconds'); }
    get epochNanoseconds() { return BigInt(need(this, 'ZonedDateTime').ns); }
    get dayOfWeek() { return +zGet(this, 'dayOfWeek'); }
    get dayOfYear() { return +zGet(this, 'dayOfYear'); }
    get weekOfYear() { return zNum(this, 'weekOfYear'); }
    get yearOfWeek() { return zNum(this, 'yearOfWeek'); }
    get hoursInDay() { return +zGet(this, 'hoursInDay'); }
    get daysInWeek() { return +zGet(this, 'daysInWeek'); }
    get daysInMonth() { return +zGet(this, 'daysInMonth'); }
    get daysInYear() { return +zGet(this, 'daysInYear'); }
    get monthsInYear() { return +zGet(this, 'monthsInYear'); }
    get inLeapYear() { return zGet(this, 'inLeapYear') === 'true'; }
    get offsetNanoseconds() { return +zGet(this, 'offsetNanoseconds'); }
    get offset() { return zGet(this, 'offset'); }
    with(temporalZonedDateTimeLike, options = undefined) {
      const s = need(this, 'ZonedDateTime');
      if (!isPartial(temporalZonedDateTimeLike)) throw new TypeError('invalid zoned date-time-like');
      const names = ['day', 'month', 'monthCode', 'year', 'hour', 'microsecond', 'millisecond', 'minute', 'nanosecond', 'second', 'offset'];
      if (ERA_CALENDARS.has(s.cal)) names.push('era', 'eraYear');
      names.sort();
      const out = {}; let any = false;
      for (const n of names) {
        const v = temporalZonedDateTimeLike[n];
        if (v === undefined) continue;
        any = true;
        if (n === 'day' || n === 'month') out[n] = String(Math.min(posInt(v), 255));
        else if (n === 'monthCode' || n === 'offset') {
          const p = toPrimitive(v, 'string');
          if (typeof p !== 'string') throw new TypeError(n + ' must be a string');
          out[n] = checkField(n, p);
        } else if (n === 'era') out[n] = toStr(v);
        else out[n] = dec(truncInt(v));
      }
      if (!any) throw new TypeError('zoned date-time-like has no properties');
      const o = getOptions(options);
      const d = disambiguationOption(o);
      const off = offsetOption(o, 'prefer');
      const ov = overflowOption(o);
      return wrapZoned(call('z_with', s.z, ov, d, off, f(out, 'offset'), ...dateParts(out), ...timeParts(out)));
    }
    withPlainTime(plainTime = undefined) {
      const s = need(this, 'ZonedDateTime');
      return wrapZoned(call('z_withtime', s.z, plainTime === undefined ? '' : toTime(plainTime)));
    }
    withTimeZone(timeZone) { const s = need(this, 'ZonedDateTime'); return wrapZoned(call('z_withtz', s.z, toTimeZoneId(timeZone))); }
    withCalendar(calendar) { const s = need(this, 'ZonedDateTime'); return wrapZoned(call('z_withcal', s.z, toCalendarId(calendar))); }
    add(temporalDurationLike, options = undefined) {
      const s = need(this, 'ZonedDateTime'); const d = toDuration(temporalDurationLike);
      return wrapZoned(call('z_add', s.z, d, overflowOption(getOptions(options))));
    }
    subtract(temporalDurationLike, options = undefined) {
      const s = need(this, 'ZonedDateTime'); const d = toDuration(temporalDurationLike);
      return wrapZoned(call('z_sub', s.z, d, overflowOption(getOptions(options))));
    }
    until(other, options = undefined) {
      const s = need(this, 'ZonedDateTime'); const o = toZoned(other);
      if (s.cal !== o.split('|')[2]) throw new RangeError('calendars must match');
      return wrapDur(call('z_until', s.z, o, ...diffGroup(getOptions(options), 'datetime')));
    }
    since(other, options = undefined) {
      const s = need(this, 'ZonedDateTime'); const o = toZoned(other);
      if (s.cal !== o.split('|')[2]) throw new RangeError('calendars must match');
      return wrapDur(call('z_since', s.z, o, ...diffGroup(getOptions(options), 'datetime')));
    }
    round(roundTo) { const s = need(this, 'ZonedDateTime'); return wrapZoned(call('z_round', s.z, ...roundOptions(roundTo, 'datetime'))); }
    equals(other) { const s = need(this, 'ZonedDateTime'); return call('z_equals', s.z, toZoned(other)) === 'true'; }
    toString(options = undefined) {
      const s = need(this, 'ZonedDateTime');
      const o = getOptions(options);
      const cn = showCalendarOption(o);
      const digits = digitsOption(o);
      const off = choiceOption(o, 'offset', ['auto', 'never'], 'auto');
      const mode = modeOption(o);
      const unit = unitOption(o, 'smallestUnit', null, false);
      const tzn = choiceOption(o, 'timeZoneName', ['auto', 'never', 'critical'], 'auto');
      unitInGroup(unit, 'time');
      if (unit === 'hour') throw new RangeError('smallestUnit must be minute or smaller');
      return call('z_str', s.z, cn, off, tzn, digits, unit, mode);
    }
    toJSON() { return call('z_str', need(this, 'ZonedDateTime').z, 'auto', 'auto', 'auto', 'auto', '', ''); }
    toLocaleString(locales = undefined, options = undefined) { const s = need(this, 'ZonedDateTime'); return zonedLocaleString(this, s, locales, options); }
    valueOf() { throw new TypeError('Temporal.ZonedDateTime cannot be converted to a primitive; use compare()'); }
    startOfDay() { const s = need(this, 'ZonedDateTime'); return wrapZoned(call('z_start', s.z)); }
    getTimeZoneTransition(directionParam) {
      const s = need(this, 'ZonedDateTime');
      if (directionParam === undefined) throw new TypeError('directionParam is required');
      let o;
      if (typeof directionParam === 'string') { o = Object.create(null); o.direction = directionParam; } else o = getOptions(directionParam);
      const d = o.direction;
      if (d === undefined) throw new RangeError('direction is required');
      const ds = toStr(d);
      if (ds !== 'next' && ds !== 'previous') throw new RangeError('invalid direction ' + ds);
      const r = call('z_transition', s.z, ds);
      return r === '' ? null : wrapZoned(r);
    }
    toInstant() { return wrapInst(need(this, 'ZonedDateTime').ns); }
    toPlainDate() { return wrapDate(call('z_todate', need(this, 'ZonedDateTime').z)); }
    toPlainTime() { return wrapTime(call('z_totime', need(this, 'ZonedDateTime').z)); }
    toPlainDateTime() { return wrapDateTime(call('z_todt', need(this, 'ZonedDateTime').z)); }
  }
  proto.ZonedDateTime = ZonedDateTime.prototype;


  // ---- Intl.DateTimeFormat integration ----
  const dtfMs = (y, mo, d, h, mi, s, ms) => { const x = new Date(0); x.setUTCFullYear(y, mo - 1, d); x.setUTCHours(h, mi, s, ms); return x.getTime(); };
  const floorMs = ns => { const n = BigInt(ns); let m = n / 1000000n; if (n % 1000000n < 0n) m -= 1n; return Number(m); };
  function fmtInfo(x) {
    const s = isObject(x) ? slots.get(x) : undefined;
    if (!s) return undefined;
    switch (s.kind) {
      case 'Instant': return { kind: 'Instant', ms: floorMs(s.ns), cal: 'iso8601' };
      case 'ZonedDateTime': return { kind: 'ZonedDateTime', ms: floorMs(s.ns), cal: s.cal, tz: s.tz, allowZoned: fmtZoned };
      case 'PlainDate': { const [y, m, d] = s.d.split(','); return { kind: 'PlainDate', ms: dtfMs(+y, +m, +d, 0, 0, 0, 0), cal: s.cal }; }
      case 'PlainDateTime': { const a = s.dt.split(','); return { kind: 'PlainDateTime', ms: dtfMs(+a[0], +a[1], +a[2], +a[3], +a[4], +a[5], +a[6]), cal: s.cal }; }
      case 'PlainTime': { const a = s.t.split(','); return { kind: 'PlainTime', ms: dtfMs(1970, 1, 1, +a[0], +a[1], +a[2], +a[3]), cal: 'iso8601' }; }
      case 'PlainYearMonth': { const [y, m, d] = s.ym.split(','); return { kind: 'PlainYearMonth', ms: dtfMs(+y, +m, +d, 0, 0, 0, 0), cal: s.cal }; }
      case 'PlainMonthDay': { const [y, m, d] = s.md.split(','); return { kind: 'PlainMonthDay', ms: dtfMs(+y, +m, +d, 0, 0, 0, 0), cal: s.cal }; }
    }
    return undefined;
  }
  let fmtZoned = false;
  Object.defineProperty(globalThis, '__thaw_temporal_duration', {
    value: x => { const s = isObject(x) ? slots.get(x) : undefined; return s && s.kind === 'Duration' ? s.f.split(',').map(Number) : undefined; },
    writable: true, enumerable: false, configurable: true,
  });
  Object.defineProperty(globalThis, '__thaw_temporal_fmt', { value: fmtInfo, writable: true, enumerable: false, configurable: true });
  function localeString(self, iso, locales, options) {
    if (typeof Intl === 'undefined' || typeof Intl.DateTimeFormat !== 'function') return iso();
    const dtf = new Intl.DateTimeFormat(locales, options);
    return dtf.format(self);
  }
  function zonedLocaleString(self, s, locales, options) {
    if (typeof Intl === 'undefined' || typeof Intl.DateTimeFormat !== 'function') return call('z_str', s.z, 'auto', 'auto', 'auto', 'auto', '', '');
    if (options !== undefined && options !== null && options.timeZone !== undefined) throw new TypeError('timeZone option is not allowed');
    const opts = Object.assign({}, options === undefined ? {} : Object(options), { timeZone: s.tz });
    const dtf = new Intl.DateTimeFormat(locales, opts);
    fmtZoned = true;
    try { return dtf.format(self); } finally { fmtZoned = false; }
  }

  // ---- Now ----
  const Now = {};
  const defineMethods = (target, methods) => {
    for (const [k, v] of Object.entries(methods)) {
      Object.defineProperty(target, k, { value: v, writable: true, enumerable: false, configurable: true });
    }
  };
  defineMethods(Now, {
    instant() { return wrapInst(call('now_ns')); },
    timeZoneId() { return call('now_tz'); },
    plainDateTimeISO(timeZone = undefined) { return wrapDateTime(call('now_dt', timeZone === undefined ? '' : toTimeZoneId(timeZone))); },
    plainDateISO(timeZone = undefined) {
      return wrapDate(call('dt_todate', call('now_dt', timeZone === undefined ? '' : toTimeZoneId(timeZone))));
    },
    zonedDateTimeISO(timeZone = undefined) { return wrapZoned(call('now_z', timeZone === undefined ? '' : toTimeZoneId(timeZone))); },
    plainTimeISO(timeZone = undefined) {
      return wrapTime(call('dt_totime', call('now_dt', timeZone === undefined ? '' : toTimeZoneId(timeZone))));
    },
  });
  // method shorthand has no [[Construct]] and the right name/length; Object.entries keeps both

  const Temporal = {};
  const tag = (o, name) => Object.defineProperty(o, Symbol.toStringTag, { value: name, writable: false, enumerable: false, configurable: true });
  for (const [name, C] of [['Duration', Duration], ['Instant', Instant], ['PlainTime', PlainTime], ['PlainDate', PlainDate], ['PlainDateTime', PlainDateTime], ['PlainYearMonth', PlainYearMonth], ['PlainMonthDay', PlainMonthDay], ['ZonedDateTime', ZonedDateTime]]) {
    tag(C.prototype, 'Temporal.' + name);
    Object.defineProperty(Temporal, name, { value: C, writable: true, enumerable: false, configurable: true });
  }
  tag(Now, 'Temporal.Now');
  Object.defineProperty(Temporal, 'Now', { value: Now, writable: true, enumerable: false, configurable: true });
  tag(Temporal, 'Temporal');
  Object.defineProperty(globalThis, 'Temporal', { value: Temporal, writable: true, enumerable: false, configurable: true });
  delete globalThis.__thaw_temporal;
})();
