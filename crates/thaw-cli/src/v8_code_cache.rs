//! `--engine=v8`: V8 code caches of the npm bundles, made while building and linked into the program, so it does not
//! parse and compile them at every start. The bundles are compiled by the runtime library the program will run
//! with, and are not run. `THAW_V8_CODE_CACHE=0` turns it off.

use std::ffi::{c_char, c_int, c_void, CString};
use std::fmt::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}
const RTLD_NOW: c_int = 2;

type Compile = unsafe extern "C" fn(*const u8, usize, *const u8, usize, *mut usize) -> *const u8;

/// An object file that registers the caches of `bundles` before `main`, or `None` when there is nothing to add.
pub(crate) fn object(
    runtime_library: &Path,
    bundles: &[(String, String)],
    scratch: &Path,
) -> Option<PathBuf> {
    if bundles.is_empty() || std::env::var("THAW_V8_CODE_CACHE").as_deref() == Ok("0") {
        return None;
    }
    let library = CString::new(runtime_library.as_os_str().as_bytes()).ok()?;
    // SAFETY: the runtime library thaw just built; it is never unloaded.
    let compile: Compile = unsafe {
        let handle = dlopen(library.as_ptr(), RTLD_NOW);
        if handle.is_null() {
            return None;
        }
        let symbol = dlsym(handle, c"thaw_v8_compile_code_cache".as_ptr());
        if symbol.is_null() {
            return None;
        }
        std::mem::transmute::<*mut c_void, Compile>(symbol)
    };
    let mut data = String::new();
    let mut calls = String::new();
    for (index, (name, bundle)) in bundles.iter().enumerate() {
        let mut length = 0;
        // SAFETY: the two strings and `length` outlive the call.
        let blob = unsafe {
            compile(
                name.as_ptr(),
                name.len(),
                bundle.as_ptr(),
                bundle.len(),
                &mut length,
            )
        };
        if blob.is_null() {
            continue;
        }
        let file = scratch.join(format!("code-cache-{index}.bin"));
        // SAFETY: the library returned `length` bytes.
        std::fs::write(&file, unsafe { std::slice::from_raw_parts(blob, length) }).ok()?;
        // the path goes into an assembler string
        let file = file.to_str().filter(|path| !path.contains(['"', '\\']))?;
        let symbol = format!("thaw_code_cache_{index}");
        writeln!(
            data,
            "__asm__(\".pushsection .rodata\\n.globl {symbol}\\n.hidden {symbol}\\n{symbol}:\\n.incbin \\\"{file}\\\"\\n.popsection\\n\");\n\
             extern const unsigned char {symbol}[] __attribute__((visibility(\"hidden\")));"
        )
        .ok()?;
        writeln!(calls, "  thaw_v8_add_code_cache({symbol}, {length}UL);").ok()?;
    }
    if calls.is_empty() {
        return None;
    }
    let source = scratch.join("code-cache.c");
    let object = scratch.join("code-cache.o");
    std::fs::write(
        &source,
        format!(
            "void thaw_v8_add_code_cache(const unsigned char *, unsigned long);\n{data}\
             __attribute__((constructor)) static void thaw_register_code_caches(void) {{\n{calls}}}\n"
        ),
    )
    .ok()?;
    let compiled = std::process::Command::new("cc")
        .arg("-c")
        .arg(&source)
        .arg("-o")
        .arg(&object)
        .status()
        .ok()?;
    compiled.success().then_some(object)
}
