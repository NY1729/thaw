//! A small file-based ES-module loader for the `thaw-js-node` host: `import(specifier)` in a plain script reaches
//! the hook `__thaw_esm_import`, which resolves a relative path against the importing file (the script's own path
//! comes from `THAW_JS_REFERRER`), converts the module with `__thaw_esm_convert`, runs it and answers its namespace.
//! Nothing here runs until a script calls `import()`: the loader text is evaluated on the first call.

use crate::*;

/// The loader, evaluated once: an expression giving `importFrom(specifier, options, referrerPath)`.
const LOADER_JS: &str = r#"
(function () {
  var cache = new Map();
  var AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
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
  function namespace(rec) {
    if (rec.ns) return rec.ns;
    var ex = rec.exports, names = Object.keys(ex).filter(function (k) { return k !== '__esModule'; }).sort();
    var target = Object.create(null);
    names.forEach(function (k) { Object.defineProperty(target, k, { value: undefined, writable: true, enumerable: true, configurable: false }); });
    Object.defineProperty(target, Symbol.toStringTag, { value: 'Module', writable: false, enumerable: false, configurable: false });
    Object.preventExtensions(target);
    var has = function (k) { return typeof k === 'string' && names.indexOf(k) !== -1; };
    rec.ns = new Proxy(target, {
      get: function (t, k) { return k === Symbol.toStringTag ? 'Module' : has(k) ? ex[k] : undefined; },
      has: function (t, k) { return has(k) || k === Symbol.toStringTag; },
      ownKeys: function () { return names.concat([Symbol.toStringTag]); },
      getOwnPropertyDescriptor: function (t, k) {
        if (k === Symbol.toStringTag) return { value: 'Module', writable: false, enumerable: false, configurable: false };
        return has(k) ? { value: ex[k], writable: true, enumerable: true, configurable: false } : undefined;
      },
      set: function () { return false; },
      deleteProperty: function (t, k) { return !(has(k) || k === Symbol.toStringTag); },
      defineProperty: function (t, k, d) {
        if (k === Symbol.toStringTag) return !(d.configurable || d.enumerable || d.writable || ('value' in d && d.value !== 'Module') || 'get' in d || 'set' in d);
        if (!has(k)) return false;
        if ('get' in d || 'set' in d || d.configurable === true || d.enumerable === false || d.writable === false) return false;
        return !('value' in d) || Object.is(d.value, ex[k]);
      },
      getPrototypeOf: function () { return null; },
      setPrototypeOf: function (t, p) { return p === null; },
      isExtensible: function () { return false; },
      preventExtensions: function () { return true; }
    });
    return rec.ns;
  }
  // read + convert the module and, recursively, every module it requests (nothing runs yet)
  var meta = new Map();
  function prepare(path) {
    var m = meta.get(path);
    if (m) return m;
    var src = __thaw_module_read(path);
    if (src === undefined) { var e = new Error("Cannot find module '" + path + "'"); e.code = 'ERR_MODULE_NOT_FOUND'; throw e; }
    m = { path: path, conv: JSON.parse(__thaw_esm_convert(src)), deps: {}, linked: false };
    meta.set(path, m);
    try {
      m.conv.imports.forEach(function (spec) { if (!(spec in m.deps)) m.deps[spec] = prepare(resolve(spec, path)); });
    } catch (err) { meta.delete(path); throw err; }
    return m;
  }
  // ResolveExport: { m, name } for a local binding, { m, ns } for a namespace, null (unresolvable) or 'ambiguous'
  function resolveExport(m, name, seen) {
    for (var i = 0; i < seen.length; i++) if (seen[i][0] === m && seen[i][1] === name) return null;
    seen.push([m, name]);
    var L = m.conv.links;
    if (L.local.indexOf(name) !== -1) return { m: m, name: name };
    for (var j = 0; j < L.indirect.length; j++) {
      var ind = L.indirect[j];
      if (ind[0] !== name) continue;
      var dep = m.deps[ind[1]];
      return ind[2] === '*' ? { m: dep, ns: true } : resolveExport(dep, ind[2], seen);
    }
    if (name === 'default') return null;
    var star = null;
    for (var k = 0; k < L.stars.length; k++) {
      var r = resolveExport(m.deps[L.stars[k]], name, seen);
      if (r === 'ambiguous') return r;
      if (r !== null) {
        if (star === null) star = r;
        else if (r.m !== star.m || r.name !== star.name || r.ns !== star.ns) return 'ambiguous';
      }
    }
    return star;
  }
  // the link-time early errors: every indirect export and named import must resolve to exactly one binding
  function link(m) {
    if (m.linked) return;
    m.linked = true;
    var L = m.conv.links, bad = function (spec, name, r) {
      m.linked = false;
      throw new SyntaxError("The requested module '" + spec + "' " + (r === 'ambiguous' ? 'contains conflicting star exports for name' : 'does not provide an export named') + " '" + name + "'");
    };
    L.indirect.forEach(function (ind) {
      if (ind[2] === '*') return;
      var r = resolveExport(m.deps[ind[1]], ind[2], []);
      if (r === null || r === 'ambiguous') bad(ind[1], ind[2], r);
    });
    L.imports.forEach(function (im) {
      var r = resolveExport(m.deps[im[0]], im[1], []);
      if (r === null || r === 'ambiguous') bad(im[0], im[1], r);
    });
    Object.keys(m.deps).forEach(function (s) { link(m.deps[s]); });
  }
  function load(path) {
    var rec = cache.get(path);
    if (rec) { if (rec.failed) throw rec.error; return rec; }
    var m = prepare(path);
    rec = { path: path, exports: {}, ns: null, p: undefined, failed: false, error: undefined };
    cache.set(path, rec);
    try {
      var conv = m.conv;
      var req = function (s) { return load(resolve(s, path)).exports; };
      var dyn = function (s, o, r, p) { return importFrom(s, o, path, p); };
      var F = conv.tla ? AsyncFunction : Function;
      var fn = new F('__thaw_esm_require', '__thaw_esm_exports', '__thaw_esm_import', conv.code);
      var r = fn(req, rec.exports, dyn);
      if (conv.tla) rec.p = r.catch(function (err) { rec.failed = true; rec.error = err; throw err; });
    } catch (err) {
      rec.failed = true; rec.error = err; throw err;
    }
    return rec;
  }
  function importFrom(spec, options, referrer, phase) {
    return Promise.resolve().then(function () {
      var s = `${spec}`;
      if (phase === 'source') throw new SyntaxError("The requested module '" + s + "' does not provide a source phase import");
      if (options !== undefined && (options === null || (typeof options !== 'object' && typeof options !== 'function'))) throw new TypeError('The second argument of import() must be an object');
      var path = resolve(s, referrer || __thaw_module_referrer());
      link(prepare(path));
      var rec = load(path);
      return Promise.resolve(rec.p).then(function () { if (rec.failed) throw rec.error; return namespace(rec); });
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
                    let f = it.run_sloppy(LOADER_JS)?;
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
