// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Audio decoders in pure Rust, with no dependencies and no `unsafe`.
//!
//! Each decoder takes the compressed frames (from a raw file or from a container) and gives back
//! interleaved samples in an [`AudioBuffer`], with the position of every channel.
//!
//! ```no_run
//! use nepantla_codecs::ac3::{AccessUnits, Decoder};
//!
//! let data = std::fs::read("song.ac3")?;
//! let mut decoder = Decoder::new();
//! for unit in AccessUnits::new(&data) {
//!     let audio = decoder.decode(unit)?;
//!     println!("{} Hz, {} channels, {} frames", audio.sample_rate(), audio.channels().count(), audio.frames());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

#[allow(dead_code)] // Some modules do not decode
mod audio;
#[allow(dead_code)] // Each format needs a part of it
mod bits;
mod error;
#[cfg(feature = "ac3")]
mod mdct;
#[cfg(feature = "speex")]
mod ogg;
#[cfg(any(
    feature = "ac3",
    feature = "adpcm",
    feature = "amr",
    feature = "mpeg",
    feature = "musepack",
    feature = "speex"
))]
mod source;

#[cfg(feature = "ac3")]
pub mod ac3;
#[cfg(feature = "adpcm")]
pub mod adpcm;
#[cfg(feature = "amr")]
pub mod amr;
#[cfg(feature = "dts")]
pub mod dts;
#[cfg(feature = "mpeg")]
pub mod mpeg;
#[cfg(feature = "musepack")]
pub mod musepack;
#[cfg(feature = "speex")]
pub mod speex;

pub use audio::{AudioBuffer, Channels};
pub use error::{Error, Result};
