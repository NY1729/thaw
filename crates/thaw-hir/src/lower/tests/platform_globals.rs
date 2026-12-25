use super::platform_globals;

// Standard globals resolved through `platform_globals::PLATFORM_GLOBALS`.

fn lowering_error(source: &str) -> Option<String> {
    let module = thaw_parser::parse_typescript(source).expect("parse error");
    lower_module(&module).err()
}

#[test]
fn every_platform_global_lowers_in_value_and_typeof_position() {
    let mut failures = Vec::new();
    for (name, _) in platform_globals::PLATFORM_GLOBALS {
        let value = format!("function main(): void {{ const value: any = {name}; }}");
        let typeof_ = format!("function main(): void {{ const kind: string = typeof {name}; }}");
        for source in [value, typeof_] {
            if let Some(error) = lowering_error(&source).filter(|error| error.contains("unknown variable")) {
                failures.push(format!("{name}: {error}"));
            }
        }
    }
    assert!(failures.is_empty(), "platform globals rejected as unknown variables: {failures:?}");
}

/// Platform constructors that `new` still rejects at lowering (`only new Promise<T>` diagnostic).
/// Shrink-only: `Buffer` has no realm constructor (see `compiled_models_keep_their_lowering_under_the_table`).
const UNLISTED_NEW_CTORS_PENDING: &[&str] = &["Buffer"];

