//! Builders for the fixtures the edit and plan tests share. Spec: `TestProjects.cs`.
#![allow(dead_code)]

use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::model::{BaseSegment, OutputFormat, Project, RectI, SourceMedia};
use bc_core::time::Rational;

pub const OUTPUT_1280: OutputFormat = OutputFormat::new(1280, 768, Rational::from_int(30));

/// A 1280x768, 30 fps source with that many frames.
pub fn source(id: i32, frames: i64) -> SourceMedia {
    source_sized(id, frames, 1280, 768, 30)
}

pub fn source_sized(id: i32, frames: i64, width: i32, height: i32, fps: i32) -> SourceMedia {
    SourceMedia {
        id,
        path: format!(r"C:\media\src{id}.mp4"),
        content_key: format!("key{id}"),
        frame_count: frames,
        width,
        height,
        frame_rate: Rational::from_int(fps),
        is_variable_frame_rate: false,
        has_audio: true,
        audio_sample_rate: 48000,
        video_codec: "h264".to_owned(),
        pixel_format: "yuv420p".to_owned(),
    }
}

pub fn empty() -> Arc<Project> {
    Arc::new(Project::empty(OUTPUT_1280))
}

/// A project with one source of `frames` frames laid end to end on the base track.
/// The C# default is 1000.
pub fn single(frames: i64) -> Arc<Project> {
    timeline_edits::import_source(&empty(), source(0, frames), true)
}

/// A project with two sources, only the first on the base track.
/// The C# defaults are 1000 and 400.
pub fn two_sources(base_frames: i64, overlay_frames: i64) -> Arc<Project> {
    let p = timeline_edits::import_source(&empty(), source(0, base_frames), true);
    timeline_edits::import_source(&p, source(0, overlay_frames), false)
}

/// A crop rect matching the 1280x768 output aspect (5:3), scaled by /2.
/// The C# defaults are x = 100, y = 60.
pub fn half_crop(x: i32, y: i32) -> RectI {
    RectI::new(x, y, 640, 384)
}

/// The same project with its base track replaced.
pub fn with_base(p: &Arc<Project>, segments: &[BaseSegment]) -> Arc<Project> {
    Arc::new(Project {
        base: segments.into(),
        ..Project::clone(p)
    })
}
