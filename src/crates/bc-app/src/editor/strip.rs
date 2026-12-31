//! What the timeline strip does to the editor: its zoom and window, picking things out on
//! it, dragging them, and the edits that act on what is picked out or marked.

use bc_core::edits::timeline_edits;
use bc_core::export::{ExportSettings, LosslessBlocker, planner};
use bc_core::model::{BaseSegment, OverlayClip};
use bc_core::timeline::{TimelineResolver, render_plan};

use super::{Editor, file_name};
use crate::changes::Changes;

/// Which part of an overlay's band a press took hold of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayGrip {
    /// The middle, which moves the clip.
    #[default]
    Body,

    /// Its in-point, which trims the front.
    Start,

    /// Its out-point, which trims the back.
    End,
}

/// The tightest the strip zooms.
///
/// A ceiling in multiples of the whole timeline rather than in frames per pixel, because the
/// useful limit depends on how long the recording is: 512x of a one-hour recording is about
/// seven seconds across the strip, which is as close as placing a cut ever needs.
const MAX_TIMELINE_ZOOM: f64 = 512.0;

impl Editor {
    // ---- the window --------------------------------------------------------------------

    /// How much of the timeline the strip shows: 1 is all of it, 2 is half, and so on.
    ///
    /// Zooming holds an **anchor frame** under the same fraction of the strip rather than
    /// re-centring the window: the wheel anchors on the pointer and the keys anchor on the
    /// playhead, so whatever you were looking at is still where you were looking at it.
    pub fn timeline_zoom(&self) -> f64 {
        self.timeline_zoom
    }

    fn set_timeline_zoom(&mut self, zoom: f64) {
        // The floor is the whole timeline; past the ceiling a frame is wider than the strip
        // and zooming further only removes context.
        let clamped = zoom.clamp(1.0, MAX_TIMELINE_ZOOM);

        if (self.timeline_zoom - clamped).abs() >= 0.0001 {
            self.timeline_zoom = clamped;
            self.note(Changes::WINDOW);
        }
    }

    /// How many timeline frames the strip shows.
    pub fn visible_length(&self) -> i64 {
        let duration = self.duration_frames();
        if duration <= 0 {
            return 0;
        }

        duration.min(((duration as f64 / self.timeline_zoom) as i64).max(2))
    }

    /// The first frame the strip shows.
    ///
    /// A position of its own, rather than a function of the playhead. It was the latter
    /// first — the window centred on the playhead and recomputed when it moved — which needs
    /// no scrollbar, no pan gesture and no state to keep in step, and is genuinely the
    /// smaller thing. Two costs sank it. A scrollbar cannot exist over a derived window,
    /// because dragging the thumb has nowhere to write and the next repaint puts it back
    /// where it was. And a window centred on the playhead moves on *every frame of
    /// playback*, which invalidates the waveform cache — keyed on the window, and rightly —
    /// sixty times a second at any zoom above 1, to scroll the picture by a pixel.
    ///
    /// Holding it still costs exactly one rule, in `follow_playhead`: the window moves when
    /// the playhead leaves it and not before.
    pub fn visible_start(&self) -> i64 {
        self.visible_start.clamp(0, self.max_visible_start())
    }

    pub fn set_visible_start(&mut self, start: i64) {
        let clamped = start.clamp(0, self.max_visible_start());

        if self.visible_start != clamped {
            self.visible_start = clamped;
            self.note(Changes::WINDOW);
        }
    }

    /// The furthest right the window can begin and still be full — the scrollbar's range.
    pub fn max_visible_start(&self) -> i64 {
        (self.duration_frames() - self.visible_length()).max(0)
    }

    /// True when the strip is showing less than the whole timeline.
    pub fn is_zoomed(&self) -> bool {
        self.visible_length() < self.duration_frames()
    }

