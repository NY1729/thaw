// Glue for the verbatim Node `internal/streams/*` modules above: `primordials` and the few `internal/*` modules they
// require, written against the registry's `__thaw*` validator helpers (validators_js!), so messages and codes are Node's.
// readable.js takes `FastBuffer = Buffer[SymbolSpecies]` (Buffer itself in Node) and calls `new FastBuffer(...)`; the realm's Buffer has
// no species, so a private symbol carries an equivalent constructor.
var __streamsFastBufferKey = Symbol('thaw.fastBuffer');
Object.defineProperty(globalThis.Buffer, __streamsFastBufferKey, { value: function FastBuffer(source, offset, length) {
  if (source === undefined) return globalThis.Buffer.alloc(0);
  if (typeof source === 'number') return globalThis.Buffer.allocUnsafe(source);
  return globalThis.Buffer.from(source, offset, length);
} });
var __streamsPrimordials = (function() {
  function uncurry(fn) { return function(self) { return fn.apply(self, Array.prototype.slice.call(arguments, 1)); }; }
  return {
    ArrayIsArray: Array.isArray, ArrayPrototypeSlice: uncurry(Array.prototype.slice), Error: Error,
    FunctionPrototypeSymbolHasInstance: uncurry(Function.prototype[Symbol.hasInstance]), MathFloor: Math.floor,
    NumberIsInteger: Number.isInteger, ObjectDefineProperties: Object.defineProperties,
    ObjectDefineProperty: Object.defineProperty, ObjectSetPrototypeOf: Object.setPrototypeOf, Promise: Promise,
    PromisePrototypeThen: uncurry(Promise.prototype.then), ReflectOwnKeys: Reflect.ownKeys,
    StringPrototypeToLowerCase: uncurry(String.prototype.toLowerCase), Symbol: Symbol,
    SymbolAsyncIterator: Symbol.asyncIterator, SymbolFor: Symbol.for, SymbolHasInstance: Symbol.hasInstance,
    SymbolIterator: Symbol.iterator,
    ArrayPrototypeIndexOf: uncurry(Array.prototype.indexOf), NumberIsNaN: Number.isNaN, NumberParseInt: Number.parseInt,
    ObjectKeys: Object.keys, SafeSet: Set, SymbolSpecies: __streamsFastBufferKey,
    ArrayPrototypePush: uncurry(Array.prototype.push), Boolean: Boolean, Number: Number, FunctionPrototypeCall: function(fn, self) { return fn.apply(self, Array.prototype.slice.call(arguments, 2)); },
    ObjectGetOwnPropertyDescriptor: Object.getOwnPropertyDescriptor, PromiseReject: function(reason) { return Promise.reject(reason); }, PromiseResolve: function(value) { return Promise.resolve(value); },
    PromiseWithResolvers: function() { var resolve, reject, promise = new Promise(function(res, rej) { resolve = res; reject = rej; }); return { promise: promise, resolve: resolve, reject: reject }; },
    TypedArrayPrototypeSet: function(target, source, offset) { return Uint8Array.prototype.set.call(target, source, offset); }
  };
})();
// The `Stream` base of the ported classes: the registry's own event system (hoisted `Stream`), without its lifecycle fields.
// Node's Writable seeds `this._events` and may register listeners (addAbortSignal) before calling `Stream.call(this)`: keep them.
function NodeLegacyStream() { var seeded = this._events, events = Object.create(null); if (seeded) Object.keys(seeded).forEach(function(name) { events[name] = seeded[name]; }); this._events = events; }
NodeLegacyStream.prototype = Object.create(Stream.prototype);
NodeLegacyStream.prototype.constructor = NodeLegacyStream;
// Node's legacy `Stream` lists only the events that have listeners: the classes seed empty slots to fix their order.
NodeLegacyStream.prototype.eventNames = function eventNames() { var events = this._events; return Reflect.ownKeys(events).filter(function(key) { var entry = events[key]; return typeof entry === 'function' || (Array.isArray(entry) && entry.length > 0); }); };
var __streamsInternals = (function() {
  function nodeError(Base, code, message) { var error = new Base(message); error.code = code; try { Object.defineProperty(error, '\u0000node', { value: '1' }); } catch (e) {} return error; }
  function make(Base, code, message) { return function() { return nodeError(Base, code, message.apply(null, arguments)); }; }
  function list(items, last) { return items.length > 2 ? items.slice(0, -1).join(', ') + ', ' + last + ' ' + items[items.length - 1] : items.join(' ' + last + ' '); }
  function argType(name, expected, actual) {
    var kTypes = ['string', 'function', 'number', 'object', 'Function', 'Object', 'boolean', 'bigint', 'symbol'], types = [], instances = [], other = [];
    if (!Array.isArray(expected)) expected = [expected];
    expected.forEach(function(value) { if (kTypes.indexOf(value) >= 0) types.push(value.toLowerCase()); else if (/^([A-Z][a-z0-9]*)+$/.test(value)) instances.push(value); else other.push(value); });
    if (instances.length > 0) { var pos = types.indexOf('object'); if (pos !== -1) { types.splice(pos, 1); instances.push('Object'); } }
    var message = 'The ' + (/ argument$/.test(name) ? name + ' ' : '"' + name + '" ' + (name.indexOf('.') >= 0 ? 'property' : 'argument') + ' ') + 'must be ';
    if (types.length > 0) { message += (types.length > 2 ? 'one of type ' : types.length === 2 ? 'one of type ' : 'of type ') + list(types, 'or'); if (instances.length > 0 || other.length > 0) message += ' or '; }
    if (instances.length > 0) { message += 'an instance of ' + list(instances, 'or'); if (other.length > 0) message += ' or '; }
    if (other.length > 0) message += (other.length > 1 ? 'one of ' : '') + list(other.map(function(item) { return item.toLowerCase() !== item ? item : '\'' + item + '\''; }), 'or');
    return nodeError(TypeError, 'ERR_INVALID_ARG_TYPE', message + '. Received ' + __thawReceived(actual));
  }
  function AbortError(message, options) {
    var error = new Error(message === undefined ? 'The operation was aborted' : message, options);
    error.name = 'AbortError'; error.code = 'ABORT_ERR'; return error;
  }
  function aggregateTwoErrors(inner, outer) {
    if (inner && outer && inner !== outer) {
      if (Array.isArray(outer.errors)) { outer.errors.push(inner); return outer; }
      var combined = new AggregateError([outer, inner], outer.message); combined.code = outer.code; return combined;
    }
    return inner || outer;
  }
  var codes = {
    ERR_INVALID_ARG_TYPE: argType,
    ERR_INVALID_ARG_VALUE: function(name, value, reason) { return __thawArgValue(name, value, reason); },
    ERR_METHOD_NOT_IMPLEMENTED: make(Error, 'ERR_METHOD_NOT_IMPLEMENTED', function(method) { return 'The ' + method + ' method is not implemented'; }),
    ERR_MULTIPLE_CALLBACK: make(Error, 'ERR_MULTIPLE_CALLBACK', function() { return 'Callback called multiple times'; }),
    ERR_STREAM_ALREADY_FINISHED: make(Error, 'ERR_STREAM_ALREADY_FINISHED', function(method) { return 'Cannot call ' + method + ' after a stream was finished'; }),
    ERR_STREAM_CANNOT_PIPE: make(Error, 'ERR_STREAM_CANNOT_PIPE', function() { return 'Cannot pipe, not readable'; }),
    ERR_STREAM_DESTROYED: make(Error, 'ERR_STREAM_DESTROYED', function(method) { return 'Cannot call ' + method + ' after a stream was destroyed'; }),
    ERR_STREAM_NULL_VALUES: make(TypeError, 'ERR_STREAM_NULL_VALUES', function() { return 'May not write null values to stream'; }),
    ERR_STREAM_PREMATURE_CLOSE: make(Error, 'ERR_STREAM_PREMATURE_CLOSE', function() { return 'Premature close'; }),
    ERR_STREAM_WRITE_AFTER_END: make(Error, 'ERR_STREAM_WRITE_AFTER_END', function() { return 'write after end'; }),
    ERR_UNKNOWN_ENCODING: make(TypeError, 'ERR_UNKNOWN_ENCODING', function(encoding) { return 'Unknown encoding: ' + (encoding !== null && typeof encoding === 'object' ? __thawInspectShort(encoding, 0) : encoding); }),
    ERR_OUT_OF_RANGE: function(name, range, value) { return __thawOutOfRange(name, range, value); },
    ERR_MISSING_ARGS: function() {
      var args = Array.prototype.slice.call(arguments).map(function(arg) { return Array.isArray(arg) ? '(' + arg.map(function(a) { return '"' + a + '"'; }).join(' or ') + ')' : '"' + arg + '"'; }), text;
      if (args.length === 1) text = args[0] + ' argument'; else if (args.length === 2) text = args[0] + ' and ' + args[1] + ' arguments'; else text = args.slice(0, -1).join(', ') + ', and ' + args[args.length - 1] + ' arguments';
      return nodeError(TypeError, 'ERR_MISSING_ARGS', 'The ' + text + ' must be specified');
    },
    ERR_INVALID_RETURN_VALUE: function(input, name, value) { return nodeError(TypeError, 'ERR_INVALID_RETURN_VALUE', 'Expected ' + input + ' to be returned from the "' + name + '" function but got ' + __thawReceived(value) + '.'); },
    ERR_STREAM_PUSH_AFTER_EOF: make(Error, 'ERR_STREAM_PUSH_AFTER_EOF', function() { return 'stream.push() after EOF'; }),
    ERR_STREAM_UNSHIFT_AFTER_END_EVENT: make(Error, 'ERR_STREAM_UNSHIFT_AFTER_END_EVENT', function() { return 'stream.unshift() after end event'; })
  };
  var disposeSymbol = typeof Symbol.dispose === 'symbol' ? Symbol.dispose : Symbol.for('nodejs.dispose'), asyncDisposeSymbol = typeof Symbol.asyncDispose === 'symbol' ? Symbol.asyncDispose : Symbol.for('nodejs.asyncDispose');
  function validateObject(value, name, options) {
    var allowArray = options && options.allowArray, allowFunction = options && options.allowFunction, nullable = options && options.nullable;
    if ((!nullable && value === null) || (!allowArray && Array.isArray(value)) || (typeof value !== 'object' && (!allowFunction || typeof value !== 'function'))) throw argType(name, 'Object', value);
  }
  return {
    'internal/errors': { codes: codes, AbortError: AbortError, aggregateTwoErrors: aggregateTwoErrors },
    'internal/util': {
      kEmptyObject: Object.freeze({ __proto__: null }), SymbolDispose: disposeSymbol, SymbolAsyncDispose: asyncDisposeSymbol,
      once: function(callback, options) { var called = false, result; return function() { if (called) { return options && options.preserveReturnValue ? result : undefined; } called = true; result = callback.apply(this, arguments); return result; }; }
    },
    'internal/validators': {
      validateAbortSignal: function(signal, name) { if (signal !== undefined && (signal === null || typeof signal !== 'object' || !('aborted' in signal))) throw argType(name, 'AbortSignal', signal); },
      validateBoolean: __thawValidateBoolean, validateFunction: __thawValidateFunction, validateInteger: __thawValidateInteger, validateObject: validateObject
    },
    'internal/events/abort_listener': { addAbortListener: function(signal, listener) {
      if (!signal || typeof signal.aborted !== 'boolean') throw argType('signal', 'AbortSignal', signal);
      if (signal.aborted) { queueMicrotask(function() { listener(); }); return { __proto__: null, [disposeSymbol]: function() {} }; }
      signal.addEventListener('abort', listener, { once: true });
      return { __proto__: null, [disposeSymbol]: function() { signal.removeEventListener('abort', listener); } };
    } },
    'events': { captureRejectionSymbol: Symbol.for('nodejs.rejection'), listenerCount: function(emitter, name) { return emitter.listenerCount(name); } },
    'buffer': { Buffer: globalThis.Buffer },
    'internal/util/debuglog': { debuglog: function() { return function() {}; } },
    // The registry's own decoder (hoisted `StreamStringDecoder`); a static require of node:string_decoder would add a bundled module.
    'string_decoder': { StringDecoder: StreamStringDecoder },
    // The event system and `instanceof Stream` stay the registry's own `Stream` (shared with Duplex until it is ported).
    'internal/streams/legacy': { Stream: NodeLegacyStream, prependListener: function(emitter, event, fn) {
      if (typeof emitter.prependListener === 'function') return emitter.prependListener(event, fn);
      if (!emitter._events || !emitter._events[event]) emitter.on(event, fn);
      else if (Array.isArray(emitter._events[event])) emitter._events[event].unshift(fn);
      else emitter._events[event] = [fn, emitter._events[event]];
    } },
    'internal/webstreams/adapters': {},
    'stream': { get Duplex() { return __streamsRequire('internal/streams/duplex'); } },
    'internal/assert': function assert(value, message) { if (!value) throw new Error(message || 'Assertion failed'); },
    'internal/abort_controller': { AbortController: globalThis.AbortController, AbortSignal: globalThis.AbortSignal },
    'internal/blob': { isBlob: function(value) { return typeof globalThis.Blob === 'function' && value instanceof globalThis.Blob; } },
    'internal/event_target': { kWeakHandler: Symbol('kWeak'), kResistStopPropagation: Symbol('kResistStopPropagation') },
    // ponytail: no async-context propagation through finished() callbacks; a static require of node:async_hooks would pull it into every stream consumer.
    'async_hooks': { AsyncResource: function() { this.runInAsyncScope = function(fn, thisArg) { return fn.apply(thisArg, Array.prototype.slice.call(arguments, 2)); }; } }
  };
})();
function __streamsRequire(name) {
  if (__streamsCache[name]) return __streamsCache[name].exports;
  if (__streamsInternals[name]) return __streamsInternals[name];
  var factory = __streamsModules[name];
  if (!factory) throw new Error('stream: unexpected internal require ' + name);
  var module = { exports: {} };
  __streamsCache[name] = module;
  factory(__streamsRequire, module, module.exports, __streamsPrimordials, process);
  return module.exports;
}
var NodeWritable = __streamsRequire('internal/streams/writable');
var NodeReadable = __streamsRequire('internal/streams/readable');
NodeLegacyStream._isArrayBufferView = ArrayBuffer.isView;
NodeLegacyStream._isUint8Array = function(value) { return value instanceof Uint8Array; };
NodeLegacyStream._uint8ArrayToBuffer = function(chunk) { return globalThis.Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength); };
