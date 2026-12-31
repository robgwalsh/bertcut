//! Builds ffmpeg argument lists. Pure — no process launching, no filesystem access.
//!
//! Arguments are produced as a list, never as a command line string. They are handed to
//! `std::process::Command::args`, which applies the Windows quoting rules correctly.
//! Filter graphs contain `: , ; [ ] '` and Windows drive colons, so hand-quoting them is a
//! reliable source of defects.

use std::fmt::Write as _;

use super::{Quality, VideoEncoder};
use crate::model::OutputFormat;
use crate::timeline::FlatSegment;

/// Where one rendered segment reads from, in source seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentTiming {
    pub base_start: f64,
    pub base_end: f64,
    pub overlay_start: f64,
}

/// One kept range of audio, in source seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioSpan {
    pub input_index: usize,
    pub start: f64,
    pub end: f64,
}

/// Written to stdout as key=value blocks and parsed by `ProgressParser`.
const PROGRESS_FLAGS: [&str; 7] = [
    "-progress",
    "pipe:1",
    "-nostats",
    "-loglevel",
    "error",
    "-stats_period",
    "0.25",
];

const PREAMBLE: [&str; 3] = ["-hide_banner", "-nostdin", "-y"];

fn preamble() -> Vec<String> {
    PREAMBLE.iter().map(|&s| s.to_owned()).collect()
}

fn add(args: &mut Vec<String>, items: &[&str]) {
    args.extend(items.iter().map(|&s| s.to_owned()));
}

fn finish(mut args: Vec<String>, output_path: &str) -> Vec<String> {
    add(&mut args, &PROGRESS_FLAGS);
    args.push(output_path.to_owned());
    args
}

/// Copies one kept range out of a source without re-encoding video.
///
/// `start` and `end` are placed *before* `-i`. As input options they are absolute
/// positions in the source, which is what a cut list describes. Placed after `-i`, `-to`
/// would instead be relative to the output timeline — a classic and quiet source of wrong
/// cuts.
///
/// Video only: audio is rebuilt in one continuous pass, because AAC frames are 1024
/// samples (21.33 ms at 48 kHz) and never align to video frame boundaries, so copying
/// audio would leave every cut up to 20 ms out of sync.
pub fn copy_segment(source_path: &str, start: f64, end: f64, output_path: &str) -> Vec<String> {
    let mut args = preamble();
    add(
        &mut args,
        &[
            "-ss",
            &seconds(start),
            "-to",
            &seconds(end),
            "-i",
            source_path,
        ],
    );
    add(&mut args, &["-map", "0:v:0", "-c:v", "copy"]);
    add(&mut args, &["-avoid_negative_ts", "make_zero"]);
    finish(args, output_path)
}

/// Renders one flat segment: exact trim, optional crop-and-zoom, optional overlay.
///
/// Input-side `-ss` with re-encoding is both frame-accurate and seek-efficient: ffmpeg
/// seeks to the preceding keyframe, decodes, and discards up to the exact timestamp. That
/// is why export runs one process per kept segment rather than one `filter_complex` with
/// `trim` filters over the whole file — the latter decodes the entire source and throws
/// most of it away, so cutting five minutes out of a two-hour recording would decode two
/// hours.
pub fn render_segment(
    segment: &FlatSegment,
    timing: SegmentTiming,
    delivered: OutputFormat,
    base_path: &str,
    overlay_path: Option<&str>,
    encoder: VideoEncoder,
    quality: Quality,
    use_cuda_decode: bool,
    output_path: &str,
) -> Vec<String> {
    let mut args = preamble();

    if use_cuda_decode {
        add(&mut args, &["-hwaccel", "cuda"]);
    }
    add(
        &mut args,
        &[
            "-ss",
            &seconds(timing.base_start),
            "-to",
            &seconds(timing.base_end),
            "-i",
            base_path,
        ],
    );

    let overlay_input = overlay_path.filter(|_| segment.overlay.is_some());
    if let Some(overlay_path) = overlay_input {
        if use_cuda_decode {
            add(&mut args, &["-hwaccel", "cuda"]);
        }
        add(
            &mut args,
            &["-ss", &seconds(timing.overlay_start), "-i", overlay_path],
        );
    }

    let graph = build_filter_graph(segment, delivered, overlay_input.is_some());
    add(&mut args, &["-filter_complex", &graph]);
    add(&mut args, &["-map", "[vout]"]);
    add(&mut args, &video_encoder_args(encoder, quality));
    add(
        &mut args,
        &["-fps_mode", "cfr", "-r", &delivered.frame_rate.to_string()],
    );
    finish(args, output_path)
}

