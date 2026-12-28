//! Builtin objects: natives written in Rust plus a JS prelude for the callback-heavy ones.

use std::rc::Rc;

use crate::*;

/// Self-hosted standard library: written in the subset the evaluator itself runs.
pub(crate) const PRELUDE: &str = r#"
(function () {
  // the intrinsics the runtime paths below call: a script may replace the global `Object`
  var objectDefineProperty = Object.defineProperty, objectCreate = Object.create;
  function def(o, name, f) {
    objectDefineProperty(o, name, { value: f, writable: true, enumerable: false, configurable: true });
  }
  // V8 formats `stack` through Error.prepareStackTrace(error, callsites) when it is a function. This engine
  // formats it when the error is made (V8 at first read). The hook is not re-entered from inside itself: an
  // error made while it runs gets the default stack. Frames come from `__thaw_call_frames`, called by the
  // Error function itself so that its own frame is the one skipped.
  var formatting = false;
  // The built-in default (ErrorPrepareStackTrace) is never run: without a user hook the stack is the header
  // and one frame line, as before.
  function usableHook() {
    var hook = formatting || !E ? undefined : E.prepareStackTrace;
    return hook === ErrorPrepareStackTrace ? undefined : hook;
  }
  var siteProto = {};
  // WeakMap is defined by the later extras prelude, so the store is made on first use
  var siteData = null;
  function siteStore() { return siteData || (siteData = new WeakMap()); }
  function formatStack(err, hook, frames) {
    formatting = true;
    try {
      return hook(err, frames.map(function (fr) {
        var c = objectCreate(siteProto);
        siteStore().set(c, fr);
        return c;
      }));
    } finally {
      formatting = false;
    }
  }
  function siteFrame(c) {
    var fr = siteStore().get(c);
    return fr === undefined ? [null, false] : fr;
  }
  var siteMethods = {
    getThis: function () { return undefined; },
    getTypeName: function () { return null; },
    getFunction: function () { return undefined; },
    getFunctionName: function () { return siteFrame(this)[0]; },
    getMethodName: function () { return null; },
    getFileName: function () { return undefined; },
    getLineNumber: function () { return null; },
    getColumnNumber: function () { return null; },
    getEnclosingLineNumber: function () { return null; },
    getEnclosingColumnNumber: function () { return null; },
    getPosition: function () { return 0; },
    getPromiseIndex: function () { return null; },
    getScriptNameOrSourceURL: function () { return undefined; },
    getScriptHash: function () { return ''; },
    getEvalOrigin: function () { return undefined; },
    isToplevel: function () { return !siteFrame(this)[1]; },
    isEval: function () { return false; },
    isNative: function () { return false; },
    isConstructor: function () { return siteFrame(this)[1]; },
    isAsync: function () { return false; },
    isPromiseAll: function () { return false; },
    toString: function () { var n = siteFrame(this)[0]; return n === null ? '<anonymous>' : n; }
  };
  for (var k in siteMethods) def(siteProto, k, siteMethods[k]);
  // the filename of the vm script running in this realm (undefined when none); captured here, since `__thaw_` names
  // are hidden in a vm realm once it is built
  var scriptFile = __thaw_vm_script_file;
  var markError = __thaw_mark_error;
  function mkError(name, Parent) {
    var C = function (message, options) {
      if (new.target === undefined && !(this instanceof C)) return new C(message, options);
      var text;
      if (message !== undefined) { text = `${message}`; def(this, 'message', text); }
      if (options !== null && typeof options === 'object' && 'cause' in options) def(this, 'cause', options.cause);
      var hook = usableHook();
      var file = scriptFile();
      // ponytail: one fake frame at 1:1 naming the script; no call-site tracking yet
      def(this, 'stack', typeof hook === 'function'
        ? formatStack(this, hook, __thaw_call_frames(C, E.stackTraceLimit, undefined))
        : name + (text !== undefined ? ': ' + text : '') + (file === undefined ? '' : '\n    at <anonymous> (' + file + ':1:1)'));
      markError(this);
    };
    def(C, 'name', name);
    C.prototype = Parent ? Object.create(Parent.prototype) : {};
    if (Parent) Object.setPrototypeOf(C, Parent);
    def(C.prototype, 'constructor', C);
    def(C.prototype, 'name', name);
    def(C.prototype, 'message', '');
    return C;
  }
  var E = mkError('Error', null);
  def(E.prototype, 'toString', function toString() {
    'use strict';
    var O = this;
    if (O === null || (typeof O !== 'object' && typeof O !== 'function')) throw new TypeError('Error.prototype.toString requires that \'this\' be an Object');
    var name = O.name, msg = O.message;
    name = name === undefined ? 'Error' : `${name}`;
    msg = msg === undefined ? '' : `${msg}`;
    // (a `node:vm` context has no such helper)
    var code = typeof __thaw_node_code_of === 'function' ? __thaw_node_code_of(O) : undefined;
    if (code !== undefined) name = name + ' [' + code + ']';
    return name === '' ? msg : msg === '' ? name : name + ': ' + msg;
  });
  // default stack is the header and one frame line; with Error.prepareStackTrace set, the frames above ctorOpt are cut
  function captureStackTrace(target, ctorOpt) {
    if (target === null || (typeof target !== 'object' && typeof target !== 'function')) throw new TypeError('invalid_argument');
    var name = target.name === undefined ? 'Error' : String(target.name);
    var msg = target.message === undefined ? '' : String(target.message);
    var header = name && msg ? name + ': ' + msg : (name || msg);
    var hook = usableHook();
    var value = typeof hook === 'function'
      ? formatStack(target, hook, __thaw_call_frames(captureStackTrace, E.stackTraceLimit, ctorOpt))
      : header + '\n    at <anonymous>';
    objectDefineProperty(target, 'stack', { value: value, writable: true, enumerable: false, configurable: true });
  }
  def(E, 'captureStackTrace', captureStackTrace);
  var errorBrand = __thaw_brand;
  var isErrorFns = { isError(arg) { return arg !== null && typeof arg === 'object' && errorBrand(arg) === 'Error'; } };
  def(E, 'isError', isErrorFns.isError);
  // V8 hook (plain node 22 default: a named function); assignable by addon loaders (`bindings` saves and restores it);
  // the engine does not call it yet (no CallSites)
  function ErrorPrepareStackTrace(error, callsites) { return String(error); }
  def(E, 'prepareStackTrace', ErrorPrepareStackTrace);
  E.stackTraceLimit = 10;
  Error = E;
  TypeError = mkError('TypeError', E);
  RangeError = mkError('RangeError', E);
  ReferenceError = mkError('ReferenceError', E);
  SyntaxError = mkError('SyntaxError', E);
  EvalError = mkError('EvalError', E);
  URIError = mkError('URIError', E);

  var AP = Array.prototype;
  def(AP, 'forEach', function (f, t) { for (var i = 0; i < this.length; i++) f.call(t, this[i], i, this); });
  def(AP, 'map', function (f, t) { var r = []; for (var i = 0; i < this.length; i++) r.push(f.call(t, this[i], i, this)); return r; });
  def(AP, 'filter', function (f, t) { var r = []; for (var i = 0; i < this.length; i++) if (f.call(t, this[i], i, this)) r.push(this[i]); return r; });
  def(AP, 'some', function (f, t) { for (var i = 0; i < this.length; i++) if (f.call(t, this[i], i, this)) return true; return false; });
  def(AP, 'every', function (f, t) { for (var i = 0; i < this.length; i++) if (!f.call(t, this[i], i, this)) return false; return true; });
  def(AP, 'find', function (f, t) { for (var i = 0; i < this.length; i++) if (f.call(t, this[i], i, this)) return this[i]; });
  def(AP, 'findIndex', function (f, t) { for (var i = 0; i < this.length; i++) if (f.call(t, this[i], i, this)) return i; return -1; });
  def(AP, 'reduce', function (f, init) {
    var i = 0, acc = init;
    if (arguments.length < 2) { while (i < this.length && !(i in this)) i++; if (i >= this.length) throw new TypeError('Reduce of empty array with no initial value'); acc = this[i]; i++; }
    for (; i < this.length; i++) if (i in this) acc = f(acc, this[i], i, this);
    return acc;
  });
  function arrObj(t, name) { if (t === null || t === undefined) throw new TypeError('Array.prototype.' + name + ' called on null or undefined'); return Object(t); }
  function arrLen(o) { var n = +o.length; return n !== n ? 0 : Math.min(Math.max(Math.trunc(n), 0), 9007199254740991); }
  function relIdx(v, len, dflt) {
    if (v === undefined) return dflt;
    v = +v; v = v !== v ? 0 : Math.trunc(v);
    return v < 0 ? Math.max(len + v, 0) : Math.min(v, len);
  }
  def(AP, 'reduceRight', function reduceRight(f, init) {
    'use strict';
    var o = arrObj(this, 'reduceRight'), len = arrLen(o);
    if (typeof f !== 'function') throw new TypeError(String(f) + ' is not a function');
    var i = len - 1, acc = init;
    if (arguments.length < 2) {
      while (i >= 0 && !(i in o)) i--;
      if (i < 0) throw new TypeError('Reduce of empty array with no initial value');
      acc = o[i]; i--;
    }
    for (; i >= 0; i--) if (i in o) acc = f(acc, o[i], i, o);
    return acc;
  });
  def(AP, 'fill', function fill(v, s, e) {
    'use strict';
    var o = arrObj(this, 'fill'), len = arrLen(o);
    var k = relIdx(s, len, 0), fin = relIdx(e, len, len);
    if (k < fin && Array.isArray(o) && Object.isFrozen(o)) throw new TypeError("Cannot assign to read only property '" + k + "' of object '[object Array]'");
    for (; k < fin; k++) o[k] = v;
    return o;
  });
  // native stable sort for plain dense arrays; it returns undefined (before touching anything) for any other receiver
  var nativeSort = AP.sort, setProto = Object.setPrototypeOf;
  var slowSort = function (cmp) {
    'use strict';
    if (this === null || this === undefined) throw new TypeError('Array.prototype.sort called on null or undefined');
    var a = Object(this), defined = setProto([], null), undef = 0, len = arrLen(a); // null-prototype scratch arrays: an index accessor on a prototype must not see them
    if (len > 1 && Array.isArray(a) && Object.isFrozen(a)) throw new TypeError("Cannot assign to read only property '0' of object '[object Array]'");
    if (Array.isArray(a) && __thaw_array_has_tail(a)) throw new RangeError('Invalid array length');
    // SortIndexedProperties: live HasProperty/Get reads first (getters run now), then the comparator, then the writes
    var seen = 0;
    for (var i = 0; i < len; i++) {
      if (!(i in a)) continue;
      var v = a[i]; seen++;
      if (v === undefined) undef++; else defined[defined.length] = v;
    }
    var f = cmp === undefined ? function (x, y) { x = `${x}`; y = `${y}`; return x < y ? -1 : x > y ? 1 : 0; } : cmp;
    var n = defined.length, src = defined, dst = setProto(new Array(n), null);
    for (var w = 1; w < n; w *= 2) {
      for (var lo = 0; lo < n; lo += 2 * w) {
        var mid = Math.min(lo + w, n), hi = Math.min(lo + 2 * w, n), i1 = lo, j = mid, k = lo;
        while (i1 < mid && j < hi) { var r = +f(src[j], src[i1]); dst[k++] = r < 0 ? src[j++] : src[i1++]; }
        while (i1 < mid) dst[k++] = src[i1++];
        while (j < hi) dst[k++] = src[j++];
      }
      var t = src; src = dst; dst = t;
    }
    for (var m = 0; m < n; m++) a[m] = src[m];
    for (var u = 0; u < undef; u++) a[n + u] = undefined;
    for (var h = n + undef; h < len; h++) delete a[h];
    return a;
  };
  def(AP, 'sort', function sort(cmp) {
    'use strict';
    if (cmp !== undefined && typeof cmp !== 'function') throw new TypeError('The comparison function must be either a function or undefined');
    var r = nativeSort.call(this, cmp);
    return r === undefined ? slowSort.call(this, cmp) : r;
  });
  def(Object, 'fromEntries', function (entries) { var o = {}; for (var e of entries) o[e[0]] = e[1]; return o; });
  // Missing members: Annex B `Object.prototype` accessors, unscopables, Symbol/Date/DataView members.
  function toObj(v) { if (v === null || v === undefined) throw new TypeError('Cannot convert undefined or null to object'); return Object(v); }
  function toKey(p) { return typeof p === 'symbol' ? p : String(p); }
  function legacyLookup(self, p, half) {
    var o = toObj(self), k = toKey(p);
    while (o !== null) {
      var d = Object.getOwnPropertyDescriptor(o, k);
      if (d) return d[half];
      o = Object.getPrototypeOf(o);
    }
    return undefined;
  }
  def(Object.prototype, '__defineGetter__', function __defineGetter__(p, f) {
    'use strict';
    var o = toObj(this);
    if (typeof f !== 'function') throw new TypeError('Object.prototype.__defineGetter__: Expecting function');
    Object.defineProperty(o, toKey(p), { get: f, enumerable: true, configurable: true });
  });
  def(Object.prototype, '__defineSetter__', function __defineSetter__(p, f) {
    'use strict';
    var o = toObj(this);
    if (typeof f !== 'function') throw new TypeError('Object.prototype.__defineSetter__: Expecting function');
    Object.defineProperty(o, toKey(p), { set: f, enumerable: true, configurable: true });
  });
  def(Object.prototype, '__lookupGetter__', function __lookupGetter__(p) { 'use strict'; return legacyLookup(this, p, 'get'); });
  def(Object.prototype, '__lookupSetter__', function __lookupSetter__(p) { 'use strict'; return legacyLookup(this, p, 'set'); });
  def(Object.prototype, 'toLocaleString', function toLocaleString() {
    'use strict';
    if (this === null || this === undefined) throw new TypeError('Object.prototype.toLocaleString called on null or undefined');
    return this.toString();
  });

  // OrdinaryHasInstance. `instanceof` keeps its native path for this exact function (Interp::is_default_has_instance).
  Object.defineProperty(Function.prototype, Symbol.hasInstance, { value: function (v) {
    'use strict';
    if (typeof this !== 'function') return false;
    // a bound function asks its target (InstanceofOperator)
    var bt = typeof __thaw_bound_target === 'function' ? __thaw_bound_target(this) : undefined;
    if (bt !== undefined) return v instanceof bt;
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) return false;
    var p = this.prototype;
    if (p === null || (typeof p !== 'object' && typeof p !== 'function')) throw new TypeError("Function has non-object prototype '" + String(p) + "' in instanceof check");
    for (var c = Object.getPrototypeOf(v); c !== null; c = Object.getPrototypeOf(c)) if (c === p) return true;
    return false;
  }, writable: false, enumerable: false, configurable: false });

  // Array.prototype.toLocaleString: an element that is already being converted (a cycle) contributes ''.
  var localeStack = [];
  def(AP, 'toLocaleString', function toLocaleString() {
    'use strict';
    if (this === null || this === undefined) throw new TypeError('Array.prototype.toLocaleString called on null or undefined');
    var o = Object(this);
    if (localeStack.indexOf(o) !== -1) return '';
    localeStack.push(o);
    try {
      var s = '', n = o.length >>> 0;
      for (var i = 0; i < n; i++) {
        if (i > 0) s += ',';
        var e = o[i];
        if (e !== undefined && e !== null) s += e.toLocaleString();
      }
      return s;
    } finally {
      localeStack.pop();
    }
  });

  // Symbol.prototype.valueOf (native: it reads the symbol) gives @@toPrimitive its value.
  def(Symbol.prototype, 'constructor', Symbol);
  Object.defineProperty(Symbol.prototype, Symbol.toStringTag, { value: 'Symbol', writable: false, enumerable: false, configurable: true });
  var symbolValueOf = Symbol.prototype.valueOf;
  Object.defineProperty(Symbol.prototype, Symbol.toPrimitive, { value: function (hint) { return symbolValueOf.call(this); }, writable: false, enumerable: false, configurable: true });

  // Date.prototype.setYear (Annex B) and @@toPrimitive (the same order as OrdinaryToPrimitive).
  var dateGetTime = Date.prototype.getTime, dateSetTime = Date.prototype.setTime, dateSetFullYear = Date.prototype.setFullYear;
  def(Date.prototype, 'setYear', function setYear(y) {
    dateGetTime.call(this);
    var n = Number(y);
    if (n !== n) { dateSetTime.call(this, NaN); return NaN; }
    var yi = Math.trunc(n);
    return dateSetFullYear.call(this, yi >= 0 && yi <= 99 ? 1900 + yi : yi);
  });
  Object.defineProperty(Date.prototype, Symbol.toPrimitive, { value: function (hint) {
    'use strict';
    if (this === null || (typeof this !== 'object' && typeof this !== 'function')) throw new TypeError('Method Date.prototype [ @@toPrimitive ] called on incompatible receiver ' + String(this));
    if (hint !== 'string' && hint !== 'default' && hint !== 'number') throw new TypeError('Invalid hint: ' + String(hint));
    var names = hint === 'number' ? ['valueOf', 'toString'] : ['toString', 'valueOf'];
    for (var i = 0; i < 2; i++) {
      var m = this[names[i]];
      if (typeof m === 'function') {
        var r = m.call(this);
        if (r === null || (typeof r !== 'object' && typeof r !== 'function')) return r;
      }
    }
    throw new TypeError('Cannot convert object to primitive value');
  }, writable: false, enumerable: false, configurable: true });
})();
"#;

/// `Object.prototype.toString` for `this`: an own or inherited string `Symbol.toStringTag` names
/// the object, else the internal class tag. Shared with the host query that asks for a live
/// handle's tag (thaw-js host.rs, operation 32).
pub(crate) fn object_prototype_to_string(it: &mut Interp, this: &Value) -> R<Value> {
    // ToObject(this): a primitive is boxed so its prototype's `Symbol.toStringTag` is consulted
    let subject = match this {
        Value::Undefined | Value::Hole => return Ok(Value::str("[object Undefined]")),
        Value::Null => return Ok(Value::str("[object Null]")),
        Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
        p => Value::Object(it.box_primitive(p.clone())),
    };
    // builtinTag: only Array, Function, Error, Boolean, Number, String, Date and RegExp name themselves;
    // IsArray looks through a proxy (a revoked one throws)
    let target = it.proxy_unwrap(&subject, "isArray")?;
    let is_array =
        matches!(&target, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)));
    let builtin = if is_array {
        "Array"
    } else if subject.is_callable() {
        "Function"
    } else if let Value::Object(o) = &subject {
        match &*o.kind.borrow() {
            Kind::RegExp(_) => "RegExp",
            Kind::Wrapper(Value::Number(_)) => "Number",
            Kind::Wrapper(Value::Str(_)) => "String",
            Kind::Wrapper(Value::Bool(_)) => "Boolean",
            Kind::Plain if o.arguments_obj.get() => "Arguments",
            Kind::Plain if find_in_chain(o, "__time").is_some() => "Date",
            Kind::Plain if is_error_instance(o) => "Error",
            _ => "Object",
        }
    } else {
        "Object"
    };
    let symbol = it
        .lookup(&it.global.clone(), "Symbol")
        .unwrap_or(Value::Undefined);
    let tag = it.get(&symbol, "toStringTag")?;
    let key = it.key_of(&tag);
    if let Value::Str(tag) = it.get(&subject, &key)? {
        return Ok(Value::str(&format!("[object {tag}]")));
    }
    Ok(Value::str(&format!("[object {builtin}]")))
}

/// `__thaw_brand(v)`: the internal class of an object, read from its kind or its hidden slots (never from the
/// prototype or `Symbol.toStringTag`), so `util.types` answers as V8's brand checks do for fakes and other realms.
/// Undefined for a primitive.
pub(crate) fn install_util_brand(it: &mut Interp) {
    let brand = it.native(|_, _, args| {
        let Value::Object(o) = arg(args, 0) else {
            return Ok(Value::Undefined);
        };
        let fixed: Option<&'static str> = match &*o.kind.borrow() {
            Kind::Plain
            | Kind::Global
            | Kind::RawJson(_)
            | Kind::WeakToken(_)
            | Kind::WeakTarget(_)
            | Kind::Headers(_)
            | Kind::Proxy(_)
            | Kind::ArgMap(_)
            | Kind::Symbol { .. } => None,
            Kind::Closure { def, .. } => Some(match (def.is_async, def.is_gen) {
                (true, true) => "AsyncGeneratorFunction",
                (true, false) => "AsyncFunction",
                (false, true) => "GeneratorFunction",
                (false, false) => "Function",
            }),
            Kind::Native(_) => Some("Function"),
            Kind::Array(_) => Some("Array"),
            Kind::RegExp(_) => Some("RegExp"),
            Kind::Map(_) => Some("Map"),
            Kind::Set(_) => Some("Set"),
            Kind::CollIter(c) => Some(if c.is_map {
                "MapIterator"
            } else {
                "SetIterator"
            }),
            Kind::Promise(_) => Some("Promise"),
            Kind::Generator(_) => Some("Generator"),
            Kind::ArrayBuffer(b) => Some(if typed::bytes_is_shared(b) {
                "SharedArrayBuffer"
            } else {
                "ArrayBuffer"
            }),
            Kind::Typed(t) => Some(
                t.ty.tag()
                    .trim_start_matches("[object ")
                    .trim_end_matches(']'),
            ),
            Kind::Wrapper(Value::Number(_)) => Some("Number"),
            Kind::Wrapper(Value::Str(_)) => Some("String"),
            Kind::Wrapper(Value::BigInt(_)) => Some("BigInt"),
            Kind::Wrapper(_) => Some("Boolean"),
        };
        Ok(Value::str(fixed.unwrap_or_else(|| plain_brand(&o))))
    });
    it.global.declare("__thaw_brand", brand, true);
    // (newTarget, ctor): GetPrototypeFromConstructor for a builtin written in JS: `newTarget.prototype`, else the
    // intrinsic prototype of newTarget's realm
    let proto_from = it.native(|it, _, args| {
        let (nt, ctor) = (arg(args, 0), arg(args, 1));
        if let Value::Object(p) = it.get(&nt, "prototype")? {
            if !crate::is_symbol_object(&Value::Object(p.clone())) {
                return Ok(Value::Object(p));
            }
        }
        if let Some(p) = it.realm_default_proto(&ctor, &nt)? {
            return Ok(Value::Object(p));
        }
        it.get(&ctor, "prototype")
    });
    it.global.declare("__thaw_proto_from", proto_from, true);
    crate::weak::install(it);
    let mark = it.native(|_, _, args| {
        if let Value::Object(o) = arg(args, 0) {
            o.error_instance.set(true);
        }
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_mark_error", mark, true);
    // CreateDataPropertyOrThrow(array, index, value) without a descriptor object: the prelude's result arrays
    let cdp = it.native(|it, _, args| {
        let (a, i) = (arg(args, 0), it.num(&arg(args, 1)) as usize);
        it.create_data_index(&a, i, arg(args, 2))?;
        Ok(Value::Undefined)
    });
    it.global.declare("__thaw_create_data_index", cdp, true);
}

/// Brand of a plain object: the hidden (non-enumerable) own slots the builtins define. A user object cannot
/// make one by assignment, and a fake (`Object.create(Date.prototype)`) has none.
fn plain_brand(o: &Obj) -> &'static str {
    let hidden = |k: &str| matches!(find_own(o, k), Some((_, false)));
    if hidden("__time") {
        return "Date";
    }
    if let Some((Slot::Data(Value::Object(s)), false)) = find_own(o, "__store") {
        match &*s.kind.borrow() {
            Kind::Map(_) => return "WeakMap",
            Kind::Set(_) => return "WeakSet",
            _ => {}
        }
    }
    if hidden("@@wrtarget") {
        return "WeakRef";
    }
    if hidden("__buf") {
        return "DataView";
    }
    if o.error_instance.get() {
        return "Error";
    }
    "Object"
}

pub(crate) fn now_ms() -> f64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `Date.UTC`-style arguments: year, month (0-based), day, hours, minutes, seconds, ms.
pub(crate) fn civil_to_ms(n: &[f64]) -> f64 {
    // MakeDay / MakeTime / MakeDate: every component goes through ToIntegerOrInfinity, and a non-finite one makes NaN
    if n.is_empty() || n.iter().any(|x| !x.is_finite()) {
        return f64::NAN;
    }
    let get = |i: usize, d: f64| n.get(i).map_or(d, |x| x.trunc());
    let ym = get(0, 1970.0) + (get(1, 0.0) / 12.0).floor();
    // a year this far out is past any time value, whatever the day count
    if ym.abs() > 1.0e9 {
        return f64::NAN;
    }
    let mo = get(1, 0.0).rem_euclid(12.0) as i64;
    let days = days_from_civil(ym as i64, mo + 1, 1) as f64 + get(2, 1.0) - 1.0;
    days * 86_400_000.0
        + get(3, 0.0) * 3_600_000.0
        + get(4, 0.0) * 60_000.0
        + get(5, 0.0) * 1000.0
        + get(6, 0.0)
}

/// Strings are stored as UTF-8 but behave as UTF-16 sequences. A lone surrogate (which `str` cannot hold) is
/// kept as the char `U+10F800 + (unit - 0xD800)`. To keep that injective, every char >= `LONE` is a lone unit
/// (1 unit); the 2048 real code points `U+10F800..=U+10FFFF` are stored as two lone chars (hi in DBFE/DBFF, lo).
/// A lone hi followed by a lone lo is merged into one real char only when the result is below `LONE`.
pub(crate) const LONE: u32 = 0x10F800;

/// The stored char of a lone surrogate unit (`0xD800..=0xDFFF`).
#[inline]
pub(crate) fn lone_char(unit: u32) -> char {
    char::from_u32(LONE + unit - 0xD800).unwrap_or('\u{FFFD}')
}

/// The surrogate unit a stored char stands for, when it is a lone one.
#[inline]
pub(crate) fn lone_unit(c: char) -> Option<u16> {
    (c as u32 >= LONE).then(|| (c as u32 - LONE + 0xD800) as u16)
}

/// Appends the real code point `cp` in stored form (split in two lone chars when `cp >= LONE`).
#[inline]
pub(crate) fn push_scalar(out: &mut String, cp: char) {
    if (cp as u32) < LONE {
        out.push(cp);
    } else {
        let v = cp as u32 - 0x10000;
        out.push(lone_char(0xD800 + (v >> 10)));
        out.push(lone_char(0xDC00 + (v & 0x3FF)));
    }
}

/// The first match at or after byte `start`. A regexp with a UTF-16 variant (unicode property escapes) matches
/// text holding lone surrogates over its UTF-16 units, so `\p{Cs}` and friends see the surrogate itself.
pub(crate) fn find_first(re: &regress::Regex, s: &str, start: usize) -> Option<regress::Match> {
    let Some(w) = re.wide().filter(|_| has_high_plane(s)) else {
        return re.find_from(s, start).next();
    };
    let units: Vec<u16> = s
        .chars()
        .flat_map(|c| {
            let mut b = [0u16; 2];
            let n = match lone_unit(c) {
                Some(u) => {
                    b[0] = u;
                    1
                }
                None => c.encode_utf16(&mut b).len(),
            };
            b.into_iter().take(n)
        })
        .collect();
    let su = byte_to_unit_with(s, false, start);
    let mut m = w.find_from_utf16(&units, su).next()?;
    m.remap(|u| unit_to_byte_with(s, false, u));
    Some(m)
}

/// Whether `s` holds a char >= `LONE` (UTF-8 `F4 8F ..`); the byte scan is the cheap pre-filter.
#[inline]
fn has_high_plane(s: &str) -> bool {
    s.as_bytes().contains(&0xF4) && s.chars().any(|c| c as u32 >= LONE)
}

/// Stored form of external text (source files, host data): real `U+10F800..` code points become two lone chars.
pub(crate) fn from_scalar(s: &str) -> std::borrow::Cow<'_, str> {
    if !has_high_plane(s) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        push_scalar(&mut out, c);
    }
    out.into()
}

/// Real-text form of a stored string: a split pair becomes its real char, any other lone unit U+FFFD (as Node's
/// UTF-8 encoder does).
pub(crate) fn to_scalar(s: &str) -> std::borrow::Cow<'_, str> {
    if !has_high_plane(s) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match lone_unit(c) {
            None => out.push(c),
            Some(h @ 0xD800..=0xDBFF) => match it.peek().and_then(|n| lone_unit(*n)) {
                Some(l @ 0xDC00..=0xDFFF) => {
                    it.next();
                    let cp = 0x10000 + ((u32::from(h) - 0xD800) << 10) + (u32::from(l) - 0xDC00);
                    out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                }
                _ => out.push('\u{FFFD}'),
            },
            Some(_) => out.push('\u{FFFD}'),
        }
    }
    out.into()
}

/// Parser-input form of a stored string: lone chars become `\uXXXX` escapes (the parser yields real chars for
/// real text and for those escapes, and [`from_scalar`] is applied to its literal values).
pub(crate) fn to_source(s: &str) -> std::borrow::Cow<'_, str> {
    if !has_high_plane(s) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len() + 8);
    // a lone unit after an odd run of backslashes is an identity escape (`\<lone>`): the backslash is folded into
    // the marker, spelt in lowercase so that [`from_source`] can tell the two forms apart
    let mut run = 0usize;
    for c in s.chars() {
        match lone_unit(c) {
            Some(u) if run % 2 == 1 => {
                out.pop();
                out.push_str(&format!("\\u{{{u:x}}}"));
                run = 0;
            }
            Some(u) => {
                out.push_str(&format!("\\u{{{u:X}}}"));
                run = 0;
            }
            None => {
                run = if c == '\\' { run + 1 } else { 0 };
                out.push(c);
            }
        }
    }
    out.into()
}

