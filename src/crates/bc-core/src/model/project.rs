use std::fmt;
use std::sync::Arc;

use crate::time::{FrameRange, Rational};

/// Fixed dimensions and rate of everything this project renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OutputFormat {
    pub width: i32,
    pub height: i32,
    pub frame_rate: Rational,
    pub sample_rate: i32,
}

impl OutputFormat {
    /// An output at the usual 48 kHz.
    pub const fn new(width: i32, height: i32, frame_rate: Rational) -> Self {
        Self {
            width,
            height,
            frame_rate,
            sample_rate: 48000,
        }
    }

    /// The width term of the output's reduced ratio.
    pub fn gcd_width(&self) -> i32 {
        let g = gcd(self.width, self.height);
        if g > 0 { self.width / g } else { self.width }
    }

    /// The height term of the output's reduced ratio.
    pub fn gcd_height(&self) -> i32 {
        let g = gcd(self.width, self.height);
        if g > 0 { self.height / g } else { self.height }
    }
}

fn gcd(mut a: i32, mut b: i32) -> i32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// An imported file. Small and serialized into the document; the heavy per-frame
/// timestamp table lives out of document in `SourceIndex`, keyed by content key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceMedia {
    pub id: i32,
    pub path: String,
    pub content_key: String,
    pub frame_count: i64,
    pub width: i32,
    pub height: i32,
    pub frame_rate: Rational,
    pub is_variable_frame_rate: bool,
    pub has_audio: bool,
    pub audio_sample_rate: i32,
    pub video_codec: String,
    pub pixel_format: String,
}

/// An axis-aligned integer rectangle in output-space pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RectI {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl RectI {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }
}

/// `WxH+X+Y`, the form the harness asserts against.
impl fmt::Display for RectI {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}+{}+{}", self.w, self.h, self.x, self.y)
    }
}

/// One piece of the base track: a contiguous run of source frames occupying a contiguous
/// run of timeline frames.
///
/// `timeline_start` is a denormalized prefix sum of the preceding lengths. It is derived,
/// not authoritative — `project_invariants` enforces that it agrees with the running
/// total, so a segment can never drift out of place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BaseSegment {
    pub timeline_start: i64,
    pub length_frames: i64,
    pub source_id: i32,
    pub source_start_frame: i64,
}

impl BaseSegment {
    pub const fn new(
        timeline_start: i64,
        length_frames: i64,
        source_id: i32,
        source_start_frame: i64,
    ) -> Self {
        Self {
            timeline_start,
            length_frames,
            source_id,
            source_start_frame,
        }
    }

    pub const fn timeline(&self) -> FrameRange {
        FrameRange::from_length(self.timeline_start, self.length_frames)
    }
}

/// A crop applied over a timeline range, zoomed to fill the delivered picture.
///
/// `rect` is in output-space pixels — the frame as it arrives, before anything has been
/// cropped away — so the user drags on exactly what they see. Its shape is free: a crop
/// may be any ratio, and its two dimensions need only be even, which is what ffmpeg's crop
/// filter requires of yuv420p.
///
/// A free ratio has to land somewhere, and it lands on [`Project::delivered_size`]: a crop
/// covering the whole timeline hands its own size to the delivered file, so the picture is
/// neither padded nor stretched. A crop over part of the timeline cannot — one stretch of
/// an edit does not get a resolution of its own — so it zooms to fill as it always did, and
/// distorts if the user drew a shape the output is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CropSpan {
    pub range: FrameRange,
    pub rect: RectI,
}

impl CropSpan {
    pub const fn new(range: FrameRange, rect: RectI) -> Self {
        Self { range, rect }
    }
}

