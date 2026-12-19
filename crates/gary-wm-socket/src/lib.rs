#![forbid(unsafe_code)]

mod connection;
mod io;
mod server;

pub use io::{Cancel, Lines, app_is_running, send_to_app, subscribe};
pub use server::{Answer, Handler, Publisher, Server, ServerConfig};

use gary_wm_types::swift::text::{CharacterSet, equal, first_index, trimming};
use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;
use std::{fmt, io as stdio};

pub mod protocol {
    pub const NO_REPLY: &str = "no reply from the app";
}

pub(crate) const MAX_LINE_BYTES: usize = 64 << 10;
pub(crate) const MAX_LINE_LIMIT: Limit = Limit(MAX_LINE_BYTES);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Limit(usize);

impl Limit {
    pub const SWIFT: Self = Self(1 << 20);
    pub const fn new(bytes: usize) -> Option<Self> {
        if bytes == 0 { None } else { Some(Self(bytes)) }
    }
    pub const fn bytes(self) -> usize {
        self.0
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            b if b.is_multiple_of(1 << 20) => write!(f, "{} MiB", b >> 20),
            b if b.is_multiple_of(1 << 10) => write!(f, "{} KiB", b >> 10),
            1 => f.write_str("1 byte"),
            b => write!(f, "{b} bytes"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Reply {
    Ok(String),
    Error(String),
}

impl Reply {
    pub fn ok(text: impl Into<String>) -> Self {
        Self::Ok(text.into())
    }
    pub fn error(text: impl Into<String>) -> Self {
        Self::Error(text.into())
    }
}

pub(crate) fn parse_reply(response: &str) -> Reply {
    let Some(nl) = first_index(response, "\n") else {
        return Reply::error(protocol::NO_REPLY);
    };
    let (head, rest) = response.split_at(nl);
    let text = rest.get(1..).unwrap_or_default().to_owned();
    if equal(head, "ok") {
        Reply::Ok(text)
    } else {
        Reply::Error(text)
    }
}

pub(crate) fn decode(bytes: &[u8]) -> Option<String> {
    String::from_utf8(
        bytes
            .strip_prefix(b"\xEF\xBB\xBF")
            .unwrap_or(bytes)
            .to_vec(),
    )
    .ok()
}

pub(crate) fn trim_request(text: &str) -> &str {
    trimming(text, CharacterSet::WhitespacesAndNewlines)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriberId(pub u64);

impl SubscriberId {
    pub const fn new(number: u64) -> Self {
        Self(number)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Line(Arc<[u8]>);

impl Line {
    pub fn new(text: &str) -> Result<Self, LineError> {
        if text.len() > MAX_LINE_BYTES {
            return Err(LineError(format!("line exceeds {MAX_LINE_BYTES} bytes")));
        }
        if text.contains('\n') {
            return Err(LineError("a stream line cannot hold a line feed".into()));
        }
        Ok(Self(Arc::from_iter(
            text.bytes().chain(std::iter::once(b'\n')),
        )))
    }
    pub fn as_str(&self) -> &str {
        let body = self.0.strip_suffix(b"\n").unwrap_or(&self.0);
        std::str::from_utf8(body).unwrap_or("")
    }
    pub fn encoded(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Line").field(&self.as_str()).finish()
    }
}

macro_rules! str_err {
    ($($name:ident),+) => {$(
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name(pub(crate) String);
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
        }
        impl std::error::Error for $name {}
    )+};
}
str_err!(LineError, SocketError, ServerPanic);

impl ServerPanic {
    pub(crate) fn from_payload(ctx: &str, payload: &(dyn Any + Send)) -> (Self, String) {
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".into());
        (Self(format!("socket: {ctx}: {msg}")), msg)
    }
}

#[derive(Debug)]
pub enum ServerError {
    Listen(PathBuf, stdio::Error),
    AlreadyRunning(PathBuf),
    Spawn(stdio::Error),
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Listen(p, e) => write!(f, "socket: can't listen on {}: {e}", p.display()),
            Self::AlreadyRunning(p) => write!(f, "gary-wm: already running ({})", p.display()),
            Self::Spawn(e) => write!(f, "socket: can't start the server thread: {e}"),
        }
    }
}
impl std::error::Error for ServerError {}