    /// Brings the window to the playhead, but only once the playhead has left it.
    ///
    /// Called from wherever the playhead is written, so scrolling still happens by moving
    /// the playhead — a key, the ruler, an audio sync — exactly as it did when the window
    /// was derived from it. What changed is that a playhead moving *within* the window now
    /// moves nothing, which is what lets the scrollbar hold a position at all, and what
    /// stops playback throwing the waveform away every frame.
    pub(super) fn follow_playhead(&mut self) {
        let length = self.visible_length();
        if length <= 0 || length >= self.duration_frames() {
            return;
        }

        let start = self.visible_start();
        if self.playhead >= start && self.playhead < start + length {
            return;
        }

        // A margin behind the direction of travel, so a page forward still shows a little of
        // where it came from and a page back a little of where it is going.
        let margin = length / 8;

        self.set_visible_start(if self.playhead >= start + length {
            self.playhead - margin
        } else {
            self.playhead - length + margin
        });
    }

    /// Zooms by a factor about an anchor frame, and says what is now on screen.
    ///
    /// The anchor keeps its fraction of the strip across the change, so the frame under the
    /// pointer — or under the playhead, for the keys — does not move while everything around
    /// it spreads out or closes in. Re-centring on the playhead instead is one line shorter
    /// and throws away the thing a wheel gesture is for: aiming at a spot and getting closer
    /// to it.
    ///
    /// Reported as a span rather than as a multiplier, because what is on the strip is a
    /// fact about the strip and "4x" is a fact about the arithmetic behind it.
    pub fn zoom_by(&mut self, factor: f64, anchor: Option<i64>) {
        if !self.has_media() {
            return;
        }

        let before = self.timeline_zoom;
        let frame = anchor.unwrap_or(self.playhead).clamp(0, self.last_frame());

        // Where the anchor sits across the strip now, so it can be put back there after.
        let length = self.visible_length();
        let fraction = if length <= 0 {
            0.5
        } else {
            ((frame - self.visible_start()) as f64 / length as f64).clamp(0.0, 1.0)
        };

        self.set_timeline_zoom(self.timeline_zoom * factor);

        if (self.timeline_zoom - before).abs() < 0.0001 {
            self.set_status(if self.timeline_zoom <= 1.0 {
                "Already showing the whole timeline"
            } else {
                "Zoomed in as far as it goes"
            });
            return;
        }

        self.set_visible_start(frame - (fraction * self.visible_length() as f64) as i64);
        self.report_window();
    }

    /// Puts the whole timeline back on the strip.
    pub fn zoom_to_fit(&mut self) {
        if self.has_media() {
            self.set_timeline_zoom(1.0);
            self.set_visible_start(0);
            self.set_status("Showing the whole timeline");
        }
    }

    /// Scrolls the strip to begin at a frame, which is what the scrollbar writes to.
    ///
    /// The thumb is the one way of moving the window that leaves the playhead — and so the
    /// timecode — exactly where it was, and without the status line nothing in the window
    /// would name the new span.
    pub fn scroll_to(&mut self, start: i64) {
        if !self.has_media() || !self.is_zoomed() {
            return;
        }

        let before = self.visible_start();
        self.set_visible_start(start);

        if self.visible_start() != before {
            self.report_window();
        }
    }

    /// Says which span of the timeline the strip is showing.
    fn report_window(&mut self) {
        let status = if self.is_zoomed() {
            let start = self.visible_start();
            format!(
                "Showing {} to {} of {}",
                self.format(start),
                self.format(start + self.visible_length()),
                self.format(self.duration_frames())
            )
        } else {
            "Showing the whole timeline".to_owned()
        };

        self.set_status(status);
    }

    /// Puts the strip back to showing everything, for a document that is not the one it was.
    ///
    /// Zoom is a property of the view rather than of the document, so it is not undone and
    /// not saved — but a window into an hour of footage means nothing once the footage is a
    /// different hour.
    pub(super) fn reset_timeline_window(&mut self) {
        self.timeline_zoom = 1.0;
        self.visible_start = 0;
        self.note(Changes::WINDOW);
    }

