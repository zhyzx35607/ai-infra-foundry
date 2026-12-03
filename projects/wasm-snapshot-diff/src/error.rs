use std::{error::Error as StdError, fmt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    Bounds(String),
    Incompatible(String),
    Patch(String),
    Serialization(String),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) => write!(formatter, "invalid snapshot: {message}"),
            Self::Bounds(message) => write!(formatter, "snapshot limit exceeded: {message}"),
            Self::Incompatible(message) => write!(formatter, "incompatible snapshot: {message}"),
            Self::Patch(message) => write!(formatter, "invalid patch: {message}"),
            Self::Serialization(message) => write!(formatter, "serialization error: {message}"),
            Self::Io(message) => write!(formatter, "I/O error: {message}"),
        }
    }
}

impl StdError for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
