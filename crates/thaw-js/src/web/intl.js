  // A practical `Intl` (ECMA-402) polyfill -- see
  // `docs/design/intl-polyfill.md` for the full, deliberate scope this
  // covers (real, jiff-backed IANA timezone offsets/DST; English names
  // and Latin digits only) and what it doesn't (no other locales, no
  // ICU per-zone long names, no `Intl.RelativeTimeFormat`/`Locale`/
  // `PluralRules`/`Collator`/`Segmenter` at all -- confirmed real
  // luxon's own feature-detection degrades gracefully without them).
  const INTL_MONTHS_LONG = [
    'January', 'February', 'March', 'April', 'May', 'June',
    'July', 'August', 'September', 'October', 'November', 'December',
  ];
  const INTL_MONTHS_SHORT = [
    'Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun',
    'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec',
  ];
  const INTL_MONTHS_NARROW = ['J', 'F', 'M', 'A', 'M', 'J', 'J', 'A', 'S', 'O', 'N', 'D'];
  // Index 0 = Monday, matching `__thaw_intl_zoned_parts`'s own ISO
  // weekday numbering (`jiff`'s `to_monday_one_offset()`).
  const INTL_WEEKDAYS_LONG = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
  const INTL_WEEKDAYS_SHORT = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
  const INTL_WEEKDAYS_NARROW = ['M', 'T', 'W', 'T', 'F', 'S', 'S'];
  const INTL_ERA = {
    long: ['Before Christ', 'Anno Domini'],
    short: ['BC', 'AD'],
    narrow: ['B', 'A'],
  };
  const INTL_SANCTIONED_UNITS = new Set([
    'acre', 'bit', 'byte', 'celsius', 'centimeter', 'day', 'degree', 'fahrenheit',
    'fluid-ounce', 'foot', 'gallon', 'gigabit', 'gigabyte', 'gram', 'hectare', 'hour',
    'inch', 'kilobit', 'kilobyte', 'kilogram', 'kilometer', 'liter', 'megabit',
    'megabyte', 'meter', 'microsecond', 'mile', 'mile-scandinavian', 'milliliter',
    'millimeter', 'millisecond', 'minute', 'month', 'nanosecond', 'ounce', 'percent', 'petabyte',
    'pound', 'second', 'stone', 'terabit', 'terabyte', 'week', 'yard', 'year',
  ]);

  function intlValidUnit(unit) {
    if (INTL_SANCTIONED_UNITS.has(unit)) return true;
    const parts = String(unit).split('-per-');
    return parts.length === 2 && parts.every(part => INTL_SANCTIONED_UNITS.has(part));
  }

  const INTL_LOCALE_TAGS = new WeakMap();

  // `Intl.PluralRules`' own locale set: the resolved data locale of `tag` (`lt` for `lt-LT`), or '' when there is none.
  function intlPluralLocale(tag) {
    return typeof __thaw_intl_plural_locale === 'function' ? __thaw_intl_plural_locale(tag) : '';
  }

  // `Intl.ListFormat`'s own locale set, like `intlPluralLocale`.
  function intlListLocale(tag) {
    return typeof __thaw_intl_list_locale === 'function' ? __thaw_intl_list_locale(tag) : '';
  }

  // `Intl.Collator`'s own locale set: the resolved data locale of `tag`, or '' when there is none.
  function intlCollatorLocale(tag) {
    return typeof __thaw_intl_collator_locale === 'function' ? __thaw_intl_collator_locale(tag) : '';
  }

  // The `-u-` keywords of a canonical tag (`{ co: 'phonebk', kn: '' }`); the first of a repeated key wins.
  function intlUnicodeKeywords(tag) {
    const kw = {};
    const tokens = tag.split('-');
    let i = tokens.indexOf('u');
    if (i < 0) return kw;
    let key = null;
    for (i++; i < tokens.length && tokens[i].length > 1; i++) {
      if (tokens[i].length === 2) { key = tokens[i]; if (!(key in kw)) kw[key] = ''; else key = null; }
      else if (key !== null) kw[key] = kw[key] ? `${kw[key]}-${tokens[i]}` : tokens[i];
    }
    return kw;
  }

  // The collation type `Intl.Collator` reports as "default" for `base` (`zh`: pinyin, `zh-Hant`/`zh-TW`: stroke).
  function intlDefaultCollation(base) {
    if (!/^zh(-|$)/.test(base)) return '';
    return /-Hant(-|$)|^zh-(TW|HK|MO)(-|$)/.test(base) ? 'stroke' : 'pinyin';
  }

  function intlRequestedLocale(locales, fallback = 'en-US', resolver = undefined) {
    if (locales === undefined) return fallback;
    if (locales === null) throw new TypeError('Invalid locales list');
    const localeObject = typeof locales === 'string' || INTL_LOCALE_TAGS.has(locales)
      ? [locales] : Object(locales);
    const numericLength = +localeObject.length;
    const length = Number.isNaN(numericLength) || numericLength <= 0 ? 0
      : Math.min(Math.trunc(numericLength), Number.MAX_SAFE_INTEGER);
    const canonical = [];
    const seen = new Set();
    for (let index = 0; index < length; index++) {
      if (!(index in localeObject)) continue;
      const candidate = localeObject[index];
      if (typeof candidate !== 'string' &&
          (candidate === null || (typeof candidate !== 'object' && typeof candidate !== 'function'))) {
        throw new TypeError('Locale list elements must be strings or objects');
      }
      const tag = INTL_LOCALE_TAGS.has(candidate) ? INTL_LOCALE_TAGS.get(candidate) : `${candidate}`;
      if (typeof __thaw_intl_locale_parse === 'function') {
        const parsed = JSON.parse(__thaw_intl_locale_parse(tag));
        if (!parsed.valid) throw new RangeError('Incorrect locale information provided');
        if (!seen.has(parsed.tag)) {
          seen.add(parsed.tag);
          canonical.push(parsed);
        }
      } else {
        if (!seen.has(tag)) {
          seen.add(tag);
          canonical.push({ tag });
        }
      }
    }
    for (const parsed of canonical) {
      if (resolver) {
        const resolved = resolver(parsed.tag);
        if (resolved) return resolved;
      } else if (typeof __thaw_intl_locale_resolve === 'function') {
        const resolved = JSON.parse(__thaw_intl_locale_resolve(parsed.tag));
        if (resolved.valid && resolved.language === parsed.language) return parsed.tag;
      } else {
        return parsed.tag;
      }
    }
    return fallback;
  }

  function intlZonedParts(timeZone, epochMs) {
    const zone = String(timeZone);
    const value = Number(epochMs);
    const native = JSON.parse(__thaw_intl_zoned_parts(zone, value));
    if (native.valid || !Number.isFinite(value) || Math.abs(value) > 8640000000000000) return native;
    const match = /^([+-])([0-9]{2}):([0-9]{2})$/.exec(zone);
    if (zone !== 'UTC' && (!match || Number(match[2]) > 23 || Number(match[3]) > 59)) return native;
    const offsetMinutes = match ? (match[1] === '-' ? -1 : 1) * (Number(match[2]) * 60 + Number(match[3])) : 0;
    const millis = Math.trunc(value);
    const local = millis + offsetMinutes * 60000;
    const days = Math.floor(local / 86400000);
    const time = local - days * 86400000;
    const z = days + 719468;
    const era = Math.floor(z / 146097);
    const doe = z - era * 146097;
    const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
    const y = yoe + era * 400;
    const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
    const mp = Math.floor((5 * doy + 2) / 153);
    const day = doy - Math.floor((153 * mp + 2) / 5) + 1;
    const month = mp < 10 ? mp + 3 : mp - 9;
    return {
      valid: true, year: y + (month <= 2 ? 1 : 0), month, day,
      hour: Math.floor(time / 3600000), minute: Math.floor(time / 60000) % 60,
      second: Math.floor(time / 1000) % 60, millisecond: time % 1000,
      weekday: ((days + 3) % 7 + 7) % 7 + 1, offsetMinutes,
      abbreviation: zone === 'UTC' ? 'UTC' : `GMT${zone}`, dst: false,
      timeZone: zone, timestampMs: millis, longName: null, longGenericName: null,
    };
  }

  function intlPad(value, width) {
    const text = String(Math.trunc(value));
    return text.length >= width ? text : '0'.repeat(width - text.length) + text;
  }

  // Splits two endpoint part lists into their shared prefix/suffix and the
  // differing middles -- the shape ECMA-402 range `formatToParts` needs
  // (`shared`/`startRange`/`endRange`). Used only when the opt-in ICU4C
  // backend isn't available, where the exact locale range pattern isn't
  // accessible.
  // Number parts that form the digits of one value: ICU never splits them between the shared and the per-endpoint text
  // (`1,234,567–1,234,999`, not `1,234,567–999`).
  const INTL_NUMERIC_PART_TYPES = new Set(['integer', 'group', 'decimal', 'fraction', 'minusSign', 'plusSign',
    'exponentSeparator', 'exponentMinusSign', 'exponentInteger', 'compact']);

  function intlPartitionRange(startParts, endParts, keepNumbersWhole) {
    const equal = (a, b) => a.type === b.type && a.value === b.value;
    let prefix = 0;
    while (prefix < startParts.length && prefix < endParts.length && equal(startParts[prefix], endParts[prefix])) {
      prefix += 1;
    }
    let suffix = 0;
    while (
      suffix < startParts.length - prefix &&
      suffix < endParts.length - prefix &&
      equal(startParts[startParts.length - 1 - suffix], endParts[endParts.length - 1 - suffix])
    ) {
      suffix += 1;
    }
    if (keepNumbersWhole) {
      const numeric = part => INTL_NUMERIC_PART_TYPES.has(part.type);
      const firstNumeric = startParts.findIndex(numeric);
      if (firstNumeric >= 0 && prefix > firstNumeric) prefix = firstNumeric;
      let lastNumeric = -1;
      startParts.forEach((part, index) => { if (numeric(part)) lastNumeric = index; });
      const keepFrom = startParts.length - suffix;
      if (lastNumeric >= 0 && keepFrom <= lastNumeric) suffix = Math.max(0, startParts.length - 1 - lastNumeric);
    }
    return {
      shared: startParts.slice(0, prefix),
      startMiddle: startParts.slice(prefix, startParts.length - suffix),
      endMiddle: endParts.slice(prefix, endParts.length - suffix),
      trailing: startParts.slice(startParts.length - suffix),
    };
  }

  // `Intl.DateTimeFormat.prototype.formatRange` (CLDR `intervalFormats`, ICU's `DateIntervalFormat` algorithm):
  // pick the greatest calendar field that differs, look its interval pattern up by the format's skeleton and
  // fill the pattern's fields from the two endpoints' own formatted parts (so field widths and digits are the
  // format's own). Without a matching pattern, the two full formats join with the locale's fallback pattern.
  const INTL_RANGE_FIELD_TYPE = {
    G: 'era', y: 'year', Y: 'year', u: 'year', r: 'year', U: 'yearName', M: 'month', L: 'month', d: 'day',
    E: 'weekday', c: 'weekday', e: 'weekday', a: 'dayPeriod', b: 'dayPeriod', B: 'dayPeriod',
    h: 'hour', H: 'hour', K: 'hour', k: 'hour', m: 'minute', s: 'second', S: 'fractionalSecond',
    v: 'timeZoneName', z: 'timeZoneName', Z: 'timeZoneName', O: 'timeZoneName', V: 'timeZoneName',
  };
  const INTL_RANGE_DATE_TYPES = new Set(['era', 'year', 'yearName', 'month', 'day', 'weekday', 'relatedYear']);

  // The quote-aware tokens of a CLDR pattern: literal text and `{ letter, count }` fields.
  function intlPatternTokens(pattern) {
    const tokens = [];
    let literal = '';
    const flush = () => { if (literal) { tokens.push({ literal }); literal = ''; } };
    for (let i = 0; i < pattern.length; i++) {
      const ch = pattern[i];
      if (ch === "'") {
        if (pattern[i + 1] === "'") { literal += "'"; i++; continue; }
        i++;
        while (i < pattern.length && pattern[i] !== "'") literal += pattern[i++];
        continue;
      }
      if (/[A-Za-z]/.test(ch)) {
        flush();
        let count = 1;
        while (pattern[i + 1] === ch) { count++; i++; }
        tokens.push({ letter: ch, count });
      } else {
        literal += ch;
      }
    }
    flush();
    return tokens;
  }

  function intlRangeSkeleton(dtf) {
    let k = '';
    const text = (value, one, two) => value === '2-digit' ? two : one;
    if (dtf._era) k += dtf._era === 'long' ? 'GGGG' : dtf._era === 'narrow' ? 'GGGGG' : 'G';
    if (dtf._year) k += text(dtf._year, 'y', 'yy');
    if (dtf._month) k += { numeric: 'M', '2-digit': 'MM', short: 'MMM', long: 'MMMM', narrow: 'MMMMM' }[dtf._month];
    if (dtf._weekday) k += dtf._weekday === 'long' ? 'EEEE' : dtf._weekday === 'narrow' ? 'EEEEE' : 'E';
    if (dtf._day) k += text(dtf._day, 'd', 'dd');
    if (dtf._dayPeriod) k += dtf._dayPeriod === 'long' ? 'BBBB' : dtf._dayPeriod === 'narrow' ? 'BBBBB' : 'B';
    if (dtf._hour) k += (dtf._hourCycle === 'h23' || dtf._hourCycle === 'h24' ? 'H' : 'h').repeat(dtf._hour === '2-digit' ? 2 : 1);
    if (dtf._minute) k += text(dtf._minute, 'm', 'mm');
    if (dtf._second) k += text(dtf._second, 's', 'ss');
    if (dtf._timeZoneName) k += 'v';
    return k;
  }

  // A format with the options of `dtf`'s own fields (plus `extra`; `drop` removes field groups).
  function intlRangeVariant(dtf, extra, drop) {
    const keep = group => !(drop && drop.includes(group));
    const options = {
      timeZone: dtf._timeZone,
      weekday: keep('date') ? dtf._weekday : undefined, era: keep('date') ? dtf._era : undefined,
      year: keep('date') ? dtf._year : undefined, month: keep('date') ? dtf._month : undefined,
      day: keep('date') ? dtf._day : undefined,
      hour: keep('time') ? dtf._hour : undefined, minute: keep('time') ? dtf._minute : undefined,
      second: keep('time') ? dtf._second : undefined, dayPeriod: keep('time') ? dtf._dayPeriod : undefined,
      fractionalSecondDigits: keep('time') ? dtf._fractionalSecondDigits : undefined,
      timeZoneName: keep('time') ? dtf._timeZoneName : undefined,
      hourCycle: dtf._hour && keep('time') ? dtf._hourCycle : undefined, ...extra,
    };
    return new DateTimeFormatImpl(dtf.locale, options);
  }

  const INTL_RANGE_FORMAT = new WeakMap();
  // ICU builds the interval skeleton from the resolved *pattern* (`y年M月d日` -> `yMd`), so the range is formatted
  // by a format whose fields have the widths the pattern actually shows.
  function intlRangeFormat(dtf, instantMs) {
    if (INTL_RANGE_FORMAT.has(dtf)) return INTL_RANGE_FORMAT.get(dtf);
    const widths = {};
    for (const part of dtf.formatToParts(instantMs)) {
      const twoDigit = /^0\p{Nd}$/u.test(part.value);
      if (part.type === 'year') widths.year = /^\p{Nd}{2}$/u.test(part.value) ? '2-digit' : 'numeric';
      else if (part.type === 'month') widths.month = /^\p{Nd}+/u.test(part.value) ? (twoDigit ? '2-digit' : 'numeric') : dtf._month;
      else if (part.type === 'day') widths.day = twoDigit ? '2-digit' : 'numeric';
      else if (part.type === 'hour') widths.hour = twoDigit ? '2-digit' : 'numeric';
    }
    const extra = {};
    for (const key of ['year', 'month', 'day', 'hour']) if (widths[key] !== undefined && dtf['_' + key] !== undefined) extra[key] = widths[key];
    const derived = Object.keys(extra).length ? intlRangeVariant(dtf, extra) : dtf;
    INTL_RANGE_FORMAT.set(dtf, derived);
    return derived;
  }

  const INTL_RANGE_GLUE = new Map();
  // CLDR's medium date-time glue (`{1}, {0}`): the text between the date and the time of a medium/short format.
  function intlRangeGlue(dtf) {
    const key = dtf.locale;
    if (INTL_RANGE_GLUE.has(key)) return INTL_RANGE_GLUE.get(key);
    let glue = ', ';
    try {
      const parts = new DateTimeFormatImpl(dtf.locale, { timeZone: 'UTC', dateStyle: 'medium', timeStyle: 'short' }).formatToParts(0);
      const isTime = part => !INTL_RANGE_DATE_TYPES.has(part.type) && part.type !== 'literal';
      const firstTime = parts.findIndex(isTime);
      let lastDate = -1;
      parts.forEach((part, i) => { if (INTL_RANGE_DATE_TYPES.has(part.type)) lastDate = i; });
      if (firstTime > lastDate && lastDate >= 0) glue = parts.slice(lastDate + 1, firstTime).map(part => part.value).join('');
    } catch (e) { /* keep the default */ }
    INTL_RANGE_GLUE.set(key, glue);
    return glue;
  }

  function intlRangeParts(original, startMs, endMs, start, end) {
    if (typeof __thaw_intl_datetime_interval !== 'function') return null;
    const dtf = intlRangeFormat(original, startMs);
    const sourced = (parts, source) => parts.map(part => ({ type: part.type, value: part.value, source }));
    const finish = list => {
      const merged = [];
      for (const part of list) {
        const last = merged[merged.length - 1];
        if (last && last.type === 'literal' && part.type === 'literal' && last.source === part.source) last.value += part.value;
        else merged.push(part);
      }
      return merged;
    };
    const single = () => sourced(original.formatToParts(startMs), 'shared');
    // Greatest differing calendar field.
    const eraOf = parts => (parts.year <= 0 ? 0 : 1);
    let field = '';
    if (eraOf(start) !== eraOf(end)) field = 'G';
    else if (start.year !== end.year) field = 'y';
    else if (start.month !== end.month) field = 'M';
    else if (start.day !== end.day) field = 'd';
    else if ((start.hour >= 12) !== (end.hour >= 12)) field = 'a';
    else if (start.hour !== end.hour) field = 'h';
    else if (start.minute !== end.minute) field = 'm';
    else if (start.second !== end.second) field = 's';
    else if (startMs !== endMs) field = 'S';
    if (field === '') return single();
    const hasDate = Boolean(dtf._era || dtf._year || dtf._month || dtf._weekday || dtf._day);
    const hasTime = Boolean(dtf._dayPeriod || dtf._hour || dtf._minute || dtf._second || dtf._timeZoneName);
    const levels = ['G', 'y', 'M', 'd', 'a', 'h', 'm', 's', 'S'];
    let smallest = -1;
    const note = (condition, level) => { if (condition) smallest = Math.max(smallest, levels.indexOf(level)); };
    note(dtf._era, 'G'); note(dtf._year, 'y'); note(dtf._month, 'M'); note(dtf._weekday || dtf._day, 'd');
    note(dtf._dayPeriod || dtf._hour, 'a'); note(dtf._hour, 'h'); note(dtf._minute, 'm'); note(dtf._second, 's');
    note(dtf._fractionalSecondDigits !== undefined, 'S');
    if (hasTime && !dtf._hour && !dtf._minute && !dtf._second) smallest = Math.max(smallest, levels.indexOf('a'));
    const dateField = 'GyMd'.includes(field);
    if (levels.indexOf(field) > smallest && !(dateField && !hasDate && hasTime)) return single();

    // The format that carries the whole date-time for the fallback join (time-only formats gain a short date;
    // a year difference the format cannot show adds the year).
    let full = dtf;
    let extendedFull = false;
    if (!hasDate && hasTime && dateField) full = intlRangeVariant(dtf, { year: 'numeric', month: 'numeric', day: 'numeric' });
    else if (dtf._day && (field === 'G' || field === 'y' || field === 'M') && (!dtf._year || !dtf._month)) {
      // A day without the month/year that differ gains them (`1/5 – 2/14`, `Jan 5, 2024 – May 19, 2025`).
      const extra = {};
      if (!dtf._month) extra.month = 'numeric';
      if (!dtf._year && field !== 'M') extra.year = 'numeric';
      if (Object.keys(extra).length) { full = intlRangeVariant(dtf, extra); extendedFull = true; }
    }
    const fallbackJoin = fallback => {
      const split = fallback.split(/\{0\}|\{1\}/);
      const literal = text => (text ? [{ type: 'literal', value: text, source: 'shared' }] : []);
      return finish([
        ...literal(split[0]), ...sourced(full.formatToParts(startMs), 'startRange'), ...literal(split[1]),
        ...sourced(full.formatToParts(endMs), 'endRange'), ...literal(split[2]),
      ]);
    };
    const fallbackOnly = () => {
      const info = JSON.parse(__thaw_intl_datetime_interval(dtf.locale, '', ''));
      return info.fallback ? fallbackJoin(info.fallback) : null;
    };
    if (extendedFull) return fallbackOnly();
    const composite = hasDate && hasTime;
    if (composite && (dateField || field === 's' || field === 'S')) return fallbackOnly();
    if (!hasDate && hasTime && dateField) return fallbackOnly();
    // A date with a time range: the date stays single, the time is the interval (joined by the medium glue).
    const timeFormat = composite ? intlRangeVariant(dtf, undefined, ['date']) : dtf;
    const prefix = composite
      ? [...sourced(intlRangeVariant(dtf, undefined, ['time']).formatToParts(startMs), 'shared'),
        { type: 'literal', value: intlRangeGlue(dtf), source: 'shared' }]
      : [];
    const skeleton = intlRangeSkeleton(timeFormat);
    // Interval patterns are keyed by 24-hour `H`; a month on its own never uses one.
    const key = field === 'S' ? 's' : field === 'h' && timeFormat._hourCycle !== 'h12' && timeFormat._hourCycle !== 'h11' ? 'H' : field;
    if (/^M+$/.test(skeleton)) return fallbackOnly();
    const info = JSON.parse(__thaw_intl_datetime_interval(dtf.locale, skeleton, key));
    if (!info.fallback) return null;
    if (!info.pattern) return fallbackJoin(info.fallback);
    // Split the pattern where its first repeated field starts.
    const tokens = intlPatternTokens(info.pattern);
    const seen = new Set();
    let split = tokens.length;
    for (let i = 0; i < tokens.length; i++) {
      if (tokens[i].letter === undefined) continue;
      const type = INTL_RANGE_FIELD_TYPE[tokens[i].letter] || tokens[i].letter;
      if (seen.has(type)) { split = i; break; }
      seen.add(type);
    }
    if (split === tokens.length) return fallbackJoin(info.fallback);
    const halves = [tokens.slice(0, split), tokens.slice(split)];
    const typesOf = half => new Set(half.filter(t => t.letter).map(t => INTL_RANGE_FIELD_TYPE[t.letter] || t.letter));
    const repeated = [...typesOf(halves[0])].filter(type => typesOf(halves[1]).has(type));
    const used = [new Set(), new Set()];
    const sources = [timeFormat.formatToParts(startMs), timeFormat.formatToParts(endMs)];
    const out = [];
    for (let h = 0; h < 2; h++) {
      const pieces = [];
      for (const token of halves[h]) {
        if (token.letter === undefined) { pieces.push({ type: 'literal', value: token.literal }); continue; }
        const type = INTL_RANGE_FIELD_TYPE[token.letter];
        const index = type === undefined ? -1 : sources[h].findIndex((part, i) => part.type === type && !used[h].has(i));
        if (index < 0) return fallbackJoin(info.fallback);
        used[h].add(index);
        let value = sources[h][index].value;
        // Parts such as `1月` or `2024 г.` carry the unit the pattern itself spells as a literal.
        if (['year', 'month', 'day', 'hour', 'minute', 'second'].includes(type)) {
          const digits = /^(\p{Nd}+)\P{Nd}+$/u.exec(value);
          if (digits) value = digits[1];
        }
        // The pattern's own digit width for numeric month, day and hour (`M/d` over `01/05`, `HH` over `9`).
        if ((type === 'month' || type === 'day' || type === 'hour') && /^\p{Nd}+$/u.test(value)) {
          if (token.count === 1) value = value.replace(/^0(?=\p{Nd})/u, '');
          else if (value.length === 1) value = `0${value}`;
        }
        pieces.push({ type, value, field: true });
      }
      const flags = pieces.map(piece => piece.field && repeated.includes(piece.type));
      const first = flags.indexOf(true);
      const last = flags.lastIndexOf(true);
      pieces.forEach((piece, i) => {
        out.push({ type: piece.type, value: piece.value, source: first >= 0 && i >= first && i <= last ? (h === 0 ? 'startRange' : 'endRange') : 'shared' });
      });
    }
    return finish([...prefix, ...out]);
  }

  // Real Intl's own `timeZoneName: 'shortOffset'`/`'longOffset'` (and
  // this polyfill's honest fallback for `'short'`/`'long'`/`*Generic`
  // when `jiff`'s abbreviation isn't a plain alphabetic code, or for
  // the styles this polyfill doesn't have real per-zone English names
  // for at all): `alwaysTwoDigitHour` forces a zero-padded hour and
  // always shows minutes (`longOffset`'s own real behavior, e.g.
  // `"GMT-04:00"`); otherwise minutes are shown only when nonzero and
  // the hour isn't padded (`shortOffset`'s own real behavior, e.g.
  // `"GMT-4"`, `"GMT+5:30"`, `"GMT+0"`).
  function intlOffsetString(offsetMinutes, alwaysTwoDigitHour) {
    const sign = offsetMinutes < 0 ? '-' : '+';
    const absolute = Math.abs(offsetMinutes);
    const hours = Math.floor(absolute / 60);
    const minutes = absolute % 60;
    const hourText = alwaysTwoDigitHour ? intlPad(hours, 2) : String(hours);
    const minuteText = alwaysTwoDigitHour || minutes ? `:${intlPad(minutes, 2)}` : '';
    return `GMT${sign}${hourText}${minuteText}`;
  }

  const INTL_TIME_PART_TYPES = new Set(['hour', 'minute', 'second', 'dayPeriod', 'fractionalSecond']);
  const INTL_DATE_ZONE_GLUE = new WeakMap();
  // A zone name after date-only fields joins like a time does (CLDR's date-time glue: ", ",
  // " at ", " um ", ...), and the glue width follows the date fields (a long month uses the long
  // glue). Read it off the same date fields formatted with an hour.
  function intlDateZoneGlue(dtf) {
    if (INTL_DATE_ZONE_GLUE.has(dtf)) return INTL_DATE_ZONE_GLUE.get(dtf);
    let glue = ', ';
    try {
      const fields = { weekday: dtf._weekday, era: dtf._era, year: dtf._year, month: dtf._month, day: dtf._day, timeZone: 'UTC' };
      const text = parts => parts.map(part => part.value).join('');
      const dateOnly = text(new DateTimeFormatImpl(dtf.locale, fields).formatToParts(0));
      const probe = new DateTimeFormatImpl(dtf.locale, { ...fields, hour: 'numeric' }).formatToParts(0);
      const index = probe.findIndex(part => part.type === 'hour');
      const head = text(probe.slice(0, index));
      // The glue is what the hour adds after the date text (the date's own trailing literal, such
      // as Japanese "日", stays with the date).
      if (index > 0 && head.startsWith(dateOnly) && head.length > dateOnly.length) glue = head.slice(dateOnly.length);
    } catch (_) {}
    INTL_DATE_ZONE_GLUE.set(dtf, glue);
    return glue;
  }

  function intlTimeZoneName(style, zoned, locale) {
    if (style === 'longOffset') {
      return intlOffsetString(zoned.offsetMinutes, true);
    }
    if (style === 'long') {
      if (typeof __thaw_intl_time_zone_name === 'function') {
        const name = __thaw_intl_time_zone_name(locale, zoned.timeZone, zoned.timestampMs, zoned.offsetMinutes, 'long');
        if (name) return name;
      }
      // Real per-zone English long name (e.g. "Eastern Daylight
      // Time"/"Eastern Standard Time", DST-aware) -- `intl_zoned_
      // parts_json`'s `longName`, mechanically extracted from a real
      // `node`/ICU run (`intl_time_zone_names.rs`). Falls back to the
      // synthesized numeric offset for a zone the table has no entry
      // for (shouldn't happen for a real IANA zone, but keeps this
      // honestly degrading rather than throwing either way).
      return zoned.longName != null ? zoned.longName : intlOffsetString(zoned.offsetMinutes, true);
    }
    if (style === 'longGeneric') {
      if (typeof __thaw_intl_time_zone_name === 'function') {
        const name = __thaw_intl_time_zone_name(locale, zoned.timeZone, zoned.timestampMs, zoned.offsetMinutes, 'longGeneric');
        if (name) return name;
      }
      // Same table, DST-independent form (e.g. "Eastern Time" rather
      // than "Eastern Standard/Daylight Time").
      return zoned.longGenericName != null ? zoned.longGenericName : intlOffsetString(zoned.offsetMinutes, true);
    }
    if ((style === 'short' || style === 'shortGeneric') && typeof __thaw_intl_time_zone_name === 'function') {
      const name = __thaw_intl_time_zone_name(locale, zoned.timeZone, zoned.timestampMs, zoned.offsetMinutes, style);
      if (name) return name;
    }
    // 'short' / 'shortOffset' / 'shortGeneric' -- 'shortOffset' always
    // wants a numeric offset; the others prefer `jiff`'s own
    // abbreviation (e.g. "EDT", "JST", "UTC") when it's a plain
    // alphabetic code, falling back to the same numeric form otherwise
    // (some zones only have a numeric designation even in real Intl).
    if (style !== 'shortOffset' && /^[A-Za-z]+$/.test(zoned.abbreviation)) {
      return zoned.abbreviation;
    }
    return intlOffsetString(zoned.offsetMinutes, false);
  }

  // CLDR flexible day periods (`B` / ECMA-402 `dayPeriod`): "in the afternoon",
  // "noon", ... ICU4X ships only AM/PM names, so the per-locale rule runs and
  // names are generated from Node's ICU (the ECMA-402 oracle) for the curated
  // locales: `[minuteOfDay, name]` runs per width (a string value aliases an
  // earlier width) plus the exact `noon`/`midnight` names. ICU's rule: noon /
  // midnight apply only when every displayed time field is zero.
  // ponytail: regenerate with the node generator when the curated list grows.
  const INTL_FLEXIBLE_DAY_PERIODS = {"en-US":{"narrow":[[0,"in the morning"],[720,"in the afternoon"],[1080,"in the evening"],[1260,"at night"]],"short":"narrow","long":"narrow","noon":{"narrow":"n","short":"noon","long":"noon"}},"en-GB":{"narrow":[[0,"in the morning"],[720,"in the afternoon"],[1080,"in the evening"],[1260,"at night"]],"short":"narrow","long":"narrow","noon":{"narrow":"n","short":"noon","long":"noon"}},"es":{"narrow":[[0,"de la madrugada"],[360,"de la mañana"],[720,"de la tarde"],[1200,"de la noche"]],"short":"narrow","long":"narrow","noon":{"narrow":"del mediodía","short":"del mediodía","long":"del mediodía"}},"es-419":{"narrow":[[0,"de la madrugada"],[360,"de la mañana"],[720,"de la tarde"],[1200,"de la noche"]],"short":"narrow","long":"narrow","noon":{"narrow":"del mediodía","short":"del mediodía","long":"del mediodía"}},"fr":{"narrow":[[0,"matin"],[240,"mat."],[720,"ap.m."],[1080,"soir"]],"short":[[0,"matin"],[720,"après-midi"],[1080,"soir"]],"long":[[0,"du matin"],[720,"de l’après-midi"],[1080,"du soir"]],"noon":{"narrow":"midi","short":"midi","long":"midi"}},"de":{"narrow":[[0,"nachts"],[300,"morgens"],[600,"vorm."],[720,"mittags"],[780,"nachm."],[1080,"abends"]],"short":"narrow","long":[[0,"nachts"],[300,"morgens"],[600,"vormittags"],[720,"mittags"],[780,"nachmittags"],[1080,"abends"]]},"it":{"narrow":[[0,"di notte"],[360,"di mattina"],[720,"di pomeriggio"],[1080,"di sera"]],"short":"narrow","long":[[0,"di notte"],[360,"di mattina"],[720,"del pomeriggio"],[1080,"di sera"]],"noon":{"narrow":"mezzogiorno","short":"mezzogiorno","long":"mezzogiorno"}},"pt":{"narrow":[[0,"da madrugada"],[360,"da manhã"],[720,"da tarde"],[1140,"da noite"]],"short":"narrow","long":"narrow","noon":{"narrow":"meio-dia","short":"meio-dia","long":"meio-dia"}},"pt-BR":{"narrow":[[0,"da madrugada"],[360,"da manhã"],[720,"da tarde"],[1140,"da noite"]],"short":"narrow","long":"narrow","noon":{"narrow":"meio-dia","short":"meio-dia","long":"meio-dia"}},"nl":{"narrow":[[0,"’s nachts"],[360,"’s ochtends"],[720,"’s middags"],[1080,"’s avonds"]],"short":"narrow","long":"narrow"},"sv":{"narrow":[[0,"på natten"],[300,"på morg."],[600,"på förm."],[720,"på efterm."],[1080,"på kvällen"]],"short":"narrow","long":[[0,"på natten"],[300,"på morgonen"],[600,"på förmiddagen"],[720,"på eftermiddagen"],[1080,"på kvällen"]]},"pl":{"narrow":[[0,"w nocy"],[360,"rano"],[600,"przed poł."],[720,"po poł."],[1080,"wiecz."],[1260,"w nocy"]],"short":[[0,"w nocy"],[360,"rano"],[600,"przed południem"],[720,"po południu"],[1080,"wieczorem"],[1260,"w nocy"]],"long":"short","noon":{"narrow":"w poł.","short":"w południe","long":"w południe"}},"ru":{"narrow":[[0,"ночи"],[240,"утра"],[720,"дня"],[1080,"веч."],[1320,"ночи"]],"short":[[0,"ночи"],[240,"утра"],[720,"дня"],[1080,"вечера"],[1320,"ночи"]],"long":"short","noon":{"narrow":"полд.","short":"полд.","long":"полдень"}},"uk":{"narrow":[[0,"ночі"],[240,"ранку"],[720,"дня"],[1080,"вечора"]],"short":"narrow","long":"narrow"},"tr":{"narrow":[[0,"gece"],[360,"sabah"],[660,"öğleden önce"],[720,"öğleden sonra"],[1080,"akşamüstü"],[1140,"akşam"],[1260,"gece"]],"short":"narrow","long":"narrow","noon":{"narrow":"ö","short":"öğle","long":"öğle"}},"ar":{"narrow":[[0,"منتصف الليل"],[60,"ليلاً"],[180,"فجرًا"],[360,"صباحًا"],[720,"ظهرًا"],[780,"بعد الظهر"],[1080,"مساءً"]],"short":[[0,"في المساء"],[60,"ليلاً"],[180,"فجرًا"],[360,"ص"],[720,"ظهرًا"],[780,"بعد الظهر"],[1080,"مساءً"]],"long":[[0,"في المساء"],[60,"ليلاً"],[180,"في الصباح"],[360,"صباحًا"],[720,"ظهرًا"],[780,"بعد الظهر"],[1080,"مساءً"]]},"ar-SA":{"narrow":[[0,"منتصف الليل"],[60,"ليلاً"],[180,"فجرًا"],[360,"صباحًا"],[720,"ظهرًا"],[780,"بعد الظهر"],[1080,"مساءً"]],"short":[[0,"في المساء"],[60,"ل"],[180,"فجرًا"],[360,"ص"],[720,"ظهرًا"],[780,"بعد الظهر"],[1080,"مساءً"]],"long":[[0,"في المساء"],[60,"ليلاً"],[180,"في الصباح"],[360,"صباحًا"],[720,"ظهرًا"],[780,"بعد الظهر"],[1080,"مساءً"]]},"he":{"narrow":[[0,"בלילה"],[180,"לפנות בוקר"],[360,"בבוקר"],[720,"בצהריים"],[960,"אחה״צ"],[1080,"בערב"],[1320,"בלילה"]],"short":[[0,"לילה"],[180,"לפנות בוקר"],[360,"בוקר"],[720,"צהריים"],[960,"אחר הצהריים"],[1080,"ערב"],[1320,"לילה"]],"long":[[0,"בלילה"],[180,"לפנות בוקר"],[360,"בבוקר"],[720,"בצהריים"],[960,"אחר הצהריים"],[1080,"בערב"],[1320,"בלילה"]]},"hi":{"narrow":[[0,"रात"],[240,"सुबह"],[720,"दोपहर"],[960,"शाम"],[1200,"रात"]],"short":"narrow","long":"narrow"},"bn":{"narrow":[[0,"রাত্রি"],[240,"ভোর"],[360,"সকাল"],[720,"দুপুর"],[960,"বিকাল"],[1080,"সন্ধ্যা"],[1200,"রাত্রি"]],"short":"narrow","long":[[0,"রাত্রিবেলায়"],[240,"ভোরবেলায়"],[360,"সকালবেলায়"],[720,"দুপুরবেলায়"],[960,"বিকাল"],[1080,"সন্ধ্যাবেলায়"],[1200,"রাত্রিবেলায়"]]},"ja":{"narrow":[[0,"夜中"],[240,"朝"],[720,"昼"],[960,"夕方"],[1140,"夜"],[1380,"夜中"]],"short":"narrow","long":"narrow","noon":{"narrow":"正午","short":"正午","long":"正午"}},"ko":{"narrow":[[0,"밤"],[180,"아침"],[360,"오전"],[720,"오후"],[1080,"저녁"],[1260,"밤"]],"short":"narrow","long":"narrow","noon":{"narrow":"정오","short":"정오","long":"정오"}},"zh-Hans":{"narrow":[[0,"凌晨"],[300,"早上"],[480,"上午"],[720,"中午"],[780,"下午"],[1140,"晚上"]],"short":"narrow","long":[[0,"凌晨"],[300,"清晨"],[480,"上午"],[720,"中午"],[780,"下午"],[1140,"晚上"]]},"zh-Hant":{"narrow":[[0,"凌晨"],[300,"清晨"],[480,"上午"],[720,"中午"],[780,"下午"],[1140,"晚上"]],"short":"narrow","long":"narrow"},"th":{"narrow":[[0,"กลางคืน"],[360,"เช้า"],[720,"เที่ยง"],[780,"บ่าย"],[960,"เย็น"],[1080,"ค่ำ"],[1260,"กลางคืน"]],"short":[[0,"กลางคืน"],[360,"ในตอนเช้า"],[720,"ในตอนบ่าย"],[780,"บ่าย"],[960,"ในตอนเย็น"],[1080,"ค่ำ"],[1260,"กลางคืน"]],"long":"short","noon":{"short":"เที่ยง","long":"เที่ยง"}},"vi":{"narrow":[[0,"đêm"],[240,"sáng"],[720,"chiều"],[1080,"tối"],[1260,"đêm"]],"short":"narrow","long":"narrow","noon":{"narrow":"tr","short":"TR","long":"trưa"}},"id":{"narrow":[[0,"pagi"],[600,"siang"],[900,"sore"],[1080,"malam"]],"short":"narrow","long":"narrow","noon":{"narrow":"tengah hari","short":"tengah hari","long":"tengah hari"}},"ms":{"narrow":[[0,"pagi"],[720,"tengah hari"],[840,"petang"],[1140,"malam"]],"short":"narrow","long":[[0,"tengah malam"],[60,"pagi"],[720,"tengah hari"],[840,"petang"],[1140,"malam"]]},"fil":{"narrow":[[0,"ng umaga"],[360,"madaling-araw"],[720,"ng hapon"],[960,"ng gabi"]],"short":"narrow","long":"narrow","noon":{"narrow":"tanghaling-tapat","short":"tanghaling-tapat","long":"tanghaling-tapat"}},"el":{"narrow":[[0,"βράδυ"],[240,"πρωί"],[720,"μεσημ."],[1020,"απόγ."],[1200,"βράδυ"]],"short":"narrow","long":[[0,"το βράδυ"],[240,"το πρωί"],[720,"το μεσημέρι"],[1020,"το απόγευμα"],[1200,"το βράδυ"]]},"ro":{"narrow":[[0,"noaptea"],[300,"dimineața"],[720,"după-amiaza"],[1080,"seara"],[1320,"noaptea"]],"short":"narrow","long":"narrow","noon":{"narrow":"amiază","short":"amiază","long":"la amiază"}},"cs":{"narrow":[[0,"n."],[240,"r."],[540,"d."],[720,"o."],[1080,"v."],[1320,"n."]],"short":[[0,"v n."],[240,"r."],[540,"dop."],[720,"odp."],[1080,"več."],[1320,"v n."]],"long":[[0,"v noci"],[240,"ráno"],[540,"dopoledne"],[720,"odpoledne"],[1080,"večer"],[1320,"v noci"]],"noon":{"narrow":"pol.","short":"pol.","long":"poledne"}},"hu":{"narrow":[[0,"éjjel"],[240,"hajnal"],[360,"reggel"],[540,"de."],[720,"délután"],[1080,"este"],[1260,"éjjel"]],"short":[[0,"éjjel"],[240,"hajnal"],[360,"reggel"],[540,"de."],[720,"du."],[1080,"este"],[1260,"éjjel"]],"long":[[0,"éjjel"],[240,"hajnal"],[360,"reggel"],[540,"délelőtt"],[720,"délután"],[1080,"este"],[1260,"éjjel"]],"noon":{"narrow":"dél","short":"dél","long":"dél"}},"da":{"narrow":[[0,"om natten"],[300,"om morgenen"],[600,"om formiddagen"],[720,"om eftermiddagen"],[1080,"om aftenen"]],"short":"narrow","long":"narrow"},"fi":{"narrow":[[0,"yöllä"],[300,"aamulla"],[600,"ap."],[720,"ip."],[1080,"illalla"],[1380,"yöllä"]],"short":[[0,"yöllä"],[300,"aamulla"],[600,"aamup."],[720,"iltap."],[1080,"illalla"],[1380,"yöllä"]],"long":[[0,"yöllä"],[300,"aamulla"],[600,"aamupäivällä"],[720,"iltapäivällä"],[1080,"illalla"],[1380,"yöllä"]],"noon":{"narrow":"kp.","short":"keskip.","long":"keskipäivällä"}},"nb":{"narrow":[[0,"nt."],[360,"mg."],[600,"fm."],[720,"em."],[1080,"kv."]],"short":[[0,"natt"],[360,"morg."],[600,"form."],[720,"etterm."],[1080,"kveld"]],"long":[[0,"på natten"],[360,"på morgenen"],[600,"på formiddagen"],[720,"på ettermiddagen"],[1080,"på kvelden"]]},"ca":{"narrow":[[0,"matinada"],[360,"matí"],[720,"migdia"],[780,"tarda"],[1140,"vespre"],[1260,"nit"]],"short":"narrow","long":"narrow"},"hr":{"narrow":[[0,"noću"],[240,"ujutro"],[720,"popodne"],[1080,"navečer"],[1260,"noću"]],"short":"narrow","long":[[0,"noću"],[240,"ujutro"],[720,"poslije podne"],[1080,"navečer"],[1260,"noću"]],"noon":{"narrow":"podne","short":"podne","long":"podne"}},"sk":{"narrow":[[0,"v n."],[240,"ráno"],[540,"dop."],[720,"pop."],[1080,"več."],[1320,"v n."]],"short":[[0,"v noci"],[240,"ráno"],[540,"dopol."],[720,"popol."],[1080,"večer"],[1320,"v noci"]],"long":[[0,"v noci"],[240,"ráno"],[540,"dopoludnia"],[720,"popoludní"],[1080,"večer"],[1320,"v noci"]],"noon":{"narrow":"nap.","short":"napol.","long":"napoludnie"}},"bg":{"narrow":[[0,"през нощта"],[240,"сутринта"],[660,"на обяд"],[840,"следобед"],[1080,"вечерта"],[1320,"през нощта"]],"short":"narrow","long":"narrow"},"fa":{"narrow":[[0,"نیمه‌شب"],[60,"بامداد"],[240,"صبح"],[720,"ظهر"],[780,"عصر"],[1140,"شب"]],"short":"narrow","long":[[0,"نیمه‌شب"],[60,"بامداد"],[240,"صبح"],[720,"بعدازظهر"],[780,"عصر"],[1140,"شب"]]}};

  function intlFlexibleDayPeriodName(locale, width, zoned, hasMinute, hasSecond) {
    const entry = INTL_FLEXIBLE_DAY_PERIODS[locale];
    if (!entry || !entry[width]) return null;
    const exact = (!hasMinute || zoned.minute === 0) && (!hasSecond || zoned.second === 0);
    if (exact && zoned.hour === 12 && entry.noon && entry.noon[width]) return entry.noon[width];
    if (exact && zoned.hour === 0 && entry.midnight && entry.midnight[width]) return entry.midnight[width];
    let runs = entry[width];
    if (typeof runs === 'string') runs = entry[runs];
    const minuteOfDay = zoned.hour * 60 + zoned.minute;
    let name = null;
    for (const run of runs) { if (run[0] <= minuteOfDay) name = run[1]; else break; }
    return name;
  }

  function intlHourParts(hourCycle, hour24) {
    // Real Intl's own quirk (confirmed against real Node): a
    // `hourCycle` of `'h23'`/`'h24'` always zero-pads the hour even
    // under the `'numeric'` style, unlike `'h11'`/`'h12'`, whose
    // `'numeric'` style never pads. `.formatToParts`'s own `'2-digit'`
    // style always pads regardless of cycle -- handled by the caller.
    let displayHour = hour24;
    let dayPeriod = null;
    if (hourCycle === 'h11') {
      displayHour = hour24 % 12;
      dayPeriod = hour24 < 12 ? 'AM' : 'PM';
    } else if (hourCycle === 'h12') {
      displayHour = hour24 % 12 === 0 ? 12 : hour24 % 12;
      dayPeriod = hour24 < 12 ? 'AM' : 'PM';
    } else if (hourCycle === 'h24') {
      displayHour = hour24 === 0 ? 24 : hour24;
    }
    return { displayHour, dayPeriod, padByDefault: hourCycle === 'h23' || hourCycle === 'h24' };
  }

  function intlIntegerOption(value, fallback, min, max) {
    if (value === undefined) return fallback;
    const n = Number(value);
    if (!Number.isFinite(n) || n < min || n > max) {
      throw new RangeError(`Invalid value: ${String(value)}`);
    }
    return Math.floor(n);
  }

  // Real `Intl.NumberFormat`'s `useGrouping` accepts a boolean (legacy)
  // or `"auto"`/`"always"`/`"min2"`, and `resolvedOptions` reports the
  // normalized string form (`true` -> `"always"`, `false` stays `false`).
  function intlNormalizeUseGrouping(value) {
    if (value === undefined) return 'auto';
    if (value === true) return 'always';
    if (value === false) return false;
    const text = String(value);
    if (text === 'auto' || text === 'always' || text === 'min2') return text;
    throw new RangeError(`Invalid useGrouping: ${text}`);
  }

  // Real ECMA-402 constructors throw a `RangeError` for an option value
  // outside its enum (rather than silently substituting the default).
  function intlEnumOption(value, allowed, fallback, name, owner) {
    if (value === undefined) return fallback;
    const text = String(value);
    if (!allowed.includes(text)) throw new RangeError(`Value ${text} out of range for ${owner} options property ${name}`);
    return text;
  }

  const INTL_ROUNDING_MODES = [
    'ceil', 'floor', 'expand', 'trunc',
    'halfCeil', 'halfFloor', 'halfTrunc', 'halfEven', 'halfExpand',
  ];

  function intlIncrementDecimal(digits) {
    let index = digits.length - 1;
    while (index >= 0 && digits[index] === '9') index--;
    return index < 0 ? `1${'0'.repeat(digits.length)}`
      : `${digits.slice(0, index)}${String.fromCharCode(digits.charCodeAt(index) + 1)}${'0'.repeat(digits.length - index - 1)}`;
  }

  function intlNativeRangeInputFits(value) {
    if (typeof value === 'bigint') return value.toString().length <= 32000;
    if (typeof value !== 'string') return true;
    if (value.length > 32000) return false;
    const exponent = /[eE]([+-]?\d+)$/.exec(value);
    return !exponent || (BigInt(exponent[1]) >= -32000n && BigInt(exponent[1]) <= 32000n);
  }

  // Round an ASCII coefficient without constructing 10 ** discardedPlaces.
  // Only the guard digit, sticky bit, sign, and retained parity affect the
  // nine supported rounding modes, even for a very long input.
  function intlRoundDecimalDigits(digits, discardedPlaces, negative, mode) {
    if (discardedPlaces <= 0n) return digits;
    const length = BigInt(digits.length);
    const kept = discardedPlaces >= length ? '0' : digits.slice(0, digits.length - Number(discardedPlaces));
    const guardIndex = discardedPlaces > length ? -1 : digits.length - Number(discardedPlaces);
    const guard = guardIndex < 0 ? 0 : Number(digits[guardIndex]);
    const sticky = guardIndex < 0 ? digits !== '0' : /[1-9]/.test(digits.slice(guardIndex + 1));
    const nonzero = guard !== 0 || sticky;
    const aboveHalf = guard > 5 || (guard === 5 && sticky);
    const tie = guard === 5 && !sticky;
    const increment = nonzero && (
      mode === 'expand' ||
      (mode === 'ceil' && !negative) ||
      (mode === 'floor' && negative) ||
      (mode === 'halfExpand' && (aboveHalf || tie)) ||
      (mode === 'halfTrunc' && aboveHalf) ||
      (mode === 'halfEven' && (aboveHalf || (tie && Number(kept[kept.length - 1]) % 2 !== 0))) ||
      (mode === 'halfCeil' && (aboveHalf || (tie && !negative))) ||
      (mode === 'halfFloor' && (aboveHalf || (tie && negative)))
    );
    return increment ? intlIncrementDecimal(kept) : kept;
  }

  // Rounds `digits * 10^-scale` to a multiple of `increment * 10^-maxFrac` (ECMA-402 `roundingIncrement`),
  // exactly, in BigInt. Returns the units as digits at scale `maxFrac`.
  const INTL_ROUNDING_INCREMENTS = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000];
  function intlRoundToIncrement(digits, scale, maxFrac, increment, negative, mode) {
    const unit = BigInt(maxFrac);
    const step = BigInt(increment);
    let value = BigInt(digits);
    let denominator;
    if (scale <= unit) {
      value *= 10n ** (unit - scale);
      denominator = step;
    } else {
      denominator = 10n ** (scale - unit) * step;
    }
    let quotient = value / denominator;
    const remainder = value % denominator;
    if (remainder !== 0n) {
      const twice = remainder * 2n;
      const aboveHalf = twice > denominator;
      const tie = twice === denominator;
      const up = mode === 'expand' ||
        (mode === 'ceil' && !negative) ||
        (mode === 'floor' && negative) ||
        (mode === 'halfExpand' && (aboveHalf || tie)) ||
        (mode === 'halfTrunc' && aboveHalf) ||
        (mode === 'halfEven' && (aboveHalf || (tie && quotient % 2n !== 0n))) ||
        (mode === 'halfCeil' && (aboveHalf || (tie && !negative))) ||
        (mode === 'halfFloor' && (aboveHalf || (tie && negative)));
      if (up) quotient += 1n;
    }
    return { digits: (quotient * step).toString(), scale: unit };
  }

  // Rounds a *signed* value to the nearest multiple of `increment` under
  // the requested ECMA-402 `roundingMode` (default `halfExpand`).
  function intlRound(value, increment, mode) {
    const quotient = value / increment;
    const floor = Math.floor(quotient);
    const difference = quotient - floor;
    let rounded;
    switch (mode) {
      case 'ceil': rounded = Math.ceil(quotient); break;
      case 'floor': rounded = floor; break;
      case 'expand': rounded = quotient < 0 ? floor : (difference === 0 ? floor : floor + 1); break;
      case 'trunc': rounded = Math.trunc(quotient); break;
      case 'halfCeil': rounded = difference > 0.5 ? floor + 1 : difference < 0.5 ? floor : floor + 1; break;
      case 'halfFloor': rounded = difference > 0.5 ? floor + 1 : difference < 0.5 ? floor : floor; break;
      case 'halfTrunc': rounded = difference > 0.5 ? floor + 1 : difference < 0.5 ? floor : (quotient >= 0 ? floor : floor + 1); break;
      case 'halfEven': rounded = difference > 0.5 ? floor + 1 : difference < 0.5 ? floor : (floor % 2 === 0 ? floor : floor + 1); break;
      // halfExpand (default): ties away from zero.
      default: rounded = difference > 0.5 ? floor + 1 : difference < 0.5 ? floor : (quotient < 0 ? floor : floor + 1);
    }
    return rounded * increment;
  }

  // Expands `Number.prototype.toPrecision`'s exponential form (`"1.23e+3"`)
  // back into plain decimal (`"1230"`) -- the plural operands and
  // `Intl.NumberFormat`'s own digit string both need a plain decimal, and
  // ICU's `Decimal` parser doesn't accept exponent notation.
  function intlExpandExponential(text) {
    if (!/e/i.test(text)) return text;
    const [mantissa, exponentPart] = text.toLowerCase().split('e');
    const exponent = parseInt(exponentPart, 10);
    const negative = mantissa.startsWith('-');
    const mantissaDigits = negative ? mantissa.slice(1) : mantissa;
    const [whole, fraction = ''] = mantissaDigits.split('.');
    const digits = whole + fraction;
    const pointPosition = whole.length + exponent;
    let expanded;
    if (pointPosition <= 0) {
      expanded = `0.${'0'.repeat(-pointPosition)}${digits}`;
    } else if (pointPosition >= digits.length) {
      expanded = `${digits}${'0'.repeat(pointPosition - digits.length)}`;
    } else {
      expanded = `${digits.slice(0, pointPosition)}.${digits.slice(pointPosition)}`;
    }
    return negative ? `-${expanded}` : expanded;
  }

  // `Intl.PluralRules.select`'s operand: the number formatted with the
  // requested visible digits, as a plain ASCII decimal string (ICU's
  // `Decimal` parser and the CLDR plural `v`/`i` operands both only care
  // about the value and its visible fraction-digit count, not the
  // locale's digit script). Mirrors `Intl.NumberFormat`'s own fraction
  // handling; `ToRawPrecision` for the significant-digit mode.
  function intlPluralOperand(number, significant, minFrac, maxFrac, minSig, maxSig, mode) {
    const magnitude = Math.abs(number);
    let digits;
    if (significant) {
      const shortest = magnitude === 0 ? 1 : magnitude.toExponential().split('e')[0].replace('.', '').replace(/^0+/, '').length;
      const visible = Math.max(minSig, Math.min(maxSig, shortest || 1));
      const exponent = Math.floor(Math.log10(magnitude || 1));
      const step = Math.pow(10, exponent - (visible - 1));
      const rounded = Math.abs(intlRound(number, step, mode));
      digits = intlExpandExponential(rounded.toPrecision(visible));
    } else {
      const step = Math.pow(10, -maxFrac);
      const fixed = Math.abs(intlRound(number, step, mode)).toFixed(maxFrac);
      let [whole, frac = ''] = fixed.split('.');
      while (frac.length > minFrac && frac.endsWith('0')) frac = frac.slice(0, -1);
      digits = frac ? `${whole}.${frac}` : whole;
    }
    return digits;
  }

  // Real `Intl.DateTimeFormat` throws a `RangeError` for an
  // out-of-enum field option at construction time; previously such a
  // value was silently degraded instead.
  function intlValidateDateTimeFields(opts) {
    const allowed = {
      weekday: ['long', 'short', 'narrow'],
      era: ['long', 'short', 'narrow'],
      year: ['numeric', '2-digit'],
      month: ['numeric', '2-digit', 'long', 'short', 'narrow'],
      day: ['numeric', '2-digit'],
      hour: ['numeric', '2-digit'],
      minute: ['numeric', '2-digit'],
      second: ['numeric', '2-digit'],
      dayPeriod: ['narrow', 'short', 'long'],
      timeZoneName: ['long', 'short', 'shortOffset', 'longOffset', 'shortGeneric', 'longGeneric'],
    };
    for (const [key, values] of Object.entries(allowed)) {
      if (opts[key] !== undefined && !values.includes(String(opts[key]))) {
        throw new RangeError(`Invalid ${key}: ${opts[key]}`);
      }
    }
    if (opts.fractionalSecondDigits !== undefined && ![1, 2, 3].includes(Number(opts.fractionalSecondDigits))) {
      throw new RangeError(`Invalid fractionalSecondDigits: ${opts.fractionalSecondDigits}`);
    }
  }

  // ECMA-402 constructors callable without `new` (`Intl.NumberFormat('en')`): the public function forwards
  // to the class, and shares the class's `prototype`, which is non-writable as in Node.
  function intlCallable(Impl, ctor) {
    Object.defineProperty(ctor, 'prototype', { value: Impl.prototype, writable: false });
    Object.defineProperty(Impl.prototype, 'constructor', { value: ctor, writable: true, enumerable: false, configurable: true });
  }
  // `format`/`compare` are getters returning one cached, unnamed function per instance (`nf.format ===
  // nf.format`, and `arr.map(nf.format)` works detached). Other receivers fail the brand check.
  const DTF_FORMAT = new WeakMap();
  const NF_FORMAT = new WeakMap();
  const COLLATOR_COMPARE = new WeakMap();
  function intlBoundFunction(cache, self, brand, label, make) {
    if (!(self instanceof brand)) throw new TypeError(`Method get ${label} called on incompatible receiver`);
    if (!cache.has(self)) cache.set(self, make(self));
    return cache.get(self);
  }


  // Temporal values in DateTimeFormat (ECMA-402 / Temporal proposal): `tf` = {kind, ms, cal, tz} from temporal.js.
  // The format runs on a derived formatter whose fields are the subset that makes sense for the type.
  const INTL_TEMPORAL_DATE = ['_weekday', '_era', '_year', '_month', '_day'];
  const INTL_TEMPORAL_TIME = ['_hour', '_minute', '_second', '_dayPeriod', '_fractionalSecondDigits'];
  function intlTemporalParts(dtf, tf) {
    const kind = tf.kind;
    if (kind === 'ZonedDateTime' && !tf.allowZoned) throw new TypeError('Temporal.ZonedDateTime is not supported by DateTimeFormat; use toLocaleString');
    const styled = dtf._dateStyle !== undefined || dtf._timeStyle !== undefined;
    if (styled) {
      const bad = ((kind === 'PlainDate' || kind === 'PlainYearMonth' || kind === 'PlainMonthDay') && dtf._timeStyle !== undefined) ||
        (kind === 'PlainTime' && dtf._dateStyle !== undefined);
      if (bad) throw new TypeError('style option conflicts with Temporal.' + kind);
    }
    const d = Object.create(dtf);
    const plain = kind !== 'Instant' && kind !== 'ZonedDateTime';
    const allowDate = kind !== 'PlainTime';
    const allowTime = kind !== 'PlainDate' && kind !== 'PlainYearMonth' && kind !== 'PlainMonthDay';
    for (const k of INTL_TEMPORAL_DATE) {
      let ok = allowDate;
      if (kind === 'PlainYearMonth') ok = k === '_era' || k === '_year' || k === '_month';
      if (kind === 'PlainMonthDay') ok = k === '_month' || k === '_day';
      if (!ok) d[k] = undefined;
    }
    if (!allowTime) for (const k of INTL_TEMPORAL_TIME) d[k] = undefined;
    if (plain) d._timeZoneName = undefined;
    const has = keys => keys.some(k => d[k] !== undefined);
    const need = kind === 'PlainTime' ? INTL_TEMPORAL_TIME : kind === 'PlainDate' ? INTL_TEMPORAL_DATE
      : kind === 'PlainYearMonth' ? ['_year', '_month'] : kind === 'PlainMonthDay' ? ['_month', '_day'] : null;
    const noneRelevant = need ? !has(need) : !has([...INTL_TEMPORAL_DATE, ...INTL_TEMPORAL_TIME]);
    if (!styled && (dtf._noFields || noneRelevant)) {
      const num = 'numeric';
      if (kind === 'PlainTime') { d._hour = num; d._minute = num; d._second = num; }
      else if (kind === 'PlainYearMonth') { d._year = num; d._month = num; }
      else if (kind === 'PlainMonthDay') { d._month = num; d._day = num; }
      else if (kind === 'PlainDate') { d._year = num; d._month = num; d._day = num; }
      else { d._year = num; d._month = num; d._day = num; d._hour = num; d._minute = num; d._second = num; }
      if (kind === 'ZonedDateTime' && dtf._timeZoneName === undefined) d._timeZoneName = 'short';
    }
    if (plain) d._timeZone = 'UTC';
    else if (kind === 'ZonedDateTime') d._timeZone = tf.tz;
    if (plain && tf.cal !== 'iso8601' && dtf.resolvedOptions().calendar !== tf.cal) {
      throw new RangeError('calendar ' + tf.cal + ' does not match the formatter calendar');
    }
    return DateTimeFormatImpl.prototype.formatToParts.call(d, tf.ms);
  }
  class DateTimeFormatImpl {
    constructor(locale, options) {
      const opts = options || {};
      // Real per-locale rendering (M4) only when the `intl` Cargo
      // feature is compiled in; otherwise the same fixed English/
      // Latin-numeral fast path this polyfill always had. Requesting a
      // locale doesn't itself turn the feature on (`crates/thaw-cli/
      // src/build.rs`'s `source_uses_intl` only watches for the
      // genuinely new capabilities), so this constructor must degrade
      // gracefully rather than assume the native call exists.
      this._useRealLocaleData = typeof __thaw_intl_datetime_format_parts === 'function';
      // An explicit `calendar`/`numberingSystem` constructor option
      // overrides any `-u-ca-`/`-u-nu-` the locale tag itself already
      // carries (confirmed against real Node), the same precedence
      // `Intl.Locale`'s constructor already implements above -- reuse
      // its tag-rewriting approach rather than duplicating it.
      const localeTag = intlRequestedLocale(locale);
      // resolvedOptions().locale keeps only the extensions the tag itself carried, not ones taken from options
      this._tagLocale = this._useRealLocaleData ? localeTag : 'en-US';
      this.locale = this._useRealLocaleData
        ? (opts.calendar !== undefined || opts.numberingSystem !== undefined
            ? new Locale(localeTag, { calendar: opts.calendar, numberingSystem: opts.numberingSystem }).toString()
            : localeTag)
        : 'en-US';
      this._timeZone = opts.timeZone ? String(opts.timeZone) : 'UTC';
      if (!opts.timeZone && typeof __thaw_intl_default_time_zone === 'function') {
        // The default zone follows the process (`TZ`), like Node; an unrecognised value keeps UTC.
        const local = __thaw_intl_default_time_zone();
        if (intlZonedParts(local, Date.now()).valid) this._timeZone = local;
      }
      // Eager validation -- real Intl throws a `RangeError` for an
      // unrecognized `timeZone` at construction time, which is exactly
      // what real luxon's own `IANAZone.isValidZone` relies on (a
      // try/catch around `new Intl.DateTimeFormat(...)`).
      if (!intlZonedParts(this._timeZone, Date.now()).valid) {
        throw new RangeError(`Invalid time zone specified: ${this._timeZone}`);
      }
      this._weekday = opts.weekday;
      this._era = opts.era;
      this._year = opts.year;
      this._month = opts.month;
      this._day = opts.day;
      this._hour = opts.hour;
      this._minute = opts.minute;
      this._second = opts.second;
      this._dayPeriod = opts.dayPeriod;
      this._timeZoneName = opts.timeZoneName;
      this._fractionalSecondDigits = opts.fractionalSecondDigits === undefined
        ? undefined
        : Number(opts.fractionalSecondDigits);
      // `dateStyle`/`timeStyle` (ECMA-402) expand into the individual
      // field options with the locale's own CLDR patterns for that
      // style -- the same field-ordering machinery already used for an
      // explicit `{year, month, ...}` request, so no separate Rust path
      // is needed. Individual field options and a style are mutually
      // exclusive (real ECMA-402 throws `TypeError`).
      this._dateStyle = opts.dateStyle;
      this._timeStyle = opts.timeStyle;
      if (this._dateStyle !== undefined || this._timeStyle !== undefined) {
        if (['weekday', 'era', 'year', 'month', 'day', 'hour', 'minute', 'second', 'dayPeriod', 'fractionalSecondDigits'].some(key => opts[key] !== undefined)) {
          throw new TypeError('Invalid option : option');
        }
        for (const [key, value] of [['dateStyle', this._dateStyle], ['timeStyle', this._timeStyle]]) {
          if (value !== undefined && !['full', 'long', 'medium', 'short'].includes(value)) {
            throw new RangeError(`Invalid ${key}: ${value}`);
          }
        }
        const dateStyles = {
          full: { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' },
          long: { year: 'numeric', month: 'long', day: 'numeric' },
          medium: { year: 'numeric', month: 'short', day: 'numeric' },
          short: { year: '2-digit', month: 'numeric', day: 'numeric' },
        };
        const timeStyles = {
          full: { hour: 'numeric', minute: '2-digit', second: '2-digit', timeZoneName: 'long' },
          long: { hour: 'numeric', minute: '2-digit', second: '2-digit', timeZoneName: 'short' },
          medium: { hour: 'numeric', minute: '2-digit', second: '2-digit' },
          short: { hour: 'numeric', minute: '2-digit' },
        };
        const expanded = {
          ...(this._dateStyle ? dateStyles[this._dateStyle] : {}),
          ...(this._timeStyle ? timeStyles[this._timeStyle] : {}),
        };
        this._weekday = expanded.weekday;
        this._era = expanded.era;
        this._year = expanded.year;
        this._month = expanded.month;
        this._day = expanded.day;
        this._hour = expanded.hour;
        this._minute = expanded.minute;
        this._second = expanded.second;
        // `format` includes the zone name for `full`/`long`, but
        // `resolvedOptions` (matching Node) omits it for a style.
        this._timeZoneName = expanded.timeZoneName;
      }
      // ECMA-402 `ToDateTimeOptions(options, "any", "date")`: with no date
      // *or* time field at all, default to `{year,month,day:'numeric'}`.
      // `era` and `timeZoneName` are not "date/time fields" for this check,
      // so `{era:'short'}` alone still gets the numeric y/m/d (confirmed
      // against Node: `"7/4/2024 AD"`).
      const hasAnyField =
        this._weekday !== undefined || this._year !== undefined ||
        this._month !== undefined || this._day !== undefined ||
        this._hour !== undefined || this._minute !== undefined ||
        this._second !== undefined || this._dayPeriod !== undefined ||
        this._fractionalSecondDigits !== undefined;
      // Temporal values pick their own defaults at format time when the caller named no field or style
      this._noFields = !hasAnyField && this._dateStyle === undefined && this._timeStyle === undefined;
      if (!hasAnyField) {
        this._year = 'numeric';
        this._month = 'numeric';
        this._day = 'numeric';
      }
      // Kept separate from `this._hourCycle` below (which always
      // forces a concrete value for the legacy English-only path's own
      // internal am/pm logic): the *real* per-locale path must leave
      // hour12/hourCycle unset when the caller didn't request either,
      // so the native call can apply the requested locale's own actual
      // default hour cycle (e.g. most of Europe defaults to h23, not
      // en-US's h12) instead of a hardcoded English default.
      this._explicitHour12 = opts.hour12 === undefined ? undefined : Boolean(opts.hour12);
      this._explicitHourCycle = opts.hourCycle;
      // Real ECMA-402: an explicit `hour12` wins over `hourCycle`
      // (confirmed against Node: `{hourCycle:'h23', hour12:true}` resolves
      // to `h12`).
      if (this._explicitHour12 !== undefined) {
        this._hourCycle = this._explicitHour12 ? 'h12' : 'h23';
        this._explicitHourCycle = this._hourCycle;
      } else if (opts.hourCycle !== undefined) {
        if (!['h11', 'h12', 'h23', 'h24'].includes(opts.hourCycle)) {
          throw new RangeError(`Invalid hourCycle: ${opts.hourCycle}`);
        }
        this._hourCycle = opts.hourCycle;
      } else {
        const resolved = this._useRealLocaleData && typeof __thaw_intl_datetime_resolved_options === 'function'
          ? JSON.parse(__thaw_intl_datetime_resolved_options(this.locale)) : null;
        this._hourCycle = resolved && resolved.hourCycle ? resolved.hourCycle : 'h12';
      }
      // ICU's flexible day period (`B`) exists only in 12-hour patterns: under a
      // 24-hour cycle `dayPeriod` has no effect once an hour is shown (Node's
      // resolvedOptions drops it too).
      if (this._dayPeriod !== undefined && this._hour !== undefined &&
          (this._hourCycle === 'h23' || this._hourCycle === 'h24')) this._dayPeriod = undefined;
      intlValidateDateTimeFields(opts);
    }

    resolvedOptions() {
      const resolvedLocale = this._useRealLocaleData && typeof __thaw_intl_datetime_resolved_options === 'function'
        ? JSON.parse(__thaw_intl_datetime_resolved_options(this.locale)) : null;
      const result = {
        locale: this._tagLocale || this.locale,
        calendar: resolvedLocale && resolvedLocale.calendar ? resolvedLocale.calendar : 'gregory',
        numberingSystem: resolvedLocale && resolvedLocale.numberingSystem ? resolvedLocale.numberingSystem : 'latn',
        timeZone: this._timeZone,
      };
      if (this._dateStyle !== undefined || this._timeStyle !== undefined) {
        if (this._hour) {
          result.hourCycle = this._hourCycle;
          result.hour12 = this._hourCycle === 'h11' || this._hourCycle === 'h12';
        }
        if (this._dateStyle) result.dateStyle = this._dateStyle;
        if (this._timeStyle) result.timeStyle = this._timeStyle;
        return result;
      }
      if (this._hour) {
        result.hourCycle = this._hourCycle;
        result.hour12 = this._hourCycle === 'h11' || this._hourCycle === 'h12';
      }
      if (this._weekday) result.weekday = this._weekday;
      if (this._era) result.era = this._era;
      if (this._year) result.year = this._year;
      if (this._month) result.month = this._month;
      if (this._day) result.day = this._day;
      if (this._dayPeriod) result.dayPeriod = this._dayPeriod;
      if (this._hour || this._minute || this._second) {
        // The resolved width is the one the chosen pattern really renders ("HH" -> "2-digit"), so
        // format a probe instant whose fields have one digit and read the part lengths back.
        const probe = new DateTimeFormatImpl(this.locale, {
          hour: this._hour, minute: this._minute, second: this._second,
          hourCycle: this._hour ? this._hourCycle : undefined, timeZone: 'UTC',
        }).formatToParts(Date.UTC(2024, 0, 1, 9, 5, 5));
        const width = (type, requested) => {
          const part = probe.find(p => p.type === type);
          return part && part.value.length > 1 ? '2-digit' : requested;
        };
        if (this._hour) result.hour = width('hour', this._hour);
        if (this._minute) result.minute = width('minute', this._minute);
        if (this._second) result.second = width('second', this._second);
      }
      if (this._fractionalSecondDigits !== undefined) result.fractionalSecondDigits = this._fractionalSecondDigits;
      if (this._timeZoneName) result.timeZoneName = this._timeZoneName;
      return result;
    }

    formatToParts(date) {
      const tf = typeof __thaw_temporal_fmt === 'function' ? __thaw_temporal_fmt(date) : undefined;
      if (tf !== undefined) return intlTemporalParts(this, tf);
      if (typeof date === 'bigint') throw new TypeError('Cannot convert BigInt to number');
      const epochMs = date === undefined ? Date.now() : Number(date);
      const zoned = intlZonedParts(this._timeZone, epochMs);
      if (!zoned.valid) {
        throw new RangeError('Invalid time value');
      }
      const parts = this._useRealLocaleData
        ? __intlHiddenDateTimeFormatImpl._formatToPartsRealLocale.call(this, zoned)
        : __intlHiddenDateTimeFormatImpl._formatToPartsEnglishFastPath.call(this, zoned);
      return this._dayPeriod === undefined ? parts : __intlHiddenDateTimeFormatImpl._withFlexibleDayPeriod.call(this, parts, zoned);
    }

    // Swap the AM/PM-style `dayPeriod` part for the locale's flexible name; a
    // bare `{ dayPeriod }` request renders only that name.
    _withFlexibleDayPeriod(parts, zoned) {
      const name = intlFlexibleDayPeriodName(
        this.locale, this._dayPeriod, zoned,
        this._minute !== undefined, this._second !== undefined || this._fractionalSecondDigits !== undefined);
      if (name === null) return parts;
      if (!parts.length) return [{ type: 'dayPeriod', value: name }];
      return parts.map(part => part.type === 'dayPeriod' ? { type: 'dayPeriod', value: name } : part);
    }

    // Real per-locale month/weekday/era/day-period names, field
    // ordering, and literal punctuation (`__thaw_intl_datetime_
    // format_parts`, `intl_datetime.rs`) -- everything except
    // `timeZoneName`, which stays on the existing jiff-backed English
    // path below until M13 gives it real per-locale zone-name data too.
    _formatToPartsRealLocale(zoned) {
      // `icu_datetime`'s time rendering is driven by a single
      // `TimePrecision` (hour < minute < second), so a `minute`/`second`
      // request without `hour` would still render the hour (real
      // ECMA-402 renders only the requested fields: `{second:'numeric'}`
      // -> `"45"`). Time-only requests without an hour are built here
      // instead; a date+time combination still goes through ICU for its
      // locale-specific glue.
      const hasDateFields = Boolean(this._weekday || this._era || this._year || this._month || this._day);
      // A `minute`/`second` request without `hour` (and without any date
      // field) must not go through the builder -- it would render the
      // hour. The skeleton native handles it correctly (`ms` -> `mm.ss`),
      // so try it first and only fall back to `_formatTimeOnlyParts`.
      const timeOnlyNoHour =
        !hasDateFields && !this._hour &&
        (this._minute !== undefined || this._second !== undefined || this._fractionalSecondDigits !== undefined);
      // ...but only `minute`+`second` together (the locale's `ms` pattern,
      // whose separator differs per locale) can use the skeleton native;
      // a bare minute is not zero-padded even for `'2-digit'` (Node:
      // `{minute:'2-digit'}` -> `"5"`), which `_formatTimeOnlyParts` handles.
      const skeletonTimeOnly = !hasDateFields && !this._hour && (
        (this._minute !== undefined && this._second !== undefined) ||
        (this._dayPeriod !== undefined && (this._minute !== undefined || this._second !== undefined))
      );
      const options = {
        weekday: this._weekday,
        era: this._era,
        year: this._year,
        month: this._month,
        day: this._day,
        hour: this._hour,
        minute: this._minute,
        second: this._second,
        dayPeriod: this._dayPeriod,
        hour12: this._explicitHour12,
        hourCycle: this._explicitHourCycle,
        timeZoneName: this._timeZoneName,
      };
      // `month:'narrow'`/`weekday:'narrow'` need real ICU4C (`udat`),
      // since ICU4X's field-set builder has no Narrow `Length` and even
      // picks the wrong *pattern* (ja narrow is `7月`, MID is `7/04`).
      // Only when the opt-in backend is compiled in; otherwise the ICU4X
      // path below degrades narrow to short.
      let parts = null;
      let fractionHandled = false;
      const periodFractionOnly = !hasDateFields && !this._hour && !this._minute && !this._second &&
        this._dayPeriod !== undefined && this._fractionalSecondDigits !== undefined;
      if (periodFractionOnly && typeof __thaw_intl_datetime_narrow_icu4c !== 'function' &&
          typeof __thaw_intl_datetime_skeleton_parts === 'function') {
        // Bh is the curated locale's flexible-period/hour pattern. Use its
        // field order and interfield whitespace, but never show its hour or
        // hour-unit suffix (Uhr, 時, 시, etc.) as fractional seconds.
        const probe = { ...options, hour: 'numeric', hour12: true, hourCycle: 'h12' };
        const template = JSON.parse(__thaw_intl_datetime_skeleton_parts(
          this.locale, JSON.stringify(probe), JSON.stringify(zoned)));
        const hour = template.findIndex(part => part.type === 'hour');
        const period = template.findIndex(part => part.type === 'dayPeriod');
        const fields = template.filter(part => part.type !== 'literal');
        const first = Math.min(hour, period);
        const last = Math.max(hour, period);
        const middle = template.slice(first + 1, last);
        const suffix = template.slice(last + 1);
        const between = middle.map(part => part.value).join('');
        const after = suffix.map(part => part.value).join('');
        // Exactly the nine Bh shapes in the generated curated CLDR table.
        // Unknown hour-unit literals must not be copied or silently erased.
        // ponytail: if curated Bh expands, use a native B+fraction pattern
        // rather than growing this literal list indefinitely.
        const knownShape = hour < period
          ? after === '' && [' ', ' Uhr ', ' giờ ', ' ч. '].includes(between)
          : (between === ' ' && (after === '' || after === '시')) ||
            (between === '' && (after === '時' || after === '时'));
        if (hour >= 0 && period >= 0 && fields.length === 2 && first === 0 &&
            middle.every(part => part.type === 'literal') &&
            suffix.every(part => part.type === 'literal') && knownShape) {
          const boundary = hour < period ? between.match(/\s+$/u) : between.match(/^\s+/u);
          const fraction = intlPad(zoned.millisecond, 3).slice(0, this._fractionalSecondDigits);
          const rendered = [...fraction].map(digit => String(__thaw_intl_number_format(this.locale, digit, false))).join('');
          const fractional = { type: 'fractionalSecond', value: rendered };
          const literal = boundary ? [{ type: 'literal', value: boundary[0] }] : [];
          parts = hour < period
            ? [fractional, ...literal, template[period]]
            : [template[period], ...literal, fractional];
          fractionHandled = true;
        }
      }
      if (
        parts === null &&
        (this._month === 'narrow' || this._weekday === 'narrow' || this._dayPeriod !== undefined) &&
        typeof __thaw_intl_datetime_narrow_icu4c === 'function'
      ) {
        const icuParts = JSON.parse(
          __thaw_intl_datetime_narrow_icu4c(this.locale, JSON.stringify(options), JSON.stringify(zoned)),
        );
        if (icuParts.length) parts = icuParts;
      }
      // `dateStyle`/`timeStyle` must use the locale's `dateFormats`
      // length patterns (ICU4X's field-set builder), not UTS-35
      // skeleton matching -- real Node renders e.g. de
      // `dateStyle:'medium'` as `04.07.2024` (the medium dateFormat),
      // not the `yMMMd` skeleton's `4. Juli 2024`.
      if (
        parts === null &&
        (!timeOnlyNoHour || skeletonTimeOnly) &&
        this._dateStyle === undefined &&
        (this._timeStyle === undefined || this._timeStyle === 'short' || this._timeStyle === 'medium') &&
        typeof __thaw_intl_datetime_skeleton_parts === 'function'
      ) {
        // `timeStyle` is the locale's `timeFormats` pattern verbatim: request the widths of the `Hm`/`Hms`
        // skeleton keys (a bare `m`/`s`) so no width is adjusted away from it.
        const skeletonOptions = this._timeStyle === undefined ? options : { ...options, minute: 'numeric', second: this._second && 'numeric' };
        const skeletonParts = JSON.parse(
          __thaw_intl_datetime_skeleton_parts(this.locale, JSON.stringify(skeletonOptions), JSON.stringify(zoned)),
        );
        // Non-empty means real UTS-35 skeleton matching ran; its field
        // widths are already Node-final, so skip the pad/unpad fixups.
        if (skeletonParts.length) parts = skeletonParts;
      }
      if (parts === null && timeOnlyNoHour) {
        return __intlHiddenDateTimeFormatImpl._formatTimeOnlyParts.call(this, zoned);
      }
      if (parts === null) {
        parts = JSON.parse(
          __thaw_intl_datetime_format_parts(this.locale, JSON.stringify(options), JSON.stringify(zoned)),
        );
        // `dateStyle`/`timeStyle` render the locale's `dateFormats` length
        // pattern verbatim, so its widths are already Node-final.
        if (this._dateStyle === undefined && this._timeStyle === undefined) {
        // `icu_datetime`'s numeric fields render un-padded by default
        // (confirmed: `YMD::short()` gives `"7/4/24"`, not `"07/04/24"`)
        // -- there's no independent "always 2 digits" mode in its simple
        // Length-based builder (unlike real ECMA-402's `'2-digit'`
        // option), so zero-pad here, matching real Node's own zero-padded
        // `'2-digit'` output (confirmed for month/day/hour/minute/second,
        // including 12-hour-clock hours, e.g. `"01 AM"` for 1am).
        const twoDigitStyleFor = {
          year: this._year,
          month: this._month,
          day: this._day,
          hour: this._hour,
          minute: this._minute,
          second: this._second,
        };
        for (const part of parts) {
          if (twoDigitStyleFor[part.type] === '2-digit' && /^\d+$/.test(part.value) && part.value.length < 2) {
            part.value = `0${part.value}`;
          }
        }
        // Conversely, real ECMA-402 `'numeric'` never zero-pads, but some
        // ICU4X calendar-period patterns do (`ja` `{year,month:'numeric'}`
        // -> `"2024/07"`, Node `"2024/7"`) -- strip a single leading zero.
        // Not year (4-digit) nor hour (h23/h24 genuinely pad, per above).
        // A minute/second next to a larger unit is part of an `hm`/`ms`/`hms`
        // pattern and stays two digits.
        const numericUnpadFor = {
          month: this._month,
          day: this._day,
          minute: this._hour ? undefined : this._minute,
          second: this._hour || this._minute ? undefined : this._second,
        };
        for (const part of parts) {
          if (numericUnpadFor[part.type] === 'numeric' && /^0\d$/.test(part.value)) {
            part.value = part.value.slice(1);
          }
        }
        }
      }
      // `icu_datetime` has no `h24` equivalent (only `H23`, hours
      // 0-23), so its midnight hour comes back as `0`/`00`; real
      // ECMA-402 `hourCycle: 'h24'` renders that same instant as `24`
      // (the one instant where the two cycles differ).
      if (this._hourCycle === 'h24' && zoned.hour === 0) {
        for (const part of parts) {
          if (part.type === 'hour') {
            part.value = String(__thaw_intl_number_format(this.locale, '24', false));
          }
        }
      }
      if (this._fractionalSecondDigits !== undefined && !fractionHandled) {
        const fraction = intlPad(zoned.millisecond, 3).slice(0, this._fractionalSecondDigits);
        const render = text => this._useRealLocaleData
          ? String(__thaw_intl_number_format(this.locale, text, false))
          : text;
        const secondIndex = parts.findIndex(part => part.type === 'second');
        if (secondIndex >= 0) {
          const decimal = render('0.1').slice(render('0').length, -render('1').length);
          parts.splice(secondIndex + 1, 0,
            { type: 'literal', value: decimal },
            { type: 'fractionalSecond', value: render(fraction) });
        } else {
          parts.push({ type: 'fractionalSecond', value: render(fraction) });
        }
      }
      const zonePart = parts.find(part => part.type === 'timeZoneName');
      if (zonePart) {
        // The skeleton matched a pattern that carries the zone (`HH:mm v`).
        zonePart.value = intlTimeZoneName(this._timeZoneName, zoned, this.locale);
      } else if (this._timeZoneName) {
        if (parts.length) {
          const hasTime = parts.some(part => INTL_TIME_PART_TYPES.has(part.type));
          parts.push({ type: 'literal', value: hasTime ? ' ' : intlDateZoneGlue(this) });
        }
        parts.push({ type: 'timeZoneName', value: intlTimeZoneName(this._timeZoneName, zoned, this.locale) });
      }
      // `icu_datetime` renders a non-Gregorian `relatedYear` (Chinese/Dangi)
      // in Latin digits by design ("always in latin digits according to
      // spec"), but ICU4C/Node localizes it with the locale's numbering
      // system (`ar-SA` -> `٢٠٢٤`). Re-localize it here.
      if (this._useRealLocaleData && typeof __thaw_intl_number_format === 'function') {
        for (const part of parts) {
          if (part.type === 'relatedYear' && /^[0-9]+$/.test(part.value)) {
            part.value = String(__thaw_intl_number_format(this.locale, part.value, false));
          }
        }
      }
      return parts;
    }

    _formatTimeOnlyParts(zoned) {
      const render = text => this._useRealLocaleData
        ? String(__thaw_intl_number_format(this.locale, text, false))
        : text;
      const fraction = this._fractionalSecondDigits === undefined
        ? undefined
        : intlPad(zoned.millisecond, 3).slice(0, this._fractionalSecondDigits);
      const fields = [];
      if (this._minute) {
        // A minute shown alongside seconds is zero-padded (`"05:45"`);
        // a bare minute isn't, even with `'2-digit'` (`"5"`) -- odd but
        // confirmed against real Node.
        const text = this._second ? intlPad(zoned.minute, 2) : String(zoned.minute);
        fields.push(['minute', render(text)]);
      }
      if (this._second) {
        const whole = this._second === '2-digit' ? intlPad(zoned.second, 2) : String(zoned.second);
        fields.push(['second', render(whole)]);
        if (fraction !== undefined) {
          const decimal = render('0.1').slice(render('0').length, -render('1').length);
          fields.push(['fractionalSecond', render(fraction), decimal]);
        }
      } else if (fraction !== undefined) {
        fields.push(['fractionalSecond', render(fraction)]);
      }
      const parts = [];
      fields.forEach(([type, value, separator], index) => {
        if (index > 0) parts.push({ type: 'literal', value: separator || ':' });
        parts.push({ type, value });
      });
      if (this._timeZoneName) {
        if (parts.length) parts.push({ type: 'literal', value: ' ' });
        parts.push({ type: 'timeZoneName', value: intlTimeZoneName(this._timeZoneName, zoned, this.locale) });
      }
      return parts;
    }

    _formatToPartsEnglishFastPath(zoned) {
      const leading = [];
      if (this._weekday) {
        const name = this._weekday === 'long' ? INTL_WEEKDAYS_LONG
          : this._weekday === 'narrow' ? INTL_WEEKDAYS_NARROW
          : INTL_WEEKDAYS_SHORT;
        leading.push({ type: 'weekday', value: name[zoned.weekday - 1] });
      }

      const hasDate = Boolean(this._year || this._month || this._day);
      if (hasDate) {
        const monthIsText = this._month === 'long' || this._month === 'short' || this._month === 'narrow';
        if (leading.length) leading.push({ type: 'literal', value: ', ' });
        if (monthIsText) {
          const table = this._month === 'long' ? INTL_MONTHS_LONG
            : this._month === 'narrow' ? INTL_MONTHS_NARROW
            : INTL_MONTHS_SHORT;
          leading.push({ type: 'month', value: table[zoned.month - 1] });
          if (this._day) {
            leading.push({ type: 'literal', value: ' ' });
            leading.push({ type: 'day', value: this._day === '2-digit' ? intlPad(zoned.day, 2) : String(zoned.day) });
          }
          if (this._year) {
            leading.push({ type: 'literal', value: ', ' });
            leading.push({
              type: 'year',
              value: this._year === '2-digit' ? intlPad(zoned.year % 100, 2) : String(zoned.year),
            });
          }
        } else {
          const fields = [];
          if (this._month) fields.push(['month', this._month === '2-digit' ? intlPad(zoned.month, 2) : String(zoned.month)]);
          if (this._day) fields.push(['day', this._day === '2-digit' ? intlPad(zoned.day, 2) : String(zoned.day)]);
          if (this._year) fields.push(['year', this._year === '2-digit' ? intlPad(zoned.year % 100, 2) : String(zoned.year)]);
          fields.forEach(([type, value], index) => {
            if (index > 0) leading.push({ type: 'literal', value: '/' });
            leading.push({ type, value });
          });
        }
      }
      if (this._era) {
        const table = INTL_ERA[this._era] || INTL_ERA.short;
        if (leading.length) leading.push({ type: 'literal', value: ' ' });
        leading.push({ type: 'era', value: zoned.year > 0 ? table[1] : table[0] });
      }

      const trailing = [];
      const hasTime = Boolean(this._hour || this._minute || this._second || this._fractionalSecondDigits !== undefined);
      if (hasTime) {
        const fields = [];
        let dayPeriod = null;
        if (this._hour) {
          const { displayHour, dayPeriod: period, padByDefault } = intlHourParts(this._hourCycle, zoned.hour);
          dayPeriod = period;
          const padded = this._hour === '2-digit' || padByDefault;
          fields.push(['hour', padded ? intlPad(displayHour, 2) : String(displayHour)]);
        }
        // A minute/second shown next to a larger unit is part of an ICU `hm`/`ms`/`hms` pattern and always has two digits.
        if (this._minute) fields.push(['minute', this._minute === '2-digit' || this._hour || this._second ? intlPad(zoned.minute, 2) : String(zoned.minute)]);
        if (this._second) {
          const whole = this._second === '2-digit' || this._minute || this._hour ? intlPad(zoned.second, 2) : String(zoned.second);
          fields.push(['second', whole]);
          if (this._fractionalSecondDigits !== undefined) {
            fields.push(['fractionalSecond', intlPad(zoned.millisecond, 3).slice(0, this._fractionalSecondDigits), '.']);
          }
        } else if (this._fractionalSecondDigits !== undefined) {
          fields.push(['fractionalSecond', intlPad(zoned.millisecond, 3).slice(0, this._fractionalSecondDigits)]);
        }
        fields.forEach(([type, value, separator], index) => {
          if (index > 0) trailing.push({ type: 'literal', value: separator || ':' });
          trailing.push({ type, value });
        });
        if (dayPeriod) {
          trailing.push({ type: 'literal', value: ' ' });
          trailing.push({ type: 'dayPeriod', value: dayPeriod });
        }
      }
      if (this._timeZoneName) {
        if (trailing.length) trailing.push({ type: 'literal', value: ' ' });
        trailing.push({ type: 'timeZoneName', value: intlTimeZoneName(this._timeZoneName, zoned, this.locale) });
      }

      if (leading.length && trailing.length) {
        // Real en-US `Intl.DateTimeFormat` joins a combined date+time
        // with `" at "` when the month is spelled out in full (`'long'`
        // -- real ICU's "full"/"long" date patterns), and with `", "`
        // otherwise (`'numeric'`/`'2-digit'`/`'short'`/`'narrow'` month,
        // or no month at all) -- confirmed against real Node's own
        // output for both cases, not guessed.
        const connector = this._month === 'long' ? ' at ' : ', ';
        return [...leading, { type: 'literal', value: connector }, ...trailing];
      }
      return leading.length ? leading : trailing;
    }

    _format(date) {
      return this.formatToParts(date).map(part => part.value).join('');
    }

    get format() {
      return intlBoundFunction(DTF_FORMAT, this, DateTimeFormatImpl, 'Intl.DateTimeFormat.prototype.format', dtf => date => __intlHiddenDateTimeFormatImpl._format.call(dtf, date));
    }

    // The ECMA-402 default field set (year/month/day numeric) when no
    // field options were given.
    _effectiveOptions() {
      const hasAny = this._weekday || this._era || this._year || this._month || this._day ||
        this._hour || this._minute || this._second || this._dayPeriod ||
        this._fractionalSecondDigits !== undefined;
      return {
        weekday: this._weekday,
        era: this._era,
        year: this._year || (hasAny ? undefined : 'numeric'),
        month: this._month || (hasAny ? undefined : 'numeric'),
        day: this._day || (hasAny ? undefined : 'numeric'),
        hour: this._hour,
        minute: this._minute,
        second: this._second,
        dayPeriod: this._dayPeriod,
        fractionalSecondDigits: this._fractionalSecondDigits,
        timeZoneName: this._timeZoneName,
        hour12: this._explicitHour12,
        hourCycle: this._explicitHourCycle,
      };
    }

    // `Intl.DateTimeFormat.prototype.formatRange` (ECMA-402) via ICU4C's
    // interval formatter under the opt-in `--icu4c`; without it, a
    // documented approximation joining the two formatted endpoints.
    formatRange(startDate, endDate) {
      if (typeof startDate === 'bigint' || typeof endDate === 'bigint') throw new TypeError('Cannot convert BigInt to number');
      const startMs = Number(startDate);
      const endMs = Number(endDate);
      if (!Number.isFinite(startMs) || !Number.isFinite(endMs)) {
        throw new RangeError('Invalid time value');
      }
      const start = intlZonedParts(this._timeZone, startMs);
      const end = intlZonedParts(this._timeZone, endMs);
      if (!start.valid || !end.valid) {
        throw new RangeError('Invalid time value');
      }
      if (this._useRealLocaleData && typeof __thaw_intl_datetime_range_icu4c === 'function') {
        const options = __intlHiddenDateTimeFormatImpl._effectiveOptions.call(this);
        const startParts = { ...start, timeZone: this._timeZone };
        const endParts = { ...end, timeZone: this._timeZone };
        const formatted = __thaw_intl_datetime_range_icu4c(
          this.locale,
          JSON.stringify(options),
          JSON.stringify(startParts),
          JSON.stringify(endParts),
        );
        if (formatted) return formatted;
      }
      const ranged = intlRangeParts(this, startMs, endMs, start, end);
      // A range that collapses to one value reads as `format()` does (plain space before AM/PM).
      if (ranged) {
        const text = ranged.map(part => part.value).join('');
        return ranged.every(part => part.source === 'shared') ? text.replace(/\u202f/g, ' ') : text;
      }
      const startParts = this.formatToParts(startMs);
      if (startMs === endMs) return startParts.map(part => part.value).join('');
      const { shared, startMiddle, endMiddle, trailing } = intlPartitionRange(
        startParts,
        this.formatToParts(endMs),
      );
      const separator = '\u2009\u2013\u2009';
      return [...shared, ...startMiddle, { value: separator }, ...endMiddle, ...trailing]
        .map(part => part.value)
        .join('');
    }

    // `Intl.DateTimeFormat.prototype.formatRangeToParts` -- ICU4C marks
    // each argument's own fields with a span, giving the real
    // shared/startRange/endRange sources.
    formatRangeToParts(startDate, endDate) {
      if (typeof startDate === 'bigint' || typeof endDate === 'bigint') throw new TypeError('Cannot convert BigInt to number');
      const startMs = Number(startDate);
      const endMs = Number(endDate);
      if (!Number.isFinite(startMs) || !Number.isFinite(endMs)) {
        throw new RangeError('Invalid time value');
      }
      const start = intlZonedParts(this._timeZone, startMs);
      const end = intlZonedParts(this._timeZone, endMs);
      if (!start.valid || !end.valid) {
        throw new RangeError('Invalid time value');
      }
      if (this._useRealLocaleData && typeof __thaw_intl_datetime_range_parts_icu4c === 'function') {
        const options = __intlHiddenDateTimeFormatImpl._effectiveOptions.call(this);
        const startParts = { ...start, timeZone: this._timeZone };
        const endParts = { ...end, timeZone: this._timeZone };
        const parts = JSON.parse(
          __thaw_intl_datetime_range_parts_icu4c(
            this.locale,
            JSON.stringify(options),
            JSON.stringify(startParts),
            JSON.stringify(endParts),
          ),
        );
        if (parts.length) return parts;
      }
      const ranged = intlRangeParts(this, startMs, endMs, start, end);
      if (ranged) return ranged;
      const startParts = this.formatToParts(startMs);
      if (startMs === endMs) {
        return startParts.map(part => ({ ...part, source: 'shared' }));
      }
      const { shared, startMiddle, endMiddle, trailing } = intlPartitionRange(
        startParts,
        this.formatToParts(endMs),
      );
      return [
        ...shared.map(part => ({ ...part, source: 'shared' })),
        ...startMiddle.map(part => ({ ...part, source: 'startRange' })),
        { type: 'literal', value: '\u2009\u2013\u2009', source: 'shared' },
        ...endMiddle.map(part => ({ ...part, source: 'endRange' })),
        ...trailing.map(part => ({ ...part, source: 'shared' })),
      ];
    }
  }

  const __intlHiddenDateTimeFormatImpl = {};
  for (const name of ['_effectiveOptions', '_format', '_formatTimeOnlyParts', '_formatToPartsEnglishFastPath', '_formatToPartsRealLocale', '_withFlexibleDayPeriod']) { __intlHiddenDateTimeFormatImpl[name] = DateTimeFormatImpl.prototype[name]; delete DateTimeFormatImpl.prototype[name]; }

  class NumberFormatImpl {
    constructor(locale, options) {
      const opts = options || {};
      // Same real-per-locale-or-English-fast-path split as
      // `DateTimeFormat` above (M6): only the digit/grouping rendering
      // changes here -- rounding, sign, and `style: 'unit'`'s English
      // forms are locale-independent arithmetic already correct as-is.
      this._useRealLocaleData = typeof __thaw_intl_number_format === 'function';
      const localeTag = intlRequestedLocale(locale);
      // An explicit `numberingSystem` overrides the locale's own default,
      // exactly like `DateTimeFormat`'s `calendar`/`numberingSystem`
      // above (reusing `Intl.Locale`'s own tag rewriting).
      this._tagLocale = this._useRealLocaleData ? localeTag : 'en-US';
      this.locale = this._useRealLocaleData
        ? (opts.numberingSystem !== undefined
            ? new Locale(localeTag, { numberingSystem: opts.numberingSystem }).toString()
            : localeTag)
        : 'en-US';
      this._style = opts.style || 'decimal';
      if (!['decimal', 'percent', 'currency', 'unit'].includes(this._style)) throw new RangeError(`Invalid style: ${this._style}`);
      this._unit = opts.unit;
      this._unitDisplay = opts.unitDisplay || 'short';
      if (this._style === 'unit' && !intlValidUnit(this._unit)) {
        throw new RangeError(`Invalid unit argument for Intl.NumberFormat() '${this._unit}'`);
      }
      if (!['long', 'short', 'narrow'].includes(this._unitDisplay)) {
        throw new RangeError(`Invalid unitDisplay: ${this._unitDisplay}`);
      }
      this._currency = opts.currency === undefined ? undefined : String(opts.currency).toUpperCase();
      this._currencyDisplay = opts.currencyDisplay || 'symbol';
      if (this._style === 'currency' && !/^[A-Z]{3}$/.test(this._currency || '')) {
        throw new TypeError('Currency code is required with currency style');
      }
      if (!['symbol', 'narrowSymbol', 'code', 'name'].includes(this._currencyDisplay)) {
        throw new RangeError(`Invalid currencyDisplay: ${this._currencyDisplay}`);
      }
      this._useGrouping = intlNormalizeUseGrouping(opts.useGrouping);
      this._minimumIntegerDigits = intlIntegerOption(opts.minimumIntegerDigits, 1, 1, 21);
      let defaultMinFraction = 0;
      let defaultMaxFraction = this._style === 'percent' ? 0 : 3;
      if (this._style === 'currency') {
        let digits = 2;
        if (typeof __thaw_intl_currency_fraction_digits === 'function') {
          const resolved = __thaw_intl_currency_fraction_digits(this._currency);
          if (resolved !== null && resolved !== undefined) digits = resolved;
        }
        defaultMinFraction = digits;
        defaultMaxFraction = digits;
      }
      const minimumFraction = intlIntegerOption(opts.minimumFractionDigits, undefined, 0, 100);
      const maximumFraction = intlIntegerOption(opts.maximumFractionDigits, undefined, 0, 100);
      this._minimumFractionDigits = minimumFraction === undefined
        ? Math.min(defaultMinFraction, maximumFraction === undefined ? defaultMinFraction : maximumFraction)
        : minimumFraction;
      this._maximumFractionDigits = maximumFraction === undefined
        ? Math.max(defaultMaxFraction, this._minimumFractionDigits)
        : maximumFraction;
      if (this._maximumFractionDigits < this._minimumFractionDigits) {
        throw new RangeError('maximumFractionDigits is less than minimumFractionDigits');
      }
      this._digitOptionsGiven = [opts.minimumFractionDigits, opts.maximumFractionDigits, opts.minimumSignificantDigits, opts.maximumSignificantDigits]
        .some(option => option !== undefined);
      this._useGroupingGiven = opts.useGrouping !== undefined;
      this._significant = opts.minimumSignificantDigits !== undefined || opts.maximumSignificantDigits !== undefined;
      this._minimumSignificantDigits = intlIntegerOption(opts.minimumSignificantDigits, 1, 1, 21);
      this._maximumSignificantDigits = intlIntegerOption(opts.maximumSignificantDigits, Math.max(this._minimumSignificantDigits, 21), this._minimumSignificantDigits, 21);
      this._signDisplay = opts.signDisplay === undefined ? 'auto' : String(opts.signDisplay);
      if (!['auto', 'never', 'always', 'exceptZero', 'negative'].includes(this._signDisplay)) {
        throw new RangeError(`Invalid signDisplay: ${this._signDisplay}`);
      }
      this._currencySign = opts.currencySign === undefined ? 'standard' : String(opts.currencySign);
      if (!['standard', 'accounting'].includes(this._currencySign)) {
        throw new RangeError(`Invalid currencySign: ${this._currencySign}`);
      }
      this._roundingMode = intlEnumOption(opts.roundingMode, INTL_ROUNDING_MODES, 'halfExpand', 'roundingMode', 'Intl.NumberFormat');
      this._roundingPriority = intlEnumOption(opts.roundingPriority, ['auto', 'morePrecision', 'lessPrecision'], 'auto', 'roundingPriority', 'Intl.NumberFormat');
      this._trailingZeroDisplay = intlEnumOption(opts.trailingZeroDisplay, ['auto', 'stripIfInteger'], 'auto', 'trailingZeroDisplay', 'Intl.NumberFormat');
      this._roundingIncrement = opts.roundingIncrement === undefined ? 1 : Number(opts.roundingIncrement);
      if (!INTL_ROUNDING_INCREMENTS.includes(this._roundingIncrement)) {
        throw new RangeError('roundingIncrement value is out of range.');
      }
      if (this._roundingIncrement !== 1) {
        if (this._significant) throw new TypeError('RoundingType is not fractionDigits');
        if (this._maximumFractionDigits !== this._minimumFractionDigits) {
          throw new RangeError('maximumFractionDigits value is out of range.');
        }
      }
      this._numberingSystem = opts.numberingSystem;
      const requestedNotation = opts.notation === undefined ? 'standard' : String(opts.notation);
      if (!['standard', 'scientific', 'engineering', 'compact'].includes(requestedNotation)) {
        throw new RangeError(`Invalid notation: ${requestedNotation}`);
      }
      this._compactDisplay = intlEnumOption(opts.compactDisplay, ['short', 'long'], 'short', 'compactDisplay', 'Intl.NumberFormat');
      // `scientific`/`engineering`/`compact` are implemented for the plain
      // decimal style only (the overwhelmingly common case); anything else
      // keeps standard formatting and reports `standard`, so
      // `resolvedOptions` stays truthful about what was actually done.
      this._notation = this._style === 'decimal' && requestedNotation !== 'standard'
        ? requestedNotation
        : 'standard';
    }

    // Real `SetNumberFormatDigitOptions`' `signDisplay` handling: `-0`
    // counts as negative for `auto`/`always` (so `-0` renders `"-0"`)
    // but not for `negative`/`exceptZero` (which treat it as zero).
    _signFor(number, exact = null, roundedNonzero = null) {
      const negative = exact === null ? number < 0 || Object.is(number, -0) : exact.negative;
      const nonzero = roundedNonzero === null
        ? (exact === null ? number !== 0 : exact.nonzero) : roundedNonzero;
      switch (this._signDisplay) {
        case 'never': return '';
        case 'always': return negative ? '-' : '+';
        case 'exceptZero': return nonzero ? (negative ? '-' : '+') : '';
        case 'negative': return negative && nonzero ? '-' : '';
        default: return negative ? '-' : '';
      }
    }

    // The scientific/engineering rendering (`notation`): the digit
    // options apply to the *mantissa*, and the (locale-rendered)
    // exponent is appended as `E<exp>`. `engineering` uses an exponent
    // that's a multiple of 3. `E` (not a locale exponent symbol like
    // `ar-SA`'s `أس` or `fa`'s `×۱۰^`) is a documented approximation --
    // it matches every curated locale whose numbering system is Latin
    // (`en`/`de`/`fr`/`ja`/`ar`/`bn`), where localized exponent symbols
    // aren't available without new data.
    _formatScientific(number, original) {
      const exact = __intlHiddenNumberFormatImpl._exactScientificDigits.call(this, original);
      if (exact !== null) {
        const render = digits => __intlHiddenNumberFormatImpl._renderDigits.call(this, digits, false);
        return { text: `${render(exact.mantissa)}E${exact.exponent < 0n ? '-' : ''}${render(String(exact.exponent < 0n ? -exact.exponent : exact.exponent))}`,
          nonzero: exact.nonzero };
      }
      const magnitude = Math.abs(number);
      const minFrac = this._minimumFractionDigits === undefined ? 0 : this._minimumFractionDigits;
      const maxFrac = this._maximumFractionDigits === undefined ? 3 : this._maximumFractionDigits;
      let exponent = 0;
      if (magnitude !== 0) {
        exponent = this._notation === 'engineering'
          ? Math.floor(Math.log10(magnitude) / 3) * 3
          : Math.floor(Math.log10(magnitude));
        const mantissa = magnitude / Math.pow(10, exponent);
        const rounded = this._significant
          ? intlPluralOperand(mantissa, true, 0, 0, this._minimumSignificantDigits, this._maximumSignificantDigits, this._roundingMode)
          : intlPluralOperand(mantissa, false, minFrac, Math.max(minFrac, maxFrac), 0, 0, this._roundingMode);
        // Rounding the mantissa can carry it up a magnitude (`9.99` ->
        // `10`); pair it with the exponent that produced.
        const roundedMagnitude = Number(rounded);
        if (roundedMagnitude >= (this._notation === 'engineering' ? 1000 : 10)) {
          exponent += this._notation === 'engineering' ? 3 : 1;
        }
      }
      const mantissa = magnitude === 0 ? 0 : magnitude / Math.pow(10, exponent);
      const mantissaText = this._significant
        ? intlPluralOperand(mantissa, true, 0, 0, this._minimumSignificantDigits, this._maximumSignificantDigits, this._roundingMode)
        : intlPluralOperand(mantissa, false, minFrac, Math.max(minFrac, maxFrac), 0, 0, this._roundingMode);
      const render = digits => this._useRealLocaleData
        ? String(__thaw_intl_number_format(this.locale, digits, false))
        : digits;
      return { text: `${render(mantissaText)}E${exponent < 0 ? '-' : ''}${render(String(Math.abs(exponent)))}`,
        nonzero: /[1-9]/.test(mantissaText) };
    }

    _exactScientificDigits(value) {
      const text = typeof value === 'bigint' ? value.toString()
        : typeof value === 'string' ? value.trim()
        : typeof value === 'number' && Number.isFinite(value) && this._style === 'percent' &&
            !Number.isFinite(value * 100) ? String(value)
        : typeof value === 'number' && Number.isFinite(value) && !Object.is(value, -0) && this._roundingIncrement !== 1
          ? intlExpandExponential(String(value)) : null;
      if (text === null) return null;
      const match = /^([+-]?)(?:(\d+)(?:\.(\d*))?|\.(\d+))(?:[eE]([+-]?\d+))?$/.exec(text);
      if (!match) return null;
      const power = BigInt(match[5] || 0);
      const coefficient = `${match[2] || '0'}${match[3] === undefined ? match[4] || '' : match[3]}`;
      const leading = /^0*/.exec(coefficient)[0].length;
      const significant = coefficient.slice(leading);
      const exponent10 = significant ? BigInt((match[2] || '0').length - leading - 1) + power +
        (this._style === 'percent' ? 2n : 0n) : 0n;
      let exponent = significant && this._notation === 'engineering'
        ? exponent10 - ((exponent10 % 3n) + 3n) % 3n : exponent10;
      const width = significant ? Number(exponent10 - exponent + 1n) : 1;
      const padded = (significant || '0').padEnd(width, '0');
      const signed = match[1] === '-' ? '-' : '';
      const raw = `${signed}${padded.slice(0, width)}${padded.length > width ? `.${padded.slice(width)}` : ''}`;
      // Percent's two decimal places are already reflected in exponent10;
      // rounding this mantissa must not scale it again, including on carry.
      let rounded = __intlHiddenNumberFormatImpl._exactStandardDigits.call(this, raw, false);
      if (rounded === null) return null;
      const carryWidth = this._notation === 'engineering' ? 3 : 1;
      if (rounded.intPart.length > carryWidth) {
        exponent += BigInt(carryWidth);
        const shifted = `${signed}${rounded.intPart.slice(0, -carryWidth)}.${rounded.intPart.slice(-carryWidth)}${rounded.fracPart}`;
        rounded = __intlHiddenNumberFormatImpl._exactStandardDigits.call(this, shifted, false);
        if (rounded === null) return null;
      }
      return { mantissa: rounded.fracPart ? `${rounded.intPart}.${rounded.fracPart}` : rounded.intPart,
        exponent, negative: signed === '-', nonzero: rounded.nonzero };
    }

    _exactNotationDigits(value) {
      // Compact strings retain their 10k ceiling; BigInts match the native
      // signed decimal input ceiling.
      if (this._notation === 'compact' &&
          ((typeof value === 'string' && value.trim().length > 10000) ||
           (typeof value === 'bigint' && value.toString().length > 32000))) return null;
      return this._notation === 'scientific' || this._notation === 'engineering'
        ? __intlHiddenNumberFormatImpl._exactScientificDigits.call(this, value) : __intlHiddenNumberFormatImpl._exactStandardDigits.call(this, value);
    }

    resolvedOptions() {
      const resolvedLocale = this._useRealLocaleData && typeof __thaw_intl_datetime_resolved_options === 'function'
        ? JSON.parse(__thaw_intl_datetime_resolved_options(this.locale)) : null;
      const result = {
        locale: this._tagLocale || this.locale,
        numberingSystem: resolvedLocale && resolvedLocale.numberingSystem ? resolvedLocale.numberingSystem : 'latn',
        style: this._style,
      };
      if (this._style === 'unit') {
        result.unit = this._unit;
        result.unitDisplay = this._unitDisplay;
      } else if (this._style === 'currency') {
        result.currency = this._currency;
        result.currencyDisplay = this._currencyDisplay;
        result.currencySign = this._currencySign;
      }
      result.minimumIntegerDigits = this._minimumIntegerDigits;
      // Compact notation without digit options rounds to the nearest integer or two significant digits, whichever is
      // more precise (CLDR's compact pattern default); the grouping then also defaults to `min2`.
      const compactDefault = this._notation === 'compact' && !this._digitOptionsGiven;
      if (compactDefault) {
        result.minimumFractionDigits = 0;
        result.maximumFractionDigits = 0;
        result.minimumSignificantDigits = 1;
        result.maximumSignificantDigits = 2;
      } else if (this._roundingPriority !== 'auto') {
        result.minimumFractionDigits = this._minimumFractionDigits;
        result.maximumFractionDigits = this._maximumFractionDigits;
        result.minimumSignificantDigits = this._minimumSignificantDigits;
        result.maximumSignificantDigits = this._maximumSignificantDigits;
      } else if (this._significant) {
        result.minimumSignificantDigits = this._minimumSignificantDigits;
        result.maximumSignificantDigits = this._maximumSignificantDigits;
      } else {
        const minFrac = this._minimumFractionDigits === undefined ? 0 : this._minimumFractionDigits;
        const maxFrac = this._maximumFractionDigits === undefined
          ? (this._style === 'percent' ? 0 : 3)
          : this._maximumFractionDigits;
        result.minimumFractionDigits = minFrac;
        result.maximumFractionDigits = Math.max(minFrac, maxFrac);
      }
      result.useGrouping = compactDefault && !this._useGroupingGiven ? 'min2' : this._useGrouping;
      result.notation = this._notation;
      if (this._notation === 'compact') result.compactDisplay = this._compactDisplay;
      result.signDisplay = this._signDisplay;
      result.roundingIncrement = this._roundingIncrement;
      result.roundingMode = this._roundingMode;
      result.roundingPriority = compactDefault ? 'morePrecision' : this._roundingPriority;
      result.trailingZeroDisplay = this._trailingZeroDisplay;
      return result;
    }

    // The standard-notation digit computation (significant- or
    // fraction-digit rounding, integer zero-padding, effective grouping),
    // shared by `format` and `formatToParts`.
    _exactStandardDigits(value, applyPercentScale = true) {
      const text = typeof value === 'bigint' ? value.toString()
        : typeof value === 'string' ? value.trim()
        : typeof value === 'number' && Number.isFinite(value) && this._style === 'percent' &&
            !Number.isFinite(value * 100) ? String(value)
        // a non-default rounding mode must round the shortest decimal form, not the binary float (1 / 1e-9 is not exact)
        : typeof value === 'number' && Number.isFinite(value)
          ? (Object.is(value, -0) ? '-0' : intlExpandExponential(String(value))) : null;
      if (text === null) return null;
      const match = /^([+-]?)(?:(\d+)(?:\.(\d*))?|\.(\d+))(?:[eE]([+-]?\d+))?$/.exec(text);
      if (!match) return null;
      const exponent = BigInt(match[5] || 0);
      const fraction = match[3] === undefined ? (match[4] || '') : match[3];
      let scale = BigInt(fraction.length) - exponent - (applyPercentScale && this._style === 'percent' ? 2n : 0n);
      let digits = `${match[2] || '0'}${fraction}`.replace(/^0+/, '') || '0';
      // `roundingPriority`: both the significant- and the fraction-digit rounding apply and the one that keeps
      // fewer (`lessPrecision`) or more (`morePrecision`) digits wins; `auto` follows which options were given.
      let useSig = this._significant;
      if (this._roundingPriority !== 'auto') {
        const leading = digits === '0' ? 0 : digits.length - Number(scale) - 1;
        const magnitudeSig = leading - this._maximumSignificantDigits + 1;
        const magnitudeFrac = -this._maximumFractionDigits;
        useSig = this._roundingPriority === 'morePrecision' ? magnitudeSig <= magnitudeFrac : magnitudeSig > magnitudeFrac;
      }
      const cut = useSig
        ? BigInt(Math.max(0, digits.length - this._maximumSignificantDigits))
        : scale > BigInt(this._maximumFractionDigits) ? scale - BigInt(this._maximumFractionDigits) : 0n;
      if (this._roundingIncrement !== 1 && !useSig) {
        ({ digits, scale } = intlRoundToIncrement(digits, scale, this._maximumFractionDigits, this._roundingIncrement,
          match[1] === '-', this._roundingMode));
      } else if (cut > 0n) {
        digits = intlRoundDecimalDigits(digits, cut, match[1] === '-', this._roundingMode);
        scale -= cut;
      }
      if (useSig) {
        if (digits === '0') {
          scale = BigInt(this._minimumSignificantDigits - 1);
        } else if (digits.length < this._minimumSignificantDigits) {
          const padding = this._minimumSignificantDigits - digits.length;
          digits += '0'.repeat(padding);
          scale += BigInt(padding);
        }
      } else if (digits === '0') {
        scale = 0n;
      }
      let significantDigits = digits.length;
      // A standard-notation result of this size cannot be materialized as a
      // JS string. Never turn its finite input into binary64 Infinity.
      if (scale > BigInt(Number.MAX_SAFE_INTEGER) || scale < -BigInt(Number.MAX_SAFE_INTEGER)) {
        throw new RangeError('Intl numeric output is too large');
      }
      const places = Number(scale);
      const intPart = places < 0 ? digits + '0'.repeat(-places)
        : places >= digits.length ? '0' : digits.slice(0, -places) || digits;
      let fracPart = places <= 0 ? '' : places >= digits.length
        ? '0'.repeat(places - digits.length) + digits : digits.slice(-places);
      while (fracPart.endsWith('0') && (useSig
        ? significantDigits > this._minimumSignificantDigits
        : fracPart.length > this._minimumFractionDigits)) {
        fracPart = fracPart.slice(0, -1);
        significantDigits -= 1;
      }
      if (!useSig) fracPart = fracPart.padEnd(this._minimumFractionDigits, '0');
      if (this._trailingZeroDisplay === 'stripIfInteger' && /^0*$/.test(fracPart)) fracPart = '';
      return { intPart, fracPart, negative: match[1] === '-', nonzero: /[1-9]/.test(digits) };
    }

    _standardDigits(number, original) {
      let intPart;
      let fracPart;
      const exact = __intlHiddenNumberFormatImpl._exactStandardDigits.call(this, original);
      if (exact !== null) {
        intPart = exact.intPart;
        fracPart = exact.fracPart;
      } else if (this._significant) {
        // `ToRawPrecision` -- the requested significant-digit count is
        // what governs the visible digits (and thus the trailing zeros),
        // not `toFixed`'s fraction count.
        const [whole, frac = ''] = intlPluralOperand(
          number,
          true,
          0,
          0,
          this._minimumSignificantDigits,
          this._maximumSignificantDigits,
          this._roundingMode,
        ).split('.');
        intPart = whole;
        fracPart = frac;
      } else {
        let minFrac = this._minimumFractionDigits;
        let maxFrac = this._maximumFractionDigits;
        if (minFrac === undefined && maxFrac === undefined) {
          // The real per-currency minor-unit digit count (e.g. 0 for
          // JPY/KRW, 2 for USD/EUR, 3 for BHD/KWD), via
          // `__thaw_intl_currency_fraction_digits`'s vendored CLDR data
          // -- not a single hand-picked "JPY is the only exception"
          // guess, which would have been wrong for every other real
          // zero-decimal currency (confirmed: real Node also gives KRW 0
          // digits and BHD 3, not just JPY 0/everything-else 2).
          let currencyDigits = 2;
          if (this._style === 'currency' && typeof __thaw_intl_currency_fraction_digits === 'function') {
            const resolved = __thaw_intl_currency_fraction_digits(this._currency);
            if (resolved !== null && resolved !== undefined) currencyDigits = resolved;
          }
          minFrac = this._style === 'currency' ? currencyDigits : 0;
          maxFrac = this._style === 'currency' ? minFrac : (this._style === 'percent' ? 0 : 3);
        } else if (minFrac === undefined) {
          minFrac = 0;
        } else if (maxFrac === undefined) {
          maxFrac = Math.max(minFrac, 3);
        }
        if (maxFrac < minFrac) maxFrac = minFrac;
        const fixed = Math.abs(intlRound(number, Math.pow(10, -maxFrac), this._roundingMode)).toFixed(maxFrac);
        const [wholePart, fracPartRaw = ''] = fixed.split('.');
        fracPart = fracPartRaw;
        while (fracPart.length > minFrac && fracPart.endsWith('0')) {
          fracPart = fracPart.slice(0, -1);
        }
        intPart = wholePart;
      }
      while (intPart.length < this._minimumIntegerDigits) intPart = `0${intPart}`;
      // `useGrouping: 'min2'` groups only once the integer part exceeds
      // four digits (real ECMA-402); `'auto'`/`'always'` group normally.
      const groupDigits = this._useGrouping === false
        ? false
        : this._useGrouping === 'min2' ? intPart.length > 4 : true;
      return { intPart, fracPart, groupDigits, nonzero: /[1-9]/.test(intPart + fracPart) };
    }

    get format() {
      return intlBoundFunction(NF_FORMAT, this, NumberFormatImpl, 'Intl.NumberFormat.prototype.format', nf => value => __intlHiddenNumberFormatImpl._format.call(nf, value));
    }

    _format(value) {
      const input = Number(value);
      const number = this._style === 'percent' ? input * 100 : input;
      const exact = __intlHiddenNumberFormatImpl._exactNotationDigits.call(this, value);
      // NaN and the infinities take the locale's symbols and the style's pattern from the same native formatter
      // `toLocaleString` uses (the digit-string paths below cannot represent them).
      if (!Number.isFinite(input) && exact === null &&
          typeof __thaw_intl_number_non_finite === 'function') {
        const options = [`style=${this._style}`, `signDisplay=${this._signDisplay}`];
        if (this._style === 'currency') options.push(`currency=${this._currency}`, `currencyDisplay=${this._currencyDisplay}`);
        if (this._style === 'unit') options.push(`unit=${this._unit}`, `unitDisplay=${this._unitDisplay}`);
        return String(__thaw_intl_number_non_finite(this.locale,
          Number.isNaN(input) ? 'NaN' : input < 0 ? '-Infinity' : 'Infinity', options.join('\u001f')));
      }
      if (this._notation === 'compact' && typeof __thaw_intl_compact_number === 'function') {
        // The compact pattern itself chooses the mantissa's precision, so
        // the raw number is passed through rather than `intl.js`'s own
        // rounded digit string. A known divergence: icu4x rounds compact
        // mantissas half-to-even (real ECMA-402 default is `halfExpand`),
        // so an exact tie differs (`1650` -> `1.6K` vs Node's `1.7K`).
        return String(__thaw_intl_compact_number(this.locale,
          typeof value === 'bigint' || typeof value === 'string' ? String(value)
            : Object.is(number, -0) ? '-0' : intlExpandExponential(String(number)),
          this._compactDisplay === 'long'));
      }
      if (this._notation !== 'standard') {
        const scientific = __intlHiddenNumberFormatImpl._formatScientific.call(this, number, value);
        return `${__intlHiddenNumberFormatImpl._signFor.call(this, number, exact,
          Number.isFinite(number) || exact !== null ? scientific.nonzero : null)}${scientific.text}`;
      }
      const { intPart, fracPart, groupDigits, nonzero } = __intlHiddenNumberFormatImpl._standardDigits.call(this, number, value);
      const sign = __intlHiddenNumberFormatImpl._signFor.call(this, number, exact,
        Number.isFinite(number) || exact !== null ? nonzero : null);
      const digits = fracPart ? `${intPart}.${fracPart}` : intPart;
      const signedDigits = `${sign}${digits}`;
      if (this._style === 'percent' && typeof __thaw_intl_percent_format === 'function') {
        // The cached percent formatter emits no group parts to strip, so an
        // ungrouped request swaps the grouped core out through the exact-core path.
        const result = (digits.length > 32000 || !groupDigits) && typeof __thaw_intl_percent_format_large === 'function'
          ? __thaw_intl_percent_format_large(this.locale, __intlHiddenNumberFormatImpl._styleProbeRepresentative.call(this, signedDigits),
              __intlHiddenNumberFormatImpl._renderDigits.call(this, digits, groupDigits), groupDigits)
          : __thaw_intl_percent_format(this.locale, signedDigits, groupDigits);
        if (result) return result;
      }
      if (this._style === 'currency') {
        // `currencySign: 'accounting'` renders a negative amount in
        // parentheses (no minus sign), matching real ECMA-402.
        const accounting = this._currencySign === 'accounting' && sign === '-';
        const value = accounting ? digits : signedDigits;
        if (typeof __thaw_intl_currency_format === 'function') {
          const result = digits.length > 32000 && typeof __thaw_intl_currency_format_large === 'function'
            ? __thaw_intl_currency_format_large(this.locale,
                this._currencyDisplay === 'name' ? __intlHiddenNumberFormatImpl._styleRepresentative.call(this, value) : __intlHiddenNumberFormatImpl._styleProbeRepresentative.call(this, value),
                __intlHiddenNumberFormatImpl._renderDigits.call(this, digits, groupDigits), this._currency, this._currencyDisplay, groupDigits)
            : __thaw_intl_currency_format(this.locale, value, this._currency, this._currencyDisplay, groupDigits);
          if (result) {
            return accounting ? `(${result})` : result;
          }
        }
        const text = `${this._currency} ${value}`;
        return accounting ? `(${text})` : text;
      }
      if (this._style === 'unit' && typeof __thaw_intl_unit_format === 'function') {
        const result = digits.length > 32000 && typeof __thaw_intl_unit_format_large === 'function'
          ? __thaw_intl_unit_format_large(this.locale, __intlHiddenNumberFormatImpl._styleRepresentative.call(this, signedDigits),
              __intlHiddenNumberFormatImpl._renderDigits.call(this, digits, groupDigits), this._unit, this._unitDisplay, groupDigits)
          : __thaw_intl_unit_format(this.locale, signedDigits, this._unit, this._unitDisplay, groupDigits);
        if (result) return result;
      }
      // Sign is handled here, not passed to the native call: it's
      // applied identically across every curated locale (confirmed),
      // so there's no need to push it through a locale-data lookup.
      const rendered = __intlHiddenNumberFormatImpl._renderDigits.call(this, digits, groupDigits);
      const signed = `${sign}${rendered}`;
      if (this._style === 'percent') return `${signed}%`;
      if (this._style === 'currency') return `${this._currency} ${signed}`;
      if (this._style !== 'unit') return signed;
      // Native unit table (CLDR) unavailable: bare number and unit id.
      return `${signed} ${this._unit.replaceAll('-', ' ')}`;
    }

    _renderDigits(text, grouping) {
      if (text === 'Infinity') return '\u221e';
      if (!this._useRealLocaleData) {
        return grouping ? text.replace(/\B(?=(\d{3})+(?!\d))/g, ',') : text;
      }
      // fixed_decimal has an i16 magnitude. The common path stays native;
      // long exact input uses symbols sampled from that same locale.
      if (text.length <= 32000) return String(__thaw_intl_number_format(this.locale, text, grouping));
      const { glyphs, group, primary, secondary, decimal } = __intlHiddenNumberFormatImpl._largeLocaleSymbols.call(this);
      const sign = text.startsWith('-') || text.startsWith('+') ? text[0] : '';
      const unsigned = sign ? text.slice(1) : text;
      const [integer, fraction] = unsigned.split('.');
      const localize = digits => [...digits].map(digit => glyphs[digit.charCodeAt(0) - 48]).join('');
      let whole = localize(integer);
      if (grouping && group && integer.length > primary) {
        const pieces = [];
        let end = integer.length;
        let width = primary;
        while (end > width) {
          pieces.unshift(localize(integer.slice(end - width, end)));
          end -= width;
          width = secondary;
        }
        pieces.unshift(localize(integer.slice(0, end)));
        whole = pieces.join(group);
      }
      return `${sign}${whole}${fraction === undefined ? '' : decimal + localize(fraction)}`;
    }

    // icu_plurals only observes the low 18 integer digits, plus a high-
    // magnitude flag, and the first 18 visible fraction digits. Keep those
    // operands while asking ICU for the original style's affixes.
    _styleRepresentative(text) {
      const sign = text.startsWith('-') || text.startsWith('+') ? text[0] : '';
      const [integer, fraction = ''] = (sign ? text.slice(1) : text).split('.');
      const significant = integer.replace(/^0+/, '') || '0';
      const reduced = significant.length > 18 ? `1${significant.slice(-18)}` : significant;
      return `${sign}${reduced}${fraction ? `.${fraction.slice(0, 18)}` : ''}`;
    }

    // Percent and currency symbol/code patterns are independent of numeric
    // plural category. A fixed high-magnitude pair keeps their first-digit
    // probe valid even when significant-digit formatting yields 40k leading
    // fractional zeros and the true value's integer part is zero.
    _styleProbeRepresentative(text) {
      const sign = text.startsWith('-') || text.startsWith('+') ? text[0] : '';
      return `${sign}1${'0'.repeat(18)}`;
    }

    _largeLocaleSymbols() {
      if (this._cachedLargeLocaleSymbols) return this._cachedLargeLocaleSymbols;
      const glyphs = Array.from({ length: 10 }, (_, digit) =>
        String(__thaw_intl_number_format(this.locale, String(digit), false)));
      const decimal = String(__thaw_intl_number_format(this.locale, '1.5', false))
        .slice(glyphs[1].length, -glyphs[5].length);
      // Some locales leave 1000 ungrouped but group larger numbers. Probe
      // enough digits to see both primary and secondary group widths, then
      // count digit glyphs rather than Unicode scalars in each segment.
      const probe = String(__thaw_intl_number_format(this.locale, '1234567890123', true));
      let offset = 0;
      let segment = 0;
      let group = '';
      const widths = [];
      for (const digit of '1234567890123') {
        const glyph = glyphs[digit.charCodeAt(0) - 48];
        if (!probe.startsWith(glyph, offset)) {
          const next = probe.indexOf(glyph, offset);
          if (next < 0) throw new RangeError('Cannot identify Intl grouping symbols');
          const separator = probe.slice(offset, next);
          if (group && separator !== group) throw new RangeError('Inconsistent Intl grouping symbols');
          group = separator;
          widths.push(segment);
          segment = 0;
          offset = next;
        }
        offset += glyph.length;
        segment++;
      }
      if (offset !== probe.length) throw new RangeError('Cannot identify Intl grouping symbols');
      widths.push(segment);
      const primary = widths.length > 1 ? widths[widths.length - 1] : 3;
      const secondary = widths.length > 2 ? widths[widths.length - 2] : primary;
      this._cachedLargeLocaleSymbols = { glyphs, decimal, group, primary, secondary };
      return this._cachedLargeLocaleSymbols;
    }

    _groupSeparator() {
      if (!this._useRealLocaleData) return ',';
      if (this._cachedLargeLocaleSymbols) return this._cachedLargeLocaleSymbols.group;
      const probe = String(__thaw_intl_number_format(this.locale, '1000', true));
      return probe.length > 4 ? probe.slice(1, probe.length - 3) : ',';
    }

    _decimalSeparator() {
      if (!this._useRealLocaleData) return '.';
      const probe = String(__thaw_intl_number_format(this.locale, '1.5', false));
      return probe.length > 2 ? probe.slice(1, probe.length - 1) : '.';
    }

    _numericParts(intPart, fracPart, groupDigits) {
      const parts = [];
      const whole = __intlHiddenNumberFormatImpl._renderDigits.call(this, intPart, groupDigits);
      const separator = groupDigits ? __intlHiddenNumberFormatImpl._groupSeparator.call(this) : null;
      if (separator && whole.includes(separator)) {
        whole.split(separator).forEach((segment, index) => {
          if (index > 0) parts.push({ type: 'group', value: separator });
          parts.push({ type: 'integer', value: segment });
        });
      } else {
        parts.push({ type: 'integer', value: whole });
      }
      if (fracPart) {
        parts.push({ type: 'decimal', value: __intlHiddenNumberFormatImpl._decimalSeparator.call(this) });
        parts.push({ type: 'fraction', value: __intlHiddenNumberFormatImpl._renderDigits.call(this, fracPart, false) });
      }
      return parts;
    }

    _affixType() {
      if (this._style === 'percent') return 'percentSign';
      if (this._style === 'currency') return 'currency';
      if (this._style === 'unit') return 'unit';
      return 'literal';
    }

    // The non-numeric affixes around the number (currency symbol, unit
    // text, percent sign, punctuation/space) as typed parts.
    _affixParts(text) {
      if (!text) return [];
      const parts = [];
      let buffer = '';
      const flush = () => {
        if (buffer) parts.push({ type: __intlHiddenNumberFormatImpl._affixType.call(this), value: buffer });
        buffer = '';
      };
      for (const character of text) {
        if (
          character === ' ' || character === '\u00a0' || character === '\u202f' ||
          character === '\u2009' || character === '(' || character === ')' ||
          character === '\u200e' || character === '\u200f' || character === '\u061c'
        ) {
          flush();
          parts.push({ type: 'literal', value: character });
        } else {
          buffer += character;
        }
      }
      flush();
      return parts;
    }

    _scientificParts(text) {
      const separatorIndex = text.indexOf('E');
      const mantissa = text.slice(0, separatorIndex);
      const exponent = text.slice(separatorIndex + 1);
      const decimal = __intlHiddenNumberFormatImpl._decimalSeparator.call(this);
      let whole = mantissa;
      let fraction = '';
      const dot = mantissa.indexOf(decimal);
      if (dot >= 0) {
        whole = mantissa.slice(0, dot);
        fraction = mantissa.slice(dot + decimal.length);
      }
      const parts = [{ type: 'integer', value: whole }];
      if (fraction) {
        parts.push({ type: 'decimal', value: decimal });
        parts.push({ type: 'fraction', value: fraction });
      }
      parts.push({ type: 'exponentSeparator', value: 'E' });
      if (exponent.startsWith('-')) {
        parts.push({ type: 'exponentMinusSign', value: '-' });
        parts.push({ type: 'exponentInteger', value: exponent.slice(1) });
      } else {
        parts.push({ type: 'exponentInteger', value: exponent });
      }
      return parts;
    }

    _localizedDigitSet() {
      if (!this._useRealLocaleData) return new Set('0123456789');
      const rendered = String(__thaw_intl_number_format(this.locale, '0123456789', false));
      return new Set([...rendered]);
    }

    // Splits an already-rendered compact string (`"1.2K"`, `"123.456"`,
    // `"1.2 thousand"`, `"1.5万"`) into numeric + compact parts.
    _compactParts(text) {
      const digits = __intlHiddenNumberFormatImpl._localizedDigitSet.call(this);
      const decimal = __intlHiddenNumberFormatImpl._decimalSeparator.call(this);
      const group = __intlHiddenNumberFormatImpl._groupSeparator.call(this);
      let split = 0;
      while (split < text.length) {
        const character = text[split];
        if (digits.has(character) || character === decimal || character === group) {
          split += 1;
        } else {
          break;
        }
      }
      const numeric = text.slice(0, split);
      let suffix = text.slice(split);
      let whole = numeric;
      let fraction = '';
      const dot = numeric.indexOf(decimal);
      if (dot >= 0) {
        whole = numeric.slice(0, dot);
        fraction = numeric.slice(dot + decimal.length);
      }
      const parts = [];
      if (group && whole.includes(group)) {
        whole.split(group).forEach((segment, index) => {
          if (index > 0) parts.push({ type: 'group', value: group });
          parts.push({ type: 'integer', value: segment });
        });
      } else {
        parts.push({ type: 'integer', value: whole });
      }
      if (fraction) {
        parts.push({ type: 'decimal', value: decimal });
        parts.push({ type: 'fraction', value: fraction });
      }
      if (suffix) {
        if (/^\s/.test(suffix)) {
          parts.push({ type: 'literal', value: suffix[0] });
          suffix = suffix.slice(1);
        }
        if (suffix) parts.push({ type: 'compact', value: suffix });
      }
      return parts;
    }

    // `Intl.NumberFormat.prototype.formatToParts` (ECMA-402): standard
    // notation is rebuilt from the localized numeric core plus typed
    // affixes; `compact` parses the rendered compact string into numeric +
    // `compact` parts; `scientific`/`engineering` emit mantissa +
    // `exponentSeparator`/`exponentInteger` parts.
    formatToParts(value) {
      const exact = __intlHiddenNumberFormatImpl._exactNotationDigits.call(this, value);
      const input = exact !== null ? value : Number(value);
      const full = __intlHiddenNumberFormatImpl._format.call(this, input);
      const number = this._style === 'percent' ? Number(input) * 100 : Number(input);
      if (!Number.isFinite(number) && exact === null) {
        const type = Number.isNaN(number) ? 'nan' : 'infinity';
        const sign = __intlHiddenNumberFormatImpl._signFor.call(this, number, exact);
        const marker = type === 'nan'
          ? (typeof __thaw_intl_nan_symbol === 'function' ? String(__thaw_intl_nan_symbol(this.locale)) : 'NaN')
          : '\u221e';
        const index = full.indexOf(marker);
        if (index < 0) return [{ type, value: full }];
        const prefix = full.slice(0, index);
        const parts = [];
        // the locale's own minus may be U+2212 (fi, fa) rather than the ASCII hyphen `_signFor` returns
        const signText = sign ? [sign, '\u2212', '-'].find(candidate => prefix.includes(candidate)) : undefined;
        const signIndex = signText ? prefix.indexOf(signText) : -1;
        if (signIndex < 0) parts.push(...__intlHiddenNumberFormatImpl._affixParts.call(this, prefix));
        else {
          parts.push(...__intlHiddenNumberFormatImpl._affixParts.call(this, prefix.slice(0, signIndex)));
          parts.push({ type: sign === '-' ? 'minusSign' : 'plusSign', value: signText });
          parts.push(...__intlHiddenNumberFormatImpl._affixParts.call(this, prefix.slice(signIndex + signText.length)));
        }
        parts.push({ type, value: marker });
        parts.push(...__intlHiddenNumberFormatImpl._affixParts.call(this, full.slice(index + marker.length)));
        return parts;
      }
      const scientific = this._notation === 'scientific' || this._notation === 'engineering'
        ? __intlHiddenNumberFormatImpl._formatScientific.call(this, number, input) : null;
      const standardDigits = this._notation === 'standard'
        ? __intlHiddenNumberFormatImpl._standardDigits.call(this, number, input) : null;
      const sign = __intlHiddenNumberFormatImpl._signFor.call(this, number, exact,
        scientific ? scientific.nonzero : standardDigits ? standardDigits.nonzero : null);
      if (this._notation === 'compact') {
        const parts = [];
        let text = full;
        if (text.startsWith('-')) {
          parts.push({ type: 'minusSign', value: '-' });
          text = text.slice(1);
        }
        parts.push(...__intlHiddenNumberFormatImpl._compactParts.call(this, text));
        return parts;
      }
      if (this._notation === 'scientific' || this._notation === 'engineering') {
        const parts = [];
        if (sign) parts.push({ type: sign === '-' ? 'minusSign' : 'plusSign', value: sign });
        parts.push(...__intlHiddenNumberFormatImpl._scientificParts.call(this, scientific.text));
        return parts;
      }
      const { intPart, fracPart, groupDigits } = standardDigits;
      const numeric = __intlHiddenNumberFormatImpl._numericParts.call(this, intPart, fracPart, groupDigits);
      const core = numeric.map(part => part.value).join('');
      const index = full.indexOf(core);
      if (index < 0) {
        return [{ type: 'literal', value: full }];
      }
      let prefix = full.slice(0, index);
      const suffix = full.slice(index + core.length);
      const parts = [];
      if (sign && prefix.startsWith(sign)) {
        parts.push({ type: sign === '-' ? 'minusSign' : 'plusSign', value: sign });
        prefix = prefix.slice(sign.length);
      }
      parts.push(...__intlHiddenNumberFormatImpl._affixParts.call(this, prefix));
      parts.push(...numeric);
      parts.push(...__intlHiddenNumberFormatImpl._affixParts.call(this, suffix));
      return parts;
    }

    // ICU number skeleton for `formatRange` (style/notation/sign/
    // grouping/precision), matching the digit options `format` applies.
    _rangeSkeleton() {
      const tokens = [];
      if (this._style === 'percent') {
        tokens.push('percent');
        // The endpoint strings have already been scaled by 100.
        tokens.push('scale/0.01');
      } else if (this._style === 'currency') {
        tokens.push(`currency/${this._currency}`);
        if (this._currencyDisplay === 'code') tokens.push('unit-width-iso-code');
        else if (this._currencyDisplay === 'name') tokens.push('unit-width-full-name');
        else if (this._currencyDisplay === 'narrowSymbol') tokens.push('unit-width-narrow');
      } else if (this._style === 'unit') {
        tokens.push(`unit/${this._unit}`);
        if (this._unitDisplay === 'narrow') tokens.push('unit-width-narrow');
        else if (this._unitDisplay === 'long') tokens.push('unit-width-full-name');
      }
      if (this._notation === 'compact') {
        tokens.push(this._compactDisplay === 'long' ? 'compact-long' : 'compact-short');
      } else if (this._notation === 'scientific' || this._notation === 'engineering') {
        tokens.push(this._notation);
      }
      if (this._useGrouping === false) tokens.push('group-off');
      if (this._minimumIntegerDigits > 1) tokens.push(`integer-width/*${'0'.repeat(this._minimumIntegerDigits)}`);
      if (this._signDisplay === 'always') tokens.push('sign-always');
      else if (this._signDisplay === 'never') tokens.push('sign-never');
      else if (this._signDisplay === 'exceptZero') tokens.push('sign-except-zero');
      else if (this._signDisplay === 'negative') tokens.push('sign-negative');
      if (this._significant) {
        let precision = '@'.repeat(this._minimumSignificantDigits);
        if (this._maximumSignificantDigits > this._minimumSignificantDigits) {
          precision += '#'.repeat(this._maximumSignificantDigits - this._minimumSignificantDigits);
        }
        tokens.push(precision);
      } else {
        let minFrac = this._minimumFractionDigits;
        let maxFrac = this._maximumFractionDigits;
        if (minFrac === undefined && maxFrac === undefined) {
          let currencyDigits = 2;
          if (this._style === 'currency' && typeof __thaw_intl_currency_fraction_digits === 'function') {
            const resolved = __thaw_intl_currency_fraction_digits(this._currency);
            if (resolved !== null && resolved !== undefined) currencyDigits = resolved;
          }
          minFrac = this._style === 'currency' ? currencyDigits : 0;
          maxFrac = this._style === 'currency' ? minFrac : (this._style === 'percent' ? 0 : 3);
        } else if (minFrac === undefined) {
          minFrac = 0;
        } else if (maxFrac === undefined) {
          maxFrac = Math.max(minFrac, 3);
        }
        if (maxFrac < minFrac) maxFrac = minFrac;
        if (maxFrac > 0) {
          tokens.push('.' + '0'.repeat(minFrac) + '#'.repeat(Math.max(0, maxFrac - minFrac)));
        }
      }
      return tokens.join(' ');
    }

    // `Intl.NumberFormat.prototype.formatRange` (ECMA-402) via ICU4C's
    // number range formatter under the opt-in `--icu4c`; without it, a
    // documented approximation joining the two `format()` results with an
    // en dash (`~n` for equal endpoints).
    formatRange(start, end) {
      const startNumber = this._style === 'percent' ? Number(start) * 100 : Number(start);
      const endNumber = this._style === 'percent' ? Number(end) * 100 : Number(end);
      const startExact = __intlHiddenNumberFormatImpl._exactNotationDigits.call(this, start);
      const endExact = __intlHiddenNumberFormatImpl._exactNotationDigits.call(this, end);
      if ((!Number.isFinite(startNumber) && startExact === null) ||
          (!Number.isFinite(endNumber) && endExact === null)) {
        throw new RangeError('Invalid value');
      }
      const scientific = this._notation === 'scientific' || this._notation === 'engineering';
      const nativeExact = intlNativeRangeInputFits(start) && intlNativeRangeInputFits(end) &&
        (!scientific || (__intlHiddenNumberFormatImpl._exactStandardDigits.call(this, start) !== null && __intlHiddenNumberFormatImpl._exactStandardDigits.call(this, end) !== null));
      if (nativeExact && typeof __thaw_intl_number_range_icu4c === 'function') {
        const asText = (number, exact, { intPart, fracPart }) =>
          `${(exact ? exact.negative : number < 0 || Object.is(number, -0)) ? '-' : ''}${intPart}${fracPart ? `.${fracPart}` : ''}`;
        const startText = asText(startNumber, startExact, __intlHiddenNumberFormatImpl._standardDigits.call(this, startNumber, start));
        const endText = asText(endNumber, endExact, __intlHiddenNumberFormatImpl._standardDigits.call(this, endNumber, end));
        const formatted = __thaw_intl_number_range_icu4c(
          this.locale,
          __intlHiddenNumberFormatImpl._rangeSkeleton.call(this),
          startText,
          endText,
        );
        if (formatted) return formatted;
      }
      const same = startExact && endExact
        ? (scientific
          ? startExact.mantissa === endExact.mantissa && startExact.exponent === endExact.exponent
          : startExact.intPart === endExact.intPart && startExact.fracPart === endExact.fracPart) &&
          __intlHiddenNumberFormatImpl._signFor.call(this, startNumber, startExact) === __intlHiddenNumberFormatImpl._signFor.call(this, endNumber, endExact)
        : startNumber === endNumber;
      if (same) return `~${__intlHiddenNumberFormatImpl._format.call(this, start)}`;
      const separator = __intlHiddenNumberFormatImpl._numberRangeSeparator.call(this);
      if (!__intlHiddenNumberFormatImpl._rangeSharesAffixes.call(this)) {
        return `${__intlHiddenNumberFormatImpl._format.call(this, start)}${separator}${__intlHiddenNumberFormatImpl._format.call(this, end)}`;
      }
      const { shared, startMiddle, endMiddle, trailing } = intlPartitionRange(
        this.formatToParts(start),
        this.formatToParts(end),
        true,
      );
      return [...shared, ...startMiddle, { value: separator }, ...endMiddle, ...trailing]
        .map(part => part.value)
        .join('');
    }

    _numberRangeSeparator() {
      return this._notation === 'compact' || this._style === 'currency' || this._style === 'percent'
        ? ' \u2013 '
        : '\u2013';
    }

    // Currency/percent symbols (and compact suffixes) repeat on *both*
    // endpoints, so they aren't shared range text; every other style's
    // common affixes (a unit's `" days"`, decimal digits) are.
    _rangeSharesAffixes() {
      return !(
        this._notation === 'compact' ||
        this._style === 'currency' ||
        this._style === 'percent'
      );
    }

    // `Intl.NumberFormat.prototype.formatRangeToParts` -- ICU4C number
    // range spans give the real shared/startRange/endRange sources.
    formatRangeToParts(start, end) {
      const startNumber = this._style === 'percent' ? Number(start) * 100 : Number(start);
      const endNumber = this._style === 'percent' ? Number(end) * 100 : Number(end);
      const startExact = __intlHiddenNumberFormatImpl._exactNotationDigits.call(this, start);
      const endExact = __intlHiddenNumberFormatImpl._exactNotationDigits.call(this, end);
      if ((!Number.isFinite(startNumber) && startExact === null) ||
          (!Number.isFinite(endNumber) && endExact === null)) {
        throw new RangeError('Invalid value');
      }
      const scientific = this._notation === 'scientific' || this._notation === 'engineering';
      const nativeExact = intlNativeRangeInputFits(start) && intlNativeRangeInputFits(end) &&
        (!scientific || (__intlHiddenNumberFormatImpl._exactStandardDigits.call(this, start) !== null && __intlHiddenNumberFormatImpl._exactStandardDigits.call(this, end) !== null));
      if (nativeExact && typeof __thaw_intl_number_range_parts_icu4c === 'function') {
        const asText = (number, exact, { intPart, fracPart }) =>
          `${(exact ? exact.negative : number < 0 || Object.is(number, -0)) ? '-' : ''}${intPart}${fracPart ? `.${fracPart}` : ''}`;
        const parts = JSON.parse(
          __thaw_intl_number_range_parts_icu4c(
            this.locale,
            __intlHiddenNumberFormatImpl._rangeSkeleton.call(this),
            asText(startNumber, startExact, __intlHiddenNumberFormatImpl._standardDigits.call(this, startNumber, start)),
            asText(endNumber, endExact, __intlHiddenNumberFormatImpl._standardDigits.call(this, endNumber, end)),
          ),
        );
        if (parts.length) return parts;
      }
      const same = startExact && endExact
        ? (scientific
          ? startExact.mantissa === endExact.mantissa && startExact.exponent === endExact.exponent
          : startExact.intPart === endExact.intPart && startExact.fracPart === endExact.fracPart) &&
          __intlHiddenNumberFormatImpl._signFor.call(this, startNumber, startExact) === __intlHiddenNumberFormatImpl._signFor.call(this, endNumber, endExact)
        : startNumber === endNumber;
      if (same) {
        return [
          { type: 'approximatelySign', value: '~', source: 'shared' },
          ...this.formatToParts(start).map(part => ({ ...part, source: 'shared' })),
        ];
      }
      const separator = __intlHiddenNumberFormatImpl._numberRangeSeparator.call(this);
      if (!__intlHiddenNumberFormatImpl._rangeSharesAffixes.call(this)) {
        return [
          ...this.formatToParts(start).map(part => ({ ...part, source: 'startRange' })),
          { type: 'literal', value: separator, source: 'shared' },
          ...this.formatToParts(end).map(part => ({ ...part, source: 'endRange' })),
        ];
      }
      const { shared, startMiddle, endMiddle, trailing } = intlPartitionRange(
        this.formatToParts(start),
        this.formatToParts(end),
        true,
      );
      return [
        ...shared.map(part => ({ ...part, source: 'shared' })),
        ...startMiddle.map(part => ({ ...part, source: 'startRange' })),
        { type: 'literal', value: separator, source: 'shared' },
        ...endMiddle.map(part => ({ ...part, source: 'endRange' })),
        ...trailing.map(part => ({ ...part, source: 'shared' })),
      ];
    }
  }

  const __intlHiddenNumberFormatImpl = {};
  for (const name of ['_affixParts', '_affixType', '_compactParts', '_decimalSeparator', '_exactNotationDigits', '_exactScientificDigits', '_exactStandardDigits', '_format', '_formatScientific', '_groupSeparator', '_largeLocaleSymbols', '_localizedDigitSet', '_numberRangeSeparator', '_numericParts', '_rangeSharesAffixes', '_rangeSkeleton', '_renderDigits', '_scientificParts', '_signFor', '_standardDigits', '_styleProbeRepresentative', '_styleRepresentative']) { __intlHiddenNumberFormatImpl[name] = NumberFormatImpl.prototype[name]; delete NumberFormatImpl.prototype[name]; }

  class ListFormat {
    constructor(locale, options) {
      const opts = options || {};
      this._useRealLocaleData = typeof __thaw_intl_list_format === 'function';
      this.locale = this._useRealLocaleData ? intlRequestedLocale(locale, 'en-US', intlListLocale) : 'en-US';
      this._type = intlEnumOption(opts.type, ['conjunction', 'disjunction', 'unit'], 'conjunction', 'type', 'Intl.ListFormat');
      this._style = intlEnumOption(opts.style, ['long', 'short', 'narrow'], 'long', 'style', 'Intl.ListFormat');
    }

    format(list) {
      const items = list === undefined ? [] : Array.from(list);
      const bad = items.find(item => typeof item !== 'string');
      if (bad !== undefined || items.some(item => typeof item !== 'string')) throw new TypeError(`Iterable yielded ${String(bad)} which is not a string`);
      if (this._useRealLocaleData) {
        const kind = this._type === 'disjunction' ? 'or' : this._type === 'unit' ? 'unit' : 'and';
        return __thaw_intl_list_format(this.locale, kind, this._style, JSON.stringify(items));
      }
      if (items.length === 0) return '';
      if (items.length === 1) return items[0];
      const conjunction = this._type === 'disjunction' ? 'or' : 'and';
      if (items.length === 2) return `${items[0]} ${conjunction} ${items[1]}`;
      return `${items.slice(0, -1).join(', ')}, ${conjunction} ${items[items.length - 1]}`;
    }

    resolvedOptions() {
      return { locale: this.locale, type: this._type, style: this._style };
    }

    // ECMA-402 `formatToParts`: format unique placeholders, then split the result around them.
    formatToParts(list) {
      const items = list === undefined ? [] : Array.from(list);
      const bad = items.find(item => typeof item !== 'string');
      if (bad !== undefined || items.some(item => typeof item !== 'string')) throw new TypeError(`Iterable yielded ${String(bad)} which is not a string`);
      const marks = items.map((_, i) => `\uFDD0${i}\uFDD1`);
      const text = this.format(marks);
      const parts = [];
      let at = 0;
      for (let i = 0; i < items.length; i++) {
        const pos = text.indexOf(marks[i], at);
        if (pos > at) parts.push({ type: 'literal', value: text.slice(at, pos) });
        parts.push({ type: 'element', value: items[i] });
        at = pos + marks[i].length;
      }
      if (at < text.length) parts.push({ type: 'literal', value: text.slice(at) });
      return parts;
    }
  }

  // `Intl.Locale` -- real BCP-47 identity backed by `icu4x`
  // (`intl_locale.rs`, docs/design/intl-polyfill.md's "Real CLDR data
  // via icu4x" section). Only defined when the `intl` Cargo feature is
  // compiled in (`__thaw_intl_locale_parse` exists) -- a program that
  // never references `Intl.Locale`/`PluralRules`/`Collator`/`Segmenter`/
  // `RelativeTimeFormat` doesn't link `thaw-icu-data` at all
  // (`crates/thaw-cli/src/build.rs`'s `source_uses_intl`), so this class
  // simply doesn't exist for it -- matching real `Intl.Locale` not
  // existing at all is the wrong shape (it always exists in real Node),
  // but no program can observe the difference unless it actually names
  // `Intl.Locale`, which is exactly what turns the feature on.
  // Declared unconditionally (not gated by the `if` below) so
  // `DateTimeFormat`'s own `calendar`/`numberingSystem` constructor
  // option handling can reuse it internally even when `Intl.Locale`
  // itself isn't meant to be publicly exposed yet -- its methods only
  // ever get called from a code path that already checked the native
  // global exists (`_useRealLocaleData`), so the class body itself
  // never touches anything unavailable.
  // CLDR/IANA data behind the `Intl.Locale` data getters, cached per instance (not a prototype member).
  const INTL_LOCALE_DATA = new WeakMap();
  function intlLocaleData(locale) {
    let data = INTL_LOCALE_DATA.get(locale);
    if (data === undefined) {
      data = JSON.parse(__thaw_intl_locale_data(locale._baseName));
      INTL_LOCALE_DATA.set(locale, data);
    }
    return data;
  }

  class Locale {
      constructor(tag, options) {
        if (tag === undefined || tag === null) {
          throw new TypeError("First argument to Intl.Locale constructor can't be empty or missing");
        }
        const base = INTL_LOCALE_TAGS.has(tag) ? INTL_LOCALE_TAGS.get(tag) : String(tag);
        const opts = options === undefined ? {} : Object(options);
        const original = JSON.parse(__thaw_intl_locale_parse(base));
        if (!original.valid) throw new RangeError('Incorrect locale information provided');
        let effectiveTag = original.tag;
        const subtags0 = effectiveTag.split('-');
        const identity = ['language', 'script', 'region'].map(key => {
          const value = opts[key];
          return value === undefined ? original[key] : String(value);
        });
        if (identity.some((value, index) => value !== [original.language, original.script, original.region][index])) {
          const baseLength = 1 + (original.script ? 1 : 0) + (original.region ? 1 : 0);
          effectiveTag = [...identity.filter(Boolean), ...subtags0.slice(baseLength)].join('-');
          if (identity[0] === null || !/^[A-Za-z]{2,3}$|^[A-Za-z]{5,8}$/.test(identity[0])) {
            throw new RangeError('Incorrect locale information provided');
          }
        }
        const keyword = (name, value) => value === undefined ? undefined
          : name === 'kn' ? (value ? '' : 'false') : String(value);
        const overrides = [['ca', opts.calendar], ['nu', opts.numberingSystem], ['co', opts.collation],
          ['hc', opts.hourCycle], ['kf', opts.caseFirst], ['kn', opts.numeric === undefined ? undefined : !!opts.numeric]]
          .map(([key, value]) => [key, keyword(key, value)])
          .filter(([, value]) => value !== undefined);
        if (overrides.length) {
          const subtags = effectiveTag.split('-');
          const unicode = subtags.findIndex(part => part === 'u');
          const end = unicode < 0
            ? subtags.findIndex((part, index) => index > 0 && part.length === 1 && part > 'u')
            : subtags.findIndex((part, index) => index > unicode && part.length === 1);
          const stop = end < 0 ? subtags.length : end;
          const body = unicode < 0 ? [] : subtags.slice(unicode + 1, stop);
          const attributes = [];
          const keywords = new Map();
          let index = 0;
          while (index < body.length && body[index].length !== 2) attributes.push(body[index++]);
          while (index < body.length) {
            const key = body[index++];
            const values = [];
            while (index < body.length && body[index].length !== 2) values.push(body[index++]);
            keywords.set(key, values.join('-'));
          }
          for (const [key, value] of overrides) keywords.set(key, String(value));
          const updated = ['u', ...attributes, ...[...keywords].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0)
            .flatMap(([key, value]) => [key, ...(value ? value.split('-') : [])])];
          subtags.splice(unicode < 0 ? stop : unicode, unicode < 0 ? 0 : stop - unicode, ...updated);
          effectiveTag = subtags.join('-');
        }
        const parsed = JSON.parse(__thaw_intl_locale_parse(effectiveTag));
        if (!parsed.valid) throw new RangeError('Incorrect locale information provided');
        this._tag = parsed.tag;
        INTL_LOCALE_TAGS.set(this, parsed.tag);
        this._baseName = parsed.baseName;
        this._language = parsed.language;
        this._script = parsed.script;
        this._region = parsed.region;
        this._calendar = parsed.calendar;
        this._numberingSystem = parsed.numberingSystem;
        this._collation = parsed.collation;
        this._hourCycle = parsed.hourCycle;
        this._caseFirst = parsed.caseFirst;
        this._numeric = parsed.numeric;
      }

      get language() {
        return this._language;
      }

      get script() {
        return this._script === null ? undefined : this._script;
      }

      get region() {
        return this._region === null ? undefined : this._region;
      }

      get calendar() {
        return this._calendar === null ? undefined : this._calendar;
      }

      get numberingSystem() {
        return this._numberingSystem === null ? undefined : this._numberingSystem;
      }

      get collation() {
        return this._collation === null ? undefined : this._collation;
      }

      get hourCycle() {
        return this._hourCycle === null ? undefined : this._hourCycle;
      }

      get caseFirst() {
        return this._caseFirst === null ? undefined : this._caseFirst;
      }

      get numeric() {
        return this._numeric === '' || this._numeric === 'true';
      }

      get baseName() {
        return this._baseName;
      }

      // Unicode-extension values (`-u-ca-`, `-u-co-`, `-u-hc-`, `-u-nu-`) replace the locale's own list.
      get calendars() {
        return this._calendar === null ? intlLocaleData(this).calendars.slice() : [this._calendar];
      }

      get collations() {
        return this._collation === null ? intlLocaleData(this).collations.slice() : [this._collation];
      }

      get hourCycles() {
        return this._hourCycle === null ? [intlLocaleData(this).hourCycle] : [this._hourCycle];
      }

      get numberingSystems() {
        return this._numberingSystem === null ? [intlLocaleData(this).numberingSystem] : [this._numberingSystem];
      }

      get textInfo() {
        return { direction: intlLocaleData(this).direction };
      }

      get timeZones() {
        const zones = intlLocaleData(this).timeZones;
        return zones === null || zones === undefined ? undefined : zones.slice();
      }

      get weekInfo() {
        const info = intlLocaleData(this).weekInfo;
        return { firstDay: info.firstDay, weekend: info.weekend.slice(), minimalDays: info.minimalDays };
      }

      toString() {
        return this._tag;
      }

      // `maximize()`/`minimize()` preserve the original instance's own
      // Unicode extension keywords (confirmed against real Node) --
      // only the language/script/region subtags themselves transform.
      _withTransformedSubtags(transformed) {
        return new Locale(transformed.tag);
      }

      maximize() {
        return __intlHiddenLocale._withTransformedSubtags.call(this, JSON.parse(__thaw_intl_locale_maximize(this._tag)));
      }

      minimize() {
        return __intlHiddenLocale._withTransformedSubtags.call(this, JSON.parse(__thaw_intl_locale_minimize(this._tag)));
      }
  }

  const __intlHiddenLocale = {};
  for (const name of ['_withTransformedSubtags']) { __intlHiddenLocale[name] = Locale.prototype[name]; delete Locale.prototype[name]; }

  // `Intl.PluralRules` (M8) -- entirely new, no prior English-only
  // version existed. `minimum`/`maximumFractionDigits` and
  // `minimum`/`maximumSignificantDigits` are honored by formatting the
  // operand the same way `Intl.NumberFormat` would (so the ICU plural
  // rules see the real visible-fraction-digit count, which is what
  // distinguishes e.g. `en` `one` for `1` from `other` for `1.0`);
  // `resolvedOptions().pluralCategories` returns the locale's real
  // categories via `__thaw_intl_plural_categories`.
  class PluralRules {
    constructor(locale, options) {
      const opts = options || {};
      this.locale = intlRequestedLocale(locale, 'en-US', intlPluralLocale);
      this._type = intlEnumOption(opts.type, ['cardinal', 'ordinal'], 'cardinal', 'type', 'Intl.PluralRules');
      this._significant = opts.minimumSignificantDigits !== undefined || opts.maximumSignificantDigits !== undefined;
      this._minimumIntegerDigits = intlIntegerOption(opts.minimumIntegerDigits, 1, 1, 21);
      this._minimumFractionDigits = intlIntegerOption(opts.minimumFractionDigits, 0, 0, 100);
      this._maximumFractionDigits = intlIntegerOption(opts.maximumFractionDigits, Math.max(this._minimumFractionDigits, 3), this._minimumFractionDigits, 100);
      this._minimumSignificantDigits = intlIntegerOption(opts.minimumSignificantDigits, 1, 1, 21);
      this._maximumSignificantDigits = intlIntegerOption(opts.maximumSignificantDigits, Math.max(this._minimumSignificantDigits, 21), this._minimumSignificantDigits, 21);
      this._roundingMode = intlEnumOption(opts.roundingMode, INTL_ROUNDING_MODES, 'halfExpand', 'roundingMode', 'Intl.PluralRules');
    }

    _operandString(value) {
      const number = Number(value);
      if (!Number.isFinite(number)) throw new RangeError(`Invalid value: ${String(value)}`);
      return intlPluralOperand(
        number,
        this._significant,
        this._minimumFractionDigits,
        this._maximumFractionDigits,
        this._minimumSignificantDigits,
        this._maximumSignificantDigits,
        this._roundingMode,
      );
    }

    select(value) {
      const number = Number(value);
      if (!Number.isFinite(number) || typeof __thaw_intl_plural_category !== 'function') return 'other';
      return __thaw_intl_plural_category(this.locale, this._type, __intlHiddenPluralRules._operandString.call(this, number));
    }

    // `Intl.PluralRules.prototype.selectRange` (ECMA-402) from CLDR's plural ranges (`PluralRulesWithRanges`).
    selectRange(start, end) {
      const startNumber = Number(start);
      const endNumber = Number(end);
      if (!Number.isFinite(startNumber) || !Number.isFinite(endNumber)) {
        throw new RangeError('selectRange requires finite start and end values');
      }
      return typeof __thaw_intl_plural_range === 'function'
        ? __thaw_intl_plural_range(
          this.locale,
          this._type,
          __intlHiddenPluralRules._operandString.call(this, startNumber),
          __intlHiddenPluralRules._operandString.call(this, endNumber),
        )
        : 'other';
    }

    resolvedOptions() {
      const pluralCategories = typeof __thaw_intl_plural_categories === 'function'
        ? JSON.parse(__thaw_intl_plural_categories(this.locale, this._type))
        : ['other'];
      const result = {
        locale: this.locale,
        type: this._type,
        minimumIntegerDigits: this._minimumIntegerDigits,
      };
      if (this._significant) {
        result.minimumSignificantDigits = this._minimumSignificantDigits;
        result.maximumSignificantDigits = this._maximumSignificantDigits;
      } else {
        result.minimumFractionDigits = this._minimumFractionDigits;
        result.maximumFractionDigits = this._maximumFractionDigits;
      }
      result.pluralCategories = pluralCategories;
      result.roundingIncrement = 1;
      result.roundingMode = this._roundingMode;
      result.roundingPriority = 'auto';
      result.trailingZeroDisplay = 'auto';
      return result;
    }
  }

  const __intlHiddenPluralRules = {};
  for (const name of ['_operandString']) { __intlHiddenPluralRules[name] = PluralRules.prototype[name]; delete PluralRules.prototype[name]; }

  // `Intl.Collator` (M9). `usage: 'search'` selects the search collation
  // (`intl_collator.rs`); a `-u-co-search` locale extension is ignored, as
  // in Node, so it is dropped from the resolved locale.
  class CollatorImpl {
    constructor(locale, options) {
      const opts = options || {};
      let requested = {};
      const base = intlRequestedLocale(locale, 'en-US', tag => {
        const resolved = intlCollatorLocale(tag);
        if (resolved) requested = intlUnicodeKeywords(tag);
        return resolved;
      });
      this._usage = intlEnumOption(opts.usage, ['sort', 'search'], 'sort', 'usage', 'Intl.Collator');
      let collation = requested.co;
      let fromOption = false;
      if (opts.collation !== undefined) {
        fromOption = true;
        collation = String(opts.collation);
        if (!/^[a-z0-9]{3,8}(-[a-z0-9]{3,8})*$/i.test(collation)) throw new RangeError(`Invalid collation : ${collation}`);
        collation = collation.toLowerCase();
      }
      const types = typeof __thaw_intl_locale_data === 'function' ? JSON.parse(__thaw_intl_locale_data(base)).collations || [] : [];
      if (this._usage === 'search' || collation === undefined || collation === 'search' || !types.includes(collation)) collation = undefined;
      const isDefault = collation === intlDefaultCollation(base);
      this._collation = collation === undefined || isDefault ? 'default' : collation;
      // A collation option naming the locale's own default type leaves the locale unchanged.
      if (isDefault && fromOption) collation = undefined;
      let numeric = requested.kn === '' || requested.kn === 'true' ? true : requested.kn === 'false' ? false : undefined;
      if (opts.numeric !== undefined) numeric = Boolean(opts.numeric);
      const kf = ['upper', 'lower', 'false'].includes(requested.kf) ? requested.kf : undefined;
      this._sensitivity = intlEnumOption(opts.sensitivity, ['base', 'accent', 'case', 'variant'], 'variant', 'sensitivity', 'Intl.Collator');
      const caseFirst = intlEnumOption(opts.caseFirst, ['upper', 'lower', 'false'], undefined, 'caseFirst', 'Intl.Collator');
      const defaults = typeof __thaw_intl_collator_defaults === 'function'
        ? JSON.parse(__thaw_intl_collator_defaults(this._usage === 'search' ? `${base}-u-co-search` : collation !== undefined ? `${base}-u-co-${collation}` : base)) : { caseFirst: 'false', ignorePunctuation: false };
      this._caseFirst = caseFirst !== undefined ? caseFirst : kf !== undefined ? kf : defaults.caseFirst;
      this._numeric = numeric === undefined ? false : numeric;
      this._ignorePunctuation = opts.ignorePunctuation === undefined ? defaults.ignorePunctuation : Boolean(opts.ignorePunctuation);
      let tag = base;
      const ext = [];
      // Node also leaves the type out of the locale for a bare `zh-<region>` base (`zh-TW`, `zh-CN`) when it came from the option.
      if (collation !== undefined && !(fromOption && /^zh-[A-Z]{2}$/.test(base))) ext.push(`co-${collation}`);
      if (kf !== undefined) ext.push(`kf-${kf}`);
      if (requested.kn === '' || requested.kn === 'true') ext.push('kn');
      else if (requested.kn === 'false') ext.push('kn-false');
      if (ext.length) tag += `-u-${ext.join('-')}`;
      this.locale = tag;
    }

    get compare() {
      return intlBoundFunction(COLLATOR_COMPARE, this, CollatorImpl, 'Intl.Collator.prototype.compare', c => (a, b) => __intlHiddenCollatorImpl._compare.call(c, a, b));
    }

    _compare(a, b) {
      return __thaw_intl_collator_compare(
        this.locale,
        this._sensitivity,
        this._ignorePunctuation,
        this._numeric,
        this._caseFirst,
        String(a),
        String(b),
        this._usage,
      );
    }

    resolvedOptions() {
      return {
        locale: this.locale,
        usage: this._usage,
        sensitivity: this._sensitivity,
        ignorePunctuation: this._ignorePunctuation,
        collation: this._collation,
        numeric: this._numeric,
        caseFirst: this._caseFirst,
      };
    }
  }

  const __intlHiddenCollatorImpl = {};
  for (const name of ['_compare']) { __intlHiddenCollatorImpl[name] = CollatorImpl.prototype[name]; delete CollatorImpl.prototype[name]; }

  // `Intl.NumberFormat`, `DateTimeFormat` and `Collator` are callable without `new`, as in Node.
  function NumberFormat() { 'use strict'; return Reflect.construct(NumberFormatImpl, arguments, new.target || NumberFormat); }
  function DateTimeFormat() { 'use strict'; return Reflect.construct(DateTimeFormatImpl, arguments, new.target || DateTimeFormat); }
  function Collator() { 'use strict'; return Reflect.construct(CollatorImpl, arguments, new.target || Collator); }
  intlCallable(NumberFormatImpl, NumberFormat);
  intlCallable(DateTimeFormatImpl, DateTimeFormat);
  intlCallable(CollatorImpl, Collator);

  // `Intl.Segmenter` (M10) -- entirely new. The iterable protocol
  // (`for (const s of segmenter.segment(text))`, by far the common
  // usage) and `.containing(index)` random access are both implemented.
  class Segmenter {
    constructor(locale, options) {
      const opts = options || {};
      this.locale = intlRequestedLocale(locale);
      this._granularity = intlEnumOption(opts.granularity, ['grapheme', 'word', 'sentence'], 'grapheme', 'granularity', 'Intl.Segmenter');
    }

    resolvedOptions() {
      return { locale: this.locale, granularity: this._granularity };
    }

    segment(text) {
      const input = String(text);
      const parts = JSON.parse(__thaw_intl_segment(this.locale, this._granularity, input));
      const segments = parts.map(p => ({
        segment: p.segment,
        index: p.index,
        input,
        ...(p.isWordLike === null ? {} : { isWordLike: p.isWordLike }),
      }));
      return {
        [Symbol.iterator]() {
          return segments.map(entry => ({ ...entry }))[Symbol.iterator]();
        },
        // `Segments.prototype.containing(index)` -- real ECMA-402 random
        // access, previously a documented gap. Returns the segment whose
        // `[index, index + segment.length)` range contains `index`, or
        // `undefined` for an out-of-range index.
        containing(index) {
          const n = Number(index);
          const i = Number.isNaN(n) ? 0 : Math.trunc(n);
          if (!Number.isFinite(i) || i < 0 || i >= input.length) return undefined;
          for (const entry of segments) {
            if (entry.index <= i && i < entry.index + entry.segment.length) return { ...entry };
          }
          return undefined;
        },
      };
    }
  }

  // `Intl.RelativeTimeFormat` (M11) -- entirely new, backed by the one
  // deliberately-unstable icu4x dependency in this whole effort
  // (`icu_experimental`, see `intl_relative_time.rs`'s own doc comment).
  const INTL_RELATIVE_TIME_UNITS = {
    __proto__: null,
    year: 'year', years: 'year',
    quarter: 'quarter', quarters: 'quarter',
    month: 'month', months: 'month',
    week: 'week', weeks: 'week',
    day: 'day', days: 'day',
    hour: 'hour', hours: 'hour',
    minute: 'minute', minutes: 'minute',
    second: 'second', seconds: 'second',
  };

  class RelativeTimeFormat {
    constructor(locale, options) {
      const opts = options || {};
      const localeTag = intlRequestedLocale(locale);
      const numberingSystem = opts.numberingSystem;
      this.locale = numberingSystem === undefined
        ? localeTag : new Locale(localeTag, { numberingSystem }).toString();
      this._style = opts.style === undefined ? 'long' : String(opts.style);
      this._numeric = opts.numeric === undefined ? 'always' : String(opts.numeric);
      if (!['long', 'short', 'narrow'].includes(this._style)) throw new RangeError(`Invalid style: ${this._style}`);
      if (!['always', 'auto'].includes(this._numeric)) throw new RangeError(`Invalid numeric: ${this._numeric}`);
    }

    format(value, unit) {
      const number = Number(value);
      if (!Number.isFinite(number)) throw new RangeError('Value need to be finite number for Intl.RelativeTimeFormat.prototype.format()');
      const resolvedUnit = INTL_RELATIVE_TIME_UNITS[unit];
      if (!resolvedUnit) {
        throw new RangeError(`Invalid unit argument for Intl.RelativeTimeFormat.prototype.format() '${unit}'`);
      }
      // -0 is the past (`0 days ago`): keep its sign through the string-typed native call
      return __thaw_intl_relative_time_format(this.locale, resolvedUnit, this._style, this._numeric, Object.is(number, -0) ? '-0' : number);
    }

    formatToParts(value, unit) {
      const text = this.format(value, unit);
      const resolvedUnit = INTL_RELATIVE_TIME_UNITS[unit];
      const number = Math.abs(Number(value));
      const parts = new NumberFormat(this.locale).formatToParts(number);
      const numberText = parts.map(part => part.value).join('');
      const at = text.indexOf(numberText);
      if (at < 0) return [{ type: 'literal', value: text }];
      const result = [];
      if (at > 0) result.push({ type: 'literal', value: text.slice(0, at) });
      for (const part of parts) result.push({ type: part.type, value: part.value, unit: resolvedUnit });
      if (at + numberText.length < text.length) result.push({ type: 'literal', value: text.slice(at + numberText.length) });
      return result;
    }

    resolvedOptions() {
      const resolved = typeof __thaw_intl_datetime_resolved_options === 'function'
        ? JSON.parse(__thaw_intl_datetime_resolved_options(this.locale)) : null;
      return { locale: this.locale, style: this._style, numeric: this._numeric,
        numberingSystem: resolved && resolved.numberingSystem ? resolved.numberingSystem : 'latn' };
    }
  }

  // `Intl.Locale`/`Intl.PluralRules`/`Intl.Collator`/`Intl.Segmenter`/
  // `Intl.RelativeTimeFormat` are only ever *publicly exposed* when the
  // native primitives actually exist (see each class's own doc comment
  // above) -- the class declarations themselves stay unconditional.
  if (typeof __thaw_intl_locale_parse === 'function') {
    globalThis.Intl = globalThis.Intl || {};
    globalThis.Intl.Locale = Locale;
    globalThis.Intl.PluralRules = PluralRules;
    globalThis.Intl.Collator = Collator;
    globalThis.Intl.Segmenter = Segmenter;
    globalThis.Intl.RelativeTimeFormat = RelativeTimeFormat;
  }

  // `Intl.DisplayNames`: names come from baked CLDR data through `__thaw_intl_display_name` (icu4x display-name
  // markers for language/region/script, `CurrencyDisplaynameV1`, and the generated calendar/dateTimeField tables).
  const DISPLAY_NAMES_TYPES = ['language', 'region', 'script', 'currency', 'calendar', 'dateTimeField'];
  function displayNamesOption(value, allowed, fallback, name) {
    if (value === undefined) return fallback;
    const text = String(value);
    if (!allowed.includes(text)) throw new RangeError(`Value ${text} out of range for Intl.DisplayNames options property ${name}`);
    return text;
  }

  class DisplayNames {
    constructor(locales, options) {
      if (new.target === undefined) throw new TypeError("Constructor Intl.DisplayNames requires 'new'");
      this.locale = intlRequestedLocale(locales, 'en').replace(/-u(?:-[a-z0-9]{2,8})+/gi, '');
      if (options === undefined) throw new TypeError('invalid_argument');
      if (options === null || (typeof options !== 'object' && typeof options !== 'function')) {
        throw new TypeError('invalid_argument');
      }
      this._style = displayNamesOption(options.style, ['narrow', 'short', 'long'], 'long', 'style');
      this._type = displayNamesOption(options.type, DISPLAY_NAMES_TYPES, undefined, 'type');
      if (this._type === undefined) throw new TypeError('invalid_argument');
      this._fallback = displayNamesOption(options.fallback, ['code', 'none'], 'code', 'fallback');
      this._languageDisplay = displayNamesOption(options.languageDisplay, ['dialect', 'standard'], 'dialect', 'languageDisplay');
    }

    of(code) {
      const result = JSON.parse(__thaw_intl_display_name(this.locale, this._type, this._style, this._languageDisplay, String(code)));
      if (result.e) throw new RangeError('invalid_argument');
      if (result.v !== undefined) return result.v;
      return this._fallback === 'none' ? undefined : result.c;
    }

    resolvedOptions() {
      const resolved = { locale: this.locale, style: this._style, type: this._type, fallback: this._fallback };
      if (this._type === 'language') resolved.languageDisplay = this._languageDisplay;
      return resolved;
    }
  }

  // `Intl.DurationFormat` (ECMA-402): options resolution per GetDurationUnitOptions; formatting follows the spec's
  // PartitionDurationFormatPattern over NumberFormat (unit and numeric forms) and ListFormat (unit list).
  // Hidden unless THAW_JS_EXPOSE contains `durationformat` (Node 22 has no Intl.DurationFormat; see intl.rs).
  const DURATION_UNITS = [
    'years', 'months', 'weeks', 'days', 'hours',
    'minutes', 'seconds', 'milliseconds', 'microseconds', 'nanoseconds',
  ];
  const DURATION_SLOTS = new WeakMap();
  const DURATION_DATE_STYLES = ['long', 'short', 'narrow'];
  const DURATION_TIME_STYLES = ['long', 'short', 'narrow', 'numeric', '2-digit'];
  const DURATION_SUB_STYLES = ['long', 'short', 'narrow', 'numeric'];
  const durationIsTimeUnit = unit => unit === 'hours' || unit === 'minutes' || unit === 'seconds';
  const durationIsSubSecond = unit => unit === 'milliseconds' || unit === 'microseconds' || unit === 'nanoseconds';
  function durationGetOption(options, key, allowed, fallback) {
    const value = options[key];
    if (value === undefined) return fallback;
    const text = typeof value === 'symbol' ? (() => { throw new TypeError('Cannot convert a Symbol value to a string'); })() : String(value);
    if (allowed && !allowed.includes(text)) throw new RangeError(`Invalid ${key}: ${text}`);
    return text;
  }
  function durationUnitOptions(unit, options, baseStyle, styles, digitalBase, prevStyle) {
    let style = durationGetOption(options, unit, styles, undefined);
    let displayDefault = 'always';
    if (style === undefined) {
      if (baseStyle === 'digital') {
        if (!durationIsTimeUnit(unit)) displayDefault = 'auto';
        style = digitalBase;
      } else if (prevStyle === 'numeric' || prevStyle === '2-digit') {
        if (!durationIsTimeUnit(unit)) displayDefault = 'auto';
        style = 'numeric';
      } else {
        displayDefault = 'auto';
        style = baseStyle;
      }
    }
    if (style === 'numeric' && durationIsSubSecond(unit)) displayDefault = 'auto';
    const display = durationGetOption(options, unit + 'Display', ['auto', 'always'], displayDefault);
    if (display === 'always' && durationIsSubSecond(unit) && style === 'numeric') {
      throw new RangeError(`${unit}Display "always" is not allowed with the numeric style`);
    }
    if (prevStyle === 'numeric' || prevStyle === '2-digit') {
      if (style !== 'numeric' && style !== '2-digit') throw new RangeError(`${unit} style must be numeric after a numeric unit`);
      if (unit === 'minutes' || unit === 'seconds') style = '2-digit';
    }
    return { style, display };
  }
  function durationSlot(self, name) {
    const slot = (typeof self === 'object' || typeof self === 'function') && self !== null ? DURATION_SLOTS.get(self) : undefined;
    if (!slot) throw new TypeError(`Intl.DurationFormat.prototype.${name} called on incompatible receiver`);
    return slot;
  }
  // ISO 8601 duration string (the Temporal.Duration string form), without touching Temporal's prototype
  function durationFromString(text) {
    const m = /^([+\-−])?P(?:(\d+)Y)?(?:(\d+)M)?(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)(?:[.,](\d{1,9}))?H)?(?:(\d+)(?:[.,](\d{1,9}))?M)?(?:(\d+)(?:[.,](\d{1,9}))?S)?)?$/i.exec(text);
    if (!m || (m[2] === undefined && m[3] === undefined && m[4] === undefined && m[5] === undefined && m[6] === undefined &&
        m[8] === undefined && m[10] === undefined) || /T$/i.test(text)) throw new RangeError('Invalid duration string');
    const sign = m[1] === '-' || m[1] === '−' ? -1n : 1n;
    // fractions are only allowed on the last unit present
    if ((m[7] !== undefined && (m[8] !== undefined || m[10] !== undefined)) || (m[9] !== undefined && m[10] !== undefined)) throw new RangeError('Invalid duration string');
    const frac = f => (f === undefined ? 0n : BigInt(f.padEnd(9, '0')));
    let ns = BigInt(m[10] || 0) * 1000000000n + frac(m[11]);
    ns += BigInt(m[8] || 0) * 60000000000n + frac(m[9]) * 60n;
    ns += BigInt(m[6] || 0) * 3600000000000n + frac(m[7]) * 3600n;
    const hours = ns / 3600000000000n; ns %= 3600000000000n;
    const minutes = ns / 60000000000n; ns %= 60000000000n;
    const seconds = ns / 1000000000n; ns %= 1000000000n;
    const ms = ns / 1000000n; ns %= 1000000n;
    const us = ns / 1000n; ns %= 1000n;
    const n = v => Number(sign * BigInt(v));
    const out = [n(m[2] || 0), n(m[3] || 0), n(m[4] || 0), n(m[5] || 0), n(hours), n(minutes), n(seconds), n(ms), n(us), n(ns)].map(v => (v === 0 ? 0 : v));
    return durationCheck(out);
  }
  function durationCheck(values) {
    let sign = 0;
    for (const n of values) {
      if (n !== 0) {
        const s = n < 0 ? -1 : 1;
        if (sign !== 0 && s !== sign) throw new RangeError('Duration fields have mixed signs');
        sign = s;
      }
    }
    if (Math.abs(values[0]) >= 2 ** 32 || Math.abs(values[1]) >= 2 ** 32 || Math.abs(values[2]) >= 2 ** 32) throw new RangeError('Duration out of range');
    const ns = BigInt(values[3]) * 86400000000000n + BigInt(values[4]) * 3600000000000n + BigInt(values[5]) * 60000000000n +
      BigInt(values[6]) * 1000000000n + BigInt(values[7]) * 1000000n + BigInt(values[8]) * 1000n + BigInt(values[9]);
    const limit = (2n ** 53n) * 1000000000n;
    if (ns >= limit || ns <= -limit) throw new RangeError('Duration out of range');
    return values;
  }
  function durationRecord(input) {
    if (typeof input === 'string') return durationFromString(input);
    if (input === null || (typeof input !== 'object' && typeof input !== 'function')) throw new TypeError('Duration must be an object');
    // a Temporal.Duration is read from its internal slots (no observable getter calls)
    const internal = typeof __thaw_temporal_duration === 'function' ? __thaw_temporal_duration(input) : undefined;
    if (internal !== undefined) return durationCheck(internal);
    const values = [];
    let any = false;
    for (const unit of DURATION_UNITS) {
      const raw = input[unit];
      if (raw === undefined) { values.push(0); continue; }
      any = true;
      const n = +raw;
      if (!Number.isFinite(n) || Math.trunc(n) !== n) throw new RangeError(`Invalid duration ${unit}`);
      values.push(n === 0 ? 0 : n);
    }
    if (!any) throw new TypeError('Duration has no fields');
    return durationCheck(values);
  }
  // seconds..nanoseconds folded into one decimal string (exponent = digits below the unit)
  function durationFraction(record, exponent) {
    const [, , , , , , seconds, ms, us, nsv] = record;
    if (exponent === 9 && ms === 0 && us === 0 && nsv === 0) return String(seconds);
    if (exponent === 6 && us === 0 && nsv === 0) return String(ms);
    if (exponent === 3 && nsv === 0) return String(us);
    let ns = BigInt(nsv);
    if (exponent >= 3) ns += BigInt(us) * 1000n;
    if (exponent >= 6) ns += BigInt(ms) * 1000000n;
    if (exponent >= 9) ns += BigInt(seconds) * 1000000000n;
    const e = 10n ** BigInt(exponent);
    const q = ns / e;
    let r = ns % e;
    if (r < 0n) r = -r;
    const frac = String(r).padStart(exponent, '0').replace(/0+$/, '');
    const sign = ns < 0n && q === 0n ? '-' : '';
    return frac === '' ? `${sign}${q}` : `${sign}${q}.${frac}`;
  }
  class DurationFormat {
    constructor(locales = undefined, options = undefined) {
      if (new.target === undefined) throw new TypeError("Constructor Intl.DurationFormat requires 'new'");
      const requested = intlRequestedLocale(locales, 'en');
      if (options === undefined) options = Object.create(null);
      else if (options === null || (typeof options !== 'object' && typeof options !== 'function')) throw new TypeError('options must be an object');
      durationGetOption(options, 'localeMatcher', ['lookup', 'best fit'], 'best fit');
      let numberingSystem = options.numberingSystem;
      if (numberingSystem !== undefined) {
        numberingSystem = String(numberingSystem);
        if (!/^[a-zA-Z0-9]{3,8}(-[a-zA-Z0-9]{3,8})*$/.test(numberingSystem)) throw new RangeError(`Invalid numberingSystem: ${numberingSystem}`);
        numberingSystem = numberingSystem.toLowerCase();
      }
      const supported = typeof Intl.supportedValuesOf === 'function' ? Intl.supportedValuesOf('numberingSystem') : ['latn'];
      const ext = /-u(?:-[a-z0-9]{2,8})*?-nu-([a-z0-9]{3,8})/i.exec(requested);
      let resolvedNu = 'latn';
      if (numberingSystem !== undefined && supported.includes(numberingSystem)) resolvedNu = numberingSystem;
      else if (ext && supported.includes(ext[1].toLowerCase())) resolvedNu = ext[1].toLowerCase();
      const extOk = ext && supported.includes(ext[1].toLowerCase());
      const optionOverrides = numberingSystem !== undefined && supported.includes(numberingSystem) && ext && numberingSystem !== ext[1].toLowerCase();
      const locale = ext && (!extOk || optionOverrides) ? requested.replace(/-nu-[a-z0-9]{3,8}/i, '').replace(/-u$/, '') : requested;
      const style = durationGetOption(options, 'style', ['long', 'short', 'narrow', 'digital'], 'short');
      const slot = { locale, numberingSystem: resolvedNu, style, units: {} };
      let prev = '';
      for (const unit of DURATION_UNITS) {
        const styles = durationIsSubSecond(unit) ? DURATION_SUB_STYLES : durationIsTimeUnit(unit) ? DURATION_TIME_STYLES : DURATION_DATE_STYLES;
        const digitalBase = durationIsTimeUnit(unit) || durationIsSubSecond(unit) ? 'numeric' : 'short';
        const r = durationUnitOptions(unit, options, style, styles, digitalBase, prev);
        slot.units[unit] = r;
        prev = r.style;
      }
      let fd = options.fractionalDigits;
      if (fd !== undefined) {
        fd = +fd;
        if (Number.isNaN(fd) || fd < 0 || fd > 9) throw new RangeError('fractionalDigits must be between 0 and 9');
        fd = Math.floor(fd);
      }
      slot.fractionalDigits = fd;
      DURATION_SLOTS.set(this, slot);
    }

    resolvedOptions() {
      const slot = durationSlot(this, 'resolvedOptions');
      const result = { locale: slot.locale, numberingSystem: slot.numberingSystem, style: slot.style };
      for (const unit of DURATION_UNITS) {
        result[unit] = slot.units[unit].style;
        result[unit + 'Display'] = slot.units[unit].display;
      }
      if (slot.fractionalDigits !== undefined) result.fractionalDigits = slot.fractionalDigits;
      return result;
    }

    formatToParts(duration) {
      const slot = durationSlot(this, 'formatToParts');
      const record = durationRecord(duration);
      const groups = [];
      let needSeparator = false;
      let displayNegativeSign = true;
      for (let i = 0; i < DURATION_UNITS.length; i++) {
        const unit = DURATION_UNITS[i];
        let value = record[i];
        let valueText = String(value);
        const { style, display } = slot.units[unit];
        const nfOpts = Object.create(null);
        let done = false;
        if (unit === 'seconds' || unit === 'milliseconds' || unit === 'microseconds') {
          if (slot.units[DURATION_UNITS[i + 1]].style === 'numeric') {
            valueText = durationFraction(record, unit === 'seconds' ? 9 : unit === 'milliseconds' ? 6 : 3);
            nfOpts.maximumFractionDigits = slot.fractionalDigits === undefined ? 9 : slot.fractionalDigits;
            nfOpts.minimumFractionDigits = slot.fractionalDigits === undefined ? 0 : slot.fractionalDigits;
            nfOpts.roundingMode = 'trunc';
            done = true;
          }
        }
        let displayRequired = false;
        if (unit === 'minutes' && needSeparator) {
          displayRequired = slot.units.seconds.display === 'always' || record[6] !== 0 || record[7] !== 0 || record[8] !== 0 || record[9] !== 0;
        }
        const isZero = done ? /^-?0(\.0*)?$/.test(valueText) : value === 0;
        if (!isZero || display !== 'auto' || displayRequired) {
          let negZero = false;
          if (displayNegativeSign) {
            displayNegativeSign = false;
            if (isZero && record.some(n => n < 0)) { negZero = true; }
          } else {
            nfOpts.signDisplay = 'never';
          }
          nfOpts.numberingSystem = slot.numberingSystem;
          if (style === '2-digit') nfOpts.minimumIntegerDigits = 2;
          if (style !== 'numeric' && style !== '2-digit') {
            nfOpts.style = 'unit';
            nfOpts.unit = unit.slice(0, -1);
            nfOpts.unitDisplay = style;
          } else {
            nfOpts.useGrouping = false;
          }
          const nf = new Intl.NumberFormat(slot.locale, nfOpts);
          let group;
          if (!needSeparator) group = [];
          else {
            group = groups[groups.length - 1];
            group.push({ type: 'literal', value: ':' });
          }
          const input = negZero ? -0 : (done || Math.abs(value) > Number.MAX_SAFE_INTEGER ? valueText : value);
          for (const part of nf.formatToParts(input)) group.push({ type: part.type, value: part.value, unit: unit.slice(0, -1) });
          if (!needSeparator) {
            if (style === '2-digit' || style === 'numeric') needSeparator = true;
            groups.push(group);
          }
        }
        if (done) break;
      }
      const listStyle = slot.style === 'digital' ? 'short' : slot.style;
      const lf = new Intl.ListFormat(slot.locale, { type: 'unit', style: listStyle });
      const strings = groups.map(group => group.map(part => part.value).join(''));
      const out = [];
      let next = 0;
      for (const part of lf.formatToParts(strings)) {
        if (part.type === 'element') for (const p of groups[next++]) out.push(p);
        else out.push({ type: part.type, value: part.value });
      }
      return out;
    }

    format(duration) {
      return this.formatToParts(duration).map(part => part.value).join('');
    }
  }
  Object.defineProperty(DurationFormat.prototype, Symbol.toStringTag, { value: 'Intl.DurationFormat', configurable: true });

  globalThis.Intl = Object.assign(
    { DateTimeFormat, NumberFormat, ListFormat, DisplayNames, DurationFormat },
    globalThis.Intl,
  );

  // ECMA-402 `Intl.getCanonicalLocales` / `<Ctor>.supportedLocalesOf`.
  // a method (not a function expression) so, as in Node, it has no `prototype`
  const intlLocaleList = { getCanonicalLocales(locales) {
    if (locales === undefined) return [];
    if (locales === null) throw new TypeError('Cannot convert undefined or null to object');
    const list = typeof locales === 'string' || INTL_LOCALE_TAGS.has(locales) ? [locales] : Object(locales);
    const out = [];
    for (let index = 0, length = list.length >>> 0; index < length; index++) {
      if (!(index in list)) continue;
      const candidate = list[index];
      if (typeof candidate !== 'string' && (candidate === null || typeof candidate !== 'object')) {
        throw new TypeError('Incorrect locale information provided');
      }
      const tag = INTL_LOCALE_TAGS.has(candidate) ? INTL_LOCALE_TAGS.get(candidate) : `${candidate}`;
      let canonical = tag;
      if (typeof __thaw_intl_locale_parse === 'function') {
        const parsed = JSON.parse(__thaw_intl_locale_parse(tag));
        if (!parsed.valid) throw new RangeError(`Incorrect locale information provided`);
        canonical = parsed.tag;
      }
      if (out.indexOf(canonical) < 0) out.push(canonical);
    }
    return out;
  } }.getCanonicalLocales;
  const intlSupported = (locales, ctorName) => intlLocaleList(locales).filter(tag => {
    if (ctorName === 'PluralRules') return intlPluralLocale(tag) !== '';
    if (ctorName === 'ListFormat') return intlListLocale(tag) !== '';
    if (ctorName === 'Collator') return intlCollatorLocale(tag) !== '';
    if (typeof __thaw_intl_locale_resolve !== 'function') return tag === 'en-US' || tag === 'en';
    const resolved = JSON.parse(__thaw_intl_locale_resolve(tag));
    return resolved.valid && resolved.language === tag.split('-')[0];
  });
  Object.defineProperty(globalThis.Intl, 'getCanonicalLocales', { value: intlLocaleList, writable: true, configurable: true });
  // `Intl.supportedValuesOf` (ECMA-402): the lists Node 22 reports, one array per key (generated from `Intl.supportedValuesOf`).
  const INTL_SUPPORTED_VALUES = {"calendar":["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic","islamic-civil","islamic-rgsa","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"collation":["compat","dict","emoji","eor","phonebk","phonetic","pinyin","searchjl","stroke","trad","unihan","zhuyin"],"currency":["AED","AFN","ALL","AMD","ANG","AOA","ARS","AUD","AWG","AZN","BAM","BBD","BDT","BGN","BHD","BIF","BMD","BND","BOB","BRL","BSD","BTN","BWP","BYN","BZD","CAD","CDF","CHF","CLP","CNY","COP","CRC","CUC","CUP","CVE","CZK","DJF","DKK","DOP","DZD","EGP","ERN","ETB","EUR","FJD","FKP","GBP","GEL","GHS","GIP","GMD","GNF","GTQ","GYD","HKD","HNL","HRK","HTG","HUF","IDR","ILS","INR","IQD","IRR","ISK","JMD","JOD","JPY","KES","KGS","KHR","KMF","KPW","KRW","KWD","KYD","KZT","LAK","LBP","LKR","LRD","LSL","LYD","MAD","MDL","MGA","MKD","MMK","MNT","MOP","MRU","MUR","MVR","MWK","MXN","MYR","MZN","NAD","NGN","NIO","NOK","NPR","NZD","OMR","PAB","PEN","PGK","PHP","PKR","PLN","PYG","QAR","RON","RSD","RUB","RWF","SAR","SBD","SCR","SDG","SEK","SGD","SHP","SLE","SLL","SOS","SRD","SSP","STN","SVC","SYP","SZL","THB","TJS","TMT","TND","TOP","TRY","TTD","TWD","TZS","UAH","UGX","USD","UYU","UZS","VES","VND","VUV","WST","XAF","XCD","XCG","XDR","XOF","XPF","XSU","YER","ZAR","ZMW","ZWG","ZWL"],"numberingSystem":["adlm","ahom","arab","arabext","bali","beng","bhks","brah","cakm","cham","deva","diak","fullwide","gara","gong","gonm","gujr","gukh","guru","hanidec","hmng","hmnp","java","kali","kawi","khmr","knda","krai","lana","lanatham","laoo","latn","lepc","limb","mathbold","mathdbl","mathmono","mathsanb","mathsans","mlym","modi","mong","mroo","mtei","mymr","mymrepka","mymrpao","mymrshan","mymrtlng","nagm","newa","nkoo","olck","onao","orya","osma","outlined","rohg","saur","segment","shrd","sind","sinh","sora","sund","sunu","takr","talu","tamldec","telu","thai","tibt","tirh","tnsa","tols","vaii","wara","wcho"],"timeZone":["Africa/Abidjan","Africa/Accra","Africa/Addis_Ababa","Africa/Algiers","Africa/Asmera","Africa/Bamako","Africa/Bangui","Africa/Banjul","Africa/Bissau","Africa/Blantyre","Africa/Brazzaville","Africa/Bujumbura","Africa/Cairo","Africa/Casablanca","Africa/Ceuta","Africa/Conakry","Africa/Dakar","Africa/Dar_es_Salaam","Africa/Djibouti","Africa/Douala","Africa/El_Aaiun","Africa/Freetown","Africa/Gaborone","Africa/Harare","Africa/Johannesburg","Africa/Juba","Africa/Kampala","Africa/Khartoum","Africa/Kigali","Africa/Kinshasa","Africa/Lagos","Africa/Libreville","Africa/Lome","Africa/Luanda","Africa/Lubumbashi","Africa/Lusaka","Africa/Malabo","Africa/Maputo","Africa/Maseru","Africa/Mbabane","Africa/Mogadishu","Africa/Monrovia","Africa/Nairobi","Africa/Ndjamena","Africa/Niamey","Africa/Nouakchott","Africa/Ouagadougou","Africa/Porto-Novo","Africa/Sao_Tome","Africa/Tripoli","Africa/Tunis","Africa/Windhoek","America/Adak","America/Anchorage","America/Anguilla","America/Antigua","America/Araguaina","America/Argentina/La_Rioja","America/Argentina/Rio_Gallegos","America/Argentina/Salta","America/Argentina/San_Juan","America/Argentina/San_Luis","America/Argentina/Tucuman","America/Argentina/Ushuaia","America/Aruba","America/Asuncion","America/Bahia","America/Bahia_Banderas","America/Barbados","America/Belem","America/Belize","America/Blanc-Sablon","America/Boa_Vista","America/Bogota","America/Boise","America/Buenos_Aires","America/Cambridge_Bay","America/Campo_Grande","America/Cancun","America/Caracas","America/Catamarca","America/Cayenne","America/Cayman","America/Chicago","America/Chihuahua","America/Ciudad_Juarez","America/Coral_Harbour","America/Cordoba","America/Costa_Rica","America/Coyhaique","America/Creston","America/Cuiaba","America/Curacao","America/Danmarkshavn","America/Dawson","America/Dawson_Creek","America/Denver","America/Detroit","America/Dominica","America/Edmonton","America/Eirunepe","America/El_Salvador","America/Fort_Nelson","America/Fortaleza","America/Glace_Bay","America/Godthab","America/Goose_Bay","America/Grand_Turk","America/Grenada","America/Guadeloupe","America/Guatemala","America/Guayaquil","America/Guyana","America/Halifax","America/Havana","America/Hermosillo","America/Indiana/Knox","America/Indiana/Marengo","America/Indiana/Petersburg","America/Indiana/Tell_City","America/Indiana/Vevay","America/Indiana/Vincennes","America/Indiana/Winamac","America/Indianapolis","America/Inuvik","America/Iqaluit","America/Jamaica","America/Jujuy","America/Juneau","America/Kentucky/Monticello","America/Kralendijk","America/La_Paz","America/Lima","America/Los_Angeles","America/Louisville","America/Lower_Princes","America/Maceio","America/Managua","America/Manaus","America/Marigot","America/Martinique","America/Matamoros","America/Mazatlan","America/Mendoza","America/Menominee","America/Merida","America/Metlakatla","America/Mexico_City","America/Miquelon","America/Moncton","America/Monterrey","America/Montevideo","America/Montserrat","America/Nassau","America/New_York","America/Nome","America/Noronha","America/North_Dakota/Beulah","America/North_Dakota/Center","America/North_Dakota/New_Salem","America/Ojinaga","America/Panama","America/Paramaribo","America/Phoenix","America/Port-au-Prince","America/Port_of_Spain","America/Porto_Velho","America/Puerto_Rico","America/Punta_Arenas","America/Rankin_Inlet","America/Recife","America/Regina","America/Resolute","America/Rio_Branco","America/Santarem","America/Santiago","America/Santo_Domingo","America/Sao_Paulo","America/Scoresbysund","America/Sitka","America/St_Barthelemy","America/St_Johns","America/St_Kitts","America/St_Lucia","America/St_Thomas","America/St_Vincent","America/Swift_Current","America/Tegucigalpa","America/Thule","America/Tijuana","America/Toronto","America/Tortola","America/Vancouver","America/Whitehorse","America/Winnipeg","America/Yakutat","Antarctica/Casey","Antarctica/Davis","Antarctica/DumontDUrville","Antarctica/Macquarie","Antarctica/Mawson","Antarctica/McMurdo","Antarctica/Palmer","Antarctica/Rothera","Antarctica/Syowa","Antarctica/Troll","Antarctica/Vostok","Arctic/Longyearbyen","Asia/Aden","Asia/Almaty","Asia/Amman","Asia/Anadyr","Asia/Aqtau","Asia/Aqtobe","Asia/Ashgabat","Asia/Atyrau","Asia/Baghdad","Asia/Bahrain","Asia/Baku","Asia/Bangkok","Asia/Barnaul","Asia/Beirut","Asia/Bishkek","Asia/Brunei","Asia/Calcutta","Asia/Chita","Asia/Colombo","Asia/Damascus","Asia/Dhaka","Asia/Dili","Asia/Dubai","Asia/Dushanbe","Asia/Famagusta","Asia/Gaza","Asia/Hebron","Asia/Hong_Kong","Asia/Hovd","Asia/Irkutsk","Asia/Jakarta","Asia/Jayapura","Asia/Jerusalem","Asia/Kabul","Asia/Kamchatka","Asia/Karachi","Asia/Katmandu","Asia/Khandyga","Asia/Krasnoyarsk","Asia/Kuala_Lumpur","Asia/Kuching","Asia/Kuwait","Asia/Macau","Asia/Magadan","Asia/Makassar","Asia/Manila","Asia/Muscat","Asia/Nicosia","Asia/Novokuznetsk","Asia/Novosibirsk","Asia/Omsk","Asia/Oral","Asia/Phnom_Penh","Asia/Pontianak","Asia/Pyongyang","Asia/Qatar","Asia/Qostanay","Asia/Qyzylorda","Asia/Rangoon","Asia/Riyadh","Asia/Saigon","Asia/Sakhalin","Asia/Samarkand","Asia/Seoul","Asia/Shanghai","Asia/Singapore","Asia/Srednekolymsk","Asia/Taipei","Asia/Tashkent","Asia/Tbilisi","Asia/Tehran","Asia/Thimphu","Asia/Tokyo","Asia/Tomsk","Asia/Ulaanbaatar","Asia/Urumqi","Asia/Ust-Nera","Asia/Vientiane","Asia/Vladivostok","Asia/Yakutsk","Asia/Yekaterinburg","Asia/Yerevan","Atlantic/Azores","Atlantic/Bermuda","Atlantic/Canary","Atlantic/Cape_Verde","Atlantic/Faeroe","Atlantic/Madeira","Atlantic/Reykjavik","Atlantic/South_Georgia","Atlantic/St_Helena","Atlantic/Stanley","Australia/Adelaide","Australia/Brisbane","Australia/Broken_Hill","Australia/Darwin","Australia/Eucla","Australia/Hobart","Australia/Lindeman","Australia/Lord_Howe","Australia/Melbourne","Australia/Perth","Australia/Sydney","Europe/Amsterdam","Europe/Andorra","Europe/Astrakhan","Europe/Athens","Europe/Belgrade","Europe/Berlin","Europe/Bratislava","Europe/Brussels","Europe/Bucharest","Europe/Budapest","Europe/Busingen","Europe/Chisinau","Europe/Copenhagen","Europe/Dublin","Europe/Gibraltar","Europe/Guernsey","Europe/Helsinki","Europe/Isle_of_Man","Europe/Istanbul","Europe/Jersey","Europe/Kaliningrad","Europe/Kiev","Europe/Kirov","Europe/Lisbon","Europe/Ljubljana","Europe/London","Europe/Luxembourg","Europe/Madrid","Europe/Malta","Europe/Mariehamn","Europe/Minsk","Europe/Monaco","Europe/Moscow","Europe/Oslo","Europe/Paris","Europe/Podgorica","Europe/Prague","Europe/Riga","Europe/Rome","Europe/Samara","Europe/San_Marino","Europe/Sarajevo","Europe/Saratov","Europe/Simferopol","Europe/Skopje","Europe/Sofia","Europe/Stockholm","Europe/Tallinn","Europe/Tirane","Europe/Ulyanovsk","Europe/Vaduz","Europe/Vatican","Europe/Vienna","Europe/Vilnius","Europe/Volgograd","Europe/Warsaw","Europe/Zagreb","Europe/Zurich","Indian/Antananarivo","Indian/Chagos","Indian/Christmas","Indian/Cocos","Indian/Comoro","Indian/Kerguelen","Indian/Mahe","Indian/Maldives","Indian/Mauritius","Indian/Mayotte","Indian/Reunion","Pacific/Apia","Pacific/Auckland","Pacific/Bougainville","Pacific/Chatham","Pacific/Easter","Pacific/Efate","Pacific/Enderbury","Pacific/Fakaofo","Pacific/Fiji","Pacific/Funafuti","Pacific/Galapagos","Pacific/Gambier","Pacific/Guadalcanal","Pacific/Guam","Pacific/Honolulu","Pacific/Kiritimati","Pacific/Kosrae","Pacific/Kwajalein","Pacific/Majuro","Pacific/Marquesas","Pacific/Midway","Pacific/Nauru","Pacific/Niue","Pacific/Norfolk","Pacific/Noumea","Pacific/Pago_Pago","Pacific/Palau","Pacific/Pitcairn","Pacific/Ponape","Pacific/Port_Moresby","Pacific/Rarotonga","Pacific/Saipan","Pacific/Tahiti","Pacific/Tarawa","Pacific/Tongatapu","Pacific/Truk","Pacific/Wake","Pacific/Wallis"],"unit":["acre","bit","byte","celsius","centimeter","day","degree","fahrenheit","fluid-ounce","foot","gallon","gigabit","gigabyte","gram","hectare","hour","inch","kilobit","kilobyte","kilogram","kilometer","liter","megabit","megabyte","meter","microsecond","mile","mile-scandinavian","milliliter","millimeter","millisecond","minute","month","nanosecond","ounce","percent","petabyte","pound","second","stone","terabit","terabyte","week","yard","year"]};
  const intlSupportedValuesOf = { supportedValuesOf(key) {
    const k = typeof key === 'symbol' ? (() => { throw new TypeError('Cannot convert a Symbol value to a string'); })() : String(key);
    if (!Object.prototype.hasOwnProperty.call(INTL_SUPPORTED_VALUES, k)) throw new RangeError('Invalid key : ' + k);
    return INTL_SUPPORTED_VALUES[k].slice();
  } }.supportedValuesOf;
  Object.defineProperty(globalThis.Intl, 'supportedValuesOf', { value: intlSupportedValuesOf, writable: true, configurable: true });
  for (const name of ['Collator', 'DateTimeFormat', 'DisplayNames', 'DurationFormat', 'ListFormat', 'NumberFormat', 'PluralRules', 'RelativeTimeFormat', 'Segmenter']) {
    const ctor = globalThis.Intl[name];
    if (typeof ctor === 'function' && !ctor.supportedLocalesOf) {
      // method shorthand: no `prototype`, as for Node's built-ins
      Object.defineProperty(ctor, 'supportedLocalesOf', { value: { supportedLocalesOf(locales) { return intlSupported(locales, name); } }.supportedLocalesOf, writable: true, configurable: true });
    }
  }
  // Node: constructor lengths are 0, except `Locale` (1) and `DisplayNames` (2). The declared params are the polyfill's own.
  const INTL_CTOR_LENGTHS = { Collator: 0, DateTimeFormat: 0, DisplayNames: 2, ListFormat: 0, Locale: 1, NumberFormat: 0, PluralRules: 0, RelativeTimeFormat: 0, Segmenter: 0 };
  for (const [name, length] of Object.entries(INTL_CTOR_LENGTHS)) {
    const ctor = globalThis.Intl[name];
    if (typeof ctor === 'function') Object.defineProperty(ctor, 'length', { value: length, configurable: true });
  }
  // Node: each prototype carries its `Intl.<Name>` tag (`Object.prototype.toString`).
  for (const name of ['Collator', 'DateTimeFormat', 'DisplayNames', 'ListFormat', 'Locale', 'NumberFormat', 'PluralRules', 'RelativeTimeFormat', 'Segmenter']) {
    const ctor = globalThis.Intl[name];
    if (typeof ctor === 'function') Object.defineProperty(ctor.prototype, Symbol.toStringTag, { value: `Intl.${name}`, configurable: true });
  }
  // Node: `Intl` is a namespace object with no enumerable keys and `[object Intl]` tag.
  for (const k of Object.keys(globalThis.Intl)) Object.defineProperty(globalThis.Intl, k, { enumerable: false });
  Object.defineProperty(globalThis.Intl, Symbol.toStringTag, { value: 'Intl', configurable: true });
})();
