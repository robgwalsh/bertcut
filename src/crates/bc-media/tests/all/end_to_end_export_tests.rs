//! Runs the real pipeline — ffprobe import, plan, ffmpeg export — against a generated
//! video file.
//!
//! These are the tests that catch what the unit tests structurally cannot: an argument
//! that is well-formed but that ffmpeg rejects, a filter graph with a typo, or a cut that
//! produces the wrong duration. They skip cleanly when no suitable ffmpeg is installed, so
//! the suite still runs on a machine that has not run tools/fetch-ffmpeg.ps1.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bc_core::edits::timeline_edits;
use bc_core::export::{
    EncoderCapabilities, ExportMode, ExportPlan, ExportSettings, GifBlocker, LosslessBlocker,
    VideoEncoder, planner,
};
use bc_core::media::SourceIndex;
use bc_core::model::{OutputFormat, OverlayClip, Project, RectI};
use bc_core::time::{FrameRange, Rational};
use bc_media::{CancelToken, ExportRunner, ExportStatus, compute_content_key};

use crate::support::Scratch;

fn empty_project() -> Arc<Project> {
    Arc::new(Project::empty(OutputFormat::new(
        640,
        480,
        Rational::from_int(30),
    )))
}

fn s(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 temp path")
}

/// Renders a test clip: a visible frame counter, a tone, a fixed 30 fps, and a
/// keyframe every 30 frames so keyframe-boundary behaviour is predictable.
fn make_source(scratch: &Scratch, name: &str, seconds: u32) -> PathBuf {
    let path = scratch.path(name);
    let video = format!("testsrc=size=640x480:rate=30:duration={seconds}");
    let audio = format!("sine=frequency=440:sample_rate=48000:duration={seconds}");

    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        &video,
        "-f",
        "lavfi",
        "-i",
        &audio,
        "-c:v",
        "libopenh264",
        "-b:v",
        "2M",
        "-g",
        "30",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-fps_mode",
        "cfr",
        "-r",
        "30",
        s(&path),
    ]);

    path
}

/// Runs ffprobe, failing the test with its stderr if it refuses, and returns stdout.
fn ffprobe(scratch: &Scratch, args: &[&str]) -> String {
    let captured = bc_media::process::run(
        &scratch.runtime.ffprobe_path(),
        args,
        Duration::from_secs(120),
    )
    .expect("ffprobe should start");

    assert!(captured.succeeded(), "ffprobe failed: {}", captured.stderr);
    captured.stdout
}

fn duration_of(scratch: &Scratch, path: &Path) -> f64 {
    ffprobe(
        scratch,
        &[
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
            s(path),
        ],
    )
    .trim()
    .parse()
    .expect("a duration")
}

fn codec_of(scratch: &Scratch, path: &Path, stream: &str) -> String {
    ffprobe(
        scratch,
        &[
            "-v",
            "error",
            "-select_streams",
            stream,
            "-show_entries",
            "stream=codec_name",
            "-of",
            "default=nw=1:nk=1",
            s(path),
        ],
    )
    .trim()
    .to_owned()
}

fn size_of(scratch: &Scratch, path: &Path) -> String {
    ffprobe(
        scratch,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
            s(path),
        ],
    )
    .trim()
    .to_owned()
}

fn width_of(scratch: &Scratch, path: &Path) -> i32 {
    ffprobe(
        scratch,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width",
            "-of",
            "default=nw=1:nk=1",
            s(path),
        ],
    )
    .trim()
    .parse()
    .expect("a width")
}

fn plan_one(
    scratch: &Scratch,
    project: &Arc<Project>,
    settings: &ExportSettings,
    capabilities: &EncoderCapabilities,
    index: &Arc<SourceIndex>,
) -> ExportPlan {
    let index = index.clone();
    planner::plan(
        project,
        settings,
        capabilities,
        &move |_| index.clone(),
        s(&scratch.path("")),
    )
    .expect("the plan failed")
}

fn run_plan(scratch: &Scratch, plan: &ExportPlan) {
    ExportRunner::new(scratch.runtime)
        .run(plan, &scratch.path(""), None, &CancelToken::new())
        .expect("the export should run");
}

fn assert_in_range(value: f64, low: f64, high: f64) {
    assert!(
        (low..=high).contains(&value),
        "{value} not in {low}..={high}"
    );
}

#[test]
fn the_installed_ffmpeg_is_located_and_recent_enough() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let runtime = scratch.runtime;

    assert!(runtime.ffmpeg_path().exists());
    assert!(runtime.ffprobe_path().exists());
    assert!(runtime.version().contains("ffmpeg version"));

    // The probe must find real encoders and filters, not an empty capability set —
    // an empty set would silently disable the render path rather than fail loudly.
    assert!(
        runtime.capabilities().has("aac"),
        "aac encoder not detected"
    );

    for filter in ["crop", "scale", "overlay", "atrim", "concat", "aresample"] {
        assert!(
            runtime.capabilities().filters.contains(filter),
            "{filter} filter not detected"
        );
    }
}