/// The inverse of [`to_source`]'s markers in a regexp literal's or template's raw text: `\u{D800}` goes back to the
/// lone char and `\u{d800}` to `\` plus the lone char, so `.source` and `raw` show what was written.
pub(crate) fn from_source(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains("\\u{") {
        return s.into();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut run) = (0usize, 0usize);
    while i < b.len() {
        // `\u{` + 4 hex digits (a surrogate) + `}`, its backslash unescaped
        if b[i] == b'\\'
            && run % 2 == 0
            && b[i..].starts_with(b"\\u{")
            && b.len() >= i + 8
            && b[i + 7] == b'}'
        {
            if let Ok(u) = u32::from_str_radix(&s[i + 3..i + 7], 16) {
                if (0xD800..=0xDFFF).contains(&u) {
                    let upper = s[i + 3..i + 7].chars().all(|c| !c.is_ascii_lowercase());
                    if !upper {
                        out.push('\\');
                    }
                    out.push(lone_char(u));
                    i += 8;
                    run = 0;
                    continue;
                }
            }
        }
        run = if b[i] == b'\\' { run + 1 } else { 0 };
        let ch = s[i..].chars().next().expect("char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out.into()
}

/// A parser string value (`Wtf8Atom`) in stored form.
pub(crate) fn wtf8_to_str(w: &swc_atoms::Wtf8Atom) -> String {
    match w.as_str() {
        Some(x) => from_scalar(x).into_owned(),
        None => units_str(&w.to_ill_formed_utf16().collect::<Vec<u16>>()),
    }
}

/// `String.prototype[Symbol.iterator]`: the code points of `s`, each as its own string (a split real pair stays one).
pub(crate) fn str_code_points(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let mut one = String::from(c);
        if matches!(lone_unit(c), Some(0xD800..=0xDBFF)) {
            if let Some(n) = it.peek().copied() {
                if matches!(lone_unit(n), Some(0xDC00..=0xDFFF)) {
                    one.push(n);
                    it.next();
                }
            }
        }
        out.push(one);
    }
    out
}

pub(crate) fn str_units(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        if let Some(u) = lone_unit(c) {
            out.push(u);
        } else {
            let mut b = [0u16; 2];
            out.extend_from_slice(c.encode_utf16(&mut b));
        }
    }
    out
}

pub(crate) fn units_str(u: &[u16]) -> String {
    let mut out = String::with_capacity(u.len());
    for r in char::decode_utf16(u.iter().copied()) {
        match r {
            Ok(c) => push_scalar(&mut out, c),
            Err(e) => out.push(lone_char(u32::from(e.unpaired_surrogate()))),
        }
    }
    out
}

/// `s.length` in UTF-16 code units.
pub(crate) fn str_len(s: &str) -> usize {
    str_len_with(s, crate::jsstr::scan_ascii(s))
}

/// [`str_len`] when the caller already knows `ascii == s.is_ascii()`.
pub(crate) fn str_len_with(s: &str, ascii: bool) -> usize {
    if ascii {
        s.len()
    } else {
        s.chars()
            .map(|c| {
                crate::jsstr::walk_step();
                if (c as u32) >= 0x10000 && (c as u32) < LONE {
                    2
                } else {
                    1
                }
            })
            .sum()
    }
}

/// [`unit_to_byte`] when the caller already knows `ascii == s.is_ascii()`.
pub(crate) fn unit_to_byte_with(s: &str, ascii: bool, ui: usize) -> usize {
    if ascii {
        return ui.min(s.len());
    }
    let mut u = 0;
    for (b, c) in s.char_indices() {
        crate::jsstr::walk_step();
        if u >= ui {
            return b;
        }
        u += if (c as u32) >= 0x10000 && (c as u32) < LONE {
            2
        } else {
            1
        };
    }
    s.len()
}

pub(crate) fn byte_to_unit(s: &str, bi: usize) -> usize {
    byte_to_unit_with(s, crate::jsstr::scan_ascii(s), bi)
}

/// [`byte_to_unit`] when the caller already knows `ascii == s.is_ascii()`.
pub(crate) fn byte_to_unit_with(s: &str, ascii: bool, bi: usize) -> usize {
    if ascii {
        return bi;
    }
    str_len_with(&s[..bi], false)
}

/// `s.indexOf(n, from)` in UTF-16 units. The search runs over units, so a start inside a surrogate
/// pair is honoured (a byte offset there would snap to the pair's start).
/// [`find_units`] when the caller already knows `ascii == s.is_ascii()` (a `JsStr` memoises it).
pub(crate) fn find_units_with(s: &str, ascii: bool, n: &str, from: usize) -> Option<usize> {
    if ascii {
        let from = from.min(s.len());
        return s[from..].find(n).map(|i| i + from);
    }
    let (hay, needle) = (str_units(s), str_units(n));
    let from = from.min(hay.len());
    if needle.is_empty() {
        return Some(from);
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle.as_slice())
        .map(|i| i + from)
}

/// `s.lastIndexOf(n, from)` in UTF-16 units: the last start at or before `from`.
/// [`rfind_units`] when the caller already knows `ascii == s.is_ascii()`.
pub(crate) fn rfind_units_with(s: &str, ascii: bool, n: &str, from: usize) -> Option<usize> {
    if ascii {
        let end = from.saturating_add(n.len()).min(s.len());
        return s[..end].rfind(n);
    }
    let (hay, needle) = (str_units(s), str_units(n));
    if needle.len() > hay.len() {
        return None;
    }
    let last = from.min(hay.len() - needle.len());
    (0..=last)
        .rev()
        .find(|&i| hay[i..i + needle.len()] == needle[..])
}

/// `s.slice(a, b)` by UTF-16 unit indices (already clamped to `0..=len`).
pub(crate) fn str_slice(s: &str, a: usize, b: usize) -> String {
    str_slice_with(s, crate::jsstr::scan_ascii(s), a, b)
}

/// [`str_slice`] when the caller already knows `ascii == s.is_ascii()`.
pub(crate) fn str_slice_with(s: &str, ascii: bool, a: usize, b: usize) -> String {
    if ascii {
        return s[a..b].to_string();
    }
    units_str(&str_units(s)[a..b])
}

/// [`str_unit_at`] when the caller already knows `ascii == s.is_ascii()`.
#[cfg_attr(not(test), allow(dead_code))] // the char-walk reference the oracle tests compare against
pub(crate) fn str_unit_at_with(s: &str, ascii: bool, i: usize) -> Option<u16> {
    if ascii {
        return s.as_bytes().get(i).map(|b| u16::from(*b));
    }
    // Walk the chars to the owning one instead of building the whole UTF-16 vector.
    let mut u = 0;
    for c in s.chars() {
        crate::jsstr::walk_step();
        let cp = c as u32;
        let n = if (0x10000..LONE).contains(&cp) { 2 } else { 1 };
        if i < u + n {
            if n == 1 {
                return Some(lone_unit(c).unwrap_or(cp as u16));
            }
            let v = cp - 0x10000;
            let unit = if i == u {
                0xD800 + (v >> 10)
            } else {
                0xDC00 + (v & 0x3FF)
            };
            return Some(unit as u16);
        }
        u += n;
    }
    None
}

/// `s += t`, re-pairing a trailing lone high surrogate with a leading lone low surrogate (unless the pair is
/// a real `U+10F800..` code point, which stays in its split stored form).
pub(crate) fn push_joined(s: &mut String, t: &str) {
    if let (Some(a), Some(b)) = (s.chars().next_back(), t.chars().next()) {
        if let (Some(h @ 0xD800..=0xDBFF), Some(l @ 0xDC00..=0xDFFF)) = (lone_unit(a), lone_unit(b))
        {
            let cp = 0x10000 + ((u32::from(h) - 0xD800) << 10) + (u32::from(l) - 0xDC00);
            if cp < LONE {
                s.pop();
                s.extend(char::from_u32(cp));
                s.push_str(&t[b.len_utf8()..]);
                return;
            }
        }
    }
    s.push_str(t);
}

/// Output form: lone surrogates print as U+FFFD, a split real pair as its char.
pub(crate) fn lossy_out(s: &str) -> std::borrow::Cow<'_, str> {
    to_scalar(s)
}

/// RequireObjectCoercible, then ToString, for `String.prototype.<name>` (V8's message names the method).
impl Interp {
    /// IsRegExp(v): an object whose `Symbol.match` is truthy, or without one a RegExp.
    pub(crate) fn is_regexp_value(&mut self, v: &Value) -> R<bool> {
        if !matches!(v, Value::Object(_)) || is_symbol_object(v) {
            return Ok(false);
        }
        let key = self.well_known_key("match");
        match self.get(v, &key)? {
            Value::Undefined => Ok(self.regexp_of(v).is_some()),
            m => Ok(m.truthy()),
        }
    }

    /// A RegExp whose own `Symbol.<sym>` is `undefined`/`null` is searched for as the text of its source form
    /// (GetMethod found no method, so the string steps run on ToString(searchValue)): the first argument, converted.
    fn regexp_as_string_arg(&mut self, args: &[Value], sym: &str) -> R<Vec<Value>> {
        let mut out = args.to_vec();
        if let Some(pat @ Value::Object(o)) = args.first() {
            let key = self.well_known_key(sym);
            if self.regexp_of(pat).is_some()
                && matches!(
                    find_own(o, &key),
                    Some((Slot::Data(Value::Undefined | Value::Null), _))
                )
            {
                out[0] = Value::Str(self.tostr(pat)?);
            }
        }
        Ok(out)
    }

    /// The String.prototype.{match, replace, replaceAll, search, split} step 2: an object argument with a callable
    /// `Symbol.<sym>` method takes over (a real RegExp keeps the native path). `extra` follows the receiver in the call.
    pub(crate) fn string_symbol_dispatch(
        &mut self,
        name: &str,
        this: &Value,
        sym: &str,
        pat: &Value,
        extra: &[Value],
    ) -> R<Option<Value>> {
        if matches!(this, Value::Undefined | Value::Null) {
            return self.throw_error(
                "TypeError",
                &format!("String.prototype.{name} called on null or undefined"),
            );
        }
        if !matches!(pat, Value::Object(_)) || is_symbol_object(pat) {
            return Ok(None);
        }
        if name == "replaceAll" && self.is_regexp_value(pat)? {
            let flags = self.get(pat, "flags")?;
            if matches!(flags, Value::Undefined | Value::Null) {
                return self.throw_error(
                    "TypeError",
                    "String.prototype.replaceAll called with a RegExp without flags",
                );
            }
            if !self.tostr(&flags)?.contains('g') {
                return self.throw_error(
                    "TypeError",
                    "String.prototype.replaceAll called with a non-global RegExp argument",
                );
            }
        }
        let key = self.well_known_key(sym);
        // a real RegExp keeps the native path unless the instance itself carries an own `Symbol.<sym>` override
        // (a subclass instance goes through its `Symbol.<sym>` method, which may be an override)
        if self.regexp_of(pat).is_some()
            && matches!(pat, Value::Object(o)
                if find_own(o, &key).is_none()
                    && o.proto.borrow().as_ref().is_some_and(|p| Rc::ptr_eq(p, &self.regexp_proto)))
        {
            return Ok(None);
        }
        let m = self.get(pat, &key)?;
        if matches!(m, Value::Undefined | Value::Null) {
            return Ok(None);
        }
        if !m.is_callable() {
            return self.throw_error("TypeError", &format!("Symbol.{sym} is not a function"));
        }
        let mut call_args = vec![this.clone()];
        call_args.extend_from_slice(extra);
        Ok(Some(self.call(&m, pat, &call_args)?))
    }
}

impl Interp {
    /// `String.prototype.match/search` with a non-object pattern: RegExpCreate(pattern), then Invoke(rx, @@sym, S), so
    /// an overridden `RegExp.prototype[Symbol.sym]` is honoured. `None` when the method is not callable.
    fn invoke_created_regexp(&mut self, pat: &Value, s: &JsStr, sym: &str) -> R<Option<Value>> {
        if matches!(pat, Value::Object(_)) {
            return Ok(None);
        }
        let src: JsStr = if matches!(pat, Value::Undefined) {
            "(?:)".into()
        } else {
            self.tostr(pat)?
        };
        let rx = self.new_regexp(&src, "")?;
        let key = self.well_known_key(sym);
        let m = self.get(&rx, &key)?;
        if !m.is_callable() {
            return Ok(None);
        }
        Ok(Some(self.call(&m, &rx, &[Value::Str(s.clone())])?))
    }
}

/// The text a non-unicode regexp matches over: `s` with astral characters split into their two surrogate halves
/// (the pattern was compiled the same way); `s` itself when the regexp is unicode or there is nothing to split.
fn rx_subject(ro: &Obj, s: &JsStr) -> JsStr {
    let flags = regexp_flags(ro);
    if flags.contains('u') || flags.contains('v') || s.is_ascii_cached() {
        return s.clone();
    }
    match split_astral_pairs(s) {
        Some(t) => t.as_str().into(),
        None => s.clone(),
    }
}

/// The stored lone-surrogate char of UTF-16 unit `u` (0xD800..=0xDFFF).
fn stored_surrogate(u: u32) -> char {
    char::from_u32(0x10F800 + (u - 0xD800)).unwrap_or('\u{FFFD}')
}

/// `s` with every astral character below U+10F800 written as its two stored surrogate halves; `None` when it has none.
pub(crate) fn split_astral_pairs(s: &str) -> Option<String> {
    if !s.chars().any(|c| ('\u{10000}'..'\u{10F800}').contains(&c)) {
        return None;
    }
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if ('\u{10000}'..'\u{10F800}').contains(&c) {
            let v = c as u32 - 0x10000;
            out.push(stored_surrogate(0xD800 + (v >> 10)));
            out.push(stored_surrogate(0xDC00 + (v & 0x3FF)));
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// [`split_astral_pairs`] for a pattern source: group names (`(?<name>` and `\k<name>`) keep their characters whole.
pub(crate) fn split_astral_pattern(src: &str) -> Option<String> {
    if !src
        .chars()
        .any(|c| ('\u{10000}'..'\u{10F800}').contains(&c))
    {
        return None;
    }
    let cs: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() * 2);
    let mut in_name = false;
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if in_name {
            in_name = c != '>';
            out.push(c);
        } else if (c == '\\' && cs.get(i + 1) == Some(&'k') && cs.get(i + 2) == Some(&'<'))
            || (c == '('
                && cs.get(i + 1) == Some(&'?')
                && cs.get(i + 2) == Some(&'<')
                && !matches!(cs.get(i + 3), Some('=') | Some('!')))
        {
            out.extend(&cs[i..i + 3]);
            i += 3;
            in_name = true;
            continue;
        } else if ('\u{10000}'..'\u{10F800}').contains(&c) {
            let v = c as u32 - 0x10000;
            out.push(stored_surrogate(0xD800 + (v >> 10)));
            out.push(stored_surrogate(0xDC00 + (v & 0x3FF)));
        } else {
            if c == '\\' {
                // an escape keeps the next character with it (`\𠮷`)
                if let Some(&n) = cs.get(i + 1) {
                    if !('\u{10000}'..'\u{10F800}').contains(&n) {
                        out.push(c);
                        out.push(n);
                        i += 2;
                        continue;
                    }
                }
            }
            out.push(c);
        }
        i += 1;
    }
    Some(out)
}

/// The inverse of [`split_astral_pairs`]: an adjacent stored (high, low) pair below U+10F800 becomes one character.
pub(crate) fn join_astral_pairs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let cu = c as u32;
        if (0x10F800..0x10FC00).contains(&cu) {
            if let Some(&n) = it.peek() {
                let nu = n as u32;
                if (0x10FC00..0x110000).contains(&nu) {
                    let cp = 0x10000 + ((cu - 0x10F800) << 10) + (nu - 0x10FC00);
                    if cp < 0x10F800 {
                        if let Some(j) = char::from_u32(cp) {
                            out.push(j);
                            it.next();
                            continue;
                        }
                    }
                }
            }
        }
        out.push(c);
    }
    out
}

fn this_str(it: &mut Interp, this: &Value, name: &str) -> R<JsStr> {
    if matches!(this, Value::Undefined | Value::Null) {
        return it.throw_error(
            "TypeError",
            &format!("String.prototype.{name} called on null or undefined"),
        );
    }
    it.tostr(this)
}

