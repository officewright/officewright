use std::{error, fmt};

/// The result of reading a metafile.
pub type Result<T> = std::result::Result<T, Error>;

/// An error from reading a metafile.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The input is no EMF or WMF picture, or its structure is broken.
    #[non_exhaustive]
    Malformed {
        /// Byte offset of the problem in the input.
        offset: usize,
        /// What is wrong.
        message: &'static str,
    },
    /// The picture exceeds one of the [`Limits`](crate::Limits).
    #[non_exhaustive]
    LimitExceeded {
        /// What there is too much of.
        what: &'static str,
        /// The configured maximum.
        maximum: usize,
        /// Byte offset of the record that exceeds it.
        offset: usize,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { offset, message } => {
                write!(f, "metafile: {message} at byte {offset}")
            }
            Self::LimitExceeded {
                what,
                maximum,
                offset,
            } => write!(
                f,
                "metafile: more than {maximum} {what} at byte {offset}, a limit of the reader"
            ),
        }
    }
}

impl error::Error for Error {}

impl From<Error> for officewright_core::Error {
    fn from(err: Error) -> Self {
        let message = err.to_string();
        match err {
            Error::Malformed { .. } => Self::Malformed(message),
            Error::LimitExceeded { .. } => Self::LimitExceeded(message),
        }
    }
}
