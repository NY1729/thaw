//! `dlopen` family. On unix these are libc's; on Windows they are `LoadLibraryExW` / `GetProcAddress`.

#[cfg(unix)]
pub(crate) use libc::{
    dlclose, dlerror, dlopen, dlsym, RTLD_DEFAULT, RTLD_GLOBAL, RTLD_LOCAL, RTLD_NOW,
};

#[cfg(windows)]
mod stub {
    //! `LoadLibraryExW` family behind the dlopen names. An addon imports the Node-API from `thaw_napi.dll`, so that
    //! module is loaded first, from the per-user shared directory (`THAW_RT_DIR\napi`, `%LOCALAPPDATA%\thaw\rt\napi`)
    //! or beside the executable; a module with that base name already loaded satisfies the addon's import.
    use libc::{c_char, c_int, c_void};
    use std::ffi::CStr;
    use std::sync::{Mutex, Once};

    #[allow(dead_code)]
    pub(crate) const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
    pub(crate) const RTLD_NOW: c_int = 0;
    pub(crate) const RTLD_GLOBAL: c_int = 0;
    pub(crate) const RTLD_LOCAL: c_int = 0;

    extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
        fn FreeLibrary(module: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;

    static LAST_ERROR: Mutex<Option<std::ffi::CString>> = Mutex::new(None);
    static NAPI_DLL: Once = Once::new();

    fn trace(message: &str) {
        if std::env::var_os("THAW_NAPI_TRACE").is_some() {
            eprintln!("thaw-napi: {message}");
        }
    }

    fn wide(path: &str) -> Vec<u16> {
        path.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn remember(message: String) {
        if let Ok(mut slot) = LAST_ERROR.lock() {
            *slot = std::ffi::CString::new(message).ok();
        }
    }

    fn ensure_napi_dll() {
        NAPI_DLL.call_once(|| {
            let mut dirs = Vec::new();
            if let Ok(dir) = std::env::var("THAW_RT_DIR") {
                dirs.push(std::path::PathBuf::from(dir).join("napi"));
            }
            if let Ok(dir) = std::env::var("LOCALAPPDATA") {
                dirs.push(
                    std::path::Path::new(&dir)
                        .join("thaw")
                        .join("rt")
                        .join("napi"),
                );
            }
            if let Some(dir) = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
            {
                dirs.push(dir);
            }
            for dir in dirs {
                let candidate = dir.join("thaw_napi.dll");
                if candidate.is_file() {
                    let name = wide(&candidate.to_string_lossy());
                    // SAFETY: `name` is NUL terminated; the module stays loaded for the process lifetime.
                    unsafe {
                        LoadLibraryExW(
                            name.as_ptr(),
                            std::ptr::null_mut(),
                            LOAD_WITH_ALTERED_SEARCH_PATH,
                        )
                    };
                    return;
                }
            }
        });
    }

    pub(crate) unsafe fn dlopen(path: *const c_char, _flags: c_int) -> *mut c_void {
        let Ok(text) = CStr::from_ptr(path).to_str() else {
            remember("addon path is not UTF-8".into());
            return std::ptr::null_mut();
        };
        // Not for libuv (`libuv.so.1` is probed on every platform and is simply absent here).
        if text.ends_with(".so.1") {
            remember(format!("{text}: not available on Windows"));
            return std::ptr::null_mut();
        }
        ensure_napi_dll();
        let name = wide(text);
        let module = LoadLibraryExW(
            name.as_ptr(),
            std::ptr::null_mut(),
            LOAD_WITH_ALTERED_SEARCH_PATH,
        );
        if module.is_null() {
            remember(format!(
                "LoadLibraryExW({text}) failed with error {}",
                GetLastError()
            ));
        }
        module
    }
    pub(crate) unsafe fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void {
        let module = if handle.is_null() {
            GetModuleHandleW(std::ptr::null())
        } else {
            handle
        };
        let address = GetProcAddress(module, name);
        trace(&format!("dlsym {:?} -> {address:?}", CStr::from_ptr(name)));
        address
    }
    pub(crate) unsafe fn dlclose(handle: *mut c_void) -> c_int {
        if FreeLibrary(handle) != 0 {
            0
        } else {
            1
        }
    }
    pub(crate) unsafe fn dlerror() -> *const c_char {
        match LAST_ERROR.lock() {
            Ok(slot) => slot.as_ref().map_or(std::ptr::null(), |text| text.as_ptr()),
            Err(_) => std::ptr::null(),
        }
    }
}
#[cfg(windows)]
pub(crate) use stub::*;