/// ECMAScript WhiteSpace and LineTerminator (Rust's `char::is_whitespace` has U+0085 but lacks U+FEFF).
fn js_ws(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// ToIntegerOrInfinity of a position argument, clamped to `0..=len` (`undefined` gives `default`).
fn position_arg(it: &mut Interp, v: &Value, default: usize, len: usize) -> R<usize> {
    if matches!(v, Value::Undefined) {
        return Ok(default);
    }
    let n = it.tonum(v)?;
    Ok(if n.is_nan() {
        0
    } else {
        n.clamp(0.0, len as f64) as usize
    })
}

/// thisStringValue, for `toString` / `valueOf`: only a String value passes (wrappers arrive unwrapped).
fn this_string_value(it: &mut Interp, this: &Value, name: &str) -> R<JsStr> {
    match this {
        Value::Str(s) => Ok(s.clone()),
        _ => it.throw_error(
            "TypeError",
            &format!("String.prototype.{name} requires that 'this' be a String"),
        ),
    }
}

/// The own `flags` slot of a RegExp instance, in canonical order ("" if absent). Readers test single
/// flags on it, so the flag getters on `RegExp.prototype` and the exec core agree.
pub(crate) fn regexp_flags(o: &Obj) -> JsStr {
    match find_own(o, "@@flags") {
        Some((Slot::Data(Value::Str(f)), _)) => f,
        _ => "".into(),
    }
}

/// `RegExp.prototype.source` form (V8's EscapeRegExpSource): `/` outside a class and line terminators escaped.
fn escape_regexp_source(source: &str) -> String {
    if source.is_empty() {
        return "(?:)".into();
    }
    let mut out = String::with_capacity(source.len());
    let mut in_class = false;
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') => out.push_str("\\n"),
                Some('\r') => out.push_str("\\r"),
                Some('\u{2028}') => out.push_str("\\u2028"),
                Some('\u{2029}') => out.push_str("\\u2029"),
                Some(n) => {
                    out.push('\\');
                    out.push(n);
                }
                None => out.push('\\'),
            },
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            '/' if !in_class => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

/// The `flags` string in Node's canonical order (`dgimsuvy`); unknown letters are dropped.
fn canonical_flags(flags: &str) -> String {
    "dgimsuvy".chars().filter(|c| flags.contains(*c)).collect()
}

/// Store the per-instance slots that host marshalling reads (`source`, `flags`, `lastIndex`).
fn put_regexp_slots(o: &Obj, source: &str, flags: &str) {
    put_hidden(o, "@@source", Value::str(&escape_regexp_source(source)));
    put_hidden(o, "@@flags", Value::str(&canonical_flags(flags)));
    // an own data property: writable, not enumerable, not configurable
    put_with(o, "lastIndex", Value::Number(0.0), true, false, false);
}

/// `anonymous(params) {body}` for the `Function` constructor family: the last argument is the body,
/// the others join with `,` into the parameter list (Function / GeneratorFunction / AsyncFunction).
pub(crate) fn dynamic_function_source(it: &mut Interp, args: &[Value]) -> R<String> {
    // each argument is converted in order (parameters first, the body last); an abrupt ToString propagates
    let Some((b, p)) = args.split_last() else {
        return Ok("anonymous(\n) {\n\n}".into());
    };
    let mut params = Vec::with_capacity(p.len());
    for v in p {
        params.push(it.try_to_str(v)?.to_string());
    }
    let body = it.try_to_str(b)?;
    Ok(format!("anonymous({}\n) {{\n{body}\n}}", params.join(",")))
}

/// `(max group nesting, capture group count)` of regex `src`. Escapes and character classes are skipped.
fn regex_shape(src: &str) -> (usize, usize) {
    let b = src.as_bytes();
    let (mut depth, mut max, mut caps, mut class, mut i) = (0usize, 0usize, 0usize, false, 0usize);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'[' => class = true,
            b']' => class = false,
            b'(' if !class => {
                let named = b.get(i + 1) == Some(&b'?')
                    && b.get(i + 2) == Some(&b'<')
                    && !matches!(b.get(i + 3), Some(b'=' | b'!'));
                if b.get(i + 1) != Some(&b'?') || named {
                    caps += 1;
                }
                depth += 1;
                max = max.max(depth);
            }
            b')' if !class => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    (max, caps)
}

impl Interp {
    /// Compile through the realm's cache; the caller stores the result in a RegExp object.
    pub(crate) fn compile_regex(&mut self, source: &str, flags: &str) -> R<Rc<regress::Regex>> {
        if !thaw_parser::early::valid_regex_flags(flags) {
            return self.throw_error(
                "SyntaxError",
                &format!("Invalid flags supplied to RegExp constructor '{flags}'"),
            );
        }
        let engine_flags: String = flags.chars().filter(|c| "imsuv".contains(*c)).collect();
        let key = (source.to_string(), engine_flags.clone());
        match self.regex_cache.get(&key) {
            Some(re) => Ok(re.clone()),
            None => {
                // Node's order: too many capture groups first, then a nesting the parser cannot recurse into
                let (nest, captures) = regex_shape(source);
                if captures > 65_535 {
                    return self.throw_error(
                        "SyntaxError",
                        &format!("Invalid regular expression: /{source}/: Too many captures"),
                    );
                }
                if nest > MAX_NEST {
                    return self.throw_error("RangeError", STACK_OVERFLOW);
                }
                // without `u`/`v` an astral literal in the pattern is two UTF-16 units (matched against the split text)
                let split_source = if engine_flags.contains('u') || engine_flags.contains('v') {
                    None
                } else {
                    split_astral_pattern(source)
                };
                let traced = crate::mem_trace::startup_trace_on().then(std::time::Instant::now);
                let compiled = regress::Regex::with_flags(
                    split_source.as_deref().unwrap_or(source),
                    engine_flags.as_str(),
                );
                if let Some(t) = traced {
                    crate::mem_trace::startup_acc("regex compile", t.elapsed());
                }
                let compiled = match compiled {
                    Ok(mut r) => {
                        // property escapes must see lone surrogates as themselves (UTF-16 variant)
                        if (engine_flags.contains('u') || engine_flags.contains('v'))
                            && (source.contains("\\p") || source.contains("\\P"))
                        {
                            if let Ok(w) =
                                regress::Regex::with_flags_wide(source, engine_flags.as_str())
                            {
                                r.set_wide(w);
                            }
                        }
                        Rc::new(r)
                    }
                    Err(e) => {
                        return self.throw_error(
                            "SyntaxError",
                            &format!(
                                "Invalid regular expression: /{source}/: {}",
                                match e.to_string().as_str() {
                                    "Unbalanced bracket" =>
                                        "Unterminated character class".to_string(),
                                    other => other.to_string(),
                                }
                            ),
                        )
                    }
                };
                self.regex_cache.insert(key, compiled.clone());
                Ok(compiled)
            }
        }
    }

    pub(crate) fn new_regexp(&mut self, source: &str, flags: &str) -> R<Value> {
        let re = self.compile_regex(source, flags)?;
        let o = new_obj(Some(self.regexp_proto.clone()), Kind::RegExp(re));
        if self.is_vm {
            o.realm_tag.set(crate::vm::tag_of(self.realm_id));
        }
        put_regexp_slots(&o, source, flags);
        Ok(Value::Object(o))
    }

    pub(crate) fn date_target(&self, v: &Value) -> bool {
        matches!(v, Value::Object(o) if find_own(o, "__time").is_some())
    }

    pub(crate) fn date_time(&mut self, v: &Value) -> R<f64> {
        match v {
            Value::Object(o) => match find_own(o, "__time") {
                Some((Slot::Data(Value::Number(t)), _)) => Ok(t),
                _ => self.throw_error("TypeError", "this is not a Date object."),
            },
            _ => self.throw_error("TypeError", "this is not a Date object."),
        }
    }

    fn regexp_of(&self, v: &Value) -> Option<(Obj, Rc<regress::Regex>)> {
        if let Value::Object(o) = v {
            if let Kind::RegExp(r) = &*o.kind.borrow() {
                return Some((o.clone(), r.clone()));
            }
        }
        None
    }

    /// `Set(R, "lastIndex", n, true)`: a read-only `lastIndex` throws.
    fn set_last_index(&mut self, o: &Obj, n: f64) -> R<()> {
        let writable = o
            .position("lastIndex")
            .is_none_or(|i| o.raw_props.borrow()[i].writable);
        if !writable {
            return self.throw_error(
                "TypeError",
                "Cannot assign to read only property 'lastIndex' of object '[object RegExp]'",
            );
        }
        put_hidden(o, "lastIndex", Value::Number(n));
        Ok(())
    }

    /// One `exec`: returns the match array (with `index`/`input`) and updates `lastIndex`.
    fn regexp_exec(&mut self, re_obj: &Obj, re: &regress::Regex, s: &JsStr) -> R<Value> {
        // without `u`/`v` the pattern sees UTF-16 units: an astral character is matched as its two surrogate halves,
        // so the text is matched in its split form (each half a stored lone-surrogate char) and results are re-joined
        let flags = regexp_flags(re_obj);
        if !flags.contains('u') && !flags.contains('v') && !s.is_ascii_cached() {
            if let Some(split) = split_astral_pairs(s) {
                let split: JsStr = split.as_str().into();
                return self.regexp_exec_in(re_obj, re, &split, Some(s));
            }
        }
        self.regexp_exec_in(re_obj, re, s, None)
    }

    /// `regexp_exec` over `s`; `orig` is the unsplit text (`input`) when `s` is its pair-split form.
    fn regexp_exec_in(
        &mut self,
        re_obj: &Obj,
        re: &regress::Regex,
        s: &JsStr,
        orig: Option<&JsStr>,
    ) -> R<Value> {
        let join = |x: &str| -> Value {
            if orig.is_some() {
                Value::str(&join_astral_pairs(x))
            } else {
                Value::str(x)
            }
        };
        let flags = regexp_flags(re_obj);
        let (global, sticky) = (flags.contains('g'), flags.contains('y'));
        // RegExpBuiltinExec always reads lastIndex (ToLength, which can run user code), but only g/y use it
        let last = {
            let v = self.get(&Value::Object(re_obj.clone()), "lastIndex")?;
            let n = self.tonum(&v)?;
            let n = if n.is_nan() {
                0.0
            } else {
                n.trunc().clamp(0.0, 9007199254740991.0)
            };
            if global || sticky {
                n as usize
            } else {
                0
            }
        };
        let ascii = s.is_ascii_cached();
        if last > str_len_with(s, ascii) {
            if global || sticky {
                self.set_last_index(re_obj, 0.0)?;
            }
            return Ok(Value::Null);
        }
        let start = unit_to_byte_with(s, ascii, last);
        let found = find_first(re, s, start).filter(|m| !sticky || m.start() == start);
        let Some(m) = found else {
            if global || sticky {
                self.set_last_index(re_obj, 0.0)?;
            }
            return Ok(Value::Null);
        };
        self.record_match(s, &m);
        if global || sticky {
            self.set_last_index(re_obj, byte_to_unit_with(s, ascii, m.end()) as f64)?;
        }
        let mut items = vec![join(&s[m.range()])];
        for g in m.groups().skip(1) {
            items.push(g.map_or(Value::Undefined, |r| join(&s[r])));
        }
        let arr = self.array(items);
        if let Value::Object(ao) = &arr {
            put(
                ao,
                "index",
                Value::Number(byte_to_unit_with(s, ascii, m.start()) as f64),
            );
            put(ao, "input", Value::Str(orig.unwrap_or(s).clone()));
            let named: Vec<(String, Option<std::ops::Range<usize>>)> =
                m.named_groups().map(|(n, r)| (n.to_string(), r)).collect();
            if named.is_empty() {
                put(ao, "groups", Value::Undefined);
            } else {
                // the groups object has a null prototype
                let g = new_obj(None, Kind::Plain);
                for (n, r) in &named {
                    put(&g, n, r.clone().map_or(Value::Undefined, |r| join(&s[r])));
                }
                put(ao, "groups", Value::Object(g));
            }
            // the `d` flag: `indices` holds [start, end] in UTF-16 units per group, and the same split by group name
            if flags.contains('d') {
                let pair = |it: &mut Interp, r: Option<std::ops::Range<usize>>| match r {
                    Some(r) => it.array(vec![
                        Value::Number(byte_to_unit_with(s, ascii, r.start) as f64),
                        Value::Number(byte_to_unit_with(s, ascii, r.end) as f64),
                    ]),
                    None => Value::Undefined,
                };
                let all: Vec<_> = m.groups().collect();
                let items: Vec<Value> = all.into_iter().map(|r| pair(self, r)).collect();
                let indices = self.array(items);
                if let Value::Object(io) = &indices {
                    if named.is_empty() {
                        put(io, "groups", Value::Undefined);
                    } else {
                        let g = new_obj(None, Kind::Plain);
                        for (n, r) in named {
                            let v = pair(self, r);
                            put(&g, &n, v);
                        }
                        put(io, "groups", Value::Object(g));
                    }
                }
                put(ao, "indices", indices);
            }
        }
        Ok(arr)
    }

    /// All matches of a (global) regexp over `s` as match arrays.
    fn regexp_all(&mut self, re_obj: &Obj, re: &regress::Regex, s: &JsStr) -> R<Vec<Value>> {
        put_hidden(re_obj, "lastIndex", Value::Number(0.0));
        let mut out = Vec::new();
        loop {
            let m = self.regexp_exec(re_obj, re, s)?;
            let Value::Object(mo) = &m else { break };
            // advance past empty matches
            let matched = self.get(&m, "0")?;
            if matches!(&matched, Value::Str(x) if x.is_empty()) {
                let li = self.get(&Value::Object(re_obj.clone()), "lastIndex")?;
                let li = self.num(&li);
                put_hidden(re_obj, "lastIndex", Value::Number(li + 1.0));
            }
            let _ = mo;
            out.push(m);
        }
        Ok(out)
    }

    fn expand_replacement(
        &mut self,
        template: &str,
        m: &[Value],
        named: &Value,
        index: usize,
        input: &str,
    ) -> String {
        let mut out = String::new();
        let chars: Vec<char> = template.chars().collect();
        let matched = m
            .first()
            .map(|v| self.to_str(v))
            .unwrap_or_else(|| "".into());
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '$' && i + 1 < chars.len() {
                let c = chars[i + 1];
                match c {
                    '$' => {
                        out.push('$');
                        i += 2;
                        continue;
                    }
                    '&' => {
                        out.push_str(&matched);
                        i += 2;
                        continue;
                    }
                    '`' => {
                        out.push_str(&str_slice(input, 0, index.min(str_len(input))));
                        i += 2;
                        continue;
                    }
                    '\'' => {
                        let len = str_len(input);
                        let end = (index + str_len(&matched)).min(len);
                        out.push_str(&str_slice(input, end, len));
                        i += 2;
                        continue;
                    }
                    '<' if !matches!(named, Value::Undefined) => {
                        if let Some(end) = chars[i + 2..].iter().position(|c| *c == '>') {
                            let name: String = chars[i + 2..i + 2 + end].iter().collect();
                            if let Ok(v) = self.get(named, &name) {
                                if !matches!(v, Value::Undefined) {
                                    out.push_str(&self.to_str(&v));
                                }
                            }
                            i += end + 3;
                            continue;
                        }
                    }
                    d if d.is_ascii_digit() => {
                        let mut n = d.to_digit(10).unwrap() as usize;
                        let mut used = 2;
                        if let Some(d2) = chars.get(i + 2).and_then(|c| c.to_digit(10)) {
                            if n * 10 + (d2 as usize) < m.len() {
                                n = n * 10 + d2 as usize;
                                used = 3;
                            }
                        }
                        if n >= 1 && n < m.len() {
                            if !matches!(m[n], Value::Undefined) {
                                out.push_str(&self.to_str(&m[n].clone()));
                            }
                            i += used;
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }

    fn string_replace(&mut self, this: &Value, args: &[Value], all: bool) -> R<Value> {
        let s = this_str(self, this, if all { "replaceAll" } else { "replace" })?;
        let pattern = arg(args, 0);
        let repl = arg(args, 1);
        // (char index, match-array-like values) of the matches to replace
        let mut matches: Vec<(usize, Vec<Value>, Value)> = Vec::new();
        // ToString(replaceValue) runs before the matching; a callable replacement is not converted
        let mut repl_text = None;
        if let Some((ro, re)) = self.regexp_of(&pattern) {
            let global = regexp_flags(&ro).contains('g');
            if all && !global {
                return self.throw_error(
                    "TypeError",
                    "String.prototype.replaceAll called with a non-global RegExp argument",
                );
            }
            if !repl.is_callable() {
                repl_text = Some(self.tostr(&repl)?);
            }
            let found = if global {
                self.regexp_all(&ro, &re, &s)?
            } else {
                match self.regexp_exec(&ro, &re, &s)? {
                    Value::Null => vec![],
                    m => vec![m],
                }
            };
            for m in found {
                let idx = self.get(&m, "index")?;
                let idx = self.num(&idx) as usize;
                let Value::Object(mo) = &m else { continue };
                let items = match &*mo.kind.borrow() {
                    Kind::Array(v) => v.clone(),
                    _ => vec![],
                };
                let groups = self.get(&m, "groups")?;
                matches.push((idx, items, groups));
            }
        } else {
            let needle = self.tostr(&pattern)?;
            if !repl.is_callable() {
                repl_text = Some(self.tostr(&repl)?);
            }
            if needle.is_empty() {
                // an empty needle matches at every UTF-16 unit boundary (between the halves of a
                // surrogate pair too); stepping by bytes would split a multi-byte char
                let last = if all { str_len(&s) } else { 0 };
                matches
                    .extend((0..=last).map(|u| (u, vec![Value::str(&needle)], Value::Undefined)));
            } else {
                let mut from = 0;
                while let Some(pos) = s[from..].find(&*needle) {
                    let b = from + pos;
                    matches.push((
                        byte_to_unit(&s, b),
                        vec![Value::str(&needle)],
                        Value::Undefined,
                    ));
                    if !all {
                        break;
                    }
                    from = b + needle.len();
                }
            }
        }
        // match indices are UTF-16 units, so slice the subject by units too
        let units = str_units(&s);
        let mut out = String::new();
        let mut pos = 0usize;
        for (idx, groups, named) in matches {
            if idx < pos {
                continue;
            }
            out.push_str(&units_str(&units[pos..idx]));
            let matched_len =
                groups
                    .first()
                    .map_or(0, |v| if let Value::Str(x) = v { str_len(x) } else { 0 });
            let text = if repl.is_callable() {
                let mut call_args = groups.clone();
                call_args.push(Value::Number(idx as f64));
                call_args.push(Value::Str(s.clone()));
                if !matches!(named, Value::Undefined) {
                    call_args.push(named.clone());
                }
                let r = self.call(&repl, &Value::Undefined, &call_args)?;
                self.tostr(&r)?.to_string()
            } else {
                self.expand_replacement(
                    repl_text.as_deref().unwrap_or(""),
                    &groups,
                    &named,
                    idx,
                    &s,
                )
            };
            out.push_str(&text);
            pos = idx + matched_len;
        }
        out.push_str(&units_str(&units[pos.min(units.len())..]));
        Ok(Value::Str(out.into()))
    }

    /// `Object.defineProperty`: a refused definition throws.
    /// The string keys `Object.values/entries` examine: a Proxy's `ownKeys` result as is (each key's descriptor is
    /// then fetched in turn, interleaved with its `get`), otherwise the object's own keys.
    fn enumerable_own_candidates(&mut self, t: &Value) -> R<Vec<Rc<str>>> {
        if let Value::Object(o) = t {
            if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                let keys = self.proxy_own_keys(o, false)?.unwrap_or_default();
                return Ok(keys
                    .into_iter()
                    .filter_map(|k| match k {
                        Value::Str(s) => Some(s.into_rc()),
                        _ => None,
                    })
                    .collect());
            }
        }
        self.own_keys_checked(t)
    }

    fn define_property(&mut self, target: &Value, key: &str, desc: &Value) -> R<()> {
        let Value::Object(o) = target else {
            return self.throw_error("TypeError", "Object.defineProperty called on non-object");
        };
        if crate::typed::typed_own_key(o, key) == Some(false) {
            return self.throw_error("TypeError", "Invalid typed array index");
        }
        if self.try_define(o, key, desc)? {
            return Ok(());
        }
        if (o.ext.get() != 0 || o.frozen.get() || o.len_ro.get())
            && o.position(key).is_none()
            && !own_array_elem(o, key)
        {
            return self.throw_error(
                "TypeError",
                &format!("Cannot define property {key}, object is not extensible"),
            );
        }
        self.throw_error("TypeError", &format!("Cannot redefine property: {key}"))
    }

    /// `ToPropertyDescriptor` (ECMA-262 6.2.6.5): fields are read in spec order, and a non-object
    /// descriptor, a `get`/`set` that is neither callable nor undefined, or accessor fields mixed with
    /// `value`/`writable` throw a TypeError. Every define path calls this once before it applies anything.
    pub(crate) fn prop_desc_of(&mut self, desc: &Value) -> R<PropDesc> {
        let is_sym =
            matches!(desc, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Symbol { .. }));
        let Value::Object(d) = desc else {
            let shown = self.to_str(desc);
            return self.throw_error(
                "TypeError",
                &format!("Property description must be an object: {shown}"),
            );
        };
        if is_sym {
            return self.throw_error(
                "TypeError",
                "Property description must be an object: Symbol()",
            );
        }
        let has = |it: &mut Interp, k: &str| -> R<Option<Value>> {
            if it.has_property(desc, k)? {
                return Ok(Some(it.get(desc, k)?));
            }
            Ok(None)
        };
        let enumerable = has(self, "enumerable")?;
        let configurable = has(self, "configurable")?;
        let value = has(self, "value")?;
        let writable = has(self, "writable")?;
        let get = has(self, "get")?;
        let set = has(self, "set")?;
        for (what, f) in [("Getter", &get), ("Setter", &set)] {
            if let Some(f) = f
                .as_ref()
                .filter(|f| !f.is_callable() && !matches!(f, Value::Undefined))
            {
                let shown = self.to_str(f);
                return self
                    .throw_error("TypeError", &format!("{what} must be a function: {shown}"));
            }
        }
        if (get.is_some() || set.is_some()) && (value.is_some() || writable.is_some()) {
            let label = v8_label(self, d)?;
            return self.throw_error(
                "TypeError",
                &format!("Invalid property descriptor. Cannot both specify accessors and a value or writable attribute, {label}"),
            );
        }
        Ok(PropDesc {
            value,
            writable,
            enumerable,
            configurable,
            get,
            set,
        })
    }

    /// `[[DefineOwnProperty]]` with `ValidateAndApplyPropertyDescriptor`: `Ok(false)` refuses the
    /// descriptor and applies nothing. `Reflect.defineProperty` returns this directly.
    pub(crate) fn try_define(&mut self, o: &Obj, key: &str, desc: &Value) -> R<bool> {
        // a vm context's realm global is backed by its sandbox: the property lives on the sandbox object
        if let Some(sb) = crate::vm::sandbox_of(o) {
            return self.try_define(&sb, key, desc);
        }
        let mut d = self.prop_desc_of(desc)?;
        // a mapped arguments index: `{writable: false}` alone freezes the parameter's current value, and a successful
        // define writes the parameter or cuts the alias
        let mapped = o.args_is_mapped(key);
        if mapped
            && d.get.is_none()
            && d.set.is_none()
            && d.value.is_none()
            && matches!(&d.writable, Some(w) if !w.truthy())
        {
            d.value = o.args_param_value(key);
        }
        let accessor = d.get.is_some() || d.set.is_some();
        let read_only = matches!(&d.writable, Some(w) if !w.truthy());
        let new_value = d.value.clone();
        let ok = self.try_define_pd(o, key, d)?;
        if ok && mapped {
            if accessor {
                o.args_unmap(key);
            } else {
                if let Some(v) = new_value {
                    o.args_write(key, &v);
                }
                if read_only {
                    o.args_unmap(key);
                }
            }
        }
        Ok(ok)
    }

    fn try_define_pd(&mut self, o: &Obj, key: &str, d: PropDesc) -> R<bool> {
        // a typed array's element takes only a plain data descriptor (no accessor, no false attribute)
        if let Some(valid) = crate::typed::typed_own_key(o, key) {
            let refused = |x: &Option<Value>| x.as_ref().is_some_and(|v| !v.truthy());
            // an immutable buffer's element is fixed: only a descriptor equal to the current one is accepted
            let frozen =
                matches!(&*o.kind.borrow(), Kind::Typed(t) if crate::typed::is_immutable(&t.data));
            if frozen && valid {
                let cur = match &*o.kind.borrow() {
                    Kind::Typed(t) => match t.key(key) {
                        TypedKey::Index(i) => t.get_value(i),
                        _ => None,
                    },
                    _ => None,
                };
                let truthy_not = |x: &Option<Value>| x.as_ref().is_some_and(|v| v.truthy());
                let same = match (&d.value, &cur) {
                    (None, _) => true,
                    (Some(a), Some(b)) => same_value(a, b),
                    _ => false,
                };
                return Ok(same
                    && d.get.is_none()
                    && d.set.is_none()
                    && !truthy_not(&d.writable)
                    && !truthy_not(&d.configurable)
                    && !refused(&d.enumerable));
            }
            if !valid
                || d.get.is_some()
                || d.set.is_some()
                || refused(&d.writable)
                || refused(&d.enumerable)
                || refused(&d.configurable)
            {
                return Ok(false);
            }
            if let Some(v) = d.value {
                self.set(&Value::Object(o.clone()), key, v)?;
            }
            return Ok(true);
        }
        let frozen = o.frozen.get();
        // ArraySetLength coerces `Desc.value` first (ToUint32, then ToNumber: two conversions), so a bad length is a
        // RangeError before any attribute check refuses the definition
        let mut coerced_len = None;
        if key == "length" && matches!(&*o.kind.borrow(), Kind::Array(_)) {
            if let Some(v) = d.value.clone() {
                self.tonum(&v)?;
                let n = self.tonum(&v)?;
                if n.fract() != 0.0 || !(0.0..=4294967295.0).contains(&n) {
                    return self.throw_error("RangeError", "Invalid array length");
                }
                coerced_len = Some(n);
            }
        }
        // a String object's indices and `length` are fixed (non-writable, non-configurable) data properties
        let string_own = match &*o.kind.borrow() {
            Kind::Wrapper(Value::Str(st)) if key == "length" => {
                Some((Value::Number(st.len16() as f64), false))
            }
            Kind::Wrapper(Value::Str(st)) => array_index(key)
                .and_then(|i| st.unit_at(i))
                .map(|u| (Value::Str(units_str(&[u]).into()), true)),
            _ => None,
        };
        // (String.prototype keeps real own slots for these, which the builtin table pass fills in)
        if let (Some((v, enumerable)), false) = (string_own, Rc::ptr_eq(o, &self.string_proto)) {
            let cur = Prop {
                key: key.into(),
                slot: Slot::Data(v),
                enumerable,
                writable: false,
                configurable: false,
            };
            return Ok(redefine_allowed(&cur, &d));
        }
        // array elements and `length` have no Prop: their attributes derive from the object flags
        let arr_current = match &*o.kind.borrow() {
            Kind::Array(items) if key == "length" => Some(Prop {
                key: key.into(),
                slot: Slot::Data(Value::Number(array_length(o, items.len()))),
                enumerable: false,
                writable: o.len_writable(),
                configurable: false,
            }),
            Kind::Array(items) => array_index(key).and_then(|i| {
                array_entry(o, items, i)
                    .map(|e| Prop {
                        key: key.into(),
                        slot: e.slot,
                        enumerable: e.enumerable,
                        writable: e.writable,
                        configurable: e.configurable,
                    })
                    .or_else(|| {
                        array_elem(o, items, i).map(|v| Prop {
                            key: key.into(),
                            slot: Slot::Data(v),
                            enumerable: true,
                            writable: !frozen,
                            configurable: !(frozen || o.ext.get() == 2),
                        })
                    })
            }),
            _ => None,
        };
        // a new index of an array is an element whatever the descriptor (an accessor has no `value`)
        let is_array_elem = arr_current.is_some()
            || (matches!(&*o.kind.borrow(), Kind::Array(_)) && array_index(key).is_some());
        // a read-only `length` also refuses new elements past it
        let len_blocks = o.len_ro.get()
            && matches!(&*o.kind.borrow(), Kind::Array(items) if array_index(key).is_some_and(|i| i as f64 >= array_length(o, items.len())));
        o.force_key(key);
        // A closure's synthesized `name`/`length` is an existing configurable own property: make it real
        // first, or a nonextensible closure refuses to redefine it as if it were a new key.
        if o.position(key).is_none() {
            if let Some(v) = synth_fn_own(o, key) {
                let legacy = is_legacy_fn_key(o, key);
                let mut props = o.raw_props.borrow_mut();
                crate::push_prop(
                    o,
                    &mut props,
                    Prop {
                        key: key.into(),
                        slot: Slot::Data(v),
                        enumerable: false,
                        writable: false,
                        configurable: !legacy,
                    },
                );
            }
        }
        let current = if is_array_elem {
            arr_current
        } else {
            o.position(key).map(|i| o.raw_props.borrow()[i].clone())
        };
        match &current {
            Some(cur) if !cur.configurable && !redefine_allowed(cur, &d) => return Ok(false),
            None if o.ext.get() != 0 || frozen || len_blocks => return Ok(false),
            _ => {}
        }
        if is_array_elem && key != "length" {
            if let Some(i) = array_index(key) {
                define_array_elem(o, i, &d, current.as_ref());
                return Ok(true);
            }
        }
        if is_array_elem {
            if let Some(v) = d.value {
                if key == "length" {
                    // ArraySetLength: ToUint32(v) must equal ToNumber(v); a truncation stopped by a
                    // non-configurable element shortens as far as it can and then refuses
                    let n = match coerced_len {
                        Some(n) => n,
                        None => self.tonum(&v)?,
                    };
                    if n.fract() != 0.0 || !(0.0..=4294967295.0).contains(&n) {
                        return self.throw_error("RangeError", "Invalid array length");
                    }
                    let cur_len = match &*o.kind.borrow() {
                        Kind::Array(items) => array_length(o, items.len()),
                        _ => n,
                    };
                    if n != cur_len {
                        self.set(&Value::Object(o.clone()), key, Value::Number(n))?;
                        let now = match &*o.kind.borrow() {
                            Kind::Array(items) => array_length(o, items.len()),
                            _ => n,
                        };
                        if now != n {
                            if d.writable.as_ref().is_some_and(|w| !w.truthy()) {
                                o.len_ro.set(true);
                            }
                            return Ok(false);
                        }
                    }
                } else {
                    self.set(&Value::Object(o.clone()), key, v)?;
                }
            }
            // the value applies before the flag: `{value: 1, writable: false}` truncates, then freezes
            if key == "length" && d.writable.as_ref().is_some_and(|w| !w.truthy()) {
                o.len_ro.set(true);
            }
            return Ok(true);
        }
        // globals are scope bindings: a defined data property must be visible as an identifier
        // a data descriptor without a value creates the property as `undefined`
        let new_global_value = (d.value.is_none() && d.get.is_none() && d.set.is_none())
            .then(|| !self.global.vars.borrow().contains_key(key))
            .filter(|new| *new && matches!(&*o.kind.borrow(), Kind::Global))
            .map(|_| Value::Undefined);
        if let (Kind::Global, Some(v)) = (
            &*o.kind.borrow(),
            d.value.as_ref().or(new_global_value.as_ref()),
        ) {
            // a new configurable property (or one already deletable) stays removable by `delete`
            let deletable = d.configurable.as_ref().is_some_and(Value::truthy)
                && self
                    .global
                    .vars
                    .borrow()
                    .get(key)
                    .is_none_or(|b| matches!(b.origin, Origin::Defined));
            // the descriptor's flags, defaulting to the existing property's (false for a new one)
            let had = self.global_prop(key);
            let flag = |f: &Option<Value>, old: Option<bool>| {
                f.as_ref().map_or(old.unwrap_or(false), Value::truthy)
            };
            let enumerable = flag(&d.enumerable, had.as_ref().map(|p| p.enumerable));
            let configurable = flag(&d.configurable, had.as_ref().map(|p| p.configurable));
            let writable = flag(&d.writable, had.as_ref().map(|p| p.writable));
            self.global.declare(key, v.clone(), writable);
            // a data descriptor ends a Node accessor global's accessor form (`node_accessor`).
            // ponytail: only a descriptor with a value redefines; a writable-only one keeps the accessor form.
            self.global.set_redefined(key);
            if enumerable || !configurable {
                self.global
                    .set_origin(key, Origin::Attrs(enumerable, configurable));
            } else if deletable || had.is_none() || configurable {
                self.global.set_origin(key, Origin::Defined);
            }
            self.publish_global(key);
        }
        let existing = o.position(key);
        let flag = |v: &Option<Value>, default: bool| v.as_ref().map_or(default, |v| v.truthy());
        let mut props = o.raw_props.borrow_mut();
        let slot = if d.get.is_some() || d.set.is_some() {
            let (mut g, mut s) = match existing.map(|i| props[i].slot.clone()) {
                Some(Slot::Accessor { get, set }) => (get, set),
                _ => (None, None),
            };
            if let Some(v) = &d.get {
                g = v.is_callable().then(|| Box::new(v.clone()));
            }
            if let Some(v) = &d.set {
                s = v.is_callable().then(|| Box::new(v.clone()));
            }
            Slot::Accessor { get: g, set: s }
        } else {
            match (&d.value, existing.map(|i| props[i].slot.clone())) {
                (Some(v), _) => Slot::Data(v.clone()),
                // `{writable}` alone makes the descriptor a data one: an accessor converts to `undefined`
                (None, Some(Slot::Accessor { .. })) if d.writable.is_some() => {
                    Slot::Data(Value::Undefined)
                }
                (None, Some(old)) => old,
                (None, None) => Slot::Data(Value::Undefined),
            }
        };
        match existing {
            Some(i) => {
                let p = &mut props[i];
                p.slot = slot;
                p.enumerable = flag(&d.enumerable, p.enumerable);
                p.writable = flag(&d.writable, p.writable);
                p.configurable = flag(&d.configurable, p.configurable);
            }
            None => crate::push_prop(
                o,
                &mut props,
                Prop {
                    key: key.into(),
                    slot,
                    enumerable: flag(&d.enumerable, false),
                    writable: flag(&d.writable, false),
                    configurable: flag(&d.configurable, false),
                },
            ),
        }
        Ok(true)
    }

    fn range(&mut self, args: &[Value], len: usize) -> R<(usize, usize)> {
        let rel = |it: &mut Interp, v: Value, default: usize| -> R<usize> {
            Ok(match v {
                Value::Undefined => default,
                v => {
                    let n = it.tonum(&v)?;
                    let n = if n.is_nan() { 0.0 } else { n.trunc() };
                    if n < 0.0 {
                        (len as f64 + n).max(0.0) as usize
                    } else {
                        (n.min(len as f64)) as usize
                    }
                }
            })
        };
        let from = rel(self, arg(args, 0), 0)?;
        let to = rel(self, arg(args, 1), len)?;
        Ok((from, to.max(from)))
    }

    /// The guard for a builtin that still reads an array's dense slots directly (`array_items`, `items`).
    /// An array with a sparse tail would silently lose its elements past the dense slots, so it throws the
    /// stopgap RangeError instead until that builtin works on the generic (live Get/Has) path.
    /// ArraySpeciesCreate(original, length): `None` when the default `Array` applies (the caller builds its own
    /// array), else the object the species constructor made.
    pub(crate) fn array_species_create(
        &mut self,
        original: &Value,
        length: usize,
    ) -> R<Option<Value>> {
        match self.array_species_ctor(original)? {
            Some(c) => Ok(Some(self.construct_with(
                &c,
                &[Value::Number(length as f64)],
                &c,
            )?)),
            None => Ok(None),
        }
    }

    /// The constructor ArraySpeciesCreate would call (`None`: the default Array); runs the lookups only.
    pub(crate) fn array_species_ctor(&mut self, original: &Value) -> R<Option<Value>> {
        let is_array = {
            let v = self.proxy_unwrap(original, "IsArray")?;
            matches!(&v, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))
        };
        if !is_array {
            return Ok(None);
        }
        let mut c = self.get(original, "constructor")?;
        // another realm's own %Array% is not a species: a fresh array of this realm is made instead
        if let Value::Object(co) = &c {
            let (tag, own) = (
                crate::vm::function_realm(self, &c)?,
                if self.is_vm {
                    crate::vm::tag_of(self.realm_id)
                } else {
                    0
                },
            );
            if tag != own {
                if let Some(Value::Object(a)) = crate::vm::realm_global(self, tag, "Array") {
                    if Rc::ptr_eq(co, &a) {
                        return Ok(None);
                    }
                }
            }
        }
        let array_ctor = self.lookup(&self.global.clone(), "Array");
        if matches!((&c, &array_ctor), (Value::Object(a), Some(Value::Object(b))) if Rc::ptr_eq(a, b))
        {
            // the intrinsic Array: its @@species is the identity getter unless a script changed it
            let key = self.well_known_key("species");
            let sp = self.get(&c, &key)?;
            if matches!((&sp, &array_ctor), (Value::Object(a), Some(Value::Object(b))) if Rc::ptr_eq(a, b))
            {
                return Ok(None);
            }
            c = sp;
        } else if matches!(c, Value::Object(_)) && !is_symbol_object(&c) {
            let key = self.well_known_key("species");
            c = self.get(&c, &key)?;
            if matches!(c, Value::Null) {
                c = Value::Undefined;
            }
        }
        if matches!(c, Value::Undefined) {
            return Ok(None);
        }
        if !c.is_constructor() {
            return self.throw_error(
                "TypeError",
                "object.constructor[Symbol.species] is not a constructor",
            );
        }
        Ok(Some(c))
    }

    /// CreateDataPropertyOrThrow(object, index, value) on a species-made array.
    pub(crate) fn create_data_index(&mut self, target: &Value, i: usize, v: Value) -> R<()> {
        let Value::Object(o) = target else {
            return self.throw_error("TypeError", "Cannot add property to a non-object");
        };
        // appending to an extensible plain array (a species/custom-constructor result): no descriptor object per element
        if o.ext.get() == 0 && !o.frozen.get() && !o.len_ro.get() && !o.is_exotic() {
            if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                if items.len() == i {
                    items.push(v);
                    return Ok(());
                }
            }
        }
        let d = self.plain();
        put(&d, "value", v);
        put(&d, "writable", Value::Bool(true));
        put(&d, "enumerable", Value::Bool(true));
        put(&d, "configurable", Value::Bool(true));
        if !crate::reflect::define(self, o, &i.to_string(), &Value::Object(d))? {
            return self.throw_error(
                "TypeError",
                &format!("Cannot add property {i}, object is not extensible"),
            );
        }
        Ok(())
    }

    /// ToObject(this) for an `Array.prototype` method: null and undefined are a TypeError.
    pub(crate) fn array_this(&mut self, this: &Value, method: &str) -> R<()> {
        if matches!(this, Value::Undefined | Value::Null) {
            return self.throw_error(
                "TypeError",
                &format!("Array.prototype.{method} called on null or undefined"),
            );
        }
        Ok(())
    }

    pub(crate) fn sparse_unsupported(&mut self, v: &Value) -> R<()> {
        match v {
            Value::Object(o) if array_has_sparse_tail(o) => {
                self.throw_error("RangeError", "Invalid array length")
            }
            // ponytail: a side-table element (accessor or attribute) is not read by this builtin yet
            Value::Object(o) if array_has_elems(o) => self.throw_error(
                "TypeError",
                "array with accessor or non-default elements is not supported here",
            ),
            _ => Ok(()),
        }
    }

    /// Like [`Self::array_items`] but array holes stay `Value::Hole` (callers must not leak them).
    pub(crate) fn array_items_raw(&self, v: &Value) -> Vec<Value> {
        if let Value::Object(o) = v {
            if let Kind::Array(items) = &*o.kind.borrow() {
                return items.clone();
            }
        }
        self.array_items(v)
    }

    /// `array_items(v).len()` without copying a real array's elements.
    pub(crate) fn array_len(&self, v: &Value) -> usize {
        if let Value::Object(o) = v {
            if let Kind::Array(items) = &*o.kind.borrow() {
                return items.len();
            }
        }
        self.array_items(v).len()
    }

    pub(crate) fn array_items(&self, v: &Value) -> Vec<Value> {
        match v {
            Value::Object(o) => match &*o.kind.borrow() {
                Kind::Array(items) => items.iter().map(|v| unhole(Some(v))).collect(),
                // an array-like: `{ length: n, 0: ..., 1: ... }` (data properties only)
                Kind::Plain => match find_own(o, "length") {
                    Some((Slot::Data(Value::Number(n)), _)) if (0.0..1e7).contains(&n) => (0..n
                        as usize)
                        .map(|i| match find_own(o, &i.to_string()) {
                            Some((Slot::Data(x), _)) => x,
                            _ => Value::Undefined,
                        })
                        .collect(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            },
            Value::Str(s) => str_code_points(s)
                .into_iter()
                .map(|c| Value::Str(c.into()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// `util.format` for `console.log`: `%s %d %i %f %j %o %O %c %%` in a leading string, then the
    /// remaining arguments inspected and space separated.
    pub(crate) fn format_log(&mut self, args: &[Value]) -> String {
        let mut rest = args.iter();
        let mut out = String::new();
        if let (Some(Value::Str(f)), true) = (args.first(), args.len() > 1) {
            rest.next();
            let chars: Vec<char> = f.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                if chars[i] == '%' && i + 1 < chars.len() {
                    let spec = chars[i + 1];
                    if spec == '%' {
                        out.push('%');
                        i += 2;
                        continue;
                    }
                    if "sdifjoOc".contains(spec) {
                        let Some(v) = rest.next() else {
                            out.push('%');
                            out.push(spec);
                            i += 2;
                            continue;
                        };
                        match spec {
                            's' => match v {
                                Value::Str(s) => out.push_str(s),
                                Value::BigInt(b) => out.push_str(&format!("{b}n")),
                                Value::Number(n) => out.push_str(&format_number_text(*n)),
                                Value::Object(_) => out.push_str(&self.inspect(v, false)),
                                other => out.push_str(&self.to_str(other)),
                            },
                            'd' => match v {
                                Value::BigInt(b) => out.push_str(&format!("{b}n")),
                                Value::Object(_) => out.push_str("NaN"),
                                other => {
                                    let n = self.num(other);
                                    out.push_str(&format_number_text(n));
                                }
                            },
                            'i' => match v {
                                Value::BigInt(b) => out.push_str(&format!("{b}n")),
                                _ => {
                                    let n = self.num(v).trunc();
                                    out.push_str(&format_number_text(if n.is_finite() {
                                        n
                                    } else {
                                        f64::NAN
                                    }));
                                }
                            },
                            'f' => {
                                let n = string_to_number(&self.to_str(v));
                                out.push_str(&format_number_text(n));
                            }
                            'j' => {
                                let json = self
                                    .lookup(&self.global.clone(), "JSON")
                                    .unwrap_or(Value::Undefined);
                                let stringify =
                                    self.get(&json, "stringify").unwrap_or(Value::Undefined);
                                match self.call(&stringify, &json, std::slice::from_ref(v)) {
                                    Ok(Value::Str(s)) => out.push_str(&s),
                                    _ => out.push_str("undefined"),
                                }
                            }
                            'o' | 'O' => out.push_str(&self.inspect(v, false)),
                            _ => {}
                        }
                        i += 2;
                        continue;
                    }
                }
                out.push(chars[i]);
                i += 1;
            }
            for v in rest {
                out.push(' ');
                match v {
                    Value::Str(s) => out.push_str(s),
                    other => out.push_str(&self.inspect(other, false)),
                }
            }
            return out;
        }
        for (i, v) in args.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(&self.inspect(v, true));
        }
        out
    }

    pub(crate) fn install_builtins(&mut self) {
        let g = self.global.clone();
        let op = self.object_proto.clone();
        let fp = self.function_proto.clone();

        // ----- Math -----
        let math = self.plain();
        macro_rules! math1 {
            ($name:literal, $f:expr) => {
                self.set_native(&math, $name, |it, _, args| {
                    Ok(Value::Number($f(it.tonum_numeric(
                        args.first().unwrap_or(&Value::Undefined),
                    )?)))
                });
            };
        }
        math1!("floor", f64::floor);
        math1!("ceil", f64::ceil);
        math1!("abs", f64::abs);
        math1!("sqrt", f64::sqrt);
        math1!("cbrt", f64::cbrt);
        math1!("trunc", f64::trunc);
        math1!("sin", f64::sin);
        math1!("cos", f64::cos);
        math1!("tan", f64::tan);
        math1!("atan", f64::atan);
        math1!("asin", f64::asin);
        math1!("acos", f64::acos);
        math1!("exp", f64::exp);
        math1!("log", f64::ln);
        math1!("log2", f64::log2);
        math1!("log10", f64::log10);
        math1!("sinh", f64::sinh);
        math1!("cosh", f64::cosh);
        math1!("tanh", f64::tanh);
        math1!("asinh", f64::asinh);
        math1!("acosh", f64::acosh);
        math1!("atanh", f64::atanh);
        math1!("expm1", f64::exp_m1);
        math1!("log1p", f64::ln_1p);
        math1!("round", |x: f64| {
            if !x.is_finite() || x.fract() == 0.0 {
                return x;
            }
            // floor(x + 0.5) double-rounds near 0.5; -0 is kept for -0.5 <= x < 0
            let r = x.floor();
            let r = if x - r >= 0.5 { r + 1.0 } else { r };
            if r == 0.0 && x < 0.0 {
                -0.0
            } else {
                r
            }
        });
        math1!("sign", |x: f64| if x.is_nan() || x == 0.0 {
            x
        } else {
            x.signum()
        });
        self.set_native(&math, "pow", |it, _, args| {
            let (x, y) = (
                it.tonum_numeric(&arg(args, 0))?,
                it.tonum_numeric(&arg(args, 1))?,
            );
            // Number::exponentiate differs from powf for a NaN exponent, and for |x| = 1 with an infinite one
            Ok(Value::Number(if y.is_nan() {
                f64::NAN
            } else if y == 0.0 {
                1.0
            } else if x.abs() == 1.0 && y.is_infinite() {
                f64::NAN
            } else {
                x.powf(y)
            }))
        });
        self.set_native(&math, "hypot", |it, _, args| {
            let mut nums = Vec::with_capacity(args.len());
            for v in args {
                nums.push(it.tonum_numeric(v)?);
            }
            if nums.iter().any(|n| n.is_infinite()) {
                return Ok(Value::Number(f64::INFINITY));
            }
            if nums.iter().any(|n| n.is_nan()) {
                return Ok(Value::Number(f64::NAN));
            }
            let max = nums.iter().fold(0.0f64, |m, n| m.max(n.abs()));
            if max == 0.0 {
                return Ok(Value::Number(0.0));
            }
            let sum: f64 = nums.iter().map(|n| (n / max) * (n / max)).sum();
            Ok(Value::Number(sum.sqrt() * max))
        });
        self.set_native(&math, "atan2", |it, _, args| {
            Ok(Value::Number(
                it.num(&arg(args, 0)).atan2(it.num(&arg(args, 1))),
            ))
        });
        self.set_native(&math, "imul", |it, _, args| {
            Ok(Value::Number(
                to_int32(it.num(&arg(args, 0))).wrapping_mul(to_int32(it.num(&arg(args, 1))))
                    as f64,
            ))
        });
        self.set_native(&math, "random", |_, _, _| {
            use std::time::{SystemTime, UNIX_EPOCH};
            let n = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(1, |d| d.subsec_nanos()) as f64;
            Ok(Value::Number((n * 0.618_033_988_749_895).fract()))
        });
        // every argument is coerced (an abrupt ToNumber propagates), then NaN wins and +0 is above -0
        self.set_native(&math, "max", |it, _, args| {
            let mut m = f64::NEG_INFINITY;
            let mut nan = false;
            for v in args {
                let n = it.tonum_numeric(v)?;
                nan |= n.is_nan();
                if n > m || (n == 0.0 && m == 0.0 && !n.is_sign_negative()) {
                    m = n;
                }
            }
            Ok(Value::Number(if nan { f64::NAN } else { m }))
        });
        self.set_native(&math, "min", |it, _, args| {
            let mut m = f64::INFINITY;
            let mut nan = false;
            for v in args {
                let n = it.tonum_numeric(v)?;
                nan |= n.is_nan();
                if n < m || (n == 0.0 && m == 0.0 && n.is_sign_negative()) {
                    m = n;
                }
            }
            Ok(Value::Number(if nan { f64::NAN } else { m }))
        });
        put_with(
            &math,
            "PI",
            Value::Number(std::f64::consts::PI),
            false,
            false,
            false,
        );
        put_with(
            &math,
            "E",
            Value::Number(std::f64::consts::E),
            false,
            false,
            false,
        );
        g.declare("Math", Value::Object(math), true);

        // ----- Object -----
        let me: Rc<std::cell::RefCell<Option<Obj>>> = Rc::default();
        let object = self.native({
            let me = me.clone();
            move |it, _, args| {
                // a subclass or Reflect.construct(Object, args, other): OrdinaryCreateFromConstructor, arguments ignored
                if let (true, Some(Value::Object(nt))) = (it.rt.constructing, &it.rt.native_nt) {
                    if !me.borrow().as_ref().is_some_and(|m| Rc::ptr_eq(m, nt)) {
                        return Ok(Value::Object(it.plain()));
                    }
                }
                Ok(match arg(args, 0) {
                    v @ Value::Object(_) if !crate::is_symbol_object(&v) => v,
                    v @ (Value::Number(_)
                    | Value::Str(_)
                    | Value::Bool(_)
                    | Value::BigInt(_)
                    | Value::Object(_)) => Value::Object(it.box_primitive(v)),
                    _ => Value::Object(it.plain()),
                })
            }
        });
        if let Value::Object(o) = &object {
            *me.borrow_mut() = Some(o.clone());
            put_hidden(o, "prototype", Value::Object(op.clone()));
            put_hidden(&op, "constructor", object.clone());
            self.set_native(o, "keys", |it, _, args| {
                it.require_object_coercible(&arg(args, 0))?;
                let keys = it.own_keys_checked(&arg(args, 0))?;
                Ok(it.array(keys.into_iter().map(|k| Value::Str(k.into())).collect()))
            });
            self.set_native(o, "values", |it, _, args| {
                let t = arg(args, 0);
                it.require_object_coercible(&t)?;
                let mut out = Vec::new();
                let keys = it.enumerable_own_candidates(&t)?;
                for k in keys {
                    // a getter may have removed a later key or made it non-enumerable
                    if matches!(&t, Value::Object(_))
                        && !is_symbol_object(&t)
                        && !it.own_enumerable(&t, &Value::Str(k.clone().into()))?
                    {
                        continue;
                    }
                    out.push(it.get(&t, &k)?);
                }
                Ok(it.array(out))
            });
            self.set_native(o, "entries", |it, _, args| {
                let t = arg(args, 0);
                it.require_object_coercible(&t)?;
                let mut out = Vec::new();
                let keys = it.enumerable_own_candidates(&t)?;
                for k in keys {
                    if matches!(&t, Value::Object(_))
                        && !is_symbol_object(&t)
                        && !it.own_enumerable(&t, &Value::Str(k.clone().into()))?
                    {
                        continue;
                    }
                    let v = it.get(&t, &k)?;
                    out.push(it.array(vec![Value::Str(k.into()), v]));
                }
                Ok(it.array(out))
            });
            self.set_native(o, "assign", |it, _, args| {
                let target = arg(args, 0);
                it.require_object_coercible(&target)?;
                for src in args.iter().skip(1) {
                    let keys = it
                        .own_keys(src)
                        .into_iter()
                        .chain(it.own_enumerable_symbol_keys(src));
                    for k in keys {
                        let v = it.get(src, &k)?;
                        it.set(&target, &k, v)?;
                    }
                }
                Ok(target)
            });
            self.set_native(o, "create", |it, _, args| {
                let proto = match arg(args, 0) {
                    Value::Object(p) => Some(p),
                    Value::Null => None,
                    other => {
                        let shown = it.to_str(&other);
                        return it.throw_error(
                            "TypeError",
                            &format!("Object prototype may only be an Object or null: {shown}"),
                        );
                    }
                };
                let obj = Value::Object(new_obj(proto, Kind::Plain));
                if !matches!(arg(args, 1), Value::Undefined) {
                    it.define_properties(&obj, &arg(args, 1))?;
                }
                Ok(obj)
            });
            self.set_native(o, "defineProperty", |it, _, args| {
                it.define_through_proxy(&arg(args, 0), &arg(args, 1), &arg(args, 2))?;
                Ok(arg(args, 0))
            });
            self.set_native(o, "defineProperties", |it, _, args| {
                if !matches!(arg(args, 0), Value::Object(_)) {
                    return it
                        .throw_error("TypeError", "Object.defineProperties called on non-object");
                }
                it.define_properties(&arg(args, 0), &arg(args, 1))?;
                Ok(arg(args, 0))
            });
            self.set_native(o, "getPrototypeOf", |it, _, args| match arg(args, 0) {
                // a symbol is a primitive: ToObject gives this realm's Symbol.prototype
                v @ Value::Object(_) if is_symbol_object(&v) => {
                    let global = it.global.clone();
                    match it.lookup(&global, "Symbol") {
                        Some(sym) => it.get(&sym, "prototype"),
                        None => Ok(Value::Null),
                    }
                }
                Value::Object(o) => match it.proxy_get_prototype_of(&o)? {
                    Some(proto) => Ok(proto),
                    None => Ok(o.proto.borrow().clone().map_or(Value::Null, Value::Object)),
                },
                Value::Str(_) => Ok(Value::Object(it.string_proto.clone())),
                Value::Number(_) => Ok(Value::Object(it.number_proto.clone())),
                Value::Bool(_) => Ok(Value::Object(it.bool_proto.clone())),
                Value::BigInt(_) => Ok(Value::Object(
                    it.rt
                        .bigint_proto
                        .clone()
                        .unwrap_or_else(|| it.object_proto.clone()),
                )),
                Value::Undefined | Value::Null => {
                    it.throw_error("TypeError", "Cannot convert undefined or null to object")
                }
                _ => Ok(Value::Object(it.object_proto.clone())),
            });
            self.set_native(o, "setPrototypeOf", |it, _, args| {
                it.require_object_coercible(&arg(args, 0))?;
                if !matches!(arg(args, 1), Value::Null)
                    && !matches!(arg(args, 1), v @ Value::Object(_) if !is_symbol_object(&v))
                {
                    let shown = it.to_str(&arg(args, 1));
                    return it.throw_error(
                        "TypeError",
                        &format!("Object prototype may only be an Object or null: {shown}"),
                    );
                }
                if let Value::Object(o) = arg(args, 0) {
                    let proto = arg(args, 1);
                    let by_proxy = it.proxy_set_prototype_of(&o, &proto)?;
                    if by_proxy == Some(false) {
                        return it.throw_error(
                            "TypeError",
                            "'setPrototypeOf' on proxy: trap returned falsish for property 'undefined'",
                        );
                    }
                    if by_proxy.is_none() {
                        let next = match proto {
                            Value::Object(p) => Some(p),
                            _ => None,
                        };
                        let same = match (&*o.proto.borrow(), &next) {
                            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        };
                        if !same && Rc::ptr_eq(&o, &it.object_proto) {
                            return it.throw_error(
                                "TypeError",
                                "Immutable prototype object 'Object.prototype' cannot have their prototype set",
                            );
                        }
                        if !same && restricted(&o) {
                            let label = v8_label(it, &o)?;
                            return it
                                .throw_error("TypeError", &format!("{label} is not extensible"));
                        }
                        // a cycle through `o` is refused; a proxy on the new chain ends the walk
                        let mut q = next.clone();
                        while let Some(x) = q.take() {
                            if Rc::ptr_eq(&x, &o) {
                                return it.throw_error("TypeError", "Cyclic __proto__ value");
                            }
                            if matches!(&*x.kind.borrow(), Kind::Proxy(_)) {
                                break;
                            }
                            q = x.proto.borrow().clone();
                        }
                        *o.proto.borrow_mut() = next;
                    }
                }
                Ok(arg(args, 0))
            });
            self.set_native(o, "getOwnPropertyNames", |it, _, args| {
                it.require_object_coercible(&arg(args, 0))?;
                let t = it.coerce_object(&arg(args, 0));
                if let Value::Object(po) = &t {
                    if let Some(keys) = it.proxy_own_keys(po, false)? {
                        let names = keys
                            .into_iter()
                            .filter(|k| matches!(k, Value::Str(_)))
                            .collect();
                        return Ok(it.array(names));
                    }
                }
                if matches!(&t, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Global)) {
                    // the realm's builtins, then the sandbox's own names that are not already listed
                    let mut keys = it.global_own_names(false);
                    if let Value::Object(g) = &t {
                        if let Some(sb) = crate::vm::sandbox_of(g) {
                            for p in sb.raw_props.borrow().iter() {
                                if !p.key.starts_with("@@") && !keys.contains(&p.key) {
                                    keys.push(p.key.clone());
                                }
                            }
                        }
                    }
                    let names = keys.into_iter().map(|k| Value::Str(k.into())).collect();
                    return Ok(it.array(names));
                }
                // Insertion order over all own string keys, enumerable or not (V8 order). Array and
                // typed-array indices come from `own_keys` and lead; raw props follow in insertion order.
                let mut raw: Vec<Rc<str>> = match &t {
                    Value::Object(o) => o
                        .raw_props
                        .borrow()
                        .iter()
                        // `\0`-prefixed keys are the interpreter's own bookkeeping (`\0id`, `\0pkt`), never user-visible
                        .filter(|p| !p.key.starts_with("@@") && !p.key.starts_with('\u{0}'))
                        .map(|p| p.key.clone())
                        .collect(),
                    _ => Vec::new(),
                };
                let raw_set: std::collections::HashSet<&str> = raw.iter().map(|k| &**k).collect();
                let mut names: Vec<Value> = it
                    .own_keys(&t)
                    .into_iter()
                    .filter(|k| !raw_set.contains(&**k))
                    .map(|k| Value::Str(k.into()))
                    .collect();
                // non-enumerable side-table indices are own names too (`own_keys` lists enumerable ones only)
                if let Value::Object(o) = &t {
                    let hidden: Vec<u32> = o
                        .sparse
                        .get()
                        .map(|s| {
                            s.borrow()
                                .elems
                                .iter()
                                .filter(|(_, e)| !e.enumerable)
                                .map(|(k, _)| *k)
                                .collect()
                        })
                        .unwrap_or_default();
                    if !hidden.is_empty() {
                        let (mut idx, named): (Vec<Value>, Vec<Value>) = names
                            .into_iter()
                            .partition(|v| matches!(v, Value::Str(s) if array_index(s).is_some()));
                        idx.extend(hidden.into_iter().map(|k| Value::Str(k.to_string().into())));
                        idx.sort_by_key(|v| match v {
                            Value::Str(s) => array_index(s).unwrap_or(0),
                            _ => 0,
                        });
                        names = idx.into_iter().chain(named).collect();
                    }
                }
                // an Array's `length` follows its indices and leads the named keys (V8 order)
                if let Value::Object(o) = &t {
                    if matches!(
                        &*o.kind.borrow(),
                        Kind::Array(_) | Kind::Wrapper(Value::Str(_))
                    ) {
                        names.push(Value::str("length"));
                        // (String.prototype also keeps a real `length` slot: it is listed once, here)
                        raw.retain(|k| &**k != "length");
                    }
                }
                names.extend(order_keys(raw).into_iter().map(|k| Value::Str(k.into())));
                if matches!(t, Value::Str(_)) {
                    names.push(Value::str("length"));
                }
                if let Value::Object(o) = &t {
                    // A closure lists `length` then `name` first, as in V8, whether each is synthesized or a
                    // real `Prop`. Natives are a ceiling: they get no synthesized `length`/`name`.
                    // A sloppy plain function adds `arguments` and `caller` to that head, as V8 does.
                    if matches!(&*o.kind.borrow(), Kind::Closure { .. }) {
                        let is_fn_key =
                            |v: &Value, k: &str| matches!(v, Value::Str(s) if &**s == k);
                        let head_keys: &[&str] = if sloppy_ordinary_obj(o) {
                            &["length", "name", "arguments", "caller"]
                        } else {
                            &["length", "name"]
                        };
                        let mut head = Vec::new();
                        for &k in head_keys {
                            if synth_fn_own(o, k).is_some() || names.iter().any(|v| is_fn_key(v, k))
                            {
                                head.push(Value::str(k));
                            }
                        }
                        names.retain(|v| !head_keys.iter().any(|k| is_fn_key(v, k)));
                        names.splice(0..0, head);
                    }
                }
                // integer indices lead, ascending (OrdinaryOwnPropertyKeys), whatever else was listed first
                if names
                    .iter()
                    .any(|v| matches!(v, Value::Str(s) if array_index(s).is_some()))
                {
                    let (mut idx, rest): (Vec<Value>, Vec<Value>) = names
                        .into_iter()
                        .partition(|v| matches!(v, Value::Str(s) if array_index(s).is_some()));
                    idx.sort_by_key(|v| match v {
                        Value::Str(s) => array_index(s).unwrap_or(0),
                        _ => 0,
                    });
                    idx.extend(rest);
                    names = idx;
                }
                Ok(it.array(names))
            });
            self.set_native(o, "getOwnPropertySymbols", |it, _, args| {
                it.require_object_coercible(&arg(args, 0))?;
                let Value::Object(o) = arg(args, 0) else {
                    return Ok(it.array(vec![]));
                };
                if let Some(keys) = it.proxy_own_keys(&o, false)? {
                    let syms = keys
                        .into_iter()
                        .filter(|k| matches!(k, Value::Object(_)))
                        .collect();
                    return Ok(it.array(syms));
                }
                let found: Vec<Value> = o
                    .raw_props
                    .borrow()
                    .iter()
                    .filter_map(|p| p.key.strip_prefix("@@sym:")?.parse::<u64>().ok())
                    .filter_map(|id| crate::symbol_table::by_id(id).map(Value::Object))
                    .collect();
                Ok(it.array(found))
            });
            self.set_native(o, "getOwnPropertyDescriptor", |it, _, args| {
                it.require_object_coercible(&arg(args, 0))?;
                let key = it.prop_key(&arg(args, 1))?;
                // ToObject: a primitive (a symbol included) is boxed, so a String's indices are visible
                let boxed = it.coerce_object(&arg(args, 0));
                let Value::Object(o) = boxed else {
                    return Ok(Value::Undefined);
                };
                if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                    return it.proxy_gopd(&o, &key);
                }
                // a String object's indices and `length` are non-writable, non-configurable data properties
                let wrapped = match &*o.kind.borrow() {
                    Kind::Wrapper(Value::Str(st)) if &*key == "length" => {
                        Some((Value::Number(st.len16() as f64), false))
                    }
                    Kind::Wrapper(Value::Str(st)) => array_index(&key)
                        .and_then(|i| st.unit_at(i))
                        .map(|u| (Value::Str(units_str(&[u]).into()), true)),
                    _ => None,
                };
                if let Some((v, enumerable)) = wrapped {
                    let d = it.plain();
                    put(&d, "value", v);
                    put(&d, "writable", Value::Bool(false));
                    put(&d, "enumerable", Value::Bool(enumerable));
                    put(&d, "configurable", Value::Bool(false));
                    return Ok(Value::Object(d));
                }
                // a typed array's element is a writable, enumerable, configurable data property
                let element = match &*o.kind.borrow() {
                    Kind::Typed(t) => match t.key(&key) {
                        TypedKey::Index(i) => t.get_value(i),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(v) = element {
                    let d = it.plain();
                    put(&d, "value", v);
                    let frozen = matches!(&*o.kind.borrow(), Kind::Typed(t) if crate::typed::is_immutable(&t.data));
                    put(&d, "writable", Value::Bool(!frozen));
                    put(&d, "enumerable", Value::Bool(true));
                    put(&d, "configurable", Value::Bool(!frozen));
                    return Ok(Value::Object(d));
                }
                o.force_key(&key);
                // a context's global: a descriptor of a sandbox property is the sandbox's
                let o = match crate::vm::sandbox_of(&o) {
                    Some(sb)
                        if it.has_own_property(
                            &Value::Object(sb.clone()),
                            &Value::Str(key.clone().into()),
                        )? =>
                    {
                        sb
                    }
                    _ => o,
                };
                if matches!(&*o.kind.borrow(), Kind::Global) {
                    if let Some(g) = it.global_prop(&key) {
                        let d = it.plain();
                        match g.slot {
                            Slot::Data(v) => {
                                put(&d, "value", v);
                                put(&d, "writable", Value::Bool(g.writable));
                            }
                            Slot::Accessor { get, set } => {
                                put(&d, "get", get.map_or(Value::Undefined, |v| *v));
                                put(&d, "set", set.map_or(Value::Undefined, |v| *v));
                            }
                            Slot::LazyProto { .. } => {
                                unreachable!("a global binding is never a lazy prototype")
                            }
                        }
                        put(&d, "enumerable", Value::Bool(g.enumerable));
                        put(&d, "configurable", Value::Bool(g.configurable));
                        return Ok(Value::Object(d));
                    }
                }
                let entry = match &*o.kind.borrow() {
                    Kind::Array(items) => array_index(&key).and_then(|i| array_entry(&o, items, i)),
                    _ => None,
                };
                if let Some(e) = entry {
                    let d = it.plain();
                    match e.slot {
                        Slot::Data(v) => {
                            put(&d, "value", v);
                            put(&d, "writable", Value::Bool(e.writable));
                        }
                        Slot::Accessor { get, set } => {
                            put(&d, "get", get.map_or(Value::Undefined, |v| *v));
                            put(&d, "set", set.map_or(Value::Undefined, |v| *v));
                        }
                        Slot::LazyProto { .. } => {}
                    }
                    put(&d, "enumerable", Value::Bool(e.enumerable));
                    put(&d, "configurable", Value::Bool(e.configurable));
                    return Ok(Value::Object(d));
                }
                let Some(p) = o
                    .raw_props
                    .borrow()
                    .iter()
                    .find(|p| *p.key == *key)
                    .cloned()
                else {
                    if let Some(v) = synth_fn_own(&o, &key) {
                        let d = it.plain();
                        put(&d, "value", v);
                        put(&d, "writable", Value::Bool(false));
                        put(&d, "enumerable", Value::Bool(false));
                        put(&d, "configurable", Value::Bool(!is_legacy_fn_key(&o, &key)));
                        return Ok(Value::Object(d));
                    }
                    // only array index / length are virtual own props (served from the items); any other
                    // key is absent, and a [[Get]] here would run inherited accessors with the wrong receiver
                    let array_virtual = matches!(&*o.kind.borrow(), Kind::Array(_))
                        && (array_index(&key).is_some() || key.as_ref() == "length");
                    // an own element may itself hold `undefined`: presence is the slot's, not the value's
                    let own_elem = match (&*o.kind.borrow(), array_index(&key)) {
                        (Kind::Array(items), Some(i)) => array_elem(&o, items, i),
                        _ => None,
                    };
                    let v = if !array_virtual {
                        Value::Undefined
                    } else if let Some(v) = own_elem.clone() {
                        v
                    } else {
                        it.get(&arg(args, 0), &key)?
                    };
                    if array_virtual && (own_elem.is_some() || !matches!(v, Value::Undefined)) {
                        let d = it.plain();
                        // elements are derived from the object-wide flags; `length` is never configurable
                        let frozen = o.frozen.get();
                        let is_length = key.as_ref() == "length";
                        put(&d, "value", v);
                        let writable = if is_length { o.len_writable() } else { !frozen };
                        put(&d, "writable", Value::Bool(writable));
                        put(&d, "enumerable", Value::Bool(!is_length));
                        put(
                            &d,
                            "configurable",
                            Value::Bool(!is_length && !frozen && o.ext.get() != 2),
                        );
                        return Ok(Value::Object(d));
                    }
                    return Ok(Value::Undefined);
                };
                let d = it.plain();
                match p.slot {
                    Slot::Data(v) => {
                        put(&d, "value", v);
                        put(&d, "writable", Value::Bool(p.writable && !o.frozen.get()));
                    }
                    Slot::LazyProto { .. } => unreachable!("the key is forced above"),
                    Slot::Accessor { get, set } => {
                        put(&d, "get", get.map_or(Value::Undefined, |v| *v));
                        put(&d, "set", set.map_or(Value::Undefined, |v| *v));
                    }
                }
                put(&d, "enumerable", Value::Bool(p.enumerable));
                put(
                    &d,
                    "configurable",
                    Value::Bool(p.configurable && !o.frozen.get()),
                );
                Ok(Value::Object(d))
            });
            self.set_native(o, "freeze", |it, _, args| {
                if let Value::Object(o) = arg(args, 0) {
                    // a Proxy: its `preventExtensions` trap, then the target takes the integrity level
                    if let Some(prevented) = it.proxy_prevent_extensions(&o)? {
                        if !prevented {
                            return it.throw_error(
                                "TypeError",
                                "'preventExtensions' on proxy: trap returned falsish",
                            );
                        }
                        it.proxy_integrity_helper("__thaw_proxy_integrity", &arg(args, 0), true)?;
                        return Ok(arg(args, 0));
                    }
                    if matches!(&*o.kind.borrow(), Kind::Typed(t) if t.cur_len() > 0 || t.rz) {
                        return it.throw_error(
                            "TypeError",
                            "Cannot freeze array buffer views with elements",
                        );
                    }
                    freeze_obj(&o);
                }
                Ok(arg(args, 0))
            });
            self.set_native(o, "isFrozen", |it, _, args| {
                if matches!(arg(args, 0), Value::Object(p) if matches!(&*p.kind.borrow(), Kind::Proxy(_))) {
                    return it.proxy_integrity_helper("__thaw_proxy_test_integrity", &arg(args, 0), true);
                }
                let subject = it.proxy_unwrap(&arg(args, 0), "isFrozen")?;
                Ok(Value::Bool(match subject {
                    Value::Object(o) => test_integrity(&o, true),
                    _ => true,
                }))
            });
            self.set_native(o, "preventExtensions", |it, _, args| {
                if let Value::Object(o) = arg(args, 0) {
                    match it.proxy_prevent_extensions(&o)? {
                        None => o.ext.set(o.ext.get().max(1)),
                        Some(true) => {}
                        Some(false) => {
                            return it.throw_error(
                                "TypeError",
                                "'preventExtensions' on proxy: trap returned falsish",
                            )
                        }
                    }
                }
                Ok(arg(args, 0))
            });
            self.set_native(o, "seal", |it, _, args| {
                if let Value::Object(o) = arg(args, 0) {
                    // a Proxy: as `freeze`, the target takes the integrity level
                    if let Some(prevented) = it.proxy_prevent_extensions(&o)? {
                        if !prevented {
                            return it.throw_error(
                                "TypeError",
                                "'preventExtensions' on proxy: trap returned falsish",
                            );
                        }
                        it.proxy_integrity_helper("__thaw_proxy_integrity", &arg(args, 0), false)?;
                        return Ok(arg(args, 0));
                    }
                    seal_obj(&o);
                }
                Ok(arg(args, 0))
            });
            self.set_native(o, "isExtensible", |it, _, args| {
                Ok(Value::Bool(match arg(args, 0) {
                    Value::Object(o) => match it.proxy_is_extensible(&o)? {
                        Some(b) => b,
                        None => o.ext.get() == 0 && !o.frozen.get(),
                    },
                    _ => false,
                }))
            });
            self.set_native(o, "isSealed", |it, _, args| {
                if matches!(arg(args, 0), Value::Object(p) if matches!(&*p.kind.borrow(), Kind::Proxy(_))) {
                    return it.proxy_integrity_helper("__thaw_proxy_test_integrity", &arg(args, 0), false);
                }
                let subject = it.proxy_unwrap(&arg(args, 0), "isSealed")?;
                Ok(Value::Bool(match subject {
                    Value::Object(o) => test_integrity(&o, false),
                    _ => true,
                }))
            });
        }
        g.declare("Object", object, true);
        self.set_native(&op, "hasOwnProperty", |it, this, args| {
            // ToPropertyKey (user code may run) comes before ToObject(this)
            let key = match arg(args, 0) {
                v @ Value::Object(_) if !is_symbol_object(&v) => {
                    it.primitive_of(&v, crate::extras::Hint::String)?
                }
                v => v,
            };
            it.require_object_coercible(this)?;
            Ok(Value::Bool(it.has_own_property(this, &key)?))
        });
        self.set_native(&op, "isPrototypeOf", |it, this, args| {
            let a0 = arg(args, 0);
            let Value::Object(o) = &a0 else {
                return Ok(Value::Bool(false));
            };
            // a symbol is a primitive
            if is_symbol_object(&a0) {
                return Ok(Value::Bool(false));
            }
            let o = o.clone();
            it.require_object_coercible(this)?;
            let Value::Object(p) = this else {
                return Ok(Value::Bool(false));
            };
            // [[GetPrototypeOf]] at each step, so a Proxy's trap is consulted
            let mut cur = o;
            loop {
                let Value::Object(next) = crate::reflect::get_prototype_of(it, &cur)? else {
                    return Ok(Value::Bool(false));
                };
                if Rc::ptr_eq(&next, p) {
                    return Ok(Value::Bool(true));
                }
                cur = next;
            }
        });
        self.set_native(&op, "propertyIsEnumerable", |it, this, args| {
            it.require_object_coercible(this)?;
            Ok(Value::Bool(it.own_enumerable(this, &arg(args, 0))?))
        });
        self.set_native(&op, "valueOf", |it, this, _| {
            it.require_object_coercible(this)?;
            Ok(match this {
                Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
                p => Value::Object(it.box_primitive(p.clone())),
            })
        });
        self.set_native(&op, "toString", |it, this, _| {
            object_prototype_to_string(it, this)
        });

        // ----- Function.prototype -----
        self.set_native(&fp, "call", |it, this, args| {
            it.call(this, &arg(args, 0), args.get(1..).unwrap_or(&[]))
        });
        self.set_native(&fp, "apply", |it, this, args| {
            // callability is checked before the argument list is read (CreateListFromArrayLike may run user code)
            if !this.is_callable() {
                return it.throw_error(
                    "TypeError",
                    "Function.prototype.apply was called on a non-function",
                );
            }
            let list = match arg(args, 1) {
                Value::Undefined | Value::Null => Vec::new(),
                v => crate::reflect::list_from(it, &v)?,
            };
            it.call(this, &arg(args, 0), &list)
        });
        // the target of a bound function (for OrdinaryHasInstance), or undefined
        let bound_target = self.native(|it, _, a| {
            Ok(match arg(a, 0) {
                Value::Object(o) => it.rt.bound_target(&o).unwrap_or(Value::Undefined),
                _ => Value::Undefined,
            })
        });
        self.global
            .clone()
            .declare("__thaw_bound_target", bound_target, true);
        self.set_native(&fp, "bind", |it, this, args| {
            if !this.is_callable() {
                return it.throw_error("TypeError", "Bind must be called on a function");
            }
            let (target, bound_this, bound_args) = (
                this.clone(),
                arg(args, 0),
                args.get(1..).unwrap_or(&[]).to_vec(),
            );
            let (target0, bound_count) = (target.clone(), bound_args.len());
            // `bound f` and `max(0, length - bound args)`, as V8 derives them
            // HasOwnProperty(target, "length") first: an inherited `length` does not count
            let own_length = it.has_own_property(&target0, &Value::str("length"))?;
            let length = match own_length.then(|| it.get(&target0, "length")).transpose()? {
                // ToIntegerOrInfinity of a Number length, minus the bound arguments, floored at 0
                Some(Value::Number(n)) if n.is_nan() => 0.0,
                Some(Value::Number(n)) => (n.trunc() - bound_count as f64).max(0.0),
                _ => 0.0,
            };
            let name = match it.get(&target0, "name")? {
                Value::Str(n) => n.to_string(),
                _ => String::new(),
            };
            // the values live in the bound function's own `weak` table (an edge for the cycle collector); the closure
            // holds only the token and a weak pointer to its object
            let tok = Rc::new(crate::weak::WkTok);
            let me: Rc<std::cell::OnceCell<std::rc::Weak<ObjData>>> = Rc::default();
            let (tok_c, me_c) = (tok.clone(), me.clone());
            let bound_fn = it.native(move |it, _, call_args| {
                let parts = me_c
                    .get()
                    .and_then(std::rc::Weak::upgrade)
                    .and_then(|b| crate::weak::bound_parts(&b, &tok_c));
                let Some(parts) = parts else {
                    return Ok(Value::Undefined);
                };
                let (target, bound_this) = (parts[0].clone(), parts[1].clone());
                let mut all = parts[2..].to_vec();
                all.extend_from_slice(call_args);
                // `new bound(...)` constructs the target. ponytail: newTarget is the target itself, not the bound
                // function, so `bound.prototype` is not consulted.
                if std::mem::take(&mut it.rt.constructing) {
                    // newTarget is the bound function itself -> its target; any other newTarget is kept
                    let nt = match (
                        it.rt.native_nt.clone(),
                        me_c.get().and_then(std::rc::Weak::upgrade),
                    ) {
                        (Some(Value::Object(n)), Some(m)) if !Rc::ptr_eq(&n, &m) => {
                            Value::Object(n)
                        }
                        _ => target.clone(),
                    };
                    return it.construct_with(&target, &all, &nt);
                }
                it.call(&target, &bound_this, &all)
            });
            if let Value::Object(b) = &bound_fn {
                let mut parts = vec![target.clone(), bound_this.clone()];
                parts.extend(bound_args.iter().cloned());
                crate::weak::bound_put(b, &tok, parts, it);
                let _ = me.set(Rc::downgrade(b));
                it.rt.note_bound(b, tok.clone());
                if target0.is_constructor() {
                    put_hidden(b, "@@ctor", Value::Bool(true));
                } else {
                    b.no_ctor.set(true);
                }
                put_with(b, "length", Value::Number(length), false, false, true);
                put_with(
                    b,
                    "name",
                    Value::str(&format!("bound {name}")),
                    false,
                    false,
                    true,
                );
            }
            Ok(bound_fn)
        });
        self.set_native(&fp, "toString", |it, this, _| {
            if !this.is_callable() {
                return it.throw_error(
                    "TypeError",
                    "Function.prototype.toString requires that 'this' be a Function",
                );
            }
            // a script function prints its source text, a native one `function name() { [native code] }`
            if let Value::Object(o) = this {
                // a prelude closure Node implements natively (`native_text`) prints like a native
                if let (Kind::Closure { def, .. }, false) = (&*o.kind.borrow(), o.native_text.get())
                {
                    let (run, lo, hi) = def.src;
                    // prelude (builtin) code reads as native, like every other builtin
                    if !it.builtin_runs.contains(&run) {
                        if let Some(text) = it.sources.get(&run).and_then(|s| {
                            s.get(lo.saturating_sub(1) as usize..hi.saturating_sub(1) as usize)
                        }) {
                            return Ok(Value::str(strip_static(text.trim_start())));
                        }
                    }
                }
            }
            let name = match it.get(this, "name") {
                Ok(Value::Str(n)) => n.to_string(),
                _ => String::new(),
            };
            // a name that is no PropertyName (`get $&`) is left out, as V8 does
            let bare = name
                .strip_prefix("get ")
                .or_else(|| name.strip_prefix("set "))
                .unwrap_or(&name);
            // an identifier, or an array-index name (`0`, a wasm export's function name)
            let ident = |t: &str| {
                t.chars().all(|c| c.is_ascii_digit())
                    || (!t.starts_with(|c: char| c.is_ascii_digit())
                        && t.chars()
                            .all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
            };
            let name =
                if bare.is_empty() || ident(bare) || (bare.starts_with('[') && bare.ends_with(']'))
                {
                    name
                } else {
                    String::new()
                };
            Ok(Value::str(&format!(
                "function {name}() {{ [native code] }}"
            )))
        });
        let function = self.native(|it, _, args| {
            let src = dynamic_function_source(it, args)?;
            it.eval_function(&format!("function {src}"))
        });
        g.declare(
            "globalThis",
            Value::Object(self.global_object.clone()),
            true,
        );
        g.declare("global", Value::Object(self.global_object.clone()), true);
        if let Value::Object(f) = &function {
            put_hidden(f, "prototype", Value::Object(fp.clone()));
            put_hidden(&fp, "constructor", function.clone());
        }
        g.declare("Function", function, true);
        // The indirect (global-scope) form; a direct call is recognised by the interpreter's Call arm.
        let eval = self.native(|it, _, args| match arg(args, 0) {
            Value::Str(src) => {
                // a context realm evaluates in its sandboxed global (vars and functions land on the sandbox)
                if let (Some(script), Some(sb)) = (
                    it.vm_script.clone(),
                    crate::vm::sandbox_of(&it.global_object),
                ) {
                    return it.run_vm_script(&src, &script, &sb, &mut Vec::new(), &mut Vec::new());
                }
                let global = it.global.clone();
                it.direct_eval(&src, &global)
            }
            other => Ok(other),
        });
        if let Value::Object(o) = &eval {
            self.intrinsic_eval = Some(o.clone());
        }
        g.declare("eval", eval, true);

        // ----- Array -----
        let ap = self.array_proto.clone();
        let array = self.native(|it, _, args| {
            let made = match args {
                [Value::Number(n)] => {
                    // ToUint32(n) must equal n (a RangeError otherwise)
                    if n.fract() != 0.0 || *n < 0.0 || *n > 4294967295.0 {
                        return it.throw_error("RangeError", "Invalid array length");
                    }
                    if *n as usize >= MAX_DENSE_ARRAY_LEN {
                        // past the dense ceiling: no slots, the length is all there is
                        let made = it.array(Vec::new());
                        if let Value::Object(o) = &made {
                            set_exotic_len(o, *n as u32);
                        }
                        made
                    } else {
                        it.array(vec![Value::Hole; *n as usize])
                    }
                }
                _ => it.array(args.to_vec()),
            };
            // the slots were charged to the heap limit when made: stop here if that tripped it
            it.check_interrupt()?;
            Ok(made)
        });
        if let Value::Object(o) = &array {
            put_hidden(o, "prototype", Value::Object(ap.clone()));
            put_hidden(&ap, "constructor", array.clone());
            self.set_native(o, "isArray", |it, _, args| {
                let subject = it.proxy_unwrap(&arg(args, 0), "isArray")?;
                Ok(Value::Bool(matches!(subject, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))))
            });
            self.set_native(o, "of", |it, this, args| {
                let Some(c) = custom_array_ctor(it, this) else {
                    return Ok(it.array(args.to_vec()));
                };
                let a = it.construct_with(&c, &[Value::Number(args.len() as f64)], &c)?;
                for (i, v) in args.iter().enumerate() {
                    it.create_data_index(&a, i, v.clone())?;
                }
                it.set_impl(&a, "length", Value::Number(args.len() as f64), true)?;
                Ok(a)
            });
            self.set_native(o, "from", |it, this, args| {
                let custom = custom_array_ctor(it, this);
                let src = arg(args, 0);
                let (map_fn, this_arg) = (arg(args, 1), arg(args, 2));
                if !matches!(map_fn, Value::Undefined) && !map_fn.is_callable() {
                    let shown = it.inspect(&map_fn, false);
                    return it.throw_error("TypeError", &format!("{shown} is not a function"));
                }
                let mapped = !matches!(map_fn, Value::Undefined);
                if matches!(src, Value::Undefined | Value::Null) {
                    let shown = it.inspect(&src, false);
                    return it.throw_error("TypeError", &format!("{shown} is not iterable"));
                }
                // GetMethod(items, @@iterator)
                let key = it.well_known_key("iterator");
                let method = it.get(&src, &key)?;
                if !matches!(method, Value::Undefined | Value::Null) && !method.is_callable() {
                    return it.throw_error("TypeError", "Symbol.iterator is not a function");
                }
                let is_array =
                    matches!(&src, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)));
                let mut out: Vec<Value> = Vec::new();
                let mut k = 0usize;
                let target = if method.is_callable() {
                    if custom.is_none()
                        && !mapped
                        && ((is_array && it.array_iter_intact()) || matches!(src, Value::Str(_)))
                    {
                        // no user code runs: read in place
                        if is_array {
                            it.sparse_unsupported(&src)?;
                        }
                        let found = it.for_each_iterated(&src, &mut |_, v| {
                            out.push(v);
                            Ok(())
                        })?;
                        debug_assert!(found);
                        return Ok(it.array(out));
                    }
                    let a = match &custom {
                        Some(c) => Some(it.construct_with(c, &[], c)?),
                        None => None,
                    };
                    let iter = it.call(&method, &src, &[])?;
                    if !matches!(iter, Value::Object(_)) {
                        return it.throw_error(
                            "TypeError",
                            "Result of the Symbol.iterator method is not an object",
                        );
                    }
                    let next = it.get(&iter, "next")?;
                    loop {
                        let r = it.call(&next, &iter, &[])?;
                        if !matches!(r, Value::Object(_)) {
                            return it.throw_error("TypeError", "Iterator result is not an object");
                        }
                        if it.get(&r, "done")?.truthy() {
                            break;
                        }
                        let v = it.get(&r, "value")?;
                        let step = (|| -> R<()> {
                            let v = if mapped {
                                it.call(&map_fn, &this_arg, &[v, Value::Number(k as f64)])?
                            } else {
                                v
                            };
                            match &a {
                                Some(a) => it.create_data_index(a, k, v)?,
                                None => out.push(v),
                            }
                            Ok(())
                        })();
                        if let Err(e) = step {
                            it.close_iterator(&iter);
                            return Err(e);
                        }
                        k += 1;
                    }
                    a
                } else {
                    let obj = match &src {
                        Value::Object(_) if !crate::is_symbol_object(&src) => src.clone(),
                        p => Value::Object(it.box_primitive(p.clone())),
                    };
                    let n = it.get(&obj, "length")?;
                    let n = it.tonum(&n)?;
                    let len = if n.is_nan() {
                        0.0
                    } else {
                        n.trunc().clamp(0.0, 9007199254740991.0)
                    };
                    // ArrayCreate(len): a length past 2^32 - 1 is a RangeError before any element is read
                    if custom.is_none() && len > 4294967295.0 {
                        return it.throw_error("RangeError", "Invalid array length");
                    }
                    let a = match &custom {
                        Some(c) => Some(it.construct_with(c, &[Value::Number(len)], c)?),
                        None => None,
                    };
                    while (k as f64) < len {
                        let v = it.get(&obj, &k.to_string())?;
                        let v = if mapped {
                            it.call(&map_fn, &this_arg, &[v, Value::Number(k as f64)])?
                        } else {
                            v
                        };
                        match &a {
                            Some(a) => it.create_data_index(a, k, v)?,
                            None => out.push(v),
                        }
                        k += 1;
                    }
                    a
                };
                if let Some(a) = target {
                    it.set_impl(&a, "length", Value::Number(k as f64), true)?;
                    return Ok(a);
                }
                Ok(it.array(out))
            });
        }
        g.declare("Array", array, true);
        self.set_native(&ap, "push", |it, this, args| {
            if !is_plain_array_receiver(this) || chain_has_index(it) {
                return generic_array_mutator(it, this, args, "push");
            }
            let Value::Object(o) = this else {
                return it.throw_error("TypeError", "push on non-array");
            };
            if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                // generic push through the proxy's traps: length, indexed sets, then length
                let len = it.get(this, "length")?;
                let mut n = it.num(&len).max(0.0) as usize;
                for v in args {
                    it.set(this, &n.to_string(), v.clone())?;
                    n += 1;
                }
                it.set(this, "length", Value::Number(n as f64))?;
                return Ok(Value::Number(n as f64));
            }
            if o.len_ro.get() {
                return it.throw_error("TypeError", RO_LENGTH);
            }
            if o.is_exotic() {
                return push_generic(it, this, args);
            }
            let n = match &*o.kind.borrow() {
                Kind::Array(items) => Some(items.len()),
                _ => None,
            };
            let Some(n) = n else {
                return it.throw_error("TypeError", "push on non-array");
            };
            if restricted(o) {
                splice_restricted(it, o, n, 0, args)?;
                return Ok(Value::Number((n + args.len()) as f64));
            }
            let mut kind = o.kind.borrow_mut();
            let Kind::Array(items) = &mut *kind else {
                drop(kind);
                return it.throw_error("TypeError", "push on non-array");
            };
            let cap = items.capacity();
            items.extend(args.iter().cloned());
            crate::grow_slots(o, std::mem::size_of::<Value>(), cap, items.capacity());
            Ok(Value::Number(items.len() as f64))
        });
        self.set_native(&ap, "pop", |it, this, _| {
            if !is_plain_array_receiver(this) || chain_has_index(it) {
                return generic_array_mutator(it, this, &[], "pop");
            }
            if let Value::Object(o) = this {
                // ponytail: throws before mutating; Node pops the element first, then its length Set throws
                if o.len_ro.get() {
                    return it.throw_error("TypeError", RO_LENGTH);
                }
                if matches!(&*o.kind.borrow(), Kind::Proxy(_)) {
                    let len = it.get(this, "length")?;
                    let n = it.num(&len).max(0.0) as usize;
                    if n == 0 {
                        it.set(this, "length", Value::Number(0.0))?;
                        return Ok(Value::Undefined);
                    }
                    let key = (n - 1).to_string();
                    let v = it.get(this, &key)?;
                    it.proxy_delete(o, &key)?;
                    it.set(this, "length", Value::Number((n - 1) as f64))?;
                    return Ok(v);
                }
                if o.is_exotic() {
                    return pop_generic(it, this, o);
                }
                let n = match &*o.kind.borrow() {
                    Kind::Array(items) => Some(items.len()),
                    _ => None,
                };
                if let Some(n) = n.filter(|_| restricted(o)) {
                    let removed =
                        splice_restricted(it, o, n.saturating_sub(1), usize::from(n > 0), &[])?;
                    return Ok(removed.into_iter().next().unwrap_or(Value::Undefined));
                }
                if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                    return Ok(match items.pop() {
                        Some(Value::Hole) | None => Value::Undefined,
                        Some(v) => v,
                    });
                }
            }
            Ok(Value::Undefined)
        });
        self.set_native(&ap, "shift", |it, this, _| {
            if !is_plain_array_receiver(this) || chain_has_index(it) {
                return generic_array_mutator(it, this, &[], "shift");
            }
            it.sparse_unsupported(this)?;
            if let Value::Object(o) = this {
                // ponytail: throws before mutating; Node shifts the element first, then its length Set throws
                if o.len_ro.get() {
                    return it.throw_error("TypeError", RO_LENGTH);
                }
                let n = match &*o.kind.borrow() {
                    Kind::Array(items) => Some(items.len()),
                    _ => None,
                };
                if let Some(n) = n.filter(|_| restricted(o)) {
                    let removed = splice_restricted(it, o, 0, usize::from(n > 0), &[])?;
                    return Ok(removed.into_iter().next().unwrap_or(Value::Undefined));
                }
                if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                    // a hole reads as `undefined` (and must not leak as the TDZ marker)
                    return Ok(match items.is_empty() {
                        true => Value::Undefined,
                        false => match items.remove(0) {
                            Value::Hole => Value::Undefined,
                            v => v,
                        },
                    });
                }
            }
            Ok(Value::Undefined)
        });
        self.set_native(&ap, "unshift", |it, this, args| {
            if !is_plain_array_receiver(this) || chain_has_index(it) {
                return generic_array_mutator(it, this, args, "unshift");
            }
            it.sparse_unsupported(this)?;
            if let Value::Object(o) = this {
                if o.len_ro.get() {
                    return it.throw_error("TypeError", RO_LENGTH);
                }
                if restricted(o) && matches!(&*o.kind.borrow(), Kind::Array(_)) {
                    splice_restricted(it, o, 0, 0, args)?;
                    return Ok(Value::Number(it.array_items(this).len() as f64));
                }
                if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                    let cap = items.capacity();
                    items.splice(0..0, args.iter().cloned());
                    crate::grow_slots(o, std::mem::size_of::<Value>(), cap, items.capacity());
                    return Ok(Value::Number(items.len() as f64));
                }
            }
            Ok(Value::Undefined)
        });
        self.set_native(&ap, "sort", |it, this, args| {
            let Value::Object(o) = this else {
                return Ok(Value::Undefined);
            };
            let ok = matches!(&*o.kind.borrow(), Kind::Array(items) if !items.iter().any(|v| matches!(v, Value::Hole)))
                && !restricted(o)
                && !array_snapshot_unsafe(o);
            if !ok {
                return Ok(Value::Undefined);
            }
            let cmp = arg(args, 0);
            let mut vals = it.array_items_raw(this);
            let total = vals.len();
            vals.retain(|v| !matches!(v, Value::Undefined));
            let n = vals.len();
            if matches!(cmp, Value::Undefined) {
                // ToString once per element (not per comparison), then a stable sort on UTF-16 order
                let mut keyed = Vec::with_capacity(n);
                for v in vals {
                    keyed.push((it.try_to_str(&v)?, v));
                }
                keyed.sort_by(|a, b| cmp_utf16(&a.0, &b.0));
                vals = keyed.into_iter().map(|(_, v)| v).collect();
            } else {
                vals = merge_sort(it, vals, &cmp)?;
            }
            vals.resize(total, Value::Undefined);
            // the comparator may have changed the array: write through the generic path then
            let plain = matches!(this, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(cur) if cur.len() == total) && !restricted(o) && !array_snapshot_unsafe(o));
            if plain {
                if let Value::Object(o) = this {
                    if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                        *items = vals;
                    }
                }
            } else {
                for (i, v) in vals.into_iter().enumerate() {
                    it.set_index(this, i, v, true)?;
                }
            }
            Ok(this.clone())
        });
        self.set_native(&ap, "reverse", |it, this, _| {
            it.array_this(this, "reverse")?;
            if !is_dense_array_receiver(this)
                && !matches!(this, Value::Object(o) if crate::array_has_sparse_tail(o))
            {
                return generic_array_reverse_splice(it, this, &[], false);
            }
            it.sparse_unsupported(this)?;
            if let Value::Object(o) = this {
                // a frozen array refuses the first write (index 0) when there are two or more elements
                if o.frozen.get()
                    && matches!(&*o.kind.borrow(), Kind::Array(items) if items.len() >= 2)
                {
                    return arr_fail(it, ArrFail::Set(0));
                }
                if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
                    items.reverse();
                }
            }
            Ok(this.clone())
        });
        self.set_native(&ap, "splice", |it, this, args| {
            it.array_this(this, "splice")?;
            if !is_dense_array_receiver(this)
                && !matches!(this, Value::Object(o) if crate::array_has_sparse_tail(o))
            {
                return generic_array_reverse_splice(it, this, args, true);
            }
            it.sparse_unsupported(this)?;
            let Value::Object(o) = this else {
                return Ok(Value::Undefined);
            };
            // ponytail: throws before mutating; Node splices the elements first, then its length Set throws
            if o.len_ro.get() {
                return it.throw_error("TypeError", RO_LENGTH);
            }
            let len = it.array_len(this);
            let start = match arg(args, 0) {
                Value::Undefined => 0,
                v => {
                    let n = it.num(&v);
                    if n < 0.0 {
                        (len as f64 + n).max(0.0) as usize
                    } else {
                        (n as usize).min(len)
                    }
                }
            };
            let del = if args.len() < 2 {
                len - start
            } else {
                (it.num(&args[1]).max(0.0) as usize).min(len - start)
            };
            if restricted(o) {
                let removed = splice_restricted(it, o, start, del, args.get(2..).unwrap_or(&[]))?;
                return Ok(it.array(removed));
            }
            let removed: Vec<Value> = match &mut *o.kind.borrow_mut() {
                Kind::Array(items) => items
                    .splice(start..start + del, args.iter().skip(2).cloned())
                    .collect(),
                _ => Vec::new(),
            };
            Ok(it.array(removed))
        });
        self.set_native(&ap, "join", |it, this, args| {
            it.array_this(this, "join")?;
            // a typed array's length is read before the separator coerces (user code may resize the buffer)
            let typed_len = match this {
                Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Typed(_)) => {
                    let l = it.get(this, "length")?;
                    Some(it.num(&l) as usize)
                }
                _ => None,
            };
            let sep = match arg(args, 0) {
                Value::Undefined => ",".into(),
                v => it.try_to_str(&v)?,
            };
            if let Some(n) = typed_len {
                let mut items = Vec::with_capacity(n);
                for k in 0..n {
                    items.push(it.get_index(this, k)?);
                }
                return Ok(Value::Str(it.join_items(&items, &sep)?.into()));
            }
            Ok(Value::Str(it.try_join(this, &sep)?))
        });
        for (name, last) in [("indexOf", false), ("lastIndexOf", true)] {
            self.set_native(&ap, name, move |it, this, args| {
                it.array_this(this, name)?;
                // an object `fromIndex` runs user code (ToNumber may throw or mutate the array): the spec-order path
                if hole_reads_chain(it, this)
                    || matches!(arg(args, 1), Value::Object(_))
                    || !matches!(this, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))
                {
                    return generic_array_search(it, this, args, u8::from(last));
                }
                if let Value::Object(o) = this {
                    if crate::array_snapshot_unsafe(o) {
                        // accessors may define or delete other elements while the search runs: a short array is
                        // walked index by index (spec order); a huge sparse one visits only its present keys
                        let l = it.get(this, "length")?;
                        if it.num(&l) <= 65536.0 {
                            return generic_array_search(it, this, args, u8::from(last));
                        }
                        return Ok(Value::Number(live_search(it, this, args, last)?));
                    }
                }
                let needle = arg(args, 0);
                // a primitive `fromIndex` runs no user code, so a plain array is searched in place; an
                // object one (valueOf may mutate the array) keeps the snapshot taken first
                if !matches!(arg(args, 1), Value::Object(_)) {
                    if let Value::Object(o) = this {
                        // `lastIndexOf(x, undefined)` starts at index 0; a missing argument starts at the end
                        let from = match arg(args, 1) {
                            Value::Undefined if !(last && args.len() > 1) => None,
                            v => Some(it.num(&v)),
                        };
                        if let Kind::Array(items) = &*o.kind.borrow() {
                            let pos = index_search(items, last, &needle, from);
                            return Ok(Value::Number(pos.map_or(-1.0, |i| i as f64)));
                        }
                    }
                }
                let items = match it.proxy_array_elements(this)? {
                    Some(items) => items,
                    None => it.array_items_raw(this),
                };
                let from = match arg(args, 1) {
                    Value::Undefined if !(last && args.len() > 1) => None,
                    v => Some(it.num(&v)),
                };
                let pos = index_search(&items, last, &needle, from);
                Ok(Value::Number(pos.map_or(-1.0, |i| i as f64)))
            });
        }
        self.set_native(&ap, "includes", |it, this, args| {
            it.array_this(this, "includes")?;
            if hole_reads_chain(it, this)
                || matches!(arg(args, 1), Value::Object(_))
                || !matches!(this, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))
            {
                return generic_array_search(it, this, args, 2);
            }
            it.sparse_unsupported(this)?;
            let needle = arg(args, 0);
            let same_zero = |v: &Value| strict_equals(v, &needle) || matches!((v, &needle), (Value::Number(x), Value::Number(y)) if x.is_nan() && y.is_nan());
            let start = |it: &mut Interp, len: f64| -> usize {
                (match arg(args, 1) {
                    Value::Undefined => 0.0,
                    v => {
                        let n = it.num(&v);
                        let n = if n.is_nan() { 0.0 } else { n.trunc() };
                        if n < 0.0 { (len + n).max(0.0) } else { n }
                    }
                }) as usize
            };
            // a primitive `fromIndex` runs no user code: search a plain array in place (a hole reads as undefined)
            if !matches!(arg(args, 1), Value::Object(_)) {
                if let Value::Object(o) = this {
                    let len = match &*o.kind.borrow() {
                        Kind::Array(items) => Some(items.len() as f64),
                        _ => None,
                    };
                    if let Some(len) = len {
                        let from = start(it, len);
                        if let Kind::Array(items) = &*o.kind.borrow() {
                            return Ok(Value::Bool(items.iter().skip(from).any(|v| {
                                same_zero(if matches!(v, Value::Hole) { &Value::Undefined } else { v })
                            })));
                        }
                    }
                }
            }
            let items = match it.proxy_array_elements(this)? {
                Some(items) => items,
                None => it.array_items(this),
            };
            let from = start(it, items.len() as f64);
            Ok(Value::Bool(items.iter().skip(from).any(same_zero)))
        });
        self.set_native(&ap, "slice", |it, this, args| {
            it.array_this(this, "slice")?;
            let is_array = matches!(this, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)))
                && !hole_reads_chain(it, this);
            if is_array {
                it.sparse_unsupported(this)?;
                // primitive bounds run no user code: copy just the window in place
                if !matches!(arg(args, 0), Value::Object(_))
                    && !matches!(arg(args, 1), Value::Object(_))
                {
                    if let Value::Object(o) = this {
                        let len = match &*o.kind.borrow() {
                            Kind::Array(items) => items.len(),
                            _ => 0,
                        };
                        let (from, to) = it.range(args, len)?;
                        if let Kind::Array(items) = &*o.kind.borrow() {
                            let part = items[from..to].to_vec();
                            return Ok(it.array(part));
                        }
                    }
                }
                let items = it.array_items_raw(this);
                let (from, to) = it.range(args, items.len())?;
                return Ok(it.array(items[from..to].to_vec()));
            }
            // any other array-like (typed array, arguments, `{length, 0: ..}`, string, proxy): generic
            // Get of `length` then each index. Holes read as `undefined` here.
            let l = it.get(this, "length")?;
            let n = it.num(&l);
            let len = if n.is_nan() {
                0
            } else {
                n.trunc().clamp(0.0, 9007199254740991.0) as usize
            };
            let (from, to) = it.range(args, len)?;
            if to.saturating_sub(from) >= MAX_DENSE_ARRAY_LEN {
                return it.throw_error("RangeError", "Invalid array length");
            }
            let mut out = Vec::with_capacity(to.saturating_sub(from));
            let boxed = match this {
                Value::Object(_) => this.clone(),
                p => Value::Object(it.box_primitive(p.clone())),
            };
            for i in from..to {
                // an absent index stays a hole in the result (HasProperty, then Get)
                if it.has_property(&boxed, &i.to_string())? {
                    out.push(it.get_index(this, i)?);
                } else {
                    out.push(Value::Hole);
                }
            }
            Ok(it.array(out))
        });
        self.set_native(&ap, "concat", |it, this, args| {
            it.array_this(this, "concat")?;
            it.sparse_unsupported(this)?;
            let mut items = match it.proxy_array_elements(this)? {
                Some(items) => items,
                None => it.array_items_raw(this),
            };
            for v in args {
                match v {
                    Value::Object(_) if it.proxy_array_elements(v)?.is_some() => {
                        let key = it.well_known_key("isConcatSpreadable");
                        let flag = it.get(v, &key)?;
                        if matches!(flag, Value::Undefined) || flag.truthy() {
                            items.extend(it.proxy_array_elements(v)?.unwrap_or_default());
                        } else {
                            items.push(v.clone());
                        }
                    }
                    Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_)) => {
                        it.sparse_unsupported(v)?;
                        if let Kind::Array(src) = &*o.kind.borrow() {
                            items.extend_from_slice(src);
                        }
                    }
                    Value::Object(_) => {
                        let key = it.well_known_key("isConcatSpreadable");
                        if it.get(v, &key)?.truthy() {
                            let n = it.get(v, "length")?;
                            let n = it.num(&n).max(0.0);
                            // IsConcatSpreadable's length past the integer limit is a TypeError (ECMA-262 23.1.3.1)
                            if items.len() as f64 + n > 9007199254740991.0 {
                                return it.throw_error("TypeError", "Invalid array length");
                            }
                            if items.len() as f64 + n > MAX_DENSE_ARRAY_LEN as f64 {
                                return it.throw_error("RangeError", "Invalid array length");
                            }
                            for i in 0..n as usize {
                                items.push(it.get(v, &i.to_string())?);
                            }
                        } else {
                            items.push(v.clone());
                        }
                    }
                    other => items.push(other.clone()),
                }
            }
            Ok(it.array(items))
        });

        // ----- String -----
        let sp = self.string_proto.clone();
        let string = self.native(|it, _, args| {
            if it.rt.constructing && args.first().is_some_and(crate::is_symbol_object) {
                return it.throw_error("TypeError", "Cannot convert a Symbol value to a string");
            }
            Ok(Value::Str(if args.is_empty() {
                "".into()
            } else {
                it.try_to_str(&args[0])?
            }))
        });
        if let Value::Object(o) = &string {
            put_hidden(o, "prototype", Value::Object(sp.clone()));
            put_hidden(&sp, "constructor", string.clone());
            self.set_native(o, "fromCharCode", |it, _, args| {
                let units = args
                    .iter()
                    .map(|v| it.tonum(v).map(|n| to_int32(n) as u16))
                    .collect::<R<Vec<u16>>>()?;
                Ok(Value::Str(units_str(&units).into()))
            });
        }
        if let Value::Object(o) = &string {
            put_hidden(o, "@@wrap", Value::Bool(true));
        }
        g.declare("String", string, true);
        self.set_native(&sp, "toString", |it, this, _| {
            Ok(Value::Str(this_string_value(it, this, "toString")?))
        });
        self.set_native(&sp, "valueOf", |it, this, _| {
            Ok(Value::Str(this_string_value(it, this, "valueOf")?))
        });
        self.set_native(&sp, "charAt", |it, this, args| {
            let s = this_str(it, this, "charAt")?;
            let i = to_integer_or_inf(it, &arg(args, 0))?;
            Ok(Value::Str(if i >= 0.0 && (i as usize) < s.len16() {
                s.slice_units(i as usize, i as usize + 1).into()
            } else {
                "".into()
            }))
        });
        self.set_native(&sp, "charCodeAt", |it, this, args| {
            let s = this_str(it, this, "charCodeAt")?;
            let i = to_integer_or_inf(it, &arg(args, 0))?;
            Ok(Value::Number(if i >= 0.0 {
                s.unit_at(i as usize).map_or(f64::NAN, f64::from)
            } else {
                f64::NAN
            }))
        });
        self.set_native(&sp, "indexOf", |it, this, args| {
            let (s, n) = (this_str(it, this, "indexOf")?, it.tostr(&arg(args, 0))?);
            let from = match arg(args, 1) {
                Value::Undefined => 0,
                v => it.tonum(&v)?.max(0.0) as usize,
            };
            Ok(Value::Number(
                find_units_with(&s, s.is_ascii_cached(), &n, from).map_or(-1.0, |u| u as f64),
            ))
        });
        self.set_native(&sp, "lastIndexOf", |it, this, args| {
            let (s, n) = (this_str(it, this, "lastIndexOf")?, it.tostr(&arg(args, 0))?);
            // a NaN position means "from the end" (+Infinity)
            let from = match arg(args, 1) {
                Value::Undefined => usize::MAX,
                v => match it.tonum(&v)? {
                    p if p.is_nan() => usize::MAX,
                    p => p.max(0.0) as usize,
                },
            };
            Ok(Value::Number(
                rfind_units_with(&s, s.is_ascii_cached(), &n, from).map_or(-1.0, |u| u as f64),
            ))
        });
        self.set_native(&sp, "includes", |it, this, args| {
            let s = this_str(it, this, "includes")?;
            if it.is_regexp_value(&arg(args, 0))? {
                return it.throw_error(
                    "TypeError",
                    "First argument to String.prototype.includes must not be a regular expression",
                );
            }
            let n = it.tostr(&arg(args, 0))?;
            let from = position_arg(it, &arg(args, 1), 0, s.len16())?;
            Ok(Value::Bool(
                find_units_with(&s, s.is_ascii_cached(), &n, from).is_some(),
            ))
        });
        self.set_native(&sp, "startsWith", |it, this, args| {
            let s = this_str(it, this, "startsWith")?;
            if it.is_regexp_value(&arg(args, 0))? {
                return it.throw_error(
                    "TypeError",
                    "First argument to String.prototype.startsWith must not be a regular expression",
                );
            }
            let n = it.tostr(&arg(args, 0))?;
            let from = unit_to_byte_with(&s, s.is_ascii_cached(), position_arg(it, &arg(args, 1), 0, s.len16())?);
            Ok(Value::Bool(s[from..].starts_with(&*n)))
        });
        self.set_native(&sp, "endsWith", |it, this, args| {
            let s = this_str(it, this, "endsWith")?;
            if it.is_regexp_value(&arg(args, 0))? {
                return it.throw_error(
                    "TypeError",
                    "First argument to String.prototype.endsWith must not be a regular expression",
                );
            }
            let n = it.tostr(&arg(args, 0))?;
            let end = position_arg(it, &arg(args, 1), s.len16(), s.len16())?;
            let head = &s[..unit_to_byte_with(&s, s.is_ascii_cached(), end)];
            Ok(Value::Bool(head.ends_with(&*n)))
        });
        self.set_native(&sp, "toUpperCase", |it, this, _| {
            Ok(Value::Str(
                this_str(it, this, "toUpperCase")?.to_uppercase().into(),
            ))
        });
        self.set_native(&sp, "toLowerCase", |it, this, _| {
            Ok(Value::Str(
                this_str(it, this, "toLowerCase")?.to_lowercase().into(),
            ))
        });
        self.set_native(&sp, "normalize", |it, this, args| {
            let s = this_str(it, this, "normalize")?;
            let form = match arg(args, 0) {
                Value::Undefined => "NFC".into(),
                v => it.tostr(&v)?,
            };
            let out = match &*form {
                "NFC" => icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
                    .normalize(&s)
                    .into_owned(),
                "NFD" => icu_normalizer::DecomposingNormalizerBorrowed::new_nfd()
                    .normalize(&s)
                    .into_owned(),
                "NFKC" => icu_normalizer::ComposingNormalizerBorrowed::new_nfkc()
                    .normalize(&s)
                    .into_owned(),
                "NFKD" => icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd()
                    .normalize(&s)
                    .into_owned(),
                _ => {
                    return it.throw_error(
                        "RangeError",
                        "The normalization form should be one of NFC, NFD, NFKC, NFKD.",
                    )
                }
            };
            Ok(Value::Str(out.into()))
        });
        self.set_native(&sp, "trim", |it, this, _| {
            Ok(Value::Str(
                this_str(it, this, "trim")?.trim_matches(js_ws).into(),
            ))
        });
        self.set_native(&sp, "trimStart", |it, this, _| {
            Ok(Value::Str(
                this_str(it, this, "trimStart")?
                    .trim_start_matches(js_ws)
                    .into(),
            ))
        });
        self.set_native(&sp, "trimEnd", |it, this, _| {
            Ok(Value::Str(
                this_str(it, this, "trimEnd")?
                    .trim_end_matches(js_ws)
                    .into(),
            ))
        });
        self.set_native(&sp, "repeat", |it, this, args| {
            let s = this_str(it, this, "repeat")?;
            let n = it.tonum(&arg(args, 0))?;
            let count = if n.is_nan() { 0.0 } else { n.trunc() };
            if s.is_empty() && count >= 0.0 && count.is_finite() {
                return Ok(Value::Str("".into()));
            }
            if !(0.0..1e9).contains(&count) {
                return it.throw_error(
                    "RangeError",
                    &format!("Invalid count value: {}", number_to_string(n)),
                );
            }
            Ok(Value::Str(s.repeat(count as usize).into()))
        });
        for (name, start) in [("padStart", true), ("padEnd", false)] {
            self.set_native(&sp, name, move |it, this, args| {
                let s = this_str(it, this, name)?;
                let target = it.tonum(&arg(args, 0))?.max(0.0) as usize;
                // the filler is converted only when padding happens
                let len = s.len16();
                if target <= len {
                    return Ok(Value::Str(s));
                }
                let fill: JsStr = match arg(args, 1) {
                    Value::Undefined => " ".into(),
                    v => it.tostr(&v)?,
                };
                if fill.is_empty() {
                    return Ok(Value::Str(s));
                }
                // counted in UTF-16 units: an astral filler char contributes both surrogate halves
                let pad: Vec<u16> = str_units(&fill)
                    .into_iter()
                    .cycle()
                    .take(target - len)
                    .collect();
                let body = str_units(&s);
                let joined = if start {
                    [pad, body].concat()
                } else {
                    [body, pad].concat()
                };
                Ok(Value::Str(units_str(&joined).into()))
            });
        }
        self.set_native(&sp, "slice", |it, this, args| {
            let s = this_str(it, this, "slice")?;
            let (from, to) = it.range(args, s.len16())?;
            Ok(Value::Str(s.slice_units(from, to).into()))
        });
        self.set_native(&sp, "substring", |it, this, args| {
            let s = this_str(it, this, "substring")?;
            let n_units = s.len16();
            let a = position_arg(it, &arg(args, 0), 0, n_units)?;
            let b = position_arg(it, &arg(args, 1), n_units, n_units)?;
            let (from, to) = (a.min(b), a.max(b));
            Ok(Value::Str(s.slice_units(from, to).into()))
        });
        self.set_native(&sp, "substr", |it, this, args| {
            let s = this_str(it, this, "substr")?;
            let total = s.len16();
            // ToIntegerOrInfinity first: -1.1 counts from the end as -1, and -0.5 as 0
            let n = it.tonum(&arg(args, 0))?;
            let n = if n.is_nan() { 0.0 } else { n.trunc() };
            let from = if n < 0.0 {
                (total as f64 + n).max(0.0) as usize
            } else {
                (n as usize).min(total)
            };
            let len = match arg(args, 1) {
                Value::Undefined => total - from,
                v => {
                    let l = it.tonum(&v)?;
                    let l = if l.is_nan() { 0.0 } else { l.trunc() };
                    (l.max(0.0) as usize).min(total - from)
                }
            };
            Ok(Value::Str(s.slice_units(from, from + len).into()))
        });
        self.set_native(&sp, "concat", |it, this, args| {
            let mut s = this_str(it, this, "concat")?.to_string();
            for v in args {
                let t = it.tostr(v)?;
                push_joined(&mut s, &t);
            }
            Ok(Value::Str(s.into()))
        });
        self.set_native(&sp, "localeCompare", |it, this, args| {
            let (a, b) = (
                this_str(it, this, "localeCompare")?,
                it.tostr(&arg(args, 0))?,
            );
            // canonically equivalent strings compare equal: collate their NFC forms
            let nfc = |s: &JsStr| -> String {
                if s.is_ascii() {
                    s.to_string()
                } else {
                    icu_normalizer::ComposingNormalizerBorrowed::new_nfc()
                        .normalize(s)
                        .into_owned()
                }
            };
            Ok(Value::Number(match collate(&nfc(&a), &nfc(&b)) {
                std::cmp::Ordering::Less => -1.0,
                std::cmp::Ordering::Equal => 0.0,
                std::cmp::Ordering::Greater => 1.0,
            }))
        });
        self.set_native(&sp, "replace", |it, this, args| {
            let (pat, rep) = (arg(args, 0), arg(args, 1));
            if let Some(r) = it.string_symbol_dispatch("replace", this, "replace", &pat, &[rep])? {
                return Ok(r);
            }
            let args = it.regexp_as_string_arg(args, "replace")?;
            it.string_replace(this, &args, false)
        });
        self.set_native(&sp, "replaceAll", |it, this, args| {
            let (pat, rep) = (arg(args, 0), arg(args, 1));
            if let Some(r) =
                it.string_symbol_dispatch("replaceAll", this, "replace", &pat, &[rep])?
            {
                return Ok(r);
            }
            let args = it.regexp_as_string_arg(args, "replace")?;
            it.string_replace(this, &args, true)
        });
        self.set_native(&sp, "match", |it, this, args| {
            if let Some(r) =
                it.string_symbol_dispatch("match", this, "match", &arg(args, 0), &[])?
            {
                return Ok(r);
            }
            let s = this_str(it, this, "match")?;
            let pat = arg(args, 0);
            if let Some(r) = it.invoke_created_regexp(&pat, &s, "match")? {
                return Ok(r);
            }
            let (ro, re) = match it.regexp_of(&pat) {
                Some(x) => x,
                None => {
                    let src = if matches!(pat, Value::Undefined) {
                        "(?:)".into()
                    } else {
                        it.tostr(&pat)?
                    };
                    let r = it.new_regexp(&src, "")?;
                    it.regexp_of(&r).unwrap()
                }
            };
            if regexp_flags(&ro).contains('g') {
                let all = it.regexp_all(&ro, &re, &s)?;
                if all.is_empty() {
                    return Ok(Value::Null);
                }
                let mut out = Vec::new();
                for m in all {
                    out.push(it.get(&m, "0")?);
                }
                return Ok(it.array(out));
            }
            it.regexp_exec(&ro, &re, &s)
        });
        self.set_native(&sp, "search", |it, this, args| {
            if let Some(r) =
                it.string_symbol_dispatch("search", this, "search", &arg(args, 0), &[])?
            {
                return Ok(r);
            }
            let s = this_str(it, this, "search")?;
            let pat = arg(args, 0);
            if let Some(r) = it.invoke_created_regexp(&pat, &s, "search")? {
                return Ok(r);
            }
            let (ro, re) = match it.regexp_of(&pat) {
                Some(x) => x,
                None => {
                    let src: JsStr = if matches!(pat, Value::Undefined) {
                        "(?:)".into()
                    } else {
                        it.tostr(&pat)?
                    };
                    let r = it.new_regexp(&src, "")?;
                    it.regexp_of(&r).unwrap()
                }
            };
            // a non-unicode pattern is compiled over UTF-16 units: search the pair-split text
            let s = rx_subject(&ro, &s);
            // a sticky regexp only matches at index 0
            let sticky = regexp_flags(&ro).contains('y');
            let m = re.find(&s).filter(|m| !sticky || m.start() == 0);
            if let Some(m) = &m {
                it.record_match(&s, m);
            }
            Ok(Value::Number(
                m.map_or(-1.0, |m| byte_to_unit(&s, m.start()) as f64),
            ))
        });
        self.set_native(&sp, "split", |it, this, args| {
            let (sep0, lim0) = (arg(args, 0), arg(args, 1));
            if let Some(r) = it.string_symbol_dispatch("split", this, "split", &sep0, &[lim0])? {
                return Ok(r);
            }
            let s = this_str(it, this, "split")?;
            let sep = arg(args, 0);
            // the splitter (the matcher as it is now) is fixed before the limit's coercion can recompile it
            let rx = it.regexp_of(&sep);
            // ToUint32(limit), converted before the separator (V8 order)
            let limit = match arg(args, 1) {
                Value::Undefined => usize::MAX,
                v => to_int32(it.tonum(&v)?) as u32 as usize,
            };
            let mut parts: Vec<Value> = Vec::new();
            if let Some((ro, re)) = rx {
                let orig = s.clone();
                let s = rx_subject(&ro, &orig);
                let joined = s.len() != orig.len();
                let part = |x: &str| {
                    if joined {
                        Value::str(&join_astral_pairs(x))
                    } else {
                        Value::str(x)
                    }
                };
                if s.is_empty() {
                    if re.find(&s).is_none() {
                        parts.push(Value::Str(s.clone()));
                    }
                } else {
                    let (mut p, mut q) = (0usize, 0usize);
                    while q < s.len() {
                        let Some(m) = find_first(&re, &s, q) else {
                            break;
                        };
                        let (st, e) = (m.start(), m.end());
                        if st >= s.len() {
                            break;
                        }
                        if e == p {
                            q = st.max(q) + s[st.max(q)..].chars().next().map_or(1, char::len_utf8);
                            continue;
                        }
                        it.record_match(&s, &m);
                        parts.push(part(&s[p..st]));
                        for gr in m.groups().skip(1) {
                            parts.push(gr.map_or(Value::Undefined, |r| part(&s[r])));
                        }
                        p = e;
                        q = e;
                    }
                    let last = p;
                    parts.push(part(&s[last..]));
                }
            } else if matches!(sep, Value::Undefined) {
                parts.push(Value::Str(s.clone()));
            } else {
                let sep = it.tostr(&sep)?;
                if sep.is_empty() {
                    parts.extend(
                        str_units(&s)
                            .iter()
                            .map(|u| Value::Str(units_str(&[*u]).into())),
                    );
                } else {
                    parts.extend(s.split(&*sep).map(Value::str));
                }
            }
            parts.truncate(limit);
            Ok(it.array(parts))
        });

        // ----- RegExp -----
        let rp = self.regexp_proto.clone();
        let me: Rc<std::cell::OnceCell<std::rc::Weak<ObjData>>> = Rc::default();
        let me_c = me.clone();
        let regexp = self.native(move |it, _, args| {
            let (pattern, flags) = (arg(args, 0), arg(args, 1));
            // IsRegExp(pattern): a defined `Symbol.match` decides, else the object's own [[RegExpMatcher]]
            let is_re = match &pattern {
                Value::Object(_) => {
                    let key = it.well_known_key("match");
                    match it.get(&pattern, &key)? {
                        Value::Undefined => it.regexp_of(&pattern).is_some(),
                        m => m.truthy(),
                    }
                }
                _ => false,
            };
            if it.rt.native_nt.is_none() && is_re && matches!(flags, Value::Undefined) {
                // called as a function: a RegExp built by this very constructor is returned as is
                let ctor = it.get(&pattern, "constructor")?;
                if let (Value::Object(c), Some(m)) =
                    (&ctor, me_c.get().and_then(std::rc::Weak::upgrade))
                {
                    if Rc::ptr_eq(c, &m) {
                        return Ok(pattern);
                    }
                }
            }
            let (p, f) = match &pattern {
                Value::Object(_) if it.regexp_of(&pattern).is_some() => {
                    let po = it.regexp_of(&pattern).map(|(o, _)| o).expect("checked");
                    let src = match find_own(&po, "@@source") {
                        Some((Slot::Data(v), _)) => v,
                        _ => Value::Undefined,
                    };
                    let f = match flags {
                        Value::Undefined => Value::Str(regexp_flags(&po)),
                        v => v,
                    };
                    (src, f)
                }
                Value::Object(_) if is_re => {
                    let src = it.get(&pattern, "source")?;
                    let f = match flags {
                        Value::Undefined => it.get(&pattern, "flags")?,
                        v => v,
                    };
                    (src, f)
                }
                _ => (pattern, flags),
            };
            let src = match p {
                Value::Undefined => "(?:)".into(),
                v => it.tostr(&v)?,
            };
            let flags = match f {
                Value::Undefined => "".into(),
                v => it.tostr(&v)?,
            };
            it.new_regexp(&src, &flags)
        });
        if let Value::Object(o) = &regexp {
            let _ = me.set(Rc::downgrade(o));
        }
        if let Value::Object(o) = &regexp {
            put_hidden(o, "prototype", Value::Object(rp.clone()));
            put_hidden(&rp, "constructor", regexp.clone());
            self.install_legacy_statics(o);
        }
        g.declare("RegExp", regexp, true);
        self.set_native(&rp, "exec", |it, this, args| {
            let Some((ro, re)) = it.regexp_of(this) else {
                return it.throw_error("TypeError", "exec called on incompatible receiver");
            };
            // ToString runs user code and comes after the receiver check
            let s = it.tostr(&arg(args, 0))?;
            it.regexp_exec(&ro, &re, &s)
        });
        self.set_native(&rp, "test", |it, this, args| {
            let Some((ro, re)) = it.regexp_of(this) else {
                return it.throw_error("TypeError", "test called on incompatible receiver");
            };
            let s = it.tostr(&arg(args, 0))?;
            Ok(Value::Bool(!matches!(
                it.regexp_exec(&ro, &re, &s)?,
                Value::Null
            )))
        });
        self.set_native(&rp, "toString", |it, this, _| {
            let (s, f) = (it.get(this, "source")?, it.get(this, "flags")?);
            Ok(Value::Str(
                format!("/{}/{}", it.to_str(&s), it.to_str(&f)).into(),
            ))
        });
        self.install_regexp_proto_accessors(&rp);
        self.set_native(&rp, "compile", |it, this, args| {
            let Some((ro, _)) = it.regexp_of(this) else {
                return it.throw_error(
                    "TypeError",
                    "Method RegExp.prototype.compile called on incompatible receiver",
                );
            };
            // legacy RegExp features: only a regexp of this realm can be recompiled
            let own = if it.is_vm {
                crate::vm::tag_of(it.realm_id)
            } else {
                0
            };
            if ro.realm_tag.get() != own {
                return it.throw_error(
                    "TypeError",
                    "Method RegExp.prototype.compile called on a RegExp of another realm",
                );
            }
            // a subclass instance has no legacy features: only the realm's own RegExp.prototype counts
            if !matches!(&*ro.proto.borrow(), Some(p) if Rc::ptr_eq(p, &it.regexp_proto)) {
                return it.throw_error(
                    "TypeError",
                    "Method RegExp.prototype.compile called on a RegExp subclass instance",
                );
            }
            let pattern = arg(args, 0);
            let (src, flags) = match it.regexp_of(&pattern) {
                Some((po, _)) => {
                    if !matches!(arg(args, 1), Value::Undefined) {
                        return it.throw_error(
                            "TypeError",
                            "Cannot supply flags when constructing one RegExp from another",
                        );
                    }
                    let src = it.get(&pattern, "source")?;
                    (it.to_str(&src).to_string(), regexp_flags(&po).to_string())
                }
                None => {
                    let src = match pattern {
                        Value::Undefined => "(?:)".to_string(),
                        v => it.tostr(&v)?.to_string(),
                    };
                    let flags = match arg(args, 1) {
                        Value::Undefined => "".to_string(),
                        v => it.tostr(&v)?.to_string(),
                    };
                    (src, flags)
                }
            };
            let re = it.compile_regex(&src, &flags)?;
            *ro.kind.borrow_mut() = Kind::RegExp(re);
            put_hidden(&ro, "@@source", Value::str(&escape_regexp_source(&src)));
            put_hidden(&ro, "@@flags", Value::str(&canonical_flags(&flags)));
            // RegExpInitialize's `Set(obj, "lastIndex", 0, true)`: a read-only lastIndex throws after the update
            it.set_last_index(&ro, 0.0)?;
            Ok(this.clone())
        });

        // ----- Number / Boolean / globals -----
        let number = self.native(|it, _, args| {
            Ok(Value::Number(if args.is_empty() {
                0.0
            } else {
                it.tonum_numeric(&args[0])?
            }))
        });
        if let Value::Object(o) = &number {
            put_with(
                o,
                "MAX_SAFE_INTEGER",
                Value::Number(9007199254740991.0),
                false,
                false,
                false,
            );
            put_with(
                o,
                "MIN_SAFE_INTEGER",
                Value::Number(-9007199254740991.0),
                false,
                false,
                false,
            );
            put_with(
                o,
                "EPSILON",
                Value::Number(f64::EPSILON),
                false,
                false,
                false,
            );
            put_with(o, "MAX_VALUE", Value::Number(f64::MAX), false, false, false);
            put_with(
                o,
                "POSITIVE_INFINITY",
                Value::Number(f64::INFINITY),
                false,
                false,
                false,
            );
            put_with(
                o,
                "NEGATIVE_INFINITY",
                Value::Number(f64::NEG_INFINITY),
                false,
                false,
                false,
            );
            put_with(o, "NaN", Value::Number(f64::NAN), false, false, false);
            self.set_native(o, "isInteger", |_, _, args| {
                Ok(Value::Bool(
                    matches!(arg(args, 0), Value::Number(n) if n.is_finite() && n.fract() == 0.0),
                ))
            });
            self.set_native(o, "isSafeInteger", |_, _, args| Ok(Value::Bool(matches!(arg(args, 0), Value::Number(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9007199254740991.0))));
            self.set_native(o, "isFinite", |_, _, args| {
                Ok(Value::Bool(
                    matches!(arg(args, 0), Value::Number(n) if n.is_finite()),
                ))
            });
            self.set_native(o, "isNaN", |_, _, args| {
                Ok(Value::Bool(
                    matches!(arg(args, 0), Value::Number(n) if n.is_nan()),
                ))
            });
        }
        if let Value::Object(o) = &number {
            put_hidden(o, "prototype", Value::Object(self.number_proto.clone()));
            put_hidden(&self.number_proto.clone(), "constructor", number.clone());
        }
        if let Value::Object(o) = &number {
            put_hidden(o, "@@wrap", Value::Bool(true));
        }
        g.declare("Number", number, true);
        self.set_native(&self.number_proto.clone(), "toString", |it, this, args| {
            let n = this_number_value(it, this, "toString")?;
            let radix = match arg(args, 0) {
                Value::Undefined => 10.0,
                v => to_integer_or_inf(it, &v)?,
            };
            if !(2.0..=36.0).contains(&radix) {
                return it.throw_error(
                    "RangeError",
                    "toString() radix argument must be between 2 and 36",
                );
            }
            let radix = radix as u32;
            if radix == 10 || !n.is_finite() || n.fract() != 0.0 {
                return Ok(Value::Str(number_to_string(n).into()));
            }
            let (neg, mut v) = (n < 0.0, n.abs() as u64);
            let mut digits = Vec::new();
            while v > 0 {
                digits.push(std::char::from_digit((v % radix as u64) as u32, radix).unwrap_or('0'));
                v /= radix as u64;
            }
            if digits.is_empty() {
                digits.push('0');
            }
            if neg {
                digits.push('-');
            }
            Ok(Value::Str(digits.iter().rev().collect::<String>().into()))
        });
        self.set_native(&self.number_proto.clone(), "valueOf", |it, this, _| {
            Ok(Value::Number(this_number_value(it, this, "valueOf")?))
        });
        self.set_native(&self.bool_proto.clone(), "toString", |it, this, _| {
            let b = match this {
                Value::Bool(b) => Some(*b),
                Value::Object(o) => match &*o.kind.borrow() {
                    Kind::Wrapper(Value::Bool(b)) => Some(*b),
                    _ => None,
                },
                _ => None,
            };
            match b {
                Some(b) => Ok(Value::str(if b { "true" } else { "false" })),
                None => it.throw_error(
                    "TypeError",
                    "Boolean.prototype.toString requires that 'this' be a Boolean",
                ),
            }
        });
        // thisBooleanValue: a boolean, or a Boolean wrapper; anything else is a TypeError
        self.set_native(&self.bool_proto.clone(), "valueOf", |it, this, _| {
            let b = match this {
                Value::Bool(b) => Some(*b),
                Value::Object(o) => match &*o.kind.borrow() {
                    Kind::Wrapper(Value::Bool(b)) => Some(*b),
                    _ => None,
                },
                _ => None,
            };
            match b {
                Some(b) => Ok(Value::Bool(b)),
                None => it.throw_error(
                    "TypeError",
                    "Boolean.prototype.valueOf requires that 'this' be a Boolean",
                ),
            }
        });
        let boolean = self.native(|_, _, args| Ok(Value::Bool(arg(args, 0).truthy())));
        if let Value::Object(o) = &boolean {
            put_hidden(o, "prototype", Value::Object(self.bool_proto.clone()));
            put_hidden(&self.bool_proto.clone(), "constructor", boolean.clone());
        }
        if let Value::Object(o) = &boolean {
            put_hidden(o, "@@wrap", Value::Bool(true));
        }
        g.declare("Boolean", boolean, true);
        g.declare(
            "isNaN",
            self.native(|it, _, args| Ok(Value::Bool(it.tonum(&arg(args, 0))?.is_nan()))),
            true,
        );
        g.declare(
            "isFinite",
            self.native(|it, _, args| Ok(Value::Bool(it.tonum(&arg(args, 0))?.is_finite()))),
            true,
        );
        let parse_float = self.native(|it, _, args| {
            let s = it.try_to_str(&arg(args, 0))?;
            let t = s.trim_start();
            let mut end = 0;
            let mut best = f64::NAN;
            for (i, c) in t.char_indices() {
                end = i + c.len_utf8();
                if let Ok(v) = t[..end].parse::<f64>() {
                    if !t[..end].contains(|c: char| c.is_alphabetic() && c != 'e' && c != 'E') {
                        best = v;
                    }
                }
            }
            let _ = end;
            if best.is_nan() {
                for (word, v) in [
                    ("Infinity", f64::INFINITY),
                    ("+Infinity", f64::INFINITY),
                    ("-Infinity", f64::NEG_INFINITY),
                ] {
                    if t.starts_with(word) {
                        return Ok(Value::Number(v));
                    }
                }
            }
            Ok(Value::Number(best))
        });
        g.declare("parseFloat", parse_float.clone(), true);
        if let Value::Object(n) = g
            .vars
            .borrow()
            .get("Number")
            .map(|b| b.value.clone())
            .unwrap_or(Value::Undefined)
        {
            put_hidden(&n, "parseFloat", parse_float);
        }
        let parse_int = self.native(|it, _, args| {
            let s = it.tostr(&arg(args, 0))?;
            let mut radix = match arg(args, 1) {
                Value::Undefined => 0,
                v => crate::to_int32(it.tonum(&v)?) as u32,
            };
            let t = s.trim();
            let (neg, t) = match t.strip_prefix('-') {
                Some(r) => (true, r),
                None => (false, t.strip_prefix('+').unwrap_or(t)),
            };
            let mut t = t;
            if (radix == 0 || radix == 16) && (t.starts_with("0x") || t.starts_with("0X")) {
                t = &t[2..];
                radix = 16;
            }
            let radix = if radix == 0 { 10 } else { radix };
            if !(2..=36).contains(&radix) {
                return Ok(Value::Number(f64::NAN));
            }
            let digits: String = t.chars().take_while(|c| c.is_digit(radix)).collect();
            if digits.is_empty() {
                return Ok(Value::Number(f64::NAN));
            }
            let v = digits.chars().fold(0f64, |acc, c| {
                acc * radix as f64 + c.to_digit(radix).unwrap() as f64
            });
            Ok(Value::Number(if neg { -v } else { v }))
        });
        g.declare("parseInt", parse_int.clone(), true);
        if let Value::Object(n) = g
            .vars
            .borrow()
            .get("Number")
            .map(|b| b.value.clone())
            .unwrap_or(Value::Undefined)
        {
            put_hidden(&n, "parseInt", parse_int);
        }
        g.declare("undefined", Value::Undefined, false);
        g.declare("NaN", Value::Number(f64::NAN), false);
        g.declare("Infinity", Value::Number(f64::INFINITY), false);

        // ----- Date (UTC only: no time zone support yet) -----
        let dp = self.plain();
        let date = self.native({
            let dp = dp.clone();
            move |it, this, args| {
                // `Date()` without `new` is the current time as a string
                if !std::mem::take(&mut it.rt.constructing) && it.rt.pending_nt.is_none() {
                    let o = new_obj(Some(dp.clone()), Kind::Plain);
                    put_hidden(&o, "__time", Value::Number(now_ms()));
                    let f = it.get(&Value::Object(o.clone()), "toString")?;
                    return it.call(&f, &Value::Object(o), &[]);
                }
                let t = match args {
                    [] => now_ms(),
                    [Value::Str(s)] => crate::date::parse_date(s),
                    [Value::Null] => 0.0,
                    [Value::Number(n)] => crate::date::clip(*n),
                    // one value of another kind: a Date's own time value, else ToPrimitive (default hint), where
                    // a string parses and anything else is a number (no user `getTime` is consulted)
                    [v] => {
                        if it.date_target(v) {
                            it.date_time(v)?
                        } else {
                            let p = match v {
                                Value::Object(_) if !crate::is_symbol_object(v) => {
                                    it.primitive_of(v, crate::extras::Hint::Default)?
                                }
                                _ => v.clone(),
                            };
                            match &p {
                                Value::Str(s) => crate::date::parse_date(s),
                                _ => crate::date::clip(it.tonum(&p)?),
                            }
                        }
                    }
                    parts => {
                        let n = parts.iter().map(|v| it.tonum(v)).collect::<R<Vec<f64>>>()?;
                        crate::date::local_from_parts(&n)
                    }
                };
                if matches!(this, Value::Object(_)) && it.date_target(this) {
                    put_hidden(
                        match this {
                            Value::Object(o) => o,
                            _ => unreachable!(),
                        },
                        "__time",
                        Value::Number(t),
                    );
                    return Ok(this.clone());
                }
                let o = new_obj(Some(dp.clone()), Kind::Plain);
                put_hidden(&o, "__time", Value::Number(t));
                Ok(Value::Object(o))
            }
        });
        if let Value::Object(d) = &date {
            put_hidden(d, "prototype", Value::Object(dp.clone()));
            put_hidden(&dp, "constructor", date.clone());
            self.set_native(d, "now", |_, _, _| Ok(Value::Number(now_ms())));
            self.set_native(d, "parse", |it, _, args| {
                Ok(Value::Number(crate::date::parse_date(
                    &it.tostr(&arg(args, 0))?,
                )))
            });
            self.set_native(d, "UTC", |it, _, args| {
                let n = args.iter().map(|v| it.tonum(v)).collect::<R<Vec<f64>>>()?;
                Ok(Value::Number(crate::date::utc_from_parts(&n)))
            });
        }
        g.declare("Date", date, true);
        for (name, f) in [
            ("getTime", 0u8),
            ("valueOf", 0),
            ("getUTCFullYear", 1),
            ("getUTCMonth", 2),
            ("getUTCDate", 3),
            ("getUTCDay", 4),
            ("getUTCHours", 5),
            ("getUTCMinutes", 6),
            ("getUTCSeconds", 7),
            ("getUTCMilliseconds", 8),
        ] {
            self.set_native(&dp, name, move |it, this, _| {
                let t = it.date_time(this)?;
                if t.is_nan() {
                    return Ok(Value::Number(f64::NAN));
                }
                let days = (t / 86_400_000.0).floor();
                let ms_in_day = t - days * 86_400_000.0;
                let (y, m, d) = civil_from_days(days as i64);
                Ok(Value::Number(match f {
                    0 => t,
                    1 => y as f64,
                    2 => (m - 1) as f64,
                    3 => d as f64,
                    4 => ((days as i64 + 4).rem_euclid(7)) as f64,
                    5 => (ms_in_day / 3_600_000.0).floor(),
                    6 => ((ms_in_day / 60_000.0).floor()) % 60.0,
                    7 => ((ms_in_day / 1000.0).floor()) % 60.0,
                    _ => ms_in_day % 1000.0,
                }))
            });
        }
        self.set_native(&dp, "toISOString", |it, this, _| {
            let t = it.date_time(this)?;
            if t.is_nan() {
                return it.throw_error("RangeError", "Invalid time value");
            }
            let days = (t / 86_400_000.0).floor();
            let r = t - days * 86_400_000.0;
            let (y, m, d) = civil_from_days(days as i64);
            // years outside 0..=9999 are signed six-digit years
            let ys = if (0..=9999).contains(&y) {
                format!("{y:04}")
            } else {
                format!("{}{:06}", if y < 0 { '-' } else { '+' }, y.abs())
            };
            Ok(Value::Str(
                format!(
                    "{ys}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
                    (r / 3_600_000.0).floor(),
                    ((r / 60_000.0).floor()) % 60.0,
                    ((r / 1000.0).floor()) % 60.0,
                    r % 1000.0
                )
                .into(),
            ))
        });
        self.install_date_extras(&dp);
        self.set_native(&dp, "toJSON", |it, this, _| {
            it.require_object_coercible(this)?;
            // a non-finite time value has no ISO text: `null`, not toISOString's RangeError
            if let Value::Number(n) = it.primitive_of(this, crate::extras::Hint::Number)? {
                if !n.is_finite() {
                    return Ok(Value::Null);
                }
            }
            let f = it.get(this, "toISOString")?;
            it.call(&f, this, &[])
        });

        // ----- JSON -----
        let json = self.plain();
        self.install_json(&json);
        g.declare("JSON", Value::Object(json), true);
    }
}

