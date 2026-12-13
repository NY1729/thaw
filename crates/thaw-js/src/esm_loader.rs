//! A small file-based ES-module loader for the `thaw-js-node` host: `import(specifier)` in a plain script reaches
//! the hook `__thaw_esm_import`, which resolves a relative path against the importing file (the script's own path
//! comes from `THAW_JS_REFERRER`), converts the module with `__thaw_esm_convert`, runs it and answers its namespace.
//! Nothing here runs until a script calls `import()`: the loader text is evaluated on the first call.

use crate::*;

/// The loader, evaluated once: an expression giving `importFrom(specifier, options, referrerPath)`.
const LOADER_JS: &str = r#"
(function () {
  var meta = new Map();
  // %Promise% and its methods as they were at startup, so user code replacing them cannot reach the loader
  var boot = __thaw_promise_boot, Prom = boot.P, thenOf = boot.then, toTag = Symbol.toStringTag, asyncCounter = 0;
  function norm(p) {
    var out = [];
    p.split('/').forEach(function (s) { if (s === '' || s === '.') return; if (s === '..') out.pop(); else out.push(s); });
    return '/' + out.join('/');
  }
  function dirname(p) { var i = p.lastIndexOf('/'); return i <= 0 ? '/' : p.slice(0, i); }
  function resolve(spec, referrer) {
    if (!/^(\.\.?\/|\/)/.test(spec)) { var e = new TypeError("Cannot find package '" + spec + "'"); e.code = 'ERR_MODULE_NOT_FOUND'; throw e; }
    return norm(spec[0] === '/' ? spec : dirname(referrer) + '/' + spec);
  }
  function newRecord(path, kind) {
    return { path: path, kind: kind, status: 'unlinked', conv: null, deps: [], phases: [], env: Object.create(null), locals: null, gen: null,
      factory: null, hasTLA: false, ns: null, defNs: null, hasError: false, evalError: undefined, aorder: 0, pending: 0, parents: [],
      cycleRoot: null, cap: null, dfs: 0, anc: 0 };
  }
  // the `type` of an import's attributes (only `type` is supported); `Ctor` is the error of an unsupported one
  function attrType(attrs, Ctor) {
    var type;
    for (var i = 0; i < attrs.length; i++) {
      if (attrs[i][0] !== 'type') throw new Ctor("Import attribute '" + attrs[i][0] + "' is not supported");
      type = attrs[i][1];
    }
    if (type !== undefined && type !== 'json' && type !== 'text' && type !== 'bytes') throw new Ctor("Import attribute type '" + type + "' is not supported");
    return type;
  }
  // `<module source>`: the host-defined specifier whose source phase import gives a module source object (an
  // instance of %AbstractModuleSource%); there is no other source of such objects in this host
  var MODSRC = '<module source>', modSrcObj, modSrcRec;
  function moduleSourceObject() {
    // a module source class of its own sits between the object and %AbstractModuleSource%.prototype
    return modSrcObj || (modSrcObj = Object.create(Object.create(__thaw_abstract_module_source().prototype)));
  }
  function moduleSourceRecord() {
    if (modSrcRec) return modSrcRec;
    var m = newRecord(MODSRC, 'synthetic');
    m.conv = { local: ['default'], indirect: [], stars: [], imports: [], requests: [] };
    m.locals = { 'default': moduleSourceObject };
    return (modSrcRec = m);
  }
  // read + convert the module and, recursively, every module it requests (nothing runs yet)
  function prepare(path, type) {
    var key = type ? path + '\u0000' + type : path;
    var m = meta.get(key);
    if (m) return m;
    var src = type === 'bytes' ? __thaw_module_read_bytes(path) : __thaw_module_read(path);
    if (src === undefined) { var e = new Error("Cannot find module '" + path + "'"); e.code = 'ERR_MODULE_NOT_FOUND'; throw e; }
    if (type === 'json' || type === 'text' || type === 'bytes') {
      var v;
      if (type === 'json') v = JSON.parse(src);
      else if (type === 'text') v = src;
      else {
        var raw = src;
        v = new Uint8Array(raw.length);
        for (var bi = 0; bi < raw.length; bi++) v[bi] = raw.charCodeAt(bi);
        v = new Uint8Array(v.buffer.transferToImmutable());
      }
      m = newRecord(path, 'synthetic');
      m.conv = { local: ['default'], indirect: [], stars: [], imports: [], requests: [] };
      m.locals = { 'default': function () { return v; } };
      meta.set(key, m);
      return m;
    }
    m = newRecord(path, 'source');
    var conv = m.conv = JSON.parse(__thaw_esm_convert_record(src));
    m.hasTLA = conv.tla;
    m.factory = __thaw_esm_compile((conv.tla ? '(async function' : '(function*') + ' (__thaw_esm_meta, __thaw_esm_import, __thaw_reg, __thaw_I) {\n' + conv.code + '\n})');
    meta.set(key, m);
    try {
      conv.requests.forEach(function (r, i) {
        // the host-defined `<module source>` specifier provides a module source object
        if (r[1] === 'source' && r[0] === MODSRC) { m.phases[i] = 'source'; m.deps[i] = moduleSourceRecord(); return; }
        // resolution comes first (a host-defined failure); a source text module then has no source to give
        var target = resolve(r[0], path);
        if (r[1] === 'source') throw new SyntaxError("The requested module '" + r[0] + "' does not provide a source phase import");
        m.phases[i] = r[1];
        m.deps[i] = prepare(target, attrType(r[2], SyntaxError));
      });
    } catch (err) { meta.delete(key); throw err; }
    return m;
  }
  // ResolveExport: { m, name } for a local binding, { m, ns } for a namespace, null (unresolvable) or 'ambiguous'
  function resolveExport(m, name, seen) {
    for (var i = 0; i < seen.length; i++) if (seen[i][0] === m && seen[i][1] === name) return null;
    seen.push([m, name]);
    var c = m.conv;
    if (c.local.indexOf(name) !== -1) return { m: m, name: name };
    for (var j = 0; j < c.indirect.length; j++) {
      var ind = c.indirect[j];
      if (ind[0] !== name) continue;
      var dep = m.deps[ind[1]];
      return ind[2] === '*' ? { m: dep, ns: true, defer: m.phases[ind[1]] === 'defer' } : resolveExport(dep, ind[2], seen);
    }
    if (name === 'default') return null;
    var star = null;
    for (var k = 0; k < c.stars.length; k++) {
      var r = resolveExport(m.deps[c.stars[k]], name, seen);
      if (r === 'ambiguous') return r;
      if (r !== null) {
        if (star === null) star = r;
        else if (r.m !== star.m || r.name !== star.name || r.ns !== star.ns || r.defer !== star.defer) return 'ambiguous';
      }
    }
    return star;
  }
  function exportedNames(m, set) {
    if (set.indexOf(m) !== -1) return [];
    set.push(m);
    var c = m.conv, names = c.local.slice();
    c.indirect.forEach(function (ind) { if (names.indexOf(ind[0]) === -1) names.push(ind[0]); });
    c.stars.forEach(function (s) {
      exportedNames(m.deps[s], set).forEach(function (n) { if (n !== 'default' && names.indexOf(n) === -1) names.push(n); });
    });
    return names;
  }
  function readBinding(r) {
    return r.ns ? function () { return r.defer ? deferredNamespace(r.m) : namespace(r.m); } : function () {
      // an async module registers its exports only once it starts running
      if (r.m.locals === null) throw new ReferenceError("Cannot access '" + r.name + "' before initialization");
      return r.m.locals[r.name]();
    };
  }
  function makeNs(m, deferred) {
    var table = new Map(), keys = [];
    exportedNames(m, []).sort().forEach(function (n) {
      var r = resolveExport(m, n, []);
      if (r !== null && r !== 'ambiguous') { table.set(n, readBinding(r)); keys.push(n); }
    });
    var tag = deferred ? 'Deferred Module' : 'Module';
    var symLike = function (k) { return typeof k === 'symbol' || (deferred && k === 'then'); };
    var trigger = function (k) { if (deferred && !symLike(k)) ensureEvaluated(m); };
    var desc = function (k) { return { value: table.get(k)(), writable: true, enumerable: true, configurable: false }; };
    return __thaw_ns_proxy(Object.create(null), {
      getPrototypeOf: function () { return null; },
      setPrototypeOf: function (t, p) { return p === null; },
      isExtensible: function () { return false; },
      preventExtensions: function () { return true; },
      getOwnPropertyDescriptor: function (t, k) {
        if (k === toTag) return { value: tag, writable: false, enumerable: false, configurable: false };
        if (symLike(k)) return undefined;
        trigger(k);
        return table.has(k) ? desc(k) : undefined;
      },
      defineProperty: function (t, k, d) {
        if (typeof k === 'symbol') {
          return k === toTag && !('get' in d || 'set' in d) && d.configurable !== true && d.enumerable !== true && d.writable !== true && (!('value' in d) || Object.is(d.value, tag));
        }
        if (symLike(k)) return false;
        trigger(k);
        if (!table.has(k)) return false;
        var cur = desc(k);
        if (d.configurable === true || d.enumerable === false || ('get' in d) || ('set' in d) || d.writable === false) return false;
        return !('value' in d) || Object.is(d.value, cur.value);
      },
      has: function (t, k) {
        if (k === toTag) return true;
        if (symLike(k)) return false;
        trigger(k);
        return table.has(k);
      },
      get: function (t, k) {
        if (k === toTag) return tag;
        if (symLike(k)) return undefined;
        trigger(k);
        return table.has(k) ? table.get(k)() : undefined;
      },
      set: function () { return false; },
      deleteProperty: function (t, k) {
        if (k === toTag) return false;
        if (symLike(k)) return true;
        trigger(k);
        return !table.has(k);
      },
      ownKeys: function () { if (deferred) ensureEvaluated(m); return keys.concat([toTag]); }
    });
  }
  function namespace(m) { return m.ns || (m.ns = makeNs(m, false)); }
  function deferredNamespace(m) { return m.defNs || (m.defNs = makeNs(m, true)); }
  // the link-time early errors and the import environment: every indirect export and named import resolves to one binding
  function initEnv(m) {
    var c = m.conv;
    var bad = function (spec, name, r) {
      throw new SyntaxError("The requested module '" + spec + "' " + (r === 'ambiguous' ? 'contains conflicting star exports for name' : 'does not provide an export named') + " '" + name + "'");
    };
    c.indirect.forEach(function (ind) {
      if (ind[2] === '*') return;
      var r = resolveExport(m.deps[ind[1]], ind[2], []);
      if (r === null || r === 'ambiguous') bad(c.requests[ind[1]][0], ind[2], r);
    });
    c.imports.forEach(function (im) {
      var dep = m.deps[im[1]], getter;
      if (im[2] === '*') {
        var deferred = m.phases[im[1]] === 'defer';
        getter = function () { return deferred ? deferredNamespace(dep) : namespace(dep); };
      } else {
        var r = resolveExport(dep, im[2], []);
        if (r === null || r === 'ambiguous') bad(c.requests[im[1]][0], im[2], r);
        getter = readBinding(r);
      }
      Object.defineProperty(m.env, im[0], { get: getter, enumerable: true, configurable: true });
    });
    if (m.kind === 'source' && !m.gen && !m.hasTLA) {
      m.gen = instantiate(m);
      m.gen.next();
    }
  }
  function instantiate(m) {
    var mo = Object.create(null);
    mo.url = 'file://' + m.path; mo.filename = m.path; mo.dirname = dirname(m.path);
    var dyn = function (s, o, r, p) { return importFrom(s, o, m.path, p); };
    return m.factory.call(undefined, mo, dyn, function (l) { m.locals = l; }, m.env);
  }
  function link(m) {
    var stack = [];
    try { innerLink(m, stack, 0); } catch (e) { stack.forEach(function (x) { x.status = 'unlinked'; }); throw e; }
  }
  function innerLink(m, stack, index) {
    if (m.status !== 'unlinked') return index;
    m.status = 'linking'; m.dfs = m.anc = index; index++; stack.push(m);
    m.deps.forEach(function (d) {
      index = innerLink(d, stack, index);
      if (d.status === 'linking') m.anc = Math.min(m.anc, d.anc);
    });
    initEnv(m);
    if (m.anc === m.dfs) { for (;;) { var x = stack.pop(); x.status = 'linked'; if (x === m) break; } }
    return index;
  }
  function newCap() {
    var c = { state: 'pending', value: undefined };
    c.promise = new Prom(function (res, rej) {
      c.resolve = function (v) { if (c.state === 'pending') { c.state = 'fulfilled'; c.value = v; } res(v); };
      c.reject = function (e) { if (c.state === 'pending') { c.state = 'rejected'; c.value = e; } rej(e); };
    });
    return c;
  }
  function execute(m) { if (m.gen) m.gen.next(); }
  function executeAsync(m) {
    var p;
    try { p = m.hasTLA ? instantiate(m) : boot.resolve(m.gen.next()); } catch (e) { p = boot.reject(e); }
    thenOf.call(p, function () { asyncFulfilled(m); }, function (e) { asyncRejected(m, e); });
  }
  function gatherAvailable(m, list) {
    m.parents.forEach(function (p) {
      if (list.indexOf(p) === -1 && !(p.cycleRoot && p.cycleRoot.hasError)) {
        p.pending--;
        if (p.pending === 0) { list.push(p); if (!p.hasTLA) gatherAvailable(p, list); }
      }
    });
  }
  function asyncFulfilled(m) {
    if (m.status === 'evaluated') return;
    m.aorder = -1; m.status = 'evaluated';
    if (m.cap) m.cap.resolve(undefined);
    var list = [];
    gatherAvailable(m, list);
    list.sort(function (a, b) { return a.aorder - b.aorder; });
    list.forEach(function (x) {
      if (x.status === 'evaluated') return;
      if (x.hasTLA) { executeAsync(x); return; }
      try { execute(x); } catch (e) { asyncRejected(x, e); return; }
      x.aorder = -1; x.status = 'evaluated';
      if (x.cap) x.cap.resolve(undefined);
    });
  }
  function asyncRejected(m, err) {
    if (m.status === 'evaluated') return;
    m.hasError = true; m.evalError = err; m.status = 'evaluated'; m.aorder = -1;
    // the module's own capability settles before its parents' (test262 rejection-order)
    if (m.cap) m.cap.reject(err);
    m.parents.forEach(function (p) { asyncRejected(p, err); });
  }
  // the async modules a deferred import has to evaluate eagerly (an async module cannot be evaluated synchronously later)
  function gatherAsync(m, seen, out) {
    if (seen.indexOf(m) !== -1) return out;
    seen.push(m);
    if (m.status === 'evaluated' || m.status === 'evaluating-async') {
      // already started: what is still pending is its cycle root's async evaluation
      var root = m.cycleRoot;
      if (root && root.aorder > 0 && out.indexOf(root) === -1) out.push(root);
      return out;
    }
    if (m.hasTLA) { out.push(m); return out; }
    m.deps.forEach(function (d) { gatherAsync(d, seen, out); });
    return out;
  }
  function innerEval(m, stack, index) {
    if (m.status === 'evaluating-async' || m.status === 'evaluated') { if (!m.hasError) return index; throw m.evalError; }
    if (m.status === 'evaluating') return index;
    m.status = 'evaluating'; m.dfs = m.anc = index; m.pending = 0; index++; stack.push(m);
    var after = function (req) {
      if (req.status === 'evaluating') m.anc = Math.min(m.anc, req.anc);
      else { req = req.cycleRoot; if (req.hasError) throw req.evalError; }
      if (req.aorder > 0) { m.pending++; req.parents.push(m); }
    };
    for (var i = 0; i < m.deps.length; i++) {
      var req = m.deps[i];
      if (m.phases[i] === 'defer') {
        var extra = gatherAsync(req, [], []);
        for (var j = 0; j < extra.length; j++) { index = innerEval(extra[j], stack, index); after(extra[j]); }
      } else { index = innerEval(req, stack, index); after(req); }
    }
    if (m.pending > 0 || m.hasTLA) { m.aorder = ++asyncCounter; if (m.pending === 0) executeAsync(m); }
    else execute(m);
    if (m.anc === m.dfs) {
      for (;;) { var x = stack.pop(); x.status = x.aorder > 0 ? 'evaluating-async' : 'evaluated'; x.cycleRoot = m; if (x === m) break; }
    }
    return index;
  }
  function evaluate(m) {
    if (m.status === 'evaluating-async' || m.status === 'evaluated') m = m.cycleRoot || m;
    if (m.cap) return m.cap;
    var stack = [], cap = m.cap = newCap();
    try { innerEval(m, stack, 0); } catch (e) {
      stack.forEach(function (x) { x.status = 'evaluated'; x.hasError = true; x.evalError = e; });
      cap.reject(e);
      return cap;
    }
    if (m.aorder <= 0) cap.resolve(undefined);
    return cap;
  }
  function ready(m, seen) {
    if (seen.indexOf(m) !== -1) return true;
    seen.push(m);
    if (m.status === 'evaluated') return true;
    if (m.status === 'evaluating' || m.status === 'evaluating-async') return false;
    if (m.hasTLA) return false;
    return m.deps.every(function (d) { return ready(d, seen); });
  }
  function ensureEvaluated(m) {
    if (m.status !== 'evaluated' && !ready(m, [])) throw new TypeError('Cannot access a deferred module namespace while its module cannot be evaluated synchronously');
    var cap = evaluate(m);
    if (cap.state === 'rejected') throw cap.value;
  }
  function importFrom(spec, options, referrer, phase) {
    var s, type;
    try {
      if (typeof spec === 'symbol') throw new TypeError('Cannot convert a Symbol value to a string');
      s = String(spec);
      if (options !== undefined) {
        if (options === null || (typeof options !== 'object' && typeof options !== 'function')) throw new TypeError('The second argument of import() must be an object');
        var w = options.with;
        var attrs = [];
        if (w !== undefined) {
          if (w === null || (typeof w !== 'object' && typeof w !== 'function')) throw new TypeError("The 'with' option of import() must be an object");
          Object.keys(w).forEach(function (k) {
            var v = w[k];
            if (typeof v !== 'string') throw new TypeError('Import attribute values must be strings');
            attrs.push([k, v]);
          });
        }
        type = attrType(attrs, TypeError);
      }
    } catch (e) { return boot.reject(e); }
    return new Prom(function (res, rej) {
      thenOf.call(boot.resolve(undefined), function () {
        try {
          if (phase === 'source' && s === MODSRC) { res(moduleSourceObject()); return; }
          var target = resolve(s, referrer || __thaw_module_referrer());
          if (phase === 'source') throw new SyntaxError("The requested module '" + s + "' does not provide a source phase import");
          var m = prepare(target, type);
          link(m);
          if (phase === 'defer') {
            var waits = gatherAsync(m, [], []), left = waits.length, done = function () {
              try { res(deferredNamespace(m)); } catch (e) { rej(e); }
            };
            if (left === 0) { done(); return; }
            waits.forEach(function (a) { thenOf.call(evaluate(a).promise, function () { if (--left === 0) done(); }, rej); });
            return;
          }
          thenOf.call(evaluate(m).promise, function () { try { res(namespace(m)); } catch (e) { rej(e); } }, rej);
        } catch (e) { rej(e); }
      });
    });
  }
  return importFrom;
})()
"#;

