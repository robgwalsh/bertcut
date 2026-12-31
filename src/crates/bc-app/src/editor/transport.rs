//! The transport: playing, looping, scrubbing — and getting the playhead's picture on screen.

use std::time::{Duration, Instant};

use bc_core::time::FrameRange;

use super::Editor;
use crate::changes::Changes;

impl Editor {
    /// Playback speed: 0 paused, negative for reverse.
    pub fn shuttle_rate(&self) -> i32 {
        self.shuttle_rate
    }

    pub(super) fn set_shuttle_rate(&mut self, rate: i32) {
        self.shuttle_rate = rate;

        // Everything that changes the transport comes through here, so this is the one
        // place the audio device has to be told about.
        self.sync_audio_transport();

        self.note(Changes::TRANSPORT);
    }

    /// True while the playhead is not moving, which is which of the two middle buttons the
    /// transport shows.
    pub fn is_stopped(&self) -> bool {
        self.shuttle_rate == 0
    }

    pub fn transport_text(&self) -> String {
        let rate = match self.shuttle_rate {
            0 => "Paused".to_owned(),
            1 => "Playing".to_owned(),
            -1 => "Reverse".to_owned(),
            rate if rate > 1 => format!("Forward {rate}x"),
            rate => format!("Reverse {}x", -rate),
        };

        // The one piece of transport state with no button and no lit chip of its own, so the
        // label is the only thing that says it is on.
        if self.is_looping {
            format!("{rate} · Loop")
        } else {
            rate
        }
    }

    /// Whether playback rounds on the marked range instead of running past it.
    ///
    /// A property of the transport rather than of the document, so it is not undoable and
    /// not saved — it describes what you are doing right now, the way the shuttle rate does.
    pub fn is_looping(&self) -> bool {
        self.is_looping
    }

    fn set_looping(&mut self, looping: bool) {
        if self.is_looping != looping {
            self.is_looping = looping;
            self.note(Changes::TRANSPORT);
        }
    }

    /// The range playback rounds on, which is the marked one.
    ///
    /// Read live rather than captured when the loop starts, so moving a mark while it is
    /// running changes the loop on the next pass. That is the whole gesture: watch the seam,
    /// nudge a mark, watch it again without stopping.
    pub fn loop_range(&self) -> Option<FrameRange> {
        self.selected_range()
    }

    /// Turns looping on or off, and starts playing if it is not already.
    ///
    /// Pressing it is a request to watch the range, so it plays: asking for a loop and then
    /// having to press space as well would be a second keystroke for the thing just asked
    /// for.
    pub(super) fn toggle_loop(&mut self) {
        if self.is_looping {
            self.set_looping(false);
            self.set_status("Loop off");
            return;
        }

        let Some(range) = self.loop_range() else {
            self.set_status("Mark a range with I and O first.");
            return;
        };

        self.set_looping(true);
        self.set_status(format!(
            "Looping {} to {}",
            self.format(range.start),
            self.format(range.end)
        ));

        // Start from the top of the range when the playhead is outside it, so the first pass
        // is a whole one rather than whatever was left of it.
        if !range.contains(self.playhead) {
            self.seek_for_loop(range.start);
        } else if self.shuttle_rate == 0 {
            self.set_shuttle_rate(1);
            self.restart_clock();
        }
    }

    /// Moves the playhead back to the top of the loop and takes the sound with it.
    ///
    /// The audio device is the master clock at 1x forward, so a wrap cannot just move the
    /// playhead — the next tick would read the device's position and jump straight back. The
    /// device is re-opened at the new frame instead, which is the same thing an undo during
    /// playback already does. There is an audible seam at the wrap; that is honest, and it
    /// is the same seam a cut boundary has.
    fn seek_for_loop(&mut self, frame: i64) {
        self.playhead = frame.clamp(0, self.last_frame());

        self.update_pending_range();

        self.note(Changes::PLAYHEAD);
        self.follow_playhead();

        if self.shuttle_rate == 0 {
            self.set_shuttle_rate(1);
        }

        self.restart_clock();
        self.restart_audio_if_playing();

        if !self.player.is_running() && self.shuttle_rate == 1 {
            self.sync_audio_transport();
        }

        self.render_current_frame();
    }

    pub(super) fn restart_clock(&mut self) {
        self.playback_start_frame = self.playhead;
        self.clock = Some(Instant::now());

        // Audio needs nothing here: every route into 1x forward goes through the shuttle
        // rate, which starts the device at the playhead of the moment, and nothing moves the
        // playhead without first setting the rate to zero.
    }

    /// Starts or stops the audio device to match the transport.
    ///
    /// Sound only at 1x forward. Reverse and 2x-8x leave the device stopped and fall back to
    /// the stopwatch: pitch-preserving resampling for an 8x scrub is a lot of machinery for
    /// something nobody listens to, and the lit shuttle chip and its label already say you
    /// are off normal speed.
    fn sync_audio_transport(&mut self) {
        let wanted = self.shuttle_rate == 1 && self.has_media();

        if wanted == self.player.is_running() {
            return;
        }

        if wanted {
            self.start_audio();
        } else {
            self.player.stop();
        }
    }

