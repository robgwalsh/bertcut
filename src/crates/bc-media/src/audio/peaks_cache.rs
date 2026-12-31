use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use bc_core::audio::AudioPeaks;

use super::peaks_builder::{self, PeaksError};
use crate::cancel::CancelToken;
use crate::decode::AudioDecoder;

/// Builds a source's audio envelope once and keeps it on disk, keyed by content key.
///
/// The envelope is a property of the file's contents, not of any edit, so cutting never
/// invalidates it and renaming or moving the recording never orphans it. Two things read it
/// — the waveform lane under the timeline, and the correlation behind the sync key — and
/// both want the whole thing in memory, which at 800 bytes a second is about 3 MB an hour.
///
/// The file is written to a temporary name and moved into place, so an interrupted build
/// leaves no half-written envelope to be loaded as if it were complete.
#[derive(Debug, Clone)]
pub struct AudioPeaksCache {
    directory: PathBuf,
}

/// Identifies the format, so a stale file from an older layout is ignored. "BCPK".
const MAGIC: u32 = 0x4B50_4342;

const VERSION: i32 = 1;

/// Four fields of four bytes before the first float.
const HEADER: usize = 16;

/// What [`AudioPeaksCache::trim`] keeps unless told otherwise: roughly 170 hours of source.
pub const DEFAULT_BUDGET_BYTES: u64 = 512 * 1024 * 1024;

impl AudioPeaksCache {
    /// The cache under a state root's `cache` directory.
    pub fn in_directory(cache_directory: &Path) -> Self {
        Self {
            directory: cache_directory.to_owned(),
        }
    }

    pub fn path_for(&self, content_key: &str) -> PathBuf {
        self.directory.join(content_key).join("peaks.bin")
    }

    pub fn is_built(&self, content_key: &str) -> bool {
        self.path_for(content_key).is_file()
    }

    /// Returns the cached envelope, building it from `source_path` if needed.
    ///
    /// `Ok(None)` when the file has no audio at all, which is an ordinary case — a silent
    /// screen recording is common — and is reported by the caller as "no audio to sync
    /// against" rather than as a failure.
    pub fn get_or_build(
        &self,
        source_path: &Path,
        content_key: &str,
        sample_rate: i32,
        progress: Option<&mut dyn FnMut(f64)>,
        cancel: &CancelToken,
    ) -> Result<Option<AudioPeaks>, PeaksError> {
        if let Some(cached) = self.try_load(content_key) {
            return Ok(Some(cached));
        }

        if !AudioDecoder::has_audio_stream(source_path) {
            return Ok(None);
        }

        let mut decoder = AudioDecoder::open(source_path, sample_rate, 2)?;
        let peaks = peaks_builder::build(&mut decoder, AudioPeaks::DEFAULT_RATE, progress, cancel)?;

        // Best effort, like every cache here: the envelope in hand is still the answer.
        let _ = self.save(content_key, &peaks);
        Ok(Some(peaks))
    }

    /// Loads a cached envelope, or `None` when there is none or it cannot be read.
    ///
    /// Never fails. A corrupt cache entry must degrade to "build it again", never to an
    /// editor that will not open the file.
    pub fn try_load(&self, content_key: &str) -> Option<AudioPeaks> {
        let bytes = fs::read(self.path_for(content_key)).ok()?;
        let (header, body) = bytes.split_at_checked(HEADER)?;

        let field =
            |at: usize| i32::from_le_bytes(header[at..at + 4].try_into().expect("four bytes"));

        if field(0) as u32 != MAGIC || field(4) != VERSION {
            return None;
        }

        let rate = field(8);
        let count = usize::try_from(field(12)).ok()?;
        if rate < 1 {
            return None;
        }

        // Two floats per bucket after the header; anything else is truncated.
        if body.len() != count.checked_mul(8)? {
            return None;
        }

        let floats = |bytes: &[u8]| -> Vec<f32> {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect()
        };
        let (min, max) = body.split_at(count * 4);

        Some(AudioPeaks::new(rate, floats(min), floats(max)))
    }

    pub fn save(&self, content_key: &str, peaks: &AudioPeaks) -> std::io::Result<()> {
        let mut bytes = Vec::with_capacity(HEADER + peaks.count() * 8);

        bytes.extend(MAGIC.to_le_bytes());
        bytes.extend(VERSION.to_le_bytes());
        bytes.extend(peaks.rate().to_le_bytes());
        bytes.extend((peaks.count() as i32).to_le_bytes());

        for value in peaks.min().iter().chain(peaks.max()) {
            bytes.extend(value.to_le_bytes());
        }

        crate::files::write_atomically(&self.path_for(content_key), &bytes)
    }

    /// Deletes the least recently used envelopes until the cache fits a byte budget.
    ///
    /// Nothing else ever removes one. An envelope costs about 3 MB an hour of source and is
    /// keyed by content key, so a machine that edits a lot of footage accumulates them
    /// indefinitely — 512 MB is roughly 170 hours, which is far past the point where the
    /// oldest is worth keeping and still small enough to be nobody's problem.
    ///
    /// Ordered by last *access* rather than last write: an envelope is written once and then
    /// only ever read, so write time says when the file was first seen and access time says
    /// when it last mattered. Windows keeps access time by default; where it is stale the
    /// ordering degrades to write time, which is the behaviour this replaced anyway.
    ///
    /// It deletes the `peaks.bin` file and only then the directory that held it, and only if
    /// that leaves it empty — the same rule [`purge_thumbnails`](crate::purge_thumbnails)
    /// follows, and for the same reason: the caches share a directory per content key.
    pub fn trim(&self, budget_bytes: u64) {
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return;
        };

        let mut files: Vec<(PathBuf, u64, SystemTime)> = entries
            .flatten()
            .filter_map(|entry| {
                let file = entry.path().join("peaks.bin");
                let metadata = fs::metadata(&file).ok().filter(|m| m.is_file())?;
                let used = metadata.accessed().or_else(|_| metadata.modified()).ok()?;
                Some((file, metadata.len(), used))
            })
            .collect();

        // Most recently used first, so the budget is spent on what mattered last.
        files.sort_by_key(|file| std::cmp::Reverse(file.2));

        let mut running = 0u64;

        for (file, length, _) in files {
            running += length;
            if running <= budget_bytes {
                continue;
            }

            // A file in use stays; the next trim tries again.
            if fs::remove_file(&file).is_ok()
                && let Some(directory) = file.parent()
            {
                // Fails on a directory that still holds something, which is the rule.
                let _ = fs::remove_dir(directory);
            }
        }
    }
}
