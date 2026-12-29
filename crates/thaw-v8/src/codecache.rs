//! V8 code caches for package bundles: `thaw build` compiles each bundle (without running it) through this library
//! and links the result into the program, which then skips parsing and compiling it at start.
//! A blob is `[hash of the compiled source, 8 bytes][V8 cache]`: V8 itself only compares source lengths.

use std::hash::{DefaultHasher, Hasher};
use std::sync::Mutex;

use v8::script_compiler::{
    compile_unbound_script, CachedData, CompileOptions, NoCacheReason, Source,
};

static CACHES: Mutex<Vec<(u64, &'static [u8])>> = Mutex::new(Vec::new());

/// The function a bundle runs as, as `register` in js/bridge.js calls it.
fn wrap(name: &str, bundle: &str) -> String {
    format!("(function (module, exports, queueMicrotask) {{\n{bundle}\n//# sourceURL={name}\n}})")
}

fn hash(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(source.as_bytes());
    hasher.finish()
}

fn cache_for(source: &str) -> Option<&'static [u8]> {
    let wanted = hash(source);
    let caches = CACHES.lock().unwrap_or_else(|e| e.into_inner());
    caches
        .iter()
        .find(|(found, _)| *found == wanted)
        .map(|(_, data)| *data)
}

/// The bundle's function, from its cache when there is one. `None` leaves the exception pending.
pub(crate) fn compile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    bundle: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let source = wrap(name, bundle);
    let text = v8::String::new(scope, &source)?;
    let (mut source, options) = match cache_for(&source) {
        Some(data) => (
            Source::new_with_cached_data(text, None, CachedData::new(data)),
            CompileOptions::ConsumeCodeCache,
        ),
        None => (Source::new(text, None), CompileOptions::NoCompileOptions),
    };
    compile_unbound_script(scope, &mut source, options, NoCacheReason::NoReason)?
        .bind_to_current_context(scope)
        .run(scope)
}

/// Registers a blob `thaw_v8_compile_code_cache` produced; called by the program's constructor before `main`.
///
/// # Safety
/// `data` points to `len` bytes that live as long as the program.
#[no_mangle]
pub unsafe extern "C" fn thaw_v8_add_code_cache(data: *const u8, len: usize) {
    // SAFETY: the caller's contract.
    let blob: &'static [u8] = unsafe { std::slice::from_raw_parts(data, len) };
    let Some((hash, cache)) = blob.split_first_chunk::<8>() else {
        return;
    };
    let mut caches = CACHES.lock().unwrap_or_else(|e| e.into_inner());
    caches.push((u64::from_le_bytes(*hash), cache));
}

/// Compiles every function of a bundle, without running it. Returns the blob (never freed: the caller is the
/// build, which exits), or null when the bundle does not compile.
///
/// # Safety
/// `name` and `bundle` point to that many bytes; `out_len` is writable.
#[no_mangle]
pub unsafe extern "C" fn thaw_v8_compile_code_cache(
    name: *const u8,
    name_len: usize,
    bundle: *const u8,
    bundle_len: usize,
    out_len: *mut usize,
) -> *const u8 {
    // SAFETY: the caller's contract.
    let (name, bundle) = unsafe {
        (
            std::slice::from_raw_parts(name, name_len),
            std::slice::from_raw_parts(bundle, bundle_len),
        )
    };
    let source = wrap(
        &String::from_utf8_lossy(name),
        &String::from_utf8_lossy(bundle),
    );
    let cache = crate::enter(|scope, _| {
        v8::tc_scope!(let scope, scope);
        let text = v8::String::new(scope, &source)?;
        let mut input = Source::new(text, None);
        compile_unbound_script(
            scope,
            &mut input,
            CompileOptions::EagerCompile,
            NoCacheReason::NoReason,
        )?
        .create_code_cache()
        .map(|data| data.to_vec())
    });
    let Some(cache) = cache else {
        return std::ptr::null();
    };
    let mut blob = hash(&source).to_le_bytes().to_vec();
    blob.extend(cache);
    let blob = blob.leak();
    // SAFETY: the caller's contract.
    unsafe { *out_len = blob.len() };
    blob.as_ptr()
}
