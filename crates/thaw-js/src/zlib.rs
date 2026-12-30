//! `node:zlib` host: `__thaw_zlib_hex` (one-shot), `__thaw_zlib_stream_*` (web CompressionStream) and the
//! `__thaw_zlib_async_*` job table the registry shim polls. Same wire protocol as the retired-engine host
//! (the retired engine's compression.rs); pure-Rust flate2 (zlib-rs) + brotli. No engine types: thaw-v8 includes it
//! too; thaw-js's natives are in `zlib_natives.rs`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;

use serde_json::Value as Json;

use crate::net::{Table, With};

#[cfg(feature = "zstd")]
#[path = "zlib/zstd.rs"] // thaw-v8 includes this file by path, where rustfmt would look beside it
pub(crate) mod zstd;

// thaw-js's side of the natives; thaw-v8 includes this file and has its own
#[cfg(feature = "zlib")]
#[path = "zlib_natives.rs"]
mod natives;
#[cfg(feature = "zlib")]
pub(crate) use natives::install;

pub(crate) use crate::hexcodec::{hex_decode, hex_encode};

/// Options accepted by the zlib built-in (`level`, `dictionary`, `maxOutputLength`), decoded from the JSON the JS side passes.
#[derive(Default, Clone)]
pub(crate) struct ZlibOptions {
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
    pub(crate) fn parse(json: &str) -> Self {
        let Ok(Json::Object(map)) = serde_json::from_str(json) else {
            return Self::default();
        };
        let get = |k: &str| map.get(k);
        let num = |k: &str| get(k).and_then(Json::as_f64).filter(|n| *n >= 0.0);
        Self {
            level: num("level").map(|n| n as u32),
            dictionary: match get("dictionary") {
                Some(Json::String(s)) => hex_decode(s),
                _ => Vec::new(),
            },
            max_output: num("maxOutputLength").map(|n| n as usize),
            #[cfg(feature = "zstd")]
            params: match get("params") {
                Some(Json::Array(pairs)) => pairs
                    .iter()
                    .filter_map(|pair| match pair.as_array()?.as_slice() {
                        [key, value] => Some((key.as_f64()? as u32, value.as_f64()? as i32)),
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

pub(crate) type ZlibJobResult = Result<Vec<u8>, String>;

/// Pending jobs by handle, tagged with the realm that started them: only that realm's shim may collect the result.
static JOBS: Table<HashMap<u32, (usize, Receiver<ZlibJobResult>)>> =
    Table::new(|| Mutex::new(HashMap::new()));
/// Finished results not yet taken, tagged with the owning realm (see `active_for`).
pub(crate) static DONE: Table<HashMap<u32, (usize, Vec<u8>)>> =
    Table::new(|| Mutex::new(HashMap::new()));
pub(crate) static STREAMS: Table<HashMap<u32, WebZlibStream>> =
    Table::new(|| Mutex::new(HashMap::new()));
static NEXT_JOB: AtomicU32 = AtomicU32::new(1);
pub(crate) static NEXT_STREAM: AtomicU32 = AtomicU32::new(1);

/// Starts a one-shot (de)compression on its own thread; collected by `poll`.
pub(crate) fn start(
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
pub(crate) fn poll(owner: usize) -> String {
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
                    let q = crate::q(&message);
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

fn zlib_error(code: &str, message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{code}:{message}"))
}

pub(crate) fn compress_bytes_with(
    format: &str,
    value: &[u8],
    options: &ZlibOptions,
) -> io::Result<Vec<u8>> {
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

pub(crate) fn decompress_bytes_with(
    format: &str,
    value: &[u8],
    options: &ZlibOptions,
) -> io::Result<Vec<u8>> {
    use flate2::read::ZlibDecoder;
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
            let queue = std::sync::Arc::new(Mutex::new(PullQueue {
                bytes: value.iter().copied().collect(),
                eof: true,
            }));
            GzipMembers::new(queue)
                .take(limit)
                .read_to_end(&mut output)?;
        }
        "deflateRaw" | "deflate" => {
            output = inflate_with_dictionary(format == "deflate", value, options)?;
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

/// Maximum decoded bytes one stream call returns; the JS side keeps calling (backpressure-aware) while `pending`.
const DECODE_STEP: usize = 16 * 1024;

/// The one mechanism every streaming decoder shares: input is queued by `feed`, decoded output is pulled in bounded
/// pieces, so a decompression bomb is produced one chunk at a time instead of all at once.
trait Decoder {
    fn feed(&mut self, input: &[u8]);
    /// Decodes up to `limit` bytes (`usize::MAX` for all the queued input).
    fn pull(&mut self, limit: usize) -> io::Result<Vec<u8>>;
    /// Whether the last `pull` stopped at its limit with decoded bytes possibly still waiting.
    fn pending(&self) -> bool;
    /// No more input: decode the rest and reject a truncated stream.
    fn end(&mut self) -> io::Result<Vec<u8>>;
}

/// Input queue a reader-style decoder pulls from: `WouldBlock` when drained (more may be fed), EOF once `eof` is set.
#[derive(Default)]
struct PullQueue {
    bytes: std::collections::VecDeque<u8>,
    eof: bool,
}

struct QueueReader(std::sync::Arc<Mutex<PullQueue>>);

impl Read for QueueReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.bytes.is_empty() {
            return if queue.eof {
                Ok(0)
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            };
        }
        let n = buf.len().min(queue.bytes.len());
        for (slot, byte) in buf.iter_mut().zip(queue.bytes.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }
}

/// A `Read`-style decoder (Brotli, gzip) over a `PullQueue`.
struct ReadDecoder {
    queue: std::sync::Arc<Mutex<PullQueue>>,
    reader: Box<dyn Read + Send>,
    pending: bool,
    end_error: Option<&'static str>,
}

impl ReadDecoder {
    fn new<R: Read + Send + 'static>(
        make: impl FnOnce(QueueReader) -> R,
        end_error: Option<&'static str>,
    ) -> Self {
        let queue = std::sync::Arc::new(Mutex::new(PullQueue::default()));
        Self {
            reader: Box::new(make(QueueReader(queue.clone()))),
            queue,
            pending: false,
            end_error,
        }
    }

    /// gunzip over every member of the stream (see `GzipMembers`).
    fn gzip() -> Self {
        let queue = std::sync::Arc::new(Mutex::new(PullQueue::default()));
        Self {
            reader: Box::new(GzipMembers::new(queue.clone())),
            queue,
            pending: false,
            end_error: None,
        }
    }
}

impl Decoder for ReadDecoder {
    fn feed(&mut self, input: &[u8]) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bytes
            .extend(input);
    }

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

    fn pending(&self) -> bool {
        self.pending
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).eof = true;
        self.pull(usize::MAX).map_err(|error| match self.end_error {
            Some(message) => io::Error::new(io::ErrorKind::InvalidData, message),
            None => error,
        })
    }
}

/// The input of a gzip decoder: a buffered view of a `PullQueue` that checks the first four header bytes of every member
/// as they arrive (zlib's messages, and a wrong first byte is rejected at once) and reports `WouldBlock` when drained.
struct MemberInput {
    queue: std::sync::Arc<Mutex<PullQueue>>,
    buf: Vec<u8>,
    pos: usize,
    /// Bytes of the current member consumed so far, and how many of its header bytes were validated.
    offset: usize,
    validated: usize,
}

impl MemberInput {
    fn start_member(&mut self) {
        self.offset = 0;
        self.validated = 0;
    }

    fn check_header(&mut self) -> io::Result<()> {
        let mut index = 0;
        while self.validated < 4
            && self.pos + index < self.buf.len()
            && self.offset + index == self.validated
        {
            let byte = self.buf[self.pos + index];
            let failure = match self.validated {
                0 if byte != 0x1f => Some("incorrect header check"),
                1 if byte != 0x8b => Some("incorrect header check"),
                2 if byte != 8 => Some("unknown compression method"),
                3 if byte & 0xe0 != 0 => Some("unknown header flags set"),
                _ => None,
            };
            if let Some(message) = failure {
                return Err(zlib_error("Z_DATA_ERROR", message));
            }
            self.validated += 1;
            index += 1;
        }
        Ok(())
    }
}

impl Read for MemberInput {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = io::BufRead::fill_buf(self)?;
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        io::BufRead::consume(self, n);
        Ok(n)
    }
}

impl io::BufRead for MemberInput {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.bytes.is_empty() {
                if !queue.eof {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
            } else {
                let n = queue.bytes.len().min(4096);
                self.buf.extend(queue.bytes.drain(..n));
            }
        }
        self.check_header()?;
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amount: usize) {
        self.pos += amount;
        self.offset += amount;
    }
}

enum Members {
    Member(Box<flate2::bufread::GzDecoder<MemberInput>>),
    /// Between members: the next input byte decides (nothing: done; zero: trailing padding; anything else: a member).
    Between(MemberInput),
    Done,
}

/// gunzip as zlib's Node wrapper does it: members follow one another; after one ends a non-zero byte starts the next
/// (so garbage that is not a gzip header is an error) while a zero byte means padding and ends the stream.
struct GzipMembers {
    state: Option<Members>,
}

impl GzipMembers {
    fn new(queue: std::sync::Arc<Mutex<PullQueue>>) -> Self {
        let input = MemberInput {
            queue,
            buf: Vec::new(),
            pos: 0,
            offset: 0,
            validated: 0,
        };
        Self {
            state: Some(Members::Member(Box::new(flate2::bufread::GzDecoder::new(
                input,
            )))),
        }
    }
}

impl Read for GzipMembers {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.state.take().unwrap_or(Members::Done) {
                Members::Member(mut decoder) => match decoder.read(out) {
                    Ok(0) => self.state = Some(Members::Between((*decoder).into_inner())),
                    Ok(n) => {
                        self.state = Some(Members::Member(decoder));
                        return Ok(n);
                    }
                    Err(error) => {
                        self.state = Some(Members::Member(decoder));
                        return Err(error);
                    }
                },
                Members::Between(mut input) => match io::BufRead::fill_buf(&mut input) {
                    Err(error) => {
                        self.state = Some(Members::Between(input));
                        return Err(error);
                    }
                    Ok(next) if next.is_empty() || next[0] == 0 => self.state = Some(Members::Done),
                    Ok(_) => {
                        input.start_member();
                        self.state = Some(Members::Member(Box::new(
                            flate2::bufread::GzDecoder::new(input),
                        )));
                    }
                },
                Members::Done => {
                    self.state = Some(Members::Done);
                    return Ok(0);
                }
            }
        }
    }
}

enum WebZlibWriter {
    GzipEncoder(flate2::write::GzEncoder<Vec<u8>>),
    /// Raw deflate and zlib-wrapped deflate (both on `flate2::Compress`, so `params` can change the level).
    DeflateEncoder(Deflate),
    BrotliEncoder(Box<brotli::CompressorWriter<Vec<u8>>>),
    #[cfg(feature = "zstd")]
    ZstdEncoder(zstd::Compressor),
    /// Every decompressor (gzip, deflate, deflateRaw, Brotli, zstd) is a bounded pull-style `Decoder`.
    Decoder(Box<dyn Decoder + Send>),
}

/// Raw-deflate streaming encoder on top of `flate2::Compress` (flate2's write-side `DeflateEncoder` cannot take a
/// preset dictionary).
struct Deflate {
    compress: flate2::Compress,
    sink: Vec<u8>,
    /// Running adler-32 of the input for a zlib-wrapped stream whose compressor was replaced by `set_level`.
    adler: Option<(u32, u32)>,
    replaced: bool,
}

impl Deflate {
    fn new(compress: flate2::Compress, zlib_header: bool) -> Self {
        Self {
            compress,
            sink: Vec::new(),
            adler: zlib_header.then_some((1, 0)),
            replaced: false,
        }
    }

    /// `deflateParams` after a flush: the stream is byte aligned, so the rest continues with a fresh raw compressor at
    /// the new level (flate2 cannot switch the level of a running one). The new blocks cannot reference the old window.
    fn set_level(&mut self, level: flate2::Compression) {
        self.compress = flate2::Compress::new(level, false);
        self.replaced = true;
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
        if let Some((a, b)) = &mut self.adler {
            for chunk in input.chunks(5552) {
                for &byte in chunk {
                    *a += u32::from(byte);
                    *b += *a;
                }
                *a %= 65521;
                *b %= 65521;
            }
        }
        self.run(input, flate2::FlushCompress::None)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.run(&[], flate2::FlushCompress::Sync)
    }

    fn finish(mut self) -> io::Result<Vec<u8>> {
        self.run(&[], flate2::FlushCompress::Finish)?;
        if let (true, Some((a, b))) = (self.replaced, self.adler) {
            self.sink.extend_from_slice(&((b << 16) | a).to_be_bytes());
        }
        Ok(self.sink)
    }
}

/// Streaming inflate that remembers whether the end of the compressed stream
/// was reached: flate2's write-side decoders report success at `finish()` for
/// a truncated input, which a decompressor must reject.
struct Inflate {
    decompress: flate2::Decompress,
    input: Vec<u8>,
    position: usize,
    ended: bool,
    pending: bool,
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
            input: Vec::new(),
            position: 0,
            ended: false,
            pending: false,
            dictionary,
            dictionary_supplied: false,
        })
    }
}

