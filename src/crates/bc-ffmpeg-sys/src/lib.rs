//! FFmpeg's libraries, loaded at run time from a directory the caller names.
//!
//! **Never from the search path.** A machine can have any number of FFmpeg builds on it —
//! one beside a media player, one in a package manager's shims — and binding to whichever
//! the loader finds first means struct layouts from one major version read through the
//! headers of another. Every library here is opened by its full path, in dependency order,
//! so the ones it needs are already in the process by the time it asks for them.
//!
//! **The bindings are checked in**, under `generated/`, written by
//! `tools/gen-ffmpeg-bindings.ps1` from the n8.1 headers. `tools/ffmpeg` holds only the
//! DLLs, so generating at build time would need headers and libclang on every machine that
//! builds. What keeps the checked-in layouts honest is [`Ffmpeg::load`] refusing any
//! libavcodec whose major version is not the one they were generated for: a struct read at
//! the wrong offsets is a crash somewhere else, later, with nothing pointing here.
//!
//! Only what the decoders call is bound — some forty functions. A missing one fails the
//! load, not the first call.

use std::ffi::c_int;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[rustfmt::skip]
mod generated {
    pub mod types;
    pub mod avcodec;
    pub mod avformat;
    pub mod avutil;
    pub mod swresample;
    pub mod swscale;
}

pub use generated::avcodec::AvCodec;
pub use generated::avformat::AvFormat;
pub use generated::avutil::AvUtil;
pub use generated::swresample::SwResample;
pub use generated::swscale::SwScale;
pub use generated::types::*;

/// The libavcodec major version the checked-in bindings describe.
pub const AVCODEC_MAJOR: u32 = LIBAVCODEC_VERSION_MAJOR;

/// "No timestamp": `AV_NOPTS_VALUE`, a macro bindgen cannot evaluate.
pub const AV_NOPTS_VALUE: i64 = i64::MIN;

/// End of file: `AVERROR_EOF`, which is `-MKTAG('E','O','F',' ')`.
pub const AVERROR_EOF: c_int = -(i32::from_le_bytes(*b"EOF "));

/// The C runtime's `EAGAIN`, as FFmpeg's own build sees it.
pub const EAGAIN: c_int = 11;

/// `AVERROR(e)`: FFmpeg reports a POSIX error as its negation.
pub const fn averror(errno: c_int) -> c_int {
    -errno
}

/// `av_q2d`, which is an inline function in the headers and so is in no library.
pub fn av_q2d(q: AVRational) -> f64 {
    f64::from(q.num) / f64::from(q.den)
}

/// Why the libraries could not be used.
#[derive(Debug)]
pub enum LoadError {
    /// A library was missing, would not load, or lacks a function the bindings name.
    Library {
        path: PathBuf,
        source: libloading::Error,
    },

    /// The libraries are a different FFmpeg line from the one the bindings describe.
    WrongVersion { directory: PathBuf, found: u32 },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Library { path, source } => {
                write!(f, "Could not load {}: {source}", path.display())
            }
            LoadError::WrongVersion { directory, found } => write!(
                f,
                "The FFmpeg in {} is libavcodec {found}; this build needs {AVCODEC_MAJOR}.",
                directory.display()
            ),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            LoadError::Library { source, .. } => Some(source),
            LoadError::WrongVersion { .. } => None,
        }
    }
}

/// The five libraries, loaded. Each field's methods are the C functions of that library.
pub struct Ffmpeg {
    pub avutil: AvUtil,
    pub swresample: SwResample,
    pub swscale: SwScale,
    pub avcodec: AvCodec,
    pub avformat: AvFormat,
    directory: PathBuf,
}

