//! The `node:os` and tty natives, shared with thaw-v8 (included there by path): no engine types. Each crate
//! provides `crate::q`, a JSON string quoter.

use crate::q;

fn read(path: &str) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_string()
}

#[cfg(unix)]
fn user_info(home: &str) -> String {
    use std::ffi::CStr;
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut found) };
    let text = |p: *const libc::c_char| {
        if p.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
        }
    };
    let (name, dir, shell) = if rc == 0 && !found.is_null() {
        (text(pw.pw_name), text(pw.pw_dir), text(pw.pw_shell))
    } else {
        (
            std::env::var("USER").unwrap_or_default(),
            home.to_string(),
            std::env::var("SHELL").unwrap_or_default(),
        )
    };
    format!(
        "{{\"username\":{},\"homedir\":{},\"shell\":{},\"uid\":{uid},\"gid\":{gid}}}",
        q(&name),
        q(&dir),
        q(&shell)
    )
}

#[cfg(not(unix))]
fn user_info(home: &str) -> String {
    format!(
        "{{\"username\":{},\"homedir\":{},\"shell\":{},\"uid\":0,\"gid\":0}}",
        q(&std::env::var("USER").unwrap_or_default()),
        q(home),
        q(&std::env::var("SHELL").unwrap_or_default())
    )
}

pub(crate) fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        v => v,
    }
}

pub(crate) fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        v => v,
    }
}

pub(crate) fn identity() -> String {
    let platform = platform();
    let arch = arch();
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let mut tmp = ["TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "/tmp".into());
    if tmp.len() > 1 && tmp.ends_with('/') {
        tmp.pop();
    }
    let mut host = host_name();
    if host.is_empty() {
        host = "localhost".into();
    }
    format!(
        "{{\"platform\":{},\"arch\":{},\"type\":{},\"hostname\":{},\"homedir\":{},\"tmpdir\":{},\
         \"release\":{},\"version\":{},\"machine\":{},\"endianness\":{},\"userInfo\":{}}}",
        q(platform),
        q(arch),
        q(match platform {
            "linux" => "Linux",
            "darwin" => "Darwin",
            other => other,
        }),
        q(&host),
        q(&home),
        q(&tmp),
        q(&kernel_release()),
        q(&kernel_version()),
        q(std::env::consts::ARCH),
        q(if cfg!(target_endian = "little") {
            "LE"
        } else {
            "BE"
        }),
        user_info(&home)
    )
}

/// `/proc/stat` per-core times in milliseconds, keyed by core number: user, nice, system, idle, irq. The guest columns
/// are already inside user/nice; tick counts that overflow saturate.
pub(crate) fn linux_cpu_times(stat: &str, ticks_per_second: u64) -> Vec<(usize, [u64; 5])> {
    if ticks_per_second == 0 {
        return Vec::new();
    }
    stat.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let index = fields.next()?.strip_prefix("cpu")?.parse::<usize>().ok()?;
            let raw = fields
                .take(6)
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            if raw.len() != 6 {
                return None;
            }
            let milliseconds = |ticks: u64| {
                ((ticks as u128 * 1000) / ticks_per_second as u128).min(u64::MAX as u128) as u64
            };
            Some((
                index,
                [raw[0], raw[1], raw[2], raw[3], raw[5]].map(milliseconds),
            ))
        })
        .collect()
}

/// `/proc/cpuinfo` model name and rounded MHz per processor number.
pub(crate) fn linux_cpu_metadata(
    cpu_info: &str,
) -> std::collections::HashMap<usize, (String, u64)> {
    cpu_info
        .split("\n\n")
        .filter_map(|block| {
            let (mut index, mut model, mut speed) = (None, None, None);
            for line in block.lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                match key.trim() {
                    "processor" => index = value.trim().parse::<usize>().ok(),
                    "model name" => model = Some(value.trim().to_string()),
                    "cpu MHz" => {
                        speed = value
                            .trim()
                            .parse::<f64>()
                            .ok()
                            .map(|mhz| mhz.round() as u64)
                    }
                    _ => {}
                }
            }
            Some((index?, (model.unwrap_or_default(), speed.unwrap_or(0))))
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn host_name() -> String {
    read("/etc/hostname")
}

#[cfg(not(target_os = "macos"))]
fn kernel_release() -> String {
    read("/proc/sys/kernel/osrelease")
}

#[cfg(not(target_os = "macos"))]
fn kernel_version() -> String {
    read("/proc/sys/kernel/version")
}

#[cfg(target_os = "macos")]
fn host_name() -> String {
    sysctl_string("kern.hostname")
}

#[cfg(target_os = "macos")]
fn kernel_release() -> String {
    sysctl_string("kern.osrelease")
}

#[cfg(target_os = "macos")]
fn kernel_version() -> String {
    sysctl_string("kern.version")
}

#[cfg(target_os = "macos")]
fn sysctl_raw(name: &str) -> Vec<u8> {
    let Ok(name) = std::ffi::CString::new(name) else {
        return Vec::new();
    };
    let mut size = 0usize;
    // SAFETY: the first call only asks for the size; the second fills a buffer of that size.
    unsafe {
        if libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return Vec::new();
        }
        let mut buffer = vec![0u8; size];
        if libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return Vec::new();
        }
        buffer.truncate(size);
        buffer
    }
}

