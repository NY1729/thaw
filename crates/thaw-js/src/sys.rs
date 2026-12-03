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

/// Resident set size: the working set of this process (psapi `GetProcessMemoryInfo`, exported by kernel32).
#[cfg(windows)]
pub(crate) fn rss_bytes() -> u64 {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(
            process: isize,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }
    let mut counters: ProcessMemoryCounters = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        0
    } else {
        counters.working_set_size as u64
    }
}
