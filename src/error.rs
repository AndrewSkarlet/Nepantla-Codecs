// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::fmt;

/// Why something could not be decoded.
///
/// After an error the decoder can go on with the next frame.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The data ends before the frame does
    Truncated,
    /// The data is not what the standard says it has to be; what was wrong
    Invalid(&'static str),
    /// The data is right, but it uses something this library does not decode; what
    Unsupported(&'static str),
    /// The check sum of the frame does not match its data
    Checksum,
}

/// `Result` with the [`Error`] of this library
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated => f.write_str("the frame is cut short"),
            Error::Invalid(what) => write!(f, "invalid data: {what}"),
            Error::Unsupported(what) => write!(f, "not supported: {what}"),
            Error::Checksum => f.write_str("the check sum does not match"),
        }
    }
}

impl std::error::Error for Error {}
