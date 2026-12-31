use std::collections::HashSet;
use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::export::planner;
use bc_core::export::{
    EncoderCapabilities, ExportError, ExportMode, ExportPlan, ExportSettings, LosslessBlocker,
    Quality, VideoEncoder, ffmpeg_args,
};
use bc_core::media::SourceIndex;
use bc_core::model::{OverlayClip, Project, RectI};
use bc_core::time::{FrameRange, Rational};
use bc_core::timeline::{FlatSegment, render_plan};

use crate::support;

const TEMP: &str = r"C:\temp\bertcut";

/// Position of a flag in an argument list.
fn find(args: &[String], flag: &str) -> Option<usize> {
    args.iter().position(|a| a == flag)
}

/// The value following a flag.
fn value_after<'a>(args: &'a [String], flag: &str) -> &'a str {
    let i = find(args, flag);
    match i {
        Some(i) if i + 1 < args.len() => &args[i + 1],
        _ => panic!("{flag} not found with a value"),
    }
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// A 30 fps CFR index with a keyframe every 30 frames, as OBS would produce.
fn index(frames: i64, gop: i32) -> Arc<SourceIndex> {
    let pts: Vec<i64> = (0..frames).map(|i| i * 3000).collect(); // 1/90000 time base at 30 fps
    let keys: Vec<i32> = (0..frames as i32).step_by(gop as usize).collect();

    Arc::new(SourceIndex::new(Rational::new(1, 90000), pts, keys))
}

fn default_index() -> Arc<SourceIndex> {
    index(1000, 30)
}

fn settings(allow_lossless: bool) -> ExportSettings {
    let mut s = ExportSettings::new(r"C:\out\demo.mp4");
    s.allow_lossless_fast_path = allow_lossless;
    s
}

fn plan_with(p: &Arc<Project>, settings: &ExportSettings, idx: Arc<SourceIndex>) -> ExportPlan {
    planner::plan(
        p,
        settings,
        &EncoderCapabilities::nvenc_only(),
        &move |_| idx.clone(),
        TEMP,
    )
    .expect("the plan failed")
}

fn plan_for(p: &Arc<Project>) -> ExportPlan {
    plan_with(p, &settings(true), default_index())
}

// ---- path selection -----------------------------------------------------------

#[test]
fn a_cut_only_edit_on_keyframe_boundaries_takes_the_lossless_path() {
    let p = support::single(1000);
    let p = timeline_edits::ripple_delete(&p, FrameRange::new(300, 600)); // both land on keyframes

    let plan = plan_for(&p);

    assert_eq!(ExportMode::LosslessVideo, plan.mode);
    assert_eq!(LosslessBlocker::None, plan.blocker);
}

#[test]
fn a_cut_resuming_off_a_keyframe_falls_back_to_rendering() {
    // The cut ends at source frame 605, so the second segment would have to start
    // decoding mid-GOP — which a stream copy cannot do.
    let p = support::single(1000);
    let p = timeline_edits::ripple_delete(&p, FrameRange::new(300, 605));

    let plan = plan_for(&p);

    assert_eq!(ExportMode::Render, plan.mode);
    assert_eq!(LosslessBlocker::CutsMissKeyframes, plan.blocker);
}

/// Only a segment's <em>start</em> needs to be a keyframe. Its end can fall anywhere,
/// because truncating after a keyframe leaves a short but fully decodable GOP — so a
/// cut beginning mid-GOP does not by itself cost the lossless path.
#[test]
fn a_cut_beginning_mid_gop_still_allows_a_lossless_export() {
    let p = support::single(1000);
    let p = timeline_edits::ripple_delete(&p, FrameRange::new(305, 600));

    let plan = plan_for(&p);

    assert_eq!(ExportMode::LosslessVideo, plan.mode);
}

#[test]
fn a_crop_forces_a_render() {
    let p = support::single(600);
    let p = timeline_edits::set_crop(&p, FrameRange::new(0, 300), support::half_crop(100, 60));

    let plan = plan_for(&p);

    assert_eq!(ExportMode::Render, plan.mode);
    assert_eq!(LosslessBlocker::HasCrop, plan.blocker);
}

#[test]
fn an_overlay_forces_a_render() {
    let p = support::two_sources(1000, 400);
    let p = timeline_edits::add_overlay(
        &p,
        OverlayClip::new(FrameRange::new(0, 200), 2, 0, RectI::new(0, 0, 320, 192)),
    );

    let plan = plan_for(&p);

    assert_eq!(ExportMode::Render, plan.mode);
    assert_eq!(LosslessBlocker::HasOverlay, plan.blocker);
}

