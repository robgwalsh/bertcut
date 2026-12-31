//! In-process decoding through FFmpeg's libraries.

mod audio;
mod video;

use std::ffi::c_int;
use std::fmt;
use std::path::Path;

use bc_ffmpeg_sys::Ffmpeg;

pub use audio::AudioDecoder;
pub use video::{DecodedFrame, VideoDecoder};

/// A decoder could not be opened, or FFmpeg refused something mid-stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    message: String,
}

impl DecodeError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DecodeError {}

/// Loads FFmpeg's libraries from the runtime's directory, once for the process.
///
/// Explicitly from that directory, so a stale FFmpeg elsewhere on the machine can never be
/// the one a decoder binds to.
pub fn ensure_loaded(directory: &Path) -> Result<&'static Ffmpeg, DecodeError> {
    bc_ffmpeg_sys::init(directory).map_err(|e| DecodeError::new(e.to_string()))
}

/// The libraries, for code that can only be reached after [`ensure_loaded`] has succeeded.
pub(crate) fn ffmpeg() -> Result<&'static Ffmpeg, DecodeError> {
    bc_ffmpeg_sys::get()
        .ok_or_else(|| DecodeError::new("FFmpeg has not been loaded; call ensure_loaded first."))
}

/// Turns an FFmpeg return code into a result, naming what was being attempted.
pub(crate) fn check(ffmpeg: &Ffmpeg, code: c_int, doing: &str) -> Result<c_int, DecodeError> {
    if code >= 0 {
        Ok(code)
    } else {
        Err(DecodeError::new(format!(
            "{doing}: {}",
            ffmpeg.describe(code)
        )))
    }
}

/// A path as the NUL-terminated UTF-8 FFmpeg's Windows builds expect.
pub(crate) fn c_path(path: &Path) -> Result<std::ffi::CString, DecodeError> {
    let text = path.to_str().ok_or_else(|| {
        DecodeError::new(format!(
            "'{}' is not a path FFmpeg can be given.",
            path.display()
        ))
    })?;

    std::ffi::CString::new(text).map_err(|_| {
        DecodeError::new(format!(
            "'{}' is not a path FFmpeg can be given.",
            path.display()
        ))
    })
}