#[test]
fn probing_a_real_file_yields_an_exact_frame_index() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "probe.mp4", 5);
    let result = scratch.probe(&source);

    assert_eq!(640, result.media.width);
    assert_eq!(480, result.media.height);
    assert!(result.media.has_audio);
    assert_eq!("h264", result.media.video_codec);

    // 5 seconds at 30 fps.
    assert!((148..=152).contains(&result.index.frame_count()));

    // Constant rate in, so no VFR flag and evenly spaced timestamps.
    assert!(!result.media.is_variable_frame_rate);

    // -g 30 means a keyframe roughly every second.
    assert!((4..=8).contains(&result.index.key_frames().len()));
    assert_eq!(0, result.index.key_frames()[0]);

    // Timestamps must be strictly ascending, which everything downstream assumes.
    let pts = result.index.pts();
    for i in 1..result.index.frame_count() {
        assert!(pts[i] > pts[i - 1], "pts not ascending at frame {i}");
    }
}

#[test]
fn a_cut_only_export_is_lossless_and_has_the_expected_duration() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "cut.mp4", 10);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    // Remove frames 60-119, i.e. two seconds starting at the two-second mark. Both
    // boundaries are keyframes, so this should take the lossless path.
    let project = timeline_edits::ripple_delete(&project, FrameRange::new(60, 120));

    let output = scratch.path("out-cut.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    assert_eq!(ExportMode::LosslessVideo, plan.mode);

    run_plan(&scratch, &plan);

    assert!(output.exists(), "export produced no file");

    // 10 seconds minus the 2 removed.
    assert_in_range(duration_of(&scratch, &output), 7.8, 8.2);

    // Video was copied, so the codec is unchanged; audio was deliberately re-encoded.
    assert_eq!("h264", codec_of(&scratch, &output, "v:0"));
    assert_eq!("aac", codec_of(&scratch, &output, "a:0"));
}

#[test]
fn a_cropped_export_renders_at_the_project_output_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "crop.mp4", 6);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);
    let project = timeline_edits::set_crop(
        &project,
        FrameRange::new(30, 90),
        RectI::new(100, 80, 320, 240),
    );

    let output = scratch.path("out-crop.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    assert_eq!(ExportMode::Render, plan.mode);
    assert_eq!(LosslessBlocker::HasCrop, plan.blocker);

    run_plan(&scratch, &plan);

    assert!(output.exists());

    // Zoom-to-fill: the cropped stretch is scaled back up, so the output keeps one
    // constant size throughout.
    assert_eq!("640,480", size_of(&scratch, &output));
    assert_in_range(duration_of(&scratch, &output), 5.7, 6.3);
}

#[test]
fn a_crop_over_the_whole_timeline_is_written_at_the_crop_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "reframe.mp4", 4);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    // A tall strip out of a landscape recording, over the whole of it. Neither 4:3 nor
    // anything else the output could offer, which is the point: the file comes out the
    // shape it was cropped to rather than stretched back or padded out to 640x480.
    let project = timeline_edits::set_crop(
        &project,
        FrameRange::new(0, project.duration_frames()),
        RectI::new(200, 0, 240, 480),
    );

    assert_eq!((240, 480), project.delivered_size());

    let output = scratch.path("out-reframe.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    run_plan(&scratch, &plan);

    assert_eq!("240,480", size_of(&scratch, &output));
    assert_in_range(duration_of(&scratch, &output), 3.7, 4.3);
}

#[test]
fn a_region_cut_out_of_the_base_is_overlaid_on_the_base_itself() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // The one case where a clip's source is the base's own: a corner of the picture
    // blown up and laid back over it. Both layers read the same file, so this is also
    // the check that two inputs of one path is something ffmpeg is content with.
    let source = make_source(&scratch, "magnify.mp4", 4);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    let project = timeline_edits::add_overlay(
        &project,
        OverlayClip {
            src: Some(RectI::new(40, 40, 150, 100)),
            ..OverlayClip::new(
                FrameRange::new(30, 90),
                1,
                30,
                RectI::new(320, 240, 300, 200),
            )
        },
    );

    let output = scratch.path("out-region.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    run_plan(&scratch, &plan);

    assert!(output.exists(), "the region overlay produced no file");

    // The base is still shown whole underneath, so the output keeps the output's size.
    assert_eq!("640,480", size_of(&scratch, &output));
    assert_in_range(duration_of(&scratch, &output), 3.7, 4.3);
}