impl Interp {
    /// `Object.defineProperty(target, key, desc)`: a Proxy target runs its `defineProperty` trap (or defines on
    /// its target), anything else defines directly.
    /// `ObjectDefineProperties`: `ToObject(props)`, every descriptor is read first, then each is defined in order.
    fn define_properties(&mut self, target: &Value, props: &Value) -> R<()> {
        self.require_object_coercible(props)?;
        // a Proxy source: every own key (symbols included, in [[OwnPropertyKeys]] order), each descriptor then its value
        if let Value::Object(po) = props {
            if matches!(&*po.kind.borrow(), Kind::Proxy(_)) {
                let all = self.proxy_own_keys(po, false)?.unwrap_or_default();
                let mut descs = Vec::new();
                for k in all {
                    if self.own_enumerable(props, &k)? {
                        let key = self.key_of(&k);
                        let d = self.get(props, &key)?;
                        descs.push((k, d));
                    }
                }
                for (key, d) in descs {
                    self.define_through_proxy(target, &key, &d)?;
                }
                return Ok(());
            }
        }
        let keys: Vec<_> = self
            .own_keys_checked(props)?
            .into_iter()
            .chain(self.own_enumerable_symbol_keys(props))
            .collect();
        let mut descs = Vec::with_capacity(keys.len());
        for k in keys {
            let d = self.get(props, &k)?;
            descs.push((self.key_value(&k), d));
        }
        for (key, d) in descs {
            self.define_through_proxy(target, &key, &d)?;
        }
        Ok(())
    }

