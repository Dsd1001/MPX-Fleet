use std::fmt;
use std::io;

pub type Result<T> = std::result::Result<T, Error>;

/// Error codes of the MPX/4 specification.
pub mod code {
    pub const NO_ERROR: u64 = 0x00;
    pub const INTERNAL: u64 = 0x01;
    pub const PROTOCOL_VIOLATION: u64 = 0x02;
    pub const AUTHENTICATION_FAILED: u64 = 0x03;
    pub const RESOURCE_LIMIT: u64 = 0x05;
    pub const SESSION_NOT_FOUND: u64 = 0x06;
    pub const SESSION_CONFLICT: u64 = 0x07;
    pub const STREAM_LIMIT: u64 = 0x08;
    pub const FLOW_CONTROL: u64 = 0x09;
    pub const CARRIER_CONFLICT: u64 = 0x0c;
    pub const UNSUPPORTED_PARAMETER: u64 = 0x0d;
    pub const STREAM_STATE: u64 = 0x0e;
    pub const FINAL_SIZE: u64 = 0x0f;
    pub const TRANSMISSION_ID: u64 = 0x10;
}

/// What a failure ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Handshake,
    Carrier,
    Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The peer sent something the protocol does not allow.
    Protocol(&'static str),
    /// The same, with the code and the scope the specification gives it.
    Failure {
        code: u64,
        scope: Scope,
        reason: &'static str,
    },
    Authentication,
    SessionExpired,
    CarrierConflict,
    /// Applies to one request or stream, not to the session.
    Resource(&'static str),
    NoPaths,
    /// The peer ended the stream, a carrier or the session.
    Remote(String),
    Reset(u64),
    Closed,
    Timeout,
    RouteUnknown,
    RouteUnreachable,
    UdpUnsupported,
    Io(io::ErrorKind, String),
    Other(String),
}

impl Error {
    pub fn session(code: u64, reason: &'static str) -> Self {
        Error::Failure { code, scope: Scope::Session, reason }
    }
    pub fn flow(reason: &'static str) -> Self {
        Self::session(code::FLOW_CONTROL, reason)
    }
    pub fn final_size(reason: &'static str) -> Self {
        Self::session(code::FINAL_SIZE, reason)
    }
    pub fn transmission(reason: &'static str) -> Self {
        Self::session(code::TRANSMISSION_ID, reason)
    }
    pub fn state(reason: &'static str) -> Self {
        Self::session(code::STREAM_STATE, reason)
    }
    pub fn violation(reason: &'static str) -> Self {
        Self::session(code::PROTOCOL_VIOLATION, reason)
    }
    pub fn other(text: impl Into<String>) -> Self {
        Error::Other(text.into())
    }

    /// The code to report to the peer when this ends an established session.
    pub fn code(&self) -> u64 {
        match self {
            Error::Failure { code, .. } => *code,
            Error::Resource(_) => code::RESOURCE_LIMIT,
            Error::Authentication => code::AUTHENTICATION_FAILED,
            Error::CarrierConflict => code::CARRIER_CONFLICT,
            Error::SessionExpired => code::SESSION_NOT_FOUND,
            _ => code::PROTOCOL_VIOLATION,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Protocol(reason) => write!(f, "MPX/4 protocol violation: {reason}"),
            Error::Failure { code, reason, .. } => write!(f, "MPX/4 error 0x{code:x}: {reason}"),
            Error::Authentication => f.write_str("MPX/4 authentication failed"),
            Error::SessionExpired => f.write_str("the exit no longer has this session"),
            Error::CarrierConflict => f.write_str("MPX/4 carrier generation conflict"),
            Error::Resource(reason) => write!(f, "MPX/4 resource limit: {reason}"),
            Error::NoPaths => f.write_str("no line of the tunnel is available"),
            Error::Remote(text) | Error::Other(text) => f.write_str(text),
            Error::Reset(code) => write!(f, "the other side reset the stream (0x{code:x})"),
            Error::Closed => f.write_str("closed"),
            Error::Timeout => f.write_str("timed out"),
            Error::RouteUnknown => f.write_str("the exit has no such destination"),
            Error::RouteUnreachable => f.write_str("the exit cannot reach this destination"),
            Error::UdpUnsupported => f.write_str("the exit does not carry UDP to this destination"),
            Error::Io(_, text) => f.write_str(text),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::TimedOut { Error::Timeout } else { Error::Io(e.kind(), e.to_string()) }
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        let kind = match &e {
            Error::Io(kind, _) => *kind,
            Error::Timeout => io::ErrorKind::TimedOut,
            Error::Reset(_) | Error::Remote(_) => io::ErrorKind::ConnectionReset,
            Error::Closed => io::ErrorKind::BrokenPipe,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, e)
    }
}
