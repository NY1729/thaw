//! Node v22.23.1 `lib/internal/streams/*` modules, verbatim, each wrapped as a module definition for the registry's
//! `stream` builtin (the glue that supplies `primordials`, `internal/errors`, ... lives next to the registry source).
//!
//! MIT license, Copyright Joyent, Inc. and other Node contributors (see the header of `streams_writable.js`).

macro_rules! define {
    ($name:literal, $file:literal) => {
        concat!(
            "__streamsDefine('",
            $name,
            "', function(require, module, exports, primordials, process) {\n",
            include_str!($file),
            "\n});\n"
        )
    };
}

/// The Writable-side stream modules (Stage 1 of the port): writable, destroy, state, end-of-stream, utils,
/// and add-abort-signal (the `Stream` base is the registry's own, see its glue), as `__streamsDefine('internal/streams/<name>', fn)` calls.
pub const STREAMS_WRITABLE_MODULES: &str = concat!(
    define!("internal/streams/writable", "streams_writable.js"),
    define!("internal/streams/destroy", "streams_destroy.js"),
    define!("internal/streams/state", "streams_state.js"),
    define!("internal/streams/end-of-stream", "streams_eos.js"),
    define!("internal/streams/utils", "streams_utils.js"),
    define!("internal/streams/add-abort-signal", "streams_abort.js"),
    // Stage 2: the Readable side.
    define!("internal/streams/readable", "streams_readable.js"),
    define!("internal/streams/from", "streams_from.js"),
    // Stage 3: Duplex, Transform, PassThrough, pipeline, compose and the Readable operators.
    define!("internal/streams/duplex", "streams_duplex.js"),
    define!("internal/streams/transform", "streams_transform.js"),
    define!("internal/streams/passthrough", "streams_passthrough.js"),
    define!("internal/streams/duplexify", "streams_duplexify.js"),
    define!("internal/streams/pipeline", "streams_pipeline.js"),
    define!("internal/streams/compose", "streams_compose.js"),
    define!("internal/streams/operators", "streams_operators.js"),
    define!("internal/streams/duplexpair", "streams_duplexpair.js"),
);
