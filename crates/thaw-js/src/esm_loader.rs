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
  function load(path) {
    var rec = cache.get(path);
    if (rec) { if (rec.failed) throw rec.error; return rec; }
    var src = __thaw_module_read(path);
    if (src === undefined) { var e = new Error("Cannot find module '" + path + "'"); e.code = 'ERR_MODULE_NOT_FOUND'; throw e; }
    rec = { path: path, exports: {}, ns: null, p: undefined, failed: false, error: undefined };
    cache.set(path, rec);
    try {
      var conv = JSON.parse(__thaw_esm_convert(src));
      var req = function (s) { return load(resolve(s, path)).exports; };
      var dyn = function (s, o) { return importFrom(s, o, path); };
      var F = conv.tla ? AsyncFunction : Function;
      var fn = new F('__thaw_esm_require', '__thaw_esm_exports', '__thaw_esm_import', conv.code);
      var r = fn(req, rec.exports, dyn);
      if (conv.tla) rec.p = r.catch(function (err) { rec.failed = true; rec.error = err; throw err; });
    } catch (err) {
      rec.failed = true; rec.error = err; throw err;
    }
    return rec;
  }
  function importFrom(spec, options, referrer) {
    return Promise.resolve().then(function () {
      var s = `${spec}`;
      if (options !== undefined && (options === null || (typeof options !== 'object' && typeof options !== 'function'))) throw new TypeError('The second argument of import() must be an object');
      var rec = load(resolve(s, referrer || __thaw_module_referrer()));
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
