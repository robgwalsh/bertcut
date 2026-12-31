//! Turns a [`Project`] into the ffmpeg invocations that produce its output file.
//!
//! Pure and headlessly testable: it takes the source index lookup and the encoder
//! capabilities as parameters rather than probing for them, so its output can be pinned by
//! golden tests without a GPU or an ffmpeg install.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use super::ffmpeg_args::{self, AudioSpan, SegmentTiming};
use super::{EncoderCapabilities, ExportSettings};
use crate::media::SourceIndex;
use crate::model::{OutputFormat, Project, RectI, SourceMedia};
use crate::timeline::{FlatSegment, render_plan};

/// How an export will be produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportMode {
    /// Video stream-copied; only audio is re-encoded. Runs at roughly file-copy speed.
    LosslessVideo,

    /// Every kept segment re-encoded, because a crop or overlay changes the pixels.
    Render,

    /// Rendered, then reduced to an animated GIF through a palette pass.
    ///
    /// Chosen by the extension on the file the user named, so it is one save dialog and no
    /// new setting. It reuses the render path for the picture rather than building its own
    /// graph, which is what makes a crop and an overlay come along for free.
    Gif,
}

/// Why the lossless path was unavailable, for display in the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LosslessBlocker {
    None,
    HasCrop,
    HasOverlay,
    MultipleSources,
    CutsMissKeyframes,
    Disabled,
}

/// Why a GIF could not be written, answered before any work is done.
///
/// A GIF stores whole palettised frames with no motion compensation, so its size grows
/// with duration far faster than a video's — measured on high-entropy content at 640 wide
/// and 12 fps, thirty seconds is about 6 MB and a minute is worth nobody's time. Refusing
/// up front and saying why is the honest version of a progress bar that runs for two
/// minutes and produces something unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GifBlocker {
    None,

    /// Longer than `ExportSettings::gif_max_seconds`.
    TooLong,

    /// An empty timeline.
    NothingToWrite,
}

/// Why no plan could be made at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportError {
    EmptyTimeline,
    NoEncoder,
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ExportError::EmptyTimeline => "Nothing to export: the timeline is empty.",
            ExportError::NoEncoder => {
                "No usable H.264 encoder found in this ffmpeg build. Run tools/fetch-ffmpeg.ps1."
            }
        })
    }
}

impl std::error::Error for ExportError {}

/// One ffmpeg process to run.
#[derive(Debug, Clone, PartialEq)]
pub struct FfmpegStep {
    pub description: String,
    pub arguments: Vec<String>,
    pub duration_seconds: f64,
    pub writes_file: Option<String>,
}

impl FfmpegStep {
    fn new(
        description: impl Into<String>,
        arguments: Vec<String>,
        duration_seconds: f64,
        writes_file: Option<&str>,
    ) -> Self {
        Self {
            description: description.into(),
            arguments,
            duration_seconds,
            writes_file: writes_file.map(str::to_owned),
        }
    }
}

/// The complete sequence of work for one export.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportPlan {
    pub mode: ExportMode,
    pub blocker: LosslessBlocker,
    pub steps: Vec<FfmpegStep>,
    pub temp_files: Vec<String>,
    pub keyframe_snapped_boundaries: Vec<i64>,
    pub gif_blocker: GifBlocker,
}

impl ExportPlan {
    pub fn total_seconds(&self) -> f64 {
        self.steps.iter().map(|s| s.duration_seconds).sum()
    }
}

/// Looks a source's frame index up by source id.
pub type IndexOf<'a> = &'a dyn Fn(i32) -> Arc<SourceIndex>;

pub fn plan(
    project: &Arc<Project>,
    settings: &ExportSettings,
    capabilities: &EncoderCapabilities,
    index_of: IndexOf,
    temp_directory: &str,
) -> Result<ExportPlan, ExportError> {
    if project.base.is_empty() {
        return Err(ExportError::EmptyTimeline);
    }

    let plan = render_plan::build(project);

    // A GIF is asked for by naming one, so the extension decides and there is no second
    // dialog. It always renders: a palette pass reads pixels, so no copy path can serve it.
    if settings.wants_gif() {
        let gif_blocker = find_gif_blocker(project, settings);

        return if gif_blocker == GifBlocker::None {
            plan_render(
                project,
                &plan,
                settings,
                capabilities,
                index_of,
                temp_directory,
                LosslessBlocker::Disabled,
                true,
            )
        } else {
            Ok(ExportPlan {
                mode: ExportMode::Gif,
                blocker: LosslessBlocker::Disabled,
                steps: Vec::new(),
                temp_files: Vec::new(),
                keyframe_snapped_boundaries: Vec::new(),
                gif_blocker,
            })
        };
    }

    match find_lossless_blocker(project, &plan, settings, index_of) {
        LosslessBlocker::None => Ok(plan_lossless(
            project,
            &plan,
            settings,
            index_of,
            temp_directory,
        )),
        blocker => plan_render(
            project,
            &plan,
            settings,
            capabilities,
            index_of,
            temp_directory,
            blocker,
            false,
        ),
    }
}

