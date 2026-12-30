//! The filesystem behind `__thaw_fs`: paths, descriptors, stat and listing, answering JSON text.
//! No engine types: thaw-js (`sysio.rs`) and thaw-v8 both include it.

use std::io::Write;

use crate::q;

// ----- `globalThis.__thaw_fs(operation, path, value, recursive)` -----
// The synchronous subset of the retired-engine host's filesystem bridge that the registry's `node:fs`
// shim needs for whole-file reads/writes, directory listing and stat. Descriptor operations
// (string- and numeric-flag `fd_open`, read/write/stat/sync/truncate/tell/chmod/utimes/statfs/chown) answer
// ENOSYS where not ported.
// ponytail: add the rest when a package needs them.

thread_local! {
    /// Set while `host_fs` serves a read the caller asked to receive as bytes (`recursive` is unused by reads).
    static BINARY_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The bytes of the last binary read, taken once by `__thaw_fs_take`.
    static PENDING_BYTES: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

/// The `"data":...` field of a read result: hex text, or (for a binary read) an empty marker with the bytes parked
/// for `__thaw_fs_take`, which skips the hex encode, the JSON string and the hex decode.
fn read_data(bytes: Vec<u8>) -> String {
    if BINARY_READ.with(std::cell::Cell::get) {
        PENDING_BYTES.with(|slot| *slot.borrow_mut() = Some(bytes));
        "\"data\":\"\",\"bin\":true".to_string()
    } else {
        format!("\"data\":\"{}\"", hex(&bytes))
    }
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    crate::hexcodec::hex_decode_strict(s)
}

/// The bytes of the last binary read (`__thaw_fs_take`).
pub(crate) fn take_read_bytes() -> Vec<u8> {
    PENDING_BYTES
        .with(|slot| slot.borrow_mut().take())
        .unwrap_or_default()
}

pub(crate) fn hex(b: &[u8]) -> String {
    crate::hexcodec::hex_encode(b)
}

#[cfg(unix)]
fn name_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(unix)]
fn path_from(bytes: Vec<u8>) -> std::path::PathBuf {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(bytes).into()
}

pub(crate) fn fs_code(e: &std::io::Error) -> String {
    #[cfg(unix)]
    if let Some(raw) = e.raw_os_error() {
        // Linux spells ENOTSUP and EOPNOTSUPP alike; Node names both ENOTSUP.
        if raw == libc::ENOTSUP || raw == libc::EOPNOTSUPP {
            return "ENOTSUP".into();
        }
        return match raw {
            libc::EPERM => "EPERM",
            libc::ENOENT => "ENOENT",
            libc::ESRCH => "ESRCH",
            libc::EINTR => "EINTR",
            libc::EIO => "EIO",
            libc::ENXIO => "ENXIO",
            libc::E2BIG => "E2BIG",
            libc::ENOEXEC => "ENOEXEC",
            libc::EBADF => "EBADF",
            libc::ECHILD => "ECHILD",
            libc::EAGAIN => "EAGAIN",
            libc::ENOMEM => "ENOMEM",
            libc::EACCES => "EACCES",
            libc::EFAULT => "EFAULT",
            libc::EBUSY => "EBUSY",
            libc::EEXIST => "EEXIST",
            libc::EXDEV => "EXDEV",
            libc::ENODEV => "ENODEV",
            libc::ENOTDIR => "ENOTDIR",
            libc::EISDIR => "EISDIR",
            libc::EINVAL => "EINVAL",
            libc::ENFILE => "ENFILE",
            libc::EMFILE => "EMFILE",
            libc::ENOTTY => "ENOTTY",
            libc::ETXTBSY => "ETXTBSY",
            libc::EFBIG => "EFBIG",
            libc::ENOSPC => "ENOSPC",
            libc::ESPIPE => "ESPIPE",
            libc::EROFS => "EROFS",
            libc::EMLINK => "EMLINK",
            libc::EPIPE => "EPIPE",
            libc::EDOM => "EDOM",
            libc::ERANGE => "ERANGE",
            libc::EDEADLK => "EDEADLK",
            libc::ENAMETOOLONG => "ENAMETOOLONG",
            libc::ENOLCK => "ENOLCK",
            libc::ENOSYS => "ENOSYS",
            libc::ENOTEMPTY => "ENOTEMPTY",
            libc::ELOOP => "ELOOP",
            libc::EOVERFLOW => "EOVERFLOW",
            libc::EILSEQ => "EILSEQ",
            libc::EADDRINUSE => "EADDRINUSE",
            libc::EADDRNOTAVAIL => "EADDRNOTAVAIL",
            libc::ENETDOWN => "ENETDOWN",
            libc::ENETUNREACH => "ENETUNREACH",
            libc::ECONNABORTED => "ECONNABORTED",
            libc::ECONNRESET => "ECONNRESET",
            libc::ENOBUFS => "ENOBUFS",
            libc::ENOTCONN => "ENOTCONN",
            libc::ETIMEDOUT => "ETIMEDOUT",
            libc::ECONNREFUSED => "ECONNREFUSED",
            libc::EHOSTUNREACH => "EHOSTUNREACH",
            n => return format!("ERRNO_{n}"),
        }
        .into();
    }
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "ENOENT",
        PermissionDenied => "EACCES",
        AlreadyExists => "EEXIST",
        InvalidInput => "EINVAL",
        IsADirectory => "EISDIR",
        NotADirectory => "ENOTDIR",
        _ => "EIO",
    }
    .into()
}

