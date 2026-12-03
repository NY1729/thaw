//! Link-time stand-ins for the standalone thaw-js test binaries on Windows.
//!
//! `thaw_js` calls a few thaw-std symbols that compiled programs provide at final link time. ELF linkers drop
//! the unreferenced callers with `--gc-sections`; MSVC `link.exe` resolves every symbol of a pulled-in object
//! first, so these binaries need definitions. They are never reached (only compiled programs call the callers).
#![cfg(windows)]

#[no_mangle]
pub extern "C" fn thaw_json_parse(_text: *const std::os::raw::c_char) -> *mut u8 {
    eprintln!("thaw_json_parse is provided by thaw-std and is not available in this binary");
    std::process::abort()
}