    /// Re-points the device at the edited timeline after the document changed under it.
    ///
    /// The player holds the project it was started with, which is right — immutability is
    /// what lets the device thread read it without a lock — but it means an undo or a redo
    /// during playback would keep playing the old edit. Rare enough that re-opening the
    /// device is the cheap answer.
    pub(super) fn restart_audio_if_playing(&mut self) {
        if self.player.is_running() {
            self.player.stop();
            self.start_audio();
        }
    }

    fn start_audio(&mut self) {
        self.player.set_muted(self.is_muted);

        let lookups = self.lookups.clone();
        let project = self.project().clone();

        let started = self.player.start(
            &project,
            Box::new(move |id| lookups.require_index(id)),
            self.playhead,
        );

        // A device that will not open must not stop the timeline playing; the stopwatch
        // takes over on its own, because the player simply is not running.
        if let Err(error) = started {
            self.set_status(format!("No sound: {error}"));
        }
    }

    /// Advances the playhead to match elapsed time. Called once per displayed frame.
    ///
    /// While audio is playing the position comes from the device rather than from a
    /// stopwatch, so the picture follows the sound. That is the only ordering that stays
    /// right over a long take: sound cannot be nudged a frame to catch up without an audible
    /// click, and a video frame can be dropped without anyone noticing.
    ///
    /// Otherwise — reverse, shuttle, or no audio at all — the position is computed from
    /// elapsed time rather than incremented per tick, so a slow frame causes a dropped frame
    /// instead of playback drifting behind wall clock.
    pub fn tick(&mut self) {
        self.poll();

        // Whatever the transport is doing, a frame the pump finished since the last tick
        // belongs on screen. During playback this is the path that presents almost every
        // frame: the ring already holds it, so the request the playhead raises below finds
        // nothing to decode and there is no second event to wait for.
        self.present_latest();

        if self.shuttle_rate == 0 || !self.has_media() {
            return;
        }

        let target = if self.player.is_running() {
            self.player.position_frames()
        } else {
            let elapsed = self
                .clock
                .map_or(Duration::ZERO, |started| started.elapsed());
            let rate = self.project().output.frame_rate.approx() * f64::from(self.shuttle_rate);

            self.playback_start_frame + (elapsed.as_secs_f64() * rate) as i64
        };

        // Round again rather than running past the out point. Checked before the
        // end-of-timeline case below, because a loop whose range ends on the last frame
        // would otherwise stop there once instead of wrapping.
        if let Some(range) = self
            .loop_range()
            .filter(|r| self.is_looping && target >= r.end)
        {
            self.seek_for_loop(range.start);
            return;
        }

        let finished = self.player.is_running() && self.player.has_finished();

        if target >= self.duration_frames() || finished {
            self.set_playhead(self.duration_frames() - 1);
            self.set_shuttle_rate(0);
        } else if target < 0 {
            self.set_playhead(0);
            self.set_shuttle_rate(0);
        } else {
            self.set_playhead(target);
        }
    }

    /// Runs at normal speed for as long as a step key is held down.
    ///
    /// Called from the keyboard's auto-repeat rather than from the first keystroke, so a tap
    /// on `<` or `>` is one frame and a hold turns into playback. Re-arming the clock on
    /// every repeat would pin the playhead a frame from where it started, so an
    /// already-running hold is left alone.
    pub fn hold_shuttle(&mut self, direction: i32) {
        // Not while a clip is being aimed. Holding a step key there is how the playhead is
        // walked to where the overlay should go, and a hold that broke into playback would
        // send the clip skating off down the timeline.
        if self.is_placing() {
            self.step_to(self.playhead + i64::from(direction.signum()));
            return;
        }

        if self.shuttle_rate != direction {
            self.set_shuttle_rate(direction);
            self.restart_clock();
        }
    }

    /// Ends the run a held step key started.
    pub fn release_shuttle(&mut self) {
        self.set_shuttle_rate(0);
    }

    /// Moves the playhead during a scrub without stopping to decode exactly.
    pub fn scrub_to(&mut self, frame: i64) {
        self.set_shuttle_rate(0);
        self.set_playhead(frame);
    }

    /// Takes note of the transport a scrub is about to interrupt.
    ///
    /// A drag has to stop the transport for as long as it lasts — the playhead cannot be
    /// both under the hand and running off the clock — but stopping it is a side effect of
    /// pointing at a frame, not an instruction to stop. Dropping the playhead somewhere
    /// while playing carries on playing from there, which is how one watches for the moment
    /// a cut should go: land near it, keep listening, mark it.
    ///
    /// A press with no movement resumes too. Whether the pointer travelled is not a
    /// distinction the user makes, and drawing it here would leave a jittered hand deciding
    /// whether the sound came back.
    pub fn begin_scrub(&mut self) {
        self.scrub_resume_rate = self.shuttle_rate;
    }