    fn define_through_proxy(&mut self, target: &Value, key: &Value, desc: &Value) -> R<()> {
        if !matches!(target, Value::Object(_)) {
            return self.throw_error("TypeError", "Object.defineProperty called on non-object");
        }
        // ToPropertyKey: an object key runs its toString / valueOf
        let key_text = self.prop_key(key)?;
        if let Value::Object(po) = target {
            if matches!(&*po.kind.borrow(), Kind::Proxy(_)) {
                if !self.proxy_define(po, &key_text, desc)? {
                    return self.throw_error(
                        "TypeError",
                        &format!("'defineProperty' on proxy: trap returned falsish for property '{key_text}'"),
                    );
                }
                return Ok(());
            }
        }
        self.define_property(target, &key_text, desc)?;
        Ok(())
    }
}

pub(crate) fn json_quote(s: &str, out: &mut String) {
    out.push('"');
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) >= LONE => {
                // a split real pair is well-formed text: kept as is; any other lone unit is escaped
                let u = c as u32 - LONE + 0xD800;
                match it.peek().copied() {
                    Some(n)
                        if (0xD800..0xDC00).contains(&u)
                            && (LONE + 0x400..LONE + 0x800).contains(&(n as u32)) =>
                    {
                        out.push(c);
                        out.push(n);
                        it.next();
                    }
                    _ => out.push_str(&format!("\\u{u:04x}")),
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Latin base letter of an accented character (`é` -> `e`), plus whether it was accented.
fn fold_accent(c: char) -> (char, bool) {
    let base = match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è'..='ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì'..='ï' | 'ī' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' => 'o',
        'ù'..='ü' | 'ū' | 'ů' => 'u',
        'ý' | 'ÿ' => 'y',
        'ś' | 'š' => 's',
        'ź' | 'ż' | 'ž' => 'z',
        _ => return (c, false),
    };
    (base, true)
}

/// Approximation of the ICU root collation (`localeCompare`): punctuation < digits < letters;
/// letters by base letter, then accents, then lower case before upper case.
// ponytail: Latin only; full UCA tables would need icu_collator.
pub(crate) fn collate(a: &str, b: &str) -> std::cmp::Ordering {
    fn class(c: char) -> u8 {
        if c.is_whitespace() {
            0
        } else if c.is_alphabetic() {
            3
        } else if c.is_numeric() {
            2
        } else {
            1
        }
    }
    fn primary(s: &str) -> Vec<(u8, char)> {
        s.chars()
            .map(|c| {
                let lower = c.to_lowercase().next().unwrap_or(c);
                let (base, _) = fold_accent(lower);
                (class(c), base)
            })
            .collect()
    }
    let accents = |s: &str| -> Vec<bool> {
        s.chars()
            .map(|c| fold_accent(c.to_lowercase().next().unwrap_or(c)).1)
            .collect()
    };
    let case = |s: &str| -> Vec<bool> { s.chars().map(|c| c.is_uppercase()).collect() };
    primary(a)
        .cmp(&primary(b))
        .then_with(|| accents(a).cmp(&accents(b)))
        .then_with(|| case(a).cmp(&case(b)))
}

/// Marks this realm's `Error.prototype` (after the prelude defined `Error`). Every realm marks its own, so an
/// error made in a `node:vm` context is an error for the host too, as in Node ([[ErrorData]] is per object).
pub(crate) fn mark_error_proto(it: &mut Interp) {
    let Some(ctor) = it.lookup(&it.global.clone(), "Error") else {
        return;
    };
    if let Ok(Value::Object(proto)) = it.get(&ctor, "prototype") {
        proto.error_proto.set(1);
    }
    // a NativeError prototype inherits from Error.prototype but has no [[ErrorData]] itself
    for name in [
        "EvalError",
        "RangeError",
        "ReferenceError",
        "SyntaxError",
        "TypeError",
        "URIError",
    ] {
        let Some(c) = it.lookup(&it.global.clone(), name) else {
            continue;
        };
        if let Ok(Value::Object(proto)) = it.get(&c, "prototype") {
            proto.error_proto.set(2);
        }
    }
}

/// Whether `o` inherits from some realm's `Error.prototype` (a subclass or a native error type alike).
/// `thisNumberValue`: a Number, or a Number wrapper; anything else is a TypeError.
pub(crate) fn this_number_value(it: &mut Interp, this: &Value, method: &str) -> R<f64> {
    match this {
        Value::Number(n) => Ok(*n),
        Value::Object(o) => {
            if let Kind::Wrapper(Value::Number(n)) = &*o.kind.borrow() {
                return Ok(*n);
            }
            it.throw_error(
                "TypeError",
                &format!("Number.prototype.{method} requires that 'this' be a Number"),
            )
        }
        _ => it.throw_error(
            "TypeError",
            &format!("Number.prototype.{method} requires that 'this' be a Number"),
        ),
    }
}

/// `ToIntegerOrInfinity(v)` (abrupt completions of `ToNumber` propagate).
pub(crate) fn to_integer_or_inf(it: &mut Interp, v: &Value) -> R<f64> {
    let n = it.tonum(v)?;
    Ok(if n.is_nan() { 0.0 } else { n.trunc() })
}

pub(crate) fn is_error_instance(o: &Obj) -> bool {
    if o.error_proto.get() == 2 {
        return false;
    }
    let mut cur = o.proto.borrow().clone();
    while let Some(c) = cur {
        if c.error_proto.get() != 0 {
            return true;
        }
        cur = c.proto.borrow().clone();
    }
    false
}

impl Interp {
    /// Native `Array.prototype` iteration methods (they replace the self-hosted prelude versions: a
    /// callback loop in the evaluator costs several interpreted calls per element).
    pub(crate) fn install_array_iteration(&mut self) {
        let ap = self.array_proto.clone();
        // ToObject(this): null and undefined throw, a primitive is boxed (callbacks receive the object)
        fn this_object(it: &mut Interp, this: &Value, method: &str) -> R<Value> {
            match this {
                Value::Undefined | Value::Null => it.throw_error(
                    "TypeError",
                    &format!("Array.prototype.{method} called on null or undefined"),
                ),
                Value::Object(_) if !crate::is_symbol_object(this) => Ok(this.clone()),
                p => Ok(Value::Object(it.box_primitive(p.clone()))),
            }
        }
        // LengthOfArrayLike: ToLength of `length`, converted fallibly
        fn length_of(it: &mut Interp, this: &Value) -> R<usize> {
            if let Value::Object(o) = this {
                if let Kind::Array(items) = &*o.kind.borrow() {
                    return Ok(crate::array_length(o, items.len()) as usize);
                }
            }
            let l = it.get(this, "length")?;
            let n = it.tonum(&l)?;
            Ok(if n.is_nan() {
                0.0
            } else {
                n.trunc().clamp(0.0, 9007199254740991.0)
            } as usize)
        }
        // an element still present at index `i` (the callback may have shrunk the array). An accessor or
        // attribute element (side table) is present and read live through `get_index`.
        fn element(it: &mut Interp, this: &Value, i: usize) -> R<Option<Value>> {
            if let Value::Object(o) = this {
                let own = match &*o.kind.borrow() {
                    Kind::Array(items) => {
                        if let Some(v) = items.get(i).filter(|v| !matches!(v, Value::Hole)) {
                            return Ok(Some(v.clone()));
                        }
                        crate::array_has_index(o, items, i)
                    }
                    _ => false,
                };
                // an own side-table element is read live; anything else is a HasProperty over the whole chain
                if !own && !it.has_property(this, &i.to_string())? {
                    return Ok(None);
                }
            }
            Ok(Some(it.get_index(this, i)?))
        }
        fn callback(it: &mut Interp, f: &Value, method: &str) -> R<()> {
            if f.is_callable() {
                return Ok(());
            }
            let shown = it.inspect(f, false);
            // Node's message stays the default; the method tag is opt-in for diagnosing hono's failure.
            let tag = if std::env::var("THAW_JS_TRACE_CALLBACK").as_deref() == Ok("1") {
                format!(" [Array.prototype.{method}]")
            } else {
                String::new()
            };
            it.throw_error("TypeError", &format!("{shown} is not a function{tag}"))
        }
        self.set_native(&ap, "forEach", |it, this, args| {
            let (f, t) = (arg(args, 0), arg(args, 1));
            let this = &this_object(it, this, "forEach")?;
            let len = length_of(it, this)?;
            callback(it, &f, "forEach")?;
            for i in 0..len {
                if let Some(v) = element(it, this, i)? {
                    it.call(&f, &t, &[v, Value::Number(i as f64), this.clone()])?;
                }
            }
            Ok(Value::Undefined)
        });
        self.set_native(&ap, "map", |it, this, args| {
            let (f, t) = (arg(args, 0), arg(args, 1));
            let this = &this_object(it, this, "map")?;
            let len = length_of(it, this)?;
            callback(it, &f, "map")?;
            let species = it.array_species_create(this, len)?;
            if species.is_none() && len >= MAX_DENSE_ARRAY_LEN {
                return it.throw_error("RangeError", "Invalid array length");
            }
            let mut out = Vec::new();
            for i in 0..len {
                if let Some(v) = element(it, this, i)? {
                    let r = it.call(&f, &t, &[v, Value::Number(i as f64), this.clone()])?;
                    match &species {
                        Some(a) => it.create_data_index(a, i, r)?,
                        None => {
                            out.resize(i, Value::Hole);
                            out.push(r);
                        }
                    }
                }
            }
            if let Some(a) = species {
                return Ok(a);
            }
            out.resize(len, Value::Hole);
            Ok(it.array(out))
        });
        self.set_native(&ap, "filter", |it, this, args| {
            let (f, t) = (arg(args, 0), arg(args, 1));
            let this = &this_object(it, this, "filter")?;
            let len = length_of(it, this)?;
            callback(it, &f, "filter")?;
            let species = it.array_species_create(this, 0)?;
            let mut out = Vec::new();
            let mut to = 0;
            for i in 0..len {
                if let Some(v) = element(it, this, i)? {
                    if it
                        .call(&f, &t, &[v.clone(), Value::Number(i as f64), this.clone()])?
                        .truthy()
                    {
                        match &species {
                            Some(a) => it.create_data_index(a, to, v)?,
                            None => out.push(v),
                        }
                        to += 1;
                    }
                }
            }
            match species {
                Some(a) => Ok(a),
                None => Ok(it.array(out)),
            }
        });
        for (name, stop_on) in [("some", true), ("every", false)] {
            self.set_native(&ap, name, move |it, this, args| {
                let (f, t) = (arg(args, 0), arg(args, 1));
                let this = &this_object(it, this, name)?;
                let len = length_of(it, this)?;
                callback(it, &f, name)?;
                for i in 0..len {
                    if let Some(v) = element(it, this, i)? {
                        if it
                            .call(&f, &t, &[v, Value::Number(i as f64), this.clone()])?
                            .truthy()
                            == stop_on
                        {
                            return Ok(Value::Bool(stop_on));
                        }
                    }
                }
                Ok(Value::Bool(!stop_on))
            });
        }
        for (name, want_index) in [("find", false), ("findIndex", true)] {
            self.set_native(&ap, name, move |it, this, args| {
                let (f, t) = (arg(args, 0), arg(args, 1));
                let this = &this_object(it, this, name)?;
                let len = length_of(it, this)?;
                callback(it, &f, name)?;
                for i in 0..len {
                    let v = element(it, this, i)?.unwrap_or(Value::Undefined);
                    if it
                        .call(&f, &t, &[v.clone(), Value::Number(i as f64), this.clone()])?
                        .truthy()
                    {
                        return Ok(if want_index {
                            Value::Number(i as f64)
                        } else {
                            v
                        });
                    }
                }
                Ok(if want_index {
                    Value::Number(-1.0)
                } else {
                    Value::Undefined
                })
            });
        }
        // slice/splice/concat build their result through ArraySpeciesCreate: the default result is computed first,
        // then copied into the species-made array when a script installed a custom constructor
        for (name, initial_zero) in [("slice", false), ("splice", false)] {
            let Some((Slot::Data(inner), _)) = find_own(&ap, name) else {
                continue;
            };
            self.set_native(&ap, name, move |it, this, args| {
                let result = it.call(&inner, this, args)?;
                let n = match &result {
                    Value::Object(o) => match &*o.kind.borrow() {
                        Kind::Array(items) => items.len(),
                        _ => return Ok(result.clone()),
                    },
                    _ => return Ok(result),
                };
                let Some(a) = it.array_species_create(this, if initial_zero { 0 } else { n })?
                else {
                    return Ok(result);
                };
                for i in 0..n {
                    if let Some(v) = element(it, &result, i)? {
                        it.create_data_index(&a, i, v)?;
                    }
                }
                it.set(&a, "length", Value::Number(n as f64))?;
                Ok(a)
            });
        }
        // concat: the native fast path serves plain dense arrays and primitives (nothing observable can differ);
        // everything else takes the spec steps (IsConcatSpreadable, HasProperty/Get, ArraySpeciesCreate)
        if let Some((Slot::Data(inner), _)) = find_own(&ap, "concat") {
            self.set_native(&ap, "concat", move |it, this, args| {
                it.array_this(this, "concat")?;
                let key = it.well_known_key("isConcatSpreadable");
                let this_obj = it_object(it, this);
                let ctor = it.array_species_ctor(&this_obj)?;
                let mut fast = ctor.is_none() && is_dense_array_receiver(this);
                if fast {
                    for v in std::iter::once(this).chain(args.iter()) {
                        if let Value::Object(o) = v {
                            // no getter runs here: the spec path reads `@@isConcatSpreadable` exactly once per item
                            if !is_dense_array_receiver(v) || chain_has_key(o, &key) {
                                fast = false;
                                break;
                            }
                        }
                    }
                }
                if fast {
                    return it.call(&inner, this, args);
                }
                generic_concat(it, this, args, &key, ctor)
            });
        }
        self.set_native(&ap, "reduce", |it, this, args| {
            let f = arg(args, 0);
            let this = &this_object(it, this, "reduce")?;
            let len = length_of(it, this)?;
            callback(it, &f, "reduce")?;
            let mut i = 0;
            let mut acc = if args.len() >= 2 {
                args[1].clone()
            } else {
                loop {
                    if i >= len {
                        return it.throw_error(
                            "TypeError",
                            "Reduce of empty array with no initial value",
                        );
                    }
                    i += 1;
                    if let Some(v) = element(it, this, i - 1)? {
                        break v;
                    }
                }
            };
            while i < len {
                if let Some(v) = element(it, this, i)? {
                    acc = it.call(
                        &f,
                        &Value::Undefined,
                        &[acc, v, Value::Number(i as f64), this.clone()],
                    )?;
                }
                i += 1;
            }
            Ok(acc)
        });
    }
}

/// `indexOf` / `lastIndexOf` / `includes` over any array-like (spec steps with HasProperty and Get, in order).
/// `mode`: 0 indexOf, 1 lastIndexOf, 2 includes.
/// Whether an array read of a hole may find a value on the prototype chain: `this` is a plain array with a hole
/// and `Array.prototype` or `Object.prototype` carries an index property.
pub(crate) fn hole_reads_chain(it: &mut Interp, this: &Value) -> bool {
    let Value::Object(o) = this else { return false };
    let has_hole = matches!(&*o.kind.borrow(), Kind::Array(items) if items.iter().any(|v| matches!(v, Value::Hole)));
    has_hole && chain_has_index(it)
}

/// Whether `Array.prototype` or `Object.prototype` carries an index property (a setter or value there is
/// reached by an append or a hole read).
fn chain_has_index(it: &mut Interp) -> bool {
    let ap = it.array_proto.clone();
    if ap.is_exotic()
        || crate::array_has_elems(&ap)
        || matches!(&*ap.kind.borrow(), Kind::Array(items) if items.iter().any(|v| !matches!(v, Value::Hole)))
    {
        return true;
    }
    let op = Value::Object(it.object_proto.clone());
    it.own_keys(&op)
        .iter()
        .any(|k| crate::array_index(k).is_some())
}

fn generic_array_search(it: &mut Interp, this: &Value, args: &[Value], mode: u8) -> R<Value> {
    let o = match this {
        Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
        p => Value::Object(it.box_primitive(p.clone())),
    };
    let l = it.get(&o, "length")?;
    let n = it.tonum(&l)?;
    let len = if n.is_nan() {
        0.0
    } else {
        n.trunc().clamp(0.0, 9007199254740991.0)
    };
    let not_found = if mode == 2 {
        Value::Bool(false)
    } else {
        Value::Number(-1.0)
    };
    if len == 0.0 {
        return Ok(not_found);
    }
    let needle = arg(args, 0);
    let int = |it: &mut Interp, v: &Value| -> R<f64> {
        let n = it.tonum(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() })
    };
    let matches_at = |it: &mut Interp, k: f64| -> R<Option<bool>> {
        let key = (k as u64).to_string();
        if mode != 2 && !it.has_property(&o, &key)? {
            return Ok(None);
        }
        let v = it.get(&o, &key)?;
        let same = if mode == 2 {
            strict_equals(&v, &needle)
                || matches!((&v, &needle), (Value::Number(x), Value::Number(y)) if x.is_nan() && y.is_nan())
        } else {
            strict_equals(&v, &needle)
        };
        Ok(Some(same))
    };
    if mode == 1 {
        let from = if args.len() > 1 {
            int(it, &args[1])?
        } else {
            len - 1.0
        };
        let mut k = if from == f64::NEG_INFINITY {
            return Ok(not_found);
        } else if from >= 0.0 {
            from.min(len - 1.0)
        } else {
            len + from
        };
        while k >= 0.0 {
            if matches_at(it, k)? == Some(true) {
                return Ok(Value::Number(k + 0.0));
            }
            k -= 1.0;
        }
        return Ok(not_found);
    }
    let from = int(it, &arg(args, 1))?;
    if from == f64::INFINITY {
        return Ok(not_found);
    }
    let mut k = if from >= 0.0 {
        from
    } else {
        (len + from).max(0.0)
    };
    while k < len {
        if matches_at(it, k)? == Some(true) {
            return Ok(if mode == 2 {
                Value::Bool(true)
            } else {
                Value::Number(k + 0.0)
            });
        }
        k += 1.0;
    }
    Ok(not_found)
}