pub(crate) fn fs_err(op: &str, path: &str, e: &std::io::Error) -> String {
    format!(
        "{{\"ok\":false,\"code\":{},\"operation\":{},\"path\":{},\"message\":{}}}",
        q(&fs_code(e)),
        q(op),
        q(path),
        q(&e.to_string())
    )
}

fn ms(t: std::io::Result<std::time::SystemTime>) -> f64 {
    t.ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

fn ns(t: std::io::Result<std::time::SystemTime>) -> i128 {
    t.ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i128)
}

#[cfg(unix)]
fn stat_json(m: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    let ctime_ms = m.ctime() as f64 * 1000.0 + m.ctime_nsec() as f64 / 1e6;
    let t = |s: i64, n: i64| i128::from(s) * 1_000_000_000 + i128::from(n);
    format!(
        "{{\"ok\":true,\"length\":{},\"file\":{},\"directory\":{},\"symlink\":{},\"readonly\":{},\
         \"dev\":{},\"ino\":{},\"mode\":{},\"nlink\":{},\"uid\":{},\"gid\":{},\"rdev\":{},\"blksize\":{},\"blocks\":{},\
         \"atimeMs\":{},\"mtimeMs\":{},\"ctimeMs\":{ctime_ms},\"birthtimeMs\":{},\
         \"exact\":{{\"length\":\"{}\",\"dev\":\"{}\",\"ino\":\"{}\",\"mode\":\"{}\",\"nlink\":\"{}\",\"uid\":\"{}\",\"gid\":\"{}\",\
         \"rdev\":\"{}\",\"blksize\":\"{}\",\"blocks\":\"{}\",\"atimeNs\":\"{}\",\"mtimeNs\":\"{}\",\"ctimeNs\":\"{}\",\"birthtimeNs\":\"{}\"}}}}",
        m.len(),
        m.is_file(),
        m.is_dir(),
        m.file_type().is_symlink(),
        m.permissions().readonly(),
        m.dev(),
        m.ino(),
        m.mode(),
        m.nlink(),
        m.uid(),
        m.gid(),
        m.rdev(),
        m.blksize(),
        m.blocks(),
        ms(m.accessed()),
        ms(m.modified()),
        ms(m.created()),
        m.len(),
        m.dev(),
        m.ino(),
        m.mode(),
        m.nlink(),
        m.uid(),
        m.gid(),
        m.rdev(),
        m.blksize(),
        m.blocks(),
        t(m.atime(), m.atime_nsec()),
        t(m.mtime(), m.mtime_nsec()),
        t(m.ctime(), m.ctime_nsec()),
        ns(m.created())
    )
}

