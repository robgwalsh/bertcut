use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use bc_core::export::EncoderCapabilities;
use serde::{Deserialize, Serialize};

/// What a previous launch worked out about the ffmpeg it found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct CapabilityDocument {
    /// Schema version. The loader refuses anything else.
    pub v: i32,

    /// The exe this describes, with the size and timestamp it had when probed.
    pub path: String,
    pub length: u64,

    /// When the exe was last written, in nanoseconds since the Unix epoch.
    pub write_nanos: u128,
    pub version: String,
    pub encoders: Vec<String>,
    pub filters: Vec<String>,
    pub cuda_decode: bool,
}

impl Default for CapabilityDocument {
    fn default() -> Self {
        Self {
            v: VERSION,
            path: String::new(),
            length: 0,
            write_nanos: 0,
            version: String::new(),
            encoders: Vec::new(),
            filters: Vec::new(),
            cuda_decode: false,
        }
    }
}

const VERSION: i32 = 1;

/// Remembers the answer [`FfmpegRuntime::locate`](crate::FfmpegRuntime::locate) paid for
/// last time.
///
/// Locating ffmpeg is the single largest thing between the process starting and the window
/// existing: `-version`, `-encoders`, `-filters` and `-hwaccels`, then a real 256x256 encode
/// per candidate hardware encoder and a CUDA device open — five to eight child processes,
/// each mapping ~139 MB of shared libraries, and each self-measured at 150-300 ms. None of
/// it changes between launches on a machine that has not been touched, and all of it was
/// being paid again every time.
///
/// **The fingerprint is the exe's path, length and write time**, so a hit costs one stat and
/// launches nothing at all — not even `-version`, whose banner is stored rather than
/// re-read. An update replaces the binaries and changes the fingerprint, so a new build is
/// never described by an old answer.
///
/// What a fingerprint cannot see is the *machine* changing underneath it — a card removed, a
/// driver rolled back — which would leave a cached NVENC claiming to work. That is why
/// [`invalidate`](Self::invalidate) exists and why the export path calls it when an encoder
/// fails to initialise: the cache is a memo of a measurement, and the measurement is retaken
/// the moment reality disagrees with it.
#[derive(Debug, Clone)]
pub struct CapabilityCache {
    file: PathBuf,
}

impl CapabilityCache {
    /// The cache under a state root's `cache` directory.
    pub fn in_directory(cache_directory: &Path) -> Self {
        Self {
            file: cache_directory.join("ffmpeg-capabilities.json"),
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file
    }

    /// The remembered answer for `exe`, or `None` when there is none, it describes a
    /// different build, or it cannot be read.
    pub fn load(&self, exe: &Path) -> Option<(String, EncoderCapabilities)> {
        let text = fs::read_to_string(&self.file).ok()?;
        let document: CapabilityDocument = serde_json::from_str(&text).ok()?;

        if document.v != VERSION {
            return None;
        }

        let (length, write_nanos) = fingerprint(exe)?;
        let same = document.path.eq_ignore_ascii_case(&exe.to_string_lossy())
            && document.length == length
            && document.write_nanos == write_nanos;
        if !same {
            return None;
        }

        Some((
            document.version,
            EncoderCapabilities {
                encoders: document.encoders.into_iter().collect(),
                filters: document.filters.into_iter().collect(),
                has_cuda_hwaccel: document.cuda_decode,
            },
        ))
    }

    /// Remembers what was probed. Best effort: a cache that cannot be written is not an
    /// error, and failing to write one must never fail a launch.
    pub fn save(&self, exe: &Path, version: &str, capabilities: &EncoderCapabilities) {
        let Some((length, write_nanos)) = fingerprint(exe) else {
            return;
        };

        let sorted = |names: &std::collections::HashSet<String>| {
            let mut names: Vec<String> = names.iter().cloned().collect();
            names.sort();
            names
        };

        let document = CapabilityDocument {
            v: VERSION,
            path: exe.to_string_lossy().into_owned(),
            length,
            write_nanos,
            version: version.to_owned(),
            encoders: sorted(&capabilities.encoders),
            filters: sorted(&capabilities.filters),
            cuda_decode: capabilities.has_cuda_hwaccel,
        };

        let Ok(json) = serde_json::to_string_pretty(&document) else {
            return;
        };
        let _ = crate::files::write_atomically(&self.file, json.as_bytes());
    }

    /// Forgets the remembered answer, so the next launch re-probes.
    ///
    /// Called when an encoder the cache promised turns out not to initialise, which is what
    /// a removed card or a rolled-back driver looks like from here.
    pub fn invalidate(&self) {
        // A failure here is retried by the next launch that finds the encoder still broken.
        let _ = fs::remove_file(&self.file);
    }
}

fn fingerprint(exe: &Path) -> Option<(u64, u128)> {
    let metadata = fs::metadata(exe).ok().filter(|m| m.is_file())?;
    let written = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;

    Some((metadata.len(), written.as_nanos()))
}
