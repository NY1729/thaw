// Temporal (TC39 proposal; Duration, Instant, Now, PlainTime, PlainDate, PlainDateTime). The arithmetic, parsing,
// rounding and formatting live in temporal_rs (temporal.rs, `__thaw_temporal(op, ...strings)`); this file is the
// JS surface: brand checks, argument coercion and option reading in the order the spec makes observable.
(function () {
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
    if (!Number.isFinite(n) || Math.trunc(n) !== n) throw new RangeError('value must be an integer');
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
    if (group === 'time' && !TIME_UNITS.includes(u)) throw new RangeError('invalid unit ' + v);
    if (group === 'date' && !DATE_UNITS.includes(u)) throw new RangeError('invalid unit ' + v);
    return u;
  }
  function incrementOption(options) {
    let v = options.roundingIncrement;
    if (v === undefined) return '';
    v = +v;
    if (!Number.isFinite(v)) throw new RangeError('invalid roundingIncrement');
    v = Math.trunc(v);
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
    if (!Number.isFinite(v)) throw new RangeError('invalid fractionalSecondDigits');
    const d = Math.floor(v);
    if (d < 0 || d > 9) throw new RangeError('invalid fractionalSecondDigits');
    return String(d);
  }
  // GetTemporalRelativeToOption: only reads the property here; a relativeTo value is applied by the date types
  function relativeToOption(options) { return options.relativeTo; }

  // [precision, smallestUnit, roundingMode] for toString of a time-bearing type (digits, rounding, unit read in spec order)
  function stringOptions(options) {
    const digits = digitsOption(options);
    const mode = modeOption(options);
    const unit = unitOption(options, 'smallestUnit', 'time', false);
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
  const wrapDur = f => create(proto.Duration, { kind: 'Duration', f });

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
      relativeToOption(getOptions(options));
      return +call('dur_cmp', a, b);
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
      relativeToOption(o);
      const inc = incrementOption(o);
      const mode = modeOption(o);
      const smallest = unitOption(o, 'smallestUnit', 'datetime', false);
      if (largest === '' && smallest === '') throw new RangeError('at least one of smallestUnit or largestUnit is required');
      return wrapDur(call('dur_round', s.f, largest, smallest, inc, mode));
    }
    total(totalOf) {
      const s = need(this, 'Duration');
      if (totalOf === undefined) throw new TypeError('totalOf is required');
      let o;
      if (typeof totalOf === 'string') { o = Object.create(null); o.unit = totalOf; } else o = getOptions(totalOf);
      relativeToOption(o);
      const unit = unitOption(o, 'unit', 'datetime', true);
      return +call('dur_total', s.f, unit);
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
    const largest = unitOption(options, 'largestUnit', 'time', false, 'auto');
    const inc = incrementOption(options);
    const mode = modeOption(options);
    const smallest = unitOption(options, 'smallestUnit', 'time', false);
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
      if (!Number.isFinite(n) || Math.trunc(n) !== n) throw new RangeError('epoch milliseconds must be an integer');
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
      let tz = o.timeZone;
      const so = stringOptions(o);
      if (tz !== undefined) tz = toTimeZoneId(tz);
      return call('inst_str', s.ns, tz === undefined ? '' : tz, ...so);
    }
    toJSON() { return call('inst_str', need(this, 'Instant').ns, '', 'auto', '', ''); }
    toLocaleString(locales = undefined, options = undefined) { return call('inst_str', need(this, 'Instant').ns, '', 'auto', '', ''); }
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
    if (!Number.isFinite(n)) throw new RangeError('value must be finite');
    const t = Math.trunc(n);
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
  function toCalendarId(c) {
    if (isObject(c)) { const s = slots.get(c); if (s && s.cal !== undefined) return s.cal; }
    if (typeof c !== 'string') throw new TypeError('calendar must be a string');
    return call('cal_canon', c);
  }
  const ERA_CALENDARS = new Set(['gregory', 'japanese', 'buddhist', 'roc', 'coptic', 'ethiopic', 'ethioaa', 'islamic', 'islamic-civil',
    'islamic-rgsa', 'islamic-tbla', 'islamic-umalqura', 'persian', 'indian']);
  // PrepareCalendarFields over a property bag: `want` = [dateFields?, timeFields?]. Values come back as strings for the natives
  function readFields(item, cal, withDate, withTime, partial) {
    const names = [];
    if (withDate) names.push('day', 'month', 'monthCode', 'year');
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
        case 'day': case 'month': out[n] = String(posInt(v)); break;
        case 'monthCode': {
          const p = toPrimitive(v, 'string');
          if (typeof p !== 'string') throw new TypeError('monthCode must be a string');
          out[n] = p; break;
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
    const largest = unitOption(options, 'largestUnit', group, false, 'auto');
    const inc = incrementOption(options);
    const mode = modeOption(options);
    const smallest = unitOption(options, 'smallestUnit', group, false);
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
    toLocaleString(locales = undefined, options = undefined) { return call('t_str', need(this, 'PlainTime').t, 'auto', '', ''); }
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
      const c = item.calendar === undefined ? 'iso8601' : toCalendarId(item.calendar);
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
      const c = call('cal_canon', calendar);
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
    toPlainYearMonth() { need(this, 'PlainDate'); throw new TypeError('Temporal.PlainYearMonth is not supported yet'); }
    toPlainMonthDay() { need(this, 'PlainDate'); throw new TypeError('Temporal.PlainMonthDay is not supported yet'); }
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
    toPlainDateTime(temporalTime = undefined) { const s = need(this, 'PlainDate'); return wrapDateTime(call('d_todt', s.d, toTimeOrMidnight(temporalTime) === midnight ? '' : toTimeOrMidnight(temporalTime))); }
    toString(options = undefined) { const s = need(this, 'PlainDate'); return call('d_str', s.d, showCalendarOption(getOptions(options))); }
    toJSON() { return call('d_str', need(this, 'PlainDate').d, 'auto'); }
    toLocaleString(locales = undefined, options = undefined) { return call('d_str', need(this, 'PlainDate').d, 'auto'); }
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
      const c = item.calendar === undefined ? 'iso8601' : toCalendarId(item.calendar);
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
      const c = call('cal_canon', calendar);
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
    toLocaleString(locales = undefined, options = undefined) { return call('dt_str', need(this, 'PlainDateTime').dt, 'auto', 'auto', '', ''); }
    valueOf() { throw new TypeError('Temporal.PlainDateTime cannot be converted to a primitive; use compare()'); }
    toPlainDate() { return wrapDate(call('dt_todate', need(this, 'PlainDateTime').dt)); }
    toPlainTime() { return wrapTime(call('dt_totime', need(this, 'PlainDateTime').dt)); }
  }
  proto.PlainDateTime = PlainDateTime.prototype;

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
    plainTimeISO(timeZone = undefined) {
      return wrapTime(call('dt_totime', call('now_dt', timeZone === undefined ? '' : toTimeZoneId(timeZone))));
    },
  });
  // method shorthand has no [[Construct]] and the right name/length; Object.entries keeps both

  const Temporal = {};
  const tag = (o, name) => Object.defineProperty(o, Symbol.toStringTag, { value: name, writable: false, enumerable: false, configurable: true });
  for (const [name, C] of [['Duration', Duration], ['Instant', Instant], ['PlainTime', PlainTime], ['PlainDate', PlainDate], ['PlainDateTime', PlainDateTime]]) {
    tag(C.prototype, 'Temporal.' + name);
    Object.defineProperty(Temporal, name, { value: C, writable: true, enumerable: false, configurable: true });
  }
  tag(Now, 'Temporal.Now');
  Object.defineProperty(Temporal, 'Now', { value: Now, writable: true, enumerable: false, configurable: true });
  tag(Temporal, 'Temporal');
  Object.defineProperty(globalThis, 'Temporal', { value: Temporal, writable: true, enumerable: false, configurable: true });
  delete globalThis.__thaw_temporal;
})();