impl Ffmpeg {
    /// Loads the libraries from `directory` and nowhere else.
    pub fn load(directory: &Path) -> Result<Ffmpeg, LoadError> {
        // An absolute path is what makes the altered search path below defined at all.
        let directory = std::path::absolute(directory).unwrap_or_else(|_| directory.to_owned());

        let open = |name: &str| -> Result<libloading::Library, LoadError> {
            let path = directory.join(name);

            // The altered search path looks for a library's own imports beside it before
            // anywhere else. Dependency order already puts them in the process; this is for
            // the day a build splits something out into a DLL nothing here names.
            //
            // SAFETY: loading runs the library's initialisers. These are FFmpeg's own
            // libraries from a directory the caller chose, which is the trust this whole
            // crate rests on.
            unsafe {
                libloading::os::windows::Library::load_with_flags(
                    &path,
                    libloading::os::windows::LOAD_WITH_ALTERED_SEARCH_PATH,
                )
            }
            .map(libloading::Library::from)
            .map_err(|source| LoadError::Library { path, source })
        };

        let missing = |name: &str| {
            let path = directory.join(name);
            move |source| LoadError::Library { path, source }
        };

        // Dependency order: avutil is under everything, avformat is on top.
        //
        // SAFETY (each `from_library`): the signatures were generated from the headers of
        // the major version checked just below, so a symbol found is called as it was
        // declared.
        let avutil = open("avutil-60.dll")?;
        let avutil = unsafe { AvUtil::from_library(avutil) }.map_err(missing("avutil-60.dll"))?;

        let swresample = open("swresample-6.dll")?;
        let swresample =
            unsafe { SwResample::from_library(swresample) }.map_err(missing("swresample-6.dll"))?;

        let swscale = open("swscale-9.dll")?;
        let swscale =
            unsafe { SwScale::from_library(swscale) }.map_err(missing("swscale-9.dll"))?;

        let avcodec = open("avcodec-62.dll")?;
        let avcodec =
            unsafe { AvCodec::from_library(avcodec) }.map_err(missing("avcodec-62.dll"))?;

        let avformat = open("avformat-62.dll")?;
        let avformat =
            unsafe { AvFormat::from_library(avformat) }.map_err(missing("avformat-62.dll"))?;

        // The file names carry the major version already, so this can only fail on a file
        // that was renamed — which is exactly the case where nothing else would notice.
        //
        // SAFETY: takes nothing and returns an integer.
        let found = unsafe { avcodec.avcodec_version() } >> 16;
        if found != AVCODEC_MAJOR {
            return Err(LoadError::WrongVersion { directory, found });
        }

        Ok(Ffmpeg {
            avutil,
            swresample,
            swscale,
            avcodec,
            avformat,
            directory,
        })
    }

    /// Where these libraries were loaded from.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// What FFmpeg has to say about an error code.
    pub fn describe(&self, code: c_int) -> String {
        let mut buffer = [0u8; AV_ERROR_MAX_STRING_SIZE as usize];

        // SAFETY: the buffer is as long as it is said to be, and av_strerror terminates
        // what it writes.
        let known = unsafe {
            self.avutil
                .av_strerror(code, buffer.as_mut_ptr().cast(), buffer.len())
        };

        let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
        let text = String::from_utf8_lossy(&buffer[..end]).into_owned();

        if known < 0 && text.is_empty() {
            format!("error {code}")
        } else {
            text
        }
    }
}

static LOADED: OnceLock<Ffmpeg> = OnceLock::new();

/// Loads the libraries for the whole process, once.
///
/// The first directory wins: a second call with another one is answered with what is
/// already loaded, because two FFmpegs in one process share global state neither expects.
/// Callers that care compare [`Ffmpeg::directory`].
pub fn init(directory: &Path) -> Result<&'static Ffmpeg, LoadError> {
    if let Some(loaded) = LOADED.get() {
        return Ok(loaded);
    }

    let loaded = Ffmpeg::load(directory)?;

    // The level is process-wide, and the default prints every decoder's remarks about every
    // stream to a console nobody is reading.
    //
    // SAFETY: sets an integer.
    unsafe { loaded.avutil.av_log_set_level(AV_LOG_ERROR as c_int) };

    Ok(LOADED.get_or_init(|| loaded))
}

/// The libraries [`init`] loaded, or `None` before it has succeeded.
pub fn get() -> Option<&'static Ffmpeg> {
    LOADED.get()
}