#[test]
fn the_lossless_path_can_be_turned_off_for_an_exact_cut() {
    let p = timeline_edits::ripple_delete(&support::single(1000), FrameRange::new(300, 600));

    let plan = plan_with(&p, &settings(false), default_index());

    assert_eq!(ExportMode::Render, plan.mode);
    assert_eq!(LosslessBlocker::Disabled, plan.blocker);
}

// ---- argument correctness ------------------------------------------------------

#[test]
fn copy_segments_place_ss_and_to_before_the_input() {
    // As input options these are absolute source positions, which is what a cut list
    // describes. After -i, ffmpeg would read -to as an output-timeline duration.
    let args = ffmpeg_args::copy_segment(r"C:\media\a.mp4", 10.0, 20.0, r"C:\temp\seg.mp4");

    let ss = find(&args, "-ss");
    let to = find(&args, "-to");
    let i = find(&args, "-i");

    assert!(ss.is_some() && to.is_some() && i.is_some());
    assert!(ss < i, "-ss must precede -i");
    assert!(to < i, "-to must precede -i");
}

#[test]
fn copy_segments_copy_video_but_never_audio() {
    // AAC frames are 1024 samples and never align to video frames, so a copied audio
    // track would sit up to 20 ms out at every cut, accumulating across cuts.
    let args = ffmpeg_args::copy_segment(r"C:\media\a.mp4", 0.0, 10.0, r"C:\temp\seg.mp4");

    assert!(has(&args, "0:v:0"));
    assert!(!has(&args, "0:a:0"));
    assert!(!has(&args, "-c:a"));

    assert_eq!("copy", value_after(&args, "-c:v"));
}

#[test]
fn nvenc_always_pairs_cq_with_a_zero_bitrate_target() {
    // Without -b:v 0 the encoder's default 2 Mbps target silently overrides -cq and
    // every export comes out at 2 Mbps regardless of the quality setting.
    for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
        let p = timeline_edits::set_crop(
            &support::single(300),
            FrameRange::new(0, 300),
            support::half_crop(100, 60),
        );
        let mut s = ExportSettings::new(r"C:\out\demo.mp4");
        s.quality = quality;
        let plan = plan_with(&p, &s, default_index());
        let render = &plan.steps[0].arguments;

        assert!(find(render, "-cq").is_some(), "{quality:?}: -cq missing");
        assert!(find(render, "-b:v").is_some(), "{quality:?}: -b:v missing");
        assert_eq!("0", value_after(render, "-b:v"));
    }
}

#[test]
fn the_audio_graph_restamps_every_span_before_concatenating() {
    // Omitting asetpts is the single most common cause of audio drifting after the
    // second cut: concat would see the original timestamps and leave gaps.
    let p = timeline_edits::ripple_delete(&support::single(1000), FrameRange::new(305, 600));
    let plan = plan_for(&p);

    let audio = &plan
        .steps
        .iter()
        .find(|s| s.description == "Building audio")
        .unwrap()
        .arguments;
    let graph = value_after(audio, "-filter_complex");

    let spans = graph.split("atrim").count() - 1;
    let restamps = graph.split("asetpts=PTS-STARTPTS").count() - 1;

    assert_eq!(2, spans);
    assert_eq!(spans, restamps);
    assert!(graph.contains("aresample=async=1:first_pts=0"));
}

#[test]
fn audio_is_built_in_one_pass_over_the_whole_timeline() {
    let p = timeline_edits::ripple_delete(&support::single(1000), FrameRange::new(300, 600));

    let plan = plan_for(&p);

    assert_eq!(
        1,
        plan.steps
            .iter()
            .filter(|s| s.description == "Building audio")
            .count()
    );
}

#[test]
fn a_crop_boundary_splits_the_video_plan_but_not_the_audio() {
    // The crop changes pixels, not sound, so splitting audio there would add a join —
    // and every join is a potential click — for no reason.
    let p = timeline_edits::set_crop(
        &support::single(600),
        FrameRange::new(200, 400),
        support::half_crop(100, 60),
    );
    let flat = render_plan::build(&p);

    let idx = index(1000, 30);
    let (spans, inputs) = planner::build_audio_spans(&p, &flat, &move |_| idx.clone());

    assert_eq!(3, flat.len());
    assert_eq!(1, spans.len());
    assert_eq!(1, inputs.len());
}