    // ---- selecting, moving and trimming an overlay -------------------------------------

    /// The overlay picked out on the strip, as an index into the project's list.
    ///
    /// An index rather than the clip itself, because the clip is a value: every edit
    /// rebuilds the list, so anything holding a copy would be pointing at a state of the
    /// document that no longer exists. The index is only meaningful against the current
    /// project, which is why every edit drops it — bar the drag that is doing the editing,
    /// which knows its own clip stayed where it was in the list.
    pub fn selected_overlay(&self) -> Option<usize> {
        self.selected_overlay
    }

    pub(super) fn set_selected_overlay(&mut self, index: Option<usize>) {
        if self.selected_overlay == index {
            return;
        }

        self.selected_overlay = index;
        self.note(Changes::SELECTION);

        // One selection at a time. Two things lit up at once and a delete key that has to
        // guess between them is worse than either.
        if index.is_some() {
            self.set_selected_segment(None);
        }
    }

    /// The base segment picked out on the strip, as an index into the track.
    pub fn selected_segment(&self) -> Option<usize> {
        self.selected_segment
    }

    pub(super) fn set_selected_segment(&mut self, index: Option<usize>) {
        if self.selected_segment == index {
            return;
        }

        self.selected_segment = index;
        self.note(Changes::SELECTION);

        if index.is_some() {
            self.set_selected_overlay(None);
        }
    }

    /// The selected clip, or `None` when nothing is selected.
    pub fn selected_overlay_clip(&self) -> Option<OverlayClip> {
        self.selected_overlay
            .and_then(|index| self.project().overlays.get(index).copied())
    }

    pub fn clear_overlay_selection(&mut self) {
        self.set_selected_overlay(None);
    }

    /// Selects an overlay and begins dragging it. True when a drag started.
    ///
    /// Selecting and dragging are one call because they are one gesture: a click that
    /// selects is a drag that went nowhere.
    ///
    /// `index` comes from the strip's hit test rather than being looked up from `frame`,
    /// because the two disagree at an edge: ranges are half-open, so the last pixel column
    /// of a clip belongs to a frame the clip does not contain — and that column is exactly
    /// where the out-point is grabbed.
    ///
    /// The grab point is remembered as an offset into the clip, so the clip moves with the
    /// pointer instead of snapping its start under it — grabbing the middle of an overlay
    /// and having it jump half its length left is the classic way this gesture is got wrong.
    pub fn begin_overlay_drag(&mut self, index: usize, frame: i64, grip: OverlayGrip) -> bool {
        // Not while a crop or overlay is being placed: the pending rectangle owns the
        // document's next edit, and the strip's job then is scrubbing to see it in context.
        if self.is_placing() {
            return false;
        }
        let Some(clip) = self.project().overlays.get(index).copied() else {
            return false;
        };

        self.set_shuttle_rate(0);

        self.set_selected_overlay(Some(index));
        self.dragging_overlay = true;
        self.grip = grip;
        self.drag_generation += 1;

        // Measured against whichever part is being pulled, so all three gestures are the
        // same arithmetic: the thing you grabbed ends up under the pointer.
        let grabbed = if grip == OverlayGrip::End {
            clip.range.end
        } else {
            clip.range.start
        };
        self.grab_offset = frame - grabbed;

        let described = self.describe_overlay(&clip);
        self.set_status(format!(
            "{described} · drag to move it, drag an end to trim it"
        ));
        true
    }