/// `push`/`pop`/`shift`/`unshift` over a receiver that is not an array (an array-like object, a wrapper): the
/// spec steps with Get/Set/HasProperty/DeletePropertyOrThrow, every write strict.
fn generic_array_mutator(it: &mut Interp, this: &Value, args: &[Value], which: &str) -> R<Value> {
    let o = match this {
        Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
        Value::Undefined | Value::Null => {
            return it.throw_error(
                "TypeError",
                &format!("Array.prototype.{which} called on null or undefined"),
            )
        }
        p => Value::Object(it.box_primitive(p.clone())),
    };
    const MAX: f64 = 9007199254740991.0;
    let l = it.get(&o, "length")?;
    let n = it.tonum(&l)?;
    let len = if n.is_nan() {
        0.0
    } else {
        n.trunc().clamp(0.0, MAX)
    };
    let key = |k: f64| (k as u64).to_string();
    let set = |it: &mut Interp, k: &str, v: Value| it.set_impl(&o, k, v, true);
    let del = |it: &mut Interp, k: &str| -> R<()> {
        let Value::Object(ob) = &o else { return Ok(()) };
        if !crate::reflect::delete_own(it, ob, k)? {
            return it.throw_error(
                "TypeError",
                &format!("Cannot delete property '{k}' of [object Object]"),
            );
        }
        Ok(())
    };
    match which {
        "push" => {
            let argc = args.len() as f64;
            if len + argc > MAX {
                return it.throw_error("TypeError", "Pushing elements past 2^53-1 length");
            }
            for (i, v) in args.iter().enumerate() {
                set(it, &key(len + i as f64), v.clone())?;
            }
            set(it, "length", Value::Number(len + argc))?;
            Ok(Value::Number(len + argc))
        }
        "pop" => {
            if len == 0.0 {
                set(it, "length", Value::Number(0.0))?;
                return Ok(Value::Undefined);
            }
            let k = key(len - 1.0);
            let v = it.get(&o, &k)?;
            del(it, &k)?;
            set(it, "length", Value::Number(len - 1.0))?;
            Ok(v)
        }
        "shift" => {
            if len == 0.0 {
                set(it, "length", Value::Number(0.0))?;
                return Ok(Value::Undefined);
            }
            let first = it.get(&o, "0")?;
            let mut k = 1.0;
            while k < len {
                let (from, to) = (key(k), key(k - 1.0));
                if it.has_property(&o, &from)? {
                    let v = it.get(&o, &from)?;
                    set(it, &to, v)?;
                } else {
                    del(it, &to)?;
                }
                k += 1.0;
            }
            del(it, &key(len - 1.0))?;
            set(it, "length", Value::Number(len - 1.0))?;
            Ok(first)
        }
        _ => {
            let argc = args.len() as f64;
            if argc > 0.0 {
                if len + argc > MAX {
                    return it.throw_error("TypeError", "Invalid array length");
                }
                let mut k = len;
                while k > 0.0 {
                    let (from, to) = (key(k - 1.0), key(k + argc - 1.0));
                    if it.has_property(&o, &from)? {
                        let v = it.get(&o, &from)?;
                        set(it, &to, v)?;
                    } else {
                        del(it, &to)?;
                    }
                    k -= 1.0;
                }
                for (j, v) in args.iter().enumerate() {
                    set(it, &key(j as f64), v.clone())?;
                }
            }
            set(it, "length", Value::Number(len + argc))?;
            Ok(Value::Number(len + argc))
        }
    }
}