#[cfg(target_os = "macos")]
fn sysctl_string(name: &str) -> String {
    let bytes = sysctl_raw(name);
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

#[cfg(target_os = "macos")]
fn sysctl_u64(name: &str) -> u64 {
    let bytes = sysctl_raw(name);
    match bytes.len() {
        4 => u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64,
        8 => u64::from_ne_bytes(bytes[..8].try_into().unwrap()),
        _ => 0,
    }
}

/// Free memory in bytes from the Mach VM statistics (what libuv reports as `os.freemem()`).
#[cfg(target_os = "macos")]
pub(crate) fn free_memory_bytes() -> u64 {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    // SAFETY: vm_statistics64 is plain data; the count is its size in integer_t units.
    unsafe {
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let mut words = (std::mem::size_of::<libc::vm_statistics64>()
            / std::mem::size_of::<libc::integer_t>())
            as libc::mach_msg_type_number_t;
        #[allow(deprecated)]
        let host = libc::mach_host_self();
        let status = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&mut stats as *mut libc::vm_statistics64).cast(),
            &mut words,
        );
        if status == 0 {
            stats.free_count as u64 * page
        } else {
            0
        }
    }
}

/// Mach-backed statistics: per-core load ticks, memory, boot time and load average.
#[cfg(target_os = "macos")]
pub(crate) fn info() -> String {
    let model = sysctl_string("machdep.cpu.brand_string");
    // Apple Silicon exposes no hw.cpufrequency; libuv reports 0 there too.
    let speed = sysctl_u64("hw.cpufrequency") / 1_000_000;
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let milliseconds = |ticks: u32| ticks as u64 * 1000 / hz;
    let mut cpus = Vec::new();
    // SAFETY: host_processor_info allocates the array in our address space; it is freed with vm_deallocate.
    unsafe {
        let mut count: libc::natural_t = 0;
        let mut data: libc::processor_info_array_t = std::ptr::null_mut();
        let mut words: libc::mach_msg_type_number_t = 0;
        #[allow(deprecated)]
        let host = libc::mach_host_self();
        if libc::host_processor_info(
            host,
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut count,
            &mut data,
            &mut words,
        ) == 0
        {
            let loads = data as *const libc::processor_cpu_load_info;
            for index in 0..count as usize {
                let ticks = (*loads.add(index)).cpu_ticks;
                // CPU_STATE_USER, SYSTEM, IDLE, NICE
                cpus.push(format!(
                    "{{\"model\":{},\"speed\":{speed},\"times\":{{\"user\":{},\"nice\":{},\"sys\":{},\"idle\":{},\"irq\":0}}}}",
                    q(&model),
                    milliseconds(ticks[0]),
                    milliseconds(ticks[3]),
                    milliseconds(ticks[1]),
                    milliseconds(ticks[2]),
                ));
            }
            #[allow(deprecated)]
            libc::vm_deallocate(
                libc::mach_task_self(),
                data as libc::vm_address_t,
                words as libc::vm_size_t * std::mem::size_of::<libc::integer_t>(),
            );
        }
    }
    // kern.boottime is a `struct timeval`: tv_sec then tv_usec.
    let boot = sysctl_raw("kern.boottime");
    let uptime = if boot.len() >= 8 {
        let started = i64::from_ne_bytes(boot[..8].try_into().unwrap());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        (now - started).max(0) as f64
    } else {
        0.0
    };
    let mut load = [0f64; 3];
    // SAFETY: getloadavg fills at most three doubles.
    unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
    let par = std::thread::available_parallelism().map_or(1, |n| n.get());
    format!(
        "{{\"cpus\":[{}],\"totalmem\":{},\"freemem\":{},\"uptime\":{uptime},\"loadavg\":[{},{},{}],\"availableParallelism\":{par}}}",
        cpus.join(","),
        sysctl_u64("hw.memsize"),
        free_memory_bytes(),
        load[0],
        load[1],
        load[2],
    )
}

