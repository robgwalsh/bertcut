//! Reads and writes autosaved sessions.
//!
//! A session is keyed by the content key of its first source, which is how reopening a
//! video restores the edits made to it last time without any Save or Open-project step.
//!
//! Writes go to a temporary file and are then swapped in, keeping the file replaced as a
//! `.bak`. A crash mid-write therefore cannot leave a torn session file — the worst case is
//! losing the last few hundred milliseconds of edits.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::app_paths;
use crate::model::{BaseSegment, CropSpan, OutputFormat, OverlayClip, Project, RectI, SourceMedia};
use crate::time::{FrameRange, Rational};

/// Serialized form of a project. Compact, versioned, and human-readable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ProjectDocument {
    /// Schema version. The loader switches on this.
    pub v: i32,
    pub width: i32,
    pub height: i32,

    /// Frame rate as "num/den" — never a float, which would not round-trip.
    pub rate: String,
    pub sample_rate: i32,
    pub sources: Vec<SourceDocument>,

    /// Base segments as [length, sourceId, sourceStart]; timeline starts are implied.
    pub base: Vec<Vec<i64>>,

    /// Crops as [start, end, x, y, w, h].
    pub crops: Vec<Vec<i64>>,

    /// Overlays as [start, end, sourceId, sourceStart, x, y, w, h, muted] and, for a clip
    /// showing a cut-out region rather than the whole source, four more: [sx, sy, sw, sh].
    ///
    /// A row is read by its length, so the short form is the whole-source clip.
    pub overlays: Vec<Vec<i64>>,
}