/// The export takes its audio from the base track and nothing else, on purpose: the case
/// overlays exist for is one event filmed twice, whose two tracks are near-identical, and
/// summing those combs rather than enriches. The preview plays the same base-only mix, so
/// this pins a decision that the picture cannot reveal has been broken.
#[test]
fn an_overlay_contributes_no_audio_of_its_own() {
    let mut clip = OverlayClip::new(
        FrameRange::new(100, 400),
        2,
        0,
        RectI::new(900, 500, 320, 192),
    );
    clip.muted = false;
    let p = timeline_edits::add_overlay(&support::two_sources(600, 300), clip);

    let flat = render_plan::build(&p);
    let idx = index(1000, 30);
    let (spans, inputs) = planner::build_audio_spans(&p, &flat, &move |_| idx.clone());

    // The overlay splits the video plan into three, and leaves the audio one unbroken
    // run from the base source alone.
    assert_eq!(3, flat.len());
    assert_eq!(1, spans.len());
    assert_eq!(1, inputs.len());
    assert!(spans.iter().all(|s| s.input_index == 0));
}

#[test]
fn crop_scales_back_to_the_output_size_with_no_pad_filter() {
    // A crop over part of the timeline zooms to fill: one stretch of an edit does not
    // get a resolution of its own, so there is nothing for a pad to do here either.
    let segment = FlatSegment {
        timeline: FrameRange::new(0, 100),
        source_id: 1,
        source_start_frame: 0,
        crop: Some(RectI::new(100, 60, 640, 384)),
        overlay: None,
        overlay_source_start_frame: 0,
    };

    let graph = ffmpeg_args::build_filter_graph(&segment, support::OUTPUT_1280, false);

    assert!(graph.contains("crop=640:384:100:60"));
    assert!(graph.contains("scale=1280:768"));
    assert!(!graph.contains("pad="));
}

#[test]
fn a_crop_over_the_whole_timeline_is_delivered_at_its_own_size() {
    // The free shape has to land somewhere. A tall crop of a landscape recording is
    // delivered tall — stretching it back to 1280x768 is the one thing a crop must
    // never do, and padding it would deliver a frame mostly made of black.
    let p = timeline_edits::set_crop(
        &support::single(300),
        FrameRange::new(0, 300),
        RectI::new(400, 0, 432, 768),
    );

    assert_eq!((432, 768), p.delivered_size());

    let plan = plan_for(&p);
    let graph = value_after(&plan.steps[0].arguments, "-filter_complex");

    assert!(graph.contains("crop=432:768:400:0"));
    assert!(graph.contains("scale=432:768"));
    assert!(!graph.contains("pad="));
}

#[test]
fn a_crop_over_part_of_the_timeline_leaves_the_delivered_size_alone() {
    // Every segment of one file has to come out the same size, or the concat that joins
    // them has two stream descriptions to reconcile and no way to do it.
    let p = timeline_edits::set_crop(
        &support::single(300),
        FrameRange::new(0, 100),
        RectI::new(400, 0, 432, 768),
    );

    assert_eq!((1280, 768), p.delivered_size());

    // The video steps, which are the ones that map [vout]; the audio is built in one
    // pass of its own and has a filter graph too.
    let plan = plan_for(&p);
    let rendered: Vec<_> = plan
        .steps
        .iter()
        .filter(|s| find(&s.arguments, "[vout]").is_some())
        .collect();

    assert!(!rendered.is_empty());
    for s in rendered {
        assert!(value_after(&s.arguments, "-filter_complex").contains("scale=1280:768"));
    }
}

#[test]
fn an_overlay_of_a_cut_out_region_crops_its_own_input_first() {
    // Src is in the source's own pixels, which is exactly what crop wants — the
    // rectangle needs no mapping on the way here, and so has nothing to round.
    let mut overlay = OverlayClip::new(FrameRange::new(0, 100), 1, 0, RectI::new(0, 0, 640, 384));
    overlay.src = Some(RectI::new(320, 192, 320, 192));
    let segment = FlatSegment {
        timeline: FrameRange::new(0, 100),
        source_id: 1,
        source_start_frame: 0,
        crop: None,
        overlay: Some(overlay),
        overlay_source_start_frame: 0,
    };

    let graph = ffmpeg_args::build_filter_graph(&segment, support::OUTPUT_1280, true);

    assert!(graph.contains("[1:v]crop=320:192:320:192,scale=640:384"));

    // The base is still shown whole underneath it: cutting a region out to lay it back
    // over the picture must not take it out of the picture as well.
    assert!(!graph.contains("[0:v]crop="));
}

