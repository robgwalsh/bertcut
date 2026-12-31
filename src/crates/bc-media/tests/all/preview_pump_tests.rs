//! Pins the rules the preview pump exists for: the frame you asked for is the one you get,
//! the ones after it are decoded before anybody asks, and a buffer on loan is not written to.
//!
//! Everything here is a question about pixels and scheduling rather than about the interface,
//! so it belongs in this tier and not the harness. The source counts in its own picture —
//! each frame's red channel is its own index — which is what makes "did the right frame
//! arrive" a comparison rather than an assumption.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bc_core::edits::timeline_edits;
use bc_core::model::{OutputFormat, Project};
use bc_core::time::Rational;
use bc_media::{FrameLease, PreviewPump, PumpEvents};

use crate::support::Scratch;

/// Long enough that a busy machine cannot fail it, short enough to notice a hang.
const PATIENCE: Duration = Duration::from_secs(20);

/// Red channel of the frame's centre pixel — its identity marker.
fn red_at(frame: &FrameLease) -> i32 {
    let offset =
        ((frame.height() as usize / 2) * frame.stride()) + ((frame.width() as usize / 2) * 4);
    i32::from(frame.pixels()[offset + 2])
}

fn assert_shows(frame: i64, decoded: &FrameLease) {
    assert_eq!(frame, decoded.timeline_frame());
    let red = red_at(decoded);
    assert!(
        (frame as i32 - 6..=frame as i32 + 6).contains(&red),
        "frame {frame} should show red near {frame}, was {red}"
    );
}

fn set_up(scratch: &Scratch, frames: u32) -> (Arc<Project>, PreviewPump) {
    let probe = scratch.probe(&scratch.pump_counting_source(frames));

    let output = OutputFormat::new(320, 240, Rational::from_int(30));
    let project =
        timeline_edits::import_source(&Arc::new(Project::empty(output)), probe.media, true);

    let paths: HashMap<i32, PathBuf> = project
        .sources
        .iter()
        .map(|s| (s.id, PathBuf::from(&s.path)))
        .collect();

    let index = probe.index;
    let pump = PreviewPump::new(
        output,
        Box::new(move |_| index.clone()),
        Box::new(move |id| paths[&id].clone()),
        PumpEvents::default(),
    );

    (project, pump)
}

/// Waits for something the read-ahead will get to, which idle deliberately does not cover.
fn wait_until(condition: impl Fn() -> bool, what: &str) {
    let clock = Instant::now();

    while clock.elapsed() < PATIENCE {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    panic!("Timed out waiting for {what}.");
}

/// The reverse window containing `near`, as (start, top).
fn window_around(pump: &PreviewPump, near: i64) -> (i64, i64) {
    let window = pump.window();
    let start = near / window * window;

    (start, start + window - 1)
}

#[test]
fn the_frame_requested_is_the_frame_delivered() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    pump.request(&project, 137, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    let frame = pump.lease(137).expect("frame 137 should be leasable");
    assert_shows(137, &frame);
}

/// The property the whole ring exists for: the frames after the one on screen are already
/// decoded, so a stall on the UI thread costs a repaint rather than a decode.
#[test]
fn playing_forward_decodes_ahead_of_the_playhead() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    pump.request(&project, 60, 1);
    assert!(pump.wait_for_idle(PATIENCE));

    // Every slot but the requested frame's and one kept back for the frame on screen.
    let ahead = pump.slots() as i64 - 2;
    wait_until(
        || pump.holds(60 + ahead),
        &format!("read-ahead to reach frame {}", 60 + ahead),
    );

    for f in 60..=60 + ahead {
        let frame = pump.lease(f);
        assert!(frame.is_some(), "frame {f} should have been read ahead");
        assert_shows(f, &frame.unwrap());
    }
}

/// Reverse fills the whole window behind the playhead at once, so every frame in it is
/// already decoded before it is asked for.
///
/// This is the rule that makes reverse playable at all. There is no route to an earlier
/// frame but the preceding keyframe, so a backwards step is a seek — ~85 ms on a real
/// recording, which is longer than a frame lasts. Served one at a time it never converges:
/// the seek outlasts the frame period, so the playhead has moved on before it lands and
/// asks for another, and the fill behind it never gets a turn. Filling the window in one
/// ascending run makes it one seek per window instead.
#[test]
fn playing_backward_fills_a_whole_window_at_a_time() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    // A frame at the top of a window, which is where a reverse run enters one.
    let (start, top) = window_around(&pump, 200);

    pump.request(&project, top, -1);
    assert!(pump.wait_for_idle(PATIENCE));

    for f in (start..=top).rev() {
        // Before asking, not after: the point is that the run already decoded it.
        assert!(
            pump.holds(f),
            "frame {f} should have been filled with the rest of its window"
        );

        pump.request(&project, f, -1);
        assert!(pump.wait_for_idle(PATIENCE));

        let frame = pump.lease(f);
        assert!(frame.is_some(), "frame {f} should be leasable");
        assert_shows(f, &frame.unwrap());
    }
}

