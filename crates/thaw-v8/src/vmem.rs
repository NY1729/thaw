//! cppgc reserves its caged heap as one huge PROT_NONE region and aborts (`Oilpan: CagedHeap reservation`)
//! under `ulimit -v` / RLIMIT_AS. A thaw link with `--wrap=mmap64` sends V8's calls here; without the wrap
//! flag this is unused.

use libc::{c_int, c_void, off_t, size_t};

const GIB: usize = 1 << 30;
/// cppgc's cage (`kCagedHeapMaxReservationSize`), also its alignment.
const CAGE: usize = 16 * GIB;
/// What a cage gets instead. ponytail: caps the cppgc heap (embedder objects, not the JS heap) under a limit.
const SMALL_CAGE: usize = 256 << 20;

unsafe fn mmap(
    addr: *mut c_void,
    len: size_t,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: off_t,
) -> *mut c_void {
    // the system call itself: `mmap64` in this link is the wrapper
    libc::syscall(libc::SYS_mmap, addr, len, prot, flags, fd, offset) as *mut c_void
}

#[no_mangle]
unsafe extern "C" fn __wrap_mmap64(
    addr: *mut c_void,
    len: size_t,
    prot: c_int,
    flags: c_int,
    fd: c_int,
    offset: off_t,
) -> *mut c_void {
    let result = mmap(addr, len, prot, flags, fd, offset);
    // Only cppgc's two cage requests (V8 `OS::Allocate` asks for size + alignment - page), and only once the
    // real one has failed: 2 * CAGE to pick a half of, then CAGE alone.
    let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
    if result != libc::MAP_FAILED
        || prot != libc::PROT_NONE
        || (len != 3 * CAGE - page && len != 2 * CAGE - page)
    {
        return result;
    }
    // An odd multiple of CAGE is aligned and has the address bit cppgc wants set, so V8 keeps this address. It
    // then unmaps the rest of what it asked for, so the addresses are far from where the kernel places mappings.
    for slot in [0x401, 0x403, 0x405, 0x407] {
        let wanted = (slot * CAGE) as *mut c_void;
        let got = mmap(
            wanted,
            SMALL_CAGE,
            prot,
            flags | libc::MAP_FIXED_NOREPLACE,
            fd,
            offset,
        );
        if got == wanted {
            return got;
        }
        if got != libc::MAP_FAILED {
            libc::munmap(got, SMALL_CAGE); // a kernel without MAP_FIXED_NOREPLACE took it as a hint
        }
    }
    result
}