/// Determines whether video can be stream-copied, and if not, why.
///
/// The keyframe requirement is the subtle one. A copy cut cannot drop the frames between
/// the preceding keyframe and the requested in-point, so unless every boundary already
/// sits on a keyframe the output would gain up to a GOP of unwanted footage. The check is
/// a lookup per boundary thanks to `SourceIndex::is_key_frame`.
pub fn find_lossless_blocker(
    project: &Project,
    plan: &[FlatSegment],
    settings: &ExportSettings,
    index_of: IndexOf,
) -> LosslessBlocker {
    if !settings.allow_lossless_fast_path {
        return LosslessBlocker::Disabled;
    }
    if !project.crops.is_empty() {
        return LosslessBlocker::HasCrop;
    }
    if !project.overlays.is_empty() {
        return LosslessBlocker::HasOverlay;
    }

    let Some(first) = plan.first() else {
        return LosslessBlocker::MultipleSources;
    };
    if plan.iter().any(|s| s.source_id != first.source_id) {
        return LosslessBlocker::MultipleSources;
    }

    let index = index_of(first.source_id);
    if plan
        .iter()
        .any(|segment| !index.is_key_frame(segment.source_start_frame))
    {
        return LosslessBlocker::CutsMissKeyframes;
    }

    LosslessBlocker::None
}

/// Reports where each cut boundary would land if snapped to a keyframe.
pub fn snapped_boundaries(plan: &[FlatSegment], index_of: IndexOf) -> Vec<i64> {
    plan.iter()
        .map(|segment| {
            index_of(segment.source_id).key_frame_at_or_before(segment.source_start_frame)
        })
        .collect()
}

/// Whether a GIF can be written for this edit, and if not, why.
///
/// Asked before any work, so a refusal costs nothing and can say what would have to
/// change. The only question is length: a GIF stores whole palettised frames with no
/// motion compensation, so its size grows with duration in a way a video's does not.
pub fn find_gif_blocker(project: &Project, settings: &ExportSettings) -> GifBlocker {
    if project.base.is_empty() || project.duration_frames() <= 0 {
        return GifBlocker::NothingToWrite;
    }

    let seconds = project.duration_frames() as f64 / project.output.frame_rate.approx();

    if seconds > f64::from(settings.gif_max_seconds) {
        GifBlocker::TooLong
    } else {
        GifBlocker::None
    }
}