/// Builds the whole output's audio in a single pass: trim each kept range, restamp it,
/// concatenate, and resample.
///
/// Doing audio in one pass rather than per segment is what avoids a click at every join.
/// `asetpts=PTS-STARTPTS` on each piece is mandatory; omitting it is the single most
/// common cause of audio drifting after the second cut, because `concat` would otherwise
/// see the original timestamps and leave gaps.
pub fn build_audio(
    spans: &[AudioSpan],
    input_paths: &[String],
    sample_rate: i32,
    bitrate_kbps: i32,
    output_path: &str,
) -> Vec<String> {
    let mut args = preamble();
    for path in input_paths {
        add(&mut args, &["-i", path]);
    }

    let mut graph = String::new();
    for (i, s) in spans.iter().enumerate() {
        let _ = write!(
            graph,
            "[{}:a]atrim=start={}:end={},asetpts=PTS-STARTPTS,\
             aformat=sample_fmts=fltp:sample_rates={sample_rate}:channel_layouts=stereo[a{i}];",
            s.input_index,
            seconds(s.start),
            seconds(s.end),
        );
    }

    for i in 0..spans.len() {
        let _ = write!(graph, "[a{i}]");
    }
    let _ = write!(graph, "concat=n={}:v=0:a=1[acat];", spans.len());

    // async=1 corrects drift by inserting or dropping samples instead of letting it
    // accumulate; first_pts=0 pads the start so audio and video both begin at zero.
    graph.push_str("[acat]aresample=async=1:first_pts=0[aout]");

    add(&mut args, &["-filter_complex", &graph]);
    add(&mut args, &["-map", "[aout]"]);
    add(
        &mut args,
        &[
            "-c:a",
            "aac",
            "-b:a",
            &format!("{bitrate_kbps}k"),
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            "2",
        ],
    );
    finish(args, output_path)
}

/// Joins pre-rendered segments at the packet level, without re-encoding.
pub fn concat_segments(list_file_path: &str, output_path: &str) -> Vec<String> {
    let mut args = preamble();

    // -safe 0 is required for absolute Windows paths in the list file.
    add(
        &mut args,
        &["-f", "concat", "-safe", "0", "-i", list_file_path],
    );
    add(
        &mut args,
        &["-map", "0", "-c", "copy", "-fflags", "+genpts"],
    );
    finish(args, output_path)
}

/// Muxes the finished video and audio tracks into the delivered file.
pub fn mux(video_path: &str, audio_path: &str, output_path: &str) -> Vec<String> {
    let mut args = preamble();
    add(&mut args, &["-i", video_path]);
    add(&mut args, &["-i", audio_path]);
    add(&mut args, &["-map", "0:v:0", "-map", "1:a:0", "-c", "copy"]);
    add(&mut args, &["-movflags", "+faststart"]);
    finish(args, output_path)
}

/// Muxes video with no audio track.
pub fn finalize(video_path: &str, output_path: &str) -> Vec<String> {
    let mut args = preamble();
    add(
        &mut args,
        &[
            "-i",
            video_path,
            "-map",
            "0:v:0",
            "-c",
            "copy",
            "-movflags",
            "+faststart",
        ],
    );
    finish(args, output_path)
}

/// The content of a concat demuxer list file.
pub fn concat_list_file<S: AsRef<str>>(paths: impl IntoIterator<Item = S>) -> String {
    let mut text = String::from("ffconcat version 1.0\n");
    for path in paths {
        let _ = writeln!(text, "file '{}'", path.as_ref().replace('\'', r"'\''"));
    }
    text
}

/// The filter chain for one segment: crop-and-zoom on the base, then the overlay.
///
/// `delivered` is the project's delivered size, not the output format — a crop covering
/// the whole timeline is delivered at its own size. That is what keeps this a scale with
/// no pad in it even though a crop may be any shape: either the scale is the identity
/// because the delivered size *is* the crop's, or the crop covers part of the timeline and
/// zooming it to fill is what was asked for.
pub fn build_filter_graph(
    segment: &FlatSegment,
    delivered: OutputFormat,
    has_overlay: bool,
) -> String {
    let mut graph = String::from("[0:v]");

    if let Some(crop) = segment.crop {
        let _ = write!(graph, "crop={}:{}:{}:{},", crop.w, crop.h, crop.x, crop.y);
    }

    let _ = write!(
        graph,
        "scale={}:{}:flags=lanczos,setsar=1,format=yuv420p",
        delivered.width, delivered.height
    );

    let clip = match segment.overlay {
        Some(clip) if has_overlay => clip,
        _ => {
            graph.push_str("[vout]");
            return graph;
        }
    };

    let dest = clip.dest;
    graph.push_str("[vbase];[1:v]");

    // A cut-out region is in the overlay source's own pixels, which is exactly what the
    // crop filter wants — no mapping, and nothing to disagree with the preview about.
    if let Some(src) = clip.src {
        let _ = write!(graph, "crop={}:{}:{}:{},", src.w, src.h, src.x, src.y);
    }

    let _ = write!(
        graph,
        "scale={}:{}:flags=lanczos,setsar=1,format=yuv420p[vpip];",
        dest.w, dest.h
    );

    // eof_action=pass leaves the base visible if the overlay source runs out; the default
    // repeats its last frame, which reads as a freeze.
    let _ = write!(
        graph,
        "[vbase][vpip]overlay=x={}:y={}:eof_action=pass[vout]",
        dest.x, dest.y
    );

    graph
}