/// Whether `key` is an own or inherited property of `o` (a Proxy on the chain counts as present).
fn chain_has_key(o: &Obj, key: &str) -> bool {
    let mut cur = Some(o.clone());
    while let Some(c) = cur {
        if matches!(&*c.kind.borrow(), Kind::Proxy(_)) || find_own(&c, key).is_some() {
            return true;
        }
        cur = c.proto.borrow().clone();
    }
    false
}

fn is_plain_array_receiver(this: &Value) -> bool {
    matches!(this, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Array(_) | Kind::Proxy(_)))
}

/// `reverse` / `splice` over a receiver that is not a plain dense array (an array-like object, a wrapper, an array
/// with holes or accessor elements): the spec steps with HasProperty, Get, Set and DeletePropertyOrThrow.
fn generic_array_reverse_splice(
    it: &mut Interp,
    this: &Value,
    args: &[Value],
    splice: bool,
) -> R<Value> {
    let o = match this {
        Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
        Value::Undefined | Value::Null => {
            return it.throw_error(
                "TypeError",
                "Array.prototype method called on null or undefined",
            )
        }
        p => Value::Object(it.box_primitive(p.clone())),
    };
    const MAX: f64 = 9007199254740991.0;
    let l = it.get(&o, "length")?;
    let n = it.tonum(&l)?;
    let len = if n.is_nan() {
        0.0
    } else {
        n.trunc().clamp(0.0, MAX)
    };
    let key = |k: f64| (k as u64).to_string();
    let set = |it: &mut Interp, k: &str, v: Value| it.set_impl(&o, k, v, true);
    let del = |it: &mut Interp, k: &str| -> R<()> {
        let Value::Object(ob) = &o else { return Ok(()) };
        if !crate::reflect::delete_own(it, ob, k)? {
            return it.throw_error(
                "TypeError",
                &format!("Cannot delete property '{k}' of [object Object]"),
            );
        }
        Ok(())
    };
    let int = |it: &mut Interp, v: &Value| -> R<f64> {
        let n = it.tonum(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() })
    };
    if !splice {
        let middle = (len / 2.0).floor();
        let mut lower = 0.0;
        while lower != middle {
            let upper = len - lower - 1.0;
            let (lk, uk) = (key(lower), key(upper));
            let lower_exists = it.has_property(&o, &lk)?;
            let lower_v = if lower_exists {
                Some(it.get(&o, &lk)?)
            } else {
                None
            };
            let upper_exists = it.has_property(&o, &uk)?;
            let upper_v = if upper_exists {
                Some(it.get(&o, &uk)?)
            } else {
                None
            };
            match (lower_v, upper_v) {
                (Some(lv), Some(uv)) => {
                    set(it, &lk, uv)?;
                    set(it, &uk, lv)?;
                }
                (None, Some(uv)) => {
                    set(it, &lk, uv)?;
                    del(it, &uk)?;
                }
                (Some(lv), None) => {
                    del(it, &lk)?;
                    set(it, &uk, lv)?;
                }
                (None, None) => {}
            }
            lower += 1.0;
        }
        return Ok(o);
    }
    let rel = int(it, &arg(args, 0))?;
    let start = if rel < 0.0 {
        (len + rel).max(0.0)
    } else {
        rel.min(len)
    };
    let items: &[Value] = args.get(2..).unwrap_or(&[]);
    let delete_count = match args.len() {
        0 => 0.0,
        1 => len - start,
        _ => int(it, &args[1])?.clamp(0.0, len - start),
    };
    let item_count = items.len() as f64;
    if len + item_count - delete_count > MAX {
        return it.throw_error("TypeError", "Invalid array length");
    }
    let removed = it.array_species_create(&o, delete_count as usize)?;
    // `new Array(n)` for the default constructor: n must be a uint32
    if removed.is_none() && delete_count > 4294967295.0 {
        return it.throw_error("RangeError", "Invalid array length");
    }
    let mut plain = Vec::new();
    let mut k = 0.0;
    while k < delete_count {
        let from = key(start + k);
        if it.has_property(&o, &from)? {
            let v = it.get(&o, &from)?;
            match &removed {
                Some(a) => it.create_data_index(a, k as usize, v)?,
                None => {
                    plain.resize(k as usize, Value::Hole);
                    plain.push(v);
                }
            }
        }
        k += 1.0;
    }
    let result = match removed {
        Some(a) => a,
        None => {
            plain.resize(delete_count as usize, Value::Hole);
            it.array(plain)
        }
    };
    it.set_impl(&result, "length", Value::Number(delete_count), true)?;
    if item_count < delete_count {
        let mut k = start;
        while k < len - delete_count {
            let (from, to) = (key(k + delete_count), key(k + item_count));
            if it.has_property(&o, &from)? {
                let v = it.get(&o, &from)?;
                set(it, &to, v)?;
            } else {
                del(it, &to)?;
            }
            k += 1.0;
        }
        let mut k = len;
        while k > len - delete_count + item_count {
            del(it, &key(k - 1.0))?;
            k -= 1.0;
        }
    } else if item_count > delete_count {
        let mut k = len - delete_count;
        while k > start {
            let (from, to) = (key(k + delete_count - 1.0), key(k + item_count - 1.0));
            if it.has_property(&o, &from)? {
                let v = it.get(&o, &from)?;
                set(it, &to, v)?;
            } else {
                del(it, &to)?;
            }
            k -= 1.0;
        }
    }
    for (i, v) in items.iter().enumerate() {
        set(it, &key(start + i as f64), v.clone())?;
    }
    set(it, "length", Value::Number(len - delete_count + item_count))?;
    Ok(result)
}

/// An array whose dense slots can be handled by the native fast paths (no hole that a prototype element could fill).
fn is_dense_array_receiver(this: &Value) -> bool {
    matches!(this, Value::Object(o)
        if !array_snapshot_unsafe(o)
        && matches!(&*o.kind.borrow(), Kind::Array(items) if !items.iter().any(|v| matches!(v, Value::Hole))))
}