    /// Moves or trims the overlay being dragged, so the grabbed part follows the pointer.
    ///
    /// Every move is a real edit, coalesced onto one undo step by the gesture id: the strip
    /// draws from the document, and a drag that only previewed itself would need a second
    /// source of truth for where the clip is.
    pub fn drag_overlay_to(&mut self, frame: i64) {
        let Some(index) = self.selected_overlay.filter(|_| self.dragging_overlay) else {
            return;
        };
        if index >= self.project().overlays.len() {
            return;
        }

        let target = frame - self.grab_offset;
        let gesture = format!("overlay-drag-{}", self.drag_generation);

        match self.grip {
            OverlayGrip::Start => self.apply(
                "Trim overlay",
                |p| timeline_edits::trim_overlay_start(p, index, target),
                Some(&gesture),
            ),
            OverlayGrip::End => self.apply(
                "Trim overlay",
                |p| timeline_edits::trim_overlay_end(p, index, target),
                Some(&gesture),
            ),
            OverlayGrip::Body => self.apply(
                "Move overlay",
                |p| timeline_edits::set_overlay_start(p, index, target),
                Some(&gesture),
            ),
        }

        if let Some(clip) = self.project().overlays.get(index).copied() {
            let described = self.describe_overlay(&clip);
            self.set_status(described);
        }
    }

    /// Ends the drag, so the next edit starts a fresh undo step.
    pub fn end_overlay_drag(&mut self) {
        if self.dragging_overlay {
            self.dragging_overlay = false;
            self.document.end_gesture();
        }
    }

    // ---- selecting, reordering and removing a base segment -----------------------------

    /// Picks out one piece of the base track.
    pub fn select_segment(&mut self, index: usize) {
        if self.is_placing() || index >= self.project().base.len() {
            return;
        }

        self.set_selected_segment(Some(index));

        let described = self.describe_segment(index);
        self.set_status(format!(
            "{described} · drag it to move it in the running order"
        ));
    }

    pub fn clear_segment_selection(&mut self) {
        self.set_selected_segment(None);
    }

    /// Begins reordering the selected segment.
    ///
    /// Called once the pointer has actually travelled, not on the press: selecting a segment
    /// must survive a shaky hand without rearranging the film.
    pub fn begin_segment_reorder(&mut self) -> bool {
        if self.is_placing() || self.selected_segment.is_none() || self.project().base.len() < 2 {
            return false;
        }

        self.set_shuttle_rate(0);
        self.dragging_segment = true;
        self.drag_generation += 1;
        true
    }

    /// Walks the dragged segment towards the pointer, a place at a time.
    ///
    /// It moves only once the pointer is past the *middle* of the neighbour it is invading.
    /// Swapping as soon as the pointer entered the neighbour would make two segments of
    /// different lengths trade places back and forth under a pointer that had stopped
    /// moving: the swap puts the other one under the pointer, which asks for the swap again.
    ///
    /// A loop rather than a single step, because the pointer can arrive several places away
    /// — a fast drag delivers few moves, and a scripted one delivers exactly as many as it
    /// was told to.
    pub fn drag_segment_to(&mut self, frame: i64) {
        let Some(mut index) = self.selected_segment.filter(|_| self.dragging_segment) else {
            return;
        };

        let middle = |segment: &BaseSegment| segment.timeline_start + (segment.length_frames / 2);
        let gesture = format!("segment-drag-{}", self.drag_generation);

        loop {
            let track = self.project().base.clone();
            if index >= track.len() {
                return;
            }

            let destination = if index + 1 < track.len() && frame >= middle(&track[index + 1]) {
                index + 1
            } else if index > 0 && frame < middle(&track[index - 1]) {
                index - 1
            } else {
                break;
            };

            let from = index;
            self.apply(
                "Move segment",
                |p| timeline_edits::move_segment(p, from, destination),
                Some(&gesture),
            );

            // The document is what says where the segment is now, and the selection has to
            // follow it or the next step would move somebody else.
            index = destination;
            self.set_selected_segment(Some(index));
        }

        let described = self.describe_segment(index);
        self.set_status(described);
    }

    pub fn end_segment_drag(&mut self) {
        if self.dragging_segment {
            self.dragging_segment = false;
            self.document.end_gesture();
        }
    }