#[test]
fn an_overlaid_export_renders_and_keeps_the_output_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let base_path = make_source(&scratch, "base.mp4", 6);
    let pip_path = make_source(&scratch, "pip.mp4", 6);

    let base_probe = scratch.probe(&base_path);
    let pip_probe = scratch.probe(&pip_path);

    let project = timeline_edits::import_source(&empty_project(), base_probe.media.clone(), true);
    let project = timeline_edits::import_source(&project, pip_probe.media.clone(), false);

    // A picture-in-picture over the middle third of the timeline.
    let project = timeline_edits::add_overlay(
        &project,
        OverlayClip::new(
            FrameRange::new(60, 120),
            2,
            0,
            RectI::new(400, 320, 200, 150),
        ),
    );

    let indices: HashMap<i32, Arc<SourceIndex>> =
        HashMap::from([(1, base_probe.index.clone()), (2, pip_probe.index.clone())]);

    let output = scratch.path("out-overlay.mp4");
    let plan = planner::plan(
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &|id| indices[&id].clone(),
        s(&scratch.path("")),
    )
    .expect("the plan failed");

    assert_eq!(ExportMode::Render, plan.mode);
    assert_eq!(LosslessBlocker::HasOverlay, plan.blocker);

    // The overlay boundaries split the plan, so only the middle segment carries it.
    assert_eq!(
        3,
        plan.steps
            .iter()
            .filter(|step| step.description.starts_with("Rendering"))
            .count()
    );

    run_plan(&scratch, &plan);

    assert!(output.exists(), "overlay export produced no file");

    assert_eq!("640,480", size_of(&scratch, &output));
    assert_in_range(duration_of(&scratch, &output), 5.7, 6.3);
    assert_eq!("aac", codec_of(&scratch, &output, "a:0"));
}

#[test]
fn a_crop_and_an_overlay_together_export_without_conflicting() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // Both filters land in one segment's graph, which is where an ordering mistake
    // between crop-then-scale and the overlay would show up.
    let base_path = make_source(&scratch, "both-base.mp4", 5);
    let pip_path = make_source(&scratch, "both-pip.mp4", 5);

    let base_probe = scratch.probe(&base_path);
    let pip_probe = scratch.probe(&pip_path);

    let project = timeline_edits::import_source(&empty_project(), base_probe.media.clone(), true);
    let project = timeline_edits::import_source(&project, pip_probe.media.clone(), false);

    let project = timeline_edits::set_crop(
        &project,
        FrameRange::new(30, 90),
        RectI::new(80, 60, 320, 240),
    );
    let project = timeline_edits::add_overlay(
        &project,
        OverlayClip::new(
            FrameRange::new(30, 90),
            2,
            0,
            RectI::new(380, 300, 200, 150),
        ),
    );

    let indices: HashMap<i32, Arc<SourceIndex>> =
        HashMap::from([(1, base_probe.index.clone()), (2, pip_probe.index.clone())]);

    let output = scratch.path("out-both.mp4");
    let plan = planner::plan(
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &|id| indices[&id].clone(),
        s(&scratch.path("")),
    )
    .expect("the plan failed");

    run_plan(&scratch, &plan);

    assert!(output.exists());

    assert_eq!("640,480", size_of(&scratch, &output));
}

#[test]
fn export_reports_progress_that_advances_and_completes() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "progress.mp4", 6);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);
    let project = timeline_edits::ripple_delete(&project, FrameRange::new(30, 60));

    let output = scratch.path("out-progress.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    let mut fractions: Vec<f64> = Vec::new();
    let mut record = |status: ExportStatus| fractions.push(status.fraction);

    ExportRunner::new(scratch.runtime)
        .run(
            &plan,
            &scratch.path(""),
            Some(&mut record),
            &CancelToken::new(),
        )
        .expect("the export should run");

    assert!(!fractions.is_empty());
    for f in &fractions {
        assert!((0.0..=1.0).contains(f), "{f} outside 0..=1");
    }
    let last = *fractions.last().unwrap();
    assert!((last - 1.0).abs() < 0.0005, "last fraction was {last}");
}

#[test]
fn temp_files_are_cleaned_up_after_an_export() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "temp.mp4", 4);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);
    let project = timeline_edits::ripple_delete(&project, FrameRange::new(30, 60));

    let output = scratch.path("out-temp.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    run_plan(&scratch, &plan);

    for file in &plan.temp_files {
        assert!(!Path::new(file).exists(), "left behind {file}");
    }

    assert!(output.exists());
}

#[test]
fn the_content_key_is_stable_across_a_copy_but_differs_for_different_content() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let a = make_source(&scratch, "key-a.mp4", 3);
    let b = make_source(&scratch, "key-b.mp4", 5);

    let moved = scratch.path("moved").join("renamed.mp4");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::copy(&a, &moved).unwrap();

    let key_a = compute_content_key(&a).unwrap();
    let key_moved = compute_content_key(&moved).unwrap();
    let key_b = compute_content_key(&b).unwrap();

    assert_eq!(key_a, key_moved);
    assert_ne!(key_a, key_b);
}