#[test]
fn overlay_passes_through_when_its_source_runs_out() {
    // The default eof_action repeats the overlay's last frame, which reads as a freeze.
    let segment = FlatSegment {
        timeline: FrameRange::new(0, 100),
        source_id: 1,
        source_start_frame: 0,
        crop: None,
        overlay: Some(OverlayClip::new(
            FrameRange::new(0, 100),
            2,
            0,
            RectI::new(940, 540, 320, 192),
        )),
        overlay_source_start_frame: 0,
    };

    let graph = ffmpeg_args::build_filter_graph(&segment, support::OUTPUT_1280, true);

    assert!(graph.contains("overlay=x=940:y=540:eof_action=pass"));
    assert!(graph.contains("scale=320:192"));
}

#[test]
fn every_step_reports_progress_in_a_parseable_form() {
    let p = timeline_edits::ripple_delete(&support::single(1000), FrameRange::new(300, 600));
    let plan = plan_for(&p);

    for step in &plan.steps {
        assert!(has(&step.arguments, "-progress"));
        assert!(has(&step.arguments, "-nostats"));

        // ffmpeg would otherwise consume the host's stdin.
        assert!(has(&step.arguments, "-nostdin"));
    }
}

#[test]
fn source_times_come_from_the_frame_index_so_vfr_sources_stay_exact() {
    // A source whose frames are unevenly spaced: computing seconds as frame/fps here
    // would put the cut in the wrong place.
    let pts: Vec<i64> = (0..600).map(|i| (i * 3000) + (i % 7 * 137)).collect();
    let vfr = Arc::new(SourceIndex::new(
        Rational::new(1, 90000),
        pts.clone(),
        vec![0, 300],
    ));

    let p = timeline_edits::ripple_delete(&support::single(600), FrameRange::new(0, 300));
    let plan = plan_with(&p, &settings(true), vfr);

    let copy = &plan.steps[0].arguments;
    let start: f64 = value_after(copy, "-ss").parse().unwrap();

    // Frame 300's actual timestamp, not 300/30 = 10.0.
    assert!((pts[300] as f64 / 90000.0 - start).abs() < 1e-6);
}

#[test]
fn concat_list_files_quote_paths_and_allow_absolute_windows_paths() {
    let list = ffmpeg_args::concat_list_file([r"C:\temp\seg0000.mp4", r"C:\temp\seg0001.mp4"]);

    assert!(list.starts_with("ffconcat version 1.0"));
    assert!(list.contains(r"file 'C:\temp\seg0000.mp4'"));

    let args = ffmpeg_args::concat_segments(r"C:\temp\segments.txt", r"C:\temp\video.mp4");
    assert_eq!("0", value_after(&args, "-safe"));
}

#[test]
fn encoder_selection_prefers_hardware_and_falls_back_when_absent() {
    assert_eq!(
        Ok(VideoEncoder::H264Nvenc),
        EncoderCapabilities::nvenc_only().select_video_encoder()
    );

    let cpu_only = EncoderCapabilities {
        encoders: HashSet::from(["libopenh264".to_owned(), "aac".to_owned()]),
        filters: HashSet::new(),
        has_cuda_hwaccel: false,
    };
    assert_eq!(
        Ok(VideoEncoder::Libopenh264),
        cpu_only.select_video_encoder()
    );

    let nothing = EncoderCapabilities {
        encoders: HashSet::new(),
        filters: HashSet::new(),
        has_cuda_hwaccel: false,
    };
    assert_eq!(Err(ExportError::NoEncoder), nothing.select_video_encoder());
}

#[test]
fn snapped_boundaries_are_reported_so_the_ui_can_show_ghost_marks() {
    // The second segment wants source frame 605; a copy cut would actually resume at
    // keyframe 600, so the UI can warn that 5 extra frames would come along.
    let p = timeline_edits::ripple_delete(&support::single(1000), FrameRange::new(300, 605));

    let plan = plan_for(&p);

    assert_eq!(vec![0_i64, 600], plan.keyframe_snapped_boundaries);
}
