//! `dlopen` family. On unix these are libc's; N-API addons are not loadable on Windows yet, so there every
//! load fails with an explicit "unsupported on Windows" error and symbol lookups find nothing.

#[cfg(unix)]
pub(crate) use libc::{
    dlclose, dlerror, dlopen, dlsym, RTLD_DEFAULT, RTLD_GLOBAL, RTLD_LOCAL, RTLD_NOW,
};

#[cfg(windows)]
mod stub {
    use libc::{c_char, c_int, c_void};

    pub(crate) const RTLD_DEFAULT: *mut c_void = std::ptr::null_mut();
    pub(crate) const RTLD_NOW: c_int = 0;
    pub(crate) const RTLD_GLOBAL: c_int = 0;
    pub(crate) const RTLD_LOCAL: c_int = 0;

    pub(crate) unsafe fn dlopen(_path: *const c_char, _flags: c_int) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub(crate) unsafe fn dlsym(_handle: *mut c_void, _name: *const c_char) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub(crate) unsafe fn dlclose(_handle: *mut c_void) -> c_int {
        0
    }
    pub(crate) unsafe fn dlerror() -> *const c_char {
        c"unsupported on Windows: N-API native addons".as_ptr()
    }
}
#[cfg(windows)]
pub(crate) use stub::*;