/// Encoders that need nothing but a CPU.
fn is_software(encoder: &str) -> bool {
    !encoder.contains("nvenc") && !encoder.contains("qsv") && !encoder.contains("amf")
}

/// A render export must work with no hardware encoder at all — the configuration every
/// machine without an NVIDIA card is in, which until the capability probe learned to
/// confirm hardware by using it was every machine but the development one.
///
/// Pinned rather than taken from the runtime so it runs the same way on a machine that
/// does have a card. Without it this path is exercised only where it is already broken.
#[test]
fn a_render_export_works_with_no_hardware_encoder() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let real = scratch.runtime.capabilities();
    let cpu_only = EncoderCapabilities::new(
        real.encoders.iter().filter(|e| is_software(e)).cloned(),
        real.filters.iter().cloned(),
        false,
    );

    assert_eq!(
        Ok(VideoEncoder::Libopenh264),
        cpu_only.select_video_encoder()
    );

    let source = make_source(&scratch, "cpu.mp4", 6);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    // A crop forces the render path; a copy would never reach an encoder at all.
    let project = timeline_edits::set_crop(
        &project,
        FrameRange::new(30, 90),
        RectI::new(100, 80, 320, 240),
    );

    let output = scratch.path("out-cpu.mp4");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        &cpu_only,
        &probe.index,
    );

    assert_eq!(ExportMode::Render, plan.mode);

    run_plan(&scratch, &plan);

    assert!(output.exists(), "export produced no file");
    assert_eq!("h264", codec_of(&scratch, &output, "v:0"));
    assert_in_range(duration_of(&scratch, &output), 5.8, 6.2);
}

/// Naming a .gif writes one, through the same rendered picture every other path produces.
///
/// The harness deliberately refuses to drive export, so this tier is where the export path
/// gets exercised at all — see the rules in CLAUDE.md.
#[test]
fn a_gif_export_writes_a_playable_gif() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "gif-src.mp4", 4);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    let output = scratch.path("out.gif");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    assert_eq!(ExportMode::Gif, plan.mode);
    assert_eq!(GifBlocker::None, plan.gif_blocker);

    // The palette pass and the draw pass, on top of the segment render and the concat.
    assert!(
        plan.steps
            .iter()
            .any(|step| step.description.contains("colours"))
    );
    assert!(
        plan.steps
            .iter()
            .any(|step| step.description.contains("Writing the GIF"))
    );

    run_plan(&scratch, &plan);

    assert!(output.exists(), "export produced no file");
    assert_eq!("gif", codec_of(&scratch, &output, "v:0"));
    assert_in_range(duration_of(&scratch, &output), 3.7, 4.3);

    // Never wider than the cap, and it carries no audio track to have muxed.
    assert!((2..=640).contains(&width_of(&scratch, &output)));
    assert_eq!("", codec_of(&scratch, &output, "a:0"));
}

/// A crop reaches the GIF, because the GIF is drawn from the rendered picture.
#[test]
fn a_cropped_gif_is_delivered_at_the_crop_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "gif-crop.mp4", 4);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    // The whole timeline, so the crop's own size becomes the delivered size — and it is
    // narrower than the GIF cap, which is what proves the scale never enlarges.
    let project = timeline_edits::set_crop(
        &project,
        FrameRange::new(0, project.duration_frames()),
        RectI::new(0, 0, 320, 240),
    );

    let output = scratch.path("out-crop.gif");
    let plan = plan_one(
        &scratch,
        &project,
        &ExportSettings::new(s(&output)),
        scratch.runtime.capabilities(),
        &probe.index,
    );

    assert_eq!(ExportMode::Gif, plan.mode);

    run_plan(&scratch, &plan);

    assert_eq!(320, width_of(&scratch, &output));
}

/// Too long is refused before any work, and the refusal names the reason.
#[test]
fn a_long_edit_refuses_to_become_a_gif() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let source = make_source(&scratch, "gif-long.mp4", 4);
    let probe = scratch.probe(&source);

    let project = timeline_edits::import_source(&empty_project(), probe.media.clone(), true);

    let output = scratch.path("too-long.gif");

    // A two-second cap against a four-second edit, rather than a four-minute fixture.
    let mut settings = ExportSettings::new(s(&output));
    settings.gif_max_seconds = 2;

    let plan = plan_one(
        &scratch,
        &project,
        &settings,
        scratch.runtime.capabilities(),
        &probe.index,
    );

    assert_eq!(GifBlocker::TooLong, plan.gif_blocker);

    // Refused before any work: nothing to run and nothing written.
    assert!(plan.steps.is_empty());
    assert!(!output.exists());
}
