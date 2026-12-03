//! Platform layer for the few libc facilities thaw-runtime needs. On unix these are the libc items
//! themselves; on Windows they are CRT bindings or explicit "unsupported" stand-ins (never wrong results).

#[cfg(unix)]
pub use libc::{localtime_r, mktime, pollfd, POLLIN, POLLNVAL, POLLOUT};
#[cfg(unix)]
pub unsafe fn poll(fds: *mut pollfd, count: usize, timeout_ms: i32) -> i32 {
    libc::poll(fds, count as libc::nfds_t, timeout_ms)
}
#[cfg(unix)]
pub use std::os::unix::io::RawFd;

#[cfg(windows)]
pub type RawFd = i32;

#[cfg_attr(not(windows), allow(dead_code))]
/// Error text for every fd/socket facility that has no Windows implementation yet.
pub const UNSUPPORTED_FD: &[u8] =
    b"unsupported on Windows: file descriptor readiness and sockets\0";

#[cfg(windows)]
#[repr(C)]
pub struct pollfd {
    pub fd: RawFd,
    pub events: i16,
    pub revents: i16,
}
#[cfg(windows)]
pub const POLLIN: i16 = 0x300;
#[cfg(windows)]
pub const POLLOUT: i16 = 0x10;
#[cfg(windows)]
pub const POLLNVAL: i16 = 0x4;

/// Windows descriptors are not real sockets yet (pseudo-fd table pending): report failure.
#[cfg(windows)]
pub unsafe fn poll(_fds: *mut pollfd, _count: usize, _timeout_ms: i32) -> i32 {
    -1
}

#[cfg(windows)]
extern "C" {
    fn _localtime64_s(out: *mut libc::tm, time: *const i64) -> libc::c_int;
    fn _mktime64(tm: *mut libc::tm) -> i64;
}

#[cfg(windows)]
pub unsafe fn localtime_r(time: *const libc::time_t, out: *mut libc::tm) -> *mut libc::tm {
    if _localtime64_s(out, time.cast()) == 0 {
        out
    } else {
        std::ptr::null_mut()
    }
}

#[cfg(windows)]
pub unsafe fn mktime(tm: *mut libc::tm) -> libc::time_t {
    _mktime64(tm) as libc::time_t
}

#[cfg(unix)]
pub unsafe fn send_nosignal(fd: RawFd, data: *const u8, len: usize) -> isize {
    libc::send(fd, data.cast(), len, libc::MSG_NOSIGNAL)
}

#[cfg(unix)]
pub unsafe fn recv(fd: RawFd, data: *mut u8, len: usize) -> isize {
    libc::recv(fd, data.cast(), len, 0)
}

/// `SO_ERROR` of a socket: `Ok(pending errno)` or `Err(())` when the query itself failed.
#[cfg(unix)]
pub unsafe fn so_error(fd: RawFd) -> Result<i32, ()> {
    let mut error: libc::c_int = 0;
    let mut length = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let result = libc::getsockopt(
        fd,
        libc::SOL_SOCKET,
        libc::SO_ERROR,
        (&mut error as *mut libc::c_int).cast(),
        &mut length,
    );
    if result == 0 {
        Ok(error)
    } else {
        Err(())
    }
}

// Windows sockets are not reachable through fds yet: every call fails (callers already error out earlier).
#[cfg(windows)]
pub unsafe fn send_nosignal(_fd: RawFd, _data: *const u8, _len: usize) -> isize {
    -1
}

#[cfg(windows)]
pub unsafe fn recv(_fd: RawFd, _data: *mut u8, _len: usize) -> isize {
    -1
}

#[cfg(windows)]
pub unsafe fn so_error(_fd: RawFd) -> Result<i32, ()> {
    Err(())
}