    /// Picks the transport back up where the scrub found it.
    pub fn end_scrub(&mut self) {
        let rate = std::mem::take(&mut self.scrub_resume_rate);

        if rate != 0 && self.has_media() {
            // Through the rate and the clock, exactly as play does: the device opens at the
            // playhead the drag left behind, and the tick measures elapsed time from there.
            self.set_shuttle_rate(rate);
            self.restart_clock();
        }
    }

    // ---- the picture -----------------------------------------------------------------

    /// Asks the pump for the frame under the playhead. Returns immediately.
    ///
    /// This used to decode inline, which meant every seek — a scrub, a ruler click, an
    /// arrival at a cut boundary — stopped the UI thread for the length of a seek. The
    /// picture now arrives through `present_latest` whenever it is ready, which during
    /// playback is usually before it was asked for.
    pub(super) fn render_current_frame(&mut self) {
        if self.pump.is_none() || !self.has_media() {
            return;
        }

        let project = self.preview_project();

        // A different document is a different picture at the same frame — a crop applied, an
        // overlay box nudged. The pump drops what it read ahead when the document changes,
        // and this is the other half of that: the buffer on screen is the last thing still
        // claiming to be this frame, and holding the playhead's own frame is exactly the
        // condition `lease_nearest` reads as "nothing better is available". Let go of it and
        // the re-render is taken as soon as it lands. The picture does not flicker in
        // between — the shell copied the pixels out when it was handed them.
        if !self
            .requested
            .as_ref()
            .is_some_and(|asked| std::sync::Arc::ptr_eq(asked, &project))
        {
            self.frame = None;
        }

        if let Some(pump) = &self.pump {
            pump.request(&project, self.playhead, self.shuttle_rate);
        }
        self.requested = Some(project);

        self.present_latest();
    }

    /// Puts the frame under the playhead on screen, if the pump has it.
    ///
    /// Idempotent, and called from both directions: from the pump, when a frame it was asked
    /// for lands, and from the tick, where during playback the frame is usually already
    /// waiting in the ring.
    ///
    /// **The nearest frame, not the playhead's.** During playback they are the same thing.
    /// During a drag they are not: every position is a seek, the playhead has moved again by
    /// the time one lands, and demanding an exact match threw away every frame that arrived
    /// while the pointer was still moving — so the picture only changed when the drag
    /// paused. Whatever is closer than what is on screen is worth showing.
    pub(crate) fn present_latest(&mut self) {
        let Some(pump) = &self.pump else { return };

        let holding = self.frame.as_ref().map(|frame| frame.timeline_frame());

        if let Some(next) = pump.lease_nearest(self.playhead, holding) {
            // The one it replaces goes back to the pump here, by being dropped. The shell
            // has either copied out of it already or never will.
            self.frame = Some(next);
            self.note(Changes::FRAME);
        }
    }

    /// Composites at this size rather than at the project's output size.
    ///
    /// The shell works it out from the area the picture actually occupies. Nothing else
    /// changes: crop and overlay geometry stays in output space and is mapped through on the
    /// way into the canvas.
    pub fn set_render_size(&mut self, width: i32, height: i32) {
        if width < 1 || height < 1 || self.render_size == Some((width, height)) {
            return;
        }

        self.render_size = Some((width, height));

        if let Some(pump) = &self.pump {
            pump.set_render_size(width, height);
        }

        // The ring was rebuilt at the new size, so the frame on screen is one the pump no
        // longer owns and the playhead's frame has to be asked for again.
        self.frame = None;
        self.render_current_frame();
    }

    /// Blocks until the frame under the playhead has been composited and presented.
    ///
    /// For the harness only. Rendering is asynchronous, and a capture taken without this
    /// would photograph whatever happened to be on screen when the script got there.
    pub fn wait_for_preview_idle(&mut self, timeout: Duration) -> bool {
        let idle = self
            .pump
            .as_ref()
            .is_none_or(|pump| pump.wait_for_idle(timeout));
        self.present_latest();

        idle
    }

    /// Whether the picture on screen is the playhead's frame.
    ///
    /// The harness's stopping condition, and not the same question as "is the pump idle".
    /// Presenting a frame can ask for another: the preview pane sizes itself to the picture,
    /// so the first frame of a newly opened video is what tells the shell how much detail is
    /// worth compositing, and the answer sends the frame back to be rendered again.
    pub fn preview_settled(&self) -> bool {
        let on_screen = self.frame.as_ref().map(|frame| frame.timeline_frame());

        self.pump.is_none() || !self.has_media() || on_screen == Some(self.playhead)
    }
}