impl Decoder for Inflate {
    fn feed(&mut self, input: &[u8]) {
        self.input.drain(..self.position);
        self.position = 0;
        self.input.extend_from_slice(input);
    }

    fn pull(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        use flate2::{FlushDecompress, Status};
        let mut out = Vec::new();
        let mut scratch = [0u8; 32 * 1024];
        while !self.ended && out.len() < limit {
            let want = scratch.len().min(limit - out.len());
            let (before_in, before_out) = (self.decompress.total_in(), self.decompress.total_out());
            let result = self.decompress.decompress(
                &self.input[self.position..],
                &mut scratch[..want],
                FlushDecompress::None,
            );
            self.position += (self.decompress.total_in() - before_in) as usize;
            let produced = (self.decompress.total_out() - before_out) as usize;
            out.extend_from_slice(&scratch[..produced]);
            match result {
                Ok(Status::StreamEnd) => self.ended = true,
                Ok(_) => {
                    if produced == 0 && self.decompress.total_in() == before_in {
                        break;
                    }
                }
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
                }
                Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
            }
        }
        self.pending = !self.ended && out.len() >= limit;
        Ok(out)
    }

    fn pending(&self) -> bool {
        self.pending
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        let out = self.pull(usize::MAX)?;
        if !self.ended {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected end of file",
            ));
        }
        Ok(out)
    }
}

