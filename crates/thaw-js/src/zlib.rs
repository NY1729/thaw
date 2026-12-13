//! `node:zlib` host: `__thaw_zlib_hex` (one-shot), `__thaw_zlib_stream_*` (web CompressionStream) and the
//! `__thaw_zlib_async_*` job table the registry shim polls. Same wire protocol as the retired-engine host
//! (the retired engine's compression.rs); pure-Rust flate2 (zlib-rs) + brotli.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;

use crate::net::{Table, With};

use crate::host::Native;
use crate::json::parse_native;
use crate::*;

#[cfg(feature = "zstd")]
mod zstd;

pub(crate) use crate::hexcodec::{hex_decode, hex_encode};

/// Options accepted by the zlib built-in (`level`, `dictionary`, `maxOutputLength`), decoded from the JSON the JS side passes.
#[derive(Default, Clone)]
struct ZlibOptions {
    level: Option<u32>,
    dictionary: Vec<u8>,
    max_output: Option<usize>,
    /// zstd `params` as (`ZSTD_c_*`/`ZSTD_d_*` key, value) pairs.
    #[cfg(feature = "zstd")]
    params: Vec<(u32, i32)>,
    /// zstd `pledgedSrcSize` (streams and the callback API).
    #[cfg(feature = "zstd")]
    pledged_src_size: Option<u64>,
    /// zstd `finishFlush` (`ZSTD_e_*`); absent is `ZSTD_e_end`.
    #[cfg(feature = "zstd")]
    finish_flush: Option<u32>,
}