/// `/proc`-backed statistics (zeros where the host has none).
#[cfg(not(target_os = "macos"))]
pub(crate) fn info() -> String {
    let cpuinfo = read("/proc/cpuinfo");
    let field = |key: &str| {
        cpuinfo
            .lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_once(':'))
            .map(|(_, v)| v.trim().to_string())
    };
    let model = field("model name").unwrap_or_default();
    let speed = field("cpu MHz")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0)
        .round() as u64;
    #[cfg(unix)]
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    #[cfg(not(unix))]
    let hz = 100;
    // Per-core model and speed are matched by processor number: a heterogeneous host (big.LITTLE) differs per core.
    let metadata = linux_cpu_metadata(&cpuinfo);
    let cpus: Vec<String> = linux_cpu_times(&read("/proc/stat"), hz)
        .into_iter()
        .map(|(index, [user, nice, sys, idle, irq])| {
            let (core_model, core_speed) = metadata
                .get(&index)
                .map(|(name, mhz)| (if name.is_empty() { &model } else { name }, *mhz))
                .unwrap_or((&model, speed));
            // libuv reports the core's current frequency when the kernel exposes it.
            let current = std::fs::read_to_string(format!(
                "/sys/devices/system/cpu/cpu{index}/cpufreq/scaling_cur_freq"
            ))
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map_or(core_speed, |khz| khz / 1000);
            format!(
                "{{\"model\":{},\"speed\":{current},\"times\":{{\"user\":{user},\"nice\":{nice},\"sys\":{sys},\"idle\":{idle},\"irq\":{irq}}}}}",
                q(core_model),
            )
        })
        .collect();
    let meminfo = read("/proc/meminfo");
    let kb = |key: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
            .unwrap_or(0.0)
            * 1024.0
    };
    let uptime = read("/proc/uptime")
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0);
    let load: Vec<f64> = read("/proc/loadavg")
        .split_whitespace()
        .take(3)
        .map(|v| v.parse().unwrap_or(0.0))
        .collect();
    let load = [0, 1, 2].map(|i| load.get(i).copied().unwrap_or(0.0).to_string());
    let par = std::thread::available_parallelism().map_or(1, |n| n.get());
    format!(
        "{{\"cpus\":[{}],\"totalmem\":{},\"freemem\":{},\"uptime\":{uptime},\"loadavg\":[{}],\"availableParallelism\":{par}}}",
        cpus.join(","),
        kb("MemTotal"),
        kb("MemAvailable"),
        load.join(",")
    )
}

pub(crate) fn priority_result(r: std::io::Result<i32>) -> String {
    match r {
        Ok(v) => format!("{{\"ok\":true,\"value\":{v}}}"),
        Err(e) => {
            let errno = e.raw_os_error();
            let code = match errno {
                Some(3) => "ESRCH",
                Some(13) => "EACCES",
                Some(1) => "EPERM",
                _ if e.kind() == std::io::ErrorKind::InvalidInput => "EINVAL",
                _ => "UNKNOWN",
            };
            format!(
                "{{\"ok\":false,\"code\":\"{code}\",\"errno\":{},\"message\":{}}}",
                errno.map_or(-4094, |n| -n),
                q(&e.to_string())
            )
        }
    }
}

#[cfg(unix)]
pub(crate) fn get_priority(pid: i32) -> std::io::Result<i32> {
    // getpriority can legitimately return -1: errno tells the failure apart
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location() = 0
    };
    #[cfg(target_os = "macos")]
    unsafe {
        *libc::__error() = 0
    };
    let v = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) };
    match std::io::Error::last_os_error() {
        e if v == -1 && e.raw_os_error() != Some(0) => Err(e),
        _ => Ok(v),
    }
}

#[cfg(unix)]
pub(crate) fn set_priority(pid: i32, prio: i32) -> std::io::Result<i32> {
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, prio) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(0)
}