/// A listed entry that changed under the listing: removed (ENOENT), or replaced by a file/directory
/// of the other kind (ENOTDIR). Such entries are skipped, not errors (same rule as the retired-engine host).
#[cfg(unix)]
fn readdir_is_vanished(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

#[cfg(unix)]
fn readdir_json(dir: &std::path::Path, typed: bool, recursive: bool) -> std::io::Result<String> {
    fn visit(
        dir: &std::path::Path,
        prefix: &[u8],
        typed: bool,
        recursive: bool,
        out: &mut Vec<String>,
    ) -> std::io::Result<()> {
        // Sorted per directory by name bytes, like the retired-engine host (libuv scandir order).
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            match entry {
                Ok(e) => entries.push(e),
                Err(e) if readdir_is_vanished(&e) => continue,
                Err(e) => return Err(e),
            }
        }
        entries.sort_by_cached_key(|e| name_bytes(&e.file_name()));
        for entry in entries {
            let name = name_bytes(&entry.file_name());
            let mut rel = prefix.to_vec();
            if !rel.is_empty() {
                rel.push(b'/');
            }
            rel.extend_from_slice(&name);
            let path = entry.path();
            let meta = if typed || recursive {
                match std::fs::symlink_metadata(&path) {
                    Ok(m) => Some(m),
                    Err(e) if readdir_is_vanished(&e) => continue,
                    Err(e) => return Err(e),
                }
            } else {
                None
            };
            out.push(format!(
                "{{\"nameHex\":\"{}\",\"relativeHex\":\"{}\",\"pathHex\":\"{}\",\"parentPath\":{},\"stat\":{}}}",
                hex(&name),
                hex(&rel),
                hex(&name_bytes(path.as_os_str())),
                q(&dir.to_string_lossy()),
                meta.as_ref().map_or("null".into(), stat_json)
            ));
            if recursive && meta.is_some_and(|m| m.is_dir()) {
                match visit(&path, &rel, typed, recursive, out) {
                    Err(e) if readdir_is_vanished(&e) => {}
                    other => other?,
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(dir, &[], typed, recursive, &mut out)?;
    Ok(format!("{{\"ok\":true,\"entries\":[{}]}}", out.join(",")))
}

// Process-wide: async fn bodies run on coroutine threads, so fds opened on one thread must be
// visible from another. The lock covers only table access, never file IO; ops work on a dup
// (`try_clone`, same open file description, so the offset is shared as with a real fd).
// ponytail: one global table lock, per-fd locks if fd-heavy threads contend
static FDS: std::sync::Mutex<(u32, std::collections::BTreeMap<u32, std::fs::File>)> =
    std::sync::Mutex::new((10, std::collections::BTreeMap::new()));

fn fds() -> std::sync::MutexGuard<'static, (u32, std::collections::BTreeMap<u32, std::fs::File>)> {
    FDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Numeric open flags (`#bits`, the shim's Linux/x86 O_* values) as `libc::open`, translated bit by bit
/// to the host's own O_* values (aarch64 differs, e.g. O_NOFOLLOW). Unknown bits or a bad number are EINVAL.
#[cfg(unix)]
fn open_numeric_flags(
    p: &std::path::Path,
    bits: &str,
    mode: u32,
) -> std::io::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let einval = || std::io::Error::from_raw_os_error(libc::EINVAL);
    let bits: i32 = bits.parse().map_err(|_| einval())?;
    if bits < 0 || bits & 3 == 3 {
        return Err(einval());
    }
    let mut native = match bits & 3 {
        0 => libc::O_RDONLY,
        1 => libc::O_WRONLY,
        _ => libc::O_RDWR,
    };
    // (shim value, host value); multi-bit entries (O_SYNC) match only when all their bits are set.
    const TABLE: [(i32, i32); 10] = [
        (64, libc::O_CREAT),
        (128, libc::O_EXCL),
        (256, libc::O_NOCTTY),
        (512, libc::O_TRUNC),
        (1024, libc::O_APPEND),
        (2048, libc::O_NONBLOCK),
        (65536, libc::O_DIRECTORY),
        (131072, libc::O_NOFOLLOW),
        (524288, libc::O_CLOEXEC),
        (1052672, libc::O_SYNC),
    ];
    let mut known = 3;
    for (shim, host) in TABLE {
        known |= shim;
        if bits & shim == shim {
            native |= host;
        }
    }
    if bits & !known != 0 {
        return Err(einval());
    }
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| einval())?;
    let raw = unsafe { libc::open(c.as_ptr(), native | libc::O_CLOEXEC, mode as libc::c_uint) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_fd(raw) })
}

/// `fd_open` (string flags: `r`, `w`, `a+`, `wx`, ...; numeric `#bits[,mode]`) and the `fd_*` operations
/// on the files it opened.
#[cfg(unix)]
fn fd_op(op: &str, p: &std::path::Path, path: &str, value: &str) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidInput, m.to_string());
    if op == "fd_open" {
        let (flag, mode) = value
            .split_once(',')
            .ok_or_else(|| bad("missing open mode"))?;
        let mode = mode.parse::<u32>().unwrap_or(0o666);
        let file = if let Some(bits) = flag.strip_prefix('#') {
            open_numeric_flags(p, bits, mode)?
        } else {
            let mut o = std::fs::OpenOptions::new();
            match flag {
                "r" | "rs" => o.read(true),
                "r+" | "rs+" => o.read(true).write(true),
                "w" => o.write(true).create(true).truncate(true),
                "wx" | "xw" => o.write(true).create_new(true),
                "w+" => o.read(true).write(true).create(true).truncate(true),
                "wx+" | "xw+" => o.read(true).write(true).create_new(true),
                "a" | "as" => o.append(true).create(true),
                "ax" | "xa" => o.append(true).create_new(true),
                "a+" | "as+" => o.read(true).append(true).create(true),
                "ax+" | "xa+" => o.read(true).append(true).create_new(true),
                _ => return Err(std::io::Error::from_raw_os_error(libc::ENOSYS)),
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(mode);
            }
            o.open(p)?
        };
        let mut t = fds();
        let fd = t.0;
        t.0 += 1;
        t.1.insert(fd, file);
        return Ok(format!("{{\"ok\":true,\"fd\":{fd}}}"));
    }
    let fd: u32 = path
        .parse()
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EBADF))?;
    if op == "fd_close" {
        return fds()
            .1
            .remove(&fd)
            .map(|_| "{\"ok\":true}".to_string())
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EBADF));
    }
    let mut file = fds()
        .1
        .get(&fd)
        .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EBADF))?
        .try_clone()?;
    match op {
        "fd_read_all" => {
            let mut b = Vec::new();
            file.read_to_end(&mut b)?;
            Ok(format!("{{\"ok\":true,{}}}", read_data(b)))
        }
        "fd_write_all" => {
            file.write_all(&unhex(value).ok_or_else(|| bad("invalid hex"))?)?;
            Ok("{\"ok\":true}".into())
        }
        "fd_read" => {
            let (pos, len) = value
                .split_once(',')
                .ok_or_else(|| bad("invalid read options"))?;
            let mut b = vec![
                0;
                len.parse::<usize>()
                    .map_err(|_| bad("invalid read length"))?
            ];
            let n = if pos == "-1" {
                file.read(&mut b)?
            } else {
                let cursor = file.stream_position()?;
                file.seek(SeekFrom::Start(
                    pos.parse().map_err(|_| bad("invalid read position"))?,
                ))?;
                let r = file.read(&mut b);
                file.seek(SeekFrom::Start(cursor))?;
                r?
            };
            b.truncate(n);
            Ok(format!("{{\"ok\":true,{},\"length\":{n}}}", read_data(b)))
        }
        "fd_write" => {
            let (pos, data) = value
                .split_once(':')
                .ok_or_else(|| bad("invalid write options"))?;
            let b = unhex(data).ok_or_else(|| bad("invalid hex"))?;
            let n = if pos == "-1" {
                file.write(&b)?
            } else {
                let cursor = file.stream_position()?;
                file.seek(SeekFrom::Start(
                    pos.parse().map_err(|_| bad("invalid write position"))?,
                ))?;
                let r = file.write(&b);
                file.seek(SeekFrom::Start(cursor))?;
                r?
            };
            Ok(format!("{{\"ok\":true,\"length\":{n}}}"))
        }
        "fd_stat" => file.metadata().map(|m| stat_json(&m)),
        "fd_sync" => file.sync_all().map(|()| "{\"ok\":true}".into()),
        "fd_datasync" => file.sync_data().map(|()| "{\"ok\":true}".into()),
        "fd_truncate" => value
            .parse::<u64>()
            .map_err(|_| bad("invalid truncate length"))
            .and_then(|len| file.set_len(len))
            .map(|()| "{\"ok\":true}".into()),
        "fd_tell" => file
            .stream_position()
            .map(|position| format!("{{\"ok\":true,\"position\":{position}}}")),
        #[cfg(unix)]
        "fd_chmod" => fs_parse_mode(value)
            .and_then(|mode| {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(mode))
            })
            .map(|()| "{\"ok\":true}".into()),
        #[cfg(unix)]
        "fd_utimes" => {
            use std::os::fd::AsRawFd;
            let mut values = value.split(',');
            let times = [fs_timespec(values.next())?, fs_timespec(values.next())?];
            if unsafe { libc::futimens(file.as_raw_fd(), times.as_ptr()) } == 0 {
                Ok("{\"ok\":true}".into())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
        #[cfg(unix)]
        "fd_chown" => {
            use std::os::fd::AsRawFd;
            let (uid, gid) = fs_owner_ids(value)?;
            if unsafe { libc::fchown(file.as_raw_fd(), uid, gid) } == 0 {
                Ok("{\"ok\":true}".into())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
        #[cfg(unix)]
        "fd_statfs" => {
            use std::os::fd::AsRawFd;
            let fd = file.as_raw_fd();
            let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
            if unsafe { libc::fstatvfs(fd, st.as_mut_ptr()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let st = unsafe { st.assume_init() };
            fs_fstatfs_type(fd).map(|fs_type| fs_statfs_record(&st, fs_type))
        }
        _ => Err(std::io::Error::from_raw_os_error(libc::ENOSYS)),
    }
}

#[cfg(unix)]
fn fs_invalid(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.to_string())
}

#[cfg(unix)]
fn fs_c_path(p: &std::path::Path) -> std::io::Result<std::ffi::CString> {
    std::ffi::CString::new(name_bytes(p.as_os_str()))
        .map_err(|_| fs_invalid("path contains a NUL byte"))
}

#[cfg(unix)]
fn fs_parse_mode(value: &str) -> std::io::Result<u32> {
    match value.parse::<u32>() {
        Ok(mode) if mode <= 0o7777 => Ok(mode),
        _ => Err(fs_invalid("invalid file mode")),
    }
}

/// `"uid,gid"`; -1 leaves that id unchanged.
#[cfg(unix)]
fn fs_owner_ids(value: &str) -> std::io::Result<(libc::uid_t, libc::gid_t)> {
    let mut parts = value.split(',');
    let id = |part: Option<&str>| -> std::io::Result<u32> {
        let n = part
            .ok_or_else(|| fs_invalid("missing owner ID"))?
            .parse::<i64>()
            .map_err(|_| fs_invalid("invalid owner ID"))?;
        if n == -1 {
            Ok(u32::MAX)
        } else {
            u32::try_from(n).map_err(|_| fs_invalid("invalid owner ID"))
        }
    };
    let uid = id(parts.next())?;
    let gid = id(parts.next())?;
    Ok((uid as libc::uid_t, gid as libc::gid_t))
}

#[cfg(unix)]
fn fs_chown(p: &std::path::Path, value: &str, follow: bool) -> std::io::Result<()> {
    let (uid, gid) = fs_owner_ids(value)?;
    let c = fs_c_path(p)?;
    let r = unsafe {
        if follow {
            libc::chown(c.as_ptr(), uid, gid)
        } else {
            libc::lchown(c.as_ptr(), uid, gid)
        }
    };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn fs_create_dir_mode(p: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(mode).create(p)
}

/// Creates `p` and any missing parents, each with `mode`; returns the first directory actually created.
#[cfg(unix)]
fn fs_mkdir_recursive(
    p: &std::path::Path,
    mode: u32,
) -> std::io::Result<Option<std::path::PathBuf>> {
    match fs_create_dir_mode(p, mode) {
        Ok(()) => Ok(Some(p.to_path_buf())),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && p.is_dir() => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = p
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .ok_or(e)?;
            let first = fs_mkdir_recursive(parent, mode)?;
            match fs_create_dir_mode(p, mode) {
                Ok(()) => Ok(first.or_else(|| Some(p.to_path_buf()))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && p.is_dir() => Ok(first),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn fs_mkdir_with_mode(
    p: &std::path::Path,
    mode: u32,
    recursive: bool,
) -> std::io::Result<Option<std::path::PathBuf>> {
    if !recursive {
        fs_create_dir_mode(p, mode)?;
        return Ok(None);
    }
    fs_mkdir_recursive(p, mode)
}

#[cfg(unix)]
pub(crate) fn fs_timespec(value: Option<&str>) -> std::io::Result<libc::timespec> {
    let seconds = value
        .ok_or_else(|| fs_invalid("missing timestamp"))?
        .parse::<f64>()
        .map_err(|_| fs_invalid("invalid timestamp"))?;
    if !seconds.is_finite() {
        return Err(fs_invalid("invalid timestamp"));
    }
    // outside the i64 second range: refuse before the arithmetic below can overflow
    if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&seconds) {
        return Err(fs_invalid("timestamp out of range"));
    }
    let mut sec = seconds.trunc() as i128;
    let mut nsec = ((seconds - sec as f64) * 1_000_000_000.0).trunc() as i128;
    if nsec < 0 {
        sec -= 1;
        nsec += 1_000_000_000;
    } else if nsec >= 1_000_000_000 {
        sec += 1;
        nsec -= 1_000_000_000;
    }
    if sec < libc::time_t::MIN as i128
        || sec > libc::time_t::MAX as i128
        || !(0..1_000_000_000).contains(&nsec)
    {
        return Err(fs_invalid("timestamp out of range"));
    }
    Ok(libc::timespec {
        tv_sec: sec as libc::time_t,
        tv_nsec: nsec as libc::c_long,
    })
}

#[cfg(unix)]
fn fs_path_utimes(p: &std::path::Path, value: &str, flags: libc::c_int) -> std::io::Result<()> {
    let mut values = value.split(',');
    let times = [fs_timespec(values.next())?, fs_timespec(values.next())?];
    let c = fs_c_path(p)?;
    if unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "aix"
))]
fn fs_statfs_type(c: &std::ffi::CString) -> std::io::Result<u64> {
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { st.assume_init() }.f_type as u64)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "aix"
)))]
fn fs_statfs_type(_: &std::ffi::CString) -> std::io::Result<u64> {
    Ok(0)
}

#[cfg(unix)]
pub(crate) fn fs_statfs_record(st: &libc::statvfs, fs_type: u64) -> String {
    serde_json::json!({
        "ok": true, "type": fs_type, "bsize": st.f_bsize, "blocks": st.f_blocks,
        "bfree": st.f_bfree, "bavail": st.f_bavail, "files": st.f_files, "ffree": st.f_ffree,
        "exact": {
            "type": fs_type.to_string(), "bsize": st.f_bsize.to_string(), "blocks": st.f_blocks.to_string(),
            "bfree": st.f_bfree.to_string(), "bavail": st.f_bavail.to_string(),
            "files": st.f_files.to_string(), "ffree": st.f_ffree.to_string(),
        },
    })
    .to_string()
}

#[cfg(unix)]
fn fs_statfs(p: &std::path::Path) -> std::io::Result<String> {
    let c = fs_c_path(p)?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let st = unsafe { st.assume_init() };
    Ok(fs_statfs_record(&st, fs_statfs_type(&c)?))
}

#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "aix"
))]
fn fs_fstatfs_type(fd: std::os::fd::RawFd) -> std::io::Result<u64> {
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(fd, st.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { st.assume_init() }.f_type as u64)
}

