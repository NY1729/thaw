//! Runs the preludes into a V8 startup snapshot, so a program restores them instead of compiling them.

#[path = "src/preludes.rs"]
mod preludes;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/preludes.rs");
    println!("cargo:rerun-if-changed=js");
    println!("cargo:rerun-if-changed=../thaw-js/src");
    let out =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("preludes.snapshot");
    // a snapshot is only readable on the architecture that wrote it: cross builds start without one
    let blob = (std::env::var("HOST") == std::env::var("TARGET")).then(create);
    std::fs::write(out, blob.unwrap_or_default()).unwrap();
}

/// Natives a prelude stores in a variable while loading (buffer.js, text_codec.js, crypto.js, test_mock_timers.js). Each gets a stand-in that calls whatever the
/// global is then, which after the restore is the native itself.
const CAPTURED: &[&str] = &[
    "__thaw_b64_decode",
    "__thaw_b64_encode",
    "__thaw_hex_decode",
    "__thaw_hex_encode",
    "__thaw_latin1_decode",
    "__thaw_random_fill",
    "__thaw_test_mock_clock",
    "__thaw_utf8_decode",
    "__thaw_utf8_encode",
    "__thaw_utf8_tail",
];

fn create() -> Vec<u8> {
    v8::V8::initialize_platform(v8::new_default_platform(0, false).make_shared());
    v8::V8::initialize();
    let mut creator = v8::Isolate::snapshot_creator(None, None);
    {
        v8::scope!(let handles, &mut creator);
        let context = v8::Context::new(handles, Default::default());
        let scope = &mut v8::ContextScope::new(handles, context);
        for name in CAPTURED {
            let stub = format!("globalThis.{name} = function (a, b, c, d) {{ return globalThis.{name}(a, b, c, d); }};");
            let stub = v8::String::new(scope, &stub).unwrap();
            v8::Script::compile(scope, stub, None)
                .and_then(|script| script.run(scope))
                .expect("stub");
        }
        preludes::run(scope);
        let bare = v8::Context::new(scope, Default::default());
        scope.set_default_context(bare);
        assert_eq!(scope.add_context(context), 0);
    }
    creator
        .create_blob(v8::FunctionCodeHandling::Keep)
        .expect("V8 snapshot")
        .to_vec()
}
