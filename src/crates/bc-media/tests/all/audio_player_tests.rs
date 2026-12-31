//! The playback clock, driven through `SilentAudioOutput`.
//!
//! The silent output is what the harness uses, so testing against it is testing the path a
//! scripted run actually takes — and it means these tests need no sound card and make no
//! sound. What is being pinned is the mapping the editor inverts: rendered audio seconds to
//! timeline frames. If that is wrong, the picture drifts against the sound and no amount of
//! correct correlation upstream will look right.

use std::os::windows::fs::OpenOptionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bc_core::edits::timeline_edits;
use bc_core::model::{OutputFormat, Project};
use bc_core::time::Rational;
use bc_media::audio::{AudioOutput, AudioPlayer, SilentAudioOutput};

use crate::support::Scratch;

const FPS: i32 = 30;
const SAMPLE_RATE: i32 = 48000;

fn silent_player() -> AudioPlayer {
    AudioPlayer::new(Box::new(|| {
        Box::new(SilentAudioOutput::new()) as Box<dyn AudioOutput>
    }))
}

fn project_for(
    scratch: &Scratch,
    name: &str,
    seconds: u32,
) -> (Arc<Project>, Arc<bc_core::media::SourceIndex>) {
    let path = scratch.path(name);
    let video = format!("testsrc2=size=160x120:rate={FPS}:duration={seconds}");
    let audio = format!("sine=frequency=440:sample_rate={SAMPLE_RATE}:duration={seconds}");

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
        "500k",
        "-g",
        "30",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "96k",
        "-fps_mode",
        "cfr",
        "-r",
        &FPS.to_string(),
        path.to_str().expect("a UTF-8 temp path"),
    ]);

    let probe = scratch.probe(&path);
    let project = timeline_edits::import_source(
        &Arc::new(Project::empty(OutputFormat {
            width: 160,
            height: 120,
            frame_rate: Rational::from_int(FPS),
            sample_rate: SAMPLE_RATE,
        })),
        probe.media,
        true,
    );

    (project, probe.index)
}

fn index_of(index: &Arc<bc_core::media::SourceIndex>) -> bc_media::audio::AudioIndexOf {
    let index = index.clone();
    Box::new(move |_| index.clone())
}

#[test]
fn the_position_advances_in_step_with_wall_clock() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, index) = project_for(&scratch, "clock.mp4", 10);

    let mut player = silent_player();
    assert!(player.start(&project, index_of(&index), 0).unwrap());

    assert_eq!(0, player.position_frames());

    let watch = Instant::now();
    std::thread::sleep(Duration::from_millis(600));
    let elapsed = watch.elapsed();

    let expected = elapsed.as_secs_f64() * f64::from(FPS);

    // Bounded, not exact: this runs off a real clock, so the same rule applies as to the
    // harness's playback assertions.
    let position = player.position_frames() as f64;
    assert!(
        (expected - 6.0..=expected + 6.0).contains(&position),
        "position was {position}, expected {expected} ± 6"
    );
    assert!(player.is_running());
}

#[test]
fn playback_starts_from_the_frame_it_was_given() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, index) = project_for(&scratch, "seek.mp4", 10);

    let mut player = silent_player();
    assert!(player.start(&project, index_of(&index), 150).unwrap());

    let position = player.position_frames();
    assert!((150..=156).contains(&position), "position was {position}");
}

#[test]
fn a_timeline_with_no_audio_declines_to_start() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.path("silent.mp4");
    let video = format!("testsrc2=size=160x120:rate={FPS}:duration=3");

    scratch.ffmpeg(&[
        "-hide_banner",
        "-y",
        "-nostdin",
        "-f",
        "lavfi",
        "-i",
        &video,
        "-c:v",
        "libopenh264",
        "-b:v",
        "500k",
        "-pix_fmt",
        "yuv420p",
        "-fps_mode",
        "cfr",
        "-r",
        &FPS.to_string(),
        path.to_str().expect("a UTF-8 temp path"),
    ]);

    let probe = scratch.probe(&path);
    let project = timeline_edits::import_source(
        &Arc::new(Project::empty(OutputFormat {
            width: 160,
            height: 120,
            frame_rate: Rational::from_int(FPS),
            sample_rate: SAMPLE_RATE,
        })),
        probe.media,
        true,
    );

    let mut player = silent_player();

    // The caller keeps its own clock in this case, so saying so matters.
    assert!(!player.start(&project, index_of(&probe.index), 0).unwrap());
    assert!(!player.is_running());
}

#[test]
fn stopping_releases_the_source_file() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, index) = project_for(&scratch, "release.mp4", 5);
    let path = project.sources[0].path.clone();

    let mut player = silent_player();
    assert!(player.start(&project, index_of(&index), 0).unwrap());

    std::thread::sleep(Duration::from_millis(100));
    drop(player);

    // Exclusive open, so this really tests that the decoder's handle went away with the
    // device thread rather than outliving it.
    let exclusive = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .expect("the file should open exclusively once the player is gone");
    assert!(exclusive.metadata().unwrap().len() > 0);
}

#[test]
fn muting_does_not_stop_the_clock() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let (project, index) = project_for(&scratch, "mute.mp4", 10);

    let mut player = silent_player();
    player.set_muted(true);
    assert!(player.start(&project, index_of(&index), 0).unwrap());

    std::thread::sleep(Duration::from_millis(400));

    // Mute is a monitoring control, not a transport one — pressing it mid-playback must
    // not make the picture jump.
    assert!(
        player.position_frames() > 3,
        "position was {}",
        player.position_frames()
    );
}
