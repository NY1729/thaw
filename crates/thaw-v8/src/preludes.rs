//! The JavaScript a new context runs before any program code. The build script (build.rs) runs it into a V8
//! startup snapshot, so none of it may call a native while loading: the natives are registered after the restore.

/// The global the bridge object (js/bridge.js) is left under until the engine takes it.
pub(crate) const BRIDGE: &str = "__thaw_bridge";

/// The text between `r#"` and `"#` after `name` in a thaw-js Rust source.
fn embedded<'a>(source: &'a str, name: &str) -> &'a str {
    let after = &source[source.find(name).expect(name)..];
    let body = &after[after.find("r#\"").expect(name) + 3..];
    &body[..body.find("\"#;").expect(name)]
}

macro_rules! thaw_js {
    ($file:literal) => {
        include_str!(concat!("../../thaw-js/src/", $file))
    };
}

/// Runs every prelude, in thaw-js's install order, then the bridge.
pub(crate) fn run(scope: &mut v8::PinScope) {
    let wrapped = |source: &str| format!("(function () {{\n{source}\n}})();");
    let bridge = format!("globalThis.{BRIDGE} = {}", include_str!("../js/bridge.js"));
    // thaw-js's iterator acquisition, which the bridge takes over
    let iterators = format!(
        "globalThis.__thaw_iterator_helpers = {}",
        embedded(thaw_js!("host.rs"), "const ITERATOR_HELPERS")
    );
    // the global the native lowering of `Iterator.from` calls, cut out of thaw-js's extras
    let extras = thaw_js!("extras.rs");
    let from = &extras[extras
        .find("globalThis.__thaw_iterator_from")
        .expect("iterator_from")..];
    let from = &from[..from.find("\n  };\n").expect("iterator_from") + 5];
    // thaw-js's `structuredClone` and transfer lists, likewise
    let clone = &extras[extras
        .find("  // ----- structuredClone")
        .expect("structuredClone")..];
    let clone = &clone[..clone
        .find("  // ----- util.types")
        .expect("structuredClone")];
    let clone = format!(
        "(function () {{\n{}\n{clone}\n}})();",
        include_str!("../js/clone_env.js")
    );
    // thaw-js's `util.types`, over base.js's `__thaw_brand` (a primitive has no brand)
    let types = &extras[extras.find("  // ----- util.types").expect("util.types")..];
    let types = &types[..types.find("  // ----- util.promisify").expect("util.types")];
    let types = format!(
        "(function () {{\nconst def = (o, n, v) => Object.defineProperty(o, n, {{ value: v, writable: true, configurable: true }});\n{}\n}})();",
        types.replace(
            "var brand = __thaw_brand;",
            "const of = __thaw_brand; const brand = (v) => v !== null && (typeof v === 'object' || typeof v === 'function') ? of(v) : '';",
        )
    );
    // thaw-js's Node surface flags: a prelude's plain assignment is enumerable, Node's builtin global is not
    let lib = thaw_js!("lib.rs");
    let flags = &lib[lib
        .find("const NODE_GLOBAL_FLAGS")
        .expect("NODE_GLOBAL_FLAGS")..];
    let hidden: String = flags[..flags.find("\n];").expect("NODE_GLOBAL_FLAGS")]
        .lines()
        .filter_map(|line| line.trim().strip_prefix("(\"")?.split_once("\", \"-"))
        .map(|(name, _)| format!("'{name}',"))
        .collect();
    let hide = format!(
        "for (const n of [{hidden}]) if (Object.getOwnPropertyDescriptor(globalThis, n)?.enumerable) Object.defineProperty(globalThis, n, {{ enumerable: false }});"
    );
    // thaw-js's `atob` and `btoa`, over the natives
    let b64 = &extras[extras.find("  function b64error(").expect("atob")..];
    let b64 = &b64[..b64.find("  // WeakMap / WeakSet").expect("atob")];
    let b64 = format!("(function () {{\n{}\n}})();", b64);
    // Node's list of loaded builtins, thaw-js's copy
    let load_list = format!(
        "globalThis.process.moduleLoadList = `{}`.trim().split('\\n');",
        thaw_js!("data/node22_module_load_list.txt")
    );
    // the `Symbol.toStringTag`s thaw-js's shape pass adds to what these preludes define
    let tags: String = thaw_js!("builtin_table_embed.tsv")
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let path = fields.next()?.strip_suffix(".prototype")?;
            let tagged = fields.next()? == "@@toStringTag" && fields.next()? == "data";
            (tagged && !path.starts_with('%') && !path.contains('.')).then(|| {
                format!(
                    "['{path}', '{}'],",
                    line.rsplit('\t').next().unwrap_or(path)
                )
            })
        })
        .collect();
    let hide = format!(
        "{hide}\nfor (const [n, value] of [{tags}]) {{ const p = globalThis[n]?.prototype; if (p && !Object.hasOwn(p, Symbol.toStringTag)) Object.defineProperty(p, Symbol.toStringTag, {{ value, configurable: true }}); }}"
    );
    let sources = [
        ("base.js", include_str!("../js/base.js").to_string()),
        // as thaw-js's web/console.rs wraps it: the global `console` is what the file builds
        (
            "console.js",
            format!(
                "globalThis.console = (function () {{\n{}\nreturn globalConsole;\n}})();",
                thaw_js!("web/console.js")
            ),
        ),
        (
            "buffer.js",
            embedded(thaw_js!("buffer.rs"), "const BUFFER_PRELUDE").to_string(),
        ),
        (
            "dom_exception.js",
            thaw_js!("web/dom_exception.js").to_string(),
        ),
        // over buffer.js's stand-ins, as thaw-js installs it
        ("text_codec.js", wrapped(thaw_js!("web/text_codec.js"))),
        ("event_target.js", wrapped(thaw_js!("web/event_target.js"))),
        ("atob.js", b64),
        ("structured_clone.js", clone),
        ("performance.js", wrapped(thaw_js!("web/performance.js"))),
        ("navigator.js", wrapped(thaw_js!("web/navigator.js"))),
        ("messaging.js", wrapped(thaw_js!("web/messaging.js"))),
        // as thaw-js installs them: the wire of a message, the stdio shim, then `node:worker_threads`
        (
            "worker_stream.js",
            thaw_js!("web/worker_stream.js").to_string(),
        ),
        ("worker_wire.js", wrapped(thaw_js!("web/worker_wire.js"))),
        (
            "worker_threads.js",
            thaw_js!("web/worker_threads.js").to_string(),
        ),
        ("abort.js", thaw_js!("web/abort.js").to_string()),
        ("blob.js", thaw_js!("web/blob.js").to_string()),
        ("headers.js", include_str!("../js/headers.js").to_string()),
        ("fetch.js", wrapped(thaw_js!("web/fetch.js"))),
        ("streams.js", thaw_js!("web/streams.js").to_string()),
        (
            "url.js",
            embedded(thaw_js!("url.rs"), "const URL_PRELUDE").to_string(),
        ),
        // as thaw-js installs them: the web `crypto` global, then `node:crypto` over it
        ("crypto.js", wrapped(thaw_js!("web/crypto.js"))),
        ("node_crypto.js", wrapped(thaw_js!("web/node_crypto.js"))),
        // the helpers compiled dynamic-value code calls by name
        (
            "dynamic.js",
            embedded(thaw_js!("sysio.rs"), "const DYNAMIC_HELPERS").to_string(),
        ),
        // the helpers thaw-js installs in the realm that serves compiled code
        (
            "dynamic_prelude.js",
            thaw_js!("dynamic_prelude.js").to_string(),
        ),
        (
            "process_members.js",
            thaw_js!("web/process_members.js").to_string(),
        ),
        ("module_load_list.js", load_list),
        ("websocket.js", wrapped(thaw_js!("web/websocket.js"))),
        ("async_hooks.js", thaw_js!("web/async_hooks.js").to_string()),
        // node:test `mock.timers`, over base.js's timers
        (
            "test_mock_timers.js",
            wrapped(thaw_js!("web/test_mock_timers.js")),
        ),
        ("iterators.js", iterators),
        ("iterator_from.js", from.to_string()),
        ("util_types.js", types),
        ("bridge.js", bridge),
        ("globals", hide),
    ];
    for (name, source) in sources {
        v8::tc_scope!(let tc, scope);
        let code = v8::String::new(tc, &source).unwrap();
        if v8::Script::compile(tc, code, None)
            .and_then(|s| s.run(tc))
            .is_none()
        {
            let why = tc.exception().map(|e| e.to_rust_string_lossy(tc));
            panic!("thaw-v8: {name}: {}", why.unwrap_or_default());
        }
    }
}
