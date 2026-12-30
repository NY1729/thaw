use crate::json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ffi::CString;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::raw::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use thaw_arena::NativeStr as CStr;

/// Descriptor of a socket for the runtime's fd watcher.
// ponytail: Windows sockets have no fd yet (pseudo-fd table pending); -1 makes watch registration fail cleanly.
#[cfg(unix)]
fn sock_fd<T: std::os::unix::io::AsRawFd>(socket: &T) -> i32 {
    socket.as_raw_fd()
}
#[cfg(windows)]
fn sock_fd<T>(_socket: &T) -> i32 {
    -1
}

/// Hands a stream's descriptor to a new owner (`None` where sockets are not fds).
#[cfg(unix)]
fn adopt_stream_fd(stream: TcpStream) -> Option<i32> {
    Some(std::os::fd::IntoRawFd::into_raw_fd(stream))
}
#[cfg(windows)]
fn adopt_stream_fd(_stream: TcpStream) -> Option<i32> {
    None
}

#[cfg(test)]
use thaw_runtime as _;

unsafe extern "C" {
    fn thaw_runtime_watch_fd(
        fd: i32,
        interests: u8,
        callback: extern "C" fn(*mut u8, i16),
        context: *mut u8,
    ) -> u64;
    fn thaw_runtime_unwatch_fd(id: u64) -> bool;
    fn thaw_runtime_fd_watcher_set_ref(id: u64, referenced: bool) -> bool;
    /// Non-zero (and all queued async work dropped) when the user callback that just returned left a pending exception.
    fn thaw_runtime_callback_exception_check() -> u8;
    fn thaw_runtime_callback_failed() -> u8;
    fn thaw_runtime_run_one_event() -> bool;
    /// Lets a host event loop that is not `thaw_http_run_servers` (a JS engine's) poll the servers.
    fn thaw_runtime_set_server_poll_hook(hook: extern "C" fn() -> u8);
    /// Registers a timer promise that settles after at least `milliseconds`.
    /// Used here only to bound how long the event loop blocks in `poll`, so
    /// the connection-deadline sweep runs on time.
    fn thaw_sleep_ms(milliseconds: u64) -> *mut c_void;
    fn thaw_promise_destroy(promise: *mut c_void);
}

const THAW_FD_READABLE: u8 = 1;
const THAW_FD_WRITABLE: u8 = 2;
/// Node's default `maxHeaderSize`: a request head past it is answered 431.
const MAX_REQUEST_HEAD: usize = 16 * 1024;
const MAX_REQUEST_BODY: usize = 8 * 1024 * 1024;

/// How the request body's length is framed, parsed from the head once
/// `\r\n\r\n` is seen and then consulted on every subsequent read until
/// the body is fully in hand.
#[derive(Clone, Copy, PartialEq)]
enum BodyPlan {
    /// No body (no `Content-Length`, no `Transfer-Encoding: chunked`).
    None,
    /// Exactly this many bytes follow the head.
    Fixed(usize),
    /// `Transfer-Encoding: chunked`; ends at the `0\r\n\r\n` terminator.
    Chunked,
}

/// Parses the body framing from an already-complete request head.
/// `Transfer-Encoding: chunked` wins over `Content-Length` (per RFC
/// 9112); a `Content-Length` that isn't a plain number is treated as no
/// body.
fn parse_body_plan(head: &str) -> BodyPlan {
    let mut content_length = None;
    for line in head.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("Transfer-Encoding") {
            if value
                .to_ascii_lowercase()
                .split(',')
                .any(|token| token.trim() == "chunked")
            {
                return BodyPlan::Chunked;
            }
        } else if name.eq_ignore_ascii_case("Content-Length") {
            content_length = value.parse::<usize>().ok();
        }
    }
    match content_length {
        Some(length) if length > 0 => BodyPlan::Fixed(length),
        _ => BodyPlan::None,
    }
}

/// Decodes as many complete `Transfer-Encoding: chunked` chunks
/// (`<hex len>\r\n<bytes>\r\n` ...) as are currently available in `bytes`,
/// starting at `start` (how many bytes of `bytes` a previous call already
/// consumed) -- unlike a naive "wait for the whole body" decoder, this can
/// be called incrementally as more bytes arrive off the socket (real
/// Node's own streaming behavior for a chunked body), returning whatever
/// newly-complete chunks are available so far without needing the
/// `0\r\n\r\n` terminator chunk to have arrived yet.
///
/// Returns `(newly-decoded bytes, new consumed offset, whether the
/// terminator chunk was seen)`. `None` only for a genuinely malformed
/// chunk header/trailer (not just "not enough data yet" -- that case
/// returns `Some` with the terminated flag `false` and whatever was
/// decoded so far, which may be empty).
fn decode_chunked_body_incremental(bytes: &[u8], start: usize) -> Option<(Vec<u8>, usize, bool)> {
    let mut offset = start;
    let mut body = Vec::new();
    loop {
        let rest = &bytes[offset..];
        let Some(line_end) = rest.windows(2).position(|pair| pair == b"\r\n") else {
            return Some((body, offset, false));
        };
        // `<hex>[;extension]`: only hex digits are a valid size (llhttp is strict about it).
        let size_text = rest[..line_end].split(|&byte| byte == b';').next()?;
        // A bare CR/LF inside the size line (or its extension) would let a proxy and us disagree on the framing.
        if size_text.is_empty()
            || !size_text.iter().all(u8::is_ascii_hexdigit)
            || rest[..line_end]
                .iter()
                .any(|&byte| byte == b'\r' || byte == b'\n')
        {
            return None;
        }
        let size = usize::from_str_radix(std::str::from_utf8(size_text).ok()?, 16).ok()?;
        if size == 0 {
            // Trailer lines, then the blank line that ends the body.
            let mut position = line_end + 2;
            loop {
                let line = rest[position..].windows(2).position(|pair| pair == b"\r\n");
                let Some(line) = line else {
                    return Some((body, offset, false));
                };
                position += line + 2;
                if line == 0 {
                    offset += position;
                    return Some((body, offset, true));
                }
            }
        }
        let after_size = &rest[line_end + 2..];
        if after_size.len() < size + 2 {
            return Some((body, offset, false));
        }
        if &after_size[size..size + 2] != b"\r\n" {
            return None;
        }
        offset += line_end + 2 + size + 2;
        body.extend_from_slice(&after_size[..size]);
    }
}

/// How long a connection may take to send a complete request head (and,
/// between requests on a kept-alive connection, how long it may sit idle
/// before the next one) before the server closes it. Mirrors the purpose
/// of Node's `headersTimeout` / `keepAliveTimeout`. Overridable for
/// tests via `THAW_HTTP_HEADER_TIMEOUT_MS`.
fn header_timeout() -> Duration {
    static MS: OnceLock<u64> = OnceLock::new();
    Duration::from_millis(*MS.get_or_init(|| {
        std::env::var("THAW_HTTP_HEADER_TIMEOUT_MS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(60_000)
    }))
}

fn string_from_ptr(value: *const c_char) -> String {
    if value.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}

#[no_mangle]
pub extern "C" fn __thaw_serveOnce(port: f64, body: *const c_char) -> *const c_char {
    let body = string_from_ptr(body);
    CString::new(serve_once(port, |_, _| ResponseSpec::plain(body)).unwrap_or_default())
        .unwrap_or_default()
        .into_raw()
}

struct ResponseSpec {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// HEAD, 1xx, 204 and 304 carry no body: no framing is added and no body byte is sent.
    bodyless: bool,
    /// `write`+`end` without a framing header: Node appends `Transfer-Encoding: chunked` after `Connection`.
    auto_chunked: bool,
    /// Chunk boundaries (end offsets in `body`) when the body is chunk-framed; empty means one chunk.
    chunk_ends: Vec<usize>,
    /// `writeHead(status, message)` / `statusMessage`; `None` is the standard phrase.
    reason: Option<String>,
}

/// Node's `_hasBody == false` cases: a HEAD request, or a 1xx/204/304 status.
fn response_is_bodyless(method: &str, status: u16) -> bool {
    method.eq_ignore_ascii_case("HEAD") || matches!(status, 100..=199 | 204 | 304)
}

impl ResponseSpec {
    fn plain(body: String) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
            body: body.into_bytes(),
            bodyless: false,
            auto_chunked: false,
            chunk_ends: Vec::new(),
            reason: None,
        }
    }
}

fn serve_once(
    port: f64,
    response_for: impl FnOnce(&str, &str) -> ResponseSpec,
) -> Result<String, String> {
    if !port.is_finite() || port < 0.0 || port > u16::MAX as f64 {
        return Err("invalid port".into());
    }
    let listener = TcpListener::bind(("127.0.0.1", port as u16))
        .map_err(|error| format!("bind failed: {error}"))?;
    let (stream, _) = listener
        .accept()
        .map_err(|error| format!("accept failed: {error}"))?;
    handle_stream(stream, response_for)
}

fn handle_stream(
    mut stream: TcpStream,
    response_for: impl FnOnce(&str, &str) -> ResponseSpec,
) -> Result<String, String> {
    let mut request = [0_u8; 8192];
    let length = stream
        .read(&mut request)
        .map_err(|error| format!("request read failed: {error}"))?;
    let request = String::from_utf8_lossy(&request[..length]);
    let mut request_line = request.lines().next().unwrap_or("").split_whitespace();
    let method = request_line.next().unwrap_or("GET").to_string();
    let target = request_line.next().unwrap_or("/").to_string();
    // `handle_stream` backs the one-shot helpers (`serveOnce`,
    // `serveOnceWith`, and `run_server_many`'s blocking per-connection
    // loop) -- each handles exactly one request per accepted TCP
    // connection by construction, so keep-alive doesn't apply here.
    let response = render_response(response_for(&method, &target), false);
    stream
        .write_all(&response)
        .map_err(|error| format!("response write failed: {error}"))?;
    Ok(target)
}

/// Node's `http.STATUS_CODES` reason phrase (`unknown` for a code outside the table).
fn status_reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a Teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Entity",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        509 => "Bandwidth Limit Exceeded",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "unknown",
    }
}

/// RFC 9110 `Date` value (`Sun, 06 Nov 1994 08:49:37 GMT`) for the current time.
fn http_date() -> String {
    http_date_at(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs()) as i64,
    )
}

fn http_date_at(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{}, {day:02} {} {year} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[days.rem_euclid(7) as usize],
        MONTHS[(month - 1) as usize],
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

thread_local! {
    /// `Keep-Alive: timeout=N` seconds of the server whose response is being rendered (`floor(keepAliveTimeout / 1000)`).
    static KEEP_ALIVE_SECONDS: Cell<u64> = const { Cell::new(5) };
    /// Whether the response being rendered sends a `Date` header (`response.sendDate`).
    static SEND_DATE: Cell<bool> = const { Cell::new(true) };
}

/// Records `response.sendDate` for the `render_head` call that follows.
fn note_send_date(context: &RequestContext) {
    SEND_DATE.with(|cell| cell.set(context.response.send_date != 0));
}

/// Records the server's `keepAliveTimeout` for the `render_head` call that follows.
fn note_keep_alive_seconds(connection: &ConnectionState) {
    let record = unsafe { connection.server.as_ref() }
        .map_or(0, |server| server.record.load(Ordering::Acquire));
    let ms = if record == 0 {
        5000.0
    } else {
        unsafe { (*(record as *const Server)).keep_alive_timeout }
    };
    // `u64::MAX` marks keepAliveTimeout 0: Node omits the `Keep-Alive` header then.
    KEEP_ALIVE_SECONDS.with(|cell| {
        cell.set(if ms > 0.0 {
            (ms / 1000.0).floor() as u64
        } else {
            u64::MAX
        })
    });
}

/// Node's header order: caller headers, `Date`, `Connection`, `Keep-Alive`, then the body framing.
fn render_head(
    status: u16,
    reason: Option<&str>,
    headers: &[(String, String)],
    framing: &str,
    keep_alive: bool,
) -> String {
    let reason = reason.unwrap_or_else(|| status_reason(status));
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        status,
        reason.replace(['\r', '\n'], "")
    );
    for (name, value) in headers {
        head.push_str(&name.replace(['\r', '\n'], ""));
        head.push_str(": ");
        head.push_str(&value.replace(['\r', '\n'], ""));
        head.push_str("\r\n");
    }
    // ponytail: read once per head; a `sendDate = false` noted for a response that never renders leaks to the next head.
    if SEND_DATE.with(|cell| cell.replace(true))
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("Date"))
    {
        head.push_str(&format!("Date: {}\r\n", http_date()));
    }
    // A caller `Connection` / `Keep-Alive` header replaces ours (Node does not send both).
    let has = |wanted: &str| {
        headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(wanted))
    };
    if !has("Connection") {
        head.push_str(if keep_alive {
            "Connection: keep-alive\r\n"
        } else {
            "Connection: close\r\n"
        });
    }
    if keep_alive && !has("Keep-Alive") {
        let seconds = KEEP_ALIVE_SECONDS.with(Cell::get);
        if seconds != u64::MAX {
            head.push_str(&format!("Keep-Alive: timeout={seconds}\r\n"));
        }
    }
    head.push_str(framing);
    head.push_str("\r\n");
    head
}

fn is_transfer_encoding(name: &str) -> bool {
    name.eq_ignore_ascii_case("Transfer-Encoding")
}

fn placed_or(placed: bool, framing: &str) -> String {
    if placed {
        String::new()
    } else {
        framing.to_string()
    }
}

/// Node: a 204/304 told to be chunked closes the connection instead of framing a body.
fn close_bodyless_chunked(connection: &mut ConnectionState, spec: &ResponseSpec) {
    if matches!(spec.status, 204 | 304)
        && spec.headers.iter().any(|(name, value)| {
            is_transfer_encoding(name) && value.to_ascii_lowercase().contains("chunked")
        })
    {
        connection.keep_alive = false;
    }
}

fn render_response(response_spec: ResponseSpec, keep_alive: bool) -> Vec<u8> {
    render_response_for(response_spec, keep_alive, false)
}

/// An HTTP/1.0 client gets no chunked framing and, without a caller `Content-Length`, no framing header at all
/// (the body ends when the connection closes), like Node.
fn render_response_for(mut response_spec: ResponseSpec, keep_alive: bool, http10: bool) -> Vec<u8> {
    if response_spec.bodyless {
        // Caller headers (including an explicit Content-Length) go out untouched.
        return render_head(
            response_spec.status,
            response_spec.reason.as_deref(),
            &response_spec.headers,
            "",
            keep_alive,
        )
        .into_bytes();
    }
    // A caller-set `Transfer-Encoding: chunked` means the body is chunk-framed, not length-framed.
    let chunked = (response_spec.auto_chunked && !http10)
        || response_spec.headers.iter().any(|(name, value)| {
            is_transfer_encoding(name) && value.to_ascii_lowercase().contains("chunked")
        });
    // Node leaves a caller-set framing header where the caller put it; only an absent one is appended.
    let length = response_spec.body.len().to_string();
    let mut placed = false;
    let mut headers = Vec::with_capacity(response_spec.headers.len());
    for (name, value) in std::mem::take(&mut response_spec.headers) {
        let framing_header = if chunked {
            is_transfer_encoding(&name)
        } else {
            name.eq_ignore_ascii_case("Content-Length")
        };
        if framing_header {
            if !placed {
                placed = true;
                headers.push((name, value));
            }
        } else if !name.eq_ignore_ascii_case("Content-Length") {
            headers.push((name, value));
        }
    }
    response_spec.headers = headers;
    let (framing, body) = if chunked {
        let mut body = Vec::new();
        let mut start = 0;
        let mut ends = std::mem::take(&mut response_spec.chunk_ends);
        ends.push(response_spec.body.len());
        for end in ends {
            if end > start {
                body.extend(frame_chunk(&response_spec.body[start..end]));
                start = end;
            }
        }
        body.extend_from_slice(CHUNKED_TERMINATOR);
        (placed_or(placed, "Transfer-Encoding: chunked\r\n"), body)
    } else {
        (
            placed_or(placed || http10, &format!("Content-Length: {length}\r\n")),
            response_spec.body,
        )
    };
    let mut response = render_head(
        response_spec.status,
        response_spec.reason.as_deref(),
        &response_spec.headers,
        &framing,
        keep_alive,
    )
    .into_bytes();
    response.extend(body);
    response
}

/// The status line + headers for a response whose body is streamed as it
/// is produced: `Transfer-Encoding: chunked` since the total length
/// isn't known when the head goes out. Any caller-set `Content-Length`
/// or `Transfer-Encoding` is dropped (it would contradict or duplicate the chunked framing).
fn render_streaming_head(
    status: u16,
    reason: Option<&str>,
    headers: &[(String, String)],
    keep_alive: bool,
    http10: bool,
) -> Vec<u8> {
    if http10 {
        // No framing header of our own; a caller `Content-Length` stays as given.
        return render_head(status, reason, headers, "", keep_alive).into_bytes();
    }
    // A caller-set `Transfer-Encoding` stays where the caller put it (Node); otherwise it is appended.
    let mut placed = false;
    let headers: Vec<(String, String)> = headers
        .iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case("Content-Length"))
        .filter(|(name, _)| {
            let keep = !is_transfer_encoding(name) || !placed;
            placed |= is_transfer_encoding(name);
            keep
        })
        .map(|(name, value)| {
            if is_transfer_encoding(name) {
                (name.clone(), "chunked".to_string())
            } else {
                (name.clone(), value.clone())
            }
        })
        .collect();
    let framing = if placed {
        ""
    } else {
        "Transfer-Encoding: chunked\r\n"
    };
    render_head(status, reason, &headers, framing, keep_alive).into_bytes()
}

/// One `Transfer-Encoding: chunked` chunk: `<hex len>\r\n<bytes>\r\n`.
/// A zero-length payload would frame the terminating chunk, so callers
/// skip empty writes rather than routing them here.
fn frame_chunk(payload: &[u8]) -> Vec<u8> {
    let mut chunk = format!("{:x}\r\n", payload.len()).into_bytes();
    chunk.extend_from_slice(payload);
    chunk.extend_from_slice(b"\r\n");
    chunk
}

const CHUNKED_TERMINATOR: &[u8] = b"0\r\n\r\n";

/// Invokes a Thaw closure with the request target and uses its returned string
/// as the response body. A closure is `[code pointer][captures...]`; generated
/// code accepts the closure address as its hidden first argument.
#[no_mangle]
pub extern "C" fn __thaw_serveOnceWith(port: f64, callback: *const c_void) -> *const c_char {
    if callback.is_null() {
        return CString::default().into_raw();
    }
    let result = serve_once(port, |_, target| unsafe {
        type Callback = unsafe extern "C" fn(*const c_void, *const c_char) -> *const c_char;
        let code = *(callback as *const *const c_void);
        let callback_fn: Callback = std::mem::transmute(code);
        let target = CString::new(target).unwrap_or_default();
        ResponseSpec::plain(string_from_ptr(callback_fn(callback, target.as_ptr())))
    })
    .unwrap_or_default();
    CString::new(result).unwrap_or_default().into_raw()
}

/// Layout shared with compiled closures: `code` at 0, the thaw-js this-entry at 8, captures from 16.
/// Rust-built closures have no this-entry, so it stays null and the adapter calls `code` directly.
#[repr(C)]
struct NativeClosure {
    code: *const c_void,
    this_entry: *const c_void,
    context: *mut c_void,
}

impl NativeClosure {
    fn new(code: *const c_void, context: *mut c_void) -> Self {
        Self {
            code,
            this_entry: std::ptr::null(),
            context,
        }
    }
}

struct ResponseState {
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Set the first time `response.end(...)` (or `endEncoded`) runs.
    /// Until then the handler isn't finished -- a plain handler that
    /// simply hasn't returned yet, or an `async` one currently suspended
    /// on an `await` -- and there is no response to send.
    ended: bool,
    /// A `write(...)` was buffered in the synchronous burst: Node would already have sent a chunked head.
    wrote: bool,
    /// End offset in `body` of each `write`/`end` payload: Node frames every one as its own chunk.
    chunk_ends: Vec<usize>,
}

impl ResponseState {
    fn push_body(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.body.extend(bytes);
            self.chunk_ends.push(self.body.len());
        }
    }
}

#[repr(C)]
struct IncomingMessage {
    method: *const c_char,
    url: *const c_char,
    /// Meaningless on a server request (Node only has it on a *client*
    /// response), and always 0; kept only because it was already in the
    /// declared `.d.ts` interface and dropping it would churn every
    /// handler's structural type annotation.
    status_code: f64,
    /// `request.body()` -- the request body received *so far*, as a
    /// lossy UTF-8 string (computed on call, like `bodyHex()`/
    /// `bodyBytes()`, not a fixed snapshot -- the handler may now be
    /// invoked before the body has finished arriving, so this genuinely
    /// grows across calls until the request completes). Empty for a
    /// bodyless request.
    body: *const NativeClosure,
    /// `request.on("data", cb)` / `request.on("end", cb)`. `"data"`
    /// fires once per chunk of body bytes as they actually arrive off
    /// the socket (a real `Uint8Array`, matching Node's own default
    /// `Buffer` delivery), `"end"` once after the last one --
    /// `sync_request_body_buffer`/`deliver_request_body_listeners` are
    /// what deliver these for a
    /// real connection; the one-shot helpers (which never have a body)
    /// only ever fire `"end"`, via `deliver_request_body_events`.
    on: *const NativeClosure,
    /// `request.bodyHex()` -- the raw request body as a lowercase hex
    /// string, computed on call. thaw strings are NUL-terminated, so
    /// `body` (and the `on("data")` chunk) can't carry an arbitrary byte
    /// sequence; this is the escape hatch for a binary body, mirroring
    /// `response.endEncoded(content, "hex")` on the way out.
    body_hex: *const NativeClosure,
    /// `request.bodyBytes()` -- the raw request body as a native byte
    /// array (`HirType::Bytes`, physically an `Array(F64)` handle). The
    /// first-class counterpart to `bodyHex()`: the handler gets the bytes
    /// directly, indexes / iterates / slices them, and hands them back
    /// through `response.endBytes(...)` without an encode/decode detour.
    body_bytes: *const NativeClosure,
    /// `request.getHeader(name)` -- a single request header's value,
    /// looked up case-insensitively (matching real Node's own lowercased
    /// `request.headers`), or `""` if it wasn't sent. Exposed as a
    /// lookup method rather than a `headers` dictionary field: every
    /// other computed value on this interface (`body()`/`bodyHex()`/
    /// `bodyBytes()`) is already a method for the same reason -- a plain
    /// `Record<string, string>` field would need this native ABI to
    /// carry a real dynamic-dictionary value, a materially bigger change
    /// than one more `NativeClosure`, for a shape nothing here already
    /// needed.
    get_header: *const NativeClosure,
    /// Node's `request.headers` (lowercased names; duplicates merged by Node's rules), `rawHeaders`
    /// (`[name, value, ...]` in wire order and case), `headersDistinct`, `trailers`: plain Json values.
    headers: *const Value,
    raw_headers: *const Value,
    headers_distinct: *const Value,
    trailers: *const Value,
    http_version: *const c_char,
    http_version_major: f64,
    http_version_minor: f64,
    /// Boolean slots are a whole machine word so generated code reads them like any other field.
    complete: u64,
    aborted: u64,
    /// `request.socket`: the connection's socket object.
    socket: *const NativeSocket,
    /// `request.resume()` -- returns the request itself.
    resume: *const NativeClosure,
    /// `once` / `off` / `addListener` / `removeListener` / `listenerCount` / `removeAllListeners` over the
    /// `data` / `end` / `close` listener lists (`addListener` and `removeListener` reuse `on` / `off`).
    once: *const NativeClosure,
    off: *const NativeClosure,
    add_listener: *const NativeClosure,
    remove_listener: *const NativeClosure,
    listener_count: *const NativeClosure,
    remove_all_listeners: *const NativeClosure,
    /// `request.on("error", cb)`: `cb` receives `{ message, code, .. }` (`ECONNRESET` / `aborted` when the client went away).
    on_error: *const NativeClosure,
    /// `request.on("error", cb)` for a dynamically typed request: `cb` receives a plain `{ message, code }` Json object.
    on_error_json: *const NativeClosure,
    /// `request.pause()`: body `data`/`end` events wait for `resume()`.
    pause: *const NativeClosure,
    /// `request.setEncoding(encoding)`: chains; body chunks already coerce to text.
    set_encoding: *const NativeClosure,
    /// `request.connection`: Node's alias of `request.socket`.
    connection: *const NativeSocket,
    /// `request.destroyed`: set when `close` is delivered.
    destroyed: u64,
    /// `request.setTimeout(ms[, callback])`: arms the socket's timer; returns the request.
    set_timeout: *const NativeClosure,
    set_timeout_with_callback: *const NativeClosure,
}

#[repr(C)]
struct ServerResponse {
    status_code: f64,
    set_header: *const NativeClosure,
    end: *const NativeClosure,
    write: *const NativeClosure,
    end_encoded: *const NativeClosure,
    /// `response.write(bytes)` / `response.end(bytes)` for a native byte
    /// array (`HirType::Bytes`). Same streaming / buffering path as the
    /// string closures -- the only difference is the argument is decoded
    /// from an `Array(F64)` handle instead of a NUL-terminated C string,
    /// so an arbitrary byte sequence survives.
    write_bytes: *const NativeClosure,
    end_bytes: *const NativeClosure,
    /// `response.statusMessage`; null means the default reason phrase for `statusCode`.
    status_message: *const c_char,
    headers_sent: u64,
    writable_ended: u64,
    writable_finished: u64,
    finished: u64,
    get_header: *const NativeClosure,
    get_headers: *const NativeClosure,
    get_header_names: *const NativeClosure,
    has_header: *const NativeClosure,
    remove_header: *const NativeClosure,
    write_head: *const NativeClosure,
    /// `response.writeHead` for a dynamically typed (`any`) response: the status message is optional there.
    write_head_dynamic: *const NativeClosure,
    flush_headers: *const NativeClosure,
    on: *const NativeClosure,
    once: *const NativeClosure,
    off: *const NativeClosure,
    destroy: *const NativeClosure,
    // EventEmitter members over the three events a native response emits.
    add_listener: *const NativeClosure,
    remove_listener: *const NativeClosure,
    prepend_listener: *const NativeClosure,
    prepend_once_listener: *const NativeClosure,
    emit: *const NativeClosure,
    listener_count: *const NativeClosure,
    remove_all_listeners: *const NativeClosure,
    event_names: *const NativeClosure,
    set_max_listeners: *const NativeClosure,
    get_max_listeners: *const NativeClosure,
    socket: *const NativeSocket,
    /// `writeEarlyHints(hints)` / `writeContinue()` / `writeProcessing()`: 1xx heads written ahead of the final response.
    write_early_hints: *const NativeClosure,
    write_continue: *const NativeClosure,
    write_processing: *const NativeClosure,
    /// `write(chunk, callback)` / `end(chunk, callback)`: the callback runs on a later turn (`end`: with `finish`).
    write_with_callback: *const NativeClosure,
    end_with_callback: *const NativeClosure,
    /// `response.strictContentLength`: a body that disagrees with the `Content-Length` header throws.
    strict_content_length: u64,
    /// `response.sendDate`: `false` omits the `Date` header.
    send_date: u64,
    /// `response.shouldKeepAlive` (readable; the connection's own keep-alive decision still governs the wire).
    should_keep_alive: u64,
    /// `response.closed` (flips when `close` is delivered), `response.destroyed` (`destroy()` was called),
    /// `response.writable` (stays true after `end()` like Node) and `response.writableCorked`.
    closed: u64,
    destroyed: u64,
    writable: u64,
    writable_corked: f64,
    /// `response.setTimeout(ms[, callback])`.
    set_timeout: *const NativeClosure,
    set_timeout_with_callback: *const NativeClosure,
    /// `response.on("error", cb)` whose listener takes the Json error (typed and `any` receivers).
    on_error: *const NativeClosure,
    on_error_json: *const NativeClosure,
    /// `response._send("")`: commits the head, like `flushHeaders`.
    send: *const NativeClosure,
}

#[derive(Clone)]
struct RequestListener {
    /// Non-zero: not a listener but a marker that sets `closed` on this `RequestContext` when it is delivered.
    mark_closed: usize,
    /// Non-zero: a marker that hands `arg` to the `error` listeners of this `RequestContext` at delivery.
    mark_error: usize,
    callback: usize,
    _root: Option<thaw_arena::ArenaRoot>,
    /// Called with the native error record `{ message, code, .. }` instead of an empty chunk.
    error: bool,
    /// Called as `callback(error)` with `arg` (a Json pointer, 0 = `undefined`): a `write`/`end` callback.
    json_arg: bool,
    arg: usize,
    /// Keeps the arena allocation behind `arg` (an Error frame) alive until the callback runs.
    _arg_root: Option<thaw_arena::ArenaRoot>,
    /// Keeps the Json box `arg` itself alive: it is arena-owned once resets are armed.
    _json_root: Option<thaw_arena::ArenaRoot>,
    /// With `error`: the listener takes a Json object instead of the native error record.
    json: bool,
}

impl RequestListener {
    fn with_json_arg(callback: usize, arg: usize, root: usize) -> Self {
        Self {
            json_arg: true,
            arg,
            _arg_root: thaw_arena::contains_allocation(root)
                .then(|| thaw_arena::ArenaRoot::new(root)),
            // Not an arena allocation itself (`contains_allocation` is false), but pinning it keeps its token.
            _json_root: (arg != 0).then(|| thaw_arena::ArenaRoot::new(arg)),
            ..Self::new(callback)
        }
    }

    fn new(callback: usize) -> Self {
        let root =
            thaw_arena::contains_allocation(callback).then(|| thaw_arena::ArenaRoot::new(callback));
        Self {
            mark_closed: 0,
            mark_error: 0,
            callback,
            _root: root,
            error: false,
            json_arg: false,
            arg: 0,
            _arg_root: None,
            _json_root: None,
            json: false,
        }
    }

    fn error_json(callback: usize) -> Self {
        Self {
            json: true,
            ..Self::error(callback)
        }
    }

    fn error(callback: usize) -> Self {
        Self {
            error: true,
            ..Self::new(callback)
        }
    }
}

/// Everything one in-flight request/response needs that must outlive a
/// single turn of the event loop. A synchronous handler runs start to
/// finish inside `run_server_callback` and this could all be stack
/// local -- but an `async` handler suspends on its first `await` and
/// returns control before it has called `response.end(...)`, so the
/// `ServerResponse`/`IncomingMessage` it keeps referencing (and the
/// buffers its `write`/`end` closures append to) are boxed and owned by
/// the `ConnectionState` until the response has been fully written.
struct RequestContext {
    /// The connection this request arrived on, or null for the one-shot
    /// helpers (`createServerOnce` etc.) that run no event loop and so
    /// can't resume a handler that suspends.
    connection: *mut ConnectionState,
    /// False until `run_server_callback` hands ownership of this context
    /// to the connection because the handler suspended. `finish_response`
    /// checks it *before* touching `connection`, so the synchronous path
    /// (where the caller still holds `&mut ConnectionState`) never
    /// aliases it. Also gates streaming: a `response.write(...)` only
    /// streams once the handler has suspended at least once (before that
    /// the whole response is still buffered and sent with a real
    /// `Content-Length`, which no observer can tell from streaming since
    /// the handler hasn't yielded).
    resumable: bool,
    /// Set once the chunked response head has been queued -- from then on
    /// every `write`/`end` frames a chunk instead of buffering.
    headers_sent: bool,
    /// Set by `finish_connection` when it tore the connection down while
    /// this context's handler was still running: `connection` is now
    /// null *and* there's nothing left to do, so any further `res.*`
    /// no-ops. (A plain null `connection` -- the one-shot helpers --
    /// still buffers normally; this flag is what tells the two apart.)
    abandoned: bool,
    // A body listener may reenter the server loop after retiring its
    // connection. Keep the context queued until this delivery unwinds.
    delivery_depth: usize,
    state: ResponseState,
    response: ServerResponse,
    request: IncomingMessage,
    socket_object: Option<Box<SocketObject>>,
    set_header: NativeClosure,
    write: NativeClosure,
    end: NativeClosure,
    end_encoded: NativeClosure,
    request_on: NativeClosure,
    request_body: NativeClosure,
    request_body_hex: NativeClosure,
    request_body_bytes: NativeClosure,
    request_get_header: NativeClosure,
    request_resume: NativeClosure,
    request_pause: NativeClosure,
    request_set_encoding: NativeClosure,
    /// `setTimeout` / `setTimeout` with callback, for the request then the response.
    message_timeouts: [NativeClosure; 4],
    /// Set by `request.pause()`: the body is held back until `resume()`.
    paused: bool,
    /// `response.flushHeaders()` before the handler returned: the head goes out when the context is parked.
    flush_requested: bool,
    request_emitter: [NativeClosure; 4],
    request_on_error: NativeClosure,
    request_on_error_json: NativeClosure,
    request_error_listeners: Vec<RequestListener>,
    /// Callbacks of `request.once('data', ...)` listeners: dropped after the chunk that reaches them.
    request_once_callbacks: Vec<usize>,
    write_bytes: NativeClosure,
    end_bytes: NativeClosure,
    /// The request body received so far, appended to as more arrives
    /// (`sync_request_body_buffer`) -- what `body()`/`bodyHex()`/
    /// `bodyBytes()` all read from, live, on every call.
    _raw_body: Vec<u8>,
    /// How much of `_raw_body` has already been delivered to `on("data",
    /// ...)` listeners (`deliver_request_body_listeners`) -- separate
    /// from `_raw_body.len()` itself because bytes can be (and, for the
    /// common small-body case, always are) buffered *before* the handler
    /// runs and registers any listener at all, but must still be
    /// delivered to that listener exactly once, the first time delivery
    /// runs after registration.
    _delivered_offset: usize,
    /// `body()`'s cached result. Only reused across calls once the
    /// connection reports the body is actually complete (checked in
    /// `request_body_string` via `context.connection`) -- caching a
    /// snapshot taken while the body is still streaming in would go
    /// stale the moment more bytes arrive.
    _body_string: Option<*const c_char>,
    /// `bodyHex()`'s cached result -- same complete-gated caching as
    /// `_body_string`, for the same reason.
    _body_hex: Option<CString>,
    /// `request.on("data", cb)` callbacks, in registration order. Each is
    /// a closure pointer and an owner pin when it belongs to the arena,
    /// invoked once
    /// per chunk by `sync_request_body_buffer`/
    /// `deliver_request_body_listeners` (real connections)
    /// or never at all (one-shot helpers, which have no body).
    request_data_listeners: Vec<RequestListener>,
    /// `request.on("end", cb)` callbacks, fired once the body is
    /// complete (or immediately, for the always-bodyless one-shot
    /// helpers).
    request_end_listeners: Vec<RequestListener>,
    /// Set once `deliver_request_body_events` (the one-shot-helper path
    /// only) has run, so a listener registered late doesn't get a
    /// second replay and a re-entrant `on(...)` during delivery is a
    /// no-op. The real connection-based path's own idempotency is
    /// `ConnectionState::body_complete` instead.
    body_events_delivered: bool,
    /// Every request header, lowercased, as parsed by `parse_headers` --
    /// what `getHeader` looks up. Empty for the one-shot helpers (which
    /// never parse a real request head at all).
    _headers: Vec<(String, String)>,
    /// Closures behind the Node-shaped `ServerResponse` members (`getHeader`, `writeHead`, `on`, ...).
    res_get_header: NativeClosure,
    res_get_headers: NativeClosure,
    res_get_header_names: NativeClosure,
    res_has_header: NativeClosure,
    res_remove_header: NativeClosure,
    res_write_head: NativeClosure,
    res_write_head_dynamic: NativeClosure,
    res_flush_headers: NativeClosure,
    res_on: NativeClosure,
    res_send: NativeClosure,
    /// `on` again, for `__thaw_onError`: a dynamic value wraps one closure with one signature, and the
    /// listener types of the two differ.
    res_on_error: NativeClosure,
    res_once: NativeClosure,
    res_off: NativeClosure,
    res_destroy: NativeClosure,
    res_emitter: [NativeClosure; 8],
    res_informational: [NativeClosure; 3],
    res_callbacks: [NativeClosure; 2],
    /// Body bytes `write`/`end` accepted so far; `strictContentLength` compares them with `Content-Length`.
    bytes_written: u64,
    /// Wire bytes `write` accepted since the output was last seen flushed, and whether one returned `false`.
    unflushed: usize,
    need_drain: bool,
    /// Lowercased names whose last `setHeader` value was a number.
    numeric_headers: Vec<String>,
    /// `res.on/once("close" | "finish" | "drain", cb)`, in registration order.
    response_listeners: Vec<ResponseListener>,
    /// `req.on("close", cb)`: fired together with the response's `close`.
    request_close_listeners: Vec<RequestListener>,
    /// `req.on("aborted", cb)`: fired when the client went away before the response finished.
    request_aborted_listeners: Vec<RequestListener>,
    /// Owned Json values and strings the `IncomingMessage` pointers borrow from.
    _request_json: Vec<*mut Value>,
    _http_version: CString,
    /// Owned copy of the `writeHead` status message that `response.status_message` points at.
    _status_message: CString,
    // Backing storage the `IncomingMessage` pointers borrow from; never
    // read through directly (hence the underscores), just kept alive.
    _method: CString,
    _url: CString,
}

impl RequestContext {
    fn new(
        method: &str,
        target: &str,
        body: &[u8],
        raw_headers: &[(String, String)],
        connection: *mut ConnectionState,
    ) -> Box<RequestContext> {
        let join_duplicates = !connection.is_null()
            && server_flag_option(
                unsafe { (*connection).server } as usize,
                "joinDuplicateHeaders",
            );
        // `server.maxHeadersCount` (0: unlimited) drops the headers past the limit.
        let limit = unsafe { connection.as_ref() }
            .and_then(|connection| unsafe { connection.server.as_ref() })
            .map(|server| server.record.load(Ordering::Acquire) as *const Server)
            .and_then(|record| unsafe { record.as_ref() })
            .map_or(0, |record| record.max_headers_count as usize);
        let raw_headers = match limit {
            0 => raw_headers,
            limit => &raw_headers[..raw_headers.len().min(limit)],
        };
        let headers = &merge_request_headers_with(raw_headers, join_duplicates);
        let mut context = Box::new(RequestContext {
            connection,
            resumable: false,
            headers_sent: false,
            abandoned: false,
            delivery_depth: 0,
            state: ResponseState {
                headers: Vec::new(),
                body: Vec::new(),
                ended: false,
                wrote: false,
                chunk_ends: Vec::new(),
            },
            response: ServerResponse {
                status_code: 200.0,
                set_header: std::ptr::null(),
                end: std::ptr::null(),
                write: std::ptr::null(),
                end_encoded: std::ptr::null(),
                write_bytes: std::ptr::null(),
                end_bytes: std::ptr::null(),
                status_message: std::ptr::null(),
                headers_sent: 0,
                writable_ended: 0,
                writable_finished: 0,
                finished: 0,
                get_header: std::ptr::null(),
                get_headers: std::ptr::null(),
                get_header_names: std::ptr::null(),
                has_header: std::ptr::null(),
                remove_header: std::ptr::null(),
                write_head: std::ptr::null(),
                write_head_dynamic: std::ptr::null(),
                flush_headers: std::ptr::null(),
                on: std::ptr::null(),
                once: std::ptr::null(),
                off: std::ptr::null(),
                destroy: std::ptr::null(),
                add_listener: std::ptr::null(),
                remove_listener: std::ptr::null(),
                prepend_listener: std::ptr::null(),
                prepend_once_listener: std::ptr::null(),
                emit: std::ptr::null(),
                listener_count: std::ptr::null(),
                remove_all_listeners: std::ptr::null(),
                event_names: std::ptr::null(),
                set_max_listeners: std::ptr::null(),
                get_max_listeners: std::ptr::null(),
                socket: std::ptr::null(),
                write_early_hints: std::ptr::null(),
                write_continue: std::ptr::null(),
                write_processing: std::ptr::null(),
                write_with_callback: std::ptr::null(),
                end_with_callback: std::ptr::null(),
                strict_content_length: 0,
                send_date: 1,
                should_keep_alive: 1,
                closed: 0,
                destroyed: 0,
                writable: 1,
                writable_corked: 0.0,
                set_timeout: std::ptr::null(),
                set_timeout_with_callback: std::ptr::null(),
                on_error: std::ptr::null(),
                on_error_json: std::ptr::null(),
                send: std::ptr::null(),
            },
            request: IncomingMessage {
                method: std::ptr::null(),
                url: std::ptr::null(),
                status_code: 0.0,
                body: std::ptr::null(),
                on: std::ptr::null(),
                body_hex: std::ptr::null(),
                body_bytes: std::ptr::null(),
                get_header: std::ptr::null(),
                headers: std::ptr::null(),
                raw_headers: std::ptr::null(),
                headers_distinct: std::ptr::null(),
                trailers: std::ptr::null(),
                http_version: std::ptr::null(),
                http_version_major: 1.0,
                http_version_minor: 1.0,
                complete: 0,
                aborted: 0,
                socket: std::ptr::null(),
                resume: std::ptr::null(),
                once: std::ptr::null(),
                off: std::ptr::null(),
                add_listener: std::ptr::null(),
                remove_listener: std::ptr::null(),
                listener_count: std::ptr::null(),
                remove_all_listeners: std::ptr::null(),
                on_error: std::ptr::null(),
                on_error_json: std::ptr::null(),
                pause: std::ptr::null(),
                set_encoding: std::ptr::null(),
                connection: std::ptr::null(),
                destroyed: 0,
                set_timeout: std::ptr::null(),
                set_timeout_with_callback: std::ptr::null(),
            },
            message_timeouts: [
                request_set_timeout as *const c_void,
                request_set_timeout_with_callback as *const c_void,
                response_set_timeout as *const c_void,
                response_set_timeout_with_callback as *const c_void,
            ]
            .map(|code| NativeClosure::new(code, std::ptr::null_mut())),
            request_set_encoding: NativeClosure::new(
                request_set_encoding as *const c_void,
                std::ptr::null_mut(),
            ),
            request_pause: NativeClosure::new(request_pause as *const c_void, std::ptr::null_mut()),
            paused: false,
            flush_requested: false,
            request_on_error_json: NativeClosure::new(
                request_on_error_json as *const c_void,
                std::ptr::null_mut(),
            ),
            request_on_error: NativeClosure::new(
                request_on_error as *const c_void,
                std::ptr::null_mut(),
            ),
            request_error_listeners: Vec::new(),
            request_on: NativeClosure::new(
                request_add_listener as *const c_void,
                std::ptr::null_mut(),
            ),
            request_body: NativeClosure::new(
                request_body_string as *const c_void,
                std::ptr::null_mut(),
            ),
            request_body_hex: NativeClosure::new(
                request_body_hex as *const c_void,
                std::ptr::null_mut(),
            ),
            request_body_bytes: NativeClosure::new(
                request_body_bytes as *const c_void,
                std::ptr::null_mut(),
            ),
            request_get_header: NativeClosure::new(
                request_get_header as *const c_void,
                std::ptr::null_mut(),
            ),
            request_resume: NativeClosure::new(
                request_resume as *const c_void,
                std::ptr::null_mut(),
            ),
            request_emitter: [
                NativeClosure::new(request_once_listener as *const c_void, std::ptr::null_mut()),
                NativeClosure::new(request_off_listener as *const c_void, std::ptr::null_mut()),
                NativeClosure::new(
                    request_listener_count as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    request_remove_all_listeners as *const c_void,
                    std::ptr::null_mut(),
                ),
            ],
            request_once_callbacks: Vec::new(),
            write_bytes: NativeClosure::new(
                response_write_bytes as *const c_void,
                std::ptr::null_mut(),
            ),
            end_bytes: NativeClosure::new(
                response_end_bytes_this as *const c_void,
                std::ptr::null_mut(),
            ),
            _raw_body: body.to_vec(),
            _delivered_offset: 0,
            _body_string: None,
            _body_hex: None,
            request_data_listeners: Vec::new(),
            request_end_listeners: Vec::new(),
            body_events_delivered: false,
            _headers: headers.to_vec(),
            res_get_header: NativeClosure::new(
                response_get_header as *const c_void,
                std::ptr::null_mut(),
            ),
            res_get_headers: NativeClosure::new(
                response_get_headers as *const c_void,
                std::ptr::null_mut(),
            ),
            res_get_header_names: NativeClosure::new(
                response_get_header_names as *const c_void,
                std::ptr::null_mut(),
            ),
            res_has_header: NativeClosure::new(
                response_has_header as *const c_void,
                std::ptr::null_mut(),
            ),
            res_remove_header: NativeClosure::new(
                response_remove_header as *const c_void,
                std::ptr::null_mut(),
            ),
            res_write_head: NativeClosure::new(
                response_write_head_this as *const c_void,
                std::ptr::null_mut(),
            ),
            res_write_head_dynamic: NativeClosure::new(
                response_write_head_dynamic_this as *const c_void,
                std::ptr::null_mut(),
            ),
            res_flush_headers: NativeClosure::new(
                response_flush_headers as *const c_void,
                std::ptr::null_mut(),
            ),
            res_on: NativeClosure::new(response_on as *const c_void, std::ptr::null_mut()),
            res_send: NativeClosure::new(response_send as *const c_void, std::ptr::null_mut()),
            res_on_error: NativeClosure::new(response_on as *const c_void, std::ptr::null_mut()),
            res_once: NativeClosure::new(response_once as *const c_void, std::ptr::null_mut()),
            res_off: NativeClosure::new(response_off as *const c_void, std::ptr::null_mut()),
            res_destroy: NativeClosure::new(
                response_destroy as *const c_void,
                std::ptr::null_mut(),
            ),
            res_emitter: [
                NativeClosure::new(
                    response_prepend_listener_this as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    response_prepend_once_listener_this as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(response_emit as *const c_void, std::ptr::null_mut()),
                NativeClosure::new(
                    response_listener_count as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    response_remove_all_listeners_this as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(response_event_names as *const c_void, std::ptr::null_mut()),
                NativeClosure::new(
                    response_set_max_listeners_this as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    response_get_max_listeners as *const c_void,
                    std::ptr::null_mut(),
                ),
            ],
            res_informational: [
                NativeClosure::new(
                    response_write_early_hints as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    response_write_continue as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    response_write_processing as *const c_void,
                    std::ptr::null_mut(),
                ),
            ],
            res_callbacks: [
                NativeClosure::new(
                    response_write_with_callback as *const c_void,
                    std::ptr::null_mut(),
                ),
                NativeClosure::new(
                    response_end_with_callback as *const c_void,
                    std::ptr::null_mut(),
                ),
            ],
            bytes_written: 0,
            unflushed: 0,
            need_drain: false,
            numeric_headers: Vec::new(),
            response_listeners: Vec::new(),
            request_close_listeners: Vec::new(),
            request_aborted_listeners: Vec::new(),
            _request_json: Vec::new(),
            socket_object: None,
            _http_version: CString::new("1.1").unwrap_or_default(),
            _status_message: CString::default(),
            set_header: NativeClosure::new(
                response_set_header as *const c_void,
                std::ptr::null_mut(),
            ),
            write: NativeClosure::new(response_write as *const c_void, std::ptr::null_mut()),
            end: NativeClosure::new(response_end_this as *const c_void, std::ptr::null_mut()),
            end_encoded: NativeClosure::new(
                response_end_encoded_this as *const c_void,
                std::ptr::null_mut(),
            ),
            _method: CString::new(method).unwrap_or_default(),
            _url: CString::new(target).unwrap_or_default(),
        });
        // The box has a stable address now -- wire every self pointer.
        let context_ptr: *mut RequestContext = &mut *context;
        // The request/response records inside are live-object owners although the arena did not allocate them.
        thaw_arena::register_rooted_external_allocation(
            context_ptr as usize,
            std::mem::size_of::<RequestContext>(),
        );
        context.request.method = context._method.as_ptr();
        context.request.url = context._url.as_ptr();
        context.set_header.context = context_ptr.cast();
        context.write.context = context_ptr.cast();
        context.end.context = context_ptr.cast();
        context.end_encoded.context = context_ptr.cast();
        context.request_on.context = context_ptr.cast();
        context.request_body.context = context_ptr.cast();
        context.request_body_hex.context = context_ptr.cast();
        context.request_body_bytes.context = context_ptr.cast();
        context.request_get_header.context = context_ptr.cast();
        context.request_resume.context = context_ptr.cast();
        context.request_pause.context = context_ptr.cast();
        context.request_set_encoding.context = context_ptr.cast();
        context.request.set_encoding = &context.request_set_encoding;
        context.request.pause = &context.request_pause;
        for closure in &mut context.message_timeouts {
            closure.context = context_ptr.cast();
        }
        context.request.set_timeout = &context.message_timeouts[0];
        context.request.set_timeout_with_callback = &context.message_timeouts[1];
        context.response.set_timeout = &context.message_timeouts[2];
        context.response.set_timeout_with_callback = &context.message_timeouts[3];
        context.write_bytes.context = context_ptr.cast();
        context.end_bytes.context = context_ptr.cast();
        context.response.set_header = &context.set_header;
        context.response.end = &context.end;
        context.response.write = &context.write;
        context.response.end_encoded = &context.end_encoded;
        context.response.write_bytes = &context.write_bytes;
        context.response.end_bytes = &context.end_bytes;
        context.request.on = &context.request_on;
        context.request.body = &context.request_body;
        context.request.body_hex = &context.request_body_hex;
        context.request.body_bytes = &context.request_body_bytes;
        context.request.get_header = &context.request_get_header;
        context.request.resume = &context.request_resume;
        for closure in &mut context.request_emitter {
            closure.context = context_ptr.cast();
        }
        context.request.once = &context.request_emitter[0];
        context.request.off = &context.request_emitter[1];
        context.request.add_listener = &context.request_on;
        context.request.remove_listener = &context.request_emitter[1];
        context.request.listener_count = &context.request_emitter[2];
        context.request.remove_all_listeners = &context.request_emitter[3];
        context.request_on_error.context = context_ptr.cast();
        context.request.on_error = &context.request_on_error;
        context.request_on_error_json.context = context_ptr.cast();
        context.request.on_error_json = &context.request_on_error_json;
        for closure in [
            &mut context.res_get_header,
            &mut context.res_get_headers,
            &mut context.res_get_header_names,
            &mut context.res_has_header,
            &mut context.res_remove_header,
            &mut context.res_write_head,
            &mut context.res_write_head_dynamic,
            &mut context.res_flush_headers,
            &mut context.res_on,
            &mut context.res_send,
            &mut context.res_on_error,
            &mut context.res_once,
            &mut context.res_off,
            &mut context.res_destroy,
        ] {
            closure.context = context_ptr.cast();
        }
        context.response.get_header = &context.res_get_header;
        context.response.get_headers = &context.res_get_headers;
        context.response.get_header_names = &context.res_get_header_names;
        context.response.has_header = &context.res_has_header;
        context.response.remove_header = &context.res_remove_header;
        context.response.write_head = &context.res_write_head;
        context.response.write_head_dynamic = &context.res_write_head_dynamic;
        context.response.flush_headers = &context.res_flush_headers;
        context.response.on = &context.res_on;
        context.response.on_error = &context.res_on_error;
        context.response.on_error_json = &context.res_on_error;
        context.response.send = &context.res_send;
        context.response.once = &context.res_once;
        context.response.off = &context.res_off;
        context.response.destroy = &context.res_destroy;
        for closure in &mut context.res_emitter {
            closure.context = context_ptr.cast();
        }
        // `addListener`/`removeListener` are Node's aliases of `on`/`off`: same closure.
        context.response.add_listener = &context.res_on;
        context.response.remove_listener = &context.res_off;
        context.response.prepend_listener = &context.res_emitter[0];
        context.response.prepend_once_listener = &context.res_emitter[1];
        context.response.emit = &context.res_emitter[2];
        context.response.listener_count = &context.res_emitter[3];
        context.response.remove_all_listeners = &context.res_emitter[4];
        context.response.event_names = &context.res_emitter[5];
        context.response.set_max_listeners = &context.res_emitter[6];
        context.response.get_max_listeners = &context.res_emitter[7];
        for closure in &mut context.res_informational {
            closure.context = context_ptr.cast();
        }
        context.response.write_early_hints = &context.res_informational[0];
        context.response.write_continue = &context.res_informational[1];
        context.response.write_processing = &context.res_informational[2];
        for closure in &mut context.res_callbacks {
            closure.context = context_ptr.cast();
        }
        context.response.write_with_callback = &context.res_callbacks[0];
        context.response.end_with_callback = &context.res_callbacks[1];
        // Node-shaped request values: built once per request, owned by the Json box registry.
        let raw_flat: Vec<String> = raw_headers
            .iter()
            .flat_map(|(n, v)| [n.clone(), v.clone()])
            .collect();
        let distinct = distinct_request_headers(raw_headers);
        let socket_peer = if connection.is_null() {
            None
        } else {
            unsafe {
                (*connection)
                    .stream
                    .as_ref()
                    .and_then(|s| s.peer_addr().ok())
            }
        };
        let json = [
            crate::http_glue::merged_headers_json(headers),
            crate::http_glue::string_array_json(&raw_flat),
            crate::http_glue::distinct_headers_json(&distinct),
            crate::http_glue::empty_object_json(),
            crate::http_glue::empty_object_json(),
        ];
        if connection.is_null() {
            let socket_object = SocketObject::new(connection, socket_peer);
            context.request.socket = &socket_object.record;
            context.request.connection = context.request.socket;
            context.response.socket = &socket_object.record;
            context.socket_object = Some(socket_object);
        } else {
            // Every request on one connection sees the same socket object (`req.socket === serverSocket`).
            let record = shared_socket_record(connection, socket_peer);
            context.request.socket = record;
            context.request.connection = context.request.socket;
            context.response.socket = record;
        }
        context.request.headers = json[0];
        context.request.raw_headers = json[1];
        context.request.headers_distinct = json[2];
        context.request.trailers = json[3];
        if !connection.is_null() && unsafe { (*connection).http10 } {
            context._http_version = CString::new("1.0").unwrap_or_default();
            context.request.http_version_minor = 0.0;
        }
        context.request.http_version = context._http_version.as_ptr();
        context._request_json.extend(json);
        context
    }
}

/// Whether it's safe to permanently cache a `body()`/`bodyHex()` result:
/// true for a one-shot helper (`connection` null, body is always empty
/// and complete), or once the real connection reports the request body
/// has actually finished arriving. Caching a snapshot taken while the
/// body is still streaming in would go stale the moment more bytes
/// arrive, so both native functions recompute fresh on every call until
/// this is true.
unsafe fn request_body_is_complete(context: &RequestContext) -> bool {
    context.connection.is_null() || unsafe { (*context.connection).body_complete }
}

/// If `context`'s request body hasn't finished arriving yet, blocks
/// (bounded by `header_timeout()`, reusing the same configurable
/// `THAW_HTTP_HEADER_TIMEOUT_MS` a stalled *head* already uses) reading
/// more of it directly off the socket -- preserving `body()`/`bodyHex()`/
/// `bodyBytes()`'s original guarantee (always the *complete* body) for a
/// handler that calls them synchronously without ever registering
/// `on("data", ...)`, even for a body larger than fit in the single
/// socket read that revealed the head. Safe to block here: this whole
/// runtime is single-threaded and this native call is already
/// synchronously on the stack inside the one event-loop turn currently
/// running -- nothing else could make progress concurrently regardless,
/// so this isn't new blocking, just moved to a different point than the
/// pre-streaming design's own upfront full-body wait. Temporarily
/// switches the socket out of its usual nonblocking mode for the
/// duration; restores it before returning in the success case (a torn-
/// down connection has nothing left to restore). A read error, EOF, or
/// timeout closes the socket and marks the context abandoned. A synchronous
/// handler still owns the connection allocation through `dispatch_request`;
/// that caller retires it after `run_server_callback` returns. A parked async
/// handler takes the existing `finish_connection` path immediately. The
/// caller still gets back whatever partial body arrived before the failure.
unsafe fn block_until_body_complete(context: &mut RequestContext) {
    if context.connection.is_null() {
        return;
    }
    let connection = unsafe { &mut *context.connection };
    let deadline = Instant::now() + header_timeout();
    loop {
        if connection.body_complete {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let abandon = |connection: &mut ConnectionState, context: &mut RequestContext| {
            if context.resumable {
                // The parked context is already owned by the connection;
                // finish_connection defers freeing it until its resumed
                // handler has unwound.
                finish_connection(connection);
            } else {
                // The synchronous callback and dispatch_request still hold
                // this allocation. Close the socket now, retire the box
                // after they return.
                mark_client_gone(connection);
            }
            context.connection = std::ptr::null_mut();
            context.abandoned = true;
        };
        if remaining.is_zero() {
            abandon(connection, context);
            return;
        }
        let Some(socket) = connection.socket() else {
            abandon(connection, context);
            return;
        };
        let _ = socket.set_nonblocking(false);
        let _ = socket.set_read_timeout(Some(remaining));
        let mut chunk = [0_u8; 4096];
        let outcome = socket.read(&mut chunk);
        match outcome {
            Ok(0) => {
                abandon(connection, context);
                return;
            }
            Ok(length) => {
                let Some(socket) = connection.socket() else {
                    abandon(connection, context);
                    return;
                };
                let _ = socket.set_read_timeout(None);
                let _ = socket.set_nonblocking(true);
                connection.request.extend_from_slice(&chunk[..length]);
                sync_request_body_buffer(connection, Some(&mut *context));
                refresh_body_deadline(connection);
            }
            Err(_) => {
                // Covers both a genuine I/O error and the timeout
                // (`WouldBlock`/`TimedOut`, depending on platform) --
                // either way, nothing more is coming in time.
                abandon(connection, context);
                return;
            }
        }
    }
}

/// `request.body()` -- the request body received so far, as a lossy
/// UTF-8 string preserving embedded NULs. Use `bodyHex()`/`bodyBytes()`
/// for byte-exact binary data. Blocks until the body is actually complete (see
/// `block_until_body_complete`) the first time it's called for a still-
/// streaming request -- so, matching this method's original guarantee,
/// this is always the *whole* body, not a partial snapshot; a handler
/// that wants real incremental access instead should use
/// `on("data"/"end", ...)`, which never blocks.
unsafe extern "C" fn request_body_string(environment: *const c_void) -> *const c_char {
    let context = request_context(environment);
    unsafe { block_until_body_complete(context) };
    if !(unsafe { request_body_is_complete(context) } && context._body_string.is_some()) {
        let text = String::from_utf8_lossy(&context._raw_body);
        context._body_string = Some(thaw_arena::arena_string(text.as_bytes()));
    }
    context._body_string.unwrap_or(std::ptr::null())
}

/// `request.bodyHex()` -- the raw request body as a lowercase hex
/// string, the lossless counterpart to `body()`/`on("data")`. Empty for
/// a bodyless request. Blocks until complete like `body()` does (see
/// `block_until_body_complete`), then caches the result so the pointer
/// stays valid and further calls are cheap.
unsafe extern "C" fn request_body_hex(environment: *const c_void) -> *const c_char {
    let context = request_context(environment);
    unsafe { block_until_body_complete(context) };
    if !(unsafe { request_body_is_complete(context) } && context._body_hex.is_some()) {
        let mut hex = String::with_capacity(context._raw_body.len() * 2);
        for byte in &context._raw_body {
            use std::fmt::Write;
            let _ = write!(hex, "{byte:02x}");
        }
        context._body_hex = Some(CString::new(hex).unwrap_or_default());
    }
    context
        ._body_hex
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr())
}

/// `request.getHeader(name)` -- a single request header's value, looked
/// up case-insensitively (`_headers` is already lowercased by
/// `parse_headers`, so `name` only needs lowercasing on this side), or
/// `""` if it wasn't sent -- matching this module's own established
/// convention for a missing/empty value (`body()` for a bodyless
/// request) rather than `null`/`undefined`, which this native ABI has no
/// representation for anyway.
unsafe extern "C" fn request_get_header(
    environment: *const c_void,
    name: *const c_char,
) -> *const c_char {
    let context = request_context(environment);
    let key = string_from_ptr(name).to_ascii_lowercase();
    let value = context
        ._headers
        .iter()
        .find(|(header_name, _)| *header_name == key)
        .map_or("", |(_, value)| value.as_str());
    thaw_arena::arena_string(value.as_bytes())
}

/// A `HirType::Bytes` value is the ordinary two-word array handle whose data word
/// points at a byte view record, `{ len: u64, tag: u64, base: *mut u8, store: *mut
/// ByteStore, next: *mut ByteView, fixed_len }`, over a `{ data, len, js, flags, ab_view, views, max }` backing store holding one `u8`
/// per byte -- the layout `thaw-runtime`'s `native_values/bytes.rs` owns. `tag` is
/// `BYTE_VIEW_MAGIC | flags`.
const BYTE_VIEW_MAGIC: u64 = 0x7FF8_5EED_B17E_B100;
const BYTE_VIEW_BUFFER: u64 = 1;
const BYTE_VIEW_BYTES: usize = 48;
const BYTE_STORE_BYTES: usize = 56;

/// Reads a `HirType::Bytes` argument back into raw bytes. A null handle or record
/// (a failed allocation upstream) reads as empty rather than faulting across the
/// FFI boundary.
unsafe fn native_bytes_to_vec(handle: *const u8) -> Vec<u8> {
    if handle.is_null() {
        return Vec::new();
    }
    let record = (handle as *const *const u8).read();
    if record.is_null() {
        return Vec::new();
    }
    let length = (record as *const u64).read() as usize;
    let tag = (record.add(8) as *const u64).read_unaligned();
    if tag & !0xff == BYTE_VIEW_MAGIC {
        let base = (record.add(16) as *const *const u8).read();
        return std::slice::from_raw_parts(base, length).to_vec();
    }
    // An `f64`-slot array whose static type was erased on the way: each element
    // truncated toward zero and taken mod 256.
    (0..length)
        .map(|index| {
            ((record.add(8 + index * 8) as *const f64).read_unaligned() as i64 & 0xff) as u8
        })
        .collect()
}

/// Builds a native `HirType::Bytes` value from raw bytes: one arena block holding
/// the view record, its backing store and the payload, then the two-pointer array
/// handle onto the record. Returns null only if an allocation fails.
fn native_bytes_from_slice(bytes: &[u8]) -> *mut u8 {
    let header = BYTE_VIEW_BYTES + BYTE_STORE_BYTES;
    let block = thaw_arena::thaw_arena_alloc(header + bytes.len().max(1), 16);
    if block.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        let store = block.add(BYTE_VIEW_BYTES);
        let data = block.add(header);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        (block as *mut u64).write(bytes.len() as u64);
        (block.add(8) as *mut u64).write(BYTE_VIEW_MAGIC | BYTE_VIEW_BUFFER);
        (block.add(16) as *mut *mut u8).write(data);
        (block.add(24) as *mut *mut u8).write(store);
        (block.add(32) as *mut *mut u8).write(std::ptr::null_mut());
        (block.add(40) as *mut u64).write(bytes.len() as u64);
        (store as *mut *mut u8).write(data);
        (store.add(8) as *mut u64).write(bytes.len() as u64);
        (store.add(16) as *mut u64).write(0);
        (store.add(24) as *mut u64).write(0);
        (store.add(32) as *mut *mut u8).write(std::ptr::null_mut());
        (store.add(40) as *mut *mut u8).write(std::ptr::null_mut());
        (store.add(48) as *mut u64).write(0);
    }
    let handle = thaw_arena::thaw_arena_alloc(16, 8);
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    unsafe {
        (handle as *mut *mut u8).write(block);
        (handle.add(8) as *mut *mut u8).write(std::ptr::null_mut());
    }
    handle
}

/// `request.bodyBytes()` -- the raw request body as a first-class native
/// byte array (`HirType::Bytes`). The lossless, directly-usable
/// counterpart to `bodyHex()`: no hex round-trip, the handler indexes and
/// iterates the bytes as-is. Blocks until complete like `body()` does
/// (see `block_until_body_complete`). A fresh handle per call (cheap:
/// bodies here are bounded by `MAX_REQUEST_BODY`), so a handler is free
/// to mutate one without disturbing another read.
unsafe extern "C" fn request_body_bytes(environment: *const c_void) -> *mut u8 {
    let context = request_context(environment);
    unsafe { block_until_body_complete(context) };
    native_bytes_from_slice(&context._raw_body)
}

/// `response.write(bytes)` for a `HirType::Bytes` argument -- identical to
/// the string `response.write`, only the payload is decoded from a native
/// byte array so an arbitrary byte sequence goes out verbatim.
unsafe extern "C" fn response_write_bytes(environment: *const c_void, chunk: *const u8) -> bool {
    let context = request_context(environment);
    if context.state.ended {
        queue_write_after_end(context);
        return false;
    }
    if context.abandoned || reject_bodyless_write(context) {
        return false;
    }
    let bytes = native_bytes_to_vec(chunk);
    if strict_length_violation(context, bytes.len() as u64, false) {
        return false;
    }
    let length = bytes.len();
    context.response.headers_sent = 1;
    if stream_should_engage(context) {
        stream_write(context, &bytes);
    } else {
        context.state.wrote = true;
        if !context_is_bodyless(context) {
            context.state.push_body(bytes);
        }
    }
    accept_more(context, length)
}

/// `response.end(bytes)` for a `HirType::Bytes` argument -- the byte-exact
/// counterpart to `response.end(string)` / `response.endEncoded(hex,
/// "hex")`.
unsafe extern "C" fn response_end_bytes(environment: *const c_void, chunk: *const u8) -> bool {
    let context = request_context(environment);
    let bytes = native_bytes_to_vec(chunk);
    stream_or_buffer_end(context, bytes);
    true
}

/// `request.on("data" | "end", callback)`. Registers the callback; the
/// already-buffered body is replayed to every listener by
/// `deliver_request_body_events` once the synchronous part of the handler
/// returns. Any other event name is accepted and ignored (Node's
/// `IncomingMessage` emits `aborted`/`close`/`error` too, none of which
/// this buffered model produces).
unsafe extern "C" fn request_add_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    if callback.is_null() {
        return false;
    }
    let context = request_context(environment);
    match string_from_ptr(event).as_str() {
        "data" => context
            .request_data_listeners
            .push(RequestListener::new(callback as usize)),
        "end" => context
            .request_end_listeners
            .push(RequestListener::new(callback as usize)),
        "close" => request_add_close_listener(context, callback),
        "aborted" => context
            .request_aborted_listeners
            .push(RequestListener::new(callback as usize)),
        _ => {}
    }
    true
}

/// `request.once(event, callback)`: `on`, except a `data` listener is dropped after its first chunk.
unsafe extern "C" fn request_once_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    if string_from_ptr(event) == "data" && !callback.is_null() {
        request_context(environment)
            .request_once_callbacks
            .push(callback as usize);
    }
    request_add_listener(environment, event, callback)
}

/// `request.off(event, callback)` / `removeListener`.
unsafe extern "C" fn request_off_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    let context = request_context(environment);
    let callback = callback as usize;
    match string_from_ptr(event).as_str() {
        "data" => context
            .request_data_listeners
            .retain(|listener| listener.callback != callback),
        "end" => context
            .request_end_listeners
            .retain(|listener| listener.callback != callback),
        "close" => context
            .request_close_listeners
            .retain(|listener| listener.callback != callback),
        "aborted" => context
            .request_aborted_listeners
            .retain(|listener| listener.callback != callback),
        _ => {}
    }
    true
}

/// `request.listenerCount(event)`.
unsafe extern "C" fn request_listener_count(
    environment: *const c_void,
    event: *const c_char,
) -> f64 {
    let context = request_context(environment);
    (match string_from_ptr(event).as_str() {
        "data" => context.request_data_listeners.len(),
        "end" => context.request_end_listeners.len(),
        "close" => context.request_close_listeners.len(),
        "aborted" => context.request_aborted_listeners.len(),
        _ => 0,
    }) as f64
}

/// `request.removeAllListeners(event)`.
unsafe extern "C" fn request_remove_all_listeners(
    environment: *const c_void,
    event: *const c_char,
) -> bool {
    let context = request_context(environment);
    match string_from_ptr(event).as_str() {
        "data" => context.request_data_listeners.clear(),
        "end" => context.request_end_listeners.clear(),
        "close" => context.request_close_listeners.clear(),
        "aborted" => context.request_aborted_listeners.clear(),
        _ => {}
    }
    true
}

/// Fires every `request.on("end", ...)` listener for the one-shot helpers
/// (`createServerOnce`/`serveOnce`/`run_server_many`), which have no event
/// loop and so never parse a request body at all (always empty) -- there
/// is therefore nothing for `on("data", ...)` to ever fire here. The real,
/// connection-based server uses `sync_request_body_buffer`/
/// `deliver_request_body_listeners` instead,
/// which delivers genuine incremental body chunks as they arrive.
/// Idempotent: runs at most once per request, right after the
/// synchronous part of the handler returns.
fn deliver_request_body_events(context: &mut RequestContext) {
    if context.body_events_delivered {
        return;
    }
    context.body_events_delivered = true;
    let end_listeners = std::mem::take(&mut context.request_end_listeners);
    // The listener is typed `(chunk: Bytes) => void` like a data listener: a JS callback adapter reads that
    // argument, so pass an empty chunk rather than nothing (an ignoring native closure never looks at it).
    let empty_chunk = native_bytes_from_slice(&[]);
    for listener in end_listeners {
        let callback = listener.callback as *const c_void;
        unsafe {
            type Callback = unsafe extern "C" fn(*const c_void, *mut u8);
            let code = *(callback as *const *const c_void);
            let callback_fn: Callback = std::mem::transmute(code);
            callback_fn(callback, empty_chunk);
            thaw_runtime_callback_exception_check();
        }
    }
}

/// Delivers whatever request-body bytes have newly become available since
/// `connection.body_scan_offset` to `context`'s registered
/// `on("data", ...)` listeners, as a real `Uint8Array` chunk (matching
/// real Node's own default `Buffer` delivery, not a string) -- skipped
/// when there's nothing new (matching Node, which never emits `data` for
/// an empty chunk) -- and fires every `on("end", ...)` listener once the
/// body plan reports the request is actually complete. Called both right
/// after a handler's initial synchronous run (with whatever the very
/// first read already turned up) and again from the event loop as more
/// bytes arrive for a parked, still-streaming request -- this is what
/// makes request-body streaming real rather than a synthetic one-shot
/// replay. A no-op once this request's body is already marked complete.
/// Appends whatever request-body bytes have newly become available since
/// `connection.body_scan_offset` to `context._raw_body` -- what `body()`/
/// `bodyHex()`/`bodyBytes()` all read from -- and marks `connection.
/// body_complete`/updates `connection.consumed` once the body plan
/// reports the request is actually done. Deliberately does *not* fire
/// any `on("data"/"end", ...)` listener itself (see
/// `deliver_request_body_listeners` for that): this runs once *before*
/// the handler's first line of code too (so a handler that calls
/// `bodyBytes()` synchronously, with no `on(...)` registration at all,
/// sees whatever's already arrived immediately, matching the pre-
/// streaming behavior for the overwhelmingly common "whole small body
/// arrived in the same read as the head" case), and at that point
/// nothing could possibly be registered to listen yet.
/// `context` is `None` while the unread body of an already answered request is dumped.
fn sync_request_body_buffer(
    connection: &mut ConnectionState,
    mut context: Option<&mut RequestContext>,
) {
    if connection.body_complete {
        return;
    }
    let head_end = connection.head_end;
    let tail = &connection.request[head_end..];
    let (new_bytes, new_offset, complete) = match connection.body_plan {
        BodyPlan::None => (Vec::new(), 0, true),
        BodyPlan::Fixed(length) => {
            let available = tail.len().min(length);
            let new_bytes = tail[connection.body_scan_offset..available].to_vec();
            (new_bytes, available, available >= length)
        }
        BodyPlan::Chunked => {
            match decode_chunked_body_incremental(tail, connection.body_scan_offset) {
                Some((bytes, offset, terminated)) => (bytes, offset, terminated),
                // Malformed chunked body: nothing more can be safely
                // decoded from this stream, so treat the body as
                // complete with whatever was already decoded -- the
                // handler/response can still finish, but the connection
                // can't be reused afterward (see the keep-alive check in
                // `write_response`, gated on `body_complete` alone, which
                // doesn't distinguish "genuinely finished" from "gave up"
                // -- both correctly force a close here).
                None => {
                    // llhttp errors the request: no `data`/`end` listener ever fires for it.
                    let headers_sent = context.as_mut().is_none_or(|context| {
                        context.abandoned = true;
                        context.headers_sent
                    });
                    if client_error_listeners(connection.server) {
                        connection.events.broken = true;
                        connection.events.pending_error = Some((
                            "HPE_INVALID_CHUNK_SIZE",
                            "Parse Error: Invalid character in chunk size",
                        ));
                    } else {
                        if connection.response.is_empty() && !headers_sent {
                            if let Some(stream) = connection.stream.as_mut() {
                                let _ = stream.write_all(&rejection_bytes(&Reject::BadRequest));
                            }
                        }
                        mark_client_gone(connection);
                    }
                    (Vec::new(), connection.body_scan_offset, true)
                }
            }
        }
    };
    connection.body_scan_offset = new_offset;
    if complete {
        connection.body_complete = true;
        connection.consumed = head_end + new_offset;
    }
    if let Some(context) = context {
        context._raw_body.extend_from_slice(&new_bytes);
    }
}

/// The response is on the wire but the request body is not all in: it is read (and discarded, or handed to the
/// listeners the handler left) before the connection is reused, as Node does.
fn is_dumping_request(connection: &ConnectionState) -> bool {
    !connection.body_complete
        && connection.head_end != 0
        && !connection.awaiting_handler
        && (!connection.streaming || connection.response_ended)
        && !connection.response.is_empty()
        && connection.written == connection.response.len()
}

/// Fires `context`'s registered `on("data", ...)` listeners with
/// whatever's been appended to `_raw_body` since the last delivery (a
/// real `Uint8Array` chunk, matching real Node's own default `Buffer`
/// delivery, not a string) -- skipped when there's nothing new (matching
/// Node, which never emits `data` for an empty chunk) -- and fires every
/// `on("end", ...)` listener once `connection.body_complete`. Always
/// call `sync_request_body_buffer` (or let the handler's own `bodyBytes
/// ()`/etc. calls, which read `_raw_body` live, stand in for it) first;
/// this function only ever delivers what's already buffered there, never
/// reads the connection's raw request bytes itself. Called both right
/// after a handler's initial synchronous run (with whatever the very
/// first read already turned up) and again from the event loop as more
/// bytes arrive for a parked, still-streaming request -- this, plus
/// `sync_request_body_buffer` running before the handler too, is what
/// makes request-body streaming real rather than a synthetic one-shot
/// replay while still giving a handler that never registers `on(...)` at
/// all synchronous access to the body via `bodyBytes()`/`body()`/
/// `bodyHex()`.
fn deliver_request_body_listeners(body_complete: bool, context_ptr: *mut RequestContext) {
    struct DeliveryLease(*mut RequestContext);
    impl Drop for DeliveryLease {
        fn drop(&mut self) {
            unsafe { (*self.0).delivery_depth -= 1 };
        }
    }
    if unsafe { (*context_ptr).abandoned || (*context_ptr).paused } {
        return;
    }
    unsafe { (*context_ptr).delivery_depth += 1 };
    let _delivery_lease = DeliveryLease(context_ptr);
    let (new_bytes, data_listeners) = unsafe {
        let context = &mut *context_ptr;
        let new_bytes = context._raw_body[context._delivered_offset..].to_vec();
        context._delivered_offset = context._raw_body.len();
        (new_bytes, context.request_data_listeners.clone())
    };
    if !new_bytes.is_empty() && !data_listeners.is_empty() {
        let chunk = native_bytes_from_slice(&new_bytes);
        // A `once('data')` listener is gone before it runs, like Node's wrapper removing itself first.
        unsafe {
            let once = std::mem::take(&mut (*context_ptr).request_once_callbacks);
            (*context_ptr)
                .request_data_listeners
                .retain(|listener| !once.contains(&listener.callback));
        }
        for listener in data_listeners {
            let callback = listener.callback as *const c_void;
            unsafe {
                type Callback = unsafe extern "C" fn(*const c_void, *mut u8);
                let code = *(callback as *const *const c_void);
                let callback_fn: Callback = std::mem::transmute(code);
                callback_fn(callback, chunk);
                thaw_runtime_callback_exception_check();
            }
        }
    }
    if body_complete {
        unsafe { (*context_ptr).request.complete = 1 };
        // Data callbacks may register an end listener for this same body.
        let end_listeners = unsafe { std::mem::take(&mut (*context_ptr).request_end_listeners) };
        let empty_chunk = native_bytes_from_slice(&[]);
        for listener in end_listeners {
            let callback = listener.callback as *const c_void;
            unsafe {
                type Callback = unsafe extern "C" fn(*const c_void, *mut u8);
                let code = *(callback as *const *const c_void);
                let callback_fn: Callback = std::mem::transmute(code);
                callback_fn(callback, empty_chunk);
                thaw_runtime_callback_exception_check();
            }
        }
    }
}

/// `request.on("error", cb)` (the compiler routes the `"error"` event here).
unsafe extern "C" fn request_on_error(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    if callback.is_null() || string_from_ptr(event) != "error" {
        return false;
    }
    request_context(environment)
        .request_error_listeners
        .push(RequestListener::error(callback as usize));
    true
}

/// `request.on("error", cb)` for a dynamically typed request; `cb` takes a Json error.
unsafe extern "C" fn request_on_error_json(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    if callback.is_null() || string_from_ptr(event) != "error" {
        return false;
    }
    request_context(environment)
        .request_error_listeners
        .push(RequestListener::error_json(callback as usize));
    true
}

unsafe extern "C" fn request_resume(environment: *const c_void) -> *const c_void {
    let context = request_context(environment);
    if context.paused {
        context.paused = false;
        // The listeners the caller attaches right after `resume()` see the held body on the next turn.
        PENDING_BODY_DELIVERY.with(|queue| queue.borrow_mut().push(context as *mut RequestContext));
    }
    std::ptr::from_ref(&context.request).cast()
}

/// ponytail: only the chaining contract; chunks are not re-decoded per encoding (utf-8 text bodies behave identically).
/// `request.setTimeout` / `response.setTimeout`: the connection socket's inactivity timer.
unsafe fn message_set_timeout(context: &RequestContext, ms: f64, callback: *const c_void) {
    let Some(socket) = context.response.socket.as_ref() else {
        return;
    };
    socket_set_timeout_with_callback(socket.set_timeout.cast(), ms, callback);
}

unsafe extern "C" fn request_set_timeout(environment: *const c_void, ms: f64) -> *const c_void {
    request_set_timeout_with_callback(environment, ms, std::ptr::null())
}

unsafe extern "C" fn request_set_timeout_with_callback(
    environment: *const c_void,
    ms: f64,
    callback: *const c_void,
) -> *const c_void {
    let context = request_context(environment);
    message_set_timeout(context, ms, callback);
    std::ptr::addr_of!(context.request).cast()
}

unsafe extern "C" fn response_set_timeout(environment: *const c_void, ms: f64) -> *const c_void {
    response_set_timeout_with_callback(environment, ms, std::ptr::null())
}

unsafe extern "C" fn response_set_timeout_with_callback(
    environment: *const c_void,
    ms: f64,
    callback: *const c_void,
) -> *const c_void {
    message_set_timeout(request_context(environment), ms, callback);
    response_record(environment)
}

unsafe extern "C" fn request_set_encoding(
    environment: *const c_void,
    _encoding: *const c_char,
) -> *const c_void {
    let context = request_context(environment);
    std::ptr::from_ref(&context.request).cast()
}

unsafe extern "C" fn request_pause(environment: *const c_void) -> *const c_void {
    let context = request_context(environment);
    context.paused = true;
    std::ptr::from_ref(&context.request).cast()
}

thread_local! {
    /// Requests whose `resume()` ran: their held body is delivered from the next poll turn.
    static PENDING_BODY_DELIVERY: RefCell<Vec<*mut RequestContext>> = const { RefCell::new(Vec::new()) };
}

/// Node's `ServerResponse` methods return the response itself: the record this closure belongs to.
unsafe fn response_record(environment: *const c_void) -> *const c_void {
    std::ptr::from_ref(&request_context(environment).response).cast()
}

unsafe fn request_context(environment: *const c_void) -> &'static mut RequestContext {
    let closure = &*(environment as *const NativeClosure);
    &mut *(closure.context as *mut RequestContext)
}

/// The `ServerResponse` members Node defines as returning the response (`end`, `writeHead`,
/// `prependListener`, ...): the plain closures above keep their status result for internal callers; these
/// are the ones the response record exposes.
unsafe extern "C" fn response_prepend_listener_this(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    response_prepend_listener(environment, event, callback);
    response_record(environment)
}

unsafe extern "C" fn response_prepend_once_listener_this(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    response_prepend_once_listener(environment, event, callback);
    response_record(environment)
}

unsafe extern "C" fn response_remove_all_listeners_this(
    environment: *const c_void,
    event: *const c_char,
) -> *const c_void {
    response_remove_all_listeners(environment, event);
    response_record(environment)
}

unsafe extern "C" fn response_set_max_listeners_this(
    environment: *const c_void,
    count: f64,
) -> *const c_void {
    response_set_max_listeners(environment, count);
    response_record(environment)
}

unsafe extern "C" fn response_end_this(
    environment: *const c_void,
    chunk: *const c_char,
) -> *const c_void {
    response_end(environment, chunk);
    response_record(environment)
}

unsafe extern "C" fn response_end_encoded_this(
    environment: *const c_void,
    content: *const c_char,
    encoding: *const c_char,
) -> *const c_void {
    response_end_encoded(environment, content, encoding);
    response_record(environment)
}

unsafe extern "C" fn response_end_bytes_this(
    environment: *const c_void,
    chunk: *const u8,
) -> *const c_void {
    response_end_bytes(environment, chunk);
    response_record(environment)
}

unsafe extern "C" fn response_write_head_this(
    environment: *const c_void,
    status: f64,
    message: *const c_char,
    headers: *const Value,
) -> *const c_void {
    response_write_head(environment, status, message, headers);
    response_record(environment)
}

unsafe extern "C" fn response_write_head_dynamic_this(
    environment: *const c_void,
    status: f64,
    first: *const Value,
    second: *const Value,
) -> *const c_void {
    response_write_head_dynamic(environment, status, first, second);
    response_record(environment)
}

/// A response event name Node emits on `ServerResponse` that this runtime can deliver.
#[derive(Clone, Copy, PartialEq)]
enum ResponseEvent {
    Close,
    Finish,
    Drain,
    Error,
}

struct ResponseListener {
    event: ResponseEvent,
    listener: RequestListener,
    once: bool,
}

thread_local! {
    /// Listeners whose event already happened; run from the server poll hook, i.e. asynchronously like Node.
    static PENDING_RESPONSE_EVENTS: RefCell<Vec<RequestListener>> = const { RefCell::new(Vec::new()) };
}

fn response_event_named(name: &str) -> Option<ResponseEvent> {
    match name {
        "close" => Some(ResponseEvent::Close),
        "finish" => Some(ResponseEvent::Finish),
        "drain" => Some(ResponseEvent::Drain),
        "error" => Some(ResponseEvent::Error),
        _ => None,
    }
}

/// Moves the listeners for `event` onto the asynchronous delivery queue (`once` ones are consumed).
fn queue_response_event(context: &mut RequestContext, event: ResponseEvent) {
    let mut due = Vec::new();
    context.response_listeners.retain(|entry| {
        if entry.event != event {
            return true;
        }
        let mut listener = entry.listener.clone();
        listener.json_arg |= event == ResponseEvent::Error;
        due.push(listener);
        !entry.once
    });
    if event == ResponseEvent::Close {
        due.append(&mut std::mem::take(&mut context.request_close_listeners));
        // Delivered first: `response.closed` reads true inside the `close` listeners.
        let mut marker = RequestListener::new(0);
        marker.mark_closed = context as *mut RequestContext as usize;
        due.insert(0, marker);
    }
    if !due.is_empty() {
        PENDING_RESPONSE_EVENTS.with(|queue| queue.borrow_mut().extend(due));
    }
}

/// `response.end()` happened: flags flip now, `finish` then `close` are delivered on a later turn.
fn mark_response_ended(context: &mut RequestContext) {
    context.response.headers_sent = 1;
    if context.response.writable_ended != 0 {
        return;
    }
    context.response.writable_ended = 1;
    context.response.writable_finished = 1;
    context.response.finished = 1;
    context.request.complete = 1;
    queue_response_event(context, ResponseEvent::Finish);
    queue_response_event(context, ResponseEvent::Close);
}

/// The connection went away before the response finished: `close` only, with `writableFinished` still false.
fn mark_response_aborted(context: &mut RequestContext) {
    if context.response.writable_ended != 0
        || context.response.writable_finished != 0
        || context.request.aborted != 0
    {
        return;
    }
    context.request.aborted = 1;
    let aborted = std::mem::take(&mut context.request_aborted_listeners);
    if !aborted.is_empty() {
        PENDING_RESPONSE_EVENTS.with(|queue| queue.borrow_mut().extend(aborted));
    }
    let errors = std::mem::take(&mut context.request_error_listeners);
    if !errors.is_empty() {
        PENDING_RESPONSE_EVENTS.with(|queue| queue.borrow_mut().extend(errors));
    }
    queue_response_event(context, ResponseEvent::Close);
}

/// Runs the queued listeners; returns whether any ran so the host drains microtasks.
fn deliver_pending_response_events() -> bool {
    let resumed = PENDING_BODY_DELIVERY.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    for context in &resumed {
        let complete = unsafe {
            let connection = (**context).connection;
            connection.is_null() || (*connection).body_complete
        };
        deliver_request_body_listeners(complete, *context);
    }
    let batch = PENDING_RESPONSE_EVENTS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    let ran = !batch.is_empty();
    // A request-side listener is declared `(chunk) => void` (dynamic `req.on('aborted' | 'close', ...)` thunks read it
    // and crash on a missing argument): every listener gets an empty chunk, like `end`; a zero-parameter one ignores it.
    let empty_chunk = native_bytes_from_slice(&[]);
    let message = c"aborted";
    let code = c"ECONNRESET";
    let empty = c"";
    let aborted_error = NativeServerError {
        message: message.as_ptr(),
        code: code.as_ptr(),
        syscall: empty.as_ptr(),
        address: empty.as_ptr(),
        port: 0.0,
    };
    for listener in batch {
        if listener.mark_closed != 0 {
            let context = unsafe { &mut *(listener.mark_closed as *mut RequestContext) };
            context.response.closed = 1;
            context.response.destroyed = 1;
            context.request.destroyed = 1;
            continue;
        }
        if listener.mark_error != 0 {
            emit_response_error(listener.mark_error as *mut RequestContext, listener.arg);
            continue;
        }
        let callback = listener.callback as *const c_void;
        if listener.error && listener.json {
            unsafe {
                type JsonCallback = unsafe extern "C" fn(*const c_void, *const crate::json::Value);
                let code = *(callback as *const *const c_void);
                let callback_fn: JsonCallback = std::mem::transmute(code);
                let error = crate::http_glue::receiver_json(
                    &[],
                    &[("message", "aborted"), ("code", "ECONNRESET")],
                );
                callback_fn(callback, error);
                thaw_runtime_callback_exception_check();
            }
            continue;
        }
        if listener.error {
            unsafe {
                type ErrorCallback = unsafe extern "C" fn(*const c_void, *const NativeServerError);
                let code = *(callback as *const *const c_void);
                let callback_fn: ErrorCallback = std::mem::transmute(code);
                callback_fn(callback, &aborted_error);
                thaw_runtime_callback_exception_check();
            }
            continue;
        }
        unsafe {
            let code = *(callback as *const *const c_void);
            if listener.json_arg {
                // `write`/`end` callbacks are typed `(error: Json) => void`: they get the error or `undefined`.
                type JsonCallback = unsafe extern "C" fn(*const c_void, *const crate::json::Value);
                let callback_fn: JsonCallback = std::mem::transmute(code);
                callback_fn(callback, listener.arg as *const crate::json::Value);
            } else {
                type Callback = unsafe extern "C" fn(*const c_void, *mut u8);
                let callback_fn: Callback = std::mem::transmute(code);
                callback_fn(callback, empty_chunk);
            }
            thaw_runtime_callback_exception_check();
        }
    }
    ran
}

/// Node: a `write`/`end` after `end()` emits `ERR_STREAM_WRITE_AFTER_END` on a later turn.
fn queue_write_after_end(context: &mut RequestContext) {
    let (error, frame) = crate::http_glue::coded_error_json(
        "Error",
        "ERR_STREAM_WRITE_AFTER_END",
        "write after end",
    );
    let mut marker = RequestListener::with_json_arg(0, error as usize, frame);
    marker.mark_error = context as *mut RequestContext as usize;
    PENDING_RESPONSE_EVENTS.with(|queue| queue.borrow_mut().push(marker));
}

fn emit_response_error(context: *mut RequestContext, error: usize) {
    let context = unsafe { &mut *context };
    let mut due = Vec::new();
    context.response_listeners.retain(|entry| {
        if entry.event != ResponseEvent::Error {
            return true;
        }
        due.push(entry.listener.clone());
        !entry.once
    });
    for listener in due {
        type Callback = unsafe extern "C" fn(*const c_void, *const c_void);
        let callback = listener.callback as *const c_void;
        unsafe {
            let code = *(callback as *const *const c_void);
            let callback_fn: Callback = std::mem::transmute(code);
            callback_fn(callback, error as *const c_void);
            thaw_runtime_callback_exception_check();
        }
    }
}

fn add_response_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
    once: bool,
) -> bool {
    if callback.is_null() {
        return false;
    }
    let context = unsafe { request_context(environment) };
    let Some(event) = response_event_named(&string_from_ptr(event)) else {
        // `pipe`/`unpipe`/... never fire on this buffered server response.
        return true;
    };
    // A listener added after the event already happened still runs once, like an already-ended stream's `close`.
    let late = match event {
        ResponseEvent::Close => {
            context.response.writable_ended != 0 && context.response_listeners.is_empty()
        }
        // `end()` queued `finish` but it has not been delivered yet (`closed` flips right after it).
        ResponseEvent::Finish => {
            context.response.writable_ended != 0 && context.response.closed == 0
        }
        _ => false,
    };
    let listener = RequestListener::new(callback as usize);
    if late {
        PENDING_RESPONSE_EVENTS.with(|queue| queue.borrow_mut().push(listener));
    } else {
        context.response_listeners.push(ResponseListener {
            event,
            listener,
            once,
        });
    }
    true
}

/// `response._send(data)`: Node's internal "head first, then these bytes unframed". Only the empty form, which
/// commits the head, is supported; other data returns false.
// ponytail: raw unframed writes need a path around the chunk framer; add it when a caller needs one.
unsafe extern "C" fn response_send(environment: *const c_void, chunk: *const c_char) -> bool {
    let empty = string_from_ptr(chunk).is_empty();
    if empty {
        response_flush_headers(environment);
    }
    empty
}

unsafe extern "C" fn response_on(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    add_response_listener(environment, event, callback, false);
    response_record(environment)
}

unsafe extern "C" fn response_once(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    add_response_listener(environment, event, callback, true);
    response_record(environment)
}

unsafe extern "C" fn response_prepend_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    prepend_response_listener(environment, event, callback, false)
}

unsafe extern "C" fn response_prepend_once_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> bool {
    prepend_response_listener(environment, event, callback, true)
}

fn prepend_response_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
    once: bool,
) -> bool {
    let before = unsafe { request_context(environment) }
        .response_listeners
        .len();
    if !add_response_listener(environment, event, callback, once) {
        return false;
    }
    let context = unsafe { request_context(environment) };
    if context.response_listeners.len() > before {
        let added = context
            .response_listeners
            .pop()
            .expect("listener just added");
        context.response_listeners.insert(0, added);
    }
    true
}

/// `response.emit(event)`: runs the matching listeners now (no arguments); true when there were any.
unsafe extern "C" fn response_emit(environment: *const c_void, event: *const c_char) -> bool {
    let context = request_context(environment);
    let Some(event) = response_event_named(&string_from_ptr(event)) else {
        return false;
    };
    let had = context
        .response_listeners
        .iter()
        .any(|entry| entry.event == event);
    queue_response_event(context, event);
    if had {
        deliver_pending_response_events();
    }
    had
}

unsafe extern "C" fn response_listener_count(
    environment: *const c_void,
    event: *const c_char,
) -> f64 {
    let context = request_context(environment);
    response_event_named(&string_from_ptr(event)).map_or(0.0, |event| {
        context
            .response_listeners
            .iter()
            .filter(|entry| entry.event == event)
            .count() as f64
    })
}

unsafe extern "C" fn response_remove_all_listeners(
    environment: *const c_void,
    event: *const c_char,
) -> bool {
    let context = request_context(environment);
    if let Some(event) = response_event_named(&string_from_ptr(event)) {
        context
            .response_listeners
            .retain(|entry| entry.event != event);
    }
    true
}

unsafe extern "C" fn response_event_names(environment: *const c_void) -> *const Value {
    let context = request_context(environment);
    let mut names: Vec<String> = Vec::new();
    for entry in &context.response_listeners {
        let name = match entry.event {
            ResponseEvent::Close => "close",
            ResponseEvent::Finish => "finish",
            ResponseEvent::Drain => "drain",
            ResponseEvent::Error => "error",
        };
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }
    crate::http_glue::string_array_json(&names)
}

unsafe extern "C" fn response_set_max_listeners(_environment: *const c_void, _count: f64) -> bool {
    true
}

unsafe extern "C" fn response_get_max_listeners(_environment: *const c_void) -> f64 {
    10.0
}

unsafe extern "C" fn response_off(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let context = request_context(environment);
    if let Some(event) = response_event_named(&string_from_ptr(event)) {
        context.response_listeners.retain(|entry| {
            !(entry.event == event && entry.listener.callback == callback as usize)
        });
    }
    response_record(environment)
}

/// `response.destroy()`: drops the connection without a response, `close` fires with `writableFinished` false.
unsafe extern "C" fn response_destroy(environment: *const c_void) -> *const c_void {
    let context = request_context(environment);
    context.response.destroyed = 1;
    mark_response_aborted(context);
    context.state.ended = true;
    if !context.connection.is_null() && !context.abandoned {
        mark_client_gone(&mut *context.connection);
    }
    response_record(environment)
}

unsafe extern "C" fn request_add_close_listener(
    context: &mut RequestContext,
    callback: *const c_void,
) {
    context
        .request_close_listeners
        .push(RequestListener::new(callback as usize));
}

unsafe extern "C" fn response_set_header(
    environment: *const c_void,
    name: *const c_char,
    value: *const Value,
) -> *const c_void {
    let context = request_context(environment);
    let name = string_from_ptr(name);
    if !crate::coded_error::is_http_token(&name) {
        crate::coded_error::invalid_http_token("Header name", &name);
        return response_record(environment);
    }
    let values = crate::http_glue::header_values_of(value);
    if values.is_empty() {
        crate::coded_error::invalid_header_value(&name, "undefined");
        return response_record(environment);
    }
    if values
        .iter()
        .any(|value| crate::coded_error::has_invalid_header_char(value))
    {
        crate::coded_error::invalid_header_content(&name);
        return response_record(environment);
    }
    if context.response.headers_sent != 0 || context.headers_sent || context.state.ended {
        crate::coded_error::headers_sent("set");
        return response_record(environment);
    }
    let lower = name.to_ascii_lowercase();
    context
        .numeric_headers
        .retain(|existing| *existing != lower);
    if crate::http_glue::header_is_number(value) {
        context.numeric_headers.push(lower);
    }
    set_response_header(context, name, values);
    response_record(environment)
}

fn set_response_header(context: &mut RequestContext, name: String, values: Vec<String>) {
    context
        .state
        .headers
        .retain(|(existing, _)| !existing.eq_ignore_ascii_case(&name));
    for value in values {
        context.state.headers.push((name.clone(), value));
    }
}

fn response_header_values(context: &RequestContext, name: &str) -> Vec<String> {
    context
        .state
        .headers
        .iter()
        .filter(|(existing, _)| existing.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.clone())
        .collect()
}

unsafe extern "C" fn response_get_header(
    environment: *const c_void,
    name: *const c_char,
) -> *const Value {
    let context = request_context(environment);
    let name = string_from_ptr(name);
    let numeric = context.numeric_headers.contains(&name.to_ascii_lowercase());
    crate::http_glue::header_values_json(&response_header_values(context, &name), numeric)
}

fn response_header_groups(context: &RequestContext) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in &context.state.headers {
        let lower = name.to_ascii_lowercase();
        match groups.iter_mut().find(|(key, _)| *key == lower) {
            Some((_, values)) => values.push(value.clone()),
            None => groups.push((lower, vec![value.clone()])),
        }
    }
    groups
}

unsafe extern "C" fn response_get_headers(environment: *const c_void) -> *const Value {
    let context = request_context(environment);
    crate::http_glue::response_headers_json(
        &response_header_groups(context),
        &context.numeric_headers,
    )
}

unsafe extern "C" fn response_get_header_names(environment: *const c_void) -> *const Value {
    let context = request_context(environment);
    let names: Vec<String> = response_header_groups(context)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    crate::http_glue::string_array_json(&names)
}

unsafe extern "C" fn response_has_header(environment: *const c_void, name: *const c_char) -> bool {
    let context = request_context(environment);
    !response_header_values(context, &string_from_ptr(name)).is_empty()
}

unsafe extern "C" fn response_remove_header(
    environment: *const c_void,
    name: *const c_char,
) -> bool {
    let context = request_context(environment);
    if context.response.headers_sent != 0 || context.headers_sent || context.state.ended {
        crate::coded_error::headers_sent("remove");
        return false;
    }
    let name = string_from_ptr(name);
    context
        .state
        .headers
        .retain(|(existing, _)| !existing.eq_ignore_ascii_case(&name));
    true
}

/// `response.writeHead(statusCode[, statusMessage][, headers])` (the lowering passes all three, `""`/undefined when absent).
unsafe extern "C" fn response_write_head(
    environment: *const c_void,
    status: f64,
    message: *const c_char,
    headers: *const Value,
) -> bool {
    unsafe { write_head_checked(environment, status, message, headers, true) }
}

/// `strict`: an odd-length header array raises `ERR_INVALID_ARG_VALUE`. The dynamic (`any`/Json receiver) entry is
/// not strict: an error raised from native code reaches a Json-typed `catch` without its `code`.
// ponytail: make the coded error survive the Json copy of the error frame, then drop `strict`.
unsafe fn write_head_checked(
    environment: *const c_void,
    status: f64,
    message: *const c_char,
    headers: *const Value,
    strict: bool,
) -> bool {
    let context = request_context(environment);
    if context.response.headers_sent != 0 || context.headers_sent || context.state.ended {
        crate::coded_error::headers_sent("write");
        return false;
    }
    // Node: `statusCode | 0` must be a three digit code.
    let code = if status.is_finite() {
        status.trunc()
    } else {
        0.0
    };
    if !(100.0..=999.0).contains(&code) {
        let shown = match status {
            s if s.is_nan() => "NaN".to_string(),
            s if s.is_infinite() => format!("{}Infinity", if s < 0.0 { "-" } else { "" }),
            s => s.to_string(),
        };
        crate::coded_error::throw_coded_error(
            "RangeError",
            "ERR_HTTP_INVALID_STATUS_CODE",
            &format!("Invalid status code: {shown}"),
        );
        return false;
    }
    if let Some(shown) = crate::http_glue::odd_header_array(headers).filter(|_| strict) {
        crate::coded_error::throw_coded_error(
            "TypeError",
            "ERR_INVALID_ARG_VALUE",
            &format!("The argument 'headers' is invalid. Received {shown}"),
        );
        return false;
    }
    // Node validates the whole head before it commits any of it: a bad status message, header or trailer leaves
    // the response as it was, so the handler can fix it and carry on.
    let shown_message = if !message.is_null() && *message != 0 {
        Some(string_from_ptr(message))
    } else if !context.response.status_message.is_null() {
        Some(
            std::ffi::CStr::from_ptr(context.response.status_message)
                .to_string_lossy()
                .into_owned(),
        )
    } else {
        None
    };
    if shown_message
        .as_deref()
        .is_some_and(crate::coded_error::has_invalid_header_char)
    {
        crate::coded_error::invalid_status_message();
        return false;
    }
    let entries = crate::http_glue::header_entries_of(headers);
    for (name, values) in &entries {
        if !crate::coded_error::is_http_token(name) {
            crate::coded_error::invalid_http_token("Header name", name);
            return false;
        }
        if values
            .iter()
            .any(|value| crate::coded_error::has_invalid_header_char(value))
        {
            crate::coded_error::invalid_header_content(name);
            return false;
        }
    }
    let has_header = |wanted: &str| {
        entries
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(wanted))
            || context
                .state
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(wanted))
    };
    if has_header("trailer") && has_header("content-length") && !has_header("transfer-encoding") {
        crate::coded_error::trailer_invalid();
        return false;
    }
    context.response.status_code = status;
    if !message.is_null() && *message != 0 {
        context._status_message = std::ffi::CStr::from_ptr(message).to_owned();
        context.response.status_message = context._status_message.as_ptr();
    } else if context.response.status_message.is_null() && status_reason(status as u16) == "unknown"
    {
        // Node: a status code without a standard reason phrase reads back as `res.statusMessage === 'unknown'`.
        context._status_message = CString::new("unknown").unwrap_or_default();
        context.response.status_message = context._status_message.as_ptr();
    }
    for (name, values) in entries {
        set_response_header(context, name, values);
    }
    context.response.headers_sent = 1;
    frame_as_stream_unless_sized(context);
    true
}

/// `response.writeHead(status[, message][, headers])` as a dynamically typed value sees it: the second argument is
/// the status message only when it is a string, otherwise it is the headers.
unsafe extern "C" fn response_write_head_dynamic(
    environment: *const c_void,
    status: f64,
    first: *const Value,
    second: *const Value,
) -> bool {
    if !first.is_null()
        && CStr::from_ptr(crate::json::thaw_json_typeof(first)).to_bytes() == b"string"
    {
        let message = crate::json::thaw_json_as_string(first as *mut Value);
        return unsafe { write_head_checked(environment, status, message, second, false) };
    }
    // `writeHead(status, undefined, headers)`: an absent message leaves the headers in the third position.
    let first_absent = first.is_null() || crate::http_glue::is_absent_header_argument(first);
    if first_absent && !second.is_null() {
        return unsafe { write_head_checked(environment, status, std::ptr::null(), second, false) };
    }
    unsafe { write_head_checked(environment, status, std::ptr::null(), first, false) }
}

/// Node has already committed the head once `writeHead`/`flushHeaders` ran: without a `Content-Length`
/// the body that follows is chunked, not length-framed.
fn frame_as_stream_unless_sized(context: &mut RequestContext) {
    if !context
        .state
        .headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-length"))
    {
        context.state.wrote = true;
    }
}

/// Writes a 1xx head on the connection right away, ahead of whatever final response follows; bytes the socket
/// cannot take yet wait in `informational` and go out first with the next write.
fn send_informational(context: &mut RequestContext, head: Vec<u8>) {
    if context.connection.is_null()
        || context.abandoned
        || context.headers_sent
        || context.response.headers_sent != 0
    {
        return;
    }
    let connection = unsafe { &mut *context.connection };
    connection.informational.extend(head);
    if connection.response.is_empty() {
        if let Some(stream) = connection.stream.as_mut() {
            while !connection.informational.is_empty() {
                match stream.write(&connection.informational) {
                    Ok(0) | Err(_) => break,
                    Ok(length) => {
                        connection.informational.drain(..length);
                    }
                }
            }
        }
    }
}

/// `response.writeEarlyHints({ link, ... })`: a `103 Early Hints` head; nothing is sent without a `link`.
unsafe extern "C" fn response_write_early_hints(
    environment: *const c_void,
    hints: *const Value,
) -> bool {
    let context = request_context(environment);
    // Node: `validateObject(hints)`, then every `link` must be `</url>; param...` (a string or an array of them).
    if let Some(received) = crate::http_glue::non_object_received(hints) {
        crate::coded_error::invalid_arg_type("hints", "of type object", &received);
        return false;
    }
    let entries = crate::http_glue::header_entries_of(hints);
    let link: Vec<String> = entries
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("link"))
        .flat_map(|(_, values)| values.clone())
        .collect();
    if let Some(bad) = link
        .iter()
        .find(|value| !crate::coded_error::is_link_header_value(value))
    {
        crate::coded_error::invalid_arg_value(
            "hints",
            "must be an array or string of format \"</styles.css>; rel=preload; as=style\"",
            &format!("'{bad}'"),
        );
        return false;
    }
    if link.is_empty() {
        return true;
    }
    let mut head = format!("HTTP/1.1 103 Early Hints\r\nLink: {}\r\n", link.join(", "));
    for (name, values) in &entries {
        if !name.eq_ignore_ascii_case("link") {
            for value in values {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
        }
    }
    head.push_str("\r\n");
    send_informational(context, head.into_bytes());
    true
}

unsafe extern "C" fn response_write_continue(environment: *const c_void) -> bool {
    send_informational(
        request_context(environment),
        b"HTTP/1.1 100 Continue\r\n\r\n".to_vec(),
    );
    true
}

unsafe extern "C" fn response_write_processing(environment: *const c_void) -> bool {
    send_informational(
        request_context(environment),
        b"HTTP/1.1 102 Processing\r\n\r\n".to_vec(),
    );
    true
}

/// `response.flushHeaders()`: the head goes out now (chunked) instead of with the first body bytes.
unsafe extern "C" fn response_flush_headers(environment: *const c_void) -> bool {
    let context = request_context(environment);
    context.response.headers_sent = 1;
    frame_as_stream_unless_sized(context);
    context.flush_requested = !context_is_bodyless(context);
    if stream_should_engage(context) && !context.headers_sent && !context.state.ended {
        stream_write(context, &[]);
    }
    true
}

unsafe extern "C" fn response_write(environment: *const c_void, chunk: *const c_char) -> bool {
    let context = request_context(environment);
    // Node: a write after `end()` is `ERR_STREAM_WRITE_AFTER_END`; the connection may already serve another request.
    if context.state.ended {
        queue_write_after_end(context);
        return false;
    }
    if context.abandoned || reject_bodyless_write(context) {
        return false;
    }
    let bytes = string_from_ptr(chunk).into_bytes();
    if strict_length_violation(context, bytes.len() as u64, false) {
        return false;
    }
    let length = bytes.len();
    context.response.headers_sent = 1;
    if stream_should_engage(context) {
        stream_write(context, &bytes);
    } else {
        // Still in the handler's synchronous burst (or a one-shot helper
        // with no event loop): buffer, and let the `Content-Length` path
        // send the whole thing -- nothing has observed a partial
        // response, so only the headers differ: `finish_response` frames it chunked.
        context.state.wrote = true;
        if !context_is_bodyless(context) {
            context.state.push_body(bytes);
        }
    }
    accept_more(context, length)
}

unsafe extern "C" fn response_end_encoded(
    environment: *const c_void,
    content: *const c_char,
    encoding: *const c_char,
) -> bool {
    let content = string_from_ptr(content);
    let context = request_context(environment);
    if string_from_ptr(encoding) != "hex" {
        stream_or_buffer_end(context, content.into_bytes());
        return true;
    }
    if !content.len().is_multiple_of(2) {
        return false;
    }
    let decoded = (0..content.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&content[index..index + 2], 16))
        .collect::<Result<Vec<_>, _>>();
    let Ok(decoded) = decoded else {
        return false;
    };
    stream_or_buffer_end(context, decoded);
    true
}

/// `response.write(chunk, callback)`: the callback is queued like a listener, so it runs on a later turn.
unsafe extern "C" fn response_write_with_callback(
    environment: *const c_void,
    chunk: *const c_char,
    callback: *const c_void,
) -> bool {
    let context = request_context(environment);
    let refused = context.state.ended || context.abandoned;
    let written = response_write(environment, chunk);
    if !callback.is_null() {
        // Node: a write after `end()` hands its callback an `ERR_STREAM_WRITE_AFTER_END` error.
        let (error, root) = if refused {
            let (json, frame) = crate::http_glue::coded_error_json(
                "Error",
                "ERR_STREAM_WRITE_AFTER_END",
                "write after end",
            );
            (json as usize, frame)
        } else {
            (0, 0)
        };
        PENDING_RESPONSE_EVENTS.with(|queue| {
            queue.borrow_mut().push(RequestListener::with_json_arg(
                callback as usize,
                error,
                root,
            ))
        });
    }
    written
}

/// `response.end(chunk, callback)`: the callback is a once `finish` listener, as in Node.
unsafe extern "C" fn response_end_with_callback(
    environment: *const c_void,
    chunk: *const c_char,
    callback: *const c_void,
) -> bool {
    if !callback.is_null() {
        let context = request_context(environment);
        // Node: on an ended response a bare callback is told so at once; a further chunk is a write after end.
        if context.state.ended {
            let after_end = !string_from_ptr(chunk).is_empty();
            let (code, message) = if after_end {
                ("ERR_STREAM_WRITE_AFTER_END", "write after end")
            } else {
                (
                    "ERR_STREAM_ALREADY_FINISHED",
                    "Cannot call end after a stream was finished",
                )
            };
            let (error, frame) = crate::http_glue::coded_error_json("Error", code, message);
            if after_end {
                PENDING_RESPONSE_EVENTS.with(|queue| {
                    queue.borrow_mut().push(RequestListener::with_json_arg(
                        callback as usize,
                        error as usize,
                        frame,
                    ))
                });
                // Node emits `error` as well, after the callback.
                queue_write_after_end(context);
            } else {
                type Callback = unsafe extern "C" fn(*const c_void, *const c_void);
                let code = *(callback as *const *const c_void);
                let callback_fn: Callback = std::mem::transmute(code);
                let _roots = [frame, error as usize].map(thaw_arena::ArenaRoot::new);
                callback_fn(callback, error.cast_const().cast());
                thaw_runtime_callback_exception_check();
            }
            return true;
        }
        context.response_listeners.push(ResponseListener {
            event: ResponseEvent::Finish,
            listener: RequestListener::with_json_arg(callback as usize, 0, 0),
            once: true,
        });
    }
    response_end(environment, chunk)
}

unsafe extern "C" fn response_end(environment: *const c_void, chunk: *const c_char) -> bool {
    let context = request_context(environment);
    stream_or_buffer_end(context, string_from_ptr(chunk).into_bytes());
    true
}

/// Node's default `writableHighWaterMark` (22.x).
const HIGH_WATER_MARK: usize = 64 * 1024;

/// What `write` returns after accepting `length` payload bytes. Node corks the socket for the turn, so the bytes of
/// one turn add up even though they are already on the wire here; `false` owes a later `drain`.
// ponytail: head and chunk framing are estimated, so the flip point can differ from Node by a few hundred bytes.
fn accept_more(context: &mut RequestContext, length: usize) -> bool {
    if context.unflushed == 0 {
        context.unflushed = 150;
    }
    context.unflushed += length + 8;
    let queued = unsafe { context.connection.as_ref() }.map_or(0, |connection| {
        connection.response.len() - connection.written
    });
    if context.unflushed.max(queued) < HIGH_WATER_MARK {
        return true;
    }
    context.need_drain = true;
    false
}

/// Whether a `response.write(...)` on `context` should stream directly
/// onto the socket rather than buffer. Only once the handler has
/// suspended at least once (`resumable`) and this context owns a real
/// connection: before that the whole response is still gathered and sent
/// with a `Content-Length`, which no client can distinguish from a
/// stream since the handler hasn't yielded.
fn stream_should_engage(context: &RequestContext) -> bool {
    context.resumable && !context.connection.is_null() && !context_is_bodyless(context)
}

/// The caller's `statusMessage`, if any.
fn reason_of(context: &RequestContext) -> Option<String> {
    let message = context.response.status_message;
    if message.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// `response.strictContentLength = true`: with a `Content-Length` header set, a `write` that would pass it and an
/// `end` that does not land exactly on it throw `ERR_HTTP_CONTENT_LENGTH_MISMATCH`, leaving the response untouched.
/// Otherwise the chunk is counted. Returns whether it raised.
fn strict_length_violation(context: &mut RequestContext, chunk_len: u64, ending: bool) -> bool {
    if context.response.strict_content_length == 0 {
        return false;
    }
    let Some(declared) = context
        .state
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<u64>().ok())
    else {
        return false;
    };
    let total = context.bytes_written + chunk_len;
    if (ending && total != declared) || total > declared {
        crate::coded_error::throw_coded_error(
            "Error",
            "ERR_HTTP_CONTENT_LENGTH_MISMATCH",
            &format!(
                "Response body's content-length of {total} byte(s) does not match the content-length of {declared} byte(s) set in header"
            ),
        );
        return true;
    }
    context.bytes_written = total;
    false
}

/// `createServer({ rejectNonStandardBodyWrites: true })`: writing a body to a HEAD/204/304/1xx response throws
/// `ERR_HTTP_BODY_NOT_ALLOWED` instead of being ignored. Returns whether it raised.
fn reject_bodyless_write(context: &RequestContext) -> bool {
    if context.connection.is_null() || !context_is_bodyless(context) {
        return false;
    }
    let server = unsafe { (*context.connection).server } as usize;
    if server == 0 || !server_flag_option(server, "rejectNonStandardBodyWrites") {
        return false;
    }
    crate::coded_error::throw_coded_error(
        "Error",
        "ERR_HTTP_BODY_NOT_ALLOWED",
        "Adding content for this request method or response status is not allowed.",
    );
    true
}

fn context_is_bodyless(context: &RequestContext) -> bool {
    response_is_bodyless(
        &context._method.to_string_lossy(),
        normalize_status(context.response.status_code),
    )
}

/// Builds the bytes for one streamed `write`: the chunked response head
/// the first time (plus any bytes the handler buffered before it first
/// suspended, as the leading chunk), then `payload` as its own chunk.
fn stream_head_and_chunk(context: &mut RequestContext, payload: &[u8]) -> Vec<u8> {
    let mut outbound = Vec::new();
    let http10 = unsafe { (*context.connection).http10 };
    let raw = unframed_body(http10, &context.state.headers);
    // HTTP/1.0 has no chunked encoding: the body is written raw and ends when the connection closes.
    let frame = |bytes: &[u8]| {
        if raw {
            bytes.to_vec()
        } else {
            frame_chunk(bytes)
        }
    };
    if !context.headers_sent {
        context.headers_sent = true;
        if http10 {
            http10_keep_alive(unsafe { &mut *context.connection }, &context.state.headers);
        }
        let keep_alive = unsafe { (*context.connection).keep_alive };
        note_keep_alive_seconds(unsafe { &*context.connection });
        note_send_date(context);
        outbound.extend(render_streaming_head(
            normalize_status(context.response.status_code),
            reason_of(context).as_deref(),
            &context.state.headers,
            keep_alive,
            raw,
        ));
        let pending = std::mem::take(&mut context.state.body);
        if !pending.is_empty() {
            outbound.extend(frame(&pending));
        }
    }
    if !payload.is_empty() {
        outbound.extend(frame(payload));
    }
    outbound
}

fn stream_write(context: &mut RequestContext, payload: &[u8]) {
    if bail_if_client_gone(context) {
        return;
    }
    let outbound = stream_head_and_chunk(context, payload);
    let connection = unsafe { &mut *context.connection };
    connection.streaming = true;
    connection.awaiting_handler = false;
    queue_and_flush(connection, outbound);
}

/// `response.end(tail)`. If the response is already streaming (a
/// `write` happened), or a `write` happened before the handler suspended
/// and it's now ending without another `write`, finish it as a stream:
/// final chunk (if any) then the terminating `0\r\n\r\n`. Otherwise the
/// whole body is in hand and goes out buffered with a `Content-Length`
/// (`finish_response` handles the synchronous vs parked-async split).
fn stream_or_buffer_end(context: &mut RequestContext, tail: Vec<u8>) {
    if context.state.ended {
        if !tail.is_empty() {
            queue_write_after_end(context);
        }
        return;
    }
    if strict_length_violation(context, tail.len() as u64, true) || bail_if_client_gone(context) {
        return;
    }
    mark_response_ended(context);
    let force_stream = stream_should_engage(context) && !context.state.body.is_empty();
    if !context.headers_sent && !force_stream {
        context.state.push_body(tail);
        finish_response(context);
        return;
    }
    let mut outbound = stream_head_and_chunk(context, &tail);
    if !unframed_body(
        unsafe { (*context.connection).http10 },
        &context.state.headers,
    ) {
        outbound.extend_from_slice(CHUNKED_TERMINATOR);
    }
    context.state.ended = true;
    let connection = unsafe { &mut *context.connection };
    connection.streaming = true;
    connection.awaiting_handler = false;
    connection.response_ended = true;
    queue_and_flush(connection, outbound);
}

fn queue_and_flush(connection: &mut ConnectionState, mut bytes: Vec<u8>) {
    connection.response.append(&mut bytes);
    write_response(connection);
}

/// Parks a suspended `async` handler's context on the connection. If the
/// handler already wrote bytes before suspending, the chunked stream
/// begins with them now: Node flushes an early `response.write(...)`
/// immediately, so holding those bytes until the handler resumes would
/// add its whole `await` to the client's wait for the first byte.
/// Returns whether there is now output for `write_response` to flush.
fn park_pending_context(
    connection: &mut ConnectionState,
    context: *mut RequestContext,
    keep_alive: bool,
) -> bool {
    connection.response_ctx = context;
    let context = unsafe { &mut *context };
    if context.state.body.is_empty() && !context.flush_requested {
        connection.awaiting_handler = true;
        return false;
    }
    context.headers_sent = true;
    connection.streaming = true;
    if connection.http10 {
        http10_keep_alive(connection, &context.state.headers);
    }
    note_keep_alive_seconds(connection);
    note_send_date(context);
    let mut head = render_streaming_head(
        normalize_status(context.response.status_code),
        reason_of(context).as_deref(),
        &context.state.headers,
        if connection.http10 {
            connection.keep_alive
        } else {
            keep_alive
        },
        unframed_body(connection.http10, &context.state.headers),
    );
    let body = std::mem::take(&mut context.state.body);
    // An empty chunk would be the terminator.
    if unframed_body(connection.http10, &context.state.headers) || body.is_empty() {
        head.extend(body);
    } else {
        head.extend(frame_chunk(&body));
    }
    connection.response = head;
    connection.written = 0;
    true
}

/// Marks the response complete. On the synchronous path this just flips
/// `ended` and returns -- `run_server_callback` is still on the stack
/// (and still holds the caller's `&mut ConnectionState`) and renders the
/// response itself once the handler returns. On the async path the
/// handler has already suspended and returned, the connection is parked
/// (`awaiting_handler`), and this call -- reached from inside the
/// handler's resumed continuation -- is the signal to render and hand
/// the response to the event loop.
fn finish_response(context: &mut RequestContext) {
    if context.state.ended {
        return;
    }
    context.state.ended = true;
    if !context.resumable || context.connection.is_null() {
        return;
    }
    if bail_if_client_gone(context) {
        return;
    }
    let connection = unsafe { &mut *context.connection };
    connection.awaiting_handler = false;
    let headers = std::mem::take(&mut context.state.headers);
    let bodyless = context_is_bodyless(context);
    let auto_chunked = !bodyless
        && context.state.wrote
        && !headers.iter().any(|(name, _)| {
            is_transfer_encoding(name) || name.eq_ignore_ascii_case("Content-Length")
        });
    let spec = ResponseSpec {
        status: normalize_status(context.response.status_code),
        headers,
        body: std::mem::take(&mut context.state.body),
        bodyless,
        auto_chunked,
        chunk_ends: std::mem::take(&mut context.state.chunk_ends),
        reason: reason_of(context),
    };
    http10_keep_alive(connection, &spec.headers);
    note_keep_alive_seconds(connection);
    note_send_date(context);
    close_bodyless_chunked(connection, &spec);
    connection.response = render_response_for(spec, connection.keep_alive, connection.http10);
    // Deliberately does not write here: this runs inside the async
    // handler's resume, and any handler code after `response.end(...)`
    // still expects a live `ServerResponse`. Re-arming for writability
    // instead defers `write_response` (which may free the whole
    // connection, `RequestContext` included) to the next event-loop
    // turn, once that continuation has fully unwound.
    rewatch_connection(connection, THAW_FD_WRITABLE);
}

fn normalize_status(status_code: f64) -> u16 {
    if status_code.is_finite() && (100.0..=999.0).contains(&status_code) {
        status_code as u16
    } else {
        500
    }
}

/// EOF closes only the peer's sending half; response writes remain valid once a response has started.
fn client_hung_up(connection: &mut ConnectionState) -> bool {
    if connection.peer_read_closed {
        return false;
    }
    let mut probe = [0_u8; 1];
    match &connection.stream {
        Some(stream) => match stream.peek(&mut probe) {
            // Node (httpAllowHalfOpen=false) aborts a request whose client hung up before any
            // response started and releases the socket; a response already streaming may still be
            // read by a half-closed peer, so that case is preserved.
            Ok(0) => {
                connection.peer_read_closed = true;
                // Node (httpAllowHalfOpen=false) emits the request's `aborted`/`close` and the response's
                // `close` on the client's FIN even while a response is streaming, then ends the socket.
                if connection.streaming
                    && !connection.response_ended
                    && !connection.response_ctx.is_null()
                {
                    mark_response_aborted(unsafe { &mut *connection.response_ctx });
                }
                connection.awaiting_handler || (connection.streaming && !connection.response_ended)
            }
            Ok(_) => false,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                false
            }
            Err(error) => {
                if error.kind() == std::io::ErrorKind::ConnectionReset
                    && !connection.events.listeners.is_empty()
                {
                    let (json, frame) = crate::http_glue::coded_error_json(
                        "Error",
                        "ECONNRESET",
                        "read ECONNRESET",
                    );
                    queue_socket_event(connection, "error", Some((json as usize, frame)));
                }
                true
            }
        },
        None => true,
    }
}

/// The client vanished mid-response: close the socket (releasing its
/// descriptor) and stop watching it now. If an in-flight handler is
/// parked (a suspended `async` handler, or a streaming response between
/// chunks) it won't return to `res.*` for who knows how long, so tear
/// the connection down straight away too -- `finish_connection` frees
/// the `ConnectionState` (and any large buffered request body it holds)
/// and husk-defers the `RequestContext` the parked handler still
/// references; that handler's eventual `res.*` calls then no-op via
/// `abandoned`. A synchronous handler is still on the stack and about to
/// hit `bail_if_client_gone` itself, so its box is left for that.
fn mark_client_gone(connection: &mut ConnectionState) {
    connection.client_gone = true;
    if let Some(stream) = connection.stream.take() {
        let _ = stream.shutdown(Shutdown::Both);
        // `stream` drops here -- the fd is closed straight away rather
        // than lingering until the handler completes.
    }
    if connection.watcher != 0 {
        unsafe { thaw_runtime_unwatch_fd(connection.watcher) };
        connection.watcher = 0;
    }
    if connection.awaiting_handler || (connection.streaming && !connection.response_ended) {
        finish_connection(connection);
    }
}

/// Called from the response-side closures. Returns `true` -- meaning the
/// caller should stop and not touch `context` further -- when the
/// response can't be delivered: either the connection was already torn
/// down (this is a husk, `context.connection == null`), or the client
/// has hung up, in which case the connection is finished now (which also
/// defers this `RequestContext`'s free) rather than rendering / streaming
/// a response nobody will read.
fn bail_if_client_gone(context: &mut RequestContext) -> bool {
    if context.abandoned {
        return true;
    }
    if context.connection.is_null() {
        // A one-shot helper with no event loop: not abandoned, just no
        // connection to stream onto -- let the buffered path handle it.
        return false;
    }
    let connection = unsafe { &mut *context.connection };
    if connection.client_gone {
        finish_connection(connection);
        return true;
    }
    false
}

/// One-request native slice of Node's `createServer` callback shape.
#[no_mangle]
pub extern "C" fn __thaw_createServerOnce(port: f64, callback: *const c_void) -> *const c_char {
    if callback.is_null() {
        return CString::default().into_raw();
    }
    CString::new(run_server(port, callback))
        .unwrap_or_default()
        .into_raw()
}

fn run_server(port: f64, callback: *const c_void) -> String {
    serve_once(port, |method, target| {
        invoke_server_callback(callback, method, target)
    })
    .unwrap_or_default()
}

/// Result of running the user's `createServer` handler for one request.
enum CallbackOutcome {
    /// The handler called `response.end(...)` (or there is no event loop
    /// to wait on): the finished response.
    Ready(ResponseSpec),
    /// An `async` handler suspended before finishing. The boxed context's
    /// ownership transfers to the caller, which parks it on the
    /// connection; `finish_response` completes it on a later turn.
    Pending(*mut RequestContext),
}

/// The server is done with a request, but the program may still hold its `req`/`res` (`res.end()` returns it, a
/// closure or timer captures it) and `write`/`end` are no-ops by then. With arena reclamation on, the collector
/// frees the record once nothing points into it.
// ponytail: without reclamation (no event-loop resets) a bounded ring; a `res` kept past 256 later requests dangles.
fn retire_finished_context(mut context: Box<RequestContext>) {
    context.connection = std::ptr::null_mut();
    context.abandoned = true;
    if thaw_arena::reclaim_armed() {
        // Listener roots would pin closures that capture this very `req`/`res`; none can be called any more.
        context.request_data_listeners = Vec::new();
        context.request_end_listeners = Vec::new();
        context.request_error_listeners = Vec::new();
        context.request_once_callbacks = Vec::new();
        context.response_listeners = Vec::new();
        context.request_close_listeners = Vec::new();
        context.request_aborted_listeners = Vec::new();
        thaw_arena::note_external_bytes(std::mem::size_of::<RequestContext>());
        // `req.socket` can be held on its own.
        if let Some(socket) = context.socket_object.take() {
            retire_socket_object(Box::into_raw(socket));
        }
        thaw_arena::retire_external_allocation(Box::into_raw(context) as usize, |base| {
            drop(unsafe { Box::from_raw(base as *mut RequestContext) })
        });
        return;
    }
    thread_local! {
        static RECENT: RefCell<std::collections::VecDeque<Box<RequestContext>>> = const { RefCell::new(std::collections::VecDeque::new()) };
    }
    RECENT.with(|recent| {
        let mut recent = recent.borrow_mut();
        recent.push_back(context);
        if recent.len() > 256 {
            recent.pop_front();
        }
    });
}

fn run_server_callback(
    callback: *const c_void,
    method: &str,
    target: &str,
    body: &[u8],
    headers: &[(String, String)],
    connection: *mut ConnectionState,
    extra_listeners: &[usize],
) -> CallbackOutcome {
    let mut context = RequestContext::new(method, target, body, headers, connection);
    // Buffer whatever body bytes the very first read already turned up
    // *before* the handler's first line of code -- a handler that calls
    // `bodyBytes()`/`body()`/`bodyHex()` synchronously, with no
    // `on(...)` registration at all, must see them immediately (matching
    // the pre-streaming behavior for the overwhelmingly common "whole
    // small body arrived in the same read as the head" case). No
    // listener can be registered yet at this point, so nothing is
    // delivered to `on(...)` here -- see the call after the handler runs
    // for that.
    if !connection.is_null() {
        let connection = unsafe { &mut *connection };
        sync_request_body_buffer(connection, Some(&mut context));
        refresh_body_deadline(connection);
    }
    unsafe {
        // The ambient `.d.ts` declares this callback `=> void`, so thaw
        // emits a void-returning native function for a plain handler --
        // transmuting the code pointer through a `-> bool` signature (as
        // this once did) is a real ABI mismatch that crashed on the
        // first real request. An `async` handler's value is accepted
        // against that same `=> void` slot (a void-returning callback
        // position admits any return type, matching TypeScript) and
        // genuinely returns a promise handle -- harmlessly ignored: a
        // lone pointer-sized return left unread in a register is fine
        // under the C ABI.
        type Callback =
            unsafe extern "C" fn(*const c_void, *const IncomingMessage, *mut ServerResponse);
        let request_ptr: *const IncomingMessage = &context.request;
        let response_ptr: *mut ServerResponse = &mut context.response;
        let code = *(callback as *const *const c_void);
        let callback_fn: Callback = std::mem::transmute(code);
        callback_fn(callback, request_ptr, response_ptr);
        thaw_runtime_callback_exception_check();
        for extra in extra_listeners {
            let extra = *extra as *const c_void;
            let code = *(extra as *const *const c_void);
            let extra_fn: Callback = std::mem::transmute(code);
            extra_fn(extra, request_ptr, response_ptr);
            thaw_runtime_callback_exception_check();
        }
    }
    // Deliver whatever's now buffered (from just above, since nothing
    // else could have read more off the socket in between) to any
    // `request.on("data"/"end", ...)` listener the handler registered
    // synchronously. An `end` listener that finishes the response
    // (`res.end(...)` from inside it) is the whole point, so this runs
    // before the `ended` check below. For a real connection this may
    // only be a *partial* delivery (more bytes can still arrive later,
    // fed by `connection_ready`); the one-shot helpers have no
    // connection and no body, so they just fire `end`.
    HANDLER_ENDED_SYNC.with(|flag| flag.set(context.state.ended));
    if !context.abandoned {
        if connection.is_null() {
            deliver_request_body_events(&mut context);
        } else {
            deliver_request_body_listeners(unsafe { (*connection).body_complete }, &mut *context);
        }
    }
    if context.state.ended || connection.is_null() {
        let headers = std::mem::take(&mut context.state.headers);
        let bodyless = context_is_bodyless(&context);
        let auto_chunked = !bodyless
            && context.state.wrote
            && !connection.is_null()
            && !headers.iter().any(|(name, _)| {
                is_transfer_encoding(name) || name.eq_ignore_ascii_case("Content-Length")
            });
        // `finish`/`close` listeners read `res.*` through the context pointer: run them while it is alive.
        deliver_pending_response_events();
        let spec = ResponseSpec {
            status: normalize_status(context.response.status_code),
            headers,
            body: std::mem::take(&mut context.state.body),
            bodyless,
            auto_chunked,
            chunk_ends: std::mem::take(&mut context.state.chunk_ends),
            reason: reason_of(&context),
        };
        note_send_date(&context);
        retire_finished_context(context);
        CallbackOutcome::Ready(spec)
    } else {
        context.resumable = true;
        CallbackOutcome::Pending(Box::into_raw(context))
    }
}

/// Synchronous entry point for the one-shot helpers, which have no event
/// loop and so can only ever see a `Ready` outcome. They don't parse a
/// request body, so it's always empty here.
fn invoke_server_callback(callback: *const c_void, method: &str, target: &str) -> ResponseSpec {
    match run_server_callback(
        callback,
        method,
        target,
        &[],
        &[],
        std::ptr::null_mut(),
        &[],
    ) {
        CallbackOutcome::Ready(spec) => spec,
        CallbackOutcome::Pending(context) => {
            deliver_pending_response_events();
            let context = unsafe { Box::from_raw(context) };
            ResponseSpec {
                status: normalize_status(context.response.status_code),
                headers: context.state.headers.clone(),
                body: context.state.body.clone(),
                bodyless: context_is_bodyless(&context),
                auto_chunked: false,
                chunk_ends: context.state.chunk_ends.clone(),
                reason: reason_of(&context),
            }
        }
    }
}

fn run_server_many(port: f64, state: &ServerState, count: usize) -> String {
    if !port.is_finite() || port < 0.0 || port > u16::MAX as f64 {
        return String::new();
    }
    let Ok(listener) = TcpListener::bind(("127.0.0.1", port as u16)) else {
        return String::new();
    };
    if listener.set_nonblocking(true).is_err() {
        return String::new();
    }
    let mut last_target = String::new();
    for _ in 0..count {
        let stream = loop {
            if state.closed.load(Ordering::Acquire) {
                return last_target;
            }
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(_) => return String::new(),
            }
        };
        match handle_stream(stream, |method, target| {
            invoke_server_callback(state.callback as *const c_void, method, target)
        }) {
            Ok(target) => last_target = target,
            Err(_) => return String::new(),
        }
    }
    last_target
}

/// A server's listening socket. An accepted unix connection is carried as a `TcpStream` (same fd and the same
/// read/write/shutdown calls); only the address queries fail on it, and every caller treats those as optional.
enum Listener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixListener, String),
}

impl Listener {
    fn accept(&self) -> std::io::Result<TcpStream> {
        match self {
            Listener::Tcp(listener) => Ok(listener.accept()?.0),
            #[cfg(unix)]
            Listener::Unix(listener, _) => {
                Ok(std::os::fd::OwnedFd::from(listener.accept()?.0).into())
            }
        }
    }

    // ponytail: Node's `address()` of a unix server is the path string; the typed record here answers `null`.
    fn local_addr(&self) -> Option<std::net::SocketAddr> {
        match self {
            Listener::Tcp(listener) => listener.local_addr().ok(),
            #[cfg(unix)]
            Listener::Unix(..) => None,
        }
    }

    fn fd(&self) -> i32 {
        match self {
            Listener::Tcp(listener) => sock_fd(listener),
            #[cfg(unix)]
            Listener::Unix(listener, _) => sock_fd(listener),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Node removes the socket file when the server closes.
        #[cfg(unix)]
        if let Listener::Unix(_, path) = self {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct ServerState {
    callback: usize,
    closed: AtomicBool,
    listener: Mutex<Option<Listener>>,
    watcher: AtomicU64,
    connections: AtomicUsize,
    listening_listeners: Mutex<Vec<EventListener>>,
    close_listeners: Mutex<Vec<EventListener>>,
    /// `server.on('timeout')` / `server.setTimeout(ms, cb)` listeners.
    timeout_listeners: Mutex<Vec<EventListener>>,
    error_listeners: Mutex<Vec<EventListener>>,
    pending_listening: AtomicBool,
    pending_errors: Mutex<Vec<ServerError>>,
    close_requested: AtomicBool,
    /// Address of this server's `Server` record, so `listening` can be kept current.
    record: AtomicUsize,
}

#[derive(Clone, Copy)]
struct EventListener {
    callback: usize,
    once: bool,
}

fn active_servers() -> &'static Mutex<Vec<usize>> {
    static SERVERS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
    SERVERS.get_or_init(|| {
        unsafe { thaw_runtime_set_server_poll_hook(thaw_http_poll_servers) };
        Mutex::new(Vec::new())
    })
}

static ACTIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
static UNHANDLED_SERVER_ERROR: AtomicBool = AtomicBool::new(false);

struct ConnectionState {
    /// `None` only after `mark_client_gone` took the socket to close its
    /// descriptor early. Every request/response-path use is past a
    /// `client_gone` check by then, so `socket()` is `Some` for them.
    stream: Option<TcpStream>,
    peer_read_closed: bool,
    server: *const ServerState,
    request: Vec<u8>,
    response: Vec<u8>,
    /// 1xx heads (`writeEarlyHints`, ...) the socket could not take yet: they precede the next response bytes.
    informational: Vec<u8>,
    written: usize,
    watcher: u64,
    /// Decided once per request, right after the head is parsed
    /// (`negotiate_keep_alive`), and consumed by `write_response` once
    /// the response finishes: reuse the connection for another request
    /// instead of closing it.
    keep_alive: bool,
    /// The request line said HTTP/1.0: no chunked framing; the body is close-delimited unless the caller set a `Content-Length`.
    http10: bool,
    /// True between an `async` handler suspending and its eventual
    /// `response.end(...)`. While set, `connection_ready` ignores socket
    /// events -- the handler's resumed continuation drives the response
    /// (`finish_response`), not a read here.
    awaiting_handler: bool,
    /// The boxed per-request context, owned here while an `async` handler
    /// is in flight (and until the response it produced is fully
    /// written). Null the rest of the time.
    response_ctx: *mut RequestContext,
    /// True once a `response.write(...)` has begun streaming a chunked
    /// response directly onto this socket. `response` is then an
    /// incremental outbound buffer that drains as the socket accepts it,
    /// rather than a whole response rendered at once.
    streaming: bool,
    /// True once the streamed response's terminating chunk has been
    /// queued: the next time `response` fully drains, the connection
    /// moves on to the keep-alive-or-close decision.
    response_ended: bool,
    /// When set, the point by which the client must have sent a complete
    /// request head (or, on a kept-alive connection, its next request):
    /// `thaw_http_run_servers` closes the connection once it passes.
    /// Cleared while a handler is actually running or a response is
    /// streaming -- those phases are bounded by the handler, not by this
    /// read-side timeout.
    head_deadline: Option<Instant>,
    /// Byte offset in `request` where the body starts (just past the
    /// head's `\r\n\r\n`). 0 until the head is complete.
    head_end: usize,
    /// How the body length is framed, decided when the head completes.
    body_plan: BodyPlan,
    /// Total bytes of `request` the current request occupies (head +
    /// body). On keep-alive these are drained and anything past them --
    /// a pipelined next request -- is kept and processed in turn.
    consumed: usize,
    /// How far into `request[head_end..]` the body has already been
    /// scanned and delivered to `on("data", ...)` listeners -- for
    /// `BodyPlan::Fixed`, raw bytes delivered so far; for `BodyPlan::
    /// Chunked`, the encoded-stream offset `decode_chunked_body_
    /// incremental` already consumed. Reset to 0 for each new request.
    body_scan_offset: usize,
    /// Whether the *current* request's body has been fully received
    /// (immediately true for `BodyPlan::None`). The handler is dispatched
    /// as soon as the head is parsed, regardless of this -- real
    /// incremental request-body streaming, not "buffer everything first."
    body_complete: bool,
    /// Whether the current request's handler has already been dispatched
    /// -- guards `try_buffered_request` against ever calling it twice for
    /// the same request (it may be invoked again, e.g. from a readable
    /// event that arrives after dispatch but before the response fully
    /// renders in some edge case). Reset alongside `head_end`/`body_plan`
    /// on keep-alive reuse.
    dispatched: bool,
    /// Set when the client is seen to have hung up while an `async`
    /// handler (or a streaming response) is still in flight: the socket
    /// is shut down and unwatched right away, and the handler's next
    /// `response.write`/`end` tears the connection down instead of
    /// rendering / streaming into a dead socket.
    client_gone: bool,
    // Listener callbacks can finish this connection while its fd callback
    // is still on the stack. Finish resources once; retire the Box after
    // the outermost ready callback returns.
    ready_depth: usize,
    retired: bool,
    /// Last socket read/write; `server.timeout` counts inactivity from here.
    last_activity: Instant,
    /// `head_deadline` is the keep-alive idle window (silent close), not a request-head deadline (408).
    idle_keepalive: bool,
    /// The server 'timeout' event already fired for this inactivity span.
    timeout_fired: bool,
    /// `socket.setTimeout(ms)` (None: follow `server.timeout`) and its `'timeout'` callbacks.
    socket_timeout: Option<f64>,
    socket_timeout_cbs: Vec<RequestListener>,
    events: ConnectionEvents,
    deferred_box_free: bool,
}

#[derive(Default)]
struct ConnectionEvents {
    /// `socket.on/once("close" | "end" | "error" | "drain", cb)`: (event, listener, once).
    listeners: Vec<(&'static str, RequestListener, bool)>,
    /// A `socket.write` returned `false`.
    need_drain: bool,
    /// A parser error or timeout went to `clientError`: whatever else arrives is dropped.
    broken: bool,
    /// A `clientError` to raise from the poll hook, found where user code cannot run.
    pending_error: Option<(&'static str, &'static str)>,
}

/// Queues the `socket` listeners of `event` for the next turn.
fn queue_socket_event(
    connection: &mut ConnectionState,
    event: &str,
    error: Option<(usize, usize)>,
) {
    let mut due = Vec::new();
    connection
        .events
        .listeners
        .retain(|(name, listener, once)| {
            if *name != event {
                return true;
            }
            due.push(match error {
                Some((error, root)) => {
                    RequestListener::with_json_arg(listener.callback, error, root)
                }
                None => listener.clone(),
            });
            !once
        });
    if !due.is_empty() {
        PENDING_RESPONSE_EVENTS.with(|queue| queue.borrow_mut().extend(due));
    }
}

fn client_error_listeners(server: *const ServerState) -> bool {
    SERVER_EVENTS.lock().is_ok_and(|table| {
        table
            .iter()
            .any(|(owner, name, _, _)| *owner == server as usize && name == "clientError")
    })
}

/// `server.on('clientError', (error, socket) => ...)`. `false` when there is no listener (the caller then does
/// Node's default). With one, nothing is answered here and the connection is left to the listener.
/// The caller holds a `ConnectionReadyLease` and checks `retired` afterwards.
fn emit_client_error(connection_ptr: *mut ConnectionState, code: &str, message: &str) -> bool {
    let (owner, peer) = {
        let connection = unsafe { &mut *connection_ptr };
        if !client_error_listeners(connection.server) {
            return false;
        }
        connection.events.broken = true;
        connection.keep_alive = false;
        connection.head_deadline = None;
        let peer = connection.stream.as_ref().and_then(|s| s.peer_addr().ok());
        (connection.server as usize, peer)
    };
    let callbacks: Vec<usize> = match SERVER_EVENTS.lock() {
        Ok(mut table) => {
            let mine = |state: &usize, name: &str| *state == owner && name == "clientError";
            let found = table
                .iter()
                .filter(|(state, name, _, _)| mine(state, name))
                .map(|(_, _, callback, _)| *callback)
                .collect();
            table.retain(|(state, name, _, once)| !(mine(state, name) && *once));
            found
        }
        Err(_) => return false,
    };
    EVENT_EMITTED.store(true, Ordering::Release);
    let _roots: Vec<_> = callbacks
        .iter()
        .map(|callback| thaw_arena::ArenaRoot::new(*callback))
        .collect();
    let socket = shared_socket_record(connection_ptr, peer);
    let (error, frame) = crate::http_glue::coded_error_json("Error", code, message);
    let _error_roots = [frame, error as usize].map(thaw_arena::ArenaRoot::new);
    for callback in callbacks {
        type Callback = unsafe extern "C" fn(*const c_void, *const Value, *const NativeSocket);
        let callback = callback as *const c_void;
        unsafe {
            let code = *(callback as *const *const c_void);
            let callback_fn: Callback = std::mem::transmute(code);
            callback_fn(callback, error.cast_const().cast(), socket);
            thaw_runtime_callback_exception_check();
        }
    }
    true
}

/// A reset peer: the socket's `error` listeners and `clientError`, like Node.
fn report_socket_reset(connection_ptr: *mut ConnectionState, error: &std::io::Error) {
    if error.kind() != std::io::ErrorKind::ConnectionReset {
        return;
    }
    let connection = unsafe { &mut *connection_ptr };
    if !connection.events.listeners.is_empty() {
        let (json, frame) =
            crate::http_glue::coded_error_json("Error", "ECONNRESET", "read ECONNRESET");
        queue_socket_event(connection, "error", Some((json as usize, frame)));
    }
    emit_client_error(connection_ptr, "ECONNRESET", "read ECONNRESET");
}

/// Whether the response's and the socket's queued output are all on the wire.
fn output_flushed(connection: &ConnectionState) -> bool {
    connection.written >= connection.response.len() && connection.informational.is_empty()
}

/// Whether the poll hook has a `drain` or a deferred `clientError` to raise.
fn connection_events_due() -> bool {
    let tracked = tracked_connections().lock().unwrap().clone();
    tracked.into_iter().any(|address| {
        let connection = unsafe { &*(address as *const ConnectionState) };
        connection.events.pending_error.is_some()
            || (output_flushed(connection)
                && (connection.events.need_drain
                    || unsafe { connection.response_ctx.as_ref() }.is_some_and(|context| {
                        context.need_drain && context.state.body.is_empty()
                    })))
    })
}

/// Turns flushed output into `drain` events (ending the turn's write count) and raises deferred `clientError`s.
fn deliver_connection_events() {
    let tracked = tracked_connections().lock().unwrap().clone();
    for address in tracked {
        if !tracked_connections().lock().unwrap().contains(&address) {
            continue;
        }
        let connection_ptr = address as *mut ConnectionState;
        let pending = {
            let connection = unsafe { &mut *connection_ptr };
            if output_flushed(connection) {
                if std::mem::take(&mut connection.events.need_drain) {
                    queue_socket_event(connection, "drain", None);
                }
                if let Some(context) = unsafe { connection.response_ctx.as_mut() } {
                    if context.state.body.is_empty() {
                        context.unflushed = 0;
                        if std::mem::take(&mut context.need_drain) && !context.state.ended {
                            queue_response_event(context, ResponseEvent::Drain);
                        }
                    }
                }
            }
            connection.events.pending_error.take()
        };
        if let Some((code, message)) = pending {
            let _lease = unsafe { ConnectionReadyLease::new(connection_ptr) };
            emit_client_error(connection_ptr, code, message);
        }
    }
}

/// The llhttp `code` and message Node reports for a head `scan_head` refused.
fn parse_error(head: &[u8], reject: &Reject) -> (&'static str, &'static str) {
    if *reject == Reject::HeaderTooLarge {
        return ("HPE_HEADER_OVERFLOW", "Parse Error: Header overflow");
    }
    let mut lines = head.split_inclusive(|&byte| byte == b'\n');
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(|&byte| byte == b' ');
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let version = parts.next().unwrap_or_default();
    if !std::str::from_utf8(method).is_ok_and(|method| KNOWN_METHODS.contains(&method)) {
        return (
            "HPE_INVALID_METHOD",
            "Parse Error: Invalid method encountered",
        );
    }
    if target.iter().any(|&byte| byte <= b' ' || byte == 0x7f) && !version.is_empty() {
        return ("HPE_INVALID_URL", "Parse Error: Invalid char in url path");
    }
    if !version.starts_with(b"HTTP/") {
        return (
            "HPE_INVALID_CONSTANT",
            "Parse Error: Expected HTTP/, RTSP/ or ICE/",
        );
    }
    if version == b"HTTP/1.1\n" || version == b"HTTP/1.0\n" {
        return (
            "HPE_INVALID_VERSION",
            "Parse Error: Expected CRLF after version",
        );
    }
    if version != b"HTTP/1.1\r\n" && version != b"HTTP/1.0\r\n" {
        return ("HPE_INVALID_VERSION", "Parse Error: Invalid HTTP version");
    }
    let mut lengths = 0;
    let mut encoded = false;
    for line in lines {
        let Some(line) = line.strip_suffix(b"\r\n") else {
            return (
                "HPE_CR_EXPECTED",
                "Parse Error: Missing expected CR after header value",
            );
        };
        if line.is_empty() {
            break;
        }
        if line.starts_with(b" ") || line.starts_with(b"\t") {
            return (
                "HPE_INVALID_HEADER_TOKEN",
                "Parse Error: Unexpected whitespace after header value",
            );
        }
        let colon = line.iter().position(|&byte| byte == b':').unwrap_or(0);
        let (name, value) = line.split_at(colon);
        if name.is_empty() || !name.iter().all(|&byte| is_token_byte(byte)) {
            return (
                "HPE_INVALID_HEADER_TOKEN",
                "Parse Error: Invalid header token",
            );
        }
        let value = &value[1..];
        if value.contains(&b'\r') {
            return (
                "HPE_LF_EXPECTED",
                "Parse Error: Missing expected LF after header value",
            );
        }
        if value
            .iter()
            .any(|&byte| (byte < b' ' && byte != b'\t') || byte == 0x7f)
        {
            return (
                "HPE_INVALID_HEADER_TOKEN",
                "Parse Error: Invalid header value char",
            );
        }
        if name.eq_ignore_ascii_case(b"content-length") {
            lengths += 1;
            let digits = value.trim_ascii();
            if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                return (
                    "HPE_INVALID_CONTENT_LENGTH",
                    "Parse Error: Invalid character in Content-Length",
                );
            }
            if lengths > 1 {
                return (
                    "HPE_UNEXPECTED_CONTENT_LENGTH",
                    "Parse Error: Duplicate Content-Length",
                );
            }
        }
        encoded |= name.eq_ignore_ascii_case(b"transfer-encoding");
    }
    match (encoded, lengths) {
        (true, 0) => (
            "HPE_INVALID_TRANSFER_ENCODING",
            "Parse Error: Request has invalid `Transfer-Encoding`",
        ),
        _ => (
            "HPE_INVALID_TRANSFER_ENCODING",
            "Parse Error: Transfer-Encoding can't be present with Content-Length",
        ),
    }
}

impl ConnectionState {
    /// The live socket. Only `None` after `mark_client_gone`.
    fn socket(&mut self) -> Option<&mut TcpStream> {
        self.stream.as_mut()
    }
}

/// Live `ConnectionState` box addresses, so `thaw_http_run_servers` can
/// sweep for ones whose `head_deadline` has passed. Entries are added by
/// `register_connection` and removed by `finish_connection`.
fn tracked_connections() -> &'static Mutex<Vec<usize>> {
    static CONNECTIONS: OnceLock<Mutex<Vec<usize>>> = OnceLock::new();
    CONNECTIONS.get_or_init(|| Mutex::new(Vec::new()))
}

fn track_connection(connection: *const ConnectionState) {
    tracked_connections()
        .lock()
        .unwrap()
        .push(connection as usize);
}

fn untrack_connection(connection: *const ConnectionState) {
    let address = connection as usize;
    tracked_connections()
        .lock()
        .unwrap()
        .retain(|tracked| *tracked != address);
}

/// Closes every tracked connection whose `head_deadline` has passed, and
/// returns the earliest still-pending deadline (so the caller can bound
/// how long it blocks before sweeping again).
fn sweep_idle_connections() -> Option<Instant> {
    let now = Instant::now();
    let tracked: Vec<usize> = tracked_connections().lock().unwrap().clone();
    let mut next = None::<Instant>;
    let mut soonest = |deadline: Instant| next = Some(next.map_or(deadline, |c| c.min(deadline)));
    for address in tracked {
        if !tracked_connections().lock().unwrap().contains(&address) {
            continue;
        }
        let connection = unsafe { &mut *(address as *mut ConnectionState) };
        if let Some(server) = unsafe { connection.server.as_ref() } {
            let record = server.record.load(Ordering::Acquire);
            let server_ms = if record == 0 {
                0.0
            } else {
                unsafe { (*(record as *const Server)).timeout }
            };
            // An explicit `socket.setTimeout` also covers an idle keep-alive wait; `server.timeout` does not.
            let ms = match connection.socket_timeout {
                Some(ms) => ms,
                None if connection.idle_keepalive => 0.0,
                None => server_ms,
            };
            if ms > 0.0 && !connection.timeout_fired {
                let due = connection.last_activity + Duration::from_millis(ms as u64);
                if due <= now {
                    connection.timeout_fired = true;
                    fire_socket_timeout(connection, server);
                    if !tracked_connections().lock().unwrap().contains(&address) {
                        continue;
                    }
                } else {
                    soonest(due);
                }
            }
        }
        match connection.head_deadline {
            Some(deadline) if deadline <= now => {
                // Node emits the server 'timeout' for an idle keep-alive socket and keeps it only when handled.
                if let Some(server) = unsafe { connection.server.as_ref() }.filter(|server| {
                    connection.idle_keepalive
                        && !server.timeout_listeners.lock().unwrap().is_empty()
                }) {
                    connection.head_deadline = None;
                    fire_socket_timeout(connection, server);
                    continue;
                }
                if !connection.idle_keepalive && !connection.request.is_empty() {
                    let connection_ptr = address as *mut ConnectionState;
                    let _lease = unsafe { ConnectionReadyLease::new(connection_ptr) };
                    if emit_client_error(
                        connection_ptr,
                        "ERR_HTTP_REQUEST_TIMEOUT",
                        "Request timeout",
                    ) {
                        continue;
                    }
                }
                let connection = unsafe { &mut *(address as *mut ConnectionState) };
                send_request_timeout(connection);
                finish_connection(connection);
            }
            Some(deadline) => soonest(deadline),
            None => {}
        }
    }
    next
}

/// A socket inactivity timeout: the socket's own `setTimeout` callbacks, then the server 'timeout'
/// listeners (each gets the socket); like Node, the socket is destroyed when no server listener handled it.
fn fire_socket_timeout(connection: &mut ConnectionState, server: &ServerState) {
    let address = connection as *mut ConnectionState as usize;
    let peer = connection.stream.as_ref().and_then(|s| s.peer_addr().ok());
    let record = shared_socket_record(connection, peer);
    // `finish_connection` below releases the object; the socket's own listeners still get it.
    let _record_root = thaw_arena::ArenaRoot::new(record as usize);
    let own: Vec<RequestListener> = connection.socket_timeout_cbs.clone();
    let listeners: Vec<EventListener> = server.timeout_listeners.lock().unwrap().clone();
    if listeners.is_empty() {
        if tracked_connections().lock().unwrap().contains(&address) {
            finish_connection(unsafe { &mut *(address as *mut ConnectionState) });
        }
    } else {
        EVENT_EMITTED.store(true, Ordering::Release);
        let _roots: Vec<_> = listeners
            .iter()
            .map(|listener| thaw_arena::ArenaRoot::new(listener.callback))
            .collect();
        for listener in listeners {
            unsafe { call_with_socket(listener.callback, record) };
            unsafe { thaw_runtime_callback_exception_check() };
        }
    }
    // The socket's own 'timeout' listeners run after the server's, as in Node.
    for callback in own {
        unsafe { call_with_socket(callback.callback, record) };
    }
}

unsafe fn call_with_socket(callback: usize, socket: *const NativeSocket) {
    type Callback = unsafe extern "C" fn(*const c_void, *const NativeSocket);
    let callback = callback as *const c_void;
    let code = *(callback as *const *const c_void);
    let callback_fn: Callback = std::mem::transmute(code);
    callback_fn(callback, socket);
}

/// The `socket` of a request/response and of the server 'timeout' event: native members over one connection.
/// `conn` is the connection's address, 0 once there is none; it is checked against the live list before use.
#[repr(C)]
struct NativeSocket {
    set_timeout: *const NativeClosure,
    set_timeout_with_callback: *const NativeClosure,
    destroy: *const NativeClosure,
    remote_address: *const c_char,
    remote_family: *const c_char,
    remote_port: f64,
    /// A Json pointer, always `undefined`: Node leaves `socket.encrypted` unset on a plain TCP socket.
    encrypted: *const c_void,
    write: *const NativeClosure,
    end: *const NativeClosure,
    end_now: *const NativeClosure,
    on: *const NativeClosure,
    once: *const NativeClosure,
    on_error: *const NativeClosure,
    writable: u64,
    destroyed: u64,
    writable_ended: u64,
    set_encoding: *const NativeClosure,
}

struct SocketObject {
    record: NativeSocket,
    set_encoding: NativeClosure,
    set_timeout: NativeClosure,
    set_timeout_with_callback: NativeClosure,
    destroy: NativeClosure,
    write: NativeClosure,
    end: NativeClosure,
    end_now: NativeClosure,
    on: NativeClosure,
    once: NativeClosure,
    on_error: NativeClosure,
    conn: usize,
    _address: CString,
    _family: CString,
}

thread_local! {
    /// `ConnectionState` address -> its leaked `SocketObject`.
    static CONNECTION_SOCKETS: RefCell<std::collections::HashMap<usize, usize>> = RefCell::new(std::collections::HashMap::new());
}

/// The one socket record of `connection`, created with its first request. Requests, responses and user code may
/// hold it after the connection is gone, so it is then handed to the collector (kept while arena reclaim is off).
fn shared_socket_record(
    connection: *mut ConnectionState,
    peer: Option<std::net::SocketAddr>,
) -> *const NativeSocket {
    let existing =
        CONNECTION_SOCKETS.with(|table| table.borrow().get(&(connection as usize)).copied());
    let object = existing.unwrap_or_else(|| {
        let object = Box::into_raw(SocketObject::new(connection, peer)) as usize;
        CONNECTION_SOCKETS.with(|table| table.borrow_mut().insert(connection as usize, object));
        object
    });
    unsafe { std::ptr::addr_of!((*(object as *const SocketObject)).record) }
}

/// The connection ended: its socket object no longer points at it, and goes once nothing points at the object.
fn release_connection_socket(connection: usize) {
    let object = CONNECTION_SOCKETS
        .try_with(|table| table.borrow_mut().remove(&connection))
        .ok()
        .flatten();
    if let Some(object) = object {
        unsafe {
            let object = &mut *(object as *mut SocketObject);
            object.conn = 0;
            object.record.writable = 0;
            object.record.destroyed = 1;
        }
        if thaw_arena::reclaim_armed() {
            retire_socket_object(object as *mut SocketObject);
        }
    }
}

/// Frees a `Box`ed socket object after the first reset that finds no pointer into it.
fn retire_socket_object(socket: *mut SocketObject) {
    thaw_arena::note_external_bytes(std::mem::size_of::<SocketObject>());
    thaw_arena::retire_external_allocation(socket as usize, |base| {
        drop(unsafe { Box::from_raw(base as *mut SocketObject) })
    });
}

impl Drop for SocketObject {
    fn drop(&mut self) {
        thaw_arena::unregister_external_allocation(self as *mut SocketObject as usize);
    }
}

impl Drop for RequestContext {
    fn drop(&mut self) {
        // The Node-shaped request Json (`headers`, `rawHeaders`, ...) is owned here: nothing else frees it (an
        // arena reset only does when reclaim is armed, and it is not at thread exit).
        if !thaw_arena::json_boxes_owned_by_arena_or_exiting() {
            for json in self._request_json.drain(..) {
                drop(unsafe { std::rc::Rc::from_raw(json) });
            }
        }
        thaw_arena::unregister_external_allocation(self as *mut RequestContext as usize);
    }
}

impl SocketObject {
    fn new(connection: *mut ConnectionState, peer: Option<std::net::SocketAddr>) -> Box<Self> {
        let address =
            CString::new(peer.map(|p| p.ip().to_string()).unwrap_or_default()).unwrap_or_default();
        let family = CString::new(match peer {
            Some(p) if p.is_ipv4() => "IPv4",
            Some(_) => "IPv6",
            None => "",
        })
        .unwrap_or_default();
        let mut object = Box::new(Self {
            record: NativeSocket {
                set_timeout: std::ptr::null(),
                set_timeout_with_callback: std::ptr::null(),
                destroy: std::ptr::null(),
                remote_address: std::ptr::null(),
                remote_family: std::ptr::null(),
                remote_port: peer.map_or(0.0, |p| f64::from(p.port())),
                encrypted: crate::http_glue::shared_undefined_json()
                    .cast_const()
                    .cast(),
                write: std::ptr::null(),
                end: std::ptr::null(),
                end_now: std::ptr::null(),
                on: std::ptr::null(),
                once: std::ptr::null(),
                on_error: std::ptr::null(),
                writable: 1,
                destroyed: 0,
                writable_ended: 0,
                set_encoding: std::ptr::null(),
            },
            write: NativeClosure::new(socket_write as *const c_void, std::ptr::null_mut()),
            end: NativeClosure::new(socket_end as *const c_void, std::ptr::null_mut()),
            end_now: NativeClosure::new(socket_end_now as *const c_void, std::ptr::null_mut()),
            set_timeout: NativeClosure::new(
                socket_set_timeout as *const c_void,
                std::ptr::null_mut(),
            ),
            set_timeout_with_callback: NativeClosure::new(
                socket_set_timeout_with_callback as *const c_void,
                std::ptr::null_mut(),
            ),
            destroy: NativeClosure::new(socket_destroy as *const c_void, std::ptr::null_mut()),
            on: NativeClosure::new(socket_on as *const c_void, std::ptr::null_mut()),
            once: NativeClosure::new(socket_once as *const c_void, std::ptr::null_mut()),
            on_error: NativeClosure::new(socket_on as *const c_void, std::ptr::null_mut()),
            set_encoding: NativeClosure::new(
                socket_set_encoding as *const c_void,
                std::ptr::null_mut(),
            ),
            conn: connection as usize,
            _address: address,
            _family: family,
        });
        let context: *mut SocketObject = &mut *object;
        object.set_timeout.context = context.cast();
        object.set_timeout_with_callback.context = context.cast();
        object.destroy.context = context.cast();
        object.record.set_timeout = &object.set_timeout;
        object.record.set_timeout_with_callback = &object.set_timeout_with_callback;
        object.record.destroy = &object.destroy;
        object.write.context = context.cast();
        object.end.context = context.cast();
        object.end_now.context = context.cast();
        object.record.write = &object.write;
        object.record.end = &object.end;
        object.record.end_now = &object.end_now;
        object.on.context = context.cast();
        object.once.context = context.cast();
        object.on_error.context = context.cast();
        object.record.on = &object.on;
        object.record.once = &object.once;
        object.record.on_error = &object.on_error;
        object.set_encoding.context = context.cast();
        object.record.set_encoding = &object.set_encoding;
        thaw_arena::register_external_allocation(
            &*object as *const SocketObject as usize,
            std::mem::size_of::<SocketObject>(),
        );
        object.record.remote_address = object._address.as_ptr();
        object.record.remote_family = object._family.as_ptr();
        object
    }
}

/// The live connection behind a socket object, `None` once it is gone.
unsafe fn socket_connection(
    environment: *const c_void,
) -> (*const SocketObject, Option<&'static mut ConnectionState>) {
    let object = (*(environment as *const NativeClosure)).context as *const SocketObject;
    let address = (*object).conn;
    let live = address != 0 && tracked_connections().lock().unwrap().contains(&address);
    (
        object,
        live.then(|| &mut *(address as *mut ConnectionState)),
    )
}

unsafe fn arm_socket_timeout(
    environment: *const c_void,
    ms: f64,
) -> (*const SocketObject, Option<&'static mut ConnectionState>) {
    let (object, connection) = socket_connection(environment);
    let mut connection = connection;
    if let Some(connection) = connection.as_deref_mut() {
        connection.socket_timeout = Some(if ms.is_finite() { ms.max(0.0) } else { 0.0 });
        connection.last_activity = Instant::now();
        connection.timeout_fired = false;
    }
    (object, connection)
}

unsafe fn add_socket_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
    once: bool,
) -> *const c_void {
    let (object, connection) = socket_connection(environment);
    if let Some(connection) = connection {
        let name = string_from_ptr(event);
        if callback.is_null() {
        } else if name == "timeout" {
            connection
                .socket_timeout_cbs
                .push(RequestListener::new(callback as usize));
        } else if let Some(name) = ["close", "end", "error", "drain"]
            .into_iter()
            .find(|known| *known == name)
        {
            connection
                .events
                .listeners
                .push((name, RequestListener::new(callback as usize), once));
        }
    }
    socket_record(object)
}

unsafe extern "C" fn socket_on(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    add_socket_listener(environment, event, callback, false)
}

unsafe extern "C" fn socket_once(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    add_socket_listener(environment, event, callback, true)
}

/// Node's `socket.setTimeout` / `destroy` return the socket: the record this closure belongs to.
unsafe fn socket_record(object: *const SocketObject) -> *const c_void {
    std::ptr::addr_of!((*object).record).cast()
}

unsafe extern "C" fn socket_set_timeout(environment: *const c_void, ms: f64) -> *const c_void {
    let (object, _) = arm_socket_timeout(environment, ms);
    socket_record(object)
}

unsafe extern "C" fn socket_set_timeout_with_callback(
    environment: *const c_void,
    ms: f64,
    callback: *const c_void,
) -> *const c_void {
    let (object, connection) = arm_socket_timeout(environment, ms);
    if let Some(connection) = connection {
        if !callback.is_null() {
            connection
                .socket_timeout_cbs
                .push(RequestListener::new(callback as usize));
        }
    }
    socket_record(object)
}

unsafe extern "C" fn socket_destroy(environment: *const c_void) -> *const c_void {
    let (object, connection) = socket_connection(environment);
    if let Some(connection) = connection {
        mark_client_gone(connection);
    }
    socket_record(object)
}

/// `socket.write(chunk)`: raw bytes on the connection, beside the HTTP framing. What the peer cannot take yet is
/// queued like a streamed response (and then `false`, as Node's backpressure answer).
unsafe extern "C" fn socket_write(environment: *const c_void, chunk: *const c_char) -> bool {
    let (_, Some(connection)) = socket_connection(environment) else {
        return false;
    };
    let mut bytes = string_from_ptr(chunk).into_bytes();
    if connection.response.is_empty() {
        if let Some(stream) = connection.stream.as_mut() {
            while !bytes.is_empty() {
                match stream.write(&bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(length) => {
                        bytes.drain(..length);
                    }
                }
            }
        }
        if bytes.is_empty() {
            return true;
        }
    }
    connection.streaming = true;
    connection.awaiting_handler = false;
    connection.events.need_drain = true;
    queue_and_flush(connection, bytes);
    false
}

/// An HTTP server socket's encoding cannot be changed (Node throws).
unsafe extern "C" fn socket_set_encoding(
    environment: *const c_void,
    _encoding: *const c_char,
) -> *const c_void {
    crate::coded_error::throw_coded_error(
        "Error",
        "ERR_HTTP_SOCKET_ENCODING",
        "Changing the socket encoding is not allowed per RFC7230 Section 3.",
    );
    socket_record((*(environment as *const NativeClosure)).context as *const SocketObject)
}

/// `socket.end(chunk)`: whatever is queued, then `chunk`, then the connection closes.
unsafe extern "C" fn socket_end(environment: *const c_void, chunk: *const c_char) -> *const c_void {
    let (object, connection) = socket_connection(environment);
    if let Some(connection) = connection {
        (*object.cast_mut()).record.writable_ended = 1;
        connection.keep_alive = false;
        connection.streaming = true;
        connection.response_ended = true;
        connection.awaiting_handler = false;
        queue_and_flush(connection, string_from_ptr(chunk).into_bytes());
    }
    socket_record(object)
}

unsafe extern "C" fn socket_end_now(environment: *const c_void) -> *const c_void {
    socket_end(environment, c"".as_ptr())
}

/// Node answers a stalled request head/body (headersTimeout/requestTimeout) with a 408 before closing;
/// a silent connection or an idle keep-alive one is closed without a response.
fn send_request_timeout(connection: &mut ConnectionState) {
    if connection.idle_keepalive || !connection.response.is_empty() || connection.streaming {
        return;
    }
    // A dispatched handler whose response has not started yet (stalled body) is still answered with the 408.
    if let Some(context) = unsafe { connection.response_ctx.as_ref() } {
        if context.response.headers_sent != 0 || context.headers_sent || context.state.ended {
            return;
        }
    }
    if let Some(stream) = connection.stream.as_mut() {
        let _ = stream.write(b"HTTP/1.1 408 Request Timeout\r\nConnection: close\r\n\r\n");
    }
}

thread_local! {
    // `active_servers` is a Rust heap registry, not an arena root. Keep its
    // state pointers alive only while present in that registry. The registry
    // address scopes private test registries independently and ArenaRoot's
    // !Send marker keeps each pin on the thread that drives its event loop.
    static ACTIVE_SERVER_ROOTS: RefCell<Vec<((usize, usize), thaw_arena::ArenaRoot)>> =
        const { RefCell::new(Vec::new()) };
}

fn register_server(state: *const ServerState) {
    register_server_in(active_servers(), state);
}

fn register_server_in(servers: &Mutex<Vec<usize>>, state: *const ServerState) {
    let registry = servers as *const Mutex<Vec<usize>> as usize;
    let address = state as usize;
    ACTIVE_SERVER_ROOTS.with(|roots| {
        let mut roots = roots.borrow_mut();
        if !roots
            .iter()
            .any(|((owner, state), _)| *owner == registry && *state == address)
        {
            roots.push(((registry, address), thaw_arena::ArenaRoot::new(address)));
        }
    });
    let mut servers = servers.lock().unwrap();
    if !servers.contains(&address) {
        servers.push(address);
    }
}

fn release_inactive_server_roots(registry: usize, active: &HashSet<usize>) {
    ACTIVE_SERVER_ROOTS.with(|roots| {
        roots
            .borrow_mut()
            .retain(|((owner, state), _)| *owner != registry || active.contains(state));
    });
}

/// Keeps a short timer promise alive so the event loop's `poll` never
/// blocks longer than `cap` while a connection deadline is pending --
/// without it, an idle watched socket would block `poll` indefinitely
/// and `sweep_idle_connections` would never run. Recreated (and the old
/// one destroyed) each call; passing `None` just clears it.
fn arm_idle_wakeup(next_deadline: Option<Instant>) {
    thread_local! {
        static IDLE_TIMER: std::cell::Cell<*mut c_void> = const { std::cell::Cell::new(std::ptr::null_mut()) };
    }
    IDLE_TIMER.with(|timer| {
        let existing = timer.replace(std::ptr::null_mut());
        if !existing.is_null() {
            unsafe { thaw_promise_destroy(existing) };
        }
        let Some(deadline) = next_deadline else {
            return;
        };
        let cap = Duration::from_millis(250);
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(cap)
            .max(Duration::from_millis(1));
        timer.set(unsafe { thaw_sleep_ms(wait.as_millis() as u64) });
    });
}

/// Drives all listeners registered by `Server.listen`. Generated native entry
/// points call this after the user's main function has returned.
#[no_mangle]
pub extern "C" fn thaw_http_run_servers() {
    loop {
        // Any handler continuation whose connection was torn down mid-flight
        // has fully unwound by now: free the husks it left behind.
        drain_pending_context_frees();
        // A callback threw: return to the terminal checkpoint, which reports it (or hands it to a listener).
        if unsafe { thaw_runtime_callback_failed() } != 0 {
            arm_idle_wakeup(None);
            return;
        }
        arm_idle_wakeup(sweep_idle_connections());
        let (empty, pending_event) = dispatch_server_events(active_servers());
        if empty && ACTIVE_CONNECTIONS.load(Ordering::Acquire) == 0 {
            if pending_event {
                continue;
            }
            arm_idle_wakeup(None);
            return;
        }
        if pending_event {
            continue;
        }
        if !unsafe { thaw_runtime_run_one_event() } {
            arm_idle_wakeup(None);
            return;
        }
    }
}

/// One non-blocking server-event pass for a host loop that interleaves its own work
/// (the JS engine event loop): bit 0 = servers or connections are still live,
/// bit 1 = a listening/error/close callback ran and the host should drain microtasks.
#[no_mangle]
pub extern "C" fn thaw_http_poll_servers() -> u8 {
    drain_pending_context_frees();
    sweep_idle_connections();
    let (empty, pending_event) = dispatch_server_events(active_servers());
    let emitted = pending_event | EVENT_EMITTED.swap(false, Ordering::AcqRel);
    u8::from(!(empty && ACTIVE_CONNECTIONS.load(Ordering::Acquire) == 0)) | (u8::from(emitted) << 1)
}

/// Set whenever `dispatch_server_events` ran a listening/error/close listener.
static EVENT_EMITTED: AtomicBool = AtomicBool::new(false);

/// Returns whether the server list is empty and whether a callback queued an
/// event that must be handled before the next blocking event-loop poll.
fn dispatch_server_events(servers: &Mutex<Vec<usize>>) -> (bool, bool) {
    // A listening/error/close listener can call `listen`, which
    // registers a server in this same list. Snapshot the stable
    // ServerState pointers, then invoke user code without the list
    // lock. A callback can also reopen the very server being closed.
    let registry = servers as *const Mutex<Vec<usize>> as usize;
    deliver_connection_events();
    // Response `finish`/`close` listeners queued by `res.end()` / a dropped client.
    if deliver_pending_response_events() {
        EVENT_EMITTED.store(true, Ordering::Release);
    }
    let snapshot = servers.lock().unwrap().clone();
    let _dispatch_roots = snapshot
        .iter()
        .map(|&address| thaw_arena::ArenaRoot::new(address))
        .collect::<Vec<_>>();
    for &address in &snapshot {
        let state = unsafe { &*(address as *const ServerState) };
        if state.pending_listening.swap(false, Ordering::AcqRel) {
            set_listening(state, true);
            emit_event(&state.listening_listeners);
        }
        let errors = std::mem::take(&mut *state.pending_errors.lock().unwrap());
        for error in errors {
            emit_error(&state.error_listeners, &error);
        }
        if state.closed.load(Ordering::Acquire) {
            let watcher = state.watcher.swap(0, Ordering::AcqRel);
            if watcher != 0 {
                unsafe { thaw_runtime_unwatch_fd(watcher) };
            }
            *state.listener.lock().unwrap() = None;
            if state.connections.load(Ordering::Acquire) == 0
                && state.close_requested.swap(false, Ordering::AcqRel)
            {
                emit_event(&state.close_listeners);
            }
        }
    }
    let mut current = servers.lock().unwrap();
    current.retain(|address| {
        let state = unsafe { &*(*address as *const ServerState) };
        !snapshot.contains(address)
            || !state.closed.load(Ordering::Acquire)
            || state.connections.load(Ordering::Acquire) != 0
            || state.close_requested.load(Ordering::Acquire)
            || state.pending_listening.load(Ordering::Acquire)
            || !state.pending_errors.lock().unwrap().is_empty()
    });
    // A callback may have registered another server or queued an
    // event on this one. Process it before blocking in the event
    // loop; a closed server need not have an fd watcher to wake us.
    let pending_event = current.iter().any(|address| {
        let state = unsafe { &*(*address as *const ServerState) };
        !snapshot.contains(address)
            || state.pending_listening.load(Ordering::Acquire)
            || !state.pending_errors.lock().unwrap().is_empty()
            || (state.closed.load(Ordering::Acquire)
                && state.connections.load(Ordering::Acquire) == 0
                && state.close_requested.load(Ordering::Acquire))
    });
    let pending_event = pending_event
        || connection_events_due()
        || PENDING_RESPONSE_EVENTS.with(|queue| !queue.borrow().is_empty())
        || PENDING_BODY_DELIVERY.with(|queue| !queue.borrow().is_empty());
    let active = current.iter().copied().collect::<HashSet<_>>();
    // An `unref()`'d server does not keep the process alive on its own.
    let empty = {
        let unrefed = UNREFED_SERVERS.lock().unwrap();
        current.iter().all(|address| unrefed.contains(address))
    };
    drop(current);
    release_inactive_server_roots(registry, &active);
    (empty, pending_event)
}

fn emit_event(listeners: &Mutex<Vec<EventListener>>) {
    EVENT_EMITTED.store(true, Ordering::Release);
    let owner = listeners as *const Mutex<Vec<EventListener>> as usize;
    let (callbacks, _delivery_roots) = {
        let mut listeners = listeners.lock().unwrap();
        let callbacks = listeners.clone();
        // Keep every callback in the complete delivery snapshot rooted before
        // removing once records: an earlier callback may trigger an arena reset.
        let roots = callbacks
            .iter()
            .map(|listener| thaw_arena::ArenaRoot::new(listener.callback))
            .collect::<Vec<_>>();
        for listener in callbacks.iter().filter(|listener| listener.once) {
            thaw_arena::replace_reference(owner, listener.callback, 0);
        }
        listeners.retain(|listener| !listener.once);
        (callbacks, roots)
    };
    for listener in callbacks {
        let callback = listener.callback as *const c_void;
        unsafe {
            // `close(callback)` declares an `error` parameter: `undefined` here. Zero-argument listeners ignore it.
            type Callback = unsafe extern "C" fn(*const c_void, *const c_void);
            let code = *(callback as *const *const c_void);
            let callback_fn: Callback = std::mem::transmute(code);
            callback_fn(
                callback,
                crate::http_glue::shared_undefined_json()
                    .cast_const()
                    .cast(),
            );
            thaw_runtime_callback_exception_check();
        }
    }
}

fn add_event_listener(listeners: &Mutex<Vec<EventListener>>, callback: *const c_void, once: bool) {
    if !callback.is_null() {
        let address = callback as usize;
        listeners.lock().unwrap().push(EventListener {
            callback: address,
            once,
        });
        let owner = listeners as *const Mutex<Vec<EventListener>> as usize;
        thaw_arena::replace_reference(owner, 0, address);
    }
}

#[derive(Clone)]
struct ServerError {
    message: String,
    code: String,
    port: f64,
}

#[repr(C)]
struct NativeServerError {
    message: *const c_char,
    code: *const c_char,
    syscall: *const c_char,
    address: *const c_char,
    port: f64,
}

fn emit_error(listeners: &Mutex<Vec<EventListener>>, error: &ServerError) {
    EVENT_EMITTED.store(true, Ordering::Release);
    let callbacks = listeners.lock().unwrap().clone();
    let _delivery_roots = callbacks
        .iter()
        .map(|listener| thaw_arena::ArenaRoot::new(listener.callback))
        .collect::<Vec<_>>();
    if callbacks.is_empty() {
        eprintln!(
            "Unhandled 'error' event: {} ({})",
            error.message, error.code
        );
        UNHANDLED_SERVER_ERROR.store(true, Ordering::Release);
        return;
    }
    let message = CString::new(error.message.as_str()).unwrap_or_default();
    let code = CString::new(error.code.as_str()).unwrap_or_default();
    let syscall = CString::new("listen").unwrap();
    let address = CString::new("127.0.0.1").unwrap();
    let native = NativeServerError {
        message: message.as_ptr(),
        code: code.as_ptr(),
        syscall: syscall.as_ptr(),
        address: address.as_ptr(),
        port: error.port,
    };
    for listener in callbacks {
        let callback = listener.callback as *const c_void;
        unsafe {
            type Callback = unsafe extern "C" fn(*const c_void, *const NativeServerError);
            let code = *(callback as *const *const c_void);
            let callback_fn: Callback = std::mem::transmute(code);
            callback_fn(callback, &native);
            thaw_runtime_callback_exception_check();
        }
    }
}

#[no_mangle]
pub extern "C" fn thaw_http_take_unhandled_error() -> u8 {
    u8::from(UNHANDLED_SERVER_ERROR.swap(false, Ordering::AcqRel))
}

extern "C" fn server_listener_ready(context: *mut u8, _events: i16) {
    let state = unsafe { &*(context as *const ServerState) };
    if state.closed.load(Ordering::Acquire) {
        return;
    }
    let accepted = {
        let listener = state.listener.lock().unwrap();
        listener.as_ref().map(Listener::accept)
    };
    match accepted {
        Some(Ok(stream)) => register_connection(stream, state),
        Some(Err(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        Some(Err(_)) | None => state.closed.store(true, Ordering::Release),
    }
}

fn register_connection(stream: TcpStream, server: &ServerState) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let connection = Box::into_raw(Box::new(ConnectionState {
        stream: Some(stream),
        peer_read_closed: false,
        server,
        request: Vec::new(),
        response: Vec::new(),
        informational: Vec::new(),
        written: 0,
        watcher: 0,
        keep_alive: false,
        http10: false,
        awaiting_handler: false,
        response_ctx: std::ptr::null_mut(),
        streaming: false,
        response_ended: false,
        head_deadline: head_timeout(server).map(|window| Instant::now() + window),
        head_end: 0,
        body_plan: BodyPlan::None,
        consumed: 0,
        body_scan_offset: 0,
        body_complete: false,
        dispatched: false,
        client_gone: false,
        ready_depth: 0,
        retired: false,
        last_activity: Instant::now(),
        idle_keepalive: false,
        timeout_fired: false,
        socket_timeout: None,
        socket_timeout_cbs: Vec::new(),
        events: ConnectionEvents::default(),
        deferred_box_free: false,
    }));
    let watcher = unsafe {
        thaw_runtime_watch_fd(
            sock_fd((*connection).stream.as_ref().unwrap()),
            THAW_FD_READABLE,
            connection_ready,
            connection.cast(),
        )
    };
    if watcher == 0 {
        unsafe { drop(Box::from_raw(connection)) };
        return;
    }
    unsafe { (*connection).watcher = watcher };
    track_connection(connection);
    ACTIVE_CONNECTIONS.fetch_add(1, Ordering::AcqRel);
    server.connections.fetch_add(1, Ordering::AcqRel);
    // Node raises 'connection' once per accepted socket, before any request is read.
    let peer = unsafe {
        (*connection)
            .stream
            .as_ref()
            .and_then(|s| s.peer_addr().ok())
    };
    let socket = shared_socket_record(connection, peer);
    unsafe {
        emit_generic_event(
            server as *const ServerState as usize,
            "connection",
            socket.cast(),
        )
    };
}

/// What `feed_parked_request_body` did. Deliberately not a plain `bool`:
/// the caller must never touch `connection` again after `ConnectionClosed`
/// (`finish_connection` frees the `ConnectionState` box itself).
enum ParkedBodyFeed {
    /// No live still-streaming context to feed (no `response_ctx`, or its
    /// body is already complete) -- fall through to the existing
    /// hang-up/streaming-response handling unchanged.
    Nothing,
    /// New bytes were read and delivered; the connection is still alive.
    Fed,
    /// The connection was torn down (EOF, a read error, or the socket was
    /// already gone) -- `connection` must not be used again.
    ConnectionClosed,
}

/// Called from `connection_ready`'s parked-handler branch: if there's a
/// live, still-streaming request context (`response_ctx`, body not yet
/// `body_complete`), reads whatever new bytes are available and delivers
/// them via `sync_request_body_buffer`/`deliver_request_body_listeners`
/// -- this is what lets
/// `request.on("data"/"end", ...)` keep firing for a handler that already
/// returned (or suspended) before the body finished arriving, the same
/// way a genuinely async handler's `response.write`/`end` keeps driving
/// the *response* side from this same parked state. If the delivered
/// `"end"` event makes the handler call `response.end(...)`, that already
/// flows through the ordinary `finish_response`/`rewatch_connection`
/// path unchanged -- `connection_ready`'s own loop picks up the resulting
/// state change (`awaiting_handler` cleared, a response now queued) on
/// its next iteration.
fn feed_parked_request_body(connection_ptr: *mut ConnectionState) -> ParkedBodyFeed {
    let (context, body_complete) = {
        let connection = unsafe { &mut *connection_ptr };
        if (connection.response_ctx.is_null() && !is_dumping_request(connection))
            || connection.body_complete
        {
            return ParkedBodyFeed::Nothing;
        }
        let mut chunk = [0_u8; 4096];
        let mut read_any = false;
        loop {
            let Some(socket) = connection.socket() else {
                finish_connection(connection);
                return ParkedBodyFeed::ConnectionClosed;
            };
            match socket.read(&mut chunk) {
                Ok(0) => {
                    connection.peer_read_closed = true;
                    break;
                }
                Ok(length) => {
                    connection.request.extend_from_slice(&chunk[..length]);
                    read_any = true;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    finish_connection(connection);
                    return ParkedBodyFeed::ConnectionClosed;
                }
            }
        }
        // Genuinely nothing new (the very first read already `WouldBlock`ed):
        // must report `Nothing`, not `Fed` -- `connection_ready`'s caller
        // loops on `Fed` expecting real progress each time, and a nonblocking
        // socket with no new data never blocks on its own, so returning `Fed`
        // here would spin forever with no actual I/O to wait on.
        if !read_any && !connection.peer_read_closed {
            return ParkedBodyFeed::Nothing;
        }
        // Nothing between here and the entry check above can have nulled
        // `response_ctx` (only `finish_connection` does, and that already
        // returned early above).
        let context = connection.response_ctx;
        sync_request_body_buffer(connection, unsafe { context.as_mut() });
        // A malformed chunk in a dumped body drops the socket with nobody parked to notice.
        if connection.client_gone || (connection.peer_read_closed && !connection.body_complete) {
            finish_connection(connection);
            return ParkedBodyFeed::ConnectionClosed;
        }
        refresh_body_deadline(connection);
        (context, connection.body_complete)
    };
    // No mutable ConnectionState or RequestContext borrow spans user code.
    if !context.is_null() {
        deliver_request_body_listeners(body_complete, context);
    }
    if unsafe { (*connection_ptr).retired } {
        ParkedBodyFeed::ConnectionClosed
    } else {
        ParkedBodyFeed::Fed
    }
}

struct ConnectionReadyLease(*mut ConnectionState);
impl ConnectionReadyLease {
    unsafe fn new(connection: *mut ConnectionState) -> Self {
        unsafe { (*connection).ready_depth += 1 };
        Self(connection)
    }
}
impl Drop for ConnectionReadyLease {
    fn drop(&mut self) {
        unsafe {
            let connection = &mut *self.0;
            connection.ready_depth -= 1;
            if connection.ready_depth == 0 && connection.deferred_box_free {
                drop(Box::from_raw(self.0));
            }
        }
    }
}

extern "C" fn connection_ready(context: *mut u8, _events: i16) {
    let connection_ptr = context.cast::<ConnectionState>();
    let _ready_lease = unsafe { ConnectionReadyLease::new(connection_ptr) };
    if unsafe { (*connection_ptr).retired } {
        return;
    }
    unsafe {
        (*connection_ptr).last_activity = Instant::now();
        (*connection_ptr).timeout_fired = false;
    }
    loop {
        if unsafe { (*connection_ptr).events.broken } {
            drop_broken_input(connection_ptr);
            return;
        }
        let parked = unsafe {
            (*connection_ptr).awaiting_handler
                || ((*connection_ptr).streaming && !(*connection_ptr).response_ended)
                || is_dumping_request(&*connection_ptr)
        };
        if parked {
            match feed_parked_request_body(connection_ptr) {
                ParkedBodyFeed::ConnectionClosed => return,
                ParkedBodyFeed::Fed => continue,
                ParkedBodyFeed::Nothing => {}
            }
            let connection = unsafe { &mut *connection_ptr };
            // An `async` handler / streaming response is still in flight.
            // Its `response.write`/`end` drives things from here -- but a
            // A fatal read error abandons the connection. Peer send EOF
            // only stops read watching; queued or later response writes
            // remain valid and detect their own send failures.
            if !connection.client_gone && client_hung_up(connection) {
                mark_client_gone(connection);
            } else if connection.streaming
                && !connection.response_ended
                && !connection.response.is_empty()
            {
                write_response(connection);
            } else if connection.peer_read_closed {
                rewatch_connection(connection, 0);
            }
            return;
        }
        if unsafe { (*connection_ptr).response.is_empty() } && !read_request(connection_ptr) {
            return;
        }
        if unsafe { (*connection_ptr).retired } {
            return;
        }
        // `write_response`, on a fully-sent keep-alive response, drains
        // the request it just answered and leaves any pipelined bytes in
        // `connection.request`. If a whole next request is already
        // buffered, loop and answer it now -- the readable event that
        // would otherwise trigger it may never come. Any other outcome
        // (closed, or still writing) ends this call; note `connection`
        // must not be touched after a `Closed`.
        let connection = unsafe { &mut *connection_ptr };
        match write_response(connection) {
            FlushResult::KeptAlive
                if connection
                    .request
                    .windows(4)
                    .any(|bytes| bytes == b"\r\n\r\n") => {}
            _ => return,
        }
    }
}

/// A connection a `clientError` listener holds: flush what it wrote, drop what arrives, close with the peer.
fn drop_broken_input(connection_ptr: *mut ConnectionState) {
    let connection = unsafe { &mut *connection_ptr };
    if !connection.response.is_empty() {
        write_response(connection);
    }
    let mut chunk = [0_u8; 4096];
    while !connection.retired {
        let Some(stream) = connection.stream.as_mut() else {
            return;
        };
        match stream.read(&mut chunk) {
            Ok(0) => {
                connection.peer_read_closed = true;
                finish_connection(connection);
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return,
            Err(_) => finish_connection(connection),
        }
    }
}

/// Whether `request` (the buffered head, including its trailing blank
/// line) should keep the connection open for another request once this
/// one's response is fully sent. HTTP/1.1 defaults to keep-alive unless
/// the request says `Connection: close`; HTTP/1.0 defaults to close
/// unless it says `Connection: keep-alive`. A `Content-Length`/
/// `Transfer-Encoding` header forces `false` regardless of version --
/// this parser doesn't read a request body at all (a separate,
/// pre-existing limitation), and reusing the connection while unread
/// body bytes are still sitting in the stream would desync every
/// request after this one, which is worse than just not reusing it.
/// Node keeps an HTTP/1.0 connection alive only when the response carries a caller-set `Content-Length`.
/// The body goes out as-is, without chunk framing: an HTTP/1.0 client, or a caller-set `Content-Length`.
fn unframed_body(http10: bool, headers: &[(String, String)]) -> bool {
    http10
        || headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
}

fn http10_keep_alive(connection: &mut ConnectionState, headers: &[(String, String)]) {
    if connection.http10
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("Content-Length"))
    {
        connection.keep_alive = false;
    }
}

fn request_is_http10(head: &[u8]) -> bool {
    let head = String::from_utf8_lossy(head);
    head.lines()
        .next()
        .and_then(|line| line.split_whitespace().next_back())
        .is_some_and(|version| version.eq_ignore_ascii_case("HTTP/1.0"))
}

fn negotiate_keep_alive(request: &str) -> bool {
    let mut lines = request.lines();
    let Some(request_line) = lines.next() else {
        return false;
    };
    let http_1_1 = request_line
        .split_whitespace()
        .next_back()
        .is_some_and(|version| version.eq_ignore_ascii_case("HTTP/1.1"));
    let mut connection_close = false;
    let mut connection_keep_alive = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("Connection") {
            for token in value.trim().split(',') {
                let token = token.trim();
                if token.eq_ignore_ascii_case("close") {
                    connection_close = true;
                } else if token.eq_ignore_ascii_case("keep-alive") {
                    connection_keep_alive = true;
                }
            }
        }
    }
    if http_1_1 {
        !connection_close
    } else {
        connection_keep_alive
    }
}

/// Every `name: value` header line in a request head, lowercased to match
/// Node's own `request.headers` (case-insensitive by the HTTP spec, and
/// Node always exposes it lowercased). A repeated header name keeps only
/// its *last* occurrence -- unlike Node, which joins repeats with `, `
/// (or keeps an array for a handful of special headers) -- a real gap
/// worth closing if a real package is ever found to depend on it, but
/// `getHeader` returning the single most-recently-sent value already
/// covers the overwhelmingly common case of a header sent once.
fn parse_headers(request: &str) -> Vec<(String, String)> {
    let mut lines = request.lines();
    lines.next();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }
    headers
}

/// Node's `request.headers`: lowercased names; a repeated name keeps its first value for the headers Node
/// documents as discard-duplicates, joins `cookie` with `; `, and joins everything else with `, `.
#[cfg(test)]
fn merge_request_headers(raw: &[(String, String)]) -> Vec<(String, String)> {
    merge_request_headers_with(raw, false)
}

/// `join_duplicates` is the server's `joinDuplicateHeaders` option: the discard-duplicates headers are joined too.
fn merge_request_headers_with(
    raw: &[(String, String)],
    join_duplicates: bool,
) -> Vec<(String, String)> {
    const DISCARD_DUPLICATES: &[&str] = &[
        "age",
        "authorization",
        "content-length",
        "content-type",
        "etag",
        "expires",
        "from",
        "host",
        "if-modified-since",
        "if-unmodified-since",
        "last-modified",
        "location",
        "max-forwards",
        "proxy-authorization",
        "referer",
        "retry-after",
        "server",
        "user-agent",
    ];
    let mut merged: Vec<(String, String)> = Vec::new();
    for (name, value) in raw {
        let name = name.to_ascii_lowercase();
        match merged.iter_mut().find(|(key, _)| *key == name) {
            Some(_) if !join_duplicates && DISCARD_DUPLICATES.contains(&name.as_str()) => {}
            // `set-cookie` is the one header kept as an array; its entries are joined by `\n` here and split on read.
            Some((_, existing)) if name == "set-cookie" => {
                existing.push('\n');
                existing.push_str(value);
            }
            Some((_, existing)) => {
                existing.push_str(if name == "cookie" { "; " } else { ", " });
                existing.push_str(value);
            }
            None => merged.push((name, value.clone())),
        }
    }
    merged
}

fn distinct_request_headers(raw: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut distinct: Vec<(String, Vec<String>)> = Vec::new();
    for (name, value) in raw {
        let name = name.to_ascii_lowercase();
        match distinct.iter_mut().find(|(key, _)| *key == name) {
            Some((_, values)) => values.push(value.clone()),
            None => distinct.push((name, vec![value.clone()])),
        }
    }
    distinct
}

/// Parses a complete request head (bytes up to and including `\r\n\r\n`).
fn parse_head(head: &[u8]) -> (String, String, bool, BodyPlan, Vec<(String, String)>) {
    // Node decodes the request line and header values as latin1, not UTF-8.
    let head: String = head.iter().map(|&byte| char::from(byte)).collect();
    let head = head.as_str();
    let mut request_line = head.lines().next().unwrap_or("").split_whitespace();
    let method = request_line.next().unwrap_or("GET").to_string();
    let target = request_line.next().unwrap_or("/").to_string();
    (
        method,
        target,
        negotiate_keep_alive(head),
        parse_body_plan(head),
        parse_headers(head),
    )
}

/// Tries to turn what's currently buffered in `connection.request` into a
/// dispatched request, without reading the socket. Returns `Some(true)`
/// if a request was dispatched, `Some(false)` if the connection was torn
/// down (oversized / malformed), `None` if the head isn't complete yet.
///
/// Unlike the old buffer-then-dispatch model, this dispatches the handler
/// as soon as the *head* is parsed -- real Node invokes the handler before
/// the body has necessarily finished arriving, and delivers it
/// incrementally via `request.on("data"/"end", ...)` as more bytes come
/// off the socket (`sync_request_body_buffer`/`deliver_request_body_
/// listeners`, called both here for
/// whatever's already buffered and again later from `connection_ready` as
/// the rest arrives). Peak memory isn't reduced by this -- the whole body
/// is still accumulated in `connection.request`/`context._raw_body`,
/// bounded by `MAX_REQUEST_BODY` as before -- streaming here is about
/// matching Node's actual timing/API contract, not backpressure.
/// Why a request head is refused before the handler runs (llhttp's strict rules plus Node's own checks).
#[derive(Debug, PartialEq)]
enum Reject {
    /// `400 Bad Request` + `Connection: close` (an llhttp `HPE_*` error).
    BadRequest,
    /// `431 Request Header Fields Too Large` (`HPE_HEADER_OVERFLOW`).
    HeaderTooLarge,
    /// An HTTP/1.1 request without `Host`.
    MissingHost,
}

const KNOWN_METHODS: &[&str] = &[
    "ACL",
    "BIND",
    "CHECKOUT",
    "CONNECT",
    "COPY",
    "DELETE",
    "GET",
    "HEAD",
    "LINK",
    "LOCK",
    "M-SEARCH",
    "MERGE",
    "MKACTIVITY",
    "MKCALENDAR",
    "MKCOL",
    "MOVE",
    "NOTIFY",
    "OPTIONS",
    "PATCH",
    "POST",
    "PROPFIND",
    "PROPPATCH",
    "PURGE",
    "PUT",
    "QUERY",
    "REBIND",
    "REPORT",
    "SEARCH",
    "SOURCE",
    "SUBSCRIBE",
    "TRACE",
    "UNBIND",
    "UNLINK",
    "UNLOCK",
    "UNSUBSCRIBE",
];

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// Scans the buffered request head. `Ok(Some(end))` is a complete, acceptable head ending at `end`; `Ok(None)` needs
/// more bytes; `Err` is a reason to answer with an error and close, found as early as the bytes allow.
fn scan_head(buffer: &[u8], require_host: bool) -> Result<Option<usize>, Reject> {
    let mut start = 0;
    let mut first = true;
    let mut content_lengths = 0;
    let mut has_te = false;
    let mut te_chunked_last = false;
    let mut has_host = false;
    let mut http11 = false;
    loop {
        let Some(newline) = buffer[start..].iter().position(|&byte| byte == b'\n') else {
            return if buffer.len() > MAX_REQUEST_HEAD {
                Err(Reject::HeaderTooLarge)
            } else {
                Ok(None)
            };
        };
        let end = start + newline + 1;
        if end > MAX_REQUEST_HEAD {
            return Err(Reject::HeaderTooLarge);
        }
        if newline == 0 || buffer[start + newline - 1] != b'\r' {
            return Err(Reject::BadRequest);
        }
        let line = &buffer[start..start + newline - 1];
        start = end;
        if first {
            first = false;
            let mut parts = line.split(|&byte| byte == b' ');
            let (Some(method), Some(target), Some(version), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(Reject::BadRequest);
            };
            let method = std::str::from_utf8(method).map_err(|_| Reject::BadRequest)?;
            if !KNOWN_METHODS.contains(&method)
                || target.is_empty()
                || target.iter().any(|&byte| byte <= b' ' || byte == 0x7f)
                || !(version == b"HTTP/1.1" || version == b"HTTP/1.0")
            {
                return Err(Reject::BadRequest);
            }
            http11 = version == b"HTTP/1.1";
            continue;
        }
        if line.is_empty() {
            if content_lengths > 1 || (has_te && (content_lengths > 0 || !te_chunked_last)) {
                return Err(Reject::BadRequest);
            }
            if http11 && require_host && !has_host {
                return Err(Reject::MissingHost);
            }
            return Ok(Some(start));
        }
        if line[0] == b' ' || line[0] == b'\t' {
            return Err(Reject::BadRequest);
        }
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            return Err(Reject::BadRequest);
        };
        let (name, value) = (&line[..colon], &line[colon + 1..]);
        if name.is_empty() || !name.iter().all(|&byte| is_token_byte(byte)) {
            return Err(Reject::BadRequest);
        }
        if value
            .iter()
            .any(|&byte| (byte < b' ' && byte != b'\t') || byte == 0x7f)
        {
            return Err(Reject::BadRequest);
        }
        let name = String::from_utf8_lossy(name).to_ascii_lowercase();
        let value = String::from_utf8_lossy(value)
            .trim_matches([' ', '\t'])
            .to_string();
        match name.as_str() {
            "content-length" => {
                content_lengths += 1;
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(Reject::BadRequest);
                }
            }
            "transfer-encoding" => {
                has_te = true;
                te_chunked_last = value
                    .rsplit(',')
                    .next()
                    .is_some_and(|last| last.trim().eq_ignore_ascii_case("chunked"));
            }
            "host" => has_host = true,
            _ => {}
        }
    }
}

/// The bytes Node writes for a refused request head.
fn rejection_bytes(reject: &Reject) -> Vec<u8> {
    match reject {
        Reject::BadRequest => b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n".to_vec(),
        Reject::HeaderTooLarge => {
            b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n".to_vec()
        }
        Reject::MissingHost => format!(
            "HTTP/1.1 400 Bad Request\r\nConnection: close\r\nDate: {}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            http_date()
        )
        .into_bytes(),
    }
}

/// Answers a refused head and closes: nothing reaches the handler.
fn reject_request(connection_ptr: *mut ConnectionState, reject: &Reject) -> Option<bool> {
    if *reject != Reject::MissingHost {
        let (code, message) = parse_error(unsafe { &(*connection_ptr).request }, reject);
        if emit_client_error(connection_ptr, code, message) {
            return Some(false);
        }
    }
    let connection = unsafe { &mut *connection_ptr };
    connection.response = rejection_bytes(reject);
    connection.written = 0;
    connection.keep_alive = false;
    connection.body_complete = true;
    connection.dispatched = true;
    write_response(connection);
    Some(false)
}

fn try_buffered_request(connection_ptr: *mut ConnectionState) -> Option<bool> {
    {
        let connection = unsafe { &mut *connection_ptr };
        if connection.head_end == 0 {
            // llhttp skips blank lines before the request line.
            let blank = connection
                .request
                .chunks(2)
                .take_while(|pair| *pair == b"\r\n")
                .count()
                * 2;
            connection.request.drain(..blank);
            // `createServer({ requireHostHeader: false })` accepts an HTTP/1.1 request without `Host`.
            let require_host = connection.server.is_null()
                || !server_option_is_off(connection.server as usize, "requireHostHeader");
            match scan_head(&connection.request, require_host) {
                Ok(Some(end)) => connection.head_end = end,
                Ok(None) => return None,
                Err(reject) => return reject_request(connection_ptr, &reject),
            }
            let (_, _, _, body_plan, _) = parse_head(&connection.request[..connection.head_end]);
            connection.body_plan = body_plan;
            if let Some(handled) = try_handover_upgrade(connection_ptr) {
                return Some(handled);
            }
            // Deliberately *not* pre-marking `body_complete` here even for
            // `BodyPlan::None` -- `deliver_request_body_listeners`'s first
            // call (right after dispatch) is the one place that transitions
            // it false -> true *and* sets `connection.consumed` at that same
            // moment; pre-setting it here would make that function's own
            // `if connection.body_complete { return; }` guard skip ever
            // running, leaving `consumed` at 0 forever and the same request
            // bytes stuck in the buffer to be re-parsed (and re-dispatched)
            // indefinitely on every keep-alive reuse.
        }
        // A `Content-Length` past the cap, or a chunked body that grows past
        // it, is refused -- and the connection can't be reused (unread body
        // bytes would desync it), so it's closed outright.
        let body_seen = connection.request.len() - connection.head_end;
        let over_cap = match connection.body_plan {
            BodyPlan::Fixed(length) => length > MAX_REQUEST_BODY,
            BodyPlan::Chunked => body_seen > MAX_REQUEST_BODY,
            BodyPlan::None => false,
        };
        if over_cap {
            finish_connection(connection);
            return Some(false);
        }
        if connection.dispatched {
            // Already running (or finished) -- nothing new to do here; more
            // body bytes for it are delivered by `connection_ready`'s own
            // continuation path instead, not by re-entering this function.
            // Shouldn't be reachable in practice (the surrounding guards
            // already keep `read_request` from being called again once
            // dispatched), but stays safe rather than re-invoking the
            // handler a second time if it ever is.
            return Some(true);
        }
        connection.dispatched = true;
    }
    Some(dispatch_request(connection_ptr))
}

fn read_request(connection_ptr: *mut ConnectionState) -> bool {
    let mut chunk = [0_u8; 4096];
    loop {
        if let Some(dispatched) = try_buffered_request(connection_ptr) {
            return dispatched;
        }
        let connection = unsafe { &mut *connection_ptr };
        if connection.head_end == 0 && connection.request.len() > MAX_REQUEST_HEAD {
            finish_connection(connection);
            return false;
        }
        let Some(socket) = connection.socket() else {
            finish_connection(connection);
            return false;
        };
        match socket.read(&mut chunk) {
            Ok(0) => {
                connection.peer_read_closed = true;
                // A head cut off by the client's FIN is a parse error.
                if connection.head_end == 0
                    && !connection.request.is_empty()
                    && !emit_client_error(connection_ptr, "HPE_INVALID_EOF_STATE", "Parse Error")
                {
                    if let Some(stream) = unsafe { (*connection_ptr).stream.as_mut() } {
                        let _ = stream.write_all(&rejection_bytes(&Reject::BadRequest));
                    }
                }
                finish_connection(unsafe { &mut *connection_ptr });
                return false;
            }
            Ok(length) => {
                if connection.idle_keepalive {
                    // The next request started: its head now has headersTimeout, not the idle window.
                    connection.idle_keepalive = false;
                    connection.head_deadline =
                        unsafe { connection.server.as_ref() }.and_then(|server| {
                            head_timeout(server).map(|window| Instant::now() + window)
                        });
                }
                connection.request.extend_from_slice(&chunk[..length])
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return false,
            Err(error) => {
                report_socket_reset(connection_ptr, &error);
                finish_connection(unsafe { &mut *connection_ptr });
                return false;
            }
        }
    }
}

/// The head and body are both fully in hand: run the handler.
/// (Re-)arms `connection.head_deadline` -- doubling, per its own existing
/// role, as a body-arrival deadline now that the handler may be running
/// (or parked) before the body is complete: `None` (no more read-side
/// timeout needed) once `connection.body_complete`, otherwise a fresh
/// `header_timeout()` from now. Called once right after dispatch (in
/// `run_server_callback`, so even a handler that never touches the body
/// at all -- just `on("data"/"end", ...)` -- still gets a stalled
/// connection cleaned up by `sweep_idle_connections`, the same as a
/// handler that calls `body()`/`bodyHex()`/`bodyBytes()` already does via
/// `block_until_body_complete`'s own independent bound) and again every
/// time `feed_parked_request_body` reads more bytes -- so a slow but
/// still-progressing client keeps getting a fresh window, and only a
/// genuine stall (no bytes at all within one window) is abandoned.
fn refresh_body_deadline(connection: &mut ConnectionState) {
    connection.head_deadline = if connection.body_complete {
        None
    } else {
        match unsafe { connection.server.as_ref() } {
            None => Some(Instant::now() + header_timeout()),
            Some(server) => {
                knob_timeout(server, |s| s.request_timeout).map(|window| Instant::now() + window)
            }
        }
    };
}

/// A server's `headersTimeout`/`requestTimeout`; 0 disables it (`None`), like Node. Only an explicit
/// `THAW_HTTP_HEADER_TIMEOUT_MS` (a test override) still caps it.
fn knob_timeout(server: &ServerState, knob: fn(&Server) -> f64) -> Option<Duration> {
    let record = server.record.load(Ordering::Acquire);
    let ms = if record == 0 {
        // no record yet: the Node defaults
        60000.0
    } else {
        knob(unsafe { &*(record as *const Server) })
    };
    if ms.is_nan() || ms <= 0.0 {
        return None;
    }
    let window = Duration::from_millis(ms as u64);
    Some(match std::env::var_os("THAW_HTTP_HEADER_TIMEOUT_MS") {
        Some(_) => window.min(header_timeout()),
        None => window,
    })
}

/// Window for a request head: the smaller non-zero of `headersTimeout` and `requestTimeout`; `None` when both are 0.
fn head_timeout(server: &ServerState) -> Option<Duration> {
    let headers = knob_timeout(server, |s| s.headers_timeout);
    let request = knob_timeout(server, |s| s.request_timeout);
    match (headers, request) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Idle keep-alive window (`server.keepAliveTimeout`); `None` when 0 (never closes).
fn keep_alive_deadline(connection: &ConnectionState) -> Option<Instant> {
    let record = unsafe { connection.server.as_ref() }
        .map_or(0, |server| server.record.load(Ordering::Acquire));
    let ms = if record == 0 {
        5000.0
    } else {
        unsafe { (*(record as *const Server)).keep_alive_timeout }
    };
    // Node 22 adds a 1 s buffer to the keep-alive window.
    (ms > 0.0).then(|| Instant::now() + Duration::from_millis(ms as u64 + 1000))
}

thread_local! {
    /// Whether the handler finished its response before any request body listener ran (Node runs those later).
    static HANDLER_ENDED_SYNC: Cell<bool> = const { Cell::new(true) };
}

/// Node's default for an `Expect` other than `100-continue`: `417` without running the handler; the connection stays open.
fn respond_expectation_failed(connection_ptr: *mut ConnectionState) -> bool {
    let connection = unsafe { &mut *connection_ptr };
    let tail = &connection.request[connection.head_end..];
    let (done, consumed) = match connection.body_plan {
        BodyPlan::None => (true, 0),
        BodyPlan::Fixed(length) => (tail.len() >= length, length),
        BodyPlan::Chunked => match decode_chunked_body_incremental(tail, 0) {
            Some((_, offset, true)) => (true, offset),
            _ => (false, 0),
        },
    };
    connection.body_complete = done;
    if done {
        connection.consumed = connection.head_end + consumed;
    }
    let spec = ResponseSpec {
        status: 417,
        headers: Vec::new(),
        body: Vec::new(),
        bodyless: false,
        auto_chunked: true,
        chunk_ends: Vec::new(),
        reason: None,
    };
    note_keep_alive_seconds(connection);
    close_bodyless_chunked(connection, &spec);
    connection.response = render_response_for(spec, connection.keep_alive, connection.http10);
    true
}

/// Bytes that follow a body-less request while its handler is still running and cannot begin a request line (a method
/// starts with an uppercase letter): llhttp fails on them at once, so the connection answers 400 and closes.
fn pipelined_bytes_cannot_start_a_request(connection: &ConnectionState) -> bool {
    matches!(connection.body_plan, BodyPlan::None)
        && connection
            .request
            .get(connection.head_end..)
            .and_then(|tail| tail.iter().find(|byte| !matches!(byte, b'\r' | b'\n')))
            .is_some_and(|byte| !byte.is_ascii_uppercase())
}

/// Bytes after a request that said `Connection: close`: llhttp refuses them.
fn request_has_leftover(connection: &ConnectionState) -> bool {
    let tail = &connection.request[connection.head_end..];
    match connection.body_plan {
        BodyPlan::None => !tail.is_empty(),
        BodyPlan::Fixed(length) => tail.len() > length,
        BodyPlan::Chunked => false,
    }
}

fn dispatch_request(connection_ptr: *mut ConnectionState) -> bool {
    let _ready_lease = unsafe { ConnectionReadyLease::new(connection_ptr) };
    let extras: Vec<usize>;
    let checked;
    let (method, target, keep_alive, headers, callback) = {
        let connection = unsafe { &mut *connection_ptr };
        let (method, target, keep_alive, _, headers) =
            parse_head(&connection.request[..connection.head_end]);
        let callback = unsafe { &*connection.server }.callback as *const c_void;
        let expect = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("expect"))
            .map(|(_, value)| value.trim().eq_ignore_ascii_case("100-continue"));
        // `checkContinue` / `checkExpectation` listeners take the request over from the `request` listeners.
        let checks = expect.map_or_else(Vec::new, |is_continue| {
            expect_listeners(connection.server as usize, is_continue)
        });
        let callback = checks
            .first()
            .map_or(callback, |first| *first as *const c_void);
        extras = if checks.is_empty() {
            extra_request_listeners(connection.server as usize)
        } else {
            checks[1..].to_vec()
        };
        checked = !checks.is_empty();
        if expect == Some(true) && !checked {
            // Node's default `checkContinue`: the interim response goes out before the handler runs.
            if let Some(stream) = connection.stream.as_mut() {
                let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            }
        }
        // The head is in and the handler is about to run -- cleared
        // unconditionally here; `run_server_callback` re-arms it as a
        // body-arrival deadline right after, once `sync_request_body_buffer`
        // has determined whether the body is actually complete yet.
        connection.head_deadline = None;
        // Set before running the handler: an `async` handler that suspends
        // won't return through here, and `finish_response` needs the
        // negotiated value when it renders the response later.
        connection.http10 = request_is_http10(&connection.request[..connection.head_end]);
        connection.keep_alive = keep_alive;
        (method, target, keep_alive, headers, callback)
    };
    if !checked
        && headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("expect")
                && !value.trim().eq_ignore_ascii_case("100-continue")
        })
    {
        return respond_expectation_failed(connection_ptr);
    }
    let outcome = run_server_callback(
        callback,
        &method,
        &target,
        &[],
        &headers,
        connection_ptr,
        &extras,
    );
    if unsafe { (*connection_ptr).retired } {
        if let CallbackOutcome::Pending(context) = outcome {
            unsafe {
                (*context).connection = std::ptr::null_mut();
                (*context).abandoned = true;
            }
            PENDING_CONTEXT_FREE.with(|list| list.borrow_mut().push(context));
        }
        return false;
    }
    let connection = unsafe { &mut *connection_ptr };
    if connection.streaming && !connection.client_gone {
        // The handler wrote to `request.socket` itself: those bytes are the answer, nothing is rendered over them.
        if let CallbackOutcome::Pending(context) = outcome {
            connection.response_ctx = context;
        }
        return true;
    }
    if connection.events.broken {
        // The answer is now the `clientError` listener's; the handler's is dropped.
        if let CallbackOutcome::Pending(context) = outcome {
            connection.response_ctx = context;
        }
        return false;
    }
    if connection.client_gone {
        // `body()`/`bodyHex()`/`bodyBytes()` can detect EOF or timeout
        // during a synchronous callback. Their close only shuts the socket;
        // the callback still needs this allocation until it returns. If it
        // suspended, hand its context to the ordinary deferred-free path.
        if let CallbackOutcome::Pending(context) = outcome {
            connection.response_ctx = context;
        }
        finish_connection(connection);
        return false;
    }
    match outcome {
        CallbackOutcome::Ready(spec) => {
            if !HANDLER_ENDED_SYNC.with(Cell::get)
                && !connection.keep_alive
                && request_has_leftover(connection)
            {
                // Node answers only after parsing the bytes that follow a `Connection: close` request, so a
                // response finished from an `end` listener loses to the parser error.
                if let Some(stream) = connection.stream.as_mut() {
                    let _ = stream.write_all(&rejection_bytes(&Reject::BadRequest));
                }
                finish_connection(connection);
                return false;
            }
            http10_keep_alive(connection, &spec.headers);
            note_keep_alive_seconds(connection);
            close_bodyless_chunked(connection, &spec);
            connection.response =
                render_response_for(spec, connection.keep_alive, connection.http10);
            true
        }
        CallbackOutcome::Pending(context) => {
            if (!connection.keep_alive && request_has_leftover(connection))
                || pipelined_bytes_cannot_start_a_request(connection)
            {
                // The handler is still running, so Node's parser error wins: 400 and the handler's response is dropped.
                if let Some(stream) = connection.stream.as_mut() {
                    let _ = stream.write_all(&rejection_bytes(&Reject::BadRequest));
                }
                connection.response_ctx = context;
                finish_connection(connection);
                return false;
            }
            park_pending_context(connection, context, keep_alive)
        }
    }
}

/// What `write_response` left the connection in.
enum FlushResult {
    /// The connection was torn down (write error, or a non-keep-alive
    /// response finished) -- `connection` is now freed.
    Closed,
    /// The response was fully sent and the connection reset for the next
    /// request; safe to look for a pipelined follow-up.
    KeptAlive,
    /// Still in progress: a slow client (would-block, re-armed for
    /// writability) or a streamed response waiting on its next chunk.
    Pending,
}

fn write_response(connection: &mut ConnectionState) -> FlushResult {
    if connection.written == 0
        && !connection.informational.is_empty()
        && !connection.response.is_empty()
    {
        let mut head = std::mem::take(&mut connection.informational);
        head.append(&mut connection.response);
        connection.response = head;
    }
    while connection.written < connection.response.len() {
        let Some(stream) = connection.stream.as_mut() else {
            finish_connection(connection);
            return FlushResult::Closed;
        };
        match stream.write(&connection.response[connection.written..]) {
            Ok(0) => {
                finish_connection(connection);
                return FlushResult::Closed;
            }
            Ok(length) => connection.written += length,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return if rewatch_connection(connection, THAW_FD_WRITABLE) {
                    FlushResult::Pending
                } else {
                    FlushResult::Closed
                };
            }
            Err(_) => {
                finish_connection(connection);
                return FlushResult::Closed;
            }
        }
    }
    if connection.streaming && !connection.response_ended {
        // A streamed response with more chunks still to come: everything
        // queued so far is on the wire, so drop it and wait (idle, armed
        // only for readable so the socket isn't spuriously "writable")
        // for the handler's next `write`/`end`.
        connection.response.clear();
        connection.written = 0;
        rewatch_connection(connection, THAW_FD_READABLE);
        return FlushResult::Pending;
    }
    // A response that finished before its own request's body did: closing now would reset the connection under a
    // client still sending, and the remainder is not the next request. Read it off first (`connection_ready` comes
    // back here once the body is in).
    if connection.keep_alive && !connection.body_complete {
        if connection.peer_read_closed {
            finish_connection(connection);
            return FlushResult::Closed;
        }
        refresh_body_deadline(connection);
        return if rewatch_connection(connection, THAW_FD_READABLE) {
            FlushResult::Pending
        } else {
            FlushResult::Closed
        };
    }
    if connection.keep_alive {
        // Reuse the connection instead of closing it: drain the request
        // just answered and reset the per-request fields for the next
        // one. `connection_ready` decides whether to read or write purely
        // from `response.is_empty()`, so clearing it here is what makes
        // the next readiness event re-enter `read_request`.
        //
        // Pipelining is supported: bytes past this request (a client's
        // already-sent next request) stay in `connection.request` and
        // `connection_ready` loops straight into them; responses still go
        // out in request order because each is fully sent before the
        // next request is read.
        free_response_context(connection);
        connection
            .request
            .drain(..connection.consumed.min(connection.request.len()));
        connection.consumed = 0;
        connection.response.clear();
        connection.written = 0;
        connection.awaiting_handler = false;
        connection.streaming = false;
        connection.response_ended = false;
        connection.head_end = 0;
        connection.body_plan = BodyPlan::None;
        connection.body_scan_offset = 0;
        connection.body_complete = false;
        connection.dispatched = false;
        if connection.peer_read_closed
            && !connection
                .request
                .windows(4)
                .any(|bytes| bytes == b"\r\n\r\n")
        {
            finish_connection(connection);
            return FlushResult::Closed;
        }
        // Waiting for the next request now: the read-side timeout applies
        // again (doubling as a keep-alive idle timeout).
        if connection.request.is_empty() {
            connection.head_deadline = keep_alive_deadline(connection);
            connection.idle_keepalive = true;
        } else {
            // Pipelined bytes of the next request already arrived: its head is on the headersTimeout clock, not idle.
            connection.idle_keepalive = false;
            connection.head_deadline = unsafe { connection.server.as_ref() }
                .and_then(|server| head_timeout(server).map(|window| Instant::now() + window));
        }
        connection.last_activity = Instant::now();
        connection.timeout_fired = false;
        return if rewatch_connection(connection, THAW_FD_READABLE) {
            FlushResult::KeptAlive
        } else {
            FlushResult::Closed
        };
    }
    finish_connection(connection);
    FlushResult::Closed
}

/// Drops the boxed `RequestContext` a still-in-flight (or just-completed)
/// `async` request left parked on the connection, if any.
fn free_response_context(connection: &mut ConnectionState) {
    if !connection.response_ctx.is_null() {
        let context = connection.response_ctx;
        connection.response_ctx = std::ptr::null_mut();
        unsafe {
            (*context).connection = std::ptr::null_mut();
            (*context).abandoned = true;
        }
        if unsafe { (*context).delivery_depth } == 0 {
            // Queued `finish`/`close` listeners still read `res.*` through this context.
            deliver_pending_response_events();
            retire_finished_context(unsafe { Box::from_raw(context) });
        } else {
            PENDING_CONTEXT_FREE.with(|list| list.borrow_mut().push(context));
        }
    }
}

thread_local! {
    /// `RequestContext` boxes whose connection was torn down while their
    /// handler was still in flight. The handler may still call back into
    /// `res.*` synchronously as its continuation unwinds; those calls
    /// see `context.connection == null` and no-op. `thaw_http_run_servers`
    /// frees these on its next turn, once that continuation is done.
    static PENDING_CONTEXT_FREE: std::cell::RefCell<Vec<*mut RequestContext>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl RequestContext {
    /// Drops everything heavy and keeps the small fixed shell (records, closures, C strings).
    /// A handler may still call `res.*` from a later timer; the closures live in this box, so it is never
    /// freed (a use-after-free otherwise) and `abandoned` makes those calls no-ops.
    // ponytail: leaks ~1-1.5 KB per request aborted while its handler was pending; the real fix is
    // generation handles with arena-owned closures.
    fn hollow(&mut self) {
        self.state = ResponseState {
            headers: Vec::new(),
            body: Vec::new(),
            ended: self.state.ended,
            wrote: self.state.wrote,
            chunk_ends: Vec::new(),
        };
        self.request_data_listeners = Vec::new();
        self.request_end_listeners = Vec::new();
        self.response_listeners = Vec::new();
        self.request_close_listeners = Vec::new();
    }
}

fn drain_pending_context_frees() {
    deliver_pending_response_events();
    let stale = PENDING_CONTEXT_FREE.with(|list| std::mem::take(&mut *list.borrow_mut()));
    for context in stale {
        if unsafe { (*context).delivery_depth } == 0 {
            unsafe { (*context).hollow() };
        } else {
            PENDING_CONTEXT_FREE.with(|list| list.borrow_mut().push(context));
        }
    }
}

/// Returns `false` if re-registering the fd watch failed and the
/// connection was torn down (so `connection` is now freed).
fn rewatch_connection(connection: &mut ConnectionState, interests: u8) -> bool {
    unsafe { thaw_runtime_unwatch_fd(connection.watcher) };
    connection.watcher = 0;
    let interests = if connection.peer_read_closed {
        interests & !THAW_FD_READABLE
    } else {
        interests
    };
    if interests == 0 {
        return true;
    }
    let Some(fd) = connection.stream.as_ref().map(sock_fd) else {
        finish_connection(connection);
        return false;
    };
    connection.watcher = unsafe {
        thaw_runtime_watch_fd(
            fd,
            interests,
            connection_ready,
            (connection as *mut ConnectionState).cast(),
        )
    };
    if connection.watcher == 0 {
        finish_connection(connection);
        return false;
    }
    true
}

fn finish_connection(connection: &mut ConnectionState) {
    if connection.retired {
        return;
    }
    connection.retired = true;
    untrack_connection(connection);
    if connection.peer_read_closed {
        queue_socket_event(connection, "end", None);
    }
    queue_socket_event(connection, "close", None);
    release_connection_socket(connection as *mut ConnectionState as usize);
    // An `async` handler that hasn't finished still holds a
    // `*mut ConnectionState` and may call `res.*` again as its
    // continuation unwinds -- don't free its `RequestContext` out from
    // under it. Null the back-pointer (so those calls no-op) and defer
    // the free to the next event-loop turn.
    if !connection.response_ctx.is_null() {
        unsafe {
            mark_response_aborted(&mut *connection.response_ctx);
            (*connection.response_ctx).connection = std::ptr::null_mut();
            (*connection.response_ctx).abandoned = true;
        }
        PENDING_CONTEXT_FREE.with(|list| list.borrow_mut().push(connection.response_ctx));
        connection.response_ctx = std::ptr::null_mut();
    }
    if connection.watcher != 0 {
        unsafe { thaw_runtime_unwatch_fd(connection.watcher) };
        connection.watcher = 0;
    }
    ACTIVE_CONNECTIONS.fetch_sub(1, Ordering::AcqRel);
    unsafe { &*connection.server }
        .connections
        .fetch_sub(1, Ordering::AcqRel);
    if connection.ready_depth == 0 {
        unsafe { drop(Box::from_raw(connection as *mut ConnectionState)) };
    } else {
        connection.deferred_box_free = true;
    }
}

#[repr(C)]
struct Server {
    listen: *const NativeClosure,
    listen_with_callback: *const NativeClosure,
    listen_many: *const NativeClosure,
    close: *const NativeClosure,
    close_with_callback: *const NativeClosure,
    on: *const NativeClosure,
    on_error: *const NativeClosure,
    on_upgrade: *const NativeClosure,
    set_should_upgrade: *const NativeClosure,
    listen_with_host_callback: *const NativeClosure,
    address: *const NativeClosure,
    close_all_connections: *const NativeClosure,
    close_idle_connections: *const NativeClosure,
    get_connections: *const NativeClosure,
    ref_: *const NativeClosure,
    unref: *const NativeClosure,
    set_timeout: *const NativeClosure,
    set_timeout_with_callback: *const NativeClosure,
    on_timeout: *const NativeClosure,
    set_number_option: *const NativeClosure,
    once: *const NativeClosure,
    emit: *const NativeClosure,
    remove_listener: *const NativeClosure,
    listener_count: *const NativeClosure,
    add_listener: *const NativeClosure,
    off: *const NativeClosure,
    prepend_listener: *const NativeClosure,
    prepend_once_listener: *const NativeClosure,
    /// Boolean slot is a whole machine word, like `IncomingMessage::complete`.
    listening: u64,
    timeout: f64,
    headers_timeout: f64,
    request_timeout: f64,
    keep_alive_timeout: f64,
    max_headers_count: f64,
    max_requests_per_socket: f64,
    keep_alive_timeout_buffer: f64,
    listen_path_with_callback: *const NativeClosure,
    /// `on('connection', socket => ...)`: the same `server_on`, typed with the socket parameter.
    on_connection: *const NativeClosure,
    /// `on('clientError', (error, socket) => ...)`: the same `server_on`, typed with both parameters.
    on_client_error: *const NativeClosure,
    remove_all_listeners: *const NativeClosure,
}

#[repr(C)]
struct NativeServerAddress {
    address: *const c_char,
    family: *const c_char,
    port: f64,
}

/// Physical layout of `T | null` (presence tag plus payload).
#[repr(C)]
struct NativeNullableAddress {
    present: u8,
    payload: *const NativeServerAddress,
}

/// `server.address()`: `{ address, family, port }` of the bound listener, `null` when not listening.
unsafe extern "C" fn server_address(environment: *const c_void) -> NativeNullableAddress {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let Some(bound) = state
        .listener
        .lock()
        .unwrap()
        .as_ref()
        .and_then(Listener::local_addr)
    else {
        return NativeNullableAddress {
            present: 0,
            payload: std::ptr::null(),
        };
    };
    let object = thaw_arena::thaw_arena_alloc(std::mem::size_of::<NativeServerAddress>(), 8)
        .cast::<NativeServerAddress>();
    if object.is_null() {
        return NativeNullableAddress {
            present: 0,
            payload: std::ptr::null(),
        };
    }
    // ponytail: the two small strings are never freed; add arena ownership if address() is polled hot.
    object.write(NativeServerAddress {
        address: thaw_arena::owned_string(bound.ip().to_string()),
        family: thaw_arena::owned_string(if bound.is_ipv4() { "IPv4" } else { "IPv6" }),
        port: f64::from(bound.port()),
    });
    NativeNullableAddress {
        present: 1,
        payload: object,
    }
}

unsafe extern "C" fn server_listen(environment: *const c_void, port: f64) -> *const c_void {
    listen_on(environment, "127.0.0.1", port)
}

/// Node's `listen` returns the server: the native record this closure belongs to.
fn server_record(state: &ServerState) -> *const c_void {
    state.record.load(Ordering::Acquire) as *const c_void
}

unsafe fn listen_on(environment: *const c_void, host: &str, port: f64) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    if !port.is_finite() || port < 0.0 || port > u16::MAX as f64 {
        fail_server_listen(
            state,
            "Port should be >= 0 and < 65536".into(),
            "ERR_SOCKET_BAD_PORT".into(),
            port,
        );
        return server_record(state);
    }
    let listener = match TcpListener::bind((host, port as u16)) {
        Ok(listener) => listener,
        Err(error) => {
            let (message, code) = if error.kind() == std::io::ErrorKind::AddrInUse {
                (
                    format!("listen EADDRINUSE: address already in use {host}:{port}"),
                    "EADDRINUSE".to_string(),
                )
            } else {
                let message = format!("listen failed: {error}");
                (message.clone(), message)
            };
            fail_server_listen(state, message, code, port);
            return server_record(state);
        }
    };
    if listener.set_nonblocking(true).is_err() {
        fail_server_listen(
            state,
            "failed to configure non-blocking listener".into(),
            "ERR_SERVER_LISTEN".into(),
            port,
        );
        return server_record(state);
    }
    start_listening(state, Listener::Tcp(listener), port)
}

/// `server.listen(path)`: a numeric string is a port (and `listen(undefined)` any free port), as in Node; anything
/// else is a unix socket path.
unsafe extern "C" fn server_listen_path_with_callback(
    environment: *const c_void,
    path: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    add_event_listener(&state.listening_listeners, callback, true);
    let path = string_from_ptr(path);
    if let Ok(port) = path.parse::<f64>() {
        return server_listen(environment, port);
    }
    if path.is_empty() || path == "undefined" || path == "null" {
        return server_listen(environment, 0.0);
    }
    listen_on_path(state, path)
}

#[cfg(unix)]
unsafe fn listen_on_path(state: &ServerState, path: String) -> *const c_void {
    let bound = std::os::unix::net::UnixListener::bind(&path)
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener));
    match bound {
        Ok(listener) => start_listening(state, Listener::Unix(listener, path), -1.0),
        Err(error) => {
            let (message, code) = if error.kind() == std::io::ErrorKind::AddrInUse {
                (
                    format!("listen EADDRINUSE: address already in use {path}"),
                    "EADDRINUSE".to_string(),
                )
            } else {
                let message = format!("listen failed: {error}");
                (message.clone(), message)
            };
            fail_server_listen(state, message, code, -1.0);
            server_record(state)
        }
    }
}

#[cfg(windows)]
unsafe fn listen_on_path(state: &ServerState, path: String) -> *const c_void {
    let message = format!("listen on a pipe path is not supported: {path}");
    fail_server_listen(state, message.clone(), message, -1.0);
    server_record(state)
}

unsafe fn start_listening(state: &ServerState, listener: Listener, port: f64) -> *const c_void {
    state.closed.store(false, Ordering::Release);
    let fd = listener.fd();
    *state.listener.lock().unwrap() = Some(listener);
    let old_watcher = state.watcher.swap(0, Ordering::AcqRel);
    if old_watcher != 0 {
        thaw_runtime_unwatch_fd(old_watcher);
    }
    let watcher = thaw_runtime_watch_fd(
        fd,
        THAW_FD_READABLE,
        server_listener_ready,
        (state as *const ServerState).cast_mut().cast(),
    );
    if watcher == 0 {
        fail_server_listen(
            state,
            "failed to register listener with event loop".into(),
            "ERR_SERVER_LISTEN".into(),
            port,
        );
        return server_record(state);
    }
    state.watcher.store(watcher, Ordering::Release);
    if UNREFED_SERVERS
        .lock()
        .unwrap()
        .contains(&(state as *const ServerState as usize))
    {
        thaw_runtime_fd_watcher_set_ref(watcher, false);
    }
    state.pending_listening.store(true, Ordering::Release);
    register_server(state);
    server_record(state)
}

unsafe extern "C" fn server_listen_with_callback(
    environment: *const c_void,
    port: f64,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    add_event_listener(&state.listening_listeners, callback, true);
    server_listen(environment, port)
}

unsafe extern "C" fn server_listen_with_host_callback(
    environment: *const c_void,
    port: f64,
    host: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    add_event_listener(&state.listening_listeners, callback, true);
    listen_on(environment, &string_from_ptr(host), port)
}

fn fail_server_listen(state: &ServerState, message: String, code: String, port: f64) {
    state.closed.store(true, Ordering::Release);
    state.pending_errors.lock().unwrap().push(ServerError {
        message,
        code,
        port,
    });
    *state.listener.lock().unwrap() = None;
    register_server(state);
}

unsafe extern "C" fn server_listen_many(
    environment: *const c_void,
    port: f64,
    count: f64,
) -> *const c_char {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let count = if count.is_finite() && count >= 0.0 {
        count as usize
    } else {
        0
    };
    state.closed.store(false, Ordering::Release);
    CString::new(run_server_many(port, state, count))
        .unwrap_or_default()
        .into_raw()
}

fn set_listening(state: &ServerState, on: bool) {
    let record = state.record.load(Ordering::Acquire) as *mut Server;
    if !record.is_null() {
        unsafe { (*record).listening = on as u64 };
    }
}

/// Closes this server's connections: only the idle keep-alive ones, or every one.
fn close_server_connections(state: &ServerState, idle_only: bool) {
    let tracked: Vec<usize> = tracked_connections().lock().unwrap().clone();
    for address in tracked {
        let connection = unsafe { &mut *(address as *mut ConnectionState) };
        if !std::ptr::eq(connection.server, state) {
            continue;
        }
        let idle = !connection.awaiting_handler
            && !connection.dispatched
            && !connection.streaming
            && connection.response_ctx.is_null()
            && connection.request.is_empty()
            && connection.response.is_empty();
        if !idle_only || idle {
            finish_connection(connection);
        }
    }
}

unsafe extern "C" fn server_close_all_connections(environment: *const c_void) -> bool {
    let closure = &*(environment as *const NativeClosure);
    close_server_connections(&*(closure.context as *const ServerState), false);
    true
}

unsafe extern "C" fn server_close_idle_connections(environment: *const c_void) -> bool {
    let closure = &*(environment as *const NativeClosure);
    close_server_connections(&*(closure.context as *const ServerState), true);
    true
}

/// `server.getConnections(cb)`: `cb("", count)`; the error slot is an empty string (Node passes null).
unsafe extern "C" fn server_get_connections(
    environment: *const c_void,
    callback: *const c_void,
) -> bool {
    if callback.is_null() {
        return false;
    }
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let count = state.connections.load(Ordering::Acquire) as f64;
    type Callback = unsafe extern "C" fn(*const c_void, *const c_char, f64);
    let code = *(callback as *const *const c_void);
    let callback_fn: Callback = std::mem::transmute(code);
    callback_fn(callback, c"".as_ptr(), count);
    true
}

/// Servers on which `unref()` was called (keyed by `ServerState` address): their listener does not keep the loop alive.
static UNREFED_SERVERS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

unsafe fn server_set_ref(environment: *const c_void, referenced: bool) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let key = state as *const ServerState as usize;
    {
        let mut unrefed = UNREFED_SERVERS.lock().unwrap();
        unrefed.retain(|entry| *entry != key);
        if !referenced {
            unrefed.push(key);
        }
    }
    let watcher = state.watcher.load(Ordering::Acquire);
    if watcher != 0 {
        thaw_runtime_fd_watcher_set_ref(watcher, referenced);
    }
    server_record(state)
}

unsafe extern "C" fn server_ref(environment: *const c_void) -> *const c_void {
    server_set_ref(environment, true)
}

unsafe extern "C" fn server_unref(environment: *const c_void) -> *const c_void {
    server_set_ref(environment, false)
}

/// `http.createServer({ keepAliveTimeout, headersTimeout, ... })`: a numeric (or 0/1 boolean) option.
/// The timeouts take effect now; every option is kept in `SERVER_OPTIONS` (keyed by `ServerState` address).
// ponytail: options without behaviour yet (maxHeaderSize, noDelay, ...) are only retained here.
static SERVER_OPTIONS: Mutex<Vec<(usize, String, f64)>> = Mutex::new(Vec::new());

/// Whether `createServer({ name: false })` was given explicitly for the server whose state is at `state`.
fn server_option_is_off(state: usize, name: &str) -> bool {
    SERVER_OPTIONS
        .lock()
        .map(|table| {
            table
                .iter()
                .rev()
                .find(|(owner, key, _)| *owner == state && key == name)
                .is_some_and(|(_, _, value)| *value == 0.0)
        })
        .unwrap_or(false)
}

/// Whether `createServer({ name: true })` was given for the server whose state is at `state`.
fn server_flag_option(state: usize, name: &str) -> bool {
    SERVER_OPTIONS
        .lock()
        .map(|table| {
            table
                .iter()
                .rev()
                .find(|(owner, key, _)| *owner == state && key == name)
                .is_some_and(|(_, _, value)| *value != 0.0)
        })
        .unwrap_or(false)
}

unsafe extern "C" fn server_set_number_option(
    environment: *const c_void,
    name: *const c_char,
    value: f64,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let name = string_from_ptr(name);
    let record = server_record(state) as *mut Server;
    match name.as_str() {
        "keepAliveTimeout" => (*record).keep_alive_timeout = value,
        "keepAliveTimeoutBuffer" => (*record).keep_alive_timeout_buffer = value,
        "headersTimeout" => (*record).headers_timeout = value,
        "requestTimeout" => {
            (*record).request_timeout = value;
            // Node: headersTimeout defaults to min(60000, requestTimeout) when it was not given itself (so a
            // requestTimeout of 0 also disables the header timeout).
            let headers_given = SERVER_OPTIONS.lock().is_ok_and(|table| {
                table.iter().any(|(state_id, option, _)| {
                    *state_id == closure.context as usize && option == "headersTimeout"
                })
            });
            if !headers_given {
                (*record).headers_timeout = value.min(60000.0);
            }
        }
        "timeout" => (*record).timeout = value,
        _ => {}
    }
    if let Ok(mut table) = SERVER_OPTIONS.lock() {
        table.push((closure.context as usize, name, value));
    }
    record as *const c_void
}

/// `server.on('timeout', (socket) => ...)`.
unsafe extern "C" fn server_on_timeout(
    environment: *const c_void,
    _event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    add_event_listener(&state.timeout_listeners, callback, false);
    server_record(state)
}

/// `server.setTimeout(ms)`: the per-socket inactivity limit; returns the server.
unsafe extern "C" fn server_set_timeout(environment: *const c_void, ms: f64) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let record = server_record(state);
    (*(record as *mut Server)).timeout = ms.max(0.0);
    record
}

unsafe extern "C" fn server_set_timeout_with_callback(
    environment: *const c_void,
    ms: f64,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    add_event_listener(&state.timeout_listeners, callback, false);
    server_set_timeout(environment, ms)
}

unsafe extern "C" fn server_close(environment: *const c_void) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    close_server_state(state);
    server_record(state)
}

unsafe extern "C" fn server_close_with_callback(
    environment: *const c_void,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let running = !state.closed.load(Ordering::Acquire) && state.listener.lock().unwrap().is_some();
    if running {
        add_event_listener(&state.close_listeners, callback, true);
    } else if !callback.is_null() {
        let (error, frame) = crate::http_glue::coded_error_json(
            "Error",
            "ERR_SERVER_NOT_RUNNING",
            "Server is not running.",
        );
        PENDING_RESPONSE_EVENTS.with(|queue| {
            queue.borrow_mut().push(RequestListener::with_json_arg(
                callback as usize,
                error as usize,
                frame,
            ))
        });
    }
    close_server_state(state);
    server_record(state)
}

/// `server.on(event, listener)` returns the server (Node's EventEmitter contract), whether or not the event is known.
unsafe extern "C" fn server_on(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    match string_from_ptr(event).as_str() {
        "listening" => add_event_listener(&state.listening_listeners, callback, false),
        "close" => add_event_listener(&state.close_listeners, callback, false),
        "timeout" => add_event_listener(&state.timeout_listeners, callback, false),
        other => add_generic_listener(closure.context as usize, other, callback, false),
    }
    server_record(state)
}

/// `(ServerState address, event, callback, once)`: listeners of events the native server never raises itself
/// (`checkContinue`, `connection`, user events); `server.emit(event)` runs them.
static SERVER_EVENTS: Mutex<Vec<(usize, String, usize, bool)>> = Mutex::new(Vec::new());

fn add_generic_listener(state: usize, event: &str, callback: *const c_void, once: bool) {
    if callback.is_null() {
        return;
    }
    thaw_arena::replace_reference(state, 0, callback as usize);
    if let Ok(mut table) = SERVER_EVENTS.lock() {
        table.push((state, event.to_string(), callback as usize, once));
    }
}

/// `server.once(event, cb)`.
unsafe extern "C" fn server_once(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    match string_from_ptr(event).as_str() {
        "listening" => add_event_listener(&state.listening_listeners, callback, true),
        "close" => add_event_listener(&state.close_listeners, callback, true),
        other => add_generic_listener(closure.context as usize, other, callback, true),
    }
    server_record(state)
}

/// `server.emit(event)`: runs the listeners registered for `event` without arguments; true when there were any.
unsafe extern "C" fn server_emit(environment: *const c_void, event: *const c_char) -> bool {
    let closure = &*(environment as *const NativeClosure);
    emit_generic_event(
        closure.context as usize,
        &string_from_ptr(event),
        std::ptr::null(),
    )
}

/// Runs the generic listeners `owner` (a `ServerState` address) registered for `event`; true when there were any.
/// `argument` is the socket record of a `connection` event; zero-argument listeners ignore it.
unsafe fn emit_generic_event(owner: usize, event: &str, argument: *const c_void) -> bool {
    let callbacks: Vec<usize> = match SERVER_EVENTS.lock() {
        Ok(mut table) => {
            let found: Vec<usize> = table
                .iter()
                .filter(|(state, name, _, _)| *state == owner && name == event)
                .map(|(_, _, callback, _)| *callback)
                .collect();
            table.retain(|(state, name, _, once)| !(*state == owner && name == event && *once));
            found
        }
        Err(_) => Vec::new(),
    };
    let roots: Vec<_> = callbacks
        .iter()
        .map(|callback| thaw_arena::ArenaRoot::new(*callback))
        .collect();
    for callback in &callbacks {
        type Callback = unsafe extern "C" fn(*const c_void, *const c_void);
        let callback = *callback as *const c_void;
        let code = *(callback as *const *const c_void);
        let callback_fn: Callback = std::mem::transmute(code);
        callback_fn(callback, argument);
        thaw_runtime_callback_exception_check();
    }
    drop(roots);
    !callbacks.is_empty()
}

/// `server.removeListener(event, cb)`.
unsafe extern "C" fn server_remove_listener(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let event = string_from_ptr(event);
    if let Ok(mut table) = SERVER_EVENTS.lock() {
        if let Some(at) = table.iter().position(|(owner, name, registered, _)| {
            *owner == closure.context as usize && *name == event && *registered == callback as usize
        }) {
            table.remove(at);
        }
    }
    server_record(state)
}

/// `server.removeAllListeners(event)`. The `createServer(listener)` argument stays, as it does for `listenerCount`.
unsafe extern "C" fn server_remove_all_listeners(
    environment: *const c_void,
    event: *const c_char,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let owner = closure.context as usize;
    let event = string_from_ptr(event);
    match event.as_str() {
        "listening" => state.listening_listeners.lock().unwrap().clear(),
        "close" => state.close_listeners.lock().unwrap().clear(),
        "timeout" => state.timeout_listeners.lock().unwrap().clear(),
        "error" => state.error_listeners.lock().unwrap().clear(),
        "request" => REQUEST_LISTENERS
            .lock()
            .unwrap()
            .retain(|entry| entry.0 != owner),
        "checkContinue" | "checkExpectation" => EXPECT_LISTENERS
            .lock()
            .unwrap()
            .retain(|entry| entry.0 != owner || entry.1 != (event == "checkContinue")),
        "upgrade" | "connect" => UPGRADE_LISTENERS
            .lock()
            .unwrap()
            .retain(|entry| entry.0 != owner || entry.1 != (event == "connect")),
        _ => {}
    }
    SERVER_EVENTS
        .lock()
        .unwrap()
        .retain(|entry| entry.0 != owner || entry.1 != event);
    server_record(state)
}

/// `server.listenerCount(event)`.
unsafe extern "C" fn server_listener_count(
    environment: *const c_void,
    event: *const c_char,
) -> f64 {
    let closure = &*(environment as *const NativeClosure);
    let event = string_from_ptr(event);
    let owner = closure.context as usize;
    let state = &*(closure.context as *const ServerState);
    let count = |listeners: &Mutex<Vec<EventListener>>| listeners.lock().unwrap().len();
    // ponytail: the `createServer(listener)` argument is not counted; it needs telling apart from the
    // compiler's stand-in for an absent one.
    let registered = match event.as_str() {
        "listening" => count(&state.listening_listeners),
        "close" => count(&state.close_listeners),
        "timeout" => count(&state.timeout_listeners),
        "error" => count(&state.error_listeners),
        "request" => extra_request_listeners(owner).len(),
        "checkContinue" => expect_listeners(owner, true).len(),
        "checkExpectation" => expect_listeners(owner, false).len(),
        "upgrade" | "connect" => UPGRADE_LISTENERS.lock().map_or(0, |table| {
            table
                .iter()
                .filter(|(at, connect, _)| *at == owner && *connect == (event == "connect"))
                .count()
        }),
        _ => 0,
    };
    let generic = SERVER_EVENTS.lock().map_or(0, |table| {
        table
            .iter()
            .filter(|(at, name, _, _)| *at == owner && *name == event)
            .count()
    });
    (registered + generic) as f64
}

unsafe extern "C" fn server_on_error(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    if string_from_ptr(event) == "error" {
        add_event_listener(&state.error_listeners, callback, false);
    }
    server_record(state)
}

fn close_server_state(state: &ServerState) -> bool {
    let was_open = !state.closed.swap(true, Ordering::AcqRel);
    if was_open {
        state.close_requested.store(true, Ordering::Release);
    }
    set_listening(state, false);
    // Node's `server.close()` also drops idle keep-alive connections.
    close_server_connections(state, true);
    let watcher = state.watcher.swap(0, Ordering::AcqRel);
    if watcher != 0 {
        unsafe { thaw_runtime_unwatch_fd(watcher) };
    }
    was_open
}

/// Node-shaped constructor slice: returns an object with `listen(port)`.
#[no_mangle]
pub extern "C" fn createServer(callback: *const c_void) -> *const c_void {
    if callback.is_null() {
        return std::ptr::null();
    }
    let state = Box::into_raw(Box::new(ServerState {
        callback: callback as usize,
        closed: AtomicBool::new(false),
        listener: Mutex::new(None),
        watcher: AtomicU64::new(0),
        connections: AtomicUsize::new(0),
        listening_listeners: Mutex::new(Vec::new()),
        close_listeners: Mutex::new(Vec::new()),
        timeout_listeners: Mutex::new(Vec::new()),
        error_listeners: Mutex::new(Vec::new()),
        pending_listening: AtomicBool::new(false),
        pending_errors: Mutex::new(Vec::new()),
        close_requested: AtomicBool::new(false),
        record: AtomicUsize::new(0),
    }));
    let listen = Box::into_raw(Box::new(NativeClosure::new(
        server_listen as *const c_void,
        state.cast(),
    )));
    let listen_many = Box::into_raw(Box::new(NativeClosure::new(
        server_listen_many as *const c_void,
        state.cast(),
    )));
    let listen_with_callback = Box::into_raw(Box::new(NativeClosure::new(
        server_listen_with_callback as *const c_void,
        state.cast(),
    )));
    let close = Box::into_raw(Box::new(NativeClosure::new(
        server_close as *const c_void,
        state.cast(),
    )));
    let close_with_callback = Box::into_raw(Box::new(NativeClosure::new(
        server_close_with_callback as *const c_void,
        state.cast(),
    )));
    let on = Box::into_raw(Box::new(NativeClosure::new(
        server_on as *const c_void,
        state.cast(),
    )));
    let on_error = Box::into_raw(Box::new(NativeClosure::new(
        server_on_error as *const c_void,
        state.cast(),
    )));
    let on_upgrade = Box::into_raw(Box::new(NativeClosure::new(
        server_on_upgrade as *const c_void,
        state.cast(),
    )));
    let set_should_upgrade = Box::into_raw(Box::new(NativeClosure::new(
        server_set_should_upgrade as *const c_void,
        state.cast(),
    )));
    let listen_with_host_callback = Box::into_raw(Box::new(NativeClosure::new(
        server_listen_with_host_callback as *const c_void,
        state.cast(),
    )));
    let address = Box::into_raw(Box::new(NativeClosure::new(
        server_address as *const c_void,
        state.cast(),
    )));
    let extra = |function: *const c_void| {
        let closure = Box::into_raw(Box::new(NativeClosure::new(function, state.cast())));
        thaw_arena::replace_reference(closure as usize, 0, state as usize);
        closure as *const NativeClosure
    };
    let close_all_connections = extra(server_close_all_connections as *const c_void);
    let close_idle_connections = extra(server_close_idle_connections as *const c_void);
    let get_connections = extra(server_get_connections as *const c_void);
    let ref_ = extra(server_ref as *const c_void);
    let unref = extra(server_unref as *const c_void);
    let set_timeout = extra(server_set_timeout as *const c_void);
    let set_timeout_with_callback = extra(server_set_timeout_with_callback as *const c_void);
    let on_timeout = extra(server_on_timeout as *const c_void);
    let set_number_option = extra(server_set_number_option as *const c_void);
    let once = extra(server_once as *const c_void);
    let emit = extra(server_emit as *const c_void);
    let remove_listener = extra(server_remove_listener as *const c_void);
    let listener_count = extra(server_listener_count as *const c_void);
    let add_listener = extra(server_on as *const c_void);
    let off = extra(server_remove_listener as *const c_void);
    let prepend_listener = extra(server_on as *const c_void);
    let prepend_once_listener = extra(server_once as *const c_void);
    let listen_path_with_callback = extra(server_listen_path_with_callback as *const c_void);
    let on_connection = extra(server_on as *const c_void);
    let on_client_error = extra(server_on as *const c_void);
    let remove_all_listeners = extra(server_remove_all_listeners as *const c_void);
    let server = Box::into_raw(Box::new(Server {
        listen,
        listen_with_callback,
        listen_many,
        close,
        close_with_callback,
        on,
        on_error,
        on_upgrade,
        set_should_upgrade,
        listen_with_host_callback,
        address,
        close_all_connections,
        close_idle_connections,
        get_connections,
        ref_,
        unref,
        set_timeout,
        set_timeout_with_callback,
        on_timeout,
        set_number_option,
        once,
        emit,
        remove_listener,
        listener_count,
        add_listener,
        off,
        prepend_listener,
        prepend_once_listener,
        listening: 0,
        timeout: 0.0,
        headers_timeout: 60000.0,
        request_timeout: 300000.0,
        keep_alive_timeout: 5000.0,
        max_headers_count: 0.0,
        max_requests_per_socket: 0.0,
        keep_alive_timeout_buffer: 1000.0,
        listen_path_with_callback,
        on_connection,
        on_client_error,
        remove_all_listeners,
    }));
    unsafe { (*state).record.store(server as usize, Ordering::Release) };
    // The server record is never freed (it lives as long as the program), but its address must count as an owner.
    thaw_arena::register_external_allocation(server as usize, std::mem::size_of::<Server>());
    let state_address = state as usize;
    thaw_arena::replace_reference(server as usize, 0, state_address);
    for closure in [
        listen,
        listen_with_callback,
        listen_many,
        close,
        close_with_callback,
        on,
        on_error,
        on_upgrade,
        set_should_upgrade,
        listen_with_host_callback,
        address,
        close_all_connections as *mut NativeClosure,
        close_idle_connections as *mut NativeClosure,
        get_connections as *mut NativeClosure,
        ref_ as *mut NativeClosure,
        unref as *mut NativeClosure,
        set_timeout as *mut NativeClosure,
        set_timeout_with_callback as *mut NativeClosure,
        on_timeout as *mut NativeClosure,
        set_number_option as *mut NativeClosure,
        once as *mut NativeClosure,
        emit as *mut NativeClosure,
        remove_listener as *mut NativeClosure,
        listener_count as *mut NativeClosure,
        add_listener as *mut NativeClosure,
        off as *mut NativeClosure,
        prepend_listener as *mut NativeClosure,
        prepend_once_listener as *mut NativeClosure,
        listen_path_with_callback as *mut NativeClosure,
        on_connection as *mut NativeClosure,
        on_client_error as *mut NativeClosure,
        remove_all_listeners as *mut NativeClosure,
    ] {
        thaw_arena::replace_reference(closure as usize, 0, state_address);
    }
    thaw_arena::replace_reference(state_address, 0, callback as usize);
    unsafe {
        thaw_arena::replace_reference(
            state_address,
            0,
            &(*state).listening_listeners as *const Mutex<Vec<EventListener>> as usize,
        );
        thaw_arena::replace_reference(
            state_address,
            0,
            &(*state).close_listeners as *const Mutex<Vec<EventListener>> as usize,
        );
        thaw_arena::replace_reference(
            state_address,
            0,
            &(*state).error_listeners as *const Mutex<Vec<EventListener>> as usize,
        );
        thaw_arena::replace_reference(
            state_address,
            0,
            &(*state).timeout_listeners as *const Mutex<Vec<EventListener>> as usize,
        );
    }
    server.cast()
}

/// `(ServerState address, callback)` for `server.on('request', cb)`: run after the `createServer` listener for every request.
static REQUEST_LISTENERS: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn extra_request_listeners(state: usize) -> Vec<usize> {
    REQUEST_LISTENERS
        .lock()
        .map(|table| {
            table
                .iter()
                .filter(|(owner, _)| *owner == state)
                .map(|(_, callback)| *callback)
                .collect()
        })
        .unwrap_or_default()
}

/// `server.on('request', (request, response) => ...)` on a typed server lowers to
/// `__thaw_serverOnRequest(server.__thaw_setNumberOption, cb)`: the record's closures all carry the server's
/// state, and an FFI argument of record type would be flattened field by field, so one closure stands for it.
#[no_mangle]
pub unsafe extern "C" fn __thaw_serverOnRequest(
    handle: *const c_void,
    callback: *const c_void,
) -> *const c_void {
    if handle.is_null() || callback.is_null() {
        return std::ptr::null();
    }
    let closure = &*(handle as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    thaw_arena::replace_reference(closure.context as usize, 0, callback as usize);
    if let Ok(mut table) = REQUEST_LISTENERS.lock() {
        table.push((closure.context as usize, callback as usize));
    }
    server_record(state)
}

/// `shouldUpgradeCallback` of each server created with an options object, keyed by `ServerState` address.
// ponytail: side tables so `ServerState` (built in many tests) keeps its shape.
static SHOULD_UPGRADE: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
/// `(ServerState address, is_continue, callback)` for `server.on('checkContinue' | 'checkExpectation', cb)`.
static EXPECT_LISTENERS: Mutex<Vec<(usize, bool, usize)>> = Mutex::new(Vec::new());

fn expect_listeners(state: usize, is_continue: bool) -> Vec<usize> {
    EXPECT_LISTENERS
        .lock()
        .map(|table| {
            table
                .iter()
                .filter(|(owner, kind, _)| *owner == state && *kind == is_continue)
                .map(|(_, _, callback)| *callback)
                .collect()
        })
        .unwrap_or_default()
}

/// Like `__thaw_serverOnRequest`, for the `Expect` events.
#[no_mangle]
pub unsafe extern "C" fn __thaw_serverOnExpect(
    handle: *const c_void,
    is_continue: bool,
    callback: *const c_void,
) -> *const c_void {
    if handle.is_null() || callback.is_null() {
        return std::ptr::null();
    }
    let closure = &*(handle as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    thaw_arena::replace_reference(closure.context as usize, 0, callback as usize);
    if let Ok(mut table) = EXPECT_LISTENERS.lock() {
        table.push((closure.context as usize, is_continue, callback as usize));
    }
    server_record(state)
}

/// `(ServerState address, is_connect_event, callback)` for `server.on('upgrade' | 'connect', cb)`.
static UPGRADE_LISTENERS: Mutex<Vec<(usize, bool, usize)>> = Mutex::new(Vec::new());

/// `http.createServer({ shouldUpgradeCallback }, listener)` lowers to `createServer(listener).__thaw_setShouldUpgrade(cb)`.
unsafe extern "C" fn server_set_should_upgrade(
    environment: *const c_void,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    if !callback.is_null() {
        thaw_arena::replace_reference(closure.context as usize, 0, callback as usize);
        if let Ok(mut table) = SHOULD_UPGRADE.lock() {
            table.push((closure.context as usize, callback as usize));
        }
    }
    server_record(state)
}

unsafe extern "C" fn server_on_upgrade(
    environment: *const c_void,
    event: *const c_char,
    callback: *const c_void,
) -> *const c_void {
    let closure = &*(environment as *const NativeClosure);
    let state = &*(closure.context as *const ServerState);
    let connect = string_from_ptr(event) == "connect";
    thaw_arena::replace_reference(closure.context as usize, 0, callback as usize);
    if let Ok(mut table) = UPGRADE_LISTENERS.lock() {
        table.push((closure.context as usize, connect, callback as usize));
    }
    server_record(state)
}

/// An `Upgrade` request (or `CONNECT`) with a listener (and an accepting `shouldUpgradeCallback`):
/// the connection leaves the native server, its fd and the bytes after the head go to the listeners.
/// `None` = serve it as an ordinary request.
fn try_handover_upgrade(connection_ptr: *mut ConnectionState) -> Option<bool> {
    let connection = unsafe { &mut *connection_ptr };
    let state_key = connection.server as usize;
    let (method, target, _, _, headers) = parse_head(&connection.request[..connection.head_end]);
    let connect = method == "CONNECT";
    let upgrade = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("upgrade"))
        && headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("connection")
                && value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        });
    if !connect && !upgrade {
        return None;
    }
    let listeners: Vec<usize> = UPGRADE_LISTENERS
        .lock()
        .ok()?
        .iter()
        .filter(|(state, is_connect, _)| *state == state_key && *is_connect == connect)
        .map(|(_, _, callback)| *callback)
        .collect();
    let should_upgrade = if connect {
        None
    } else {
        SHOULD_UPGRADE
            .lock()
            .ok()?
            .iter()
            .find(|(state, _)| *state == state_key)
            .map(|(_, callback)| *callback)
    };
    let mut request = RequestContext::new(&method, &target, &[], &headers, connection_ptr);
    let accepted = match should_upgrade {
        Some(callback) => unsafe {
            type Accept = unsafe extern "C" fn(*const c_void, *const IncomingMessage) -> u8;
            let code = *(callback as *const *const c_void);
            let accept: Accept = std::mem::transmute(code);
            let request_ptr: *const IncomingMessage = &request.request;
            let accepted = accept(callback as *const c_void, request_ptr) & 1 == 1;
            thaw_runtime_callback_exception_check();
            accepted
        },
        None => !listeners.is_empty(),
    };
    // A CONNECT is never an ordinary request: without a listener its socket is destroyed, like an accepted upgrade.
    if !accepted && !connect {
        return None;
    }
    if listeners.is_empty() {
        // Node destroys the socket when nothing listens for an accepted upgrade.
        finish_connection(connection);
        return Some(false);
    }
    let head_hex: String = connection.request[connection.head_end..]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let Some(stream) = connection.stream.take() else {
        finish_connection(connection);
        return Some(false);
    };
    let Some(fd) = adopt_stream_fd(stream) else {
        finish_connection(connection);
        return Some(false);
    };
    connection.events.listeners.clear();
    finish_connection(connection);
    request.connection = std::ptr::null_mut();
    // ponytail: the request record is leaked; the listener may keep it indefinitely.
    let request = Box::leak(request);
    type Listener = unsafe extern "C" fn(*const c_void, *const IncomingMessage, f64, *const c_char);
    // ponytail: the fd is adopted once, so only the first listener runs; share the thaw-js socket for more.
    if let Some(&callback) = listeners.first() {
        let head = thaw_arena::owned_string(head_hex).cast_const();
        unsafe {
            let code = *(callback as *const *const c_void);
            let listener: Listener = std::mem::transmute(code);
            listener(
                callback as *const c_void,
                &request.request,
                f64::from(fd),
                head,
            );
            thaw_runtime_callback_exception_check();
        }
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_closure_layout_matches_compiled_closures() {
        // Compiled closures keep the thaw-js this-entry at offset 8 and captures from 16.
        assert_eq!(std::mem::offset_of!(NativeClosure, this_entry), 8);
        assert_eq!(std::mem::offset_of!(NativeClosure, context), 16);
        let closure = NativeClosure::new(std::ptr::null(), std::ptr::null_mut());
        assert!(closure.this_entry.is_null());
    }

    // Unrun regression: HTTP bytes support the common sparse-array handle ABI.
    #[test]
    fn http_bytes_handle_supports_presence_updates() {
        let handle = native_bytes_from_slice(&[7, 9]);
        assert!(!handle.is_null());
        unsafe {
            assert!(handle.add(8).cast::<*mut u8>().read().is_null());
            assert_eq!(native_bytes_to_vec(handle), vec![7, 9]);
            assert_eq!(
                thaw_runtime::thaw_array_delete_property(handle, c"0".as_ptr()),
                1
            );
            let presence = handle.add(8).cast::<*mut u8>().read();
            assert!(!presence.is_null());
            assert_eq!(presence.cast::<u64>().read(), 2);
            assert_eq!(presence.add(8).read(), 0);
            assert_eq!(presence.add(9).read(), 1);
        }
    }

    fn dormant_event_server() -> Box<ServerState> {
        Box::new(ServerState {
            callback: 0,
            closed: AtomicBool::new(true),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(0),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(true),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        })
    }

    fn allocate_test_server_callback() -> *mut u8 {
        let callback = thaw_arena::thaw_arena_alloc(8, std::mem::align_of::<usize>());
        assert!(!callback.is_null());
        unsafe { callback.write_bytes(0, 8) };
        callback
    }

    fn assert_test_callback_reclaimed(callback: usize) {
        assert!(!thaw_arena::contains_allocation(callback));
    }

    fn assert_test_callback_live(callback: usize) {
        assert!(thaw_arena::contains_allocation(callback));
    }

    fn allocate_test_event_callback(code: *const c_void, context: *mut c_void) -> *const c_void {
        let callback = thaw_arena::thaw_arena_alloc(
            std::mem::size_of::<NativeClosure>(),
            std::mem::align_of::<NativeClosure>(),
        )
        .cast::<NativeClosure>();
        assert!(!callback.is_null());
        unsafe { callback.write(NativeClosure::new(code, context)) };
        callback.cast()
    }

    // One socket object per connection: a server answering one request per connection must not keep them all.
    #[test]
    fn closed_connection_socket_is_freed_once_nothing_points_at_it() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            thaw_arena::arm_reclaim();
            let pointer = std::ptr::dangling_mut::<ConnectionState>();
            let connection = pointer as usize;
            let record = shared_socket_record(pointer, None) as usize;
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::contains_allocation(record), "open connection");
            let held = thaw_arena::ArenaRoot::new(record);
            release_connection_socket(connection);
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::contains_allocation(record), "still held");
            drop(held);
            thaw_arena::thaw_arena_reset();
            assert!(!thaw_arena::contains_allocation(record));
        })
        .join()
        .unwrap();
    }

    // `leak` hands out arena-owned Json boxes once resets are armed: the one `undefined` every socket record shares
    // must be a plain heap box, or the first reset frees it under the cached pointer.
    #[test]
    fn shared_socket_undefined_json_is_not_freed_by_an_arena_reset() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            thaw_arena::arm_reclaim();
            let shared = crate::http_glue::shared_undefined_json();
            assert!(crate::json::arena_owned_json_root_token(shared).is_none());
            thaw_arena::thaw_arena_reset();
            assert_eq!(crate::http_glue::shared_undefined_json(), shared);
            assert!(crate::json::arena_owned_json_root_token(shared).is_none());
        })
        .join()
        .unwrap();
    }

    #[test]
    fn server_box_owner_keeps_primary_handler_until_server_handle_drops() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let callback = allocate_test_server_callback();
            let server = createServer(callback.cast());
            let owner = thaw_arena::ArenaRoot::new(server as usize);

            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(callback as usize);

            drop(owner);
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(callback as usize);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn extracted_server_method_keeps_primary_handler_until_method_drops() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let callback = allocate_test_server_callback();
            let server = createServer(callback.cast()).cast::<Server>();
            let method = unsafe { (*server).on };
            let owner = thaw_arena::ArenaRoot::new(method as usize);

            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(callback as usize);

            drop(owner);
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(callback as usize);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn active_server_registry_root_releases_after_closed_server_drains() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let callback = allocate_test_server_callback();
            let server = createServer(callback.cast()).cast::<Server>();
            let state = unsafe { &*((*(*server).listen).context as *const ServerState) };
            let servers = Mutex::new(Vec::new());
            register_server_in(&servers, state);

            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(callback as usize);

            state.closed.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&servers), (true, false));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(callback as usize);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn generated_server_owner_survives_close_and_can_relisten() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let callback = allocate_test_server_callback();
            let server_box = createServer(callback.cast());
            let server = server_box.cast::<Server>();
            let state = unsafe { &*((*(*server).listen).context as *const ServerState) };
            let owner = thaw_arena::ArenaRoot::new(server_box as usize);
            let servers = Mutex::new(Vec::new());
            register_server_in(&servers, state);

            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(callback as usize);

            state.closed.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&servers), (true, false));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(callback as usize);

            state.closed.store(false, Ordering::Release);
            register_server_in(&servers, state);
            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(callback as usize);

            drop(owner);
            state.closed.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&servers), (true, false));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(callback as usize);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn active_server_roots_are_pruned_per_registry() {
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let first_callback = allocate_test_server_callback();
            let first_server = createServer(first_callback.cast()).cast::<Server>();
            let first_state =
                unsafe { &*((*(*first_server).listen).context as *const ServerState) };
            let first_registry = Mutex::new(Vec::new());
            register_server_in(&first_registry, first_state);
            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(first_callback as usize);

            let second_callback = allocate_test_server_callback();
            let second_server = createServer(second_callback.cast()).cast::<Server>();
            let second_state =
                unsafe { &*((*(*second_server).listen).context as *const ServerState) };
            let second_registry = Mutex::new(Vec::new());
            register_server_in(&second_registry, second_state);
            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(first_callback as usize);
            assert_test_callback_live(second_callback as usize);

            first_state.closed.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&first_registry), (true, false));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(first_callback as usize);
            assert_test_callback_live(second_callback as usize);

            second_state.closed.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&second_registry), (true, false));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(second_callback as usize);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn server_event_snapshot_roots_once_duplicates_through_reentry() {
        struct Probe {
            first: AtomicUsize,
            later: AtomicUsize,
            first_calls: AtomicUsize,
            later_calls: AtomicUsize,
            first_live_during_reset: AtomicBool,
            later_live_during_reset: AtomicBool,
            error: AtomicUsize,
            error_calls: AtomicUsize,
            error_live_during_reset: AtomicBool,
        }
        unsafe extern "C" fn first_callback(environment: *const c_void) {
            let callback = &*(environment as *const NativeClosure);
            let probe = &*(callback.context as *const Probe);
            if probe.first_calls.fetch_add(1, Ordering::AcqRel) == 0 {
                thaw_arena::thaw_arena_reset();
                probe.first_live_during_reset.store(
                    thaw_arena::contains_allocation(probe.first.load(Ordering::Acquire)),
                    Ordering::Release,
                );
                probe.later_live_during_reset.store(
                    thaw_arena::contains_allocation(probe.later.load(Ordering::Acquire)),
                    Ordering::Release,
                );
            }
        }
        unsafe extern "C" fn later_callback(environment: *const c_void) {
            let callback = &*(environment as *const NativeClosure);
            let probe = &*(callback.context as *const Probe);
            probe.later_calls.fetch_add(1, Ordering::AcqRel);
        }
        unsafe extern "C" fn error_callback(
            environment: *const c_void,
            _error: *const NativeServerError,
        ) {
            let callback = &*(environment as *const NativeClosure);
            let probe = &*(callback.context as *const Probe);
            probe.error_calls.fetch_add(1, Ordering::AcqRel);
            thaw_arena::thaw_arena_reset();
            probe.error_live_during_reset.store(
                thaw_arena::contains_allocation(probe.error.load(Ordering::Acquire)),
                Ordering::Release,
            );
        }

        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let primary = allocate_test_server_callback();
            let primary_setup_root = thaw_arena::ArenaRoot::new(primary as usize);
            let server_box = createServer(primary.cast());
            let server = server_box.cast::<Server>();
            let state = unsafe { &*((*(*server).listen).context as *const ServerState) };
            let server_setup_root = thaw_arena::ArenaRoot::new(server_box as usize);
            // Move event closures into distinct arena generations while the
            // temporary roots keep the factory graph alive during setup.
            thaw_arena::thaw_arena_reset();
            let probe = Probe {
                first: AtomicUsize::new(0),
                later: AtomicUsize::new(0),
                first_calls: AtomicUsize::new(0),
                later_calls: AtomicUsize::new(0),
                first_live_during_reset: AtomicBool::new(false),
                later_live_during_reset: AtomicBool::new(false),
                error: AtomicUsize::new(0),
                error_calls: AtomicUsize::new(0),
                error_live_during_reset: AtomicBool::new(false),
            };
            let first = allocate_test_event_callback(
                first_callback as *const c_void,
                (&probe as *const Probe).cast_mut().cast(),
            );
            probe.first.store(first as usize, Ordering::Release);
            add_event_listener(&state.listening_listeners, first, true);
            add_event_listener(&state.listening_listeners, first, false);
            let servers = Mutex::new(Vec::new());
            register_server_in(&servers, state);
            drop(server_setup_root);
            drop(primary_setup_root);

            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(primary as usize);
            assert_test_callback_live(first as usize);

            let later = allocate_test_event_callback(
                later_callback as *const c_void,
                (&probe as *const Probe).cast_mut().cast(),
            );
            probe.later.store(later as usize, Ordering::Release);
            add_event_listener(&state.listening_listeners, later, true);
            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(primary as usize);
            assert_test_callback_live(first as usize);
            assert_test_callback_live(later as usize);

            state.pending_listening.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&servers), (false, false));
            assert_eq!(probe.first_calls.load(Ordering::Acquire), 2);
            assert_eq!(probe.later_calls.load(Ordering::Acquire), 1);
            assert!(probe.first_live_during_reset.load(Ordering::Acquire));
            assert!(probe.later_live_during_reset.load(Ordering::Acquire));

            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(primary as usize);
            assert_test_callback_live(first as usize);
            assert_test_callback_reclaimed(later as usize);

            let error = allocate_test_event_callback(
                error_callback as *const c_void,
                (&probe as *const Probe).cast_mut().cast(),
            );
            probe.error.store(error as usize, Ordering::Release);
            add_event_listener(&state.error_listeners, error, false);
            state.pending_errors.lock().unwrap().push(ServerError {
                message: "owner probe".into(),
                code: "OWNER_PROBE".into(),
                port: 0.0,
            });
            assert_eq!(dispatch_server_events(&servers), (false, false));
            assert_eq!(probe.error_calls.load(Ordering::Acquire), 1);
            assert!(probe.error_live_during_reset.load(Ordering::Acquire));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_live(error as usize);

            state.closed.store(true, Ordering::Release);
            assert_eq!(dispatch_server_events(&servers), (true, false));
            thaw_arena::thaw_arena_reset();
            assert_test_callback_reclaimed(primary as usize);
            assert_test_callback_reclaimed(first as usize);
            assert_test_callback_reclaimed(error as usize);
        })
        .join()
        .unwrap();
    }

    // Unrun regression: both listening and error callbacks can register a
    // server. A nonblocking lock probe reports the former deadlock instead
    // of letting the old implementation hang the test process.
    #[test]
    fn listening_and_error_events_can_register_another_server() {
        struct Probe {
            servers: *const Mutex<Vec<usize>>,
            second: *const ServerState,
            lock_was_free: std::cell::Cell<bool>,
            calls: std::cell::Cell<usize>,
        }
        unsafe extern "C" fn on_event(environment: *const c_void) {
            let closure = &*(environment as *const NativeClosure);
            let probe = &*(closure.context as *const Probe);
            probe.calls.set(probe.calls.get() + 1);
            let unlocked = (*probe.servers).try_lock().is_ok();
            probe.lock_was_free.set(unlocked);
            if unlocked {
                register_server_in(&*probe.servers, probe.second);
            }
        }
        unsafe extern "C" fn on_error(
            environment: *const c_void,
            _error: *const NativeServerError,
        ) {
            on_event(environment);
        }

        for error_event in [false, true] {
            let servers = Mutex::new(Vec::new());
            let first = dormant_event_server();
            let second = dormant_event_server();
            let probe = Box::new(Probe {
                servers: &servers,
                second: &*second,
                lock_was_free: std::cell::Cell::new(false),
                calls: std::cell::Cell::new(0),
            });
            let callback = Box::new(NativeClosure::new(
                if error_event {
                    on_error as *const c_void
                } else {
                    on_event as *const c_void
                },
                (&*probe as *const Probe).cast_mut().cast(),
            ));
            let listener = EventListener {
                callback: (&*callback as *const NativeClosure) as usize,
                once: true,
            };
            if error_event {
                first.pending_listening.store(false, Ordering::Release);
                first.pending_errors.lock().unwrap().push(ServerError {
                    message: "probe".into(),
                    code: "PROBE".into(),
                    port: 0.0,
                });
                first.error_listeners.lock().unwrap().push(listener);
            } else {
                first.listening_listeners.lock().unwrap().push(listener);
            }
            register_server_in(&servers, &*first);
            assert_eq!(dispatch_server_events(&servers), (false, true));
            assert!(probe.lock_was_free.get());
            assert_eq!(probe.calls.get(), 1);
            assert_eq!(dispatch_server_events(&servers), (true, false));
        }
    }

    // Unrun regression: a close callback can reopen its own server and queue
    // a new error. The new event must be handled before the event loop polls.
    #[test]
    fn close_event_can_reopen_and_queue_error_before_poll() {
        struct Probe {
            servers: *const Mutex<Vec<usize>>,
            server: *const ServerState,
            lock_was_free: std::cell::Cell<bool>,
            error_calls: std::cell::Cell<usize>,
        }
        unsafe extern "C" fn on_close(environment: *const c_void) {
            let closure = &*(environment as *const NativeClosure);
            let probe = &*(closure.context as *const Probe);
            let unlocked = (*probe.servers).try_lock().is_ok();
            probe.lock_was_free.set(unlocked);
            if unlocked {
                (*probe.server).closed.store(false, Ordering::Release);
                (*probe.server)
                    .pending_errors
                    .lock()
                    .unwrap()
                    .push(ServerError {
                        message: "reopened".into(),
                        code: "REOPEN".into(),
                        port: 0.0,
                    });
                register_server_in(&*probe.servers, probe.server);
            }
        }
        unsafe extern "C" fn on_error(
            environment: *const c_void,
            _error: *const NativeServerError,
        ) {
            let closure = &*(environment as *const NativeClosure);
            let probe = &*(closure.context as *const Probe);
            probe.error_calls.set(probe.error_calls.get() + 1);
        }
        let servers = Mutex::new(Vec::new());
        let first = dormant_event_server();
        first.pending_listening.store(false, Ordering::Release);
        first.close_requested.store(true, Ordering::Release);
        let probe = Box::new(Probe {
            servers: &servers,
            server: &*first,
            lock_was_free: std::cell::Cell::new(false),
            error_calls: std::cell::Cell::new(0),
        });
        let context = (&*probe as *const Probe).cast_mut().cast();
        let close_callback = Box::new(NativeClosure::new(on_close as *const c_void, context));
        let error_callback = Box::new(NativeClosure::new(on_error as *const c_void, context));
        first.close_listeners.lock().unwrap().push(EventListener {
            callback: (&*close_callback as *const NativeClosure) as usize,
            once: true,
        });
        first.error_listeners.lock().unwrap().push(EventListener {
            callback: (&*error_callback as *const NativeClosure) as usize,
            once: true,
        });
        register_server_in(&servers, &*first);
        assert_eq!(dispatch_server_events(&servers), (false, true));
        assert!(probe.lock_was_free.get());
        assert_eq!(dispatch_server_events(&servers), (false, false));
        assert_eq!(probe.error_calls.get(), 1);
        first.closed.store(true, Ordering::Release);
        assert_eq!(dispatch_server_events(&servers), (true, false));
    }

    // Unrun regression: body() sees a truncated fixed body/peer EOF inside a
    // synchronous handler. The handler and its caller must finish before the
    // connection box is freed; res.end after the failure is a safe no-op.
    #[test]
    fn body_eof_defers_connection_free_until_synchronous_handler_returns() {
        thread_local! {
            static HANDLER_COMPLETED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
            static PARTIAL_BODY_SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        unsafe extern "C" fn callback(
            _environment: *const c_void,
            request: *const IncomingMessage,
            response: *mut ServerResponse,
        ) {
            let body = (*request).body;
            let read: unsafe extern "C" fn(*const c_void) -> *const c_char =
                std::mem::transmute((*body).code);
            let partial = read(body.cast());
            PARTIAL_BODY_SEEN.with(|seen| seen.set(string_from_ptr(partial) == "a"));
            response_end((*response).end.cast(), c"ignored".as_ptr());
            HANDLER_COMPLETED.with(|completed| completed.set(true));
        }

        HANDLER_COMPLETED.with(|completed| completed.set(false));
        PARTIAL_BODY_SEEN.with(|seen| seen.set(false));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let callback = Box::new(NativeClosure::new(
            callback as *const c_void,
            std::ptr::null_mut(),
        ));
        let server = Box::new(ServerState {
            callback: (&*callback as *const NativeClosure) as usize,
            closed: AtomicBool::new(false),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(1),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(false),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        });
        let head = b"POST /body HTTP/1.1\r\nContent-Length: 5\r\n\r\n";
        let mut request = head.to_vec();
        request.push(b'a');
        let connection = Box::into_raw(Box::new(ConnectionState {
            stream: Some(stream),
            peer_read_closed: false,
            server: &*server,
            request,
            response: Vec::new(),
            informational: Vec::new(),
            written: 0,
            watcher: 0,
            keep_alive: false,
            http10: false,
            awaiting_handler: false,
            response_ctx: std::ptr::null_mut(),
            streaming: false,
            response_ended: false,
            head_deadline: None,
            head_end: head.len(),
            body_plan: BodyPlan::Fixed(5),
            consumed: 0,
            body_scan_offset: 0,
            body_complete: false,
            dispatched: true,
            client_gone: false,
            ready_depth: 0,
            retired: false,
            last_activity: Instant::now(),
            idle_keepalive: false,
            timeout_fired: false,
            socket_timeout: None,
            socket_timeout_cbs: Vec::new(),
            events: ConnectionEvents::default(),
            deferred_box_free: false,
        }));
        track_connection(connection);
        ACTIVE_CONNECTIONS.fetch_add(1, Ordering::AcqRel);
        assert!(!dispatch_request(connection));
        assert!(HANDLER_COMPLETED.with(|completed| completed.get()));
        assert!(PARTIAL_BODY_SEEN.with(|seen| seen.get()));
        assert_eq!(server.connections.load(Ordering::Acquire), 0);
        drain_pending_context_frees();
    }

    #[test]
    fn arena_request_listener_is_rooted_until_context_drop() {
        std::thread::spawn(|| {
            unsafe extern "C" fn on_data(environment: *const c_void, _chunk: *mut u8) {
                let closure = &*(environment as *const NativeClosure);
                (*(closure.context as *const AtomicUsize)).fetch_add(1, Ordering::AcqRel);
            }
            thaw_arena::thaw_arena_enable_tracing();
            let calls = AtomicUsize::new(0);
            let callback = thaw_arena::thaw_arena_alloc(
                std::mem::size_of::<NativeClosure>(),
                std::mem::align_of::<NativeClosure>(),
            )
            .cast::<NativeClosure>();
            assert!(!callback.is_null());
            unsafe {
                callback.write(NativeClosure::new(
                    on_data as *const c_void,
                    &calls as *const AtomicUsize as *mut c_void,
                ))
            };
            let context_ptr = Box::into_raw(RequestContext::new(
                "POST",
                "/",
                b"a",
                &[],
                std::ptr::null_mut(),
            ));
            assert!(unsafe {
                request_add_listener(
                    (*context_ptr).request.on.cast(),
                    c"data".as_ptr(),
                    callback.cast(),
                )
            });
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::contains_allocation(callback as usize));
            assert!(!thaw_arena::was_reclaimed(callback as usize));
            unsafe { (*context_ptr)._raw_body.push(b'b') };
            deliver_request_body_listeners(false, context_ptr);
            assert_eq!(calls.load(Ordering::Acquire), 1);
            unsafe { drop(Box::from_raw(context_ptr)) };
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::was_reclaimed(callback as usize));

            let foreign_calls = AtomicUsize::new(0);
            let foreign = NativeClosure::new(
                on_data as *const c_void,
                &foreign_calls as *const AtomicUsize as *mut c_void,
            );
            let context_ptr = Box::into_raw(RequestContext::new(
                "POST",
                "/",
                b"x",
                &[],
                std::ptr::null_mut(),
            ));
            assert!(unsafe {
                request_add_listener(
                    (*context_ptr).request.on.cast(),
                    c"data".as_ptr(),
                    (&foreign as *const NativeClosure).cast(),
                )
            });
            thaw_arena::thaw_arena_reset();
            deliver_request_body_listeners(false, context_ptr);
            assert_eq!(foreign_calls.load(Ordering::Acquire), 1);
            unsafe { drop(Box::from_raw(context_ptr)) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn arena_end_listener_releases_its_root_after_once_delivery() {
        std::thread::spawn(|| {
            unsafe extern "C" fn on_end(environment: *const c_void) {
                let closure = &*(environment as *const NativeClosure);
                (*(closure.context as *const AtomicUsize)).fetch_add(1, Ordering::AcqRel);
            }
            thaw_arena::thaw_arena_enable_tracing();
            let calls = AtomicUsize::new(0);
            let callback = thaw_arena::thaw_arena_alloc(
                std::mem::size_of::<NativeClosure>(),
                std::mem::align_of::<NativeClosure>(),
            )
            .cast::<NativeClosure>();
            assert!(!callback.is_null());
            unsafe {
                callback.write(NativeClosure::new(
                    on_end as *const c_void,
                    &calls as *const AtomicUsize as *mut c_void,
                ))
            };
            let context_ptr = Box::into_raw(RequestContext::new(
                "POST",
                "/",
                b"",
                &[],
                std::ptr::null_mut(),
            ));
            assert!(unsafe {
                request_add_listener(
                    (*context_ptr).request.on.cast(),
                    c"end".as_ptr(),
                    callback.cast(),
                )
            });
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::contains_allocation(callback as usize));
            assert!(!thaw_arena::was_reclaimed(callback as usize));
            deliver_request_body_events(unsafe { &mut *context_ptr });
            assert_eq!(calls.load(Ordering::Acquire), 1);
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::was_reclaimed(callback as usize));
            deliver_request_body_events(unsafe { &mut *context_ptr });
            assert_eq!(calls.load(Ordering::Acquire), 1);
            unsafe { drop(Box::from_raw(context_ptr)) };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn arena_data_listener_snapshot_and_deferred_free_keep_roots() {
        struct Probe {
            context: *mut RequestContext,
            second: *const c_void,
            first_calls: AtomicUsize,
            second_calls: AtomicUsize,
            registered: AtomicBool,
            first_retained: AtomicBool,
            second_retained: AtomicBool,
        }
        unsafe extern "C" fn second(environment: *const c_void, _chunk: *mut u8) {
            let closure = &*(environment as *const NativeClosure);
            (*(closure.context as *const Probe))
                .second_calls
                .fetch_add(1, Ordering::AcqRel);
        }
        unsafe extern "C" fn first(environment: *const c_void, _chunk: *mut u8) {
            let closure = &*(environment as *const NativeClosure);
            let probe = &*(closure.context as *const Probe);
            if probe.first_calls.fetch_add(1, Ordering::AcqRel) == 0 {
                probe.registered.store(
                    request_add_listener(
                        (*probe.context).request.on.cast(),
                        c"data".as_ptr(),
                        probe.second,
                    ),
                    Ordering::Release,
                );
                PENDING_CONTEXT_FREE.with(|list| list.borrow_mut().push(probe.context));
                drain_pending_context_frees();
                let still_in_delivery = (*probe.context).delivery_depth > 0;
                thaw_arena::thaw_arena_reset();
                probe.first_retained.store(
                    still_in_delivery
                        && thaw_arena::contains_allocation(environment as usize)
                        && !thaw_arena::was_reclaimed(environment as usize),
                    Ordering::Release,
                );
                probe.second_retained.store(
                    thaw_arena::contains_allocation(probe.second as usize)
                        && !thaw_arena::was_reclaimed(probe.second as usize),
                    Ordering::Release,
                );
            }
        }
        std::thread::spawn(|| {
            thaw_arena::thaw_arena_enable_tracing();
            let first_callback = thaw_arena::thaw_arena_alloc(
                std::mem::size_of::<NativeClosure>(),
                std::mem::align_of::<NativeClosure>(),
            )
            .cast::<NativeClosure>();
            assert!(!first_callback.is_null());
            unsafe {
                first_callback.write(NativeClosure::new(
                    first as *const c_void,
                    std::ptr::null_mut(),
                ));
            }
            let context_ptr = Box::into_raw(RequestContext::new(
                "POST",
                "/",
                b"a",
                &[],
                std::ptr::null_mut(),
            ));
            assert!(unsafe {
                request_add_listener(
                    (*context_ptr).request.on.cast(),
                    c"data".as_ptr(),
                    first_callback.cast(),
                )
            });
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::contains_allocation(first_callback as usize));
            assert!(!thaw_arena::was_reclaimed(first_callback as usize));

            let second_callback = thaw_arena::thaw_arena_alloc(
                std::mem::size_of::<NativeClosure>(),
                std::mem::align_of::<NativeClosure>(),
            )
            .cast::<NativeClosure>();
            assert!(!second_callback.is_null());
            let probe = Probe {
                context: context_ptr,
                second: second_callback.cast(),
                first_calls: AtomicUsize::new(0),
                second_calls: AtomicUsize::new(0),
                registered: AtomicBool::new(false),
                first_retained: AtomicBool::new(false),
                second_retained: AtomicBool::new(false),
            };
            unsafe {
                first_callback.write(NativeClosure::new(
                    first as *const c_void,
                    &probe as *const Probe as *mut c_void,
                ));
                second_callback.write(NativeClosure::new(
                    second as *const c_void,
                    &probe as *const Probe as *mut c_void,
                ));
            }
            deliver_request_body_listeners(false, context_ptr);
            assert_eq!(probe.first_calls.load(Ordering::Acquire), 1);
            assert_eq!(probe.second_calls.load(Ordering::Acquire), 0);
            assert!(probe.registered.load(Ordering::Acquire));
            assert!(probe.first_retained.load(Ordering::Acquire));
            assert!(probe.second_retained.load(Ordering::Acquire));
            unsafe { (*context_ptr)._raw_body.push(b'b') };
            deliver_request_body_listeners(false, context_ptr);
            assert_eq!(probe.first_calls.load(Ordering::Acquire), 2);
            assert_eq!(probe.second_calls.load(Ordering::Acquire), 1);
            drain_pending_context_frees();
            thaw_arena::thaw_arena_reset();
            assert!(thaw_arena::was_reclaimed(first_callback as usize));
            assert!(thaw_arena::was_reclaimed(second_callback as usize));
        })
        .join()
        .unwrap();
    }

    // Unrun regression: a body listener may register another listener and
    // finish the response. The new listener only sees a later chunk; no
    // borrowed Vec slice or listener iterator survives the first callback.
    #[test]
    fn body_listener_reentry_uses_a_stable_delivery_snapshot() {
        thread_local! {
            static FIRST: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
            static SECOND: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
            static SECOND_CALLBACK: std::cell::Cell<*const c_void> = const {
                std::cell::Cell::new(std::ptr::null())
            };
        }
        unsafe extern "C" fn second(_environment: *const c_void, _chunk: *mut u8) {
            SECOND.with(|calls| calls.set(calls.get() + 1));
        }
        unsafe extern "C" fn first(environment: *const c_void, _chunk: *mut u8) {
            FIRST.with(|calls| calls.set(calls.get() + 1));
            let context = (*(environment as *const NativeClosure)).context as *mut RequestContext;
            if FIRST.with(|calls| calls.get()) == 1 {
                let callback = SECOND_CALLBACK.with(|callback| callback.get());
                assert!(request_add_listener(
                    (*context).request.on.cast(),
                    c"data".as_ptr(),
                    callback
                ));
                assert!(response_end(
                    (*context).response.end.cast(),
                    c"done".as_ptr()
                ));
                PENDING_CONTEXT_FREE.with(|list| list.borrow_mut().push(context));
                drain_pending_context_frees();
            }
        }
        FIRST.with(|calls| calls.set(0));
        SECOND.with(|calls| calls.set(0));
        let context_ptr = Box::into_raw(RequestContext::new(
            "POST",
            "/",
            b"a",
            &[],
            std::ptr::null_mut(),
        ));
        let first_callback = NativeClosure::new(first as *const c_void, context_ptr.cast());
        let second_callback = NativeClosure::new(second as *const c_void, context_ptr.cast());
        SECOND_CALLBACK.with(|slot| slot.set((&second_callback as *const NativeClosure).cast()));
        unsafe {
            (*context_ptr)
                .request_data_listeners
                .push(RequestListener::new(
                    (&first_callback as *const NativeClosure) as usize,
                ))
        };
        deliver_request_body_listeners(false, context_ptr);
        assert_eq!(FIRST.with(|calls| calls.get()), 1);
        assert_eq!(SECOND.with(|calls| calls.get()), 0);
        assert!(unsafe { (*context_ptr).state.ended });
        unsafe { (*context_ptr)._raw_body.push(b'b') };
        deliver_request_body_listeners(true, context_ptr);
        assert_eq!(FIRST.with(|calls| calls.get()), 2);
        assert_eq!(SECOND.with(|calls| calls.get()), 1);
        SECOND_CALLBACK.with(|slot| slot.set(std::ptr::null()));
        drain_pending_context_frees();
    }

    // Unrun regression: response.end from a body listener can fail to
    // re-arm the socket and retire both the connection and parked context.
    // Nested loop cleanup must keep both live until delivery unwinds.
    #[test]
    fn connection_retirement_waits_for_ready_stack() {
        struct Probe {
            context: *mut RequestContext,
            response_ended: AtomicBool,
            listener_retained: AtomicBool,
        }
        unsafe extern "C" fn end_in_data(environment: *const c_void, _chunk: *mut u8) {
            let closure = &*(environment as *const NativeClosure);
            let probe = &*(closure.context as *const Probe);
            let context = probe.context;
            probe.response_ended.store(
                response_end((*context).response.end.cast(), c"done".as_ptr()),
                Ordering::Release,
            );
            drain_pending_context_frees();
            thaw_arena::thaw_arena_reset();
            probe.listener_retained.store(
                thaw_arena::contains_allocation(environment as usize)
                    && !thaw_arena::was_reclaimed(environment as usize),
                Ordering::Release,
            );
        }
        thaw_arena::thaw_arena_enable_tracing();
        let server = Box::new(ServerState {
            callback: 0,
            closed: AtomicBool::new(false),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(1),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(false),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        });
        let connection = Box::into_raw(Box::new(ConnectionState {
            stream: None,
            peer_read_closed: false,
            server: &*server,
            request: Vec::new(),
            response: Vec::new(),
            informational: Vec::new(),
            written: 0,
            watcher: 0,
            keep_alive: false,
            http10: false,
            awaiting_handler: false,
            response_ctx: std::ptr::null_mut(),
            streaming: false,
            response_ended: false,
            head_deadline: None,
            head_end: 0,
            body_plan: BodyPlan::None,
            consumed: 0,
            body_scan_offset: 0,
            body_complete: false,
            dispatched: false,
            client_gone: false,
            ready_depth: 0,
            retired: false,
            last_activity: Instant::now(),
            idle_keepalive: false,
            timeout_fired: false,
            socket_timeout: None,
            socket_timeout_cbs: Vec::new(),
            events: ConnectionEvents::default(),
            deferred_box_free: false,
        }));
        track_connection(connection);
        ACTIVE_CONNECTIONS.fetch_add(1, Ordering::AcqRel);
        let context = Box::into_raw(RequestContext::new("POST", "/", b"a", &[], connection));
        unsafe {
            (*context).resumable = true;
            (*connection).response_ctx = context;
        }
        let probe = Probe {
            context,
            response_ended: AtomicBool::new(false),
            listener_retained: AtomicBool::new(false),
        };
        let callback = thaw_arena::thaw_arena_alloc(
            std::mem::size_of::<NativeClosure>(),
            std::mem::align_of::<NativeClosure>(),
        )
        .cast::<NativeClosure>();
        assert!(!callback.is_null());
        unsafe {
            callback.write(NativeClosure::new(
                end_in_data as *const c_void,
                &probe as *const Probe as *mut c_void,
            ));
            assert!(request_add_listener(
                (*context).request.on.cast(),
                c"data".as_ptr(),
                callback.cast(),
            ));
        }
        {
            let _ready = unsafe { ConnectionReadyLease::new(connection) };
            deliver_request_body_listeners(false, context);
            unsafe {
                assert!((*connection).retired);
                assert!((*connection).deferred_box_free);
                finish_connection(&mut *connection);
                assert_eq!((*connection).ready_depth, 1);
            }
            assert_eq!(server.connections.load(Ordering::Acquire), 0);
        }
        drain_pending_context_frees();
        assert!(probe.response_ended.load(Ordering::Acquire));
        assert!(probe.listener_retained.load(Ordering::Acquire));
        thaw_arena::thaw_arena_reset();
        assert!(thaw_arena::was_reclaimed(callback as usize));
    }

    // Node (httpAllowHalfOpen=false): a peer that finishes sending aborts the request even while a response streams.
    #[test]
    fn peer_send_eof_aborts_pending_streamed_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut connection = ConnectionState {
            stream: Some(stream),
            peer_read_closed: false,
            server: std::ptr::null(),
            request: Vec::new(),
            response: Vec::new(),
            informational: Vec::new(),
            written: 0,
            watcher: 0,
            keep_alive: false,
            http10: false,
            awaiting_handler: true,
            response_ctx: std::ptr::null_mut(),
            streaming: true,
            response_ended: false,
            head_deadline: None,
            head_end: 0,
            body_plan: BodyPlan::None,
            consumed: 0,
            body_scan_offset: 0,
            body_complete: true,
            dispatched: true,
            client_gone: false,
            ready_depth: 0,
            retired: false,
            last_activity: Instant::now(),
            idle_keepalive: false,
            timeout_fired: false,
            socket_timeout: None,
            socket_timeout_cbs: Vec::new(),
            events: ConnectionEvents::default(),
            deferred_box_free: false,
        };
        let mut context = RequestContext::new("GET", "/", &[], &[], std::ptr::null_mut());
        connection.response_ctx = &mut *context;
        assert!(client_hung_up(&mut connection));
        assert!(connection.peer_read_closed);
        assert_eq!(context.request.aborted, 1);
        connection.response_ctx = std::ptr::null_mut();
    }

    #[test]
    fn request_records_are_live_object_owners_until_the_context_is_dropped() {
        thaw_arena::thaw_arena_enable_tracing();
        let context = RequestContext::new("GET", "/", &[], &[], std::ptr::null_mut());
        let request = std::ptr::from_ref(&context.request) as usize;
        let response = std::ptr::from_ref(&context.response) as usize;
        let socket = context
            .socket_object
            .as_ref()
            .map(|object| std::ptr::from_ref(&object.record) as usize);
        assert!(thaw_arena::contains_allocation(request));
        assert!(thaw_arena::contains_allocation(response));
        assert!(socket.is_some_and(thaw_arena::contains_allocation));
        drop(context);
        assert!(!thaw_arena::contains_allocation(request));
        assert!(!thaw_arena::contains_allocation(response));
        assert!(!socket.is_some_and(thaw_arena::contains_allocation));
    }

    /// Drops the (time-dependent) `Date:` header line from a rendered head.
    fn without_date(bytes: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(bytes);
        text.split_inclusive("\r\n")
            .filter(|line| !line.starts_with("Date: "))
            .collect::<String>()
            .into_bytes()
    }

    #[test]
    fn dates_and_caller_chunked_bodies_follow_node() {
        assert_eq!(http_date_at(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(http_date_at(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date_at(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
        let response = render_response(
            ResponseSpec {
                status: 200,
                headers: vec![("Transfer-Encoding".into(), "chunked".into())],
                body: b"x".to_vec(),
                bodyless: false,
                auto_chunked: false,
                chunk_ends: Vec::new(),
                reason: None,
            },
            true,
        );
        let text = String::from_utf8(response).unwrap();
        assert!(text.contains("Keep-Alive: timeout=5\r\n"), "{text}");
        assert!(
            text.starts_with("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n")
                && text.ends_with("\r\n\r\n1\r\nx\r\n0\r\n\r\n"),
            "{text}"
        );
        assert!(!text.contains("Content-Length"), "{text}");
        let streamed = String::from_utf8(render_streaming_head(
            200,
            None,
            &[("transfer-encoding".into(), "chunked".into())],
            false,
            false,
        ))
        .unwrap();
        assert_eq!(streamed.matches("ransfer-").count(), 1, "{streamed}");
    }

    #[test]
    fn http10_response_is_close_delimited_unless_the_caller_set_a_length() {
        let spec = |headers: Vec<(&str, &str)>, auto_chunked| ResponseSpec {
            status: 200,
            headers: headers
                .into_iter()
                .map(|(n, v)| (n.into(), v.into()))
                .collect(),
            body: b"hello".to_vec(),
            bodyless: false,
            auto_chunked,
            chunk_ends: Vec::new(),
            reason: None,
        };
        let plain = render_response_for(spec(vec![("X-A", "1")], true), false, true);
        assert_eq!(
            without_date(&plain),
            b"HTTP/1.1 200 OK\r\nX-A: 1\r\nConnection: close\r\n\r\nhello"
        );
        let sized = render_response_for(spec(vec![("Content-Length", "5")], false), true, true);
        assert_eq!(
            without_date(&sized),
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\nhello"
        );
    }

    #[test]
    fn custom_status_message_replaces_the_reason_phrase() {
        let mut spec = ResponseSpec::plain(String::new());
        spec.reason = Some("Custom Msg".into());
        let response = render_response(spec, false);
        assert!(response.starts_with(b"HTTP/1.1 200 Custom Msg\r\n"));
    }

    #[test]
    fn scan_head_refuses_what_llhttp_refuses() {
        let ok = |head: &str| scan_head(head.as_bytes(), true);
        assert_eq!(ok("GET / HTTP/1.1\r\nHost: x\r\n\r\n"), Ok(Some(27)));
        assert_eq!(ok("GET / HTTP/1.1\r\nHost: x\r\n"), Ok(None));
        // `requireHostHeader: false` lets an HTTP/1.1 request without Host through.
        assert_eq!(scan_head(b"GET / HTTP/1.1\r\n\r\n", false), Ok(Some(18)));
        assert_eq!(
            scan_head(b"GET / HTTP/1.1\r\n\r\n", true),
            Err(Reject::MissingHost)
        );
        for bad in [
            "GET\r\n\r\n",
            "GET / HTTP/9.9\r\nHost: x\r\n\r\n",
            "get / HTTP/1.1\r\nHost: x\r\n\r\n",
            "GET / HTTP/1.1\nHost: x\n\n",
            "GET / HTTP/1.1\r\nHost: x\r\nX-F: a\r\n  b\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: x\r\nX-S : a\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: x\r\ngarbage\r\n\r\n",
            "GET / HTTP/1.1\r\nHost: x\r\nX: a\0b\r\n\r\n",
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n",
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: -1\r\n\r\n",
            "POST / HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST / HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: identity\r\n\r\n",
        ] {
            assert_eq!(ok(bad), Err(Reject::BadRequest), "{bad:?}");
        }
        assert_eq!(ok("GET / HTTP/1.1\r\n\r\n"), Err(Reject::MissingHost));
        assert_eq!(ok("GET / HTTP/1.0\r\n\r\n"), Ok(Some(18)));
        let big = format!(
            "GET / HTTP/1.1\r\nHost: x\r\nX: {}\r\n\r\n",
            "a".repeat(20000)
        );
        assert_eq!(scan_head(big.as_bytes(), true), Err(Reject::HeaderTooLarge));
        assert!(ok("POST / HTTP/1.1\r\nHost: x\r\nExpect: foo\r\n\r\n").is_ok());
    }

    #[test]
    fn every_write_is_its_own_chunk() {
        let response = render_response(
            ResponseSpec {
                status: 200,
                headers: Vec::new(),
                body: b"hello".to_vec(),
                bodyless: false,
                auto_chunked: true,
                chunk_ends: vec![2, 5],
                reason: None,
            },
            false,
        );
        assert_eq!(
            without_date(&response),
            b"HTTP/1.1 200 OK\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhe\r\n3\r\nllo\r\n0\r\n\r\n"
        );
    }

    #[test]
    fn caller_framing_headers_keep_their_position() {
        let spec = |headers: Vec<(&str, &str)>| ResponseSpec {
            status: 200,
            headers: headers
                .into_iter()
                .map(|(n, v)| (n.into(), v.into()))
                .collect(),
            body: b"hello".to_vec(),
            bodyless: false,
            auto_chunked: false,
            chunk_ends: Vec::new(),
            reason: None,
        };
        let length = render_response(
            spec(vec![("X-A", "1"), ("Content-Length", "99"), ("X-B", "2")]),
            false,
        );
        assert_eq!(
            without_date(&length),
            b"HTTP/1.1 200 OK\r\nX-A: 1\r\nContent-Length: 99\r\nX-B: 2\r\nConnection: close\r\n\r\nhello"
        );
        let chunked = render_response(
            spec(vec![("Transfer-Encoding", "chunked"), ("X-A", "1")]),
            false,
        );
        assert_eq!(
            without_date(&chunked),
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-A: 1\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
        );
        let streamed = render_streaming_head(
            200,
            None,
            &[
                ("X-A".into(), "1".into()),
                ("Transfer-Encoding".into(), "chunked".into()),
            ],
            false,
            false,
        );
        assert_eq!(
            without_date(&streamed),
            b"HTTP/1.1 200 OK\r\nX-A: 1\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn bodyless_response_adds_no_framing_and_keeps_explicit_length() {
        assert!(response_is_bodyless("HEAD", 200) && response_is_bodyless("GET", 204));
        assert!(response_is_bodyless("GET", 304) && !response_is_bodyless("GET", 200));
        let response = render_response(
            ResponseSpec {
                status: 200,
                headers: vec![("Content-Length".into(), "5".into())],
                body: b"hello".to_vec(),
                bodyless: true,
                auto_chunked: false,
                chunk_ends: Vec::new(),
                reason: None,
            },
            false,
        );
        assert_eq!(
            without_date(&response),
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn buffered_response_uses_one_computed_content_length() {
        let response = render_response(
            ResponseSpec {
                status: 200,
                headers: vec![
                    ("Content-Length".into(), "99".into()),
                    ("X-Trace".into(), "kept".into()),
                    ("cOnTeNt-LeNgTh".into(), "123".into()),
                ],
                body: "é".as_bytes().to_vec(),
                bodyless: false,
                auto_chunked: false,
                chunk_ends: Vec::new(),
                reason: None,
            },
            true,
        );
        assert_eq!(without_date(&response), "HTTP/1.1 200 OK\r\nContent-Length: 99\r\nX-Trace: kept\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\né".as_bytes());

        let response = render_response(
            ResponseSpec {
                status: 200,
                headers: vec![("X-Trace".into(), "kept".into())],
                body: b"ok".to_vec(),
                bodyless: false,
                auto_chunked: false,
                chunk_ends: Vec::new(),
                reason: None,
            },
            false,
        );
        assert_eq!(
            without_date(&response),
            b"HTTP/1.1 200 OK\r\nX-Trace: kept\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok"
        );
    }

    #[test]
    fn response_set_header_replaces_case_insensitively_before_headers_are_sent() {
        let mut context = RequestContext::new("GET", "/", &[], &[], std::ptr::null_mut());
        let closure = context.response.set_header;
        let set = |name: &str, value: &str| {
            let name = CString::new(name).unwrap();
            let value = crate::http_glue::header_values_json(&[value.to_string()], false);
            unsafe { response_set_header(closure.cast(), name.as_ptr(), value) }
        };
        assert!(!set("X-Trace", "old").is_null());
        assert!(!set("X-Keep", "kept").is_null());
        assert!(!set("x-tRaCe", "new").is_null());
        assert_eq!(
            context.state.headers,
            vec![
                ("X-Keep".into(), "kept".into()),
                ("x-tRaCe".into(), "new".into())
            ]
        );
        let buffered = render_response(
            ResponseSpec {
                status: 200,
                headers: context.state.headers.clone(),
                body: Vec::new(),
                bodyless: false,
                auto_chunked: false,
                chunk_ends: Vec::new(),
                reason: None,
            },
            false,
        );
        assert_eq!(without_date(&buffered), b"HTTP/1.1 200 OK\r\nX-Keep: kept\r\nx-tRaCe: new\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
        let streamed = render_streaming_head(200, None, &context.state.headers, false, false);
        assert_eq!(without_date(&streamed), b"HTTP/1.1 200 OK\r\nX-Keep: kept\r\nx-tRaCe: new\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n");
        context.headers_sent = true;
        set("X-TRACE", "too late");
        assert_eq!(context.state.headers.len(), 2);
        assert_eq!(context.state.headers[1].1, "new");
        context.headers_sent = false;
        context.state.ended = true;
        set("X-TRACE", "after end");
        assert_eq!(context.state.headers[1].1, "new");
    }

    #[test]
    fn unhandled_server_error_sets_process_failure_once() {
        let listeners = Mutex::new(Vec::new());
        emit_error(
            &listeners,
            &ServerError {
                message: "listen failed".into(),
                code: "EADDRINUSE".into(),
                port: 3000.0,
            },
        );
        assert_eq!(thaw_http_take_unhandled_error(), 1);
        assert_eq!(thaw_http_take_unhandled_error(), 0);
    }

    #[test]
    fn negotiates_keep_alive_by_version_and_connection_header() {
        assert!(negotiate_keep_alive(
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n"
        ));
        assert!(!negotiate_keep_alive(
            "GET / HTTP/1.1\r\nConnection: close\r\n\r\n"
        ));
        assert!(!negotiate_keep_alive(
            "GET / HTTP/1.0\r\nHost: localhost\r\n\r\n"
        ));
        assert!(negotiate_keep_alive(
            "GET / HTTP/1.0\r\nConnection: keep-alive\r\n\r\n"
        ));
        // The request body is consumed now (`read_request` /
        // `take_complete_body`), so a `Content-Length` / chunked request
        // no longer forces the connection closed.
        assert!(negotiate_keep_alive(
            "POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\n"
        ));
        assert!(negotiate_keep_alive(
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"
        ));
        assert!(!negotiate_keep_alive(
            "POST / HTTP/1.1\r\nContent-Length: 4\r\nConnection: close\r\n\r\n"
        ));
    }

    #[test]
    fn parses_body_framing_from_the_head() {
        assert!(matches!(
            parse_body_plan("GET / HTTP/1.1\r\nHost: x\r\n\r\n"),
            BodyPlan::None
        ));
        assert!(matches!(
            parse_body_plan("POST / HTTP/1.1\r\nContent-Length: 11\r\n\r\n"),
            BodyPlan::Fixed(11)
        ));
        assert!(matches!(
            parse_body_plan("POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\n"),
            BodyPlan::None
        ));
        assert!(matches!(
            parse_body_plan("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            BodyPlan::Chunked
        ));
        // Transfer-Encoding wins over a (spec-forbidden) Content-Length.
        assert!(matches!(
            parse_body_plan(
                "POST / HTTP/1.1\r\nContent-Length: 9\r\nTransfer-Encoding: chunked\r\n\r\n"
            ),
            BodyPlan::Chunked
        ));
    }

    #[test]
    fn decodes_a_chunked_request_body() {
        let input = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (body, consumed, terminated) = decode_chunked_body_incremental(input, 0).unwrap();
        assert_eq!(body, b"hello world");
        assert_eq!(consumed, input.len());
        assert!(terminated);
        // Bytes past the terminator (a pipelined request) aren't consumed.
        let (body, consumed, terminated) =
            decode_chunked_body_incremental(b"3\r\nabc\r\n0\r\n\r\nGET /next", 0).unwrap();
        assert_eq!(body, b"abc");
        assert_eq!(consumed, b"3\r\nabc\r\n0\r\n\r\n".len());
        assert!(terminated);
        assert_eq!(
            decode_chunked_body_incremental(b"0\r\n\r\n", 0),
            Some((Vec::new(), 5, true))
        );
        // Incomplete: terminator not yet received.
        let (body, _, terminated) = decode_chunked_body_incremental(b"5\r\nhel", 0).unwrap();
        assert_eq!(body, b"");
        assert!(!terminated);
        let (body, _, terminated) = decode_chunked_body_incremental(b"5\r\nhello\r\n", 0).unwrap();
        assert_eq!(body, b"hello");
        assert!(!terminated);
    }

    /// `decode_chunked_body_incremental`, fed the same growing buffer a
    /// real socket read loop would produce (arriving in several separate
    /// pieces, mid-chunk splits included), must decode each newly-complete
    /// chunk as soon as it's available -- not wait for the `0\r\n\r\n`
    /// terminator -- matching real Node's own incremental chunked-body
    /// streaming.
    #[test]
    fn bare_line_breaks_are_rejected_like_llhttp() {
        assert!(decode_chunked_body_incremental(b"2;\nxx\r\n4c\r\n", 0).is_none());
        let head = b"GET / HTTP/1.1\r\nDummy: Header\rContent-Length: 1\r\n\r\n";
        assert_eq!(parse_error(head, &Reject::BadRequest).0, "HPE_LF_EXPECTED");
    }

    #[test]
    fn decode_chunked_body_incremental_yields_each_chunk_as_it_arrives() {
        let mut buffer: Vec<u8> = Vec::new();
        let mut consumed = 0;

        // Mid-chunk-body split: not even the first chunk's bytes are all
        // in yet.
        buffer.extend_from_slice(b"5\r\nhel");
        let (body, new_consumed, terminated) =
            decode_chunked_body_incremental(&buffer, consumed).unwrap();
        assert_eq!(body, b"");
        assert_eq!(new_consumed, consumed);
        assert!(!terminated);
        consumed = new_consumed;

        // Completes the first chunk, starts (but doesn't finish) the
        // chunk-size line of a second chunk.
        buffer.extend_from_slice(b"lo\r\n6\r\n wor");
        let (body, new_consumed, terminated) =
            decode_chunked_body_incremental(&buffer, consumed).unwrap();
        assert_eq!(body, b"hello");
        assert!(new_consumed > consumed);
        assert!(!terminated);
        consumed = new_consumed;

        // Completes the second chunk and the terminator.
        buffer.extend_from_slice(b"ld\r\n0\r\n\r\n");
        let (body, new_consumed, terminated) =
            decode_chunked_body_incremental(&buffer, consumed).unwrap();
        assert_eq!(body, b" world");
        assert_eq!(new_consumed, buffer.len());
        assert!(terminated);
        consumed = new_consumed;

        // A pipelined next request's bytes right after the terminator
        // aren't touched -- confirmed by `new_consumed` landing exactly
        // at the terminator, not consuming into `"GET /next"`.
        buffer.extend_from_slice(b"GET /next");
        assert_eq!(consumed, buffer.len() - b"GET /next".len());
    }

    #[test]
    fn encoded_response_decodes_binary_bytes() {
        let context = RequestContext::new("GET", "/", b"", &[], std::ptr::null_mut());
        let content = CString::new("89504e4700ff").unwrap();
        let encoding = CString::new("hex").unwrap();
        assert!(unsafe {
            response_end_encoded(
                (&context.end_encoded as *const NativeClosure).cast(),
                content.as_ptr(),
                encoding.as_ptr(),
            )
        });
        assert_eq!(context.state.body, [0x89, 0x50, 0x4e, 0x47, 0x00, 0xff]);
        assert!(context.state.ended);
    }

    use std::net::TcpStream;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn serves_one_http_request_and_returns_its_target() {
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let server = thread::spawn(move || {
            let body = CString::new("hello thaw").unwrap();
            let target = __thaw_serveOnce(port as f64, body.as_ptr());
            unsafe { CStr::from_ptr(target) }
                .to_string_lossy()
                .into_owned()
        });
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => break stream,
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        };
        stream
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.ends_with("hello thaw"));
        assert_eq!(server.join().unwrap(), "/health");
    }

    #[test]
    fn close_interrupts_a_continuous_listener_between_requests() {
        unsafe extern "C" fn callback(
            _environment: *const c_void,
            _request: *const IncomingMessage,
            _response: *mut ServerResponse,
        ) -> bool {
            true
        }

        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let callback = Box::into_raw(Box::new(NativeClosure::new(
            callback as *const c_void,
            std::ptr::null_mut(),
        )));
        let state = Arc::new(ServerState {
            callback: callback as usize,
            closed: AtomicBool::new(false),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(0),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(false),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        });
        let server_state = Arc::clone(&state);
        let server = thread::spawn(move || run_server_many(port as f64, &server_state, usize::MAX));
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => break stream,
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        };
        stream
            .write_all(b"GET /first HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        state.closed.store(true, Ordering::Release);
        assert_eq!(server.join().unwrap(), "/first");
    }

    #[test]
    fn lifecycle_loop_advances_a_complete_request_past_a_slow_connection() {
        static CALLBACKS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn callback(
            environment: *const c_void,
            request: *const IncomingMessage,
            response: *mut ServerResponse,
        ) -> bool {
            let body = CString::new(string_from_ptr((*request).url)).unwrap();
            let ended = response_end((*response).end.cast(), body.as_ptr());
            if CALLBACKS.fetch_add(1, Ordering::AcqRel) == 1 {
                let closure = &*(environment as *const NativeClosure);
                close_server_state(&*(closure.context as *const ServerState));
            }
            ended
        }

        CALLBACKS.store(0, Ordering::Release);
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let callback = Box::into_raw(Box::new(NativeClosure::new(
            callback as *const c_void,
            std::ptr::null_mut(),
        )));
        let state = Box::into_raw(Box::new(ServerState {
            callback: callback as usize,
            closed: AtomicBool::new(false),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(0),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(false),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        }));
        unsafe { (*callback).context = state.cast() };
        let listen = NativeClosure::new(server_listen as *const c_void, state.cast());
        unsafe {
            let result = server_listen((&listen as *const NativeClosure).cast(), port as f64);
            let _ = result;
        }

        let client = thread::spawn(move || {
            let mut slow = loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(stream) => break stream,
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            };
            slow.write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\nConnection: close")
                .unwrap();
            let mut fast = TcpStream::connect(("127.0.0.1", port)).unwrap();
            fast.write_all(b"GET /fast HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .unwrap();
            let mut fast_response = String::new();
            fast.read_to_string(&mut fast_response).unwrap();

            slow.write_all(b"\r\n\r\n").unwrap();
            let mut slow_response = String::new();
            slow.read_to_string(&mut slow_response).unwrap();
            (fast_response, slow_response)
        });
        thaw_http_run_servers();
        let (fast_response, slow_response) = client.join().unwrap();
        assert!(fast_response.ends_with("/fast"));
        assert!(slow_response.ends_with("/slow"));
        assert_eq!(CALLBACKS.load(Ordering::Acquire), 2);
        assert!(unsafe { &*state }.closed.load(Ordering::Acquire));
    }

    /// `request.getHeader(name)` -- real Node's `request.headers` never
    /// existed on this native/AOT `IncomingMessage` at all (only
    /// `method`/`url`/`statusCode`/`body()`/`on()`/`bodyHex()`/
    /// `bodyBytes()`), so a plain, non-registry `http.createServer`
    /// program could never read a single request header. Only the real
    /// connection-based dispatch path (`dispatch_request`) parses
    /// headers at all -- `serveOnce`/`createServerOnce` (the one-shot
    /// helpers) never do, so this exercises a real server through
    /// `server_listen`/`thaw_http_run_servers()`, the same way
    /// `lifecycle_loop_advances_a_complete_request_past_a_slow_connection`
    /// does, rather than one of those simpler helpers.
    #[test]
    fn request_get_header_reads_a_sent_header_case_insensitively() {
        unsafe extern "C" fn callback(
            environment: *const c_void,
            request: *const IncomingMessage,
            response: *mut ServerResponse,
        ) -> bool {
            let get_header = (*request).get_header;
            let get_header_fn: unsafe extern "C" fn(*const c_void, *const c_char) -> *const c_char =
                std::mem::transmute((*get_header).code);
            let read = |name: &str| {
                let name = CString::new(name).unwrap();
                string_from_ptr(get_header_fn(get_header.cast(), name.as_ptr())).to_string()
            };
            let body = CString::new(format!(
                "{}|{}|{}",
                read("x-custom-header"),
                read("X-CUSTOM-HEADER"),
                read("nope")
            ))
            .unwrap();
            let ended = response_end((*response).end.cast(), body.as_ptr());
            let closure = &*(environment as *const NativeClosure);
            close_server_state(&*(closure.context as *const ServerState));
            ended
        }

        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let callback = Box::into_raw(Box::new(NativeClosure::new(
            callback as *const c_void,
            std::ptr::null_mut(),
        )));
        let state = Box::into_raw(Box::new(ServerState {
            callback: callback as usize,
            closed: AtomicBool::new(false),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(0),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(false),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        }));
        unsafe { (*callback).context = state.cast() };
        let listen = NativeClosure::new(server_listen as *const c_void, state.cast());
        unsafe {
            let result = server_listen((&listen as *const NativeClosure).cast(), port as f64);
            let _ = result;
        }

        let client = thread::spawn(move || {
            let mut stream = loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(stream) => break stream,
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            };
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Custom-Header: hello123\r\nConnection: close\r\n\r\n")
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        });
        thaw_http_run_servers();
        let response = client.join().unwrap();
        assert!(response.ends_with("hello123|hello123|"), "{response}");
        assert!(unsafe { &*state }.closed.load(Ordering::Acquire));
    }

    #[test]
    fn request_get_header_return_survives_another_lookup_and_context_drop() {
        let (first, second, missing) = {
            let context = RequestContext::new(
                "GET",
                "/",
                &[],
                &[
                    ("x-first".into(), "alpha".into()),
                    ("x-second".into(), "beta".into()),
                ],
                std::ptr::null_mut(),
            );
            let closure = context.request.get_header;
            let get = |name: &str| {
                let name = CString::new(name).unwrap();
                unsafe { request_get_header(closure.cast(), name.as_ptr()) }
            };
            let first = get("X-FIRST");
            let second = get("x-second");
            let missing = get("MISSING");
            assert_eq!(unsafe { CStr::from_ptr(first) }.to_bytes(), b"alpha");
            (first, second, missing)
        };
        assert_eq!(unsafe { CStr::from_ptr(first) }.to_bytes(), b"alpha");
        assert_eq!(unsafe { CStr::from_ptr(second) }.to_bytes(), b"beta");
        assert_eq!(unsafe { CStr::from_ptr(missing) }.to_bytes(), b"");
    }

    /// Reads exactly one HTTP response (status line + headers + a body
    /// exactly `Content-Length` bytes long) off `stream` without relying
    /// on the connection closing -- the point of this helper is to work
    /// correctly on a kept-alive connection, unlike `read_to_string`.
    fn read_one_response(stream: &mut TcpStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 256];
        let header_end = loop {
            if let Some(index) = buffer.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                break index + 4;
            }
            let length = stream.read(&mut chunk).unwrap();
            assert!(length > 0, "connection closed before headers completed");
            buffer.extend_from_slice(&chunk[..length]);
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let content_length: usize = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("Content-Length")
                    .then(|| value.trim().parse().ok())?
            })
            .expect("response had no Content-Length");
        while buffer.len() < header_end + content_length {
            let length = stream.read(&mut chunk).unwrap();
            assert!(length > 0, "connection closed before body completed");
            buffer.extend_from_slice(&chunk[..length]);
        }
        String::from_utf8_lossy(&buffer[..header_end + content_length]).into_owned()
    }

    #[test]
    fn keep_alive_reuses_the_connection_for_a_second_request() {
        static CALLBACKS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn callback(
            environment: *const c_void,
            request: *const IncomingMessage,
            response: *mut ServerResponse,
        ) -> bool {
            let body = CString::new(string_from_ptr((*request).url)).unwrap();
            let ended = response_end((*response).end.cast(), body.as_ptr());
            // Both requests share one `ServerState`, closing the
            // *listening* socket only after the second response is
            // built -- closing a `Server` never touches an already
            // in-flight `ConnectionState`, so this doesn't interfere
            // with either response actually being written; it's just
            // what lets `thaw_http_run_servers()` return once both are
            // done, the same way the slow/fast test above does.
            if CALLBACKS.fetch_add(1, Ordering::AcqRel) == 1 {
                let closure = &*(environment as *const NativeClosure);
                close_server_state(&*(closure.context as *const ServerState));
            }
            ended
        }

        CALLBACKS.store(0, Ordering::Release);
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let callback = Box::into_raw(Box::new(NativeClosure::new(
            callback as *const c_void,
            std::ptr::null_mut(),
        )));
        let state = Box::into_raw(Box::new(ServerState {
            callback: callback as usize,
            closed: AtomicBool::new(false),
            listener: Mutex::new(None),
            watcher: AtomicU64::new(0),
            connections: AtomicUsize::new(0),
            listening_listeners: Mutex::new(Vec::new()),
            close_listeners: Mutex::new(Vec::new()),
            timeout_listeners: Mutex::new(Vec::new()),
            error_listeners: Mutex::new(Vec::new()),
            pending_listening: AtomicBool::new(false),
            pending_errors: Mutex::new(Vec::new()),
            close_requested: AtomicBool::new(false),
            record: AtomicUsize::new(0),
        }));
        unsafe { (*callback).context = state.cast() };
        let listen = NativeClosure::new(server_listen as *const c_void, state.cast());
        unsafe {
            let result = server_listen((&listen as *const NativeClosure).cast(), port as f64);
            let _ = result;
        }

        let client = thread::spawn(move || {
            let mut stream = loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(stream) => break stream,
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            };
            // Neither request says `Connection: close` -- HTTP/1.1
            // defaults to keep-alive, so both should arrive on this same
            // TCP connection without it ever closing in between.
            stream
                .write_all(b"GET /first HTTP/1.1\r\nHost: localhost\r\n\r\n")
                .unwrap();
            let first = read_one_response(&mut stream);
            stream
                .write_all(b"GET /second HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .unwrap();
            let second = read_one_response(&mut stream);
            // The second request asked to close -- the stream should now
            // hit EOF rather than staying open.
            let mut trailing = Vec::new();
            stream.read_to_end(&mut trailing).unwrap();
            assert!(trailing.is_empty());
            (first, second)
        });
        thaw_http_run_servers();
        let (first, second) = client.join().unwrap();
        assert!(first.contains("Connection: keep-alive"));
        assert!(first.ends_with("/first"));
        assert!(second.contains("Connection: close"));
        assert!(second.ends_with("/second"));
        assert_eq!(CALLBACKS.load(Ordering::Acquire), 2);
        assert!(unsafe { &*state }.closed.load(Ordering::Acquire));
    }

    /// Node's `request.headers` merge rules: first value wins for the discard-duplicates set, `cookie` joins with
    /// `; `, `set-cookie` stays a list, everything else joins with `, `; `rawHeaders` keeps wire order and case.
    #[test]
    fn request_headers_follow_nodes_duplicate_rules() {
        let raw = parse_headers(
            "GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\nX-Dup: 1\r\nx-dup: 2\r\nCookie: a=1\r\nCookie: b=2\r\nSet-Cookie: p\r\nSet-Cookie: q\r\n\r\n",
        );
        assert_eq!(raw[0], ("Host".to_string(), "a".to_string()));
        let merged = merge_request_headers(&raw);
        let get = |name: &str| {
            merged
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(get("host"), Some("a"));
        assert_eq!(get("x-dup"), Some("1, 2"));
        assert_eq!(get("cookie"), Some("a=1; b=2"));
        assert_eq!(get("set-cookie"), Some("p\nq"));
        let distinct = distinct_request_headers(&raw);
        assert_eq!(
            distinct.iter().find(|(key, _)| key == "x-dup").unwrap().1,
            vec!["1", "2"]
        );
    }

    /// `setHeader` replaces every earlier value for the name (any case), keeps list values as repeated lines, and
    /// `hasHeader`/`removeHeader`/`getHeaders` see them case-insensitively; `writeHead` merges its headers over them.
    #[test]
    fn response_header_api_is_case_insensitive_and_multi_valued() {
        let mut context = RequestContext::new("GET", "/", &[], &[], std::ptr::null_mut());
        set_response_header(&mut context, "X-A".into(), vec!["1".into()]);
        set_response_header(&mut context, "x-a".into(), vec!["2".into(), "3".into()]);
        assert_eq!(response_header_values(&context, "X-a"), vec!["2", "3"]);
        let groups = response_header_groups(&context);
        assert_eq!(
            groups,
            vec![("x-a".to_string(), vec!["2".to_string(), "3".to_string()])]
        );
        let environment = (&context.res_has_header as *const NativeClosure).cast::<c_void>();
        let name = CString::new("X-A").unwrap();
        assert!(unsafe { response_has_header(environment, name.as_ptr()) });
        let environment = (&context.res_remove_header as *const NativeClosure).cast::<c_void>();
        assert!(unsafe { response_remove_header(environment, name.as_ptr()) });
        assert!(response_header_values(&context, "x-a").is_empty());
    }

    /// `finish` then `close` are queued (not run) by `end()`, `writableFinished` flips, and an aborted response only
    /// queues `close` with `writableFinished` still false.
    #[test]
    fn response_end_and_abort_queue_events_with_the_right_flags() {
        thread_local! { static SEEN: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) }; }
        unsafe extern "C" fn finish(_: *const c_void) {
            SEEN.with(|seen| seen.borrow_mut().push("finish"));
        }
        unsafe extern "C" fn close(_: *const c_void) {
            SEEN.with(|seen| seen.borrow_mut().push("close"));
        }
        fn closure(function: unsafe extern "C" fn(*const c_void)) -> NativeClosure {
            NativeClosure::new(function as *const c_void, std::ptr::null_mut())
        }
        for aborted in [false, true] {
            SEEN.with(|seen| seen.borrow_mut().clear());
            let mut context = RequestContext::new("GET", "/", &[], &[], std::ptr::null_mut());
            let (on_finish, on_close) = (closure(finish), closure(close));
            let environment = (&context.res_on as *const NativeClosure).cast::<c_void>();
            for (name, callback) in [("finish", &on_finish), ("close", &on_close)] {
                let name = CString::new(name).unwrap();
                let returned = unsafe {
                    response_on(
                        environment,
                        name.as_ptr(),
                        (callback as *const NativeClosure).cast(),
                    )
                };
                assert!(!returned.is_null());
            }
            if aborted {
                mark_response_aborted(&mut context);
                assert_eq!(context.response.writable_finished, 0);
            } else {
                mark_response_ended(&mut context);
                assert_eq!(
                    (
                        context.response.writable_finished,
                        context.response.headers_sent
                    ),
                    (1, 1)
                );
            }
            assert!(
                SEEN.with(|seen| seen.borrow().is_empty()),
                "listeners must not run synchronously"
            );
            assert!(deliver_pending_response_events());
            let expected: &[&str] = if aborted {
                &["close"]
            } else {
                &["finish", "close"]
            };
            assert_eq!(SEEN.with(|seen| seen.borrow().clone()), expected);
        }
    }

    /// `writeHead(code)` reaches the native closure with `undefined` headers (a sentinel object): no headers at all.
    #[test]
    fn write_head_with_undefined_headers_adds_no_header() {
        let mut context = RequestContext::new("GET", "/", &[], &[], std::ptr::null_mut());
        let environment = (&context.res_write_head as *const NativeClosure).cast::<c_void>();
        let message = CString::new("").unwrap();
        for headers in [crate::http_glue::undefined_json(), std::ptr::null_mut()] {
            assert!(unsafe { response_write_head(environment, 404.0, message.as_ptr(), headers) });
            context.response.headers_sent = 0;
        }
        assert_eq!(context.response.status_code, 404.0);
        assert!(
            context.state.headers.is_empty(),
            "{:?}",
            context.state.headers
        );
        let set = (&context.set_header as *const NativeClosure).cast::<c_void>();
        let name = CString::new("x").unwrap();
        unsafe { response_set_header(set, name.as_ptr(), crate::http_glue::undefined_json()) };
        assert!(context.state.headers.is_empty());
    }
}