#[cfg(not(unix))]
pub(crate) fn get_priority(_: i32) -> std::io::Result<i32> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
pub(crate) fn set_priority(_: i32, _: i32) -> std::io::Result<i32> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// `os.networkInterfaces()` as JSON: IPv4/IPv6 entries grouped by interface name (POSIX `getifaddrs`; the
/// MAC comes from `/sys/class/net/<name>/address`, all zero when absent), the shape the retired engine returns.
#[cfg(unix)]
pub(crate) fn network_interfaces_json() -> Result<String, String> {
    use std::ffi::CStr;
    use std::net::{Ipv4Addr, Ipv6Addr};

    let mut groups = std::collections::BTreeMap::<String, Vec<serde_json::Value>>::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `head` is a valid out-pointer; the list is walked read-only and freed below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(format!(
            "getifaddrs failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut entry = head;
    while !entry.is_null() {
        // SAFETY: `entry` is a live node of the getifaddrs list.
        let ifa = unsafe { &*entry };
        entry = ifa.ifa_next;
        if ifa.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: a non-null `ifa_addr` points to a sockaddr whose family tells its concrete type.
        let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
        if family != libc::AF_INET && family != libc::AF_INET6 {
            continue;
        }
        // SAFETY: `ifa_name` is a NUL-terminated interface name.
        let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let internal = ifa.ifa_flags & (libc::IFF_LOOPBACK as libc::c_uint) != 0;
        let mac = std::fs::read_to_string(format!("/sys/class/net/{name}/address"))
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "00:00:00:00:00:00".to_string());
        let entries = groups.entry(name).or_default();
        if family == libc::AF_INET {
            // SAFETY: AF_INET addresses are `sockaddr_in`.
            let address = unsafe { *(ifa.ifa_addr as *const libc::sockaddr_in) };
            let ip = Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr));
            let mask_bits = if ifa.ifa_netmask.is_null() {
                0
            } else {
                // SAFETY: the netmask of an AF_INET address is a `sockaddr_in`.
                u32::from_be(
                    unsafe { *(ifa.ifa_netmask as *const libc::sockaddr_in) }
                        .sin_addr
                        .s_addr,
                )
            };
            entries.push(serde_json::json!({
                "address": ip.to_string(), "netmask": Ipv4Addr::from(mask_bits).to_string(), "family": "IPv4",
                "mac": mac, "internal": internal, "cidr": format!("{ip}/{}", mask_bits.count_ones()),
            }));
        } else {
            // SAFETY: AF_INET6 addresses are `sockaddr_in6`.
            let address = unsafe { *(ifa.ifa_addr as *const libc::sockaddr_in6) };
            let ip = Ipv6Addr::from(address.sin6_addr.s6_addr);
            let mask_bytes = if ifa.ifa_netmask.is_null() {
                [0u8; 16]
            } else {
                // SAFETY: the netmask of an AF_INET6 address is a `sockaddr_in6`.
                unsafe { *(ifa.ifa_netmask as *const libc::sockaddr_in6) }
                    .sin6_addr
                    .s6_addr
            };
            let prefix: u32 = mask_bytes.iter().map(|byte| byte.count_ones()).sum();
            entries.push(serde_json::json!({
                "address": ip.to_string(), "netmask": Ipv6Addr::from(mask_bytes).to_string(), "family": "IPv6",
                "mac": mac, "internal": internal, "cidr": format!("{ip}/{prefix}"), "scopeid": address.sin6_scope_id,
            }));
        }
    }
    // SAFETY: `head` came from a successful getifaddrs.
    unsafe { libc::freeifaddrs(head) };
    Ok(serde_json::to_string(&groups).unwrap_or_else(|_| "{}".to_string()))
}

#[cfg(not(unix))]
pub(crate) fn network_interfaces_json() -> Result<String, String> {
    Err("os.networkInterfaces() is not supported on this platform".into())
}

/// Whether `fd` is a terminal.
pub(crate) fn fd_is_tty(fd: i32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::isatty(fd) == 1 }
    }
    #[cfg(not(unix))]
    {
        let _ = fd;
        false
    }
}