impl Interp {
    /// Defines the hidden `__thaw_esm_import` hook and the two natives the loader text uses. Cheap: the loader
    /// itself is evaluated on the first `import()`.
    pub fn install_module_loader(&mut self) {
        let read = self.native(|it, _, args| {
            let path = it.to_str(&arg(args, 0)).to_string();
            Ok(match std::fs::read_to_string(&path) {
                Ok(text) => Value::str(&builtins_from_scalar(&text)),
                Err(_) => Value::Undefined,
            })
        });
        self.global.declare("__thaw_module_read", read, true);
        // the intrinsic Promise and the methods the loader uses, taken before user code can replace them
        if let Ok(boot) = self.run_sloppy(
            "(function () { var P = (async function () {})().constructor, then = P.prototype.then, res = P.resolve, rej = P.reject; \
             return { P: P, then: then, resolve: function (v) { return res.call(P, v); }, reject: function (e) { return rej.call(P, e); } }; })()",
        ) {
            self.global.declare("__thaw_promise_boot", boot, true);
        }
        let read_bytes = self.native(|it, _, args| {
            let path = it.to_str(&arg(args, 0)).to_string();
            Ok(match std::fs::read(&path) {
                // one char per byte (U+0000..U+00FF); the loader turns it into a Uint8Array
                Ok(bytes) => Value::str(&bytes.iter().map(|&b| b as char).collect::<String>()),
                Err(_) => Value::Undefined,
            })
        });
        self.global
            .declare("__thaw_module_read_bytes", read_bytes, true);
        // %AbstractModuleSource%, built on first use and shared by `$262.AbstractModuleSource` and the loader
        let ams = self.native(|it, _, _| {
            let global = it.global.clone();
            if let Some(v) = it.lookup(&global, "__thaw_ams_value") {
                return Ok(v);
            }
            let v = it.run_sloppy(include_str!("abstract_module_source.js"))?;
            it.global.declare("__thaw_ams_value", v.clone(), true);
            Ok(v)
        });
        self.global
            .declare("__thaw_abstract_module_source", ams, true);
        let ns_proxy =
            self.native(|it, _, args| it.make_proxy_with(&arg(args, 0), &arg(args, 1), true));
        self.global.declare("__thaw_ns_proxy", ns_proxy, true);
        let referrer = self.native(|_, _, _| {
            let path = std::env::var("THAW_JS_REFERRER").unwrap_or_default();
            let full = std::fs::canonicalize(&path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(path);
            Ok(Value::str(&full))
        });
        self.global
            .declare("__thaw_module_referrer", referrer, true);
        let hook = self.native(|it, _, args| {
            let global = it.global.clone();
            let loader = match it.lookup(&global, "__thaw_esm_loader") {
                Some(f) if f.is_callable() => f,
                _ => {
                    let f = it.run_sloppy(crate::call_frames::routed_builtin_source(LOADER_JS))?;
                    it.global.declare("__thaw_esm_loader", f.clone(), true);
                    f
                }
            };
            it.call(&loader, &Value::Undefined, args)
        });
        self.global.declare("__thaw_esm_import", hook, true);
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    // An absolute specifier needs no referrer: the loader reads the file, converts it and answers its namespace.
    #[test]
    fn dynamic_import_loads_a_module_file_and_its_namespace() {
        let dir = std::env::temp_dir().join(format!("thaw-esm-loader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("dep.js"),
            "export const n = 41; export default 'd';",
        )
        .unwrap();
        std::fs::write(
            dir.join("main.js"),
            "import { n } from './dep.js'; export let v = n + 1; export function bump() { v++; }",
        )
        .unwrap();
        let main = dir.join("main.js").to_string_lossy().replace('\\', "/");
        let mut it = Interp::new();
        it.install_module_loader();
        it.run(&format!(
            "import('{main}').then(ns => {{ const a = ns.v; ns.bump(); console.log(a, ns.v, Object.keys(ns).join(), Object.prototype.toString.call(ns), Object.isFrozen(ns)); }}); import('./nope.js').catch(e => console.log(e.code));"
        ))
        .unwrap_or_else(|e| match e {
            Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
            _ => panic!("stray"),
        });
        if let Err(Ctl::Throw(v)) = it.run_jobs() {
            panic!("job threw {} / out {:?}", it.to_str(&v), it.out);
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            it.out.join("|"),
            "ERR_MODULE_NOT_FOUND|42 43 bump,v [object Module] false"
        );
    }
}

#[cfg(test)]
mod record_tests {
    use crate::*;

    fn run_modules(files: &[(&str, &str)], main: &str, script: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "thaw-esm-records-{}-{}",
            std::process::id(),
            main.replace('.', "_")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let main = dir.join(main).to_string_lossy().replace('\\', "/");
        let mut it = Interp::new();
        it.install_module_loader();
        it.run(&script.replace("MAIN", &main))
            .unwrap_or_else(|e| match e {
                Ctl::Throw(v) => panic!("threw {}", it.to_str(&v)),
                _ => panic!("stray"),
            });
        if let Err(Ctl::Throw(v)) = it.run_event_loop() {
            panic!("loop threw {} / out {:?}", it.to_str(&v), it.out);
        }
        std::fs::remove_dir_all(&dir).ok();
        it.out.join("|")
    }

    // A function export is callable by a cyclic peer before the exporter runs (hoisting at link time); a `let` export is
    // a ReferenceError there (TDZ through the live binding), and an assignment to an import is a TypeError.
    #[test]
    fn cycle_peer_sees_hoisted_function_and_tdz_let() {
        let out = run_modules(
            &[
                ("a.mjs", "import { f, x } from './b.mjs'; export function g() { return 'g'; } export let y = 1; console.log(f()); try { x = 2; } catch (e) { console.log(e.name); }"),
                ("b.mjs", "import { g, y } from './a.mjs'; export function f() { return 'f' + g(); } export let x = 0; let r; try { y; } catch (e) { r = e.name; } console.log(r);"),
            ],
            "a.mjs",
            "import('MAIN').then(() => console.log('done'));",
        );
        assert_eq!(out, "ReferenceError|fg|TypeError|done");
    }

    // `import defer` does not evaluate until a string key of the namespace is read; an async dependency is evaluated
    // eagerly; sibling modules do not wait for a top-level await.
    #[test]
    fn deferred_namespace_triggers_evaluation_and_tla_does_not_block_siblings() {
        let out = run_modules(
            &[
                ("d.mjs", "console.log('d'); export const z = 3;"),
                ("t.mjs", "console.log('t1'); await 0; console.log('t2');"),
                ("s.mjs", "console.log('s');"),
                ("m.mjs", "import './t.mjs'; import './s.mjs'; import defer * as ns from './d.mjs'; console.log('m', Object.getOwnPropertyDescriptor(ns, Symbol.toStringTag).value); console.log(ns.z);"),
            ],
            "m.mjs",
            "import('MAIN');",
        );
        assert_eq!(out, "t1|s|t2|m Deferred Module|d|3");
    }
}

#[cfg(test)]
mod run_id_tests {
    use crate::*;

    // A script that runs while another is executing (the loader, a lazy prelude) must give the running script its
    // run id back: `(run_id, span)` keys the function cache.
    #[test]
    fn a_nested_script_run_restores_the_running_scripts_run_id() {
        let mut it = Interp::new();
        let before = it.run_id;
        it.run("1 + 1").unwrap();
        assert_eq!(it.run_id, before);
        it.run_sloppy("(function () { return 1 })").unwrap();
        assert_eq!(it.run_id, before);
    }

    // The user-visible symptom: the loader is evaluated lazily by the first `import()`, in the middle of the script; the
    // script's functions created after it took cached definitions of the loader whose source offset matched, so a
    // handler could be replaced by another function. The padding moves the handlers across the loader's offsets.
    #[test]
    fn handlers_created_after_the_first_import_are_the_scripts_own() {
        // paddings that collided with the loader's function offsets when the leak existed (they move with the loader text)
        for pad in [7, 44, 106, 147, 243, 334] {
            let mut it = Interp::new();
            it.install_module_loader();
            let src = format!(
                "import('/nonexistent/none.mjs'){}.then(function () {{ console.log('resolved') }}, function (e) {{ console.log('rejected') }});",
                " ".repeat(pad)
            );
            it.run(&src).unwrap_or_else(|_| panic!("pad {pad}: threw"));
            let _ = it.run_jobs();
            assert_eq!(it.out.join("|"), "rejected", "pad {pad}");
        }
    }
}