/// The window before the one being played is filled before the playhead reaches it.
///
/// One seek per window is still one visible hold per window without this: the ring runs
/// dry at exactly the moment the next seek has to happen. Decoding the earlier window
/// while the playhead is still walking through the current one is what the ring is sized
/// to hold two windows for.
#[test]
fn a_reverse_run_fills_the_next_window_before_reaching_it() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    let (start, top) = window_around(&pump, 200);

    pump.request(&project, top, -1);
    assert!(pump.wait_for_idle(PATIENCE));

    // Never asked for, and a whole window away from anything that was.
    wait_until(
        || pump.holds(start - 1),
        &format!("the window before {start} to be read behind"),
    );

    let frame = pump.lease(start - 1);
    assert!(
        frame.is_some(),
        "frame {} should have been prefetched",
        start - 1
    );
    assert_shows(start - 1, &frame.unwrap());
}

/// A burst — a scrub, or a playhead moving faster than the decoder — ends on the last
/// frame asked for, not on one from the middle of the run.
#[test]
fn a_burst_of_requests_settles_on_the_last_one() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    // Deliberately not sequential and deliberately not settled between: this is the shape
    // of a drag along the ruler, where all but the last position is already stale.
    for f in (0..200).step_by(17) {
        pump.request(&project, f, 0);
    }

    pump.request(&project, 199, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    let frame = pump.lease(199).expect("frame 199 should be leasable");
    assert_shows(199, &frame);
}

/// A drag takes the nearest frame there is rather than holding out for its own.
///
/// This is what makes click-dragging the playhead move. Every scrub position is a seek,
/// so the pointer outruns the decoder by construction and the playhead has moved on again
/// by the time a frame lands. Demanding the exact match threw all of those away and the
/// picture only changed when the drag paused — choppier than the synchronous decode it
/// replaced, which at least always showed the frame it had just spent 115 ms on.
#[test]
fn a_scrub_takes_the_nearest_frame_rather_than_waiting_for_the_exact_one() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    pump.request(&project, 100, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    // Wanting a frame nothing has decoded yet, while showing one further away still.
    let frame = pump.lease_nearest(220, Some(20));

    let frame = frame.expect("a drag should be given the closest frame there is");
    assert!(
        (100..=219).contains(&frame.timeline_frame()),
        "expected a frame in 100..=219, was {}",
        frame.timeline_frame()
    );
}

/// The other half of it: nothing on offer beats what is already on screen.
///
/// Without this the shell would swap buffers on every composition tick — sixty times a
/// second, each one a full-frame copy into the bitmap — to display the picture it was
/// already displaying.
#[test]
fn nothing_is_leased_when_the_frame_on_screen_is_already_the_nearest() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    pump.request(&project, 100, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    assert!(pump.lease_nearest(100, Some(100)).is_none());
}

/// A leased buffer is the one on screen, and the producer must not write into it.
///
/// Without this the ring would tear: the pump would overwrite the frame WPF is copying
/// out of, and half a picture would reach the surface. It is the reason a slot carries an
/// in-use flag at all rather than just a frame index.
#[test]
fn a_leased_frame_is_not_written_over() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    pump.request(&project, 10, 1);
    assert!(pump.wait_for_idle(PATIENCE));

    let held = pump.lease(10).expect("frame 10 should be leasable");

    // Enough traffic to cycle every slot several times over.
    for f in 100..220 {
        pump.request(&project, f, 1);
        assert!(pump.wait_for_idle(PATIENCE));
    }

    assert_shows(10, &held);
}

/// Rendering smaller is a resize of the ring, and the frames that come back are still the
/// right ones — just fewer pixels of them.
#[test]
fn rendering_at_a_smaller_size_still_delivers_the_right_frame() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    pump.request(&project, 40, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    pump.set_render_size(160, 120);
    pump.request(&project, 40, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    assert_eq!(160, pump.render_width());
    assert_eq!(120, pump.render_height());

    let frame = pump.lease(40).expect("frame 40 should be leasable");
    assert_eq!(160, frame.width());
    assert_eq!(120, frame.height());
    assert_shows(40, &frame);
}

/// The ring is budgeted in bytes, so its depth falls out of the resolution rather than
/// being a number that happens to suit one project size.
///
/// A frame is a megabyte at 640x384 and twenty-four at 4K. A fixed count of buffers would
/// be either trivial or most of a gigabyte, depending entirely on what was opened.
#[test]
fn a_larger_render_size_buys_a_shallower_ring() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (_, pump) = set_up(&scratch, 30);

    let before = pump.slots();

    pump.set_render_size(1280, 960);
    assert!(pump.wait_for_idle(PATIENCE));

    assert!(
        pump.slots() < before,
        "a 1280x960 frame should buy fewer slots than a 320x240 one's {before}, got {}",
        pump.slots()
    );
}

/// Resetting under a render in flight closes the decoders without tearing anything.
#[test]
fn resetting_while_busy_leaves_the_pump_usable() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let (project, pump) = set_up(&scratch, 240);

    for f in (0..200).step_by(13) {
        pump.request(&project, f, 1);
        pump.reset();
    }

    pump.request(&project, 88, 0);
    assert!(pump.wait_for_idle(PATIENCE));

    let frame = pump.lease(88).expect("frame 88 should be leasable");
    assert_shows(88, &frame);
}
