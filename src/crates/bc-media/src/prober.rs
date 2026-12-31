use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bc_core::media::SourceIndex;
use bc_core::model::SourceMedia;
use bc_core::time::Rational;
use sha2::{Digest, Sha256};

use crate::process;
use crate::runtime::FfmpegRuntime;
use crate::source_index_cache::SourceIndexCache;

/// What an import produced.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub media: SourceMedia,
    pub index: Arc<SourceIndex>,
}

/// Why a file could not be probed.
#[derive(Debug)]
pub enum ProbeError {
    NotFound(PathBuf),
    Io(std::io::Error),
    /// ffprobe ran and refused the file; the text is what it said.
    Ffprobe {
        code: Option<i32>,
        message: String,
    },
    NoVideoStream(PathBuf),
    NoVideoPackets(PathBuf),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProbeError::NotFound(path) => write!(f, "Source file not found: {}", path.display()),
            ProbeError::Io(error) => write!(f, "{error}"),
            ProbeError::Ffprobe {
                code: Some(code),
                message,
            } => {
                write!(f, "ffprobe failed ({code}): {message}")
            }
            ProbeError::Ffprobe {
                code: None,
                message,
            } => {
                write!(f, "ffprobe did not finish: {message}")
            }
            ProbeError::NoVideoStream(path) => {
                write!(f, "'{}' has no video stream.", path.display())
            }
            ProbeError::NoVideoPackets(path) => {
                write!(f, "'{}' yielded no video packets.", path.display())
            }
        }
    }
}

impl std::error::Error for ProbeError {}

impl From<std::io::Error> for ProbeError {
    fn from(error: std::io::Error) -> Self {
        ProbeError::Io(error)
    }
}

/// Reads a media file's properties and builds its per-frame timestamp index.
pub struct MediaProber {
    ffprobe: PathBuf,
    cache: SourceIndexCache,
    launches: AtomicUsize,
}

/// A two-hour recording indexes in a couple of seconds; this is for a file on a share that
/// has gone away, not for a slow one.
const PROBE_TIMEOUT: Duration = Duration::from_secs(600);

impl MediaProber {
    pub fn new(runtime: &FfmpegRuntime, cache: SourceIndexCache) -> Self {
        Self {
            ffprobe: runtime.ffprobe_path(),
            cache,
            launches: AtomicUsize::new(0),
        }
    }

    /// ffprobe processes this prober has launched, ever.
    ///
    /// What the index cache exists to drive to zero on a repeat open. Counted rather than
    /// timed, for the reason `VideoDecoder::seek_count` gives.
    pub fn probe_launches(&self) -> usize {
        self.launches.load(Ordering::Relaxed)
    }

    /// Probes a file, building its [`SourceIndex`]. Blocks; callers run it off the UI thread.
    ///
    /// This is the step that makes variable frame rate a non-issue. Screen recorders emit
    /// VFR routinely, so a frame's timestamp cannot be computed from a nominal rate; the
    /// packet pass below records the real timestamps once, and everything above the decoder
    /// then works in exact frame indices.
    ///
    /// The content key is computed first because it is the cache key, and it is two 1 MiB
    /// reads regardless of file size. On a hit the three ffprobe launches below never happen
    /// — which is what a repeat open, an append, and a session restore all are.
    pub fn probe(&self, path: &Path) -> Result<ProbeResult, ProbeError> {
        if !path.is_file() {
            return Err(ProbeError::NotFound(path.to_owned()));
        }

        let content_key = compute_content_key(path)?;
        let path_text = path.to_string_lossy();

        if let Some(cached) = self.cache.load(&content_key, &path_text) {
            return Ok(cached);
        }

        let streams = self.read_stream_info(path)?;
        let index = self.read_frame_index(path)?;

        let media = SourceMedia {
            id: 0,
            path: path_text.into_owned(),
            content_key: content_key.clone(),
            frame_count: index.frame_count() as i64,
            width: streams.width,
            height: streams.height,
            frame_rate: streams.average_frame_rate,
            is_variable_frame_rate: index.looks_variable_rate(),
            has_audio: streams.has_audio,
            audio_sample_rate: streams.audio_sample_rate,
            video_codec: streams.video_codec,
            pixel_format: streams.pixel_format,
        };

        let result = ProbeResult {
            media,
            index: Arc::new(index),
        };
        self.cache.save(&content_key, &result);

        Ok(result)
    }