fn join(directory: &str, name: &str) -> String {
    Path::new(directory)
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn plan_lossless(
    project: &Project,
    plan: &[FlatSegment],
    settings: &ExportSettings,
    index_of: IndexOf,
    temp: &str,
) -> ExportPlan {
    let mut steps = Vec::new();
    let mut temp_files = Vec::new();

    for (i, segment) in plan.iter().enumerate() {
        let source = project.require_source(segment.source_id);
        let index = index_of(segment.source_id);
        let (start, end) = source_seconds(segment, &index);

        let path = join(temp, &format!("seg{i:04}.mp4"));
        temp_files.push(path.clone());

        steps.push(FfmpegStep::new(
            format!("Copying segment {} of {}", i + 1, plan.len()),
            ffmpeg_args::copy_segment(&source.path, start, end, &path),
            end - start,
            Some(&path),
        ));
    }

    let video_file = append_join(temp, &mut steps, &mut temp_files);
    let total_seconds = steps[steps.len() - 1].duration_seconds;

    append_audio_and_mux(
        project,
        plan,
        settings,
        index_of,
        temp,
        &mut steps,
        &mut temp_files,
        &video_file,
        total_seconds,
    );

    ExportPlan {
        mode: ExportMode::LosslessVideo,
        blocker: LosslessBlocker::None,
        steps,
        temp_files,
        keyframe_snapped_boundaries: snapped_boundaries(plan, index_of),
        gif_blocker: GifBlocker::None,
    }
}

/// Adds the step that joins the segment files, and returns the joined file's path. The
/// step's own duration is the sum of the segments', which is the export's total.
fn append_join(temp: &str, steps: &mut Vec<FfmpegStep>, temp_files: &mut Vec<String>) -> String {
    let list_file = join(temp, "segments.txt");
    let video_file = join(temp, "video.mp4");
    temp_files.push(list_file.clone());
    temp_files.push(video_file.clone());

    let total_seconds: f64 = steps.iter().map(|s| s.duration_seconds).sum();

    steps.push(FfmpegStep::new(
        "Joining segments",
        ffmpeg_args::concat_segments(&list_file, &video_file),
        total_seconds,
        Some(&video_file),
    ));

    video_file
}

fn plan_render(
    project: &Project,
    plan: &[FlatSegment],
    settings: &ExportSettings,
    capabilities: &EncoderCapabilities,
    index_of: IndexOf,
    temp: &str,
    blocker: LosslessBlocker,
    for_gif: bool,
) -> Result<ExportPlan, ExportError> {
    let encoder = capabilities.select_video_encoder()?;
    let mut steps = Vec::new();
    let mut temp_files = Vec::new();

    // What comes out is not always the output format: a crop covering the whole timeline
    // is delivered at its own size, so a free-shaped reframe is neither padded nor
    // stretched. Every segment carries that same crop, so every segment scales to the
    // same size and the concat that joins them still has one stream description.
    let (delivered_width, delivered_height) = project.delivered_size();
    let delivered = OutputFormat {
        width: delivered_width,
        height: delivered_height,
        ..project.output
    };

    for (i, segment) in plan.iter().enumerate() {
        let mut segment = *segment;
        let source = project.require_source(segment.source_id);
        let index = index_of(segment.source_id);
        let (start, end) = source_seconds(&segment, &index);

        // A crop is measured against the output frame and ffmpeg's crop filter runs on
        // the source's own, which differ for anything appended at another size.
        segment.crop = segment
            .crop
            .map(|crop| to_source_pixels(crop, &project.output, source));

        let overlay = segment.overlay.map(|overlay| {
            let overlay_source = project.require_source(overlay.source_id);
            let overlay_start =
                index_of(overlay.source_id).seconds_of(segment.overlay_source_start_frame);
            (overlay_source.path.as_str(), overlay_start)
        });

        let path = join(temp, &format!("seg{i:04}.mp4"));
        temp_files.push(path.clone());

        steps.push(FfmpegStep::new(
            format!("Rendering segment {} of {}", i + 1, plan.len()),
            ffmpeg_args::render_segment(
                &segment,
                SegmentTiming {
                    base_start: start,
                    base_end: end,
                    overlay_start: overlay.map_or(0.0, |(_, at)| at),
                },
                delivered,
                &source.path,
                overlay.map(|(path, _)| path),
                encoder,
                settings.quality,
                capabilities.has_cuda_hwaccel,
                &path,
            ),
            end - start,
            Some(&path),
        ));
    }

    let video_file = append_join(temp, &mut steps, &mut temp_files);
    let total_seconds = steps[steps.len() - 1].duration_seconds;

    // A GIF stops here and goes through a palette instead: the picture is the same rendered
    // video every other path produces, which is what makes a crop and an overlay come along
    // for free, and there is no audio step at all because the format has no track to put it in.
    if for_gif {
        let palette_file = join(temp, "palette.png");
        temp_files.push(palette_file.clone());

        // Scale down to fit, never up: enlarging a frame in a 256-colour palette adds bytes
        // and no detail. Even, because an odd width is an odd height away from a broken scale.
        let width = settings.gif_max_width.min(delivered_width);
        let width = width - width % 2;

        steps.push(FfmpegStep::new(
            "Choosing the GIF's colours",
            ffmpeg_args::gif_palette(&video_file, &palette_file, settings.gif_frame_rate, width),
            (total_seconds * 0.25).max(1.0),
            Some(&palette_file),
        ));

        steps.push(FfmpegStep::new(
            "Writing the GIF",
            ffmpeg_args::gif_encode(
                &video_file,
                &palette_file,
                &settings.output_path,
                settings.gif_frame_rate,
                width,
            ),
            (total_seconds * 0.5).max(1.0),
            None,
        ));

        return Ok(ExportPlan {
            mode: ExportMode::Gif,
            blocker,
            steps,
            temp_files,
            keyframe_snapped_boundaries: snapped_boundaries(plan, index_of),
            gif_blocker: GifBlocker::None,
        });
    }

    append_audio_and_mux(
        project,
        plan,
        settings,
        index_of,
        temp,
        &mut steps,
        &mut temp_files,
        &video_file,
        total_seconds,
    );

    Ok(ExportPlan {
        mode: ExportMode::Render,
        blocker,
        steps,
        temp_files,
        keyframe_snapped_boundaries: snapped_boundaries(plan, index_of),
        gif_blocker: GifBlocker::None,
    })
}

fn append_audio_and_mux(
    project: &Project,
    plan: &[FlatSegment],
    settings: &ExportSettings,
    index_of: IndexOf,
    temp: &str,
    steps: &mut Vec<FfmpegStep>,
    temp_files: &mut Vec<String>,
    video_file: &str,
    total_seconds: f64,
) {
    let (audio_spans, audio_inputs) = build_audio_spans(project, plan, index_of);
    let finalizing = (total_seconds * 0.05).max(1.0);

    if audio_spans.is_empty() {
        steps.push(FfmpegStep::new(
            "Finalizing",
            ffmpeg_args::finalize(video_file, &settings.output_path),
            finalizing,
            None,
        ));
        return;
    }

    let audio_file = join(temp, "audio.m4a");
    temp_files.push(audio_file.clone());

    steps.push(FfmpegStep::new(
        "Building audio",
        ffmpeg_args::build_audio(
            &audio_spans,
            &audio_inputs,
            project.output.sample_rate,
            settings.audio_bitrate_kbps,
            &audio_file,
        ),
        total_seconds,
        Some(&audio_file),
    ));

    steps.push(FfmpegStep::new(
        "Finalizing",
        ffmpeg_args::mux(video_file, &audio_file, &settings.output_path),
        finalizing,
        None,
    ));
}

/// Builds the kept audio ranges for the single-pass audio job, and the input files they
/// index into.
///
/// Adjacent plan segments that read continuously from the same source are merged, because
/// a crop or overlay boundary splits the video plan but does not interrupt the audio.
/// Every avoided split is one fewer join, and every join is a potential click.
///
/// Only the base track contributes: an overlay has no audio of its own in the export.
pub fn build_audio_spans(
    project: &Project,
    plan: &[FlatSegment],
    index_of: IndexOf,
) -> (Vec<AudioSpan>, Vec<String>) {
    let mut input_paths = Vec::new();
    let mut input_index_of = HashMap::new();
    let mut spans: Vec<AudioSpan> = Vec::new();

    for segment in plan {
        let source = project.require_source(segment.source_id);
        if !source.has_audio {
            continue;
        }

        let input_index = *input_index_of.entry(segment.source_id).or_insert_with(|| {
            input_paths.push(source.path.clone());
            input_paths.len() - 1
        });

        let index = index_of(segment.source_id);
        let (start, end) = source_seconds(segment, &index);

        if let Some(previous) = spans.last_mut()
            && previous.input_index == input_index
            && (previous.end - start).abs() < 1e-6
        {
            previous.end = end;
            continue;
        }

        spans.push(AudioSpan {
            input_index,
            start,
            end,
        });
    }

    (spans, input_paths)
}

/// Rounds half to even, as the C# reference's `Math.Round` does.
fn round(value: f64) -> i32 {
    value.round_ties_even() as i32
}

/// Maps an output-space rectangle onto a source's own grid, on even pixels.
fn to_source_pixels(rect: RectI, output: &OutputFormat, source: &SourceMedia) -> RectI {
    if source.width == output.width && source.height == output.height {
        return rect;
    }

    let scale_x = f64::from(source.width) / f64::from(output.width);
    let scale_y = f64::from(source.height) / f64::from(output.height);

    let w = (round(f64::from(rect.w) * scale_x).min(source.width) & !1).max(2);
    let h = (round(f64::from(rect.h) * scale_y).min(source.height) & !1).max(2);
    let x = (round(f64::from(rect.x) * scale_x) & !1).clamp(0, (source.width - w).max(0));
    let y = (round(f64::from(rect.y) * scale_y) & !1).clamp(0, (source.height - h).max(0));

    RectI::new(x, y, w, h)
}

/// The source time range a plan segment reads, taken from the frame index rather than
/// computed from a nominal rate — which is what keeps it correct under variable frame rate.
fn source_seconds(segment: &FlatSegment, index: &SourceIndex) -> (f64, f64) {
    let start = index.seconds_of(segment.source_start_frame);
    let count = index.frame_count() as i64;

    let end_frame = segment.source_start_frame + segment.timeline.length();
    let end = if end_frame < count {
        index.seconds_of(end_frame)
    } else {
        // Past the last frame there is no timestamp to read, so the last frame is given
        // the duration of the one before it.
        let last = index.seconds_of(count - 1);
        if count > 1 {
            last + (last - index.seconds_of(count - 2))
        } else {
            last
        }
    };

    (start, end)
}
