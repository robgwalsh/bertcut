//! Exercises the in-process decoder against a real file.
//!
//! Frame accuracy is the property the whole editor rests on, so these tests check that a
//! requested frame index yields *that* frame — not one nearby — by decoding a source whose
//! every frame is visually distinct and comparing pixels.

use bc_media::decode::{DecodedFrame, VideoDecoder};

use crate::support::Scratch;

/// Red channel of the frame's centre pixel — its identity marker.
fn red_at(frame: &DecodedFrame) -> i64 {
    let offset = (frame.height() as usize / 2) * frame.stride() + (frame.width() as usize / 2) * 4;
    i64::from(frame.pixels()[offset + 2]) // BGRA
}

/// The generator wrote red = 2*N. Allow a small tolerance for lossy encoding.
fn assert_shows(frame: &DecodedFrame, index: i64) {
    assert_eq!(Some(index), frame.frame_index());

    let red = red_at(frame);
    assert!(
        (2 * index - 6..=2 * index + 6).contains(&red),
        "frame {index} has red {red}"
    );
}

#[test]
fn decoding_a_requested_frame_returns_that_exact_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(120);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 320, 240).unwrap();
    let mut frame = DecodedFrame::new(320, 240);

    // Deliberately out of order, and mostly not on keyframes, so each one exercises the
    // seek-flush-and-discard path.
    for index in [0, 45, 12, 99, 61, 30, 1, 118] {
        assert!(
            decoder.try_decode_frame(index, &mut frame).unwrap(),
            "failed to decode frame {index}"
        );
        assert_shows(&frame, index);
    }
}

#[test]
fn stepping_forward_one_frame_at_a_time_stays_in_order() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(120);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 320, 240).unwrap();
    let mut frame = DecodedFrame::new(320, 240);

    // This is the playback path: sequential advance must not re-seek.
    for i in 0..60 {
        assert!(decoder.try_decode_frame(i, &mut frame).unwrap());
        assert_shows(&frame, i);
    }
}

#[test]
fn stepping_backward_one_frame_returns_the_previous_image() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    // Left-arrow after right-arrow must land on the frame the user just left, which
    // requires a full re-seek rather than reusing the decoder's position.
    let path = scratch.counting_source(120);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 320, 240).unwrap();
    let mut frame = DecodedFrame::new(320, 240);

    decoder.try_decode_frame(50, &mut frame).unwrap();
    let at_fifty = red_at(&frame);

    decoder.try_decode_frame(51, &mut frame).unwrap();
    decoder.try_decode_frame(50, &mut frame).unwrap();

    assert_eq!(Some(50), frame.frame_index());
    assert!((at_fifty - 2..=at_fifty + 2).contains(&red_at(&frame)));
}

#[test]
fn decoding_scales_to_the_requested_output_size() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(30);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 160, 120).unwrap();
    let mut frame = DecodedFrame::new(160, 120);

    assert!(decoder.try_decode_frame(10, &mut frame).unwrap());
    assert_eq!(320, decoder.source_width());
    assert_eq!(160, decoder.output_width());

    // Every row must be filled, which catches a stride mismatch between the scaler's padded
    // output and the packed buffer a bitmap expects.
    assert!(frame.pixels().iter().any(|&b| b != 0));
    let last_row = (frame.height() as usize - 1) * frame.stride();
    assert_eq!(255, frame.pixels()[last_row + 3]); // alpha
}

/// The playback recovery path: a frame arrives late, the playhead has moved on, and the
/// frame after next is asked for.
///
/// Seeking to serve that costs half a GOP of decoding — on a real 1280x768 recording with a
/// 250-frame GOP, 115 ms against 1.8 ms for a sequential frame. Since the playhead follows
/// wall-clock time, skipping is how a late frame is recovered, so a recovery 60x dearer than
/// the frame it recovered from left the decoder further behind than it started and playback
/// never caught up. Counting seeks rather than timing them, because the cost is real but a
/// stopwatch here would fail on a busy machine.
#[test]
fn skipping_a_frame_decodes_on_rather_than_seeking_back() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(120);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 320, 240).unwrap();
    let mut frame = DecodedFrame::new(320, 240);

    // Mid-GOP — the source has keyframes every 60 frames, so seeking to serve 42 would
    // decode and discard 42 frames to deliver the two this is actually ahead of.
    decoder.try_decode_frame(40, &mut frame).unwrap();
    let seeks = decoder.seek_count();

    assert!(decoder.try_decode_frame(42, &mut frame).unwrap());
    assert_shows(&frame, 42);
    assert_eq!(seeks, decoder.seek_count());
}

/// The other half of that rule: far enough ahead, the keyframe is the nearer start.
///
/// Without this the decoder would grind forward through the whole file rather than seek,
/// which is the same mistake in the opposite direction. Both routes decode and discard to
/// the target, so whichever is fewer frames away wins.
#[test]
fn jumping_past_a_keyframe_still_seeks() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(120);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 320, 240).unwrap();
    let mut frame = DecodedFrame::new(320, 240);

    // From 10 to 110: 100 frames of decoding on, against 50 from the keyframe at 60.
    decoder.try_decode_frame(10, &mut frame).unwrap();
    let seeks = decoder.seek_count();

    assert!(decoder.try_decode_frame(110, &mut frame).unwrap());
    assert_shows(&frame, 110);
    assert_eq!(seeks + 1, decoder.seek_count());
}

#[test]
fn requesting_a_frame_outside_the_source_fails_cleanly() {
    let Some(scratch) = Scratch::new() else {
        return;
    };

    let path = scratch.counting_source(30);
    let probe = scratch.probe(&path);

    let mut decoder = VideoDecoder::open(&path, probe.index.clone(), 320, 240).unwrap();
    let mut frame = DecodedFrame::new(320, 240);

    assert!(!decoder.try_decode_frame(-1, &mut frame).unwrap());
    assert!(
        !decoder
            .try_decode_frame(probe.index.frame_count() as i64 + 10, &mut frame)
            .unwrap()
    );
}