    /// Removes whatever is picked out: a segment ripples away, an overlay comes off the top.
    ///
    /// With nothing selected this falls back to the overlay under the playhead, which is
    /// what the delete key did before there was anything to select. It deliberately does not
    /// fall back to the *segment* under the playhead: there is always one of those, so the
    /// key would never be a no-op, and an unaimed press would ripple away whatever the
    /// playhead happened to be parked on.
    pub(super) fn delete_selection(&mut self) {
        let Some(segment) = self
            .selected_segment
            .filter(|&s| s < self.project().base.len())
        else {
            self.remove_overlay();
            return;
        };

        let name = self.describe_segment(segment);
        self.apply(
            "Remove segment",
            |p| timeline_edits::remove_segment(p, segment),
            None,
        );

        // The playhead follows the cut, as it does after a ripple delete — it is where the
        // join now is, and where the next question is.
        self.set_playhead(self.playhead.min(self.last_frame()));
        self.set_status(format!("Removed {name} — Ctrl+Z to undo"));
    }

    fn describe_segment(&self, index: usize) -> String {
        let project = self.project();
        let segment = project.base[index];

        let name = project
            .find_source(segment.source_id)
            .map_or_else(|| "segment".to_owned(), |source| file_name(&source.path));

        let span = segment.timeline();

        format!(
            "{name} · {} to {} · segment {} of {}",
            self.format(span.start),
            self.format(span.end),
            index + 1,
            project.base.len()
        )
    }

    pub(super) fn index_of_overlay_at(&self, frame: i64) -> Option<usize> {
        self.project()
            .overlays
            .iter()
            .position(|clip| clip.range.contains(frame))
    }

    fn describe_overlay(&self, clip: &OverlayClip) -> String {
        let name = self
            .project()
            .find_source(clip.source_id)
            .map_or_else(|| "overlay".to_owned(), |source| file_name(&source.path));

        // The length as well as the two ends, because during a trim it is the number that is
        // actually being chosen — the edge position is only how it is being said.
        format!(
            "{name} · {} to {} · {} long",
            self.format(clip.range.start),
            self.format(clip.range.end),
            self.format(clip.range.length())
        )
    }

    /// Removes the selected overlay, or the one under the playhead.
    ///
    /// The selection wins: having pointed at a clip, the user has already said which one
    /// they mean, and the playhead is very often somewhere else entirely by then.
    pub(super) fn remove_overlay(&mut self) {
        let chosen = self
            .selected_overlay
            .or_else(|| self.index_of_overlay_at(self.playhead));

        let Some((index, clip)) =
            chosen.and_then(|i| self.project().overlays.get(i).map(|clip| (i, *clip)))
        else {
            self.set_status("No overlay selected or under the playhead.");
            return;
        };

        let name = self.describe_overlay(&clip);

        self.apply(
            "Remove overlay",
            |p| timeline_edits::remove_overlay(p, index),
            None,
        );
        self.set_status(format!("Removed {name} — Ctrl+Z to undo"));
    }

    pub(super) fn toggle_overlay_mute(&mut self) {
        let Some(index) = self.index_of_overlay_at(self.playhead) else {
            self.set_status("No overlay under the playhead.");
            return;
        };

        let label = if self.project().overlays[index].muted {
            "Unmute overlay"
        } else {
            "Mute overlay"
        };

        self.apply(
            label,
            |p| timeline_edits::toggle_overlay_mute(p, index),
            None,
        );
    }

    // ---- edits on the marked range -----------------------------------------------------