#[test]
fn platform_constructors_lower_under_new_to_the_realm_constructor() {
    let mut failures = Vec::new();
    for (name, kind) in platform_globals::PLATFORM_GLOBALS {
        if *kind != platform_globals::GlobalKind::Ctor || UNLISTED_NEW_CTORS_PENDING.contains(name) {
            continue;
        }
        let source = format!("function main(): void {{ const made: any = new {name}(); }}");
        match lower_module(&thaw_parser::parse_typescript(&source).expect("parse error")) {
            Ok(program) => {
                if !format!("{program:?}").contains("constructDynamicValue") {
                    failures.push(format!("{name}: lowered without constructDynamicValue"));
                }
            }
            Err(error) => {
                // A dedicated `new` path with its own argument rules (`new WeakRef()`) may reject
                // the bare call; only an unresolved name is a failure here.
                if error.contains("unknown variable") || error.contains("only `new Promise") {
                    failures.push(format!("{name}: {error}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "platform constructors not lowered under new: {failures:?}");
}

#[test]
fn websocket_constructs_through_the_realm_under_any_and_typed_bindings() {
    for annotation in ["any", "WebSocket"] {
        let source = format!(
            "function main(): void {{ const ws: {annotation} = new WebSocket(\"ws://127.0.0.1:1/chat\"); }}"
        );
        let program = lower_module(&thaw_parser::parse_typescript(&source).expect("parse error"))
            .unwrap_or_else(|error| panic!("`{annotation}` WebSocket failed to lower: {error}"));
        assert!(format!("{program:?}").contains("constructDynamicValue"), "`{annotation}` WebSocket not realm-constructed");
    }
}

#[test]
fn bare_atob_and_btoa_values_coexist_with_the_call_intrinsic() {
    lower(
        "function main(): void { const encode: any = btoa; const decode: any = atob; const text: string = atob(\"YQ==\"); const b64: string = btoa(text); }",
    );
}

#[test]
fn platform_constructor_names_are_opaque_annotations() {
    lower("function main(): void { const socket: WebSocket | undefined = undefined; const init: RequestInit | undefined = undefined; }");
}

#[test]
fn a_user_binding_named_like_a_platform_constructor_is_not_captured() {
    lower(
        "declare function makeSocket(): any; function main(): void { const WebSocket: any = makeSocket(); const socket: any = new WebSocket(); }",
    );
}

// The table must not shadow the pre-table lowering of names with a compiled model.

fn lowered_debug(source: &str) -> String {
    let module = thaw_parser::parse_typescript(source).expect("parse error");
    format!("{:?}", lower_module(&module).expect("lowering failed"))
}

#[test]
fn compiled_models_keep_their_lowering_under_the_table() {
    let weak = lowered_debug(
        "function main(): void { const target: object = { value: 1 }; const reference: WeakRef<object> = new WeakRef(target); const same: boolean = reference.deref() === target; }",
    );
    assert!(!weak.contains("constructDynamicValue"), "WeakRef lowered as a realm construction");
    let typed = lowered_debug(
        "function main(): void { const parts: string = Uint8Array.from([1, 2, 3]).join(\",\"); }",
    );
    assert!(!typed.contains("\"Uint8Array\""), "Uint8Array.from read through the realm global");
    // `new Buffer(n)` is the legacy form: it lowers to `Buffer.alloc` (no realm construction), not a rejection.
    let buffer = lowered_debug("function main(): void { const made: any = new Buffer(4); }");
    assert!(!buffer.contains("constructDynamicValue"), "new Buffer lowered as a realm construction");
}

#[test]
fn frozen_lists_only_name_platform_constructors_and_exclude_compiled_models() {
    for name in platform_globals::DYNAMIC_NEW_CTORS.iter().chain(platform_globals::DYNAMIC_OPAQUE_CTORS) {
        assert_eq!(
            platform_globals::platform_global(name),
            Some(platform_globals::GlobalKind::Ctor),
            "`{name}` is frozen as a dynamic constructor but is not a table constructor"
        );
    }
    for name in ["WeakRef", "Buffer", "Uint8Array"] {
        assert!(!platform_globals::DYNAMIC_NEW_CTORS.contains(&name), "`{name}` in DYNAMIC_NEW_CTORS");
        assert!(!platform_globals::DYNAMIC_OPAQUE_CTORS.contains(&name), "`{name}` in DYNAMIC_OPAQUE_CTORS");
    }
}

// Erased TS wrappers around a special builtin/class object must not hide the special case.

#[test]
fn cast_wrapped_error_stack_trace_limit_lowers_like_the_bare_builtin() {
    let bare = lowered_debug("function main(): void { Error.stackTraceLimit = 0; }");
    assert!(bare.contains("__thaw_error_set_stack_trace_limit"), "bare Error.stackTraceLimit not special-cased");
    for wrapped in [
        "function main(): void { (Error as any).stackTraceLimit = 0; }",
        "function main(): void { (Error as unknown as any).stackTraceLimit = 0; }",
        "function main(): void { (<any>Error).stackTraceLimit = 0; }",
    ] {
        assert_eq!(lowered_debug(wrapped), bare, "{wrapped}");
    }
}

#[test]
fn cast_wrapped_class_static_getter_only_is_still_rejected_as_readonly() {
    let source = |target: &str| {
        format!(
            "class Box {{ static get current(): number {{ return 1; }} }} function main(): void {{ {target}.current = 2; }}"
        )
    };
    let bare = lowering_error(&source("Box")).expect("bare readonly static assignment should be rejected");
    assert!(bare.contains("readonly static member `Box.current`"), "unexpected error: {bare}");
    assert_eq!(lowering_error(&source("(Box as any)")).as_deref(), Some(bare.as_str()));
}

// A timer global read as a value is the realm's function, so `===` against `globalThis.X` holds and a mock of
// the realm global is seen. Calls keep their own lowering (calls.rs / native_timers.rs).
#[test]
fn bare_timer_global_values_lower_to_the_realm_global() {
    for name in ["setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate"] {
        let bare = lowered_debug(&format!("function main(): void {{ const f: any = {name}; }}"));
        assert!(
            bare.contains(&format!("Lit(Str(\"{name}\"))")) && !bare.contains("TypedClosure"),
            "bare `{name}` value not read through getDynamicValue: {bare}"
        );
    }
}

#[test]
fn global_object_timer_values_lower_to_the_realm_property() {
    for object in ["globalThis", "global"] {
        let debug = lowered_debug(&format!("function main(): void {{ const f: any = {object}.setTimeout; }}"));
        assert!(debug.contains("getDynamicProperty"), "{object}.setTimeout not a realm property read: {debug}");
        assert!(!debug.contains("TypedClosure"), "{object}.setTimeout lowered to a typed wrapper: {debug}");
    }
}

// `Date(...)` without `new` and the bare `Date` value are the realm's Date (a mocked clock must
// reach them, like timers); `new Date`, `Date.now|UTC|parse` and `instanceof Date` keep their lowering.

#[test]
fn date_call_without_new_lowers_through_the_realm_date_as_a_string() {
    let call = lowered_debug(
        "function main(): void { const stamp: string = Date(); const width: number = Date().length; const kind: string = typeof Date(); const args: string = (Date as any)(0); }",
    );
    assert!(call.contains("getDynamicValue"), "Date() not read through the realm: {call}");
    assert!(call.contains("Str(\"Date\")"), "Date() not read through the realm: {call}");
}

#[test]
fn bare_date_value_is_the_realm_global_and_identity_compares() {
    let value = lowered_debug(
        "function main(): void { const realDate: any = Date; const same: boolean = Date === realDate; }",
    );
    assert!(value.contains("Str(\"Date\")"), "bare Date not read through the realm: {value}");
}

#[test]
fn native_date_forms_keep_their_lowering() {
    let native = lowered_debug(
        "function main(): void { const d: Date = new Date(0); const now: number = Date.now(); const utc: number = Date.UTC(2020, 0, 1); const parsed: number = Date.parse(\"2020-01-01\"); const is: boolean = d instanceof Date; }",
    );
    assert!(!native.contains("Str(\"Date\")"), "native Date form read through the realm: {native}");
}

#[test]
fn javascript_call_of_an_undeclared_name_throws_at_run_time() {
    let lower = |source: &str, javascript: bool| {
        let module = thaw_parser::parse_typescript(source).expect("parse error");
        crate::set_implicit_any(javascript);
        let program = lower_module(&module);
        crate::set_implicit_any(false);
        program.map(|program| format!("{program:?}"))
    };
    let undeclared = "function main() { nothing(); }";
    let program = lower(undeclared, true).expect("a ReferenceError at run time");
    assert!(program.contains("nothing is not defined"), "{program}");
    assert!(lower(undeclared, false).is_err(), "TypeScript keeps the build error");
    // A real Node global thaw lacks, and a name the program itself binds, stay build errors.
    for source in ["function main() { Iterator(); }", "function main() { if (1) { const late = 1; } late(); }"] {
        assert!(lower(source, true).is_err(), "{source}");
    }
}