/// A picture-in-picture clip on the overlay track.
///
/// `dest` is in **delivered** pixels — where the clip lands on the finished frame — while
/// `src` is in the overlay source's **own** pixels. The two spaces are one and the same
/// until a whole-timeline crop changes the delivered size, and keeping `src` in the
/// footage's own grid is what lets it survive that: it names a region of a recording,
/// which no later edit moves.
///
/// `src` is `None` for the ordinary clip, which shows its source whole. It is set when a
/// region has been cut out of the picture and laid back over it — a corner of the base
/// blown up in place — which is the one case where a clip shares the base's own source.
///
/// `muted` is still written and still serialized, but nothing reads it: the export mixes
/// the base track and nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OverlayClip {
    pub range: FrameRange,
    pub source_id: i32,
    pub source_start_frame: i64,
    pub dest: RectI,
    pub src: Option<RectI>,
    pub muted: bool,
}

impl OverlayClip {
    /// A clip showing its source whole, muted.
    pub const fn new(
        range: FrameRange,
        source_id: i32,
        source_start_frame: i64,
        dest: RectI,
    ) -> Self {
        Self {
            range,
            source_id,
            source_start_frame,
            dest,
            src: None,
            muted: true,
        }
    }
}

/// The complete, immutable description of an edit. This is the single authority that both
/// the preview compositor and the ffmpeg argument builder derive from.
///
/// Immutability is what makes undo a snapshot stack rather than a set of hand-written
/// inverse operations, and it is what lets the decode and audio threads read the document
/// with no lock while the UI thread edits it. A document is passed around as
/// `Arc<Project>`; an edit that changes nothing hands back the same `Arc`, and "the same
/// document" is `Arc::ptr_eq`.
///
/// Equality is by content — two documents describing an identical edit compare equal —
/// which is what "did this change?" checks rely on, including verifying that a session
/// round-tripped or that an undo landed back where it started.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Project {
    pub output: OutputFormat,
    pub sources: Arc<[SourceMedia]>,
    pub base: Arc<[BaseSegment]>,
    pub crops: Arc<[CropSpan]>,
    pub overlays: Arc<[OverlayClip]>,
}

impl Project {
    pub fn empty(output: OutputFormat) -> Self {
        Self {
            output,
            sources: Arc::from([]),
            base: Arc::from([]),
            crops: Arc::from([]),
            overlays: Arc::from([]),
        }
    }

    /// Total length of the edit, in output frames.
    pub fn duration_frames(&self) -> i64 {
        self.base
            .last()
            .map_or(0, |last| last.timeline_start + last.length_frames)
    }

    /// The size of the picture that comes out: the whole-timeline crop's own size if there
    /// is one, and the output's otherwise.
    ///
    /// This is what makes a free-shaped crop honest. Reframing an entire recording to a
    /// tall strip should deliver a tall file — the alternative is stretching the strip
    /// back to a landscape frame, which is the one thing a crop must never do. It is
    /// derived rather than stored so it cannot disagree with the crop it describes: drop
    /// the crop and the delivered size goes back to the output's in the same edit, with no
    /// second field to keep in step and nothing to undo separately.
    ///
    /// Only a crop covering *everything* qualifies. A delivered size is a property of the
    /// file, so it cannot follow one span of the timeline; a partial crop zooms to fill as
    /// it always has. That is also why this asks for a single span rather than for
    /// coverage: `timeline_edits` coalesces equal neighbours, so one span is what a
    /// whole-timeline crop actually looks like, and two different crops that happen to
    /// abut have no single size to offer.
    ///
    /// Nothing else moves with it. [`CropSpan::rect`] and every other rectangle stay in
    /// the space they were in — see [`OverlayClip`] for the one seam where delivered and
    /// output pixels part company.
    pub fn delivered_size(&self) -> (i32, i32) {
        match &*self.crops {
            [only] if only.range.start == 0 && only.range.end == self.duration_frames() => {
                (only.rect.w, only.rect.h)
            }
            _ => (self.output.width, self.output.height),
        }
    }

    pub fn find_source(&self, id: i32) -> Option<&SourceMedia> {
        self.sources.iter().find(|s| s.id == id)
    }

    /// The source with that id. Panics when the document has none, which
    /// `project_invariants` rules out for anything a segment or clip refers to.
    pub fn require_source(&self, id: i32) -> &SourceMedia {
        self.find_source(id)
            .unwrap_or_else(|| panic!("Project has no source with id {id}."))
    }
}