/// `concat` by the spec steps: IsConcatSpreadable, LengthOfArrayLike, HasProperty/Get per element, the result from
/// ArraySpeciesCreate (or a plain array), and the final strict `length` write.
fn generic_concat(
    it: &mut Interp,
    this: &Value,
    args: &[Value],
    spreadable_key: &str,
    ctor: Option<Value>,
) -> R<Value> {
    const MAX: f64 = 9007199254740991.0;
    let o = match this {
        Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
        p => Value::Object(it.box_primitive(p.clone())),
    };
    let species = match ctor {
        Some(c) => Some(it.construct_with(&c, &[Value::Number(0.0)], &c)?),
        None => None,
    };
    let mut plain: Vec<Value> = Vec::new();
    let mut n = 0.0_f64;
    let items: Vec<Value> = std::iter::once(o.clone())
        .chain(args.iter().cloned())
        .collect();
    for e in items {
        let spreadable = match &e {
            Value::Object(_) if !is_symbol_object(&e) => {
                let s = it.get(&e, spreadable_key)?;
                if matches!(s, Value::Undefined) {
                    let v = it.proxy_unwrap(&e, "IsArray")?;
                    matches!(&v, Value::Object(x) if matches!(&*x.kind.borrow(), Kind::Array(_)))
                } else {
                    s.truthy()
                }
            }
            _ => false,
        };
        if spreadable {
            if matches!(&e, Value::Object(x) if crate::array_has_sparse_tail(x)) {
                return it.throw_error("RangeError", "Invalid array length");
            }
            // (a view's own `length` made by defineProperty is what concat reads: the prelude's typed-array
            // methods keep reading the internal length through the fast path)
            let own_len = match &e {
                Value::Object(x) if matches!(&*x.kind.borrow(), Kind::Typed(_)) => {
                    find_own(x, "length").and_then(|(s, _)| match s {
                        Slot::Data(v) => Some(v),
                        _ => None,
                    })
                }
                _ => None,
            };
            let l = match own_len {
                Some(v) => v,
                None => it.get(&e, "length")?,
            };
            let ln = it.tonum(&l)?;
            let len = if ln.is_nan() {
                0.0
            } else {
                ln.trunc().clamp(0.0, MAX)
            };
            if n + len > MAX {
                return it.throw_error("TypeError", "Invalid array length");
            }
            let mut k = 0.0;
            while k < len {
                let ks = (k as u64).to_string();
                if it.has_property(&e, &ks)? {
                    let v = it.get(&e, &ks)?;
                    match &species {
                        Some(a) => it.create_data_index(a, (n + k) as usize, v)?,
                        None => {
                            if n + k >= MAX_DENSE_ARRAY_LEN as f64 {
                                return it.throw_error("RangeError", "Invalid array length");
                            }
                            plain.resize((n + k) as usize, Value::Hole);
                            plain.push(v);
                        }
                    }
                }
                k += 1.0;
            }
            n += len;
        } else {
            if n >= MAX {
                return it.throw_error("TypeError", "Invalid array length");
            }
            match &species {
                Some(a) => it.create_data_index(a, n as usize, e)?,
                None => {
                    plain.resize(n as usize, Value::Hole);
                    plain.push(e);
                }
            }
            n += 1.0;
        }
    }
    let result = match species {
        Some(a) => a,
        None => {
            if n >= MAX_DENSE_ARRAY_LEN as f64 {
                return it.throw_error("RangeError", "Invalid array length");
            }
            plain.resize(n as usize, Value::Hole);
            it.array(plain)
        }
    };
    it.set_impl(&result, "length", Value::Number(n), true)?;
    Ok(result)
}

/// `Array.from` / `Array.of` called with a constructor other than the intrinsic `Array` as `this`.
fn custom_array_ctor(it: &mut Interp, this: &Value) -> Option<Value> {
    let array = it.lookup(&it.global.clone(), "Array");
    let is_intrinsic =
        matches!((this, &array), (Value::Object(a), Some(Value::Object(b))) if Rc::ptr_eq(a, b));
    (this.is_constructor() && !is_intrinsic).then(|| this.clone())
}

/// The descriptor fields that were present (`Some`), as `Object.defineProperty` reads them.
pub(crate) struct PropDesc {
    pub(crate) value: Option<Value>,
    pub(crate) writable: Option<Value>,
    pub(crate) enumerable: Option<Value>,
    pub(crate) configurable: Option<Value>,
    pub(crate) get: Option<Value>,
    pub(crate) set: Option<Value>,
}

impl Interp {
    /// `Object.getOwnPropertyDescriptor(target, key)` for a Proxy: its `getOwnPropertyDescriptor` trap decides.
    fn proxy_own_descriptor(&mut self, target: &Value, key: &Value) -> R<Value> {
        let object = self
            .lookup(&self.global.clone(), "Object")
            .unwrap_or(Value::Undefined);
        let gopd = self.get(&object, "getOwnPropertyDescriptor")?;
        self.call(&gopd, &object, &[target.clone(), key.clone()])
    }

    /// The own-property test shared by `hasOwnProperty`, `Object.hasOwn` and the host predicates
    /// (`property_predicate_value`). A Proxy answers through its descriptor trap; arrays answer for
    /// their indices and `length`, strings for their indices, closures for synthesized `name`/`length`.
    pub(crate) fn has_own_property(&mut self, target: &Value, key: &Value) -> R<bool> {
        if matches!(target, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Proxy(_))) {
            return Ok(!matches!(
                self.proxy_own_descriptor(target, key)?,
                Value::Undefined
            ));
        }
        if let Value::Object(g) = target {
            if let Some(sb) = crate::vm::sandbox_of(g) {
                if self.has_own_property(&Value::Object(sb), key)? {
                    return Ok(true);
                }
            }
        }
        let key = self.key_of(key);
        if matches!(target, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Global))
            && self.global_prop(&key).is_some()
        {
            return Ok(true);
        }
        Ok(match target {
            // a String wrapper's own index and `length` properties
            Value::Object(o)
                if matches!(&*o.kind.borrow(), Kind::Wrapper(Value::Str(s))
                    if *key == *"length" || array_index(&key).is_some_and(|i| i < str_len(s))) =>
            {
                true
            }
            // a primitive symbol's wrapper has no own property (its `description` lives on the prototype)
            Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Symbol { .. }) => false,
            Value::Object(o) => {
                crate::typed::typed_own_key(o, &key).unwrap_or_else(|| find_own(o, &key).is_some()
                    || synth_fn_own(o, &key).is_some()
                    || matches!(&*o.kind.borrow(), Kind::Array(items) if array_index(&key).is_some_and(|i| array_has_index(o, items, i)) || *key == *"length"))
            }
            Value::Str(s) => array_index(&key).is_some_and(|i| i < str_len(s)),
            _ => false,
        })
    }

    /// The own-and-enumerable test behind `propertyIsEnumerable` and the host enumerability predicate.
    pub(crate) fn own_enumerable(&mut self, target: &Value, key: &Value) -> R<bool> {
        if matches!(target, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Proxy(_))) {
            let d = self.proxy_own_descriptor(target, key)?;
            if matches!(d, Value::Undefined) {
                return Ok(false);
            }
            return Ok(self.get(&d, "enumerable")?.truthy());
        }
        let key = self.key_of(key);
        if matches!(target, Value::Object(o) if matches!(&*o.kind.borrow(), Kind::Global)) {
            if let Some(p) = self.global_prop(&key) {
                return Ok(p.enumerable);
            }
        }
        Ok(match target {
            Value::Object(o) => crate::typed::typed_own_key(o, &key).unwrap_or_else(|| {
                find_own(o, &key).is_some_and(|(_, e)| e)
                    || matches!(&*o.kind.borrow(), Kind::Array(items) if array_index(&key).is_some_and(|i| array_has_index(o, items, i)))
                    || matches!(&*o.kind.borrow(), Kind::Wrapper(Value::Str(st)) if array_index(&key).is_some_and(|i| i < st.len16()))
            }),
            _ => false,
        })
    }
}

/// `Object.freeze` on `o`, also used by the napi integrity export: every own property becomes
/// non-configurable, data properties non-writable, and the object is marked frozen.
pub(crate) fn freeze_obj(o: &Obj) {
    o.frozen.set(true);
    if let Some(s) = o.sparse.get() {
        for e in s.borrow_mut().elems.values_mut() {
            e.configurable = false;
            if matches!(e.slot, Slot::Data(_)) {
                e.writable = false;
            }
        }
    }
    for p in o.props().borrow_mut().iter_mut() {
        p.configurable = false;
        if matches!(p.slot, Slot::Data(_)) {
            p.writable = false;
        }
    }
}

/// `Object.seal` on `o`, also used by the napi integrity export: non-extensible, and every own
/// property becomes non-configurable.
pub(crate) fn seal_obj(o: &Obj) {
    o.ext.set(2);
    for p in o.raw_props.borrow_mut().iter_mut() {
        p.configurable = false;
    }
    if let Some(s) = o.sparse.get() {
        for e in s.borrow_mut().elems.values_mut() {
            e.configurable = false;
        }
    }
}

/// `TestIntegrityLevel` (frozen or sealed) over the object flags and per-Prop attributes. Array
/// elements have no Prop: they count as non-configurable and non-writable only once sealed/frozen.
/// Typed arrays are not checked (ceiling).
pub(crate) fn test_integrity(o: &Obj, frozen: bool) -> bool {
    let sealed = o.frozen.get() || o.ext.get() == 2;
    if !sealed && o.ext.get() == 0 {
        return false;
    }
    let elements_ok = if frozen { o.frozen.get() } else { sealed };
    // an exotic array's present elements past the dense slots count too (its sparse tail)
    let has_elements = matches!(&*o.kind.borrow(), Kind::Array(items) if items.iter().any(|v| !matches!(v, Value::Hole)))
        || o.sparse.get().is_some_and(|s| !s.borrow().elems.is_empty());
    if !elements_ok && has_elements {
        return false;
    }
    o.props()
        .borrow()
        .iter()
        .all(|p| !p.configurable && (!frozen || !matches!(p.slot, Slot::Data(_)) || !p.writable))
}

/// `ValidateAndApplyPropertyDescriptor` for a non-configurable `cur`: whether `d` may still apply.
/// Applies the validated descriptor `d` to array index `i` of `o` (`cur` is the element's current property, if any).
/// A plain element (writable, enumerable, configurable data) stays in the dense slots; any other element moves to
/// the side table (`put_elem`), which keeps its own attributes and accessor.
fn define_array_elem(o: &Obj, i: usize, d: &PropDesc, cur: Option<&Prop>) {
    let mut e = match cur {
        Some(p) => Elem {
            slot: p.slot.clone(),
            enumerable: p.enumerable,
            writable: p.writable,
            configurable: p.configurable,
        },
        None => Elem {
            slot: Slot::Data(Value::Undefined),
            enumerable: false,
            writable: false,
            configurable: false,
        },
    };
    if d.get.is_some() || d.set.is_some() {
        let (mut g, mut s) = match &e.slot {
            Slot::Accessor { get, set } => (get.clone(), set.clone()),
            _ => (None, None),
        };
        if let Some(v) = &d.get {
            g = v.is_callable().then(|| Box::new(v.clone()));
        }
        if let Some(v) = &d.set {
            s = v.is_callable().then(|| Box::new(v.clone()));
        }
        e.slot = Slot::Accessor { get: g, set: s };
        e.writable = false;
    } else if let Some(v) = &d.value {
        e.slot = Slot::Data(v.clone());
    }
    if let Some(w) = &d.writable {
        e.writable = w.truthy();
    }
    if let Some(en) = &d.enumerable {
        e.enumerable = en.truthy();
    }
    if let Some(c) = &d.configurable {
        e.configurable = c.truthy();
    }
    let plain = e.enumerable && e.writable && e.configurable;
    if let (true, Slot::Data(v)) = (plain, &e.slot) {
        if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
            if i < items.len() {
                items[i] = v.clone();
                if let Some(s) = o.sparse.get() {
                    s.borrow_mut().elems.remove(&(i as u32));
                }
                return;
            }
        }
    }
    put_elem(o, i as u32, e);
}

fn redefine_allowed(cur: &Prop, d: &PropDesc) -> bool {
    if d.configurable.as_ref().is_some_and(Value::truthy) {
        return false;
    }
    if d.enumerable
        .as_ref()
        .is_some_and(|e| e.truthy() != cur.enumerable)
    {
        return false;
    }
    match &cur.slot {
        Slot::LazyProto { .. } => unreachable!("defineProperty forces the key first"),
        Slot::Accessor { get, set } => {
            if d.value.is_some() || d.writable.is_some() {
                return false;
            }
            let same = |want: &Option<Value>, have: &Option<Box<Value>>| {
                want.as_ref()
                    .is_none_or(|w| same_value(w, have.as_deref().unwrap_or(&Value::Undefined)))
            };
            same(&d.get, get) && same(&d.set, set)
        }
        Slot::Data(v) => {
            if d.get.is_some() || d.set.is_some() {
                return false;
            }
            if cur.writable {
                return true;
            }
            if d.writable.as_ref().is_some_and(Value::truthy) {
                return false;
            }
            d.value.as_ref().is_none_or(|nv| same_value(nv, v))
        }
    }
}

/// `SameValue` (`Object.is`): `===` except NaN equals NaN and `+0` differs from `-0`.
pub(crate) fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.is_nan() && y.is_nan()) || (x == y && x.is_sign_negative() == y.is_sign_negative())
        }
        _ => strict_equals(a, b),
    }
}

/// An array's `length`, or an element that is present (not a hole), is own.
/// The TypeError an array mutator raises when it must set a read-only `length`.
const RO_LENGTH: &str = "Cannot assign to read only property 'length' of object '[object Array]'";

/// An array write V8 refuses on an integrity-restricted array (Node 22 texts; see the probe in
/// `builtin_integrity_tests.rs`).
enum ArrFail {
    Add(usize),
    Set(usize),
    Del(usize),
    Len,
}

fn arr_fail<T>(it: &mut Interp, f: ArrFail) -> R<T> {
    let msg = match f {
        ArrFail::Add(i) => format!("Cannot add property {i}, object is not extensible"),
        ArrFail::Set(i) => {
            format!("Cannot assign to read only property '{i}' of object '[object Array]'")
        }
        ArrFail::Del(i) => format!("Cannot delete property '{i}' of [object Array]"),
        ArrFail::Len => RO_LENGTH.to_string(),
    };
    it.throw_error("TypeError", &msg)
}

/// `push` on an exotic array (its length may sit past the dense slots, so no dense splice applies): the spec's
/// generic steps, Set each index then `length` (spec 23.1.3.20). A length past 2^32 - 1 fails in that last Set.
// ponytail: unlike V8 this is not sped up for huge sparse arrays; it is O(args) here anyway
fn push_generic(it: &mut Interp, this: &Value, args: &[Value]) -> R<Value> {
    let len = it.get(this, "length")?;
    let mut n = it.num(&len).max(0.0).trunc();
    if n + args.len() as f64 > 9007199254740991.0 {
        let msg = format!(
            "Pushing {} elements on an array-like of length {} is disallowed, as the total surpasses 2**53-1",
            args.len(),
            n
        );
        return it.throw_error("TypeError", &msg);
    }
    for v in args {
        it.set(this, &(n as u64).to_string(), v.clone())?;
        n += 1.0;
    }
    it.set(this, "length", Value::Number(n))?;
    Ok(Value::Number(n))
}

/// `pop` on an exotic array: the spec's generic steps (Get the last index, Delete it, then Set `length`).
fn pop_generic(it: &mut Interp, this: &Value, o: &Obj) -> R<Value> {
    let len = it.get(this, "length")?;
    let n = it.num(&len).max(0.0).trunc();
    if n == 0.0 {
        it.set(this, "length", Value::Number(0.0))?;
        return Ok(Value::Undefined);
    }
    let key = ((n - 1.0) as u64).to_string();
    let v = it.get(this, &key)?;
    if !crate::reflect::delete_own(it, o, &key)? {
        return it.throw_error(
            "TypeError",
            &format!("Cannot delete property '{key}' of [object Array]"),
        );
    }
    it.set(this, "length", Value::Number(n - 1.0))?;
    Ok(v)
}

/// The `fromIndex` of `indexOf` (or `lastIndexOf`) over `len` elements; a negative result means no search.
fn search_start(it: &mut Interp, v: &Value, len: f64, last: bool) -> f64 {
    match v {
        Value::Undefined => {
            if last {
                len - 1.0
            } else {
                0.0
            }
        }
        v => {
            let n = it.num(v);
            let n = if n.is_nan() { 0.0 } else { n.trunc() };
            match (last, n < 0.0) {
                (true, true) => len + n,
                (true, false) => n.min(len - 1.0),
                (false, true) => (len + n).max(0.0),
                (false, false) => n,
            }
        }
    }
}

/// `indexOf` / `lastIndexOf` on an array with a sparse tail: holes never match, so only the present
/// elements are compared (not every index up to `length`). Returns the index, or -1.
/// indexOf / lastIndexOf on an exotic array (a sparse tail, or accessor and attribute elements). The candidates are
/// the array's own present indices (dense values and side-table elements, as before); each is re-checked with
/// HasProperty and read with Get, so a getter that changes the array is seen, as the spec's loop does.
fn live_search(it: &mut Interp, this: &Value, args: &[Value], last: bool) -> R<f64> {
    let l = it.get(this, "length")?;
    let n = it.num(&l);
    let len = if n.is_nan() {
        0.0
    } else {
        n.clamp(0.0, 9007199254740991.0)
    };
    let needle = arg(args, 0);
    let from = search_start(it, &arg(args, 1), len, last);
    let mut idx: Vec<u64> = match this {
        Value::Object(o) => {
            let mut v = Vec::new();
            if let Kind::Array(items) = &*o.kind.borrow() {
                v.extend(
                    items
                        .iter()
                        .enumerate()
                        .filter(|(_, x)| !matches!(x, Value::Hole))
                        .map(|(i, _)| i as u64),
                );
            }
            if let Some(s) = o.sparse.get() {
                v.extend(s.borrow().elems.keys().map(|k| u64::from(*k)));
            }
            v.sort_unstable();
            v.dedup();
            v
        }
        _ => Vec::new(),
    };
    if last {
        idx.reverse();
    }
    for i in idx {
        let fi = i as f64;
        if fi >= len || (last && fi > from) || (!last && fi < from) {
            continue;
        }
        let key = format!("{i}");
        if it.has_property(this, &key)? && strict_equals(&it.get(this, &key)?, &needle) {
            return Ok(fi);
        }
    }
    Ok(-1.0)
}

/// Frozen, or non-extensible (sealed implies non-extensible): writes and deletes can be refused, so
/// the mutators follow the spec's step order and can fail partway.
fn restricted(o: &Obj) -> bool {
    o.frozen.get() || o.ext.get() != 0
}

/// V8's receiver label in `X is not extensible`: arrays `[object Array]`, a function its source
/// text, other objects `#<Ctor>` from the first `constructor` on the chain, else `[object Object]`.
fn v8_label(it: &mut Interp, o: &Obj) -> R<String> {
    if matches!(&*o.kind.borrow(), Kind::Array(_)) {
        return Ok("[object Array]".into());
    }
    if matches!(&*o.kind.borrow(), Kind::Closure { .. } | Kind::Native(_)) {
        return Ok(it.to_str(&Value::Object(o.clone())).to_string());
    }
    if let Value::Object(f) = it.get(&Value::Object(o.clone()), "constructor")? {
        if let Value::Str(n) = it.get(&Value::Object(f), "name")? {
            if !n.is_empty() {
                return Ok(format!("#<{n}>"));
            }
        }
    }
    Ok("[object Object]".into())
}

/// The spec steps of `Array.prototype.splice` over `w` (push, pop, shift and unshift are the same
/// steps with other arguments). The first refused write stops the walk, so `w` keeps the partial
/// state V8 leaves. On success returns the final length, and the caller truncates `w` to it.
fn splice_steps(
    w: &mut Vec<Value>,
    frozen: bool,
    sealed: bool,
    s: usize,
    d: usize,
    ins: &[Value],
) -> Result<usize, ArrFail> {
    let set = |w: &mut Vec<Value>, i: usize, v: Value| -> Result<(), ArrFail> {
        if i >= w.len() {
            return Err(ArrFail::Add(i));
        }
        if frozen {
            return Err(ArrFail::Set(i));
        }
        w[i] = v;
        Ok(())
    };
    let n = w.len();
    let c = ins.len();
    if c < d {
        for k in s..n - d {
            let v = w[k + d].clone();
            set(w, k + c, v)?;
        }
        if sealed {
            return Err(ArrFail::Del(n - 1));
        }
    } else if c > d {
        let mut k = n - d;
        while k > s {
            let v = w[k + d - 1].clone();
            set(w, k + c - 1, v)?;
            k -= 1;
        }
    }
    for (i, v) in ins.iter().enumerate() {
        set(w, s + i, v.clone())?;
    }
    if frozen {
        return Err(ArrFail::Len);
    }
    Ok(n - d + c)
}

/// `Array.prototype.splice` on a restricted array (see `restricted`): removes `d` elements at
/// `s`, inserts `ins`, and returns the removed elements. On a refused write the array keeps the
/// partial state and the V8 TypeError is thrown.
fn splice_restricted(it: &mut Interp, o: &Obj, s: usize, d: usize, ins: &[Value]) -> R<Vec<Value>> {
    let frozen = o.frozen.get();
    let sealed = frozen || o.ext.get() == 2;
    let mut w = match &*o.kind.borrow() {
        Kind::Array(items) => items.clone(),
        _ => return Ok(Vec::new()),
    };
    let removed = w[s..s + d].to_vec();
    let outcome = splice_steps(&mut w, frozen, sealed, s, d, ins);
    if let Ok(newlen) = outcome {
        w.truncate(newlen);
    }
    if let Kind::Array(items) = &mut *o.kind.borrow_mut() {
        let cap = items.capacity();
        *items = w;
        crate::grow_slots(o, std::mem::size_of::<Value>(), cap, items.capacity());
    }
    match outcome {
        Ok(_) => Ok(removed),
        Err(f) => arr_fail(it, f),
    }
}

fn own_array_elem(o: &Obj, key: &str) -> bool {
    match &*o.kind.borrow() {
        Kind::Array(items) => {
            key == "length" || array_index(key).is_some_and(|i| array_has_index(o, items, i))
        }
        _ => false,
    }
}

/// A number as `util.format` prints it: unlike `String(n)`, negative zero keeps its sign.
fn format_number_text(n: f64) -> String {
    if n == 0.0 && n.is_sign_negative() {
        "-0".into()
    } else {
        number_to_string(n)
    }
}

impl Interp {
    /// `Function.prototype`, read through the `Function` global.
    fn function_prototype(&mut self) -> Option<Obj> {
        let Value::Object(function) = self
            .lookup(&self.global.clone(), "Function")
            .unwrap_or(Value::Undefined)
        else {
            return None;
        };
        match self.get(&Value::Object(function), "prototype") {
            Ok(Value::Object(proto)) => Some(proto),
            _ => None,
        }
    }

    /// Remember the intrinsic `Function.prototype[Symbol.hasInstance]` that the prelude defined.
    pub(crate) fn capture_default_has_instance(&mut self) {
        let key = self.well_known_key("hasInstance");
        let Some(proto) = self.function_prototype() else {
            return;
        };
        if let Some((Slot::Data(Value::Object(f)), _)) = find_own(&proto, &key) {
            self.rt.default_has_instance = Some(f);
        }
    }

    /// `Function.prototype.arguments` and `caller`. V8 gives a sloppy ordinary function its own legacy props,
    /// which read null (and are not writable, so an assignment is ignored in sloppy code). Every other
    /// receiver reaches V8's %ThrowTypeError%: strict and arrow functions, classes, methods, generators,
    /// async functions, bound and built-in functions, and non-functions.
    pub(crate) fn install_legacy_function_props(&mut self) {
        let Some(proto) = self.function_prototype() else {
            return;
        };
        // one getter and one setter for both properties: the realm's %ThrowTypeError% (a sloppy function's own
        // `arguments`/`caller` shadow them, so only the other receivers ever get here)
        let get = self.throw_type_error_fn();
        let set = get.clone();
        for name in ["arguments", "caller"] {
            define_accessor(&proto, name, Some(get.clone()), Some(set.clone()), false);
        }
    }

    /// The realm's %ThrowTypeError%: frozen, `length` 0 then `name` "", both non-configurable; created on first use.
    pub(crate) fn throw_type_error_fn(&mut self) -> Value {
        if self.rt.args_thrower.is_none() {
            // V8 gives a sloppy ordinary function its own legacy props: as a receiver it reads the calling sloppy
            // function (the getter, no arguments) or ignores the write (the setter); everything else throws
            let t = self.native(|it, this, args| {
                let Value::Object(me) = this else {
                    return it.throw_error("TypeError", LEGACY_CALLER_MSG);
                };
                if !sloppy_ordinary_obj(me) {
                    return it.throw_error("TypeError", LEGACY_CALLER_MSG);
                }
                if !args.is_empty() {
                    return Ok(Value::Undefined);
                }
                // `caller`: the sloppy function whose frame sits right below the innermost active call of `this`
                let frames = &it.call_frames;
                let caller = frames
                    .iter()
                    .rposition(|(_, _, f)| f.as_ref().is_some_and(|f| Rc::ptr_eq(f, me)))
                    .and_then(|i| i.checked_sub(1))
                    .and_then(|i| frames[i].2.clone())
                    .filter(sloppy_ordinary_obj);
                Ok(caller.map_or(Value::Null, Value::Object))
            });
            self.rt.args_thrower = Some(t);
        }
        let t = self.rt.args_thrower.clone().expect("set above");
        if let Value::Object(f) = &t {
            // `length` 0 then `name` "", both non-configurable; (re)applied after the builtin table has shaped natives
            put_with(f, "length", Value::Number(0.0), false, false, false);
            put_with(f, "name", Value::str(""), false, false, false);
            f.ext.set(1);
        }
        t
    }

    /// True when `f` is the intrinsic `Function.prototype[Symbol.hasInstance]` (the native `instanceof` path
    /// computes the same answer, so it is not called).
    pub(crate) fn is_default_has_instance(&self, f: &Value) -> bool {
        matches!((f, &self.rt.default_has_instance), (Value::Object(a), Some(b)) if Rc::ptr_eq(a, b))
    }
}

const LEGACY_CALLER_MSG: &str = "'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them";

/// True for a sloppy ordinary function (not strict, arrow, class, method, generator or async): the only closures that V8 gives own `arguments`/`caller`.
pub(crate) fn sloppy_ordinary_obj(o: &Obj) -> bool {
    matches!(
        &*o.kind.borrow(),
        Kind::Closure { def, scope }
            if !def.strict && !scope.strict.get() && !def.arrow && !def.is_async && !def.is_gen && !def.no_prototype && def.class.is_none()
    )
}

/// Orders two strings by UTF-16 code units (the engine stores astral chars whole and lone surrogates in a
/// private range, so a plain `str` compare is wrong only when an astral char meets one in E000..FFFF).
pub(crate) fn cmp_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    let i = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    let mut i = i.min(a.len()).min(b.len());
    while !a.is_char_boundary(i) {
        i -= 1;
    }
    let big = |s: &str| s[i..].chars().next().is_some_and(|c| c as u32 >= 0x10000);
    if big(a) || big(b) {
        str_units(a).cmp(&str_units(b))
    } else {
        a.cmp(b)
    }
}

/// Stable bottom-up merge sort with a user comparator. Every step is bounded, so an inconsistent
/// comparator only yields some order; a throw (or a throwing `valueOf` on its result) propagates.
fn merge_sort(it: &mut Interp, vals: Vec<Value>, cmp: &Value) -> R<Vec<Value>> {
    let n = vals.len();
    let (mut src, mut dst) = (vals, vec![Value::Undefined; n]);
    let mut w = 1;
    while w < n {
        let mut lo = 0;
        while lo < n {
            let mid = (lo + w).min(n);
            let hi = (lo + 2 * w).min(n);
            let (mut i, mut j, mut k) = (lo, mid, lo);
            while i < mid && j < hi {
                let mut a = [src[j].clone(), src[i].clone()];
                let r = it.call_direct_owned(cmp, &Value::Undefined, &mut a)?;
                let r = match r {
                    Value::Number(x) => x,
                    Value::Object(_) => {
                        let p = it.primitive_of(&r, extras::Hint::Number)?;
                        it.num(&p)
                    }
                    r => it.num(&r),
                };
                if r < 0.0 {
                    dst[k] = src[j].clone();
                    j += 1;
                } else {
                    dst[k] = src[i].clone();
                    i += 1;
                }
                k += 1;
            }
            while i < mid {
                dst[k] = src[i].clone();
                i += 1;
                k += 1;
            }
            while j < hi {
                dst[k] = src[j].clone();
                j += 1;
                k += 1;
            }
            lo += 2 * w;
        }
        std::mem::swap(&mut src, &mut dst);
        w *= 2;
    }
    Ok(src)
}

/// `indexOf` / `lastIndexOf` over `items` (a hole never `===`); `from` is the converted `fromIndex`, if any.
fn index_search(items: &[Value], last: bool, needle: &Value, from: Option<f64>) -> Option<usize> {
    let len = items.len() as f64;
    let norm = |n: f64| if n.is_nan() { 0.0 } else { n.trunc() };
    if last {
        let from = match from {
            None => len - 1.0,
            Some(n) => {
                let n = norm(n);
                if n < 0.0 {
                    len + n
                } else {
                    n.min(len - 1.0)
                }
            }
        };
        if from < 0.0 {
            return None;
        }
        items[..=(from as usize)]
            .iter()
            .rposition(|v| strict_equals(v, needle))
    } else {
        let from = match from {
            None => 0.0,
            Some(n) => {
                let n = norm(n);
                if n < 0.0 {
                    (len + n).max(0.0)
                } else {
                    n
                }
            }
        } as usize;
        items
            .iter()
            .skip(from)
            .position(|v| strict_equals(v, needle))
            .map(|p| p + from)
    }
}

fn it_object(it: &mut Interp, this: &Value) -> Value {
    match this {
        Value::Object(_) if !crate::is_symbol_object(this) => this.clone(),
        p => Value::Object(it.box_primitive(p.clone())),
    }
}

/// A static class member's source text starts after `static` (the method definition excludes the modifier):
/// drops the keyword and the comments and whitespace after it, unless it is the member's own name (`static() {}`).
fn strip_static(text: &str) -> &str {
    let Some(mut rest) = text.strip_prefix("static") else {
        return text;
    };
    let start = rest;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("//") {
            rest = r.find(['\n', '\r']).map_or("", |i| &r[i..]);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |i| &r[i + 2..]);
        } else {
            break;
        }
    }
    // `static` glued to an identifier character is a longer name; `static (` is a method named static
    if rest.is_empty()
        || std::ptr::eq(rest, start) && !start.starts_with(['[', '*', '#', '"', '\''])
        || rest.starts_with('(')
    {
        return text;
    }
    rest
}
