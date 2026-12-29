//! One definition of Node's argument validators (`internal/validators` + `internal/errors`) for the builtin modules that
//! run as JavaScript in the realm. A module prepends `validators_js!()` to its source and calls the `__thaw*` helpers; the
//! messages are Node's, including the `Received ...` suffix, so `assert.throws(..., { code, message })` holds.

/// The validator functions, as JavaScript source (a `concat!`-able string literal).
macro_rules! validators_js {
    () => {
        r#"function __thawReceived(value) {
  if (value === null || value === undefined) return String(value);
  if (typeof value === 'function') return 'function ' + value.name;
  if (typeof value === 'object') {
    if (value.constructor && value.constructor.name) return 'an instance of ' + value.constructor.name;
    return '[Object: null prototype] {}';
  }
  var text;
  if (typeof value === 'string') {
    text = value.length > 28 ? value.slice(0, 25) : value;
    var quote = text.indexOf("'") < 0 ? "'" : text.indexOf('"') < 0 ? '"' : text.indexOf('`') < 0 && text.indexOf('${') < 0 ? '`' : "'";
    text = quote + (quote === "'" ? text.replace(/'/g, "\\'") : text) + quote;
    if (value.length > 28) text += '...';
    return 'type string (' + text + ')';
  }
  text = typeof value === 'bigint' ? String(value) + 'n' : Object.is(value, -0) ? '-0' : String(value);
  if (text.length > 28) text = text.slice(0, 25) + '...';
  return 'type ' + typeof value + ' (' + text + ')';
}
// A runtime-created Node error: its `code`, plus a hidden flag so `String(error)` prints `Name [CODE]: message`
// (a user error that merely carries an `ERR_` code does not).
function __thawCode(error, code) {
  error.code = code;
  Object.defineProperty(error, '\u0000node', { value: '1' });
  return code;
}
function __thawArgType(name, expected, value) {
  var error = new TypeError('The "' + name + '" ' + (name.indexOf('.') < 0 ? 'argument' : 'property') + ' must be ' + expected + '. Received ' + __thawReceived(value));
  __thawCode(error, 'ERR_INVALID_ARG_TYPE');
  return error;
}
// ponytail: util.inspect for error messages, plain objects and arrays only (requiring node:util would bundle it everywhere).
function __thawInspectShort(value, depth) {
  if (typeof value === 'string') return "'" + value + "'";
  if (typeof value !== 'object' || value === null) return String(value);
  if (Array.isArray(value)) return depth > 1 ? '[Array]' : value.length ? '[ ' + value.map(function(item) { return __thawInspectShort(item, depth + 1); }).join(', ') + ' ]' : '[]';
  var keys = Object.keys(value);
  return depth > 1 ? '[Object]' : keys.length ? '{ ' + keys.map(function(key) { return key + ': ' + __thawInspectShort(value[key], depth + 1); }).join(', ') + ' }' : '{}';
}
function __thawArgValue(name, value, reason) {
  var shown = typeof value === 'string' ? "'" + value.replace(/[\x00-\x08\x0b\x0c\x0e-\x1f]/g, function(c) { return '\\x' + ('0' + c.charCodeAt(0).toString(16)).slice(-2).toUpperCase(); }) + "'" : typeof value === 'symbol' ? String(value) : typeof value === 'object' && value !== null ? __thawInspectShort(value, 0) : String(value);
  var error = new TypeError("The " + (name.indexOf('.') < 0 ? "argument '" : "property '") + name + "' " + (reason || 'is invalid') + '. Received ' + shown);
  __thawCode(error, 'ERR_INVALID_ARG_VALUE');
  return error;
}
function __thawOutOfRange(name, range, value) {
  var received;
  if (Number.isInteger(value) && Math.abs(value) > 4294967296) received = String(value).replace(/\B(?=(\d{3})+(?!\d))/g, '_');
  else received = typeof value === 'bigint' ? String(value) + 'n' : typeof value === 'string' ? "'" + value + "'" : String(value);
  var error = new RangeError('The value of "' + name + '" is out of range. It must be ' + range + '. Received ' + received);
  __thawCode(error, 'ERR_OUT_OF_RANGE');
  return error;
}
function __thawValidateNumber(value, name, min, max) {
  if (typeof value !== 'number') throw __thawArgType(name, 'of type number', value);
  if ((min != null && value < min) || (max != null && value > max) || ((min != null || max != null) && value !== value)) {
    throw __thawOutOfRange(name, (min != null ? '>= ' + min : '') + (min != null && max != null ? ' && ' : '') + (max != null ? '<= ' + max : ''), value);
  }
  return value;
}
function __thawValidateInteger(value, name, min, max) {
  if (min === undefined) min = Number.MIN_SAFE_INTEGER;
  if (max === undefined) max = Number.MAX_SAFE_INTEGER;
  if (typeof value !== 'number') throw __thawArgType(name, 'of type number', value);
  if (!Number.isInteger(value)) throw __thawOutOfRange(name, 'an integer', value);
  if (value < min || value > max) throw __thawOutOfRange(name, '>= ' + min + ' && <= ' + max, value);
  return value;
}
function __thawValidateInt32(value, name, min, max) {
  return __thawValidateInteger(value, name, min === undefined ? -2147483648 : min, max === undefined ? 2147483647 : max);
}
function __thawValidateUint32(value, name, positive) {
  if (typeof value !== 'number') throw __thawArgType(name, 'of type number', value);
  if (!Number.isInteger(value)) throw __thawOutOfRange(name, 'an integer', value);
  var min = positive ? 1 : 0;
  if (value < min || value > 4294967295) throw __thawOutOfRange(name, '>= ' + min + ' && <= 4294967295', value);
  return value;
}
function __thawValidateString(value, name) {
  if (typeof value !== 'string') throw __thawArgType(name, 'of type string', value);
  return value;
}
function __thawValidateBoolean(value, name) {
  if (typeof value !== 'boolean') throw __thawArgType(name, 'of type boolean', value);
  return value;
}
function __thawValidateFunction(value, name) {
  if (typeof value !== 'function') throw __thawArgType(name, 'of type function', value);
  return value;
}
function __thawValidateObject(value, name, allowArray) {
  if (value === null || (!allowArray && Array.isArray(value)) || typeof value !== 'object') throw __thawArgType(name, 'of type object', value);
  return value;
}
function __thawValidateOneOf(value, name, allowed) {
  if (allowed.indexOf(value) < 0) {
    throw __thawArgValue(name, value, 'must be one of: ' + allowed.map(function(item) { return typeof item === 'string' ? "'" + item + "'" : String(item); }).join(', '));
  }
  return value;
}
// A TCP/UDP port: an integer 0..65535 as a number or numeric string (Node's `validatePort`).
function __thawValidatePort(port, name, allowZero) {
  if (name === undefined) name = 'Port';
  if ((typeof port !== 'number' && typeof port !== 'string') || (typeof port === 'string' && port.trim().length === 0) || +port !== (+port >>> 0) || port > 65535 || (port === 0 && allowZero === false)) {
    var error = new RangeError(name + ' should be >= ' + (allowZero === false ? 1 : 0) + ' and < 65536. Received ' + __thawReceived(port) + '.');
    __thawCode(error, 'ERR_SOCKET_BAD_PORT');
    throw error;
  }
  return port | 0;
}
// A chunk handed to `write()` of a byte stream (Node's `_write` argument check).
function __thawValidateChunk(chunk) {
  if (chunk === null) {
    var nullError = new TypeError('May not write null values to stream');
    __thawCode(nullError, 'ERR_STREAM_NULL_VALUES');
    throw nullError;
  }
  if (typeof chunk !== 'string' && !ArrayBuffer.isView(chunk)) throw __thawArgType('chunk', 'of type string or an instance of Buffer, TypedArray, or DataView', chunk);
  return chunk;
}
function __thawValidateAbortSignal(signal, name) {
  if (signal !== undefined && (signal === null || typeof signal !== 'object' || !('aborted' in signal))) throw __thawArgType(name, 'an instance of AbortSignal', signal);
}
// A timer duration: a non-negative finite number (Node's `getTimerDuration`).
function __thawTimerDuration(value, name) {
  if (typeof value !== 'number') throw __thawArgType(name, 'of type number', value);
  if (value < 0 || !isFinite(value)) throw __thawOutOfRange(name, 'a non-negative finite number', value);
  return value;
}
function __thawMissingArgs(expected) {
  var error = new TypeError('The ' + expected + ' must be specified');
  __thawCode(error, 'ERR_MISSING_ARGS');
  return error;
}
function __thawInvalidIp(value) {
  var error = new TypeError('Invalid IP address: ' + value);
  __thawCode(error, 'ERR_INVALID_IP_ADDRESS');
  return error;
}
// A file mode: a uint32 or an octal string (Node's `parseFileMode`).
function __thawParseFileMode(value, name, fallback) {
  if (value === undefined && fallback !== undefined) return fallback;
  if (typeof value === 'string') {
    if (!/^[0-7]+$/.test(value)) throw __thawArgValue(name, value, 'must be a 32-bit unsigned integer or an octal string');
    value = parseInt(value, 8);
  }
  return __thawValidateUint32(value, name);
}
"#
    };
}