    /// Moves the out point onto the next keyframe, so a cut-only edit can be stream-copied.
    ///
    /// **The out point, and only the out point.** A ripple delete of `[in, out)` leaves one
    /// segment starting at source frame 0 and one starting at `out`; frame 0 is always a
    /// keyframe, so `out` is the single boundary the lossless check can fail on. Snapping
    /// the in point too would look symmetrical and change nothing.
    ///
    /// It searches forward in *timeline* frames rather than converting the mark into source
    /// space and back. The inverse mapping is the part that would have to know about rate
    /// conversion and segment boundaries, and getting it subtly wrong would put the cut one
    /// frame from the keyframe — which reads as the feature simply not working. A GOP is a
    /// few hundred frames, so the scan is bounded and cheap, and it asks the same question
    /// the export will.
    ///
    /// Forward rather than to the nearest, because a cut that snaps backwards keeps footage
    /// the user asked to remove. Losing a few frames they meant to keep is recoverable by
    /// looking; silently keeping a few they meant to cut is not.
    pub(super) fn snap_marks_to_keyframes(&mut self) {
        let Some(range) = self.selected_range() else {
            self.set_status("Mark a range with I and O first.");
            return;
        };

        let Some(snapped) = self.keyframe_at_or_after(range.end) else {
            self.set_status("No keyframe after the out point — the export will re-encode.");
            return;
        };

        if snapped == range.end {
            self.set_status("The out point is already on a keyframe.");
            return;
        }

        let moved = snapped - range.end;
        self.set_marks(Some(range.start), Some(snapped));

        self.set_status(format!(
            "Out point moved {moved} frame{} to a keyframe — {} to {}",
            if moved == 1 { "" } else { "s" },
            self.format(range.start),
            self.format(snapped)
        ));
    }

    /// The first timeline frame at or after `from` whose source frame is a keyframe.
    fn keyframe_at_or_after(&self, from: i64) -> Option<i64> {
        if !self.has_media() {
            return None;
        }

        let mut resolver = TimelineResolver::new(self.project().clone());

        (from.max(0)..self.duration_frames()).find(|&frame| {
            resolver.resolve(frame).is_some_and(|resolution| {
                self.lookups
                    .index(resolution.source_id)
                    .is_some_and(|index| index.is_key_frame(resolution.source_frame))
            })
        })
    }

    pub(super) fn ripple_delete(&mut self) {
        let Some(range) = self.selected_range() else {
            self.set_status("Mark a range with I and O first.");
            return;
        };

        self.set_shuttle_rate(0);
        let label = format!("Ripple delete {}", self.format(range.length()));

        self.apply(&label, |p| timeline_edits::ripple_delete(p, range), None);

        // The playhead follows the cut point, which is where the user's attention is and
        // where they will most likely mark the next cut.
        self.playhead = range.start.clamp(0, self.last_frame());
        self.set_marks(None, None);

        self.note(Changes::PLAYHEAD);
        self.follow_playhead();
        self.render_current_frame();

        // Said here rather than discovered mid-export. Whether the video can be copied is
        // decided by where the cuts landed, and this is the moment the user can still move
        // one: Shift+K walks the out point to the next keyframe. Learning it from a progress
        // bar two minutes into a re-encode is learning it too late to do anything about.
        let hint = self.export_speed_hint();
        self.set_status(format!("{label} — {hint} — Ctrl+Z to undo"));
    }

    /// Whether the edit as it stands can be exported by copying the video, in a few words.
    fn export_speed_hint(&self) -> &'static str {
        if !self.has_media() {
            return "";
        }

        let project = self.project();

        // The hint is a courtesy; nothing about a cut depends on it, so a source with no
        // index yet says nothing rather than failing the cut.
        if project
            .sources
            .iter()
            .any(|source| self.lookups.index(source.id).is_none())
        {
            return "";
        }

        let blocker = planner::find_lossless_blocker(
            project,
            &render_plan::build(project),
            &ExportSettings::new("out.mp4"),
            &|id| self.lookups.require_index(id),
        );

        match blocker {
            LosslessBlocker::None => "exports by copying",
            LosslessBlocker::CutsMissKeyframes => "will re-encode (Shift+K snaps to a keyframe)",
            _ => "will re-encode",
        }
    }

    pub(super) fn clear_crop_at_playhead(&mut self) {
        let at = self.playhead;

        match self
            .project()
            .crops
            .iter()
            .find(|crop| crop.range.contains(at))
            .map(|c| c.range)
        {
            Some(range) => {
                self.apply("Clear crop", |p| timeline_edits::clear_crop(p, range), None);
            }
            None => self.set_status("No crop under the playhead."),
        }
    }
}
