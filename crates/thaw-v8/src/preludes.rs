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
        ("structured_clone.js", clone),
        ("messaging.js", wrapped(thaw_js!("web/messaging.js"))),
        ("abort.js", thaw_js!("web/abort.js").to_string()),
        ("blob.js", thaw_js!("web/blob.js").to_string()),
        ("headers.js", include_str!("../js/headers.js").to_string()),
        ("fetch.js", wrapped(thaw_js!("web/fetch.js"))),
        ("streams.js", thaw_js!("web/streams.js").to_string()),
        (
            "url.js",
            embedded(thaw_js!("url.rs"), "const URL_PRELUDE").to_string(),
        ),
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
        ("websocket.js", wrapped(thaw_js!("web/websocket.js"))),
        ("iterators.js", iterators),
        ("iterator_from.js", from.to_string()),
        ("bridge.js", bridge),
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
