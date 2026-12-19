#![forbid(unsafe_code)]

use core::ops::DerefMut;

const MAX_LINE_BYTES: usize = 64 << 10;
const MAX_LINE_WIRE_BYTES: usize = MAX_LINE_BYTES + 1;
const MAX_REPLY: usize = 1 << 20;

const SUBSCRIBE_OK_HEADER: &[u8] = b"ok\n";
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

const ERR_NO_REPLY: &[u8] = b"no reply from the app\n";
const ERR_LINE_TOO_LONG: &[u8] = b"gary-wm: stream line exceeded 64 KiB\n";
const ERR_REPLY_TOO_LARGE: &[u8] = b"gary-wm: reply exceeded 1 MiB\n";
const ERR_UNTERMINATED_STREAM: &[u8] = b"gary-wm: socket stream ended before newline\n";
const ERR_READ_FAILED: &[u8] = b"gary-wm: read failed\n";
pub(crate) const ERR_POLL_FAILED: &[u8] = b"gary-wm: kqueue failed\n";
const ERR_WRITE_FAILED: &[u8] = b"gary-wm: write failed\n";
const ERR_OUT_OF_MEMORY: &[u8] = b"gary-wm: out of memory\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamRead {
    Bytes(usize),
    Eof,
    StdoutClosed,
    ReadError,
    PollError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyRead {
    Bytes(usize),
    Eof,
    ReadError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteStatus {
    Ok,
    BrokenPipe,
    Error,
}

pub(crate) trait OutputSink {
    fn write_stdout(&mut self, data: &[u8]) -> WriteStatus;
    fn write_stderr(&mut self, data: &[u8]);
}

pub(crate) trait ReplyIo: OutputSink {
    type ReplyBuf: DerefMut<Target = [u8]>;

    fn read_reply(&mut self, buf: &mut [u8]) -> ReplyRead;
    fn alloc_reply_buf(&mut self, len: usize) -> Option<Self::ReplyBuf>;
}

pub(crate) trait SubscribeIo: ReplyIo {
    fn read_stream(&mut self, buf: &mut [u8]) -> StreamRead;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InvariantViolation(&'static str);

/// Wire-framing state machine for `gary-wm subscribe`.
///
/// States:
/// - `AwaitingHeader { matched }`: accumulating the initial `ok\n` header (`matched < 3`).
/// - `Streaming { cursor, used }`: draining `\n`-delimited lines in `line_buf[cursor..used]`
///   (`cursor <= used <= MAX_LINE_WIRE_BYTES`; when `cursor == 0`, `used <= MAX_LINE_BYTES`).
/// - `ReadingReply { used }`: accumulating a non-`ok\n` reply up to `MAX_REPLY` bytes
///   (`used <= MAX_REPLY`).
/// - `Done`: terminal state.
///
/// Events: `ReadBytes(n)`, `LineWritten`, `Eof`, `StdoutClosed`, `ReadFailed`,
/// `PollFailed`, `WriteFailed`, `OutOfMemory`.
///
/// Transitions:
/// - `AwaitingHeader` + `ReadBytes` -> `AwaitingHeader` (prefix of `ok\n`)
///   | `Streaming` (`ok\n` matched) | `ReadingReply` (diverged from `ok\n`)
/// - `AwaitingHeader` + `Eof` -> `Done` + `Fail(ERR_NO_REPLY)`
/// - `Streaming` + `ReadBytes` | `LineWritten` -> `Streaming` + `EmitLine` | `CompactAndRead`
///   | `ReadStream` | `Done` + `Fail(ERR_LINE_TOO_LONG)`
/// - `Streaming` + `Eof` -> `Done` + (`ExitOk` if `used == cursor` else `Fail(ERR_UNTERMINATED_STREAM)`)
/// - `ReadingReply` + `ReadBytes` -> `ReadingReply` + `ReadReply` (<= `MAX_REPLY`)
///   | `Done` + `Fail(ERR_REPLY_TOO_LARGE)` (> `MAX_REPLY`)
/// - `ReadingReply` + `Eof` -> `Done` + `DeliverReply { len: used }`
/// - Any non-terminal + `StdoutClosed` -> `Done` + `ExitOk`
/// - Any non-terminal + `ReadFailed` | `PollFailed` | `WriteFailed` | `OutOfMemory` -> `Done` + `Fail`
/// - `Done` + any event -> `Done` + `ExitOk`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubscribeState {
    AwaitingHeader { matched: usize },
    Streaming { cursor: usize, used: usize },
    ReadingReply { used: usize },
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SubscribeEvent {
    ReadBytes(usize),
    LineWritten,
    Eof,
    StdoutClosed,
    ReadFailed,
    PollFailed,
    WriteFailed,
    OutOfMemory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
enum SubscribeEffect {
    ReadStream { offset: usize },
    CompactAndRead { keep_from: usize, used: usize },
    EmitLine { start: usize, end: usize },
    ReadReply { offset: usize },
    DeliverReply { len: usize },
    Fail(&'static [u8]),
    ExitOk,
}

impl SubscribeState {
    fn check_invariants(self) -> Result<(), InvariantViolation> {
        match self {
            Self::AwaitingHeader { matched } => {
                if matched >= SUBSCRIBE_OK_HEADER.len() {
                    return Err(InvariantViolation(
                        "awaiting-header matched count reached header length",
                    ));
                }
                Ok(())
            }
            Self::Streaming { cursor, used } => {
                if cursor > used {
                    return Err(InvariantViolation("streaming cursor passed buffered end"));
                }
                if used > MAX_LINE_WIRE_BYTES {
                    return Err(InvariantViolation(
                        "streaming buffer exceeded max line wire size",
                    ));
                }
                if cursor == 0 && used > MAX_LINE_BYTES {
                    return Err(InvariantViolation(
                        "streaming line exceeded max line bytes without newline",
                    ));
                }
                Ok(())
            }
            Self::ReadingReply { used } => {
                if used > MAX_REPLY {
                    return Err(InvariantViolation("reply buffer exceeded max reply size"));
                }
                Ok(())
            }
            Self::Done => Ok(()),
        }
    }

    fn step(&mut self, event: SubscribeEvent, line_buf: &[u8]) -> SubscribeEffect {
        let effect = match (*self, event) {
            (Self::AwaitingHeader { matched }, SubscribeEvent::ReadBytes(n)) => {
                if n == 0 {
                    SubscribeEffect::ReadStream { offset: matched }
                } else {
                    match matched
                        .checked_add(n)
                        .and_then(|used| line_buf.get(..used).map(|w| (used, w)))
                    {
                        None => {
                            *self = Self::Done;
                            SubscribeEffect::Fail(ERR_READ_FAILED)
                        }
                        Some((used, window))
                            if used < SUBSCRIBE_OK_HEADER.len()
                                && SUBSCRIBE_OK_HEADER.starts_with(window) =>
                        {
                            *self = Self::AwaitingHeader { matched: used };
                            SubscribeEffect::ReadStream { offset: used }
                        }
                        Some((used, window)) if window.starts_with(SUBSCRIBE_OK_HEADER) => {
                            *self = Self::Streaming {
                                cursor: SUBSCRIBE_OK_HEADER.len(),
                                used,
                            };
                            self.drain_streaming(line_buf)
                        }
                        Some((used, _)) if used > MAX_REPLY => {
                            *self = Self::Done;
                            SubscribeEffect::Fail(ERR_REPLY_TOO_LARGE)
                        }
                        Some((used, _)) => {
                            *self = Self::ReadingReply { used };
                            SubscribeEffect::ReadReply { offset: used }
                        }
                    }
                }
            }
            (Self::AwaitingHeader { matched }, SubscribeEvent::LineWritten) => {
                SubscribeEffect::ReadStream { offset: matched }
            }
            (Self::AwaitingHeader { .. }, SubscribeEvent::Eof) => {
                *self = Self::Done;
                SubscribeEffect::Fail(ERR_NO_REPLY)
            }

            (Self::Streaming { cursor, used }, SubscribeEvent::ReadBytes(n)) => {
                match used.checked_add(n) {
                    Some(next_used)
                        if next_used <= MAX_LINE_WIRE_BYTES && next_used <= line_buf.len() =>
                    {
                        *self = Self::Streaming {
                            cursor,
                            used: next_used,
                        };
                        self.drain_streaming(line_buf)
                    }
                    Some(_) | None => {
                        *self = Self::Done;
                        SubscribeEffect::Fail(ERR_LINE_TOO_LONG)
                    }
                }
            }
            (Self::Streaming { .. }, SubscribeEvent::LineWritten) => self.drain_streaming(line_buf),
            (Self::Streaming { cursor, used }, SubscribeEvent::Eof) => {
                *self = Self::Done;
                if used > cursor {
                    SubscribeEffect::Fail(ERR_UNTERMINATED_STREAM)
                } else {
                    SubscribeEffect::ExitOk
                }
            }

            (Self::ReadingReply { used }, SubscribeEvent::ReadBytes(n)) => {
                match used.checked_add(n) {
                    Some(next_used) if next_used <= MAX_REPLY => {
                        *self = Self::ReadingReply { used: next_used };
                        SubscribeEffect::ReadReply { offset: next_used }
                    }
                    Some(_) | None => {
                        *self = Self::Done;
                        SubscribeEffect::Fail(ERR_REPLY_TOO_LARGE)
                    }
                }
            }
            (Self::ReadingReply { used }, SubscribeEvent::LineWritten) => {
                SubscribeEffect::ReadReply { offset: used }
            }
            (Self::ReadingReply { used }, SubscribeEvent::Eof) => {
                *self = Self::Done;
                SubscribeEffect::DeliverReply { len: used }
            }

            (
                Self::AwaitingHeader { .. } | Self::Streaming { .. } | Self::ReadingReply { .. },
                SubscribeEvent::StdoutClosed,
            ) => {
                *self = Self::Done;
                SubscribeEffect::ExitOk
            }
            (
                Self::AwaitingHeader { .. } | Self::Streaming { .. } | Self::ReadingReply { .. },
                SubscribeEvent::ReadFailed,
            ) => {
                *self = Self::Done;
                SubscribeEffect::Fail(ERR_READ_FAILED)
            }
            (
                Self::AwaitingHeader { .. } | Self::Streaming { .. } | Self::ReadingReply { .. },
                SubscribeEvent::PollFailed,
            ) => {
                *self = Self::Done;
                SubscribeEffect::Fail(ERR_POLL_FAILED)
            }
            (
                Self::AwaitingHeader { .. } | Self::Streaming { .. } | Self::ReadingReply { .. },
                SubscribeEvent::WriteFailed,
            ) => {
                *self = Self::Done;
                SubscribeEffect::Fail(ERR_WRITE_FAILED)
            }
            (
                Self::AwaitingHeader { .. } | Self::Streaming { .. } | Self::ReadingReply { .. },
                SubscribeEvent::OutOfMemory,
            ) => {
                *self = Self::Done;
                SubscribeEffect::Fail(ERR_OUT_OF_MEMORY)
            }

            (
                Self::Done,
                SubscribeEvent::ReadBytes(_)
                | SubscribeEvent::LineWritten
                | SubscribeEvent::Eof
                | SubscribeEvent::StdoutClosed
                | SubscribeEvent::ReadFailed
                | SubscribeEvent::PollFailed
                | SubscribeEvent::WriteFailed
                | SubscribeEvent::OutOfMemory,
            ) => SubscribeEffect::ExitOk,
        };
        debug_assert_eq!(self.check_invariants(), Ok(()));
        effect
    }

    fn drain_streaming(&mut self, line_buf: &[u8]) -> SubscribeEffect {
        let Self::Streaming { cursor, used } = *self else {
            return SubscribeEffect::ExitOk;
        };
        let Some(remaining) = line_buf.get(cursor..used) else {
            *self = Self::Done;
            return SubscribeEffect::Fail(ERR_LINE_TOO_LONG);
        };
        if let Some(rel) = remaining.iter().position(|&b| b == b'\n') {
            let end = cursor + rel;
            *self = Self::Streaming {
                cursor: end + 1,
                used,
            };
            return SubscribeEffect::EmitLine { start: cursor, end };
        }
        if cursor > 0 {
            let kept = used - cursor;
            *self = Self::Streaming {
                cursor: 0,
                used: kept,
            };
            return SubscribeEffect::CompactAndRead {
                keep_from: cursor,
                used,
            };
        }
        if used >= MAX_LINE_WIRE_BYTES {
            *self = Self::Done;
            return SubscribeEffect::Fail(ERR_LINE_TOO_LONG);
        }
        SubscribeEffect::ReadStream { offset: used }
    }
}

pub(crate) fn run_subscribe<Io: SubscribeIo>(io: &mut Io) -> i32 {
    let mut line_buf = [0u8; MAX_LINE_WIRE_BYTES];
    let mut heap_buf: Option<Io::ReplyBuf> = None;
    let mut state = SubscribeState::AwaitingHeader { matched: 0 };
    let mut effect = SubscribeEffect::ReadStream { offset: 0 };

    loop {
        let event = match effect {
            SubscribeEffect::ReadStream { offset } => read_stream_event(io, &mut line_buf, offset),
            SubscribeEffect::CompactAndRead { keep_from, used } => {
                let kept = used.saturating_sub(keep_from);
                if keep_from < used && used <= line_buf.len() {
                    line_buf.copy_within(keep_from..used, 0);
                }
                read_stream_event(io, &mut line_buf, kept)
            }
            SubscribeEffect::EmitLine { start, end } => {
                let line = line_buf.get(start..end).unwrap_or_default();
                let trimmed = line.strip_prefix(UTF8_BOM).unwrap_or(line);
                match write_stdout_line(io, trimmed) {
                    WriteStatus::Ok => SubscribeEvent::LineWritten,
                    WriteStatus::BrokenPipe => SubscribeEvent::StdoutClosed,
                    WriteStatus::Error => SubscribeEvent::WriteFailed,
                }
            }
            SubscribeEffect::ReadReply { offset } => {
                match read_reply_chunk(io, &mut line_buf, &mut heap_buf, offset) {
                    ReplyChunk::Bytes(n) => SubscribeEvent::ReadBytes(n),
                    ReplyChunk::Eof => SubscribeEvent::Eof,
                    ReplyChunk::OutOfMemory => SubscribeEvent::OutOfMemory,
                    ReplyChunk::ReadFailed => SubscribeEvent::ReadFailed,
                }
            }
            SubscribeEffect::DeliverReply { len } => {
                let raw = match heap_buf.as_deref() {
                    Some(buf) => buf.get(..len).unwrap_or_default(),
                    None => line_buf.get(..len).unwrap_or_default(),
                };
                return deliver_raw_reply(raw, io);
            }
            SubscribeEffect::Fail(msg) => {
                io.write_stderr(msg);
                return 1;
            }
            SubscribeEffect::ExitOk => return 0,
        };
        effect = state.step(event, &line_buf);
    }
}

pub(crate) fn run_reply<Io: ReplyIo>(io: &mut Io) -> i32 {
    let mut small = [0u8; 8192];
    let mut heap_buf: Option<Io::ReplyBuf> = None;
    let mut used = 0usize;

    loop {
        match read_reply_chunk(io, &mut small, &mut heap_buf, used) {
            ReplyChunk::Bytes(n) => {
                let Some(next) = used.checked_add(n) else {
                    io.write_stderr(ERR_REPLY_TOO_LARGE);
                    return 1;
                };
                if next > MAX_REPLY {
                    io.write_stderr(ERR_REPLY_TOO_LARGE);
                    return 1;
                }
                used = next;
            }
            ReplyChunk::Eof => {
                let raw = match heap_buf.as_deref() {
                    Some(buf) => buf.get(..used).unwrap_or_default(),
                    None => small.get(..used).unwrap_or_default(),
                };
                return deliver_raw_reply(raw, io);
            }
            ReplyChunk::OutOfMemory => {
                io.write_stderr(ERR_OUT_OF_MEMORY);
                return 1;
            }
            ReplyChunk::ReadFailed => {
                io.write_stderr(ERR_READ_FAILED);
                return 1;
            }
        }
    }
}

fn deliver_raw_reply<W: OutputSink>(raw: &[u8], out: &mut W) -> i32 {
    let raw = raw.strip_prefix(UTF8_BOM).unwrap_or(raw);
    let Some(nl) = raw.iter().position(|&b| b == b'\n') else {
        out.write_stderr(ERR_NO_REPLY);
        return 1;
    };
    let header = raw.get(..nl).unwrap_or_default();
    let body = raw.get(nl + 1..).unwrap_or_default();
    let ok = header == b"ok";
    if !body.is_empty() {
        if ok {
            match write_stdout_line(out, body) {
                WriteStatus::Ok | WriteStatus::BrokenPipe => {}
                WriteStatus::Error => {
                    out.write_stderr(ERR_WRITE_FAILED);
                    return 1;
                }
            }
        } else {
            out.write_stderr(body);
            out.write_stderr(b"\n");
        }
    }
    i32::from(!ok)
}

fn read_stream_event<Io: SubscribeIo>(
    io: &mut Io,
    line_buf: &mut [u8],
    offset: usize,
) -> SubscribeEvent {
    let Some(dst) = line_buf.get_mut(offset..) else {
        return SubscribeEvent::ReadFailed;
    };
    match io.read_stream(dst) {
        StreamRead::Bytes(n) => SubscribeEvent::ReadBytes(n),
        StreamRead::Eof => SubscribeEvent::Eof,
        StreamRead::StdoutClosed => SubscribeEvent::StdoutClosed,
        StreamRead::ReadError => SubscribeEvent::ReadFailed,
        StreamRead::PollError => SubscribeEvent::PollFailed,
    }
}

enum ReplyChunk {
    Bytes(usize),
    Eof,
    OutOfMemory,
    ReadFailed,
}

fn read_reply_chunk<Io: ReplyIo>(
    io: &mut Io,
    stack_buf: &mut [u8],
    heap_buf: &mut Option<Io::ReplyBuf>,
    offset: usize,
) -> ReplyChunk {
    let target = if let Some(buf) = heap_buf.as_deref_mut() {
        buf
    } else if offset < stack_buf.len() {
        stack_buf
    } else {
        let Some(mut buf) = io.alloc_reply_buf(MAX_REPLY + 1) else {
            return ReplyChunk::OutOfMemory;
        };
        if buf.len() <= MAX_REPLY {
            return ReplyChunk::OutOfMemory;
        }
        let Some(src) = stack_buf.get(..offset) else {
            return ReplyChunk::ReadFailed;
        };
        let Some(dst) = buf.get_mut(..offset) else {
            return ReplyChunk::OutOfMemory;
        };
        dst.copy_from_slice(src);
        &mut **heap_buf.insert(buf)
    };
    let Some(dst) = target.get_mut(offset..) else {
        return ReplyChunk::ReadFailed;
    };
    match io.read_reply(dst) {
        ReplyRead::Bytes(n) => ReplyChunk::Bytes(n),
        ReplyRead::Eof => ReplyChunk::Eof,
        ReplyRead::ReadError => ReplyChunk::ReadFailed,
    }
}

fn write_stdout_line<W: OutputSink>(out: &mut W, body: &[u8]) -> WriteStatus {
    if !body.is_empty() {
        match out.write_stdout(body) {
            WriteStatus::Ok => {}
            other => return other,
        }
    }
    out.write_stdout(b"\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::thread;

    struct MemoryIo<R> {
        reader: R,
        max_chunk: usize,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        stdout_mode: WriteStatus,
        fail_alloc: bool,
        inject_stream: Option<StreamRead>,
    }

    impl MemoryIo<Cursor<Vec<u8>>> {
        fn from_bytes(bytes: Vec<u8>) -> Self {
            Self::new(Cursor::new(bytes))
        }
    }

    impl<R: Read> MemoryIo<R> {
        fn new(reader: R) -> Self {
            Self {
                reader,
                max_chunk: usize::MAX,
                stdout: Vec::new(),
                stderr: Vec::new(),
                stdout_mode: WriteStatus::Ok,
                fail_alloc: false,
                inject_stream: None,
            }
        }

        fn with_chunk_limit(mut self, max_chunk: usize) -> Self {
            self.max_chunk = max_chunk;
            self
        }

        fn stderr_str(&self) -> &str {
            core::str::from_utf8(&self.stderr).unwrap()
        }
    }

    impl<R: Read> OutputSink for MemoryIo<R> {
        fn write_stdout(&mut self, data: &[u8]) -> WriteStatus {
            match self.stdout_mode {
                WriteStatus::Ok => {
                    self.stdout.extend_from_slice(data);
                    WriteStatus::Ok
                }
                other => other,
            }
        }

        fn write_stderr(&mut self, data: &[u8]) {
            self.stderr.extend_from_slice(data);
        }
    }

    impl<R: Read> ReplyIo for MemoryIo<R> {
        type ReplyBuf = Box<[u8]>;

        fn read_reply(&mut self, buf: &mut [u8]) -> ReplyRead {
            let cap = buf.len().min(self.max_chunk);
            match self.reader.read(&mut buf[..cap]) {
                Ok(0) => ReplyRead::Eof,
                Ok(n) => ReplyRead::Bytes(n),
                Err(_) => ReplyRead::ReadError,
            }
        }

        fn alloc_reply_buf(&mut self, len: usize) -> Option<Self::ReplyBuf> {
            if self.fail_alloc {
                return None;
            }
            Some(vec![0u8; len].into_boxed_slice())
        }
    }

    impl<R: Read> SubscribeIo for MemoryIo<R> {
        fn read_stream(&mut self, buf: &mut [u8]) -> StreamRead {
            if let Some(injected) = self.inject_stream.take() {
                return injected;
            }
            match self.read_reply(buf) {
                ReplyRead::Bytes(n) => StreamRead::Bytes(n),
                ReplyRead::Eof => StreamRead::Eof,
                ReplyRead::ReadError => StreamRead::ReadError,
            }
        }
    }

    fn run_over_unix_pair(payload: Vec<u8>) -> (i32, Vec<u8>, Vec<u8>) {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        let peer = thread::spawn(move || {
            let _ignored = writer.write_all(&payload);
            let _ignored = writer.shutdown(Shutdown::Write);
        });
        let mut io = MemoryIo::new(reader);
        let code = run_subscribe(&mut io);
        peer.join().unwrap();
        (code, io.stdout, io.stderr)
    }

    #[test]
    fn valid_20_kib_and_exact_64_kib_lines_succeed_verbatim() {
        let line_20k = "a".repeat(20 << 10);
        let line_64k = "b".repeat(MAX_LINE_BYTES);
        let mut wire = Vec::new();
        wire.extend_from_slice(b"ok\n");
        wire.extend_from_slice(line_20k.as_bytes());
        wire.push(b'\n');
        wire.extend_from_slice(line_64k.as_bytes());
        wire.push(b'\n');

        let mut expected = Vec::new();
        expected.extend_from_slice(line_20k.as_bytes());
        expected.push(b'\n');
        expected.extend_from_slice(line_64k.as_bytes());
        expected.push(b'\n');

        for chunk in [usize::MAX, 4096, 17, 1] {
            let mut io = MemoryIo::from_bytes(wire.clone()).with_chunk_limit(chunk);
            assert_eq!(run_subscribe(&mut io), 0, "chunk={chunk}");
            assert_eq!(io.stdout, expected, "chunk={chunk}");
            assert!(io.stderr.is_empty(), "chunk={chunk}");
        }

        let (code, stdout, stderr) = run_over_unix_pair(wire);
        assert_eq!(code, 0);
        assert_eq!(stdout, expected);
        assert!(stderr.is_empty());
    }

    #[test]
    fn exact_64_kib_line_following_header_in_same_initial_chunk_succeeds() {
        let line_64k = "x".repeat(MAX_LINE_BYTES);
        let mut wire = b"ok\n".to_vec();
        wire.extend_from_slice(line_64k.as_bytes());
        wire.push(b'\n');

        let mut io = MemoryIo::from_bytes(wire);
        assert_eq!(run_subscribe(&mut io), 0);
        assert_eq!(io.stdout.len(), MAX_LINE_BYTES + 1);
        assert_eq!(&io.stdout[..MAX_LINE_BYTES], line_64k.as_bytes());
        assert_eq!(io.stdout[MAX_LINE_BYTES], b'\n');
        assert!(io.stderr.is_empty());
    }

    #[test]
    fn line_of_65537_bytes_fails_with_clear_stderr_diagnostic() {
        for trailing_newline in [true, false] {
            let mut wire = b"ok\n".to_vec();
            wire.extend(std::iter::repeat_n(b'z', MAX_LINE_BYTES + 1));
            if trailing_newline {
                wire.push(b'\n');
            }

            let mut io = MemoryIo::from_bytes(wire.clone());
            assert_eq!(run_subscribe(&mut io), 1);
            assert!(io.stdout.is_empty());
            assert!(
                io.stderr_str().contains("64 KiB"),
                "unexpected stderr: {:?}",
                io.stderr_str()
            );

            let (code, stdout, stderr) = run_over_unix_pair(wire);
            assert_eq!(code, 1);
            assert!(stdout.is_empty());
            assert_eq!(stderr, ERR_LINE_TOO_LONG);
        }
    }

    #[test]
    fn non_empty_unterminated_eof_fails_with_stderr_diagnostic() {
        for tail_len in [1usize, 100, 20 << 10, MAX_LINE_BYTES] {
            let mut wire = b"ok\nfirst\n".to_vec();
            wire.extend(std::iter::repeat_n(b'q', tail_len));

            let mut io = MemoryIo::from_bytes(wire.clone());
            assert_eq!(run_subscribe(&mut io), 1, "tail_len={tail_len}");
            assert_eq!(io.stdout, b"first\n");
            assert_eq!(io.stderr, ERR_UNTERMINATED_STREAM);

            let (code, stdout, stderr) = run_over_unix_pair(wire);
            assert_eq!(code, 1, "tail_len={tail_len}");
            assert_eq!(stdout, b"first\n");
            assert_eq!(stderr, ERR_UNTERMINATED_STREAM);
        }
    }

    #[test]
    fn error_reply_larger_than_16_kib_and_up_to_1_mib_prints_full_message() {
        for body_len in [24 << 10, 100 << 10, MAX_REPLY - b"error\n".len()] {
            let body = vec![b'e'; body_len];
            let mut wire = b"error\n".to_vec();
            wire.extend_from_slice(&body);

            let mut expected_stderr = body.clone();
            expected_stderr.push(b'\n');

            let mut io = MemoryIo::from_bytes(wire.clone()).with_chunk_limit(4096);
            assert_eq!(run_subscribe(&mut io), 1, "body_len={body_len}");
            assert!(io.stdout.is_empty());
            assert_eq!(io.stderr, expected_stderr, "body_len={body_len}");

            if body_len == (24 << 10) {
                let (code, stdout, stderr) = run_over_unix_pair(wire);
                assert_eq!(code, 1);
                assert!(stdout.is_empty());
                assert_eq!(stderr, expected_stderr);
            }
        }
    }

    #[test]
    fn error_reply_exceeding_1_mib_fails_with_clear_stderr_diagnostic() {
        let mut wire = b"error\n".to_vec();
        wire.extend(std::iter::repeat_n(b'e', MAX_REPLY));

        let mut io = MemoryIo::from_bytes(wire);
        assert_eq!(run_subscribe(&mut io), 1);
        assert!(io.stdout.is_empty());
        assert_eq!(io.stderr, ERR_REPLY_TOO_LARGE);
    }

    #[test]
    fn header_edge_cases_and_bom_stripping() {
        for short in [b"".as_slice(), b"o".as_slice(), b"ok".as_slice()] {
            let mut io = MemoryIo::from_bytes(short.to_vec()).with_chunk_limit(1);
            assert_eq!(run_subscribe(&mut io), 1);
            assert!(io.stdout.is_empty());
            assert_eq!(io.stderr, ERR_NO_REPLY);
        }

        let mut diverged = b"oops\n".to_vec();
        diverged.extend(std::iter::repeat_n(b'd', 24 << 10));
        let mut io = MemoryIo::from_bytes(diverged).with_chunk_limit(1);
        assert_eq!(run_subscribe(&mut io), 1);
        assert!(io.stdout.is_empty());
        assert_eq!(io.stderr.len(), (24 << 10) + 1);
        assert!(io.stderr[..(24 << 10)].iter().all(|&b| b == b'd'));
        assert_eq!(io.stderr[24 << 10], b'\n');

        let mut io = MemoryIo::from_bytes(b"ok\n\xEF\xBB\xBFhello\n\n".to_vec());
        assert_eq!(run_subscribe(&mut io), 0);
        assert_eq!(io.stdout, b"hello\n\n");
        assert!(io.stderr.is_empty());
    }

    #[test]
    fn io_and_poll_and_oom_errors_report_stderr_and_exit_nonzero() {
        let mut io = MemoryIo::from_bytes(b"ok\nhello\n".to_vec());
        io.inject_stream = Some(StreamRead::ReadError);
        assert_eq!(run_subscribe(&mut io), 1);
        assert_eq!(io.stderr, ERR_READ_FAILED);

        let mut io = MemoryIo::from_bytes(b"ok\nhello\n".to_vec());
        io.inject_stream = Some(StreamRead::PollError);
        assert_eq!(run_subscribe(&mut io), 1);
        assert_eq!(io.stderr, ERR_POLL_FAILED);

        let mut io = MemoryIo::from_bytes(b"ok\nhello\n".to_vec());
        io.stdout_mode = WriteStatus::Error;
        assert_eq!(run_subscribe(&mut io), 1);
        assert_eq!(io.stderr, ERR_WRITE_FAILED);

        let mut io = MemoryIo::from_bytes(b"ok\nhello\n".to_vec());
        io.stdout_mode = WriteStatus::BrokenPipe;
        assert_eq!(run_subscribe(&mut io), 0);
        assert!(io.stderr.is_empty());

        let mut io = MemoryIo::from_bytes(b"ok\nhello\n".to_vec());
        io.inject_stream = Some(StreamRead::StdoutClosed);
        assert_eq!(run_subscribe(&mut io), 0);
        assert!(io.stderr.is_empty());

        let mut big_err = b"error\n".to_vec();
        big_err.extend(std::iter::repeat_n(b'e', MAX_LINE_WIRE_BYTES + 10));
        let mut io = MemoryIo::from_bytes(big_err);
        io.fail_alloc = true;
        assert_eq!(run_subscribe(&mut io), 1);
        assert_eq!(io.stderr, ERR_OUT_OF_MEMORY);
    }

    #[test]
    fn run_reply_handles_small_large_and_overflow() {
        let mut io = MemoryIo::from_bytes(b"ok\nhello".to_vec());
        assert_eq!(run_reply(&mut io), 0);
        assert_eq!(io.stdout, b"hello\n");
        assert!(io.stderr.is_empty());

        let mut big = b"ok\n".to_vec();
        big.extend(std::iter::repeat_n(b'm', 24 << 10));
        let mut io = MemoryIo::from_bytes(big);
        assert_eq!(run_reply(&mut io), 0);
        assert_eq!(io.stdout.len(), (24 << 10) + 1);
        assert!(io.stderr.is_empty());

        let mut over = b"ok\n".to_vec();
        over.extend(std::iter::repeat_n(b'm', MAX_REPLY));
        let mut io = MemoryIo::from_bytes(over);
        assert_eq!(run_reply(&mut io), 1);
        assert!(io.stdout.is_empty());
        assert_eq!(io.stderr, ERR_REPLY_TOO_LARGE);
    }
}