impl ZlibOptions {
    fn parse(json: &str) -> Self {
        let Ok(Native::Object(map)) = parse_native(json) else {
            return Self::default();
        };
        let get = |k: &str| map.iter().find(|(key, _)| key == k).map(|(_, v)| v);
        let num = |k: &str| match get(k) {
            Some(Native::Number(n)) if *n >= 0.0 => Some(*n),
            _ => None,
        };
        Self {
            level: num("level").map(|n| n as u32),
            dictionary: match get("dictionary") {
                Some(Native::Str(s)) => hex_decode(s),
                _ => Vec::new(),
            },
            max_output: num("maxOutputLength").map(|n| n as usize),
            #[cfg(feature = "zstd")]
            params: match get("params") {
                Some(Native::Array(pairs)) => pairs
                    .iter()
                    .filter_map(|pair| match pair {
                        Native::Array(kv) => match kv.as_slice() {
                            [Native::Number(key), Native::Number(value)] => {
                                Some((*key as u32, *value as i32))
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            #[cfg(feature = "zstd")]
            pledged_src_size: num("pledgedSrcSize").map(|n| n as u64),
            #[cfg(feature = "zstd")]
            finish_flush: num("finishFlush").map(|n| n as u32),
        }
    }

    fn compression(&self) -> flate2::Compression {
        self.level.map(flate2::Compression::new).unwrap_or_default()
    }
}

type ZlibJobResult = Result<Vec<u8>, String>;

/// Pending jobs by handle, tagged with the realm that started them: only that realm's shim may collect the result.
static JOBS: Table<HashMap<u32, (usize, Receiver<ZlibJobResult>)>> =
    Table::new(|| Mutex::new(HashMap::new()));
/// Finished results not yet taken, tagged with the owning realm (see `active_for`).
static DONE: Table<HashMap<u32, (usize, Vec<u8>)>> = Table::new(|| Mutex::new(HashMap::new()));
static STREAMS: Table<HashMap<u32, WebZlibStream>> = Table::new(|| Mutex::new(HashMap::new()));
static NEXT_JOB: AtomicU32 = AtomicU32::new(1);
static NEXT_STREAM: AtomicU32 = AtomicU32::new(1);

/// Starts a one-shot (de)compression on its own thread; collected by `poll`.
fn start(
    operation: String,
    format: String,
    input: Vec<u8>,
    options: ZlibOptions,
    owner: usize,
) -> u32 {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let result = if operation == "compress" {
            compress_bytes_with(&format, &input, &options)
        } else {
            decompress_bytes_with(&format, &input, &options)
        };
        let _ = sender.send(result.map_err(|error| error.to_string()));
    });
    let handle = NEXT_JOB.fetch_add(1, Ordering::Relaxed).max(1);
    JOBS.with(|jobs| jobs.borrow_mut().insert(handle, (owner, receiver)));
    handle
}

/// The finished jobs of realm `owner` as `[{handle, ok, message?}]` JSON. Other realms' jobs are left in place:
/// a realm that polled them would move the result to DONE and its JS would drop it, leaving DONE (and so
/// `active()`) stuck for every package.
fn poll(owner: usize) -> String {
    let mut finished = Vec::new();
    JOBS.with(|jobs| {
        jobs.borrow_mut().retain(|handle, (job_owner, receiver)| {
            if *job_owner != owner {
                return true;
            }
            match receiver.try_recv() {
                Ok(Ok(bytes)) => {
                    DONE.with(|done| done.borrow_mut().insert(*handle, (owner, bytes)));
                    finished.push(format!("{{\"handle\":{handle},\"ok\":true}}"));
                    false
                }
                Ok(Err(message)) => {
                    let mut q = String::new();
                    crate::builtins::json_quote(&message, &mut q);
                    finished.push(format!(
                        "{{\"handle\":{handle},\"ok\":false,\"message\":{q}}}"
                    ));
                    false
                }
                Err(mpsc::TryRecvError::Empty) => true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished.push(format!(
                        "{{\"handle\":{handle},\"ok\":false,\"message\":\"zlib worker stopped\"}}"
                    ));
                    false
                }
            }
        });
    });
    format!("[{}]", finished.join(","))
}

/// A pending job keeps the event loop alive.
pub(crate) fn active() -> bool {
    JOBS.with(|jobs| !jobs.borrow().is_empty()) || DONE.with(|done| !done.borrow().is_empty())
}

/// Pending work of realm `owner` only: its running jobs plus results it has not taken yet.
pub(crate) fn active_for(owner: usize) -> bool {
    JOBS.with(|j| j.borrow().values().any(|(o, _)| *o == owner))
        || DONE.with(|d| d.borrow().values().any(|(o, _)| *o == owner))
}

/// A host input: a typed array (bytes, answered as an `ArrayBuffer`) or the legacy hex string (answered as hex).
fn bytes_in(it: &mut Interp, v: &Value) -> (Vec<u8>, bool) {
    match Interp::typed_of(v) {
        Some(buf) => (buf.window(), true),
        None => (hex_decode(&it.to_str(v)), false),
    }
}

fn bytes_out(it: &Interp, bytes: Vec<u8>, binary: bool) -> Value {
    if binary {
        it.array_buffer_from_vec(bytes)
    } else {
        Value::str(&hex_encode(&bytes))
    }
}

pub(crate) fn install(it: &mut Interp) {
    let g = it.global.clone();
    let f = it.native(|it, _, a| {
        let (op, format) = (
            it.to_str(&arg(a, 0)).to_string(),
            it.to_str(&arg(a, 1)).to_string(),
        );
        let (input, binary) = bytes_in(it, &arg(a, 2));
        let options = ZlibOptions::parse(&if matches!(arg(a, 3), Value::Undefined) {
            String::new()
        } else {
            it.to_str(&arg(a, 3)).to_string()
        });
        let r = if op == "compress" {
            compress_bytes_with(&format, &input, &options)
        } else {
            decompress_bytes_with(&format, &input, &options)
        };
        match r {
            Ok(b) => Ok(bytes_out(it, b, binary)),
            Err(e) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_hex", f, true);
    let f = it.native(|it, _, a| {
        let (op, format) = (
            it.to_str(&arg(a, 0)).to_string(),
            it.to_str(&arg(a, 1)).to_string(),
        );
        let options = ZlibOptions::parse(&if matches!(arg(a, 2), Value::Undefined) {
            String::new()
        } else {
            it.to_str(&arg(a, 2)).to_string()
        });
        match WebZlibStream::new(&op, &format, &options) {
            Ok(s) => {
                let h = NEXT_STREAM.fetch_add(1, Ordering::Relaxed).max(1);
                STREAMS.with(|m| m.borrow_mut().insert(h, s));
                Ok(Value::Number(f64::from(h)))
            }
            Err(e) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_stream_create", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        let (input, binary) = bytes_in(it, &arg(a, 1));
        let finish = arg(a, 2).truthy();
        let r = STREAMS.with(|m| {
            let mut m = m.borrow_mut();
            if finish {
                m.remove(&h).map(|s| s.finish(&input))
            } else {
                m.get_mut(&h).map(|s| s.write_and_flush(&input))
            }
        });
        match r {
            None => it.throw_error("Error", "unknown stream handle"),
            Some(Ok(b)) => Ok(bytes_out(it, b, binary)),
            Some(Err(e)) => it.throw_error("Error", &e.to_string()),
        }
    });
    g.declare("__thaw_zlib_stream_write", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        Ok(Value::Bool(
            STREAMS.with(|m| m.borrow_mut().remove(&h).is_some()),
        ))
    });
    g.declare("__thaw_zlib_stream_drop", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        Ok(Value::Bool(
            STREAMS.with(|m| m.borrow().get(&h).is_some_and(|s| s.pending())),
        ))
    });
    g.declare("__thaw_zlib_stream_pending", f, true);
    #[cfg(feature = "zstd")]
    {
        let f = it.native(|it, _, a| {
            let h = it.num(&arg(a, 0)) as u32;
            let (input, binary) = bytes_in(it, &arg(a, 1));
            let directive = it.num(&arg(a, 2)) as u32;
            let r = STREAMS.with(|m| {
                let mut m = m.borrow_mut();
                if directive == 2 {
                    m.remove(&h).map(|mut s| s.zstd_write(&input, directive))
                } else {
                    m.get_mut(&h).map(|s| s.zstd_write(&input, directive))
                }
            });
            match r {
                None => it.throw_error("Error", "unknown stream handle"),
                Some(Ok(b)) => Ok(bytes_out(it, b, binary)),
                Some(Err(e)) => it.throw_error("Error", &e.to_string()),
            }
        });
        g.declare("__thaw_zlib_zstd_stream_write", f, true);
    }
    let f = it.native(|it, _, a| {
        let (op, format) = (
            it.to_str(&arg(a, 0)).to_string(),
            it.to_str(&arg(a, 1)).to_string(),
        );
        let Some(buf) = Interp::typed_of(&arg(a, 2)) else {
            return it.throw_error("TypeError", "zlib input must be a typed array");
        };
        let input = buf.window();
        let options = ZlibOptions::parse(&it.to_str(&arg(a, 3)));
        #[cfg(feature = "zstd")]
        if format == "zstd" || format == "zstdStream" {
            // invalid zstd options throw at call time, as Node does; the job would only report them later
            if let Err(error) = zstd::check(&op, &options) {
                return it.throw_error("Error", &error.to_string());
            }
        }
        Ok(Value::Number(f64::from(start(
            op,
            format,
            input,
            options,
            it.realm_id,
        ))))
    });
    g.declare("__thaw_zlib_async_start", f, true);
    let f = it.native(|it, _, _| Ok(Value::str(&poll(it.realm_id))));
    g.declare("__thaw_zlib_async_poll", f, true);
    let f = it.native(|it, _, a| {
        let h = it.num(&arg(a, 0)) as u32;
        let bytes = DONE
            .with(|d| d.borrow_mut().remove(&h))
            .map(|(_, bytes)| bytes)
            .unwrap_or_default();
        Ok(it.array_buffer_from_vec(bytes))
    });
    g.declare("__thaw_zlib_async_take", f, true);
    let f = it.native(|_, _, _| Ok(Value::Bool(active())));
    g.declare("__thaw_zlib_active", f, true);
    #[cfg(feature = "zstd")]
    {
        let f = it.native(|_, _, _| Ok(Value::Bool(true)));
        g.declare("__thaw_zlib_zstd_available", f, true);
    }
}

fn zlib_error(code: &str, message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{code}:{message}"))
}

fn compress_bytes_with(format: &str, value: &[u8], options: &ZlibOptions) -> io::Result<Vec<u8>> {
    use flate2::write::{DeflateEncoder, ZlibEncoder};
    let compression = options.compression();
    match format {
        #[cfg(feature = "zstd")]
        "zstd" | "zstdStream" => zstd::compress(value, options, format == "zstdStream"),
        "brotli" => {
            let mut encoder = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
            encoder.write_all(value)?;
            Ok(encoder.into_inner())
        }
        "gzip" => {
            // OS byte 3 (Unix), as Node writes; flate2's default is 255 (unknown).
            let mut encoder = flate2::GzBuilder::new()
                .operating_system(3)
                .write(Vec::new(), compression);
            encoder.write_all(value)?;
            encoder.finish()
        }
        "deflateRaw" | "deflate" if !options.dictionary.is_empty() => {
            let mut compress = flate2::Compress::new(compression, format == "deflate");
            compress
                .set_dictionary(&options.dictionary)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            let mut output = Vec::with_capacity(value.len() / 2 + 64);
            loop {
                let consumed = compress.total_in() as usize;
                let status = compress
                    .compress_vec(
                        &value[consumed..],
                        &mut output,
                        flate2::FlushCompress::Finish,
                    )
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                if status == flate2::Status::StreamEnd {
                    return Ok(output);
                }
                output.reserve(32 * 1024);
            }
        }
        "deflateRaw" => {
            let mut encoder = DeflateEncoder::new(Vec::new(), compression);
            encoder.write_all(value)?;
            encoder.finish()
        }
        _ => {
            let mut encoder = ZlibEncoder::new(Vec::new(), compression);
            encoder.write_all(value)?;
            encoder.finish()
        }
    }
}

fn too_large(limit: usize) -> io::Error {
    zlib_error(
        "ERR_BUFFER_TOO_LARGE",
        &format!("Cannot create a Buffer larger than {limit} bytes"),
    )
}

fn decompress_bytes_with(format: &str, value: &[u8], options: &ZlibOptions) -> io::Result<Vec<u8>> {
    use flate2::read::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
    let mut output = Vec::new();
    // Read one byte past the limit so an exact fit succeeds and an overrun is detected.
    let limit = options
        .max_output
        .map(|limit| limit as u64 + 1)
        .unwrap_or(u64::MAX);
    match format {
        #[cfg(feature = "zstd")]
        "zstd" | "zstdStream" => {
            output = zstd::decompress(value, options)?;
        }
        "brotli" => {
            brotli::Decompressor::new(value, 4096)
                .take(limit)
                .read_to_end(&mut output)?;
        }
        "gzip" => {
            MultiGzDecoder::new(value)
                .take(limit)
                .read_to_end(&mut output)?;
        }
        "deflateRaw" | "deflate" if !options.dictionary.is_empty() || format == "deflate" => {
            output = inflate_with_dictionary(format == "deflate", value, options)?;
        }
        "deflateRaw" => {
            DeflateDecoder::new(value)
                .take(limit)
                .read_to_end(&mut output)?;
        }
        _ => {
            ZlibDecoder::new(value)
                .take(limit)
                .read_to_end(&mut output)?;
        }
    };
    if let Some(max) = options.max_output {
        if output.len() > max {
            return Err(too_large(max));
        }
    }
    Ok(output)
}

/// One-shot inflate with zlib's preset-dictionary handshake: a stream that asks for a dictionary the caller did not
/// supply fails with `Z_NEED_DICT`, exactly like Node.
fn inflate_with_dictionary(
    zlib_header: bool,
    value: &[u8],
    options: &ZlibOptions,
) -> io::Result<Vec<u8>> {
    let mut decompress = flate2::Decompress::new(zlib_header);
    if !zlib_header && !options.dictionary.is_empty() {
        decompress
            .set_dictionary(&options.dictionary)
            .map_err(|_| zlib_error("Z_NEED_DICT", "Bad dictionary"))?;
    }
    let mut output = Vec::new();
    let mut supplied = false;
    loop {
        let consumed = decompress.total_in() as usize;
        if let Some(max) = options.max_output {
            if output.len() > max {
                return Err(too_large(max));
            }
        }
        output.reserve(32 * 1024);
        match decompress.decompress_vec(
            &value[consumed..],
            &mut output,
            flate2::FlushDecompress::Finish,
        ) {
            Ok(flate2::Status::StreamEnd) => return Ok(output),
            Ok(_)
                if consumed == decompress.total_in() as usize
                    && output.len() < output.capacity() =>
            {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected end of file",
                ));
            }
            Ok(_) => {}
            Err(error) if error.needs_dictionary().is_some() => {
                if options.dictionary.is_empty() {
                    return Err(zlib_error("Z_NEED_DICT", "Missing dictionary"));
                }
                if supplied {
                    return Err(zlib_error("Z_NEED_DICT", "Bad dictionary"));
                }
                supplied = true;
                decompress
                    .set_dictionary(&options.dictionary)
                    .map_err(|_| zlib_error("Z_NEED_DICT", "Bad dictionary"))?;
            }
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        }
    }
}

/// Input queue the Brotli decoder pulls from: `WouldBlock` when drained (more may be written), EOF once `eof` is set.
#[derive(Default)]
struct BrotliQueue {
    bytes: std::collections::VecDeque<u8>,
    eof: bool,
}

impl Read for BrotliQueue {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.bytes.is_empty() {
            return if self.eof {
                Ok(0)
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            };
        }
        let n = buf.len().min(self.bytes.len());
        for (slot, byte) in buf.iter_mut().zip(self.bytes.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
}

/// Maximum decoded bytes one stream call returns; the JS side keeps calling (backpressure-aware) while `pending`.
const BROTLI_CHUNK: usize = 16 * 1024;

/// Pull-style Brotli decoder so a decompression bomb is produced one bounded chunk at a time instead of all at once.
struct BrotliPull {
    reader: brotli::Decompressor<BrotliQueue>,
    pending: bool,
}

impl BrotliPull {
    fn new() -> Self {
        Self {
            reader: brotli::Decompressor::new(BrotliQueue::default(), 4096),
            pending: false,
        }
    }

    /// Decode up to `limit` bytes (`usize::MAX` for all); `pending` records whether the limit was hit.
    fn pull(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        self.pending = false;
        while out.len() < limit {
            let want = buf.len().min(limit - out.len());
            match self.reader.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        self.pending = out.len() >= limit;
        Ok(out)
    }
}

enum WebZlibWriter {
    GzipEncoder(flate2::write::GzEncoder<Vec<u8>>),
    ZlibEncoder(flate2::write::ZlibEncoder<Vec<u8>>),
    DeflateEncoder(Deflate),
    GzipDecoder(flate2::write::GzDecoder<Vec<u8>>),
    ZlibDecoder(Inflate),
    DeflateDecoder(Inflate),
    BrotliEncoder(Box<brotli::CompressorWriter<Vec<u8>>>),
    BrotliDecoder(Box<BrotliPull>),
    #[cfg(feature = "zstd")]
    ZstdEncoder(zstd::Compressor),
    #[cfg(feature = "zstd")]
    ZstdDecoder(zstd::Decompressor),
}

/// Raw-deflate streaming encoder on top of `flate2::Compress` (flate2's write-side `DeflateEncoder` cannot take a
/// preset dictionary).
struct Deflate {
    compress: flate2::Compress,
    sink: Vec<u8>,
}

impl Deflate {
    fn new(compress: flate2::Compress) -> Self {
        Self {
            compress,
            sink: Vec::new(),
        }
    }

    fn get_mut(&mut self) -> &mut Vec<u8> {
        &mut self.sink
    }

    fn run(&mut self, mut input: &[u8], flush: flate2::FlushCompress) -> io::Result<()> {
        loop {
            self.sink.reserve(32 * 1024);
            let before = self.compress.total_in();
            let status = self
                .compress
                .compress_vec(input, &mut self.sink, flush)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            input = &input[(self.compress.total_in() - before) as usize..];
            let done = match flush {
                flate2::FlushCompress::Finish => status == flate2::Status::StreamEnd,
                _ => input.is_empty() && self.sink.len() < self.sink.capacity(),
            };
            if done {
                return Ok(());
            }
        }
    }

    fn write_all(&mut self, input: &[u8]) -> io::Result<()> {
        self.run(input, flate2::FlushCompress::None)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.run(&[], flate2::FlushCompress::Sync)
    }

    fn finish(mut self) -> io::Result<Vec<u8>> {
        self.run(&[], flate2::FlushCompress::Finish)?;
        Ok(self.sink)
    }
}

/// Streaming inflate that remembers whether the end of the compressed stream
/// was reached: flate2's write-side decoders report success at `finish()` for
/// a truncated input, which a decompressor must reject.
struct Inflate {
    decompress: flate2::Decompress,
    sink: Vec<u8>,
    ended: bool,
    dictionary: Vec<u8>,
    dictionary_supplied: bool,
}

impl Inflate {
    fn new(zlib_header: bool, dictionary: Vec<u8>) -> io::Result<Self> {
        let mut decompress = flate2::Decompress::new(zlib_header);
        if !zlib_header && !dictionary.is_empty() {
            decompress
                .set_dictionary(&dictionary)
                .map_err(|_| zlib_error("Z_NEED_DICT", "Bad dictionary"))?;
        }
        Ok(Self {
            decompress,
            sink: Vec::new(),
            ended: false,
            dictionary,
            dictionary_supplied: false,
        })
    }

    fn get_mut(&mut self) -> &mut Vec<u8> {
        &mut self.sink
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn write_all(&mut self, mut input: &[u8]) -> io::Result<()> {
        use flate2::{FlushDecompress, Status};
        while !self.ended {
            if self.sink.capacity() - self.sink.len() < 4096 {
                self.sink.reserve(32 * 1024);
            }
            let before = self.decompress.total_in();
            let status =
                match self
                    .decompress
                    .decompress_vec(input, &mut self.sink, FlushDecompress::None)
                {
                    Ok(status) => status,
                    Err(error) if error.needs_dictionary().is_some() => {
                        if self.dictionary.is_empty() {
                            return Err(zlib_error("Z_NEED_DICT", "Missing dictionary"));
                        }
                        if self.dictionary_supplied {
                            return Err(zlib_error("Z_NEED_DICT", "Bad dictionary"));
                        }
                        self.dictionary_supplied = true;
                        self.decompress
                            .set_dictionary(&self.dictionary)
                            .map_err(|_| zlib_error("Z_NEED_DICT", "Bad dictionary"))?;
                        input = &input[(self.decompress.total_in() - before) as usize..];
                        continue;
                    }
                    Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
                };
            input = &input[(self.decompress.total_in() - before) as usize..];
            if status == Status::StreamEnd {
                self.ended = true;
            } else if input.is_empty() && self.sink.len() < self.sink.capacity() {
                break;
            }
        }
        Ok(())
    }

    fn finish(self) -> io::Result<Vec<u8>> {
        if !self.ended {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected end of file",
            ));
        }
        Ok(self.sink)
    }
}

struct WebZlibStream {
    writer: WebZlibWriter,
}

impl WebZlibStream {
    /// Whether the last write stopped at the per-call output cap with more decoded bytes waiting.
    fn pending(&self) -> bool {
        matches!(&self.writer, WebZlibWriter::BrotliDecoder(d) if d.pending)
    }

    fn new(operation: &str, format: &str, options: &ZlibOptions) -> io::Result<Self> {
        let compression = options.compression();
        let encoder_state = |zlib_header: bool| -> io::Result<flate2::Compress> {
            let mut compress = flate2::Compress::new(compression, zlib_header);
            if !options.dictionary.is_empty() {
                compress
                    .set_dictionary(&options.dictionary)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            }
            Ok(compress)
        };
        let writer = match (operation, format) {
            ("compress", "gzip") => WebZlibWriter::GzipEncoder(
                flate2::GzBuilder::new()
                    .operating_system(3)
                    .write(Vec::new(), compression),
            ),
            ("compress", "deflateRaw") => {
                WebZlibWriter::DeflateEncoder(Deflate::new(encoder_state(false)?))
            }
            ("compress", "deflate") => WebZlibWriter::ZlibEncoder(
                flate2::write::ZlibEncoder::new_with_compress(Vec::new(), encoder_state(true)?),
            ),
            ("decompress", "gzip") => {
                WebZlibWriter::GzipDecoder(flate2::write::GzDecoder::new(Vec::new()))
            }
            ("decompress", "deflateRaw") => {
                WebZlibWriter::DeflateDecoder(Inflate::new(false, options.dictionary.clone())?)
            }
            ("decompress", "deflate") => {
                WebZlibWriter::ZlibDecoder(Inflate::new(true, options.dictionary.clone())?)
            }
            ("compress", "brotli") => WebZlibWriter::BrotliEncoder(Box::new(
                brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22),
            )),
            ("decompress", "brotli") => WebZlibWriter::BrotliDecoder(Box::new(BrotliPull::new())),
            #[cfg(feature = "zstd")]
            ("compress", "zstd") => WebZlibWriter::ZstdEncoder(zstd::Compressor::new(options)?),
            #[cfg(feature = "zstd")]
            ("decompress", "zstd") => WebZlibWriter::ZstdDecoder(zstd::Decompressor::new(options)?),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid zlib stream",
                ));
            }
        };
        Ok(Self { writer })
    }

    fn write_and_flush(&mut self, input: &[u8]) -> io::Result<Vec<u8>> {
        macro_rules! write {
            ($writer:expr) => {{
                $writer.write_all(input)?;
                $writer.flush()?;
                std::mem::take($writer.get_mut())
            }};
        }
        Ok(match &mut self.writer {
            WebZlibWriter::GzipEncoder(writer) => write!(writer),
            WebZlibWriter::ZlibEncoder(writer) => write!(writer),
            WebZlibWriter::DeflateEncoder(writer) => write!(writer),
            WebZlibWriter::GzipDecoder(writer) => write!(writer),
            WebZlibWriter::ZlibDecoder(writer) => write!(writer),
            WebZlibWriter::DeflateDecoder(writer) => write!(writer),
            WebZlibWriter::BrotliEncoder(writer) => write!(writer),
            WebZlibWriter::BrotliDecoder(decoder) => {
                decoder.reader.get_mut().bytes.extend(input);
                decoder.pull(BROTLI_CHUNK)?
            }
            #[cfg(feature = "zstd")]
            WebZlibWriter::ZstdEncoder(writer) => writer.write(
                input,
                zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_continue,
            )?,
            #[cfg(feature = "zstd")]
            WebZlibWriter::ZstdDecoder(writer) => writer.write(input)?,
        })
    }

    /// One zstd write with an explicit directive (0 continue, 1 flush, 2 end); 2 also retires the stream.
    #[cfg(feature = "zstd")]
    fn zstd_write(&mut self, input: &[u8], directive: u32) -> io::Result<Vec<u8>> {
        let directive = zstd::directive(directive)?;
        match &mut self.writer {
            WebZlibWriter::ZstdEncoder(writer) => writer.write(input, directive),
            WebZlibWriter::ZstdDecoder(writer) => writer.write(input),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a zstd stream",
            )),
        }
    }

    fn finish(self, input: &[u8]) -> io::Result<Vec<u8>> {
        macro_rules! finish {
            ($mut_writer:expr) => {{
                let mut writer = $mut_writer;
                writer.write_all(input)?;
                writer.finish()?
            }};
        }
        let output = match self.writer {
            WebZlibWriter::GzipEncoder(writer) => finish!(writer),
            WebZlibWriter::ZlibEncoder(writer) => finish!(writer),
            WebZlibWriter::DeflateEncoder(writer) => finish!(writer),
            WebZlibWriter::GzipDecoder(writer) => finish!(writer),
            WebZlibWriter::ZlibDecoder(writer) => finish!(writer),
            WebZlibWriter::DeflateDecoder(writer) => finish!(writer),
            WebZlibWriter::BrotliEncoder(mut writer) => {
                writer.write_all(input)?;
                writer.flush()?;
                (*writer).into_inner()
            }
            WebZlibWriter::BrotliDecoder(mut decoder) => {
                let queue = decoder.reader.get_mut();
                queue.bytes.extend(input);
                queue.eof = true;
                decoder.pull(usize::MAX).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid Brotli stream")
                })?
            }
            #[cfg(feature = "zstd")]
            WebZlibWriter::ZstdEncoder(mut writer) => {
                writer.write(input, zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_end)?
            }
            #[cfg(feature = "zstd")]
            WebZlibWriter::ZstdDecoder(mut writer) => writer.write(input)?,
        };
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gzip_header_declares_the_unix_os_byte_like_node() {
        let bytes =
            super::compress_bytes_with("gzip", b"abc", &super::ZlibOptions::default()).unwrap();
        assert_eq!(&bytes[..3], &[0x1f, 0x8b, 8]);
        assert_eq!(bytes[9], 3, "gzip header OS byte (Node writes 3)");
    }
}
