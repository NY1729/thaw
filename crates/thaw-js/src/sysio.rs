//! Host functions behind the registry's `node:os`, `node:tty` and raw `process` stream shims:
//! `__thaw_os_*`, `__thaw_tty_write`, `__thaw_process_write_bytes`, `__thaw_process_is_tty`.
//! Plain std/libc (no dependency on the Thaw runtime crates); the JSON shapes match the retired-engine host.

use std::io::Write;

use crate::builtins::json_quote;
use crate::*;

fn q(s: &str) -> String {
    let mut out = String::new();
    json_quote(s, &mut out);
    out
}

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

fn identity() -> String {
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
fn info() -> String {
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
fn info() -> String {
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

fn priority_result(r: std::io::Result<i32>) -> String {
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
fn set_priority(pid: i32, prio: i32) -> std::io::Result<i32> {
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, prio) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(0)
}

#[cfg(not(unix))]
fn get_priority(_: i32) -> std::io::Result<i32> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
fn set_priority(_: i32, _: i32) -> std::io::Result<i32> {
    Err(std::io::ErrorKind::Unsupported.into())
}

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

fn unhex(s: &str) -> Option<Vec<u8>> {
    crate::hexcodec::hex_decode_strict(s)
}

/// The v8 `heap_size_limit` when no resourceLimits cap is set: 4 GiB, the registry's own fallback figure.
const V8_DEFAULT_HEAP_LIMIT: usize = 4 << 30;

/// The `__thaw_memory_usage` figures of this thread (also served to `worker.getHeapStatistics()` by the worker itself).
pub(crate) fn memory_usage_json(it: &Interp) -> String {
    let used: usize = crate::gc_registry::live_objs()
        .iter()
        .map(|o| crate::estimate_bytes(o))
        .sum();
    let limit = if crate::heap_limit::enabled() {
        crate::heap_limit::limit().max(used)
    } else {
        V8_DEFAULT_HEAP_LIMIT.max(used)
    };
    let (code, bytecode, source) = code_figures(it);
    format!("{{\"malloc_size\":{used},\"malloc_limit\":{limit},\"memory_used_size\":{used},\"js_func_code_size\":{code},\"bytecode_size\":{bytecode},\"source_size\":{source}}}")
}

/// The v8 code figures of this thread as `(code_and_metadata, bytecode_and_metadata, source)` bytes. Each live function
/// (deduplicated by its `FuncDef`) counts its AST share (the struct and its source span); once compiled it also counts
/// its compiled body. Bytecode is the AST share of functions not yet compiled. Source is the text of every run.
// ponytail: the compiled body is counted at its top level (each statement and expression box's inline captures, not
// the boxes nested inside them); the AST share is the source span, not the parser's node tree. Upgrade path: walk the
// compiled tree when these figures must track V8's more closely.
fn code_figures(it: &Interp) -> (usize, usize, usize) {
    let mut seen = std::collections::HashSet::new();
    let (mut code, mut bytecode) = (0usize, 0usize);
    for o in crate::gc_registry::live_objs().iter() {
        let kind = o.kind.borrow();
        let crate::Kind::Closure { def, .. } = &*kind else {
            continue;
        };
        if !seen.insert(std::rc::Rc::as_ptr(def)) {
            continue;
        }
        let ast =
            std::mem::size_of::<crate::FuncDef>() + def.src.2.saturating_sub(def.src.1) as usize;
        let compiled = match def.cstate.try_borrow() {
            Ok(state) => match &*state {
                crate::compile::CState::Compiled(c) => Some(compiled_bytes(c)),
                _ => None,
            },
            Err(_) => None,
        };
        code += ast + compiled.unwrap_or(0);
        if compiled.is_none() {
            bytecode += ast;
        }
    }
    let source = it.sources.values().map(|text| text.len()).sum();
    (code, bytecode, source)
}

fn compiled_bytes(c: &crate::compile::CompiledFn) -> usize {
    std::mem::size_of::<crate::compile::CompiledFn>()
        + c.body
            .iter()
            .map(|st| std::mem::size_of_val(&**st))
            .sum::<usize>()
        + c.expr_body
            .as_ref()
            .map_or(0, |ex| std::mem::size_of_val(&**ex))
}

/// The compiler's dynamic-value helpers (`getDynamicValue("__thaw_...")`) the retired-engine realm defines in its
/// runtime prelude; only the ones that are plain JavaScript.
// ponytail: graph-origin identity (`__thaw_strict_equal_dynamic` on shadow containers) and native-callback
// comparison are retired-engine-only; add when a thaw-js program compares such values.
const DYNAMIC_HELPERS: &str = r#"
(function () {
  function put(name, fn) { Object.defineProperty(globalThis, name, { value: fn, writable: false, configurable: false, enumerable: false }); }
  put('__thaw_unary_plus', function (v) { return +v; });
  put('__thaw_unary_minus', function (v) { return -v; });
  put('__thaw_unary_bitnot', function (v) { return ~v; });
  put('__thaw_has_byte_length', function (v) { try { return typeof v.byteLength === 'number' ? 1 : 0; } catch (e) { return 0; } });
  put('__thaw_all_byte_views', function (list) {
    if (!Array.isArray(list)) return 0;
    for (var i = 0; i < list.length; i++) if (!(list[i] instanceof Uint8Array) || !ArrayBuffer.isView(list[i])) return 0;
    return 1;
  });
  put('__thaw_received_text', function (v) {
    if (v === null || v === undefined) return ' Received ' + v;
    if (typeof v === 'function') return ' Received function ' + v.name;
    if (typeof v === 'object') { var n = v.constructor && v.constructor.name; return ' Received an instance of ' + (n || 'Object'); }
    return ' Received type ' + typeof v + ' (' + (typeof v === 'string' ? "'" + v.slice(0, 25) + "'" : String(v)) + ')';
  });
  put('__thaw_defer_thenable', function (value, known) {
    if (value === null || (typeof value !== 'object' && typeof value !== 'function')) return value;
    var then = known;
    // native `await` passes the `then` it already read, so a getter runs once
    if (arguments.length < 2) try { then = value.then; } catch (error) { return Promise.reject(error); }
    if (typeof then !== 'function') return value;
    return new Promise(function (resolve, reject) {
      Promise.resolve().then(function () {
        try { then.call(value, resolve, reject); } catch (error) { reject(error); }
      });
    });
  });
  put('__thaw_error_properties_json', function (error) {
    if (!error || (typeof error !== 'object' && typeof error !== 'function')) return '';
    var out = {};
    for (var key in error) {
      if (key === 'message' || key === 'name' || key === 'stack') continue;
      var value = error[key], type = typeof value;
      // an own `undefined` (`context: undefined`) crosses as the napi undefined marker, which decodes back to undefined
      if (type === 'undefined' && Object.prototype.hasOwnProperty.call(error, key)) { out[key] = { '$__thaw_napi_undefined$': true }; continue; }
      if (type === 'string' || type === 'number' || type === 'boolean' || value === null || type === 'object') out[key] = value;
    }
    if (error['\u0000node']) out['\u0000node'] = '1';
    // an emitter names itself on the Error it throws for an unlistened 'error' event (empty: a plain EventEmitter)
    var emittedOn = error[Symbol.for('thaw.emittedErrorOn')];
    if (typeof emittedOn === 'string') out['\u0000emit'] = emittedOn;
    // cycle- and depth-safe: a nested response/request graph (axios) is copied as far as it is a tree
    var stack = [];
    return JSON.stringify(out, function (k, v) {
      if (typeof v !== 'object' || v === null) return v;
      while (stack.length && stack[stack.length - 1] !== this) stack.pop();
      if (stack.length > 5 || stack.indexOf(v) >= 0) return undefined;
      stack.push(v);
      return v;
    });
  });
  put('__thaw_json_stringify_direct', function (v) { return JSON.stringify(v, function (key, item) { return typeof key === 'string' && /^\u0003R?\d+(:|$)/.test(key) ? undefined : item; }); });
  put('__thaw_update_dynamic_value', function (value, increment) { var updated = value; var old = increment ? updated++ : updated--; return [old, updated]; });
  put('__thaw_dynamic_add', function (l, r) { return l + r; });
  put('__thaw_dynamic_binary', function (op, l, r) { switch (op) { case '-': return l - r; case '*': return l * r; case '/': return l / r; case '%': return l % r; case '&': return l & r; case '|': return l | r; case '^': return l ^ r; case '<<': return l << r; default: return l >> r; } });
  put('__thaw_typeof_dynamic_value', function (v) { return typeof v; });
  put('__thaw_is_truthy_dynamic_value', function (v) { return !!v; });
  put('__thaw_is_undefined_dynamic_value', function (v) { return v === undefined; });
  put('__thaw_is_null_dynamic_value', function (v) { return v === null; });
  put('__thaw_is_nullish_dynamic_value', function (v) { return v == null; });
  put('__thaw_is_array_dynamic_value', function (v) { return Array.isArray(v); });
  put('__thaw_is_view_dynamic_value', function (v) { return ArrayBuffer.isView(v) || (typeof DataView === 'function' && v instanceof DataView); });
  put('__thaw_is_buffer_dynamic_value', function (v) { return typeof Buffer === 'function' && Buffer.isBuffer(v); });
  // A native Symbol reaches this realm as its wire text: compare it with a live Symbol through the property-key decode.
  put('__thaw_strict_equal_dynamic', function (l, r) {
    if (l === r) return true;
    if (typeof l === 'string' && typeof r === 'symbol') return globalThis.__thaw_property_key(l) === r;
    if (typeof r === 'string' && typeof l === 'symbol') return globalThis.__thaw_property_key(r) === l;
    return false;
  });
  put('__thaw_strict_equal_null_dynamic', function (v) { return v === null; });
  put('__thaw_strict_equal_undefined_dynamic', function (v) { return v === undefined; });
  put('__thaw_strict_equal_number_dynamic', function (text, v) { return typeof v === 'number' && v === Number(text); });
  put('__thaw_strict_equal_bigint_dynamic', function (digits, v) { return typeof v === 'bigint' && v === BigInt(digits); });
  put('__thaw_native_loose_equal', function (l, r, lk, rk) { return (lk === 1 ? BigInt(l) : l) == (rk === 1 ? BigInt(r) : r); });
  put('__thaw_instanceof_dynamic_value', function (v, target) { return typeof target === 'function' ? v instanceof target : false; });
  put('__thaw_instanceof_dynamic_value_by_name', function (name, v) {
    var c = globalThis[name];
    if (typeof c === 'function' && v instanceof c) return true;
    // an imported class is no (or another) global: match by the constructor name along the prototype chain
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) return false;
    for (var p = Object.getPrototypeOf(v); p; p = Object.getPrototypeOf(p)) {
      var k = Object.getOwnPropertyDescriptor(p, 'constructor');
      if (k && typeof k.value === 'function' && k.value.name === name) return true;
    }
    return false;
  });
})();
"#;

/// `os.networkInterfaces()` as JSON: IPv4/IPv6 entries grouped by interface name (POSIX `getifaddrs`; the
/// MAC comes from `/sys/class/net/<name>/address`, all zero when absent), the shape the retired engine returns.
#[cfg(unix)]
fn network_interfaces_json() -> Result<String, String> {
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
fn network_interfaces_json() -> Result<String, String> {
    Err("os.networkInterfaces() is not supported by thaw-js on this platform".into())
}

impl Interp {
    pub(crate) fn install_sysio(&mut self) {
        self.run_builtin(DYNAMIC_HELPERS)
            .unwrap_or_else(|_| panic!("thaw-js dynamic helper prelude must evaluate"));
        #[cfg(unix)]
        ignore_sigpipe();
        let g = self.global.clone();
        self.install_child_process();
        let f = self.native(|it, _, a| it.report_uncaught(arg(a, 0)));
        g.declare("__thaw_report_uncaught", f, true);
        let f = self.native(|_, _, _| Ok(Value::str(&identity())));
        g.declare("__thaw_os_identity", f, true);
        let f = self.native(|_, _, _| Ok(Value::str(&info())));
        g.declare("__thaw_os_info", f, true);
        let f = self.native(|it, _, a| {
            Ok(Value::str(&priority_result(get_priority(
                it.num(&arg(a, 0)) as i32,
            ))))
        });
        g.declare("__thaw_os_get_priority", f, true);
        let f = self.native(|it, _, a| {
            let (pid, prio) = (it.num(&arg(a, 0)) as i32, it.num(&arg(a, 1)) as i32);
            Ok(Value::str(&priority_result(set_priority(pid, prio))))
        });
        g.declare("__thaw_os_set_priority", f, true);
        let f = self.native(|it, _, _| match network_interfaces_json() {
            Ok(json) => Ok(Value::str(&json)),
            Err(message) => it.throw_error("Error", &message),
        });
        g.declare("__thaw_os_network_interfaces", f, true);
        let f = self.native(|it, _, a| Ok(Value::Bool(fd_is_tty(it.num(&arg(a, 0)) as i32))));
        g.declare("__thaw_process_is_tty", f, true);
        // process.stdin (process_stdin.js): the reader thread, its ref state, and terminal raw mode
        let f = self.native(|it, _, _| {
            start_stdin_fd(0);
            it.rt.stdin_started = true;
            Ok(Value::Undefined)
        });
        g.declare("__thaw_process_start_stdin", f, true);
        let f = self.native(|_, _, a| {
            set_stdin_ref(arg(a, 0).truthy());
            Ok(Value::Undefined)
        });
        g.declare("__thaw_process_set_stdin_ref", f, true);
        let f = self.native(|_, _, a| Ok(Value::Bool(set_stdin_raw_mode(arg(a, 0).truthy()))));
        g.declare("__thaw_process_set_raw_mode", f, true);
        // The v8 figures (the registry's getHeapStatistics and memoryUsage): `estimate_bytes` summed over this thread's
        // live objects. The limit is the resourceLimits cap when one is set, else a constant (see `heap_limit`).
        // ponytail: the registry is per OS thread. Under the thread coroutine backend (THAW_JS_CO=thread, the default
        // off Linux x86_64/aarch64) an object built on a coroutine thread is missed by a read on another thread.
        // Upgrade path: move the object list with `host::park_host_tls` like `heap_limit::take`.
        let f = self.native(|it, _, _| Ok(Value::str(&memory_usage_json(it))));
        g.declare("__thaw_memory_usage", f, true);
        // This thread's heap snapshot as Node's `.heapsnapshot` JSON text (`heapsnap.rs`); the v8 module chunks it.
        let f = self.native(|_, _, _| Ok(Value::str(&crate::heapsnap::snapshot_json())));
        g.declare("__thaw_heap_snapshot", f, true);
        // (fd, raw) -> whether the terminal took the mode; registry tty.ReadStream.setRawMode calls it for its own fd
        let f = self.native(|it, _, a| {
            let fd = it.num(&arg(a, 0)) as i32;
            Ok(Value::Bool(
                fd >= 0 && set_fd_raw_mode(fd, arg(a, 1).truthy()),
            ))
        });
        g.declare("__thaw_tty_set_raw_mode", f, true);
        // (fd, hex) -> raw bytes to stdout/stderr, after any pending partial line
        let f = self.native(|it, _, a| {
            let fd = it.num(&arg(a, 0)) as i32;
            let Some(bytes) = unhex(&it.to_str(&arg(a, 1))).filter(|_| matches!(fd, 1 | 2)) else {
                return it.throw_error("TypeError", "invalid raw process output");
            };
            if fd == 1 {
                it.flush_partial();
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(&bytes).and_then(|()| out.flush());
            } else {
                let mut out = std::io::stderr().lock();
                let _ = out.write_all(&bytes).and_then(|()| out.flush());
            }
            Ok(Value::Undefined)
        });
        g.declare("__thaw_process_write_bytes", f, true);
        // (fd, hex) -> bytes to an arbitrary descriptor
        let f = self.native(|it, _, a| {
            let fd = it.num(&arg(a, 0)) as i32;
            let Some(bytes) = unhex(&it.to_str(&arg(a, 1))).filter(|_| fd >= 0) else {
                return it.throw_error("TypeError", "invalid tty output");
            };
            it.flush_partial();
            let _ = std::io::stdout().flush();
            #[cfg(unix)]
            {
                let mut left = &bytes[..];
                while !left.is_empty() {
                    let n = unsafe { libc::write(fd, left.as_ptr().cast(), left.len()) };
                    if n < 0 {
                        let e = std::io::Error::last_os_error();
                        if e.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        return it.throw_error("Error", &e.to_string());
                    }
                    left = &left[n as usize..];
                }
            }
            Ok(Value::Undefined)
        });
        g.declare("__thaw_tty_write", f, true);
    }
}

// ----- `globalThis.__thaw_fs(operation, path, value, recursive)` -----
// The synchronous subset of the retired-engine host's filesystem bridge that the registry's `node:fs`
// shim needs for whole-file reads/writes, directory listing and stat. Descriptor operations
// (string- and numeric-flag `fd_open`, read/write/stat/sync/truncate/tell/chmod/utimes/statfs/chown) answer
// ENOSYS where not ported.
// ponytail: add the rest when a package needs them.

fn hex(b: &[u8]) -> String {
    crate::hexcodec::hex_encode(b)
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

// ----- process.stdin on the main thread: a reader thread feeds the loop through `poll_stdin` -----
// Port of the retired engine processes.rs (`start_host_stdin` / `poll_host_stdin`) and filesystem.rs state.

enum StdinEvent {
    Data(Vec<u8>),
    End,
}

struct HostStdin {
    events: std::sync::mpsc::Receiver<StdinEvent>,
    thread: Option<std::thread::JoinHandle<()>>,
}

thread_local! {
    static HOST_STDIN: std::cell::RefCell<Option<HostStdin>> = const { std::cell::RefCell::new(None) };
    /// `process.stdin.unref()`: stdin still delivers data but no longer keeps the loop alive.
    static HOST_STDIN_UNREFED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Starts the reader thread for descriptor `fd` (once per thread).
pub(crate) fn start_stdin_fd(fd: i32) {
    HOST_STDIN.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let (sender, events) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            loop {
                #[cfg(unix)]
                let read = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
                #[cfg(not(unix))]
                let read = {
                    let _ = fd;
                    std::io::Read::read(&mut std::io::stdin(), &mut buffer)
                        .map_or(-1, |n| n as isize)
                };
                if read < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if read == 0 {
                    break;
                }
                let data = buffer[..read as usize].to_vec();
                if sender.send(StdinEvent::Data(data)).is_err() {
                    return;
                }
            }
            let _ = sender.send(StdinEvent::End);
        });
        *slot.borrow_mut() = Some(HostStdin {
            events,
            thread: Some(thread),
        });
    });
}

/// The stdin events since the last poll, as a JSON array: `[{"type":"data","value":"<hex>"}, {"type":"end"}]`.
pub(crate) fn poll_stdin() -> String {
    let items: Vec<String> = take_stdin_events()
        .into_iter()
        .map(|event| match event {
            StdinEvent::Data(value) => format!(r#"{{"type":"data","value":"{}"}}"#, hex(&value)),
            StdinEvent::End => r#"{"type":"end"}"#.to_string(),
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// The bytes read since the last call, and whether the stream has ended. The IPC channel (ipc.rs) reads through this.
pub(crate) fn drain_stdin() -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut ended = false;
    for event in take_stdin_events() {
        match event {
            StdinEvent::Data(value) => bytes.extend_from_slice(&value),
            StdinEvent::End => ended = true,
        }
    }
    (bytes, ended)
}

/// Drains the reader's queue. The reader is joined and forgotten once it reports the end (the last event is `End`).
fn take_stdin_events() -> Vec<StdinEvent> {
    HOST_STDIN.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(stdin) = slot.as_mut() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        let mut finished = false;
        loop {
            match stdin.events.try_recv() {
                Ok(data @ StdinEvent::Data(_)) => events.push(data),
                Ok(StdinEvent::End) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    events.push(StdinEvent::End);
                    finished = true;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        if finished {
            if let Some(thread) = stdin.thread.take() {
                let _ = thread.join();
            }
            *slot = None;
        }
        events
    })
}

/// stdin keeps the loop alive: started, and not unref'd.
pub(crate) fn stdin_active() -> bool {
    !HOST_STDIN_UNREFED.with(std::cell::Cell::get) && HOST_STDIN.with(|s| s.borrow().is_some())
}

fn set_stdin_ref(refed: bool) {
    HOST_STDIN_UNREFED.with(|flag| flag.set(!refed));
}

/// Like Node (libuv), never die of SIGPIPE: a write to a pipe whose reader is gone must surface as EPIPE.
#[cfg(unix)]
pub(crate) fn ignore_sigpipe() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    });
}

/// Original terminal settings of every descriptor currently in raw mode (restored at exit).
#[cfg(unix)]
static ORIGINAL_STDIN_TERMIOS: std::sync::Mutex<Vec<(libc::c_int, libc::termios)>> =
    std::sync::Mutex::new(Vec::new());
#[cfg(unix)]
static STDIN_RESTORE_REGISTERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Puts the terminal settings of every raw-mode descriptor back. Called at exit (`atexit`, and by the host
/// before `_exit`, which skips `atexit`).
#[cfg(unix)]
pub(crate) fn restore_stdin_termios() {
    let saved = std::mem::take(
        &mut *ORIGINAL_STDIN_TERMIOS
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    );
    for (fd, termios) in saved {
        unsafe {
            libc::tcsetattr(fd, libc::TCSANOW, &termios);
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn restore_stdin_termios() {}

#[cfg(unix)]
extern "C" fn restore_stdin_termios_at_exit() {
    restore_stdin_termios();
}

/// Switches a terminal descriptor into (or out of) raw mode; the original settings are restored at exit.
#[cfg(unix)]
pub(crate) fn set_fd_raw_mode(fd: libc::c_int, enabled: bool) -> bool {
    if !enabled {
        let saved = {
            let mut originals = ORIGINAL_STDIN_TERMIOS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            originals
                .iter()
                .position(|(saved, _)| *saved == fd)
                .map(|index| originals.remove(index).1)
        };
        return match saved {
            Some(termios) => (unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) }) == 0,
            None => true,
        };
    }
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return false;
    }
    {
        let mut originals = ORIGINAL_STDIN_TERMIOS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !originals.iter().any(|(saved, _)| *saved == fd) {
            originals.push((fd, termios));
        }
    }
    unsafe {
        libc::cfmakeraw(&mut termios);
    }
    let changed = unsafe { libc::tcsetattr(fd, libc::TCSANOW, &termios) } == 0;
    if changed && !STDIN_RESTORE_REGISTERED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        unsafe {
            libc::atexit(restore_stdin_termios_at_exit);
        }
    }
    changed
}

#[cfg(not(unix))]
pub(crate) fn set_fd_raw_mode(_fd: i32, _enabled: bool) -> bool {
    false
}

fn set_stdin_raw_mode(enabled: bool) -> bool {
    set_fd_raw_mode(0, enabled)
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
fn host_fs(op: &str, path: &str, _value: &str, _recursive: bool) -> String {
    fs_err(op, path, &std::io::ErrorKind::Unsupported.into())
}

impl Interp {
    pub(crate) fn install_fs_host(&mut self) {
        let f = self.native(|it, _, a| {
            let (op, path, value) = (
                it.to_str(&arg(a, 0)),
                it.to_str(&arg(a, 1)),
                it.to_str(&arg(a, 2)),
            );
            Ok(Value::str(&host_fs(&op, &path, &value, arg(a, 3).truthy())))
        });
        self.global.declare("__thaw_fs", f, true);
        // `__thaw_fs_take()`: the bytes parked by the last binary read (`recursive` set on a read) as a fresh
        // ArrayBuffer, in place of the hex text of `data`.
        let take = self.native(|it, _, _| {
            let bytes = PENDING_BYTES
                .with(|slot| slot.borrow_mut().take())
                .unwrap_or_default();
            Ok(it.array_buffer_from_vec(bytes))
        });
        self.global.declare("__thaw_fs_take", take, true);
    }
}