fn video_encoder_args(encoder: VideoEncoder, quality: Quality) -> Vec<&'static str> {
    let pick = |fast: &'static str, balanced: &'static str, high: &'static str| match quality {
        Quality::Fast => fast,
        Quality::Balanced => balanced,
        Quality::High => high,
    };

    match encoder {
        VideoEncoder::H264Nvenc => vec![
            "-c:v",
            "h264_nvenc",
            "-preset",
            pick("p4", "p6", "p7"),
            "-tune",
            "hq",
            "-rc",
            "vbr",
            "-cq",
            pick("24", "21", "19"),
            // Mandatory with -cq. Without it NVENC's default 2 Mbps target silently
            // overrides the quality setting and every export comes out at 2 Mbps.
            "-b:v",
            "0",
            "-maxrate",
            "40M",
            "-bufsize",
            "80M",
            "-multipass",
            "fullres",
            "-spatial-aq",
            "1",
            "-temporal-aq",
            "1",
            "-rc-lookahead",
            "32",
            "-bf",
            "3",
            "-b_ref_mode",
            "middle",
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
        ],

        VideoEncoder::H264Qsv => vec![
            "-c:v",
            "h264_qsv",
            "-preset",
            pick("veryfast", "medium", "veryslow"),
            "-global_quality",
            pick("26", "23", "20"),
            "-pix_fmt",
            "nv12",
        ],

        VideoEncoder::H264Amf => vec![
            "-c:v",
            "h264_amf",
            "-quality",
            pick("speed", "balanced", "quality"),
            "-rc",
            "cqp",
            "-qp_i",
            "22",
            "-qp_p",
            "24",
            "-pix_fmt",
            "yuv420p",
        ],

        VideoEncoder::Libx264 => vec![
            "-c:v",
            "libx264",
            "-preset",
            pick("veryfast", "medium", "slow"),
            "-crf",
            pick("24", "21", "19"),
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
        ],

        VideoEncoder::Libopenh264 => vec![
            "-c:v",
            "libopenh264",
            "-b:v",
            pick("4M", "8M", "12M"),
            "-pix_fmt",
            "yuv420p",
        ],
    }
}

/// Chooses the 256 colours a GIF will be drawn from, over the whole clip.
///
/// Two passes rather than one because letting the GIF encoder pick a palette per frame
/// bands every gradient in the picture and makes flat colour crawl. `stats_mode=diff`
/// weights the choice towards the pixels that actually change, which is what a screen
/// recording is almost entirely made of — a mostly-static window where a menu opens.
pub fn gif_palette(video_path: &str, palette_path: &str, fps: i32, width: i32) -> Vec<String> {
    let mut args = preamble();
    add(&mut args, &["-i", video_path]);
    add(
        &mut args,
        &[
            "-vf",
            &format!("fps={fps},scale={width}:-2:flags=lanczos,palettegen=stats_mode=diff"),
        ],
    );
    finish(args, palette_path)
}

/// Draws the GIF against the palette chosen for it.
///
/// `diff_mode=rectangle` lets each frame store only the rectangle that changed, which on a
/// screen recording is most of the file size. The Bayer dither is ordered rather than
/// error-diffused: error diffusion re-dithers static pixels differently every frame, so a
/// still background shimmers and, worse, defeats the rectangle optimisation above it.
pub fn gif_encode(
    video_path: &str,
    palette_path: &str,
    output_path: &str,
    fps: i32,
    width: i32,
) -> Vec<String> {
    let mut args = preamble();
    add(&mut args, &["-i", video_path]);
    add(&mut args, &["-i", palette_path]);
    add(
        &mut args,
        &[
            "-lavfi",
            &format!(
                "fps={fps},scale={width}:-2:flags=lanczos[x];\
                 [x][1:v]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle"
            ),
        ],
    );

    // A GIF loops forever by default, which is what everyone wants from one, and it carries
    // no audio at all — so there is no track to map and nothing to mux afterwards.
    add(&mut args, &["-loop", "0"]);
    finish(args, output_path)
}

/// Formats a time for ffmpeg with microsecond resolution and no trailing zeros. Rust's
/// formatting has no locale, so the decimal point is always a point — a comma would be
/// parsed as an argument separator.
fn seconds(value: f64) -> String {
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}
