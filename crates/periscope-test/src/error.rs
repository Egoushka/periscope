use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorKind {
    /// A wait ran out of time.
    Timeout,
    /// A locator matched several elements where one was needed.
    Strictness,
    /// An `expect` never held.
    Assertion,
    /// Page script threw.
    Script,
    Navigation,
    /// The browser could not be found, started or reached, or answered with a protocol error.
    Browser,
    /// The page, context or browser is closed.
    Closed,
    /// The call itself is wrong: a bad selector, an unknown id, an element of the wrong kind.
    Invalid,
    Unsupported,
}

/// Every failure of this library: a kind a client can branch on and a message a person can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error { kind, message: message.into() }
    }

    pub fn invalid(message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Invalid, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<periscope_driver::Error> for Error {
    fn from(e: periscope_driver::Error) -> Error {
        use periscope_driver::Error as D;
        match e {
            D::Unsupported(m) => Error::new(ErrorKind::Unsupported, m),
            D::Timeout(m) => Error::new(ErrorKind::Timeout, m),
            D::Closed => Error::new(ErrorKind::Closed, "the page, context or browser is closed"),
            D::Script(m) => Error::new(ErrorKind::Script, m),
            other => Error::new(ErrorKind::Browser, other.to_string()),
        }
    }
}