/// Node's dotenv reading for `process.loadEnvFile`: `KEY=VALUE` lines with an optional `export ` prefix, `#`
/// comments, quoted values (' " `) that may span lines (`\n` expands inside double quotes), and unquoted values
/// cut at the first `#`. A line without `=` is skipped.
/// ponytail: an unclosed quote falls back to the unquoted rule (what Node does); the `\\n` expansion is the only escape.
pub(crate) fn parse_dotenv(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < src.len() {
        pos += src[pos..].len() - src[pos..].trim_start().len();
        if src[pos..].starts_with('#') {
            pos = src[pos..].find('\n').map_or(src.len(), |i| pos + i + 1);
            continue;
        }
        let line_end = src[pos..].find('\n').map_or(src.len(), |i| pos + i);
        let Some(eq) = src[pos..line_end].find('=') else {
            pos = line_end;
            continue;
        };
        let raw_key = src[pos..pos + eq].trim();
        let key = match raw_key.strip_prefix("export") {
            Some(tail) if tail.starts_with(char::is_whitespace) => tail.trim(),
            _ => raw_key,
        };
        let after_eq = pos + eq + 1;
        let value_start = after_eq
            + (src[after_eq..].len() - src[after_eq..].trim_start_matches([' ', '\t']).len());
        let quote = src[value_start..]
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"' | '`'));
        let closed = quote.and_then(|q| {
            src[value_start + 1..]
                .find(q)
                .map(|i| (q, value_start + 1 + i))
        });
        let value = match closed {
            Some((q, close)) => {
                pos = src[close..].find('\n').map_or(src.len(), |i| close + i);
                let body = &src[value_start + 1..close];
                if q == '"' {
                    body.replace("\\n", "\n")
                } else {
                    body.to_string()
                }
            }
            None => {
                pos = src[value_start..]
                    .find('\n')
                    .map_or(src.len(), |i| value_start + i);
                let line = &src[value_start..pos];
                line.split('#').next().unwrap_or("").trim().to_string()
            }
        };
        if !key.is_empty() {
            out.push((key.to_string(), value));
        }
    }
    out
}

/// Node's `process.kill` signal names with their Linux numbers (the Node `process.kill` signal table).
#[cfg(unix)]
pub(crate) const PROCESS_SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", libc::SIGHUP),
    ("SIGINT", libc::SIGINT),
    ("SIGQUIT", libc::SIGQUIT),
    ("SIGABRT", libc::SIGABRT),
    ("SIGKILL", libc::SIGKILL),
    ("SIGUSR1", libc::SIGUSR1),
    ("SIGSEGV", libc::SIGSEGV),
    ("SIGUSR2", libc::SIGUSR2),
    ("SIGPIPE", libc::SIGPIPE),
    ("SIGALRM", libc::SIGALRM),
    ("SIGTERM", libc::SIGTERM),
    ("SIGCHLD", libc::SIGCHLD),
    ("SIGCONT", libc::SIGCONT),
    ("SIGSTOP", libc::SIGSTOP),
    ("SIGTSTP", libc::SIGTSTP),
];

/// Windows (libuv) signal numbers; only SIGINT, SIGTERM, SIGABRT and SIGSEGV can be hooked through the CRT.
#[cfg(windows)]
pub(crate) const PROCESS_SIGNALS: &[(&str, i32)] = &[
    ("SIGHUP", 1),
    ("SIGINT", libc::SIGINT),
    ("SIGQUIT", 3),
    ("SIGILL", 4),
    ("SIGABRT", libc::SIGABRT),
    ("SIGFPE", 8),
    ("SIGKILL", 9),
    ("SIGSEGV", libc::SIGSEGV),
    ("SIGTERM", libc::SIGTERM),
    ("SIGBREAK", 21),
];

/// Signals whose default action cannot (or must not) be replaced by a listener.
pub(crate) fn signal_not_hookable(sig: i32) -> bool {
    #[cfg(unix)]
    return matches!(
        sig,
        libc::SIGKILL
            | libc::SIGSTOP
            | libc::SIGSEGV
            | libc::SIGABRT
            | libc::SIGPIPE
            | libc::SIGCHLD
    );
    #[cfg(windows)]
    return !matches!(sig, libc::SIGINT | libc::SIGTERM);
}

/// The signals [`record_signal`] saw and no loop has consumed yet, one bit per number.
pub(crate) static PENDING_SIGNALS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
/// A non-blocking pipe [`record_signal`] writes a byte to, waking a loop that sleeps in `poll`; -1 for none.
pub(crate) static SIGNAL_WAKE_FD: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(-1);

/// The handler a loop installs for a signal with a listener.
pub(crate) extern "C" fn record_signal(sig: libc::c_int) {
    PENDING_SIGNALS.fetch_or(1 << sig, std::sync::atomic::Ordering::Relaxed);
    #[cfg(unix)]
    {
        let fd = SIGNAL_WAKE_FD.load(std::sync::atomic::Ordering::Relaxed);
        if fd >= 0 {
            // SAFETY: `write` is async-signal-safe and the fd is never closed.
            unsafe { libc::write(fd, [0u8].as_ptr().cast(), 1) };
        }
    }
}
