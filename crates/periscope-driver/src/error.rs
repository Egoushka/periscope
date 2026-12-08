use std::fmt;

#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Error {
    /// The engine or protocol cannot do this (e.g. screencast on Lightpanda or Firefox).
    Unsupported(String),
    /// No element carries this ref (it may have been removed, or the snapshot is stale).
    ElementNotFound(String),
    /// The browser answered with a protocol error.
    Protocol { code: Option<i64>, message: String },
    /// A wait or a protocol call ran past its timeout.
    Timeout(String),
    /// The connection, page or context is closed.
    Closed,
    /// Page JavaScript threw during `evaluate`.
    Script(String),
    /// Endpoint discovery or the WebSocket handshake failed.
    Connect(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
            Error::ElementNotFound(r) => write!(f, "element not found: {r}"),
            Error::Protocol { code: Some(c), message } => write!(f, "protocol error {c}: {message}"),
            Error::Protocol { code: None, message } => write!(f, "protocol error: {message}"),
            Error::Timeout(m) => write!(f, "timeout: {m}"),
            Error::Closed => write!(f, "closed"),
            Error::Script(m) => write!(f, "script error: {m}"),
            Error::Connect(m) => write!(f, "connect: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    pub(crate) fn protocol(message: impl Into<String>) -> Self {
        Error::Protocol { code: None, message: message.into() }
    }
}