#[cfg(all(
    unix,
    not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "aix"
    ))
))]
fn fs_fstatfs_type(_: std::os::fd::RawFd) -> std::io::Result<u64> {
    Ok(0)
}

// ---- mkdtemp ----
#[cfg(unix)]
fn fs_mkdtemp(prefix: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    use std::os::unix::fs::DirBuilderExt;
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    for _ in 0..8 {
        let mut random = [0u8; 6];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let mut name = prefix.as_os_str().to_os_string();
        name.push(
            random
                .iter()
                .map(|b| CHARS[usize::from(*b) % CHARS.len()] as char)
                .collect::<String>(),
        );
        let created = std::path::PathBuf::from(name);
        match std::fs::DirBuilder::new().mode(0o700).create(&created) {
            Ok(()) => {
                return Ok(format!(
                    "{{\"ok\":true,\"path\":{},\"pathHex\":\"{}\"}}",
                    q(&created.to_string_lossy()),
                    hex(&name_bytes(created.as_os_str()))
                ))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from_raw_os_error(libc::EEXIST))
}

// ---- cp / copy_guard / copy_excl (ported from the retired-engine host) ----
#[cfg(unix)]
fn fs_same_metadata(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(unix)]
fn fs_same_file(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<bool> {
    let source_meta = std::fs::metadata(source)?;
    match std::fs::metadata(destination) {
        Ok(dest_meta) => Ok(fs_same_metadata(&source_meta, &dest_meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(unix)]
fn fs_copy_destination_resolved(
    destination: &std::path::Path,
) -> std::io::Result<std::path::PathBuf> {
    use std::path::Component;
    let absolute = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        std::env::current_dir()?.join(destination)
    };
    let mut resolved = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => resolved.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                resolved.push(name);
                match std::fs::canonicalize(&resolved) {
                    Ok(path) => resolved = path,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        if std::fs::symlink_metadata(&resolved)
                            .is_ok_and(|m| m.file_type().is_symlink())
                        {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidInput,
                                "unresolved destination symlink",
                            ));
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    Ok(resolved)
}

#[cfg(unix)]
pub(crate) fn fs_copy_unsafe_relation(
    source: &std::path::Path,
    destination: &std::path::Path,
    dereference: bool,
) -> std::io::Result<bool> {
    let source_link = std::fs::symlink_metadata(source)?;
    if source_link.file_type().is_symlink() && !dereference {
        return match std::fs::symlink_metadata(destination) {
            Ok(dest_link) => Ok(fs_same_metadata(&source_link, &dest_link)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        };
    }
    if fs_same_file(source, destination)? {
        return Ok(true);
    }
    let canonical_source = std::fs::canonicalize(source)?;
    let canonical_destination = fs_copy_destination_resolved(destination)?;
    Ok(canonical_destination == canonical_source
        || (source_link.is_dir() || (dereference && std::fs::metadata(source)?.is_dir()))
            && canonical_destination.starts_with(&canonical_source))
}

#[cfg(unix)]
fn fs_copy_file(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<u64> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let same = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "source and destination are the same file",
        )
    };
    let mut input = std::fs::File::open(source)?;
    let source_meta = input.metadata()?;
    if fs_same_file(source, destination)? {
        return Err(same());
    }
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .mode(source_meta.permissions().mode() & 0o7777)
        .open(destination)?;
    if fs_same_metadata(&source_meta, &output.metadata()?) {
        return Err(same());
    }
    output.set_len(0)?;
    let bytes = std::io::copy(&mut input, &mut output)?;
    output.set_permissions(source_meta.permissions())?;
    Ok(bytes)
}

#[cfg(unix)]
fn fs_copy_exclusive(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::io::Result<u64> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut input = std::fs::File::open(source)?;
    let source_meta = input.metadata()?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(source_meta.permissions().mode() & 0o7777)
        .open(destination)?;
    let bytes = std::io::copy(&mut input, &mut output)?;
    output.set_permissions(source_meta.permissions())?;
    Ok(bytes)
}

#[cfg(unix)]
pub(crate) fn fs_copy_recursive(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::io::Result<u64> {
    if std::fs::symlink_metadata(source)?.is_dir() {
        if fs_copy_unsafe_relation(source, destination, false)? {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "destination is source or its descendant",
            ));
        }
        std::fs::create_dir_all(destination)?;
        let mut copied = 0;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copied += fs_copy_recursive(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(copied)
    } else {
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        fs_copy_file(source, destination)
    }
}

#[cfg(unix)]
pub(crate) fn host_fs(op: &str, path: &str, value: &str, recursive: bool) -> String {
    let (op, raw_value) = op
        .strip_suffix("_raw_value")
        .map_or((op, false), |b| (b, true));
    let (op, raw_path) = op.strip_suffix("_raw").map_or((op, false), |b| (b, true));
    let bad = |m: &str| {
        fs_err(
            op,
            path,
            &std::io::Error::new(std::io::ErrorKind::InvalidInput, m.to_string()),
        )
    };
    let to_path = |s: &str, raw: bool| -> Option<std::path::PathBuf> {
        if raw {
            unhex(s).map(path_from)
        } else {
            Some(s.into())
        }
    };
    let Some(p) = to_path(path, raw_path) else {
        return bad("invalid raw path");
    };
    if path.contains('\0') || value.contains('\0') {
        return bad("path contains a NUL byte");
    }
    let v = to_path(value, raw_value).unwrap_or_default();
    let ok = |r: std::io::Result<()>| r.map(|()| "{\"ok\":true}".to_string());
    BINARY_READ
        .with(|flag| flag.set(recursive && matches!(op, "read" | "fd_read" | "fd_read_all")));
    let result: std::io::Result<String> = match op {
        _ if op.starts_with("fd_") => fd_op(op, &p, path, value),
        "exists" => Ok(format!("{{\"ok\":true,\"exists\":{}}}", p.exists())),
        "access" => {
            let mode = value.parse::<i32>().unwrap_or(0);
            let c = std::ffi::CString::new(name_bytes(p.as_os_str())).unwrap_or_default();
            if unsafe { libc::access(c.as_ptr(), mode) } == 0 {
                Ok("{\"ok\":true}".into())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
        "read" => std::fs::read(&p).map(|b| format!("{{\"ok\":true,{}}}", read_data(b))),
        "write" => ok(std::fs::write(&p, unhex(value).unwrap_or_default())),
        "append" => ok(std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .and_then(|mut f| f.write_all(&unhex(value).unwrap_or_default()))),
        "mkdir" | "mkdir_mode" => {
            let mode = if op == "mkdir" {
                Ok(0o777)
            } else {
                fs_parse_mode(value)
            };
            mode.and_then(|mode| fs_mkdir_with_mode(&p, mode, recursive))
                .map(|created| match created {
                    Some(c) => format!(
                        "{{\"ok\":true,\"created\":{},\"createdHex\":\"{}\"}}",
                        q(&c.to_string_lossy()),
                        hex(&name_bytes(c.as_os_str()))
                    ),
                    None => "{\"ok\":true,\"created\":null,\"createdHex\":null}".to_string(),
                })
        }
        "chown" | "lchown" => ok(fs_chown(&p, value, op == "chown")),
        "readdir" => readdir_json(&p, value == "typed", recursive),
        "stat" => std::fs::metadata(&p).map(|m| stat_json(&m)),
        "lstat" => std::fs::symlink_metadata(&p).map(|m| stat_json(&m)),
        "unlink" => ok(std::fs::remove_file(&p)),
        "rmdir" => ok(if recursive {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_dir(&p)
        }),
        "rename" => ok(std::fs::rename(&p, &v)),
        "copy" => fs_copy_file(&p, &v).map(|n| format!("{{\"ok\":true,\"length\":{n}}}")),
        "realpath" | "readlink" => (if op == "realpath" {
            std::fs::canonicalize(&p)
        } else {
            std::fs::read_link(&p)
        })
        .map(|r| {
            format!(
                "{{\"ok\":true,\"path\":{},\"pathHex\":\"{}\"}}",
                q(&r.to_string_lossy()),
                hex(&name_bytes(r.as_os_str()))
            )
        }),
        "chmod" => ok(fs_parse_mode(value).and_then(|mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode))
        })),
        "symlink" => ok(std::os::unix::fs::symlink(&p, &v)),
        "link" => ok(std::fs::hard_link(&p, &v)),
        "truncate" => ok(value
            .parse::<u64>()
            .map_err(|_| fs_invalid("invalid truncate length"))
            .and_then(|len| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&p)
                    .and_then(|f| f.set_len(len))
            })),
        "utimes" => ok(fs_path_utimes(&p, value, 0)),
        "lutimes" => ok(fs_path_utimes(&p, value, libc::AT_SYMLINK_NOFOLLOW)),
        "statfs" => fs_statfs(&p),
        "mkdtemp" => fs_mkdtemp(&p),
        "copy_excl" => fs_copy_exclusive(&p, &v).map(|n| format!("{{\"ok\":true,\"length\":{n}}}")),
        "copy_guard" => fs_copy_unsafe_relation(&p, &v, recursive)
            .map(|u| format!("{{\"ok\":true,\"unsafe\":{u}}}")),
        "cp" => if recursive {
            fs_copy_recursive(&p, &v)
        } else {
            fs_copy_file(&p, &v)
        }
        .map(|n| format!("{{\"ok\":true,\"length\":{n}}}")),
        _ => Err(std::io::Error::from_raw_os_error(libc::ENOSYS)),
    };
    result.unwrap_or_else(|e| fs_err(op, path, &e))
}

#[cfg(not(unix))]
pub(crate) fn host_fs(op: &str, path: &str, _value: &str, _recursive: bool) -> String {
    fs_err(op, path, &std::io::ErrorKind::Unsupported.into())
}
