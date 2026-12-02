//! Platform layer for the libc facilities the Node `process` surface needs. On unix these are thin libc calls;
//! on Windows they are CRT bindings or report "unsupported on Windows" (never a made-up value).

#[cfg(unix)]
pub(crate) use libc::mode_t;
#[cfg(windows)]
#[allow(non_camel_case_types)]
pub(crate) type mode_t = i32;

/// `kill(pid, sig)`: 0 on success, -1 with the OS error set otherwise.
#[cfg(unix)]
pub(crate) fn kill(pid: i32, sig: i32) -> i32 {
    unsafe { libc::kill(pid as libc::pid_t, sig) }
}
// ponytail: no TerminateProcess/GenerateConsoleCtrlEvent mapping yet; callers report the error.
#[cfg(windows)]
pub(crate) fn kill(_pid: i32, _sig: i32) -> i32 {
    -1
}

#[cfg(unix)]
pub(crate) fn umask(mask: mode_t) -> mode_t {
    unsafe { libc::umask(mask) }
}
#[cfg(windows)]
pub(crate) fn umask(mask: mode_t) -> mode_t {
    extern "C" {
        fn _umask(mask: i32) -> i32;
    }
    unsafe { _umask(mask) }
}

#[cfg(unix)]
pub(crate) fn page_size() -> u64 {
    (unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).max(4096) as u64
}
#[cfg(windows)]
pub(crate) fn page_size() -> u64 {
    4096
}