    fn read_stream_info(&self, path: &Path) -> Result<StreamInfo, ProbeError> {
        let json = self.run_probe(&["-v", "error", "-show_streams", "-of", "json"], path)?;

        let document: serde_json::Value =
            serde_json::from_str(&json).map_err(|e| ProbeError::Ffprobe {
                code: Some(0),
                message: e.to_string(),
            })?;

        let streams = document["streams"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let of_type = |kind: &str| {
            streams
                .iter()
                .find(|s| s["codec_type"].as_str() == Some(kind))
        };

        let video = of_type("video").ok_or_else(|| ProbeError::NoVideoStream(path.to_owned()))?;
        let audio = of_type("audio");

        let rate = |name: &str| {
            video[name]
                .as_str()
                .and_then(Rational::parse)
                .filter(|rate| rate.num > 0)
        };
        let dimension = |name: &str| {
            video[name]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0)
        };
        let text = |name: &str| video[name].as_str().unwrap_or("").to_owned();

        Ok(StreamInfo {
            width: dimension("width"),
            height: dimension("height"),
            average_frame_rate: rate("avg_frame_rate")
                .or_else(|| rate("r_frame_rate"))
                .unwrap_or(Rational::from_int(30)),
            video_codec: text("codec_name"),
            pixel_format: text("pix_fmt"),
            has_audio: audio.is_some(),
            audio_sample_rate: audio
                .and_then(|a| a["sample_rate"].as_str())
                .and_then(|rate| rate.parse().ok())
                .unwrap_or(48000),
        })
    }

    /// Reads every video packet's timestamp and keyframe flag.
    ///
    /// Packets rather than frames, because `-show_packets` does not decode — it only parses
    /// the container, so a two-hour recording indexes in a couple of seconds instead of
    /// minutes.
    fn read_frame_index(&self, path: &Path) -> Result<SourceIndex, ProbeError> {
        let time_base_text = self.run_probe(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=time_base",
                "-of",
                "default=nw=1:nk=1",
            ],
            path,
        )?;

        let time_base = Rational::parse(time_base_text.trim()).unwrap_or(Rational::new(1, 90000));

        let csv = self.run_probe(
            &[
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time,flags",
                "-of",
                "csv=p=0",
            ],
            path,
        )?;

        let mut pts: Vec<i64> = Vec::with_capacity(4096);
        let mut key_frames: Vec<i32> = Vec::with_capacity(256);

        for line in csv.lines() {
            let Some((time_text, flags)) = line.trim().split_once(',') else {
                continue;
            };
            if time_text.is_empty() || time_text == "N/A" {
                continue;
            }
            let Ok(seconds) = time_text.parse::<f64>() else {
                continue;
            };

            // 'K' in the flags column marks a keyframe.
            if flags.contains('K') {
                key_frames.push(pts.len() as i32);
            }

            pts.push((seconds / time_base.approx()).round_ties_even() as i64);
        }

        if pts.is_empty() {
            return Err(ProbeError::NoVideoPackets(path.to_owned()));
        }

        // Packets are in decode order; presentation order is what the timeline needs.
        if !pts.is_sorted() {
            let key_set: std::collections::HashSet<i64> =
                key_frames.iter().map(|&i| pts[i as usize]).collect();
            pts.sort_unstable();
            key_frames = (0..pts.len())
                .filter(|&i| key_set.contains(&pts[i]))
                .map(|i| i as i32)
                .collect();
        }

        if key_frames.first() != Some(&0) {
            key_frames.insert(0, 0);
        }

        Ok(SourceIndex::new(time_base, pts, key_frames))
    }

    fn run_probe(&self, args: &[&str], path: &Path) -> Result<String, ProbeError> {
        self.launches.fetch_add(1, Ordering::Relaxed);

        let mut all: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        all.push(path.as_os_str());

        let captured = process::run(&self.ffprobe, &all, PROBE_TIMEOUT)?;

        if !captured.succeeded() {
            return Err(ProbeError::Ffprobe {
                code: captured.status.and_then(|status| status.code()),
                message: captured.stderr.trim().to_owned(),
            });
        }

        Ok(captured.stdout)
    }
}

struct StreamInfo {
    width: i32,
    height: i32,
    average_frame_rate: Rational,
    video_codec: String,
    pixel_format: String,
    has_audio: bool,
    audio_sample_rate: i32,
}

/// A stable identity for a file's contents: length, first 1 MiB, last 1 MiB.
///
/// Two constant-time reads regardless of file size, and stable across rename, move, and
/// copy — so an autosaved session survives the user reorganising their recordings. Hashing
/// the whole file would stall import for seconds on a 4K source; keying on path and mtime
/// would break the moment anything is moved.
pub fn compute_content_key(path: &Path) -> std::io::Result<String> {
    const WINDOW: u64 = 1024 * 1024;

    let mut file = File::open(path)?;
    let length = file.metadata()?.len();

    let mut sha = Sha256::new();
    sha.update((length as i64).to_le_bytes());

    let mut buffer = Vec::with_capacity(WINDOW as usize);
    file.by_ref().take(WINDOW).read_to_end(&mut buffer)?;
    sha.update(&buffer);

    if length > WINDOW {
        file.seek(SeekFrom::Start(WINDOW.max(length - WINDOW)))?;
        buffer.clear();
        file.by_ref().take(WINDOW).read_to_end(&mut buffer)?;
        sha.update(&buffer);
    }

    Ok(sha
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
