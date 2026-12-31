use std::fs;
use std::path::{Path, PathBuf};

use bc_core::media::SourceIndex;
use bc_core::model::SourceMedia;
use bc_core::time::Rational;

use crate::prober::ProbeResult;

/// Keeps a source's timestamp index on disk, keyed by content key.
///
/// Building one is three ffprobe launches, the last of which walks every packet in the
/// container and parses a line per frame. That is the documented "couple of seconds" for a
/// two-hour recording, and it was being paid again on every open, every append and every
/// session restore of a file already indexed — including at startup, when a restore
/// re-probes each source before the editor is usable.
///
/// **The key is the content key, not the path.** Same reasoning as the envelope beside it:
/// the index is a property of the file's contents, so renaming or moving a recording never
/// orphans it and re-encoding one never gets an answer describing the old file. It is the
/// same `cache/<contentKey>` directory the audio envelope is written into, so nothing here
/// may ever delete that directory wholesale.
///
/// About 864 KB per hour at 30 fps.
#[derive(Debug, Clone)]
pub struct SourceIndexCache {
    directory: PathBuf,
}

/// Identifies the format, so a stale file from an older layout is ignored. "BCIX".
const MAGIC: u32 = 0x5849_4342;

/// 2: strings are length-prefixed with a fixed four bytes.
const VERSION: i32 = 2;

impl SourceIndexCache {
    /// The cache under a state root's `cache` directory.
    pub fn in_directory(cache_directory: &Path) -> Self {
        Self {
            directory: cache_directory.to_owned(),
        }
    }

    pub fn path_for(&self, content_key: &str) -> PathBuf {
        self.directory.join(content_key).join("index.bin")
    }

    /// The remembered probe for this content, or `None` when there is none or it cannot be
    /// read — a cache that cannot be read is a cache miss, never a failure to open a video.
    ///
    /// `path` is stamped into the result rather than compared against: the whole point of
    /// keying by content is that the same bytes under a new name are the same source.
    pub fn load(&self, content_key: &str, path: &str) -> Option<ProbeResult> {
        let bytes = fs::read(self.path_for(content_key)).ok()?;
        let mut reader = Reader { bytes: &bytes };

        if reader.u32()? != MAGIC || reader.i32()? != VERSION {
            return None;
        }

        let time_base = Rational::new(reader.i32()?, reader.i32()?);
        let frame_rate = Rational::new(reader.i32()?, reader.i32()?);

        let width = reader.i32()?;
        let height = reader.i32()?;
        let variable_rate = reader.bool()?;
        let has_audio = reader.bool()?;
        let audio_sample_rate = reader.i32()?;
        let video_codec = reader.string()?;
        let pixel_format = reader.string()?;

        let count = usize::try_from(reader.i32()?)
            .ok()
            .filter(|&count| count > 0)?;
        let pts = (0..count)
            .map(|_| reader.i64())
            .collect::<Option<Vec<_>>>()?;

        let key_count = usize::try_from(reader.i32()?).ok()?;
        let key_frames = (0..key_count)
            .map(|_| reader.i32())
            .collect::<Option<Vec<_>>>()?;

        let media = SourceMedia {
            id: 0,
            path: path.to_owned(),
            content_key: content_key.to_owned(),
            frame_count: count as i64,
            width,
            height,
            frame_rate,
            is_variable_frame_rate: variable_rate,
            has_audio,
            audio_sample_rate,
            video_codec,
            pixel_format,
        };

        Some(ProbeResult {
            media,
            index: SourceIndex::new(time_base, pts, key_frames).into(),
        })
    }

    /// Writes the probe, atomically. Best effort: an optimisation, never a hard dependency,
    /// so failing to cache must never fail an open.
    pub fn save(&self, content_key: &str, result: &ProbeResult) {
        let (index, media) = (&result.index, &result.media);
        let mut bytes =
            Vec::with_capacity(64 + index.pts().len() * 8 + index.key_frames().len() * 4);

        bytes.extend(MAGIC.to_le_bytes());
        bytes.extend(VERSION.to_le_bytes());

        for value in [
            index.time_base().num,
            index.time_base().den,
            media.frame_rate.num,
            media.frame_rate.den,
            media.width,
            media.height,
        ] {
            bytes.extend(value.to_le_bytes());
        }

        bytes.push(u8::from(media.is_variable_frame_rate));
        bytes.push(u8::from(media.has_audio));
        bytes.extend(media.audio_sample_rate.to_le_bytes());

        for text in [&media.video_codec, &media.pixel_format] {
            bytes.extend((text.len() as u32).to_le_bytes());
            bytes.extend(text.as_bytes());
        }

        bytes.extend((index.pts().len() as i32).to_le_bytes());
        for value in index.pts() {
            bytes.extend(value.to_le_bytes());
        }

        bytes.extend((index.key_frames().len() as i32).to_le_bytes());
        for value in index.key_frames() {
            bytes.extend(value.to_le_bytes());
        }

        let _ = crate::files::write_atomically(&self.path_for(content_key), &bytes);
    }
}

/// Little-endian fields off the front of a buffer; `None` the moment it runs short.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.bytes.split_first_chunk::<N>()?;
        self.bytes = rest;
        Some(*head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        self.take().map(i32::from_le_bytes)
    }

    fn i64(&mut self) -> Option<i64> {
        self.take().map(i64::from_le_bytes)
    }

    fn bool(&mut self) -> Option<bool> {
        self.take::<1>().map(|[byte]| byte != 0)
    }

    fn string(&mut self) -> Option<String> {
        let length = self.u32()? as usize;
        let (text, rest) = self.bytes.split_at_checked(length)?;
        self.bytes = rest;
        String::from_utf8(text.to_vec()).ok()
    }
}