impl Default for ProjectDocument {
    fn default() -> Self {
        Self {
            v: 1,
            width: 0,
            height: 0,
            rate: "30/1".to_owned(),
            sample_rate: 48000,
            sources: Vec::new(),
            base: Vec::new(),
            crops: Vec::new(),
            overlays: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SourceDocument {
    pub id: i32,
    pub path: String,
    pub content_key: String,
    pub frame_count: i64,
    pub width: i32,
    pub height: i32,
    pub rate: String,
    pub vfr: bool,
    pub has_audio: bool,
    pub audio_sample_rate: i32,
    pub codec: String,
    pub pixel_format: String,
}

impl Default for SourceDocument {
    fn default() -> Self {
        Self {
            id: 0,
            path: String::new(),
            content_key: String::new(),
            frame_count: 0,
            width: 0,
            height: 0,
            rate: "30/1".to_owned(),
            vfr: false,
            has_audio: false,
            audio_sample_rate: 0,
            codec: String::new(),
            pixel_format: String::new(),
        }
    }
}

/// Where a session's file is, under the state root.
pub fn path_for(session_key: &str) -> PathBuf {
    path_in(&app_paths::sessions(), session_key)
}

/// Where a session's file is, under an explicit sessions directory.
pub fn path_in(sessions: &Path, session_key: &str) -> PathBuf {
    sessions.join(session_key).join("project.json")
}

/// Writes a session, replacing any previous one atomically.
pub fn save(session_key: &str, project: &Project) -> std::io::Result<()> {
    save_in(&app_paths::sessions(), session_key, project)
}

pub fn save_in(sessions: &Path, session_key: &str, project: &Project) -> std::io::Result<()> {
    let json =
        serde_json::to_string_pretty(&to_document(project)).map_err(std::io::Error::other)?;
    app_paths::write_atomically(&path_in(sessions, session_key), &json, true)
}

/// Loads a session, or `None` when none exists or it cannot be read.
///
/// Falls back to the backup before giving up, and never fails: a corrupt session must
/// degrade to "start fresh", not to an app that will not open the file at all.
pub fn try_load(session_key: &str) -> Option<Project> {
    try_load_in(&app_paths::sessions(), session_key)
}

pub fn try_load_in(sessions: &Path, session_key: &str) -> Option<Project> {
    let path = path_in(sessions, session_key);

    // The file, then its backup, then a fresh start.
    [path.clone(), app_paths::with_suffix(&path, ".bak")]
        .iter()
        .find_map(|candidate| {
            let text = fs::read_to_string(candidate).ok()?;
            let document: ProjectDocument = serde_json::from_str(&text).ok()?;
            from_document(&document)
        })
}

pub fn to_document(p: &Project) -> ProjectDocument {
    ProjectDocument {
        v: 1,
        width: p.output.width,
        height: p.output.height,
        rate: p.output.frame_rate.to_string(),
        sample_rate: p.output.sample_rate,
        sources: p
            .sources
            .iter()
            .map(|s| SourceDocument {
                id: s.id,
                path: s.path.clone(),
                content_key: s.content_key.clone(),
                frame_count: s.frame_count,
                width: s.width,
                height: s.height,
                rate: s.frame_rate.to_string(),
                vfr: s.is_variable_frame_rate,
                has_audio: s.has_audio,
                audio_sample_rate: s.audio_sample_rate,
                codec: s.video_codec.clone(),
                pixel_format: s.pixel_format.clone(),
            })
            .collect(),
        base: p
            .base
            .iter()
            .map(|b| {
                vec![
                    b.length_frames,
                    i64::from(b.source_id),
                    b.source_start_frame,
                ]
            })
            .collect(),
        crops: p
            .crops
            .iter()
            .map(|c| {
                let r = c.rect;
                vec![
                    c.range.start,
                    c.range.end,
                    i64::from(r.x),
                    i64::from(r.y),
                    i64::from(r.w),
                    i64::from(r.h),
                ]
            })
            .collect(),
        overlays: p
            .overlays
            .iter()
            .map(|o| {
                let d = o.dest;
                let mut row = vec![
                    o.range.start,
                    o.range.end,
                    i64::from(o.source_id),
                    o.source_start_frame,
                    i64::from(d.x),
                    i64::from(d.y),
                    i64::from(d.w),
                    i64::from(d.h),
                    i64::from(o.muted),
                ];
                if let Some(src) = o.src {
                    row.extend([src.x, src.y, src.w, src.h].map(i64::from));
                }
                row
            })
            .collect(),
    }
}

/// The project a document describes, or `None` for a version this build does not read or
/// a row too short to be what it claims.
pub fn from_document(d: &ProjectDocument) -> Option<Project> {
    if d.v != 1 {
        return None;
    }

    let rate = |text: &str| Rational::parse(text).unwrap_or(Rational::from_int(30));
    let int = |value: i64| i32::try_from(value).ok();
    let rect = |row: &[i64]| {
        Some(RectI::new(
            int(row[0])?,
            int(row[1])?,
            int(row[2])?,
            int(row[3])?,
        ))
    };

    let output = OutputFormat {
        width: d.width,
        height: d.height,
        frame_rate: rate(&d.rate),
        sample_rate: d.sample_rate,
    };

    let sources = d
        .sources
        .iter()
        .map(|s| SourceMedia {
            id: s.id,
            path: s.path.clone(),
            content_key: s.content_key.clone(),
            frame_count: s.frame_count,
            width: s.width,
            height: s.height,
            frame_rate: rate(&s.rate),
            is_variable_frame_rate: s.vfr,
            has_audio: s.has_audio,
            audio_sample_rate: s.audio_sample_rate,
            video_codec: s.codec.clone(),
            pixel_format: s.pixel_format.clone(),
        })
        .collect();

    // Timeline positions are the running total of the lengths, so they are recomputed
    // rather than stored — the file cannot disagree with itself about where a segment sits.
    let mut start = 0i64;
    let mut segments = Vec::with_capacity(d.base.len());
    for b in &d.base {
        let &[length, source_id, source_start] = b.get(..3)? else {
            return None;
        };
        segments.push(BaseSegment::new(
            start,
            length,
            int(source_id)?,
            source_start,
        ));
        start += length;
    }

    let crops = d
        .crops
        .iter()
        .map(|c| {
            Some(CropSpan::new(
                FrameRange::new(*c.first()?, *c.get(1)?),
                rect(c.get(2..6)?)?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;

    let overlays = d
        .overlays
        .iter()
        .map(|o| {
            let head = o.get(..9)?;
            Some(OverlayClip {
                range: FrameRange::new(head[0], head[1]),
                source_id: int(head[2])?,
                source_start_frame: head[3],
                dest: rect(&head[4..8])?,
                src: if o.len() >= 13 {
                    Some(rect(&o[9..13])?)
                } else {
                    None
                },
                muted: head[8] != 0,
            })
        })
        .collect::<Option<Vec<_>>>()?;

    Some(Project {
        output,
        sources,
        base: segments.into(),
        crops: crops.into(),
        overlays: overlays.into(),
    })
}