pub(crate) struct WebZlibStream {
    writer: WebZlibWriter,
}

impl WebZlibStream {
    /// `zlib.params`: switches a deflate stream to another compression level (the caller flushed first).
    /// Only the level is applied: `flate2` has no strategy setter. `false` for encoders that cannot change it.
    pub(crate) fn set_level(&mut self, level: i32) -> io::Result<bool> {
        match &mut self.writer {
            WebZlibWriter::DeflateEncoder(deflate) => {
                let level = if level < 0 {
                    flate2::Compression::default()
                } else {
                    flate2::Compression::new(level as u32)
                };
                // zlib's deflateParams ends the current block first: sync-flush so the new compressor starts byte aligned
                deflate.flush()?;
                deflate.set_level(level);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Whether the last write stopped at the per-call output cap with more decoded bytes waiting.
    pub(crate) fn pending(&self) -> bool {
        matches!(&self.writer, WebZlibWriter::Decoder(d) if d.pending())
    }

    pub(crate) fn new(operation: &str, format: &str, options: &ZlibOptions) -> io::Result<Self> {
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
                WebZlibWriter::DeflateEncoder(Deflate::new(encoder_state(false)?, false))
            }
            ("compress", "deflate") => {
                WebZlibWriter::DeflateEncoder(Deflate::new(encoder_state(true)?, true))
            }
            ("decompress", "gzip") => WebZlibWriter::Decoder(Box::new(ReadDecoder::gzip())),
            ("decompress", "deflateRaw") => {
                WebZlibWriter::Decoder(Box::new(Inflate::new(false, options.dictionary.clone())?))
            }
            ("decompress", "deflate") => {
                WebZlibWriter::Decoder(Box::new(Inflate::new(true, options.dictionary.clone())?))
            }
            ("compress", "brotli") => WebZlibWriter::BrotliEncoder(Box::new(
                brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22),
            )),
            ("decompress", "brotli") => WebZlibWriter::Decoder(Box::new(ReadDecoder::new(
                |queue| brotli::Decompressor::new(queue, 4096),
                Some("invalid Brotli stream"),
            ))),
            #[cfg(feature = "zstd")]
            ("compress", "zstd") => WebZlibWriter::ZstdEncoder(zstd::Compressor::new(options)?),
            #[cfg(feature = "zstd")]
            ("decompress", "zstd") => {
                WebZlibWriter::Decoder(Box::new(zstd::Decompressor::new(options)?))
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid zlib stream",
                ));
            }
        };
        Ok(Self { writer })
    }

    pub(crate) fn write_and_flush(&mut self, input: &[u8]) -> io::Result<Vec<u8>> {
        macro_rules! write {
            ($writer:expr) => {{
                $writer.write_all(input)?;
                // Node writes with Z_NO_FLUSH: only an explicit `flush()` (an empty write) syncs the stream.
                if input.is_empty() {
                    $writer.flush()?;
                }
                std::mem::take($writer.get_mut())
            }};
        }
        Ok(match &mut self.writer {
            WebZlibWriter::GzipEncoder(writer) => write!(writer),
            WebZlibWriter::DeflateEncoder(writer) => write!(writer),
            WebZlibWriter::BrotliEncoder(writer) => write!(writer),
            #[cfg(feature = "zstd")]
            WebZlibWriter::ZstdEncoder(writer) => writer.write(
                input,
                zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_continue,
            )?,
            WebZlibWriter::Decoder(decoder) => {
                decoder.feed(input);
                decoder.pull(DECODE_STEP)?
            }
        })
    }

    /// One zstd write with an explicit directive (0 continue, 1 flush, 2 end); 2 also retires the stream.
    #[cfg(feature = "zstd")]
    pub(crate) fn zstd_write(&mut self, input: &[u8], directive_code: u32) -> io::Result<Vec<u8>> {
        let directive = zstd::directive(directive_code)?;
        match &mut self.writer {
            WebZlibWriter::ZstdEncoder(writer) => writer.write(input, directive),
            WebZlibWriter::Decoder(decoder) => {
                decoder.feed(input);
                decoder.pull(if directive_code == 2 {
                    usize::MAX
                } else {
                    DECODE_STEP
                })
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a zstd stream",
            )),
        }
    }

    pub(crate) fn finish(self, input: &[u8]) -> io::Result<Vec<u8>> {
        macro_rules! finish {
            ($mut_writer:expr) => {{
                let mut writer = $mut_writer;
                writer.write_all(input)?;
                writer.finish()?
            }};
        }
        let output = match self.writer {
            WebZlibWriter::GzipEncoder(writer) => finish!(writer),
            WebZlibWriter::DeflateEncoder(writer) => finish!(writer),
            WebZlibWriter::BrotliEncoder(mut writer) => {
                writer.write_all(input)?;
                writer.flush()?;
                (*writer).into_inner()
            }
            #[cfg(feature = "zstd")]
            WebZlibWriter::ZstdEncoder(mut writer) => {
                writer.write(input, zstd_safe::zstd_sys::ZSTD_EndDirective::ZSTD_e_end)?
            }
            WebZlibWriter::Decoder(mut decoder) => {
                decoder.feed(input);
                decoder.end()?
            }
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

    #[test]
    fn deflate_level_can_change_between_flushed_writes() {
        use std::io::Read;
        let mut stream =
            super::WebZlibStream::new("compress", "deflate", &super::ZlibOptions::default())
                .unwrap();
        let mut compressed = stream.write_and_flush(b"hello hello hello hello").unwrap();
        assert!(stream.set_level(0).unwrap());
        compressed.extend(stream.write_and_flush(b"world world").unwrap());
        compressed.extend(stream.finish(b"!").unwrap());
        let mut plain = String::new();
        flate2::read::ZlibDecoder::new(&compressed[..])
            .read_to_string(&mut plain)
            .unwrap();
        assert_eq!(plain, "hello hello hello helloworld world!");
    }
}
