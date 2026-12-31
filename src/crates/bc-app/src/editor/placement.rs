//! Placing a crop or an overlay: the rectangle, the range it applies to, and the two
//! questions an overlay keeps apart — what it shows, and where it goes.

use std::sync::Arc;

use bc_core::edits::{OverlayContent, overlay_placement, timeline_edits};
use bc_core::input::EditorMode;
use bc_core::model::{Anchor, OverlayClip, Project, RectI, SourceMedia, rect_placement};
use bc_core::time::FrameRange;

use super::{Editor, file_name};

/// Pixels a single arrow press moves the pending rectangle.
pub(super) const NUDGE_STEP: i32 = 8;

impl Editor {
    pub(super) fn begin_crop(&mut self) {
        if !self.has_media() {
            self.set_status("Press Ctrl+O to open a video.");
            return;
        }

        // With nothing marked, the crop covers the whole video. Reframing an entire
        // recording is common enough that it should not first require marking it end to
        // end, and unlike a ripple delete there is nothing destructive about the default.
        let selection = self.selected_range();
        let range = selection.unwrap_or(FrameRange::new(0, self.duration_frames()));

        if range.is_empty() {
            self.set_status("Nothing to crop.");
            return;
        }

        self.set_shuttle_rate(0);
        self.set_pending_range(range);

        // Before the mode, which is what takes the existing crop off the preview: the
        // rectangle is measured against the frame the canvas is about to go back to.
        let output = self.project().output;
        let existing = self
            .project()
            .crops
            .iter()
            .find(|c| c.range.overlaps(range))
            .map(|c| c.rect);

        // The box starts at the output's own ratio, which is only a starting point — the
        // shape is the user's from the first drag of a corner.
        let initial = rect_placement::initial(
            output.width,
            output.height,
            output.width,
            output.height,
            0.6,
            Anchor::Centre,
        );

        self.set_mode(EditorMode::Crop);
        self.set_pending_rect(existing.filter(|rect| rect.w > 0).unwrap_or(initial));

        let whole = if selection.is_none() {
            "Cropping the whole video · "
        } else {
            ""
        };
        self.set_status(format!(
            "{whole}Drag the box, its sides or corners · hold Shift to keep the video's shape · \
             arrows move · Shift+↑/↓ resize · 1-5 snap · \
             Enter crops to it · O overlays it · Esc cancels"
        ));
    }

    /// Asks what to overlay, before asking where it goes.
    ///
    /// One keypress used to place a clip outright, taking its content from whichever file
    /// had been imported most recently and its length from however much of that file was
    /// left. Neither was ever stated, so the only way to find out what you were going to get
    /// was to press the key and look at what arrived. The card states both.
    pub(super) fn begin_overlay(&mut self) {
        if !self.has_media() {
            self.set_status("Press Ctrl+O to open a video.");
            return;
        }

        self.set_shuttle_rate(0);
        self.set_mode(EditorMode::OverlaySource);
        self.set_status(
            "Overlay what? · 1 the marked range · 2 the selected segment · \
             3 a video file · Esc cancels",
        );
    }

    // The three ways of saying what a new overlay shows. Each resolves to the same three
    // numbers — which source, from which of its frames, for how long — after which the kind
    // is forgotten.

    pub(super) fn choose_overlay_marked_range(&mut self) {
        let Some(range) = self.selected_range() else {
            self.set_status("Nothing marked — press I and O to mark a range first.");
            return;
        };

        let Some(content) = overlay_placement::from_timeline_range(self.project(), range) else {
            self.set_status("Nothing to overlay in the marked range.");
            return;
        };

        // Capped at the cut it starts in: one clip reads one contiguous run of one source.
        let clipped = if content.length_frames < range.length() {
            format!(
                " (the marked range crosses a cut — taking its first {} frames)",
                content.length_frames
            )
        } else {
            String::new()
        };

        self.enter_overlay_placement(content, &format!("the marked range{clipped}"), None);
    }

    pub(super) fn choose_overlay_segment(&mut self) {
        let Some(index) = self.selected_segment() else {
            self.set_status("No segment selected — click one on the track first.");
            return;
        };

        let Some(content) = overlay_placement::from_segment(self.project(), index) else {
            self.set_status("Nothing to overlay in that segment.");
            return;
        };

        self.enter_overlay_placement(content, &format!("segment {}", index + 1), None);
    }

    /// Overlays an already-imported file, whole.
    pub fn choose_overlay_file(&mut self, source_id: i32) {
        let Some(content) = overlay_placement::from_whole_source(self.project(), source_id) else {
            self.set_status("That file has no frames to overlay.");
            return;
        };

        let name = file_name(&self.project().require_source(source_id).path);
        self.enter_overlay_placement(content, &name, None);
    }

    /// Takes a chosen clip into placement, where the playhead decides where it goes.
    ///
    /// `region` is a rectangle of the source's own picture, set only when the clip came from
    /// a region drawn in crop mode. It is part of the content — what the clip shows — and so
    /// is settled here, before the first question about where it goes.
    fn enter_overlay_placement(
        &mut self,
        content: OverlayContent,
        what: &str,
        region: Option<RectI>,
    ) {
        // Nothing here needs the source, but everything downstream assumes it resolves.
        self.project().require_source(content.source_id);

        self.set_shuttle_rate(0);
        self.pending_content = Some(content);
        self.pending_src = region;

        // Not through `update_pending_range`, which is guarded on the mode this is about to
        // enter.
        let range = overlay_placement::range_at(self.project(), content, self.playhead);
        self.set_pending_range(range);

        if range.is_empty() {
            self.pending_content = None;
            self.pending_src = None;
            self.set_mode(EditorMode::Normal);
            self.set_status(
                "No room for it here — there is already an overlay across this stretch.",
            );
            return;
        }

        // Before the rectangle, whose setter renders: the preview only composites the
        // pending clip in this mode, so setting it afterwards would leave the first frame of
        // the placement showing no overlay at all — and nothing else would redraw until the
        // user moved something.
        self.set_mode(EditorMode::Overlay);

        // Locked to the ratio of the picture going in — the cut-out region if there is one,
        // the whole source otherwise — so what lands is never stretched.
        let (aspect_w, aspect_h) = self.pending_aspect(false);
        let (canvas_w, canvas_h) = self.canvas_size();

        let initial = rect_placement::initial(
            canvas_w,
            canvas_h,
            aspect_w,
            aspect_h,
            0.3,
            Anchor::BottomRight,
        );
        self.set_pending_rect(initial);

        let snapped = rect_placement::snap(
            initial,
            canvas_w,
            canvas_h,
            Anchor::BottomRight,
            canvas_w / 50,
        );
        self.set_pending_rect(snapped);

        self.set_status(format!(
            "Placing {what} · move the playhead to aim it · A syncs it by sound · \
             arrows move the box · C crops what it shows · Enter places · Esc cancels"
        ));
    }

    /// Works out where the pending clip would land, from the playhead it follows.
    ///
    /// Called when the playhead is written, so that moving it by any means — a key, the
    /// ruler, an audio sync — carries the clip with it, and when the document changes,
    /// because an undo can shorten the timeline out from under a clip that is still being
    /// positioned.
    ///
    /// While the content is being cropped the range is *held* rather than recomputed. The
    /// playhead there is running through the clip's own picture to find a frame worth
    /// drawing on, so reading a position off it would move a clip nobody is looking at —
    /// the two questions this feature keeps apart, asked in one breath. It is still clamped,
    /// because an undo reaches every mode and can shorten the timeline under it.
    pub(super) fn update_pending_range(&mut self) {
        let Some(content) = self.pending_content else {
            return;
        };

        match self.mode {
            EditorMode::OverlayCrop => {
                self.set_pending_range(self.pending_range.clamp_to(self.duration_frames()));
            }
            EditorMode::Overlay => {
                let range = overlay_placement::range_at(self.project(), content, self.playhead);
                self.set_pending_range(range);
            }
            _ => {}
        }
    }

    /// The clip a pending overlay would become if it were committed now.
    fn pending_clip(&self) -> OverlayClip {
        OverlayClip {
            src: self.pending_src,
            ..OverlayClip::new(
                self.pending_range,
                self.pending_overlay_source_id(),
                self.pending_overlay_source_start(),
                self.pending_rect,
            )
        }
    }

    pub(super) fn commit_placement(&mut self) {
        match self.mode {
            // The one placement that commits nothing. A region is part of what the clip
            // shows, and the clip is not in the document yet — so this answers half a
            // question and hands the other half back, exactly as O in crop mode does on the
            // way in.
            EditorMode::OverlayCrop => {
                let media = self
                    .project()
                    .require_source(self.pending_overlay_source_id())
                    .clone();
                let region = self.to_source_pixels(self.pending_rect, &media);
                self.return_to_placement(region);
                return;
            }

            EditorMode::Crop => {
                let (range, rect) = (self.pending_range, self.pending_rect);
                let label = format!("Crop {}x{}", rect.w, rect.h);
                self.apply(&label, |p| timeline_edits::set_crop(p, range, rect), None);

                // The crop is the range the marks named, so they have been spent. An overlay
                // never reads them, and dropping marks it did not use would lose work the
                // user is still holding.
                self.set_marks(None, None);
            }

            // Marks are not spent. A crop *is* the range they named, but an overlay borrowed
            // them to say what to show and left where they are alone — and dropping them
            // would lose a range the user may still be about to cut.
            EditorMode::Overlay => {
                let clip = self.pending_clip();
                let label = if clip.src.is_none() {
                    "Place overlay"
                } else {
                    "Overlay a region"
                };
                self.apply(label, |p| timeline_edits::add_overlay(p, clip), None);
            }

            _ => return,
        }

        self.pending_content = None;
        self.pending_src = None;
        self.set_mode(EditorMode::Normal);
        self.render_current_frame();
    }

    /// Answers the drawn region's other question: lay it back over the video rather than
    /// crop the video down to it.
    ///
    /// The same rectangle serves both, which is the point — cutting a shape out of the
    /// picture and deciding what to do with it are one gesture, and the choice is a keypress
    /// at the end of it rather than a mode picked before there is anything to choose about.
    ///
    /// It hands over to overlay placement rather than committing: the region is now the
    /// clip's *content*, and where it lands is the box that follows. The region is converted
    /// to the source's own pixels on the way through. It names a piece of a recording, and a
    /// piece of a recording does not move when a later crop changes what the frame is.
    pub(super) fn overlay_pending_region(&mut self) {
        if self.mode != EditorMode::Crop {
            return;
        }

        let range = self.pending_range;
        let Some(content) = overlay_placement::from_timeline_range(self.project(), range) else {
            self.set_status("Nothing to overlay across that stretch.");
            return;
        };

        let source = self.project().require_source(content.source_id).clone();
        let region = self.to_source_pixels(self.pending_rect, &source);

        let clipped = if content.length_frames < range.length() {
            format!(
                " (the stretch crosses a cut — taking its first {} frames)",
                content.length_frames
            )
        } else {
            String::new()
        };

        let what = format!("a {}x{} region{clipped}", region.w, region.h);
        self.enter_overlay_placement(content, &what, Some(region));
    }

    /// Maps a rectangle from the frame the user drew on to the source's own grid.
    ///
    /// The two are the same size for the video a project was opened from, and are not for
    /// anything imported or appended at another resolution. Rounded to even and held inside
    /// the picture, because this is the rectangle that reaches ffmpeg's crop filter.
    fn to_source_pixels(&self, rect: RectI, source: &SourceMedia) -> RectI {
        let (canvas_w, canvas_h) = self.canvas_size();
        if canvas_w <= 0 || canvas_h <= 0 {
            return rect;
        }

        let scale_x = f64::from(source.width) / f64::from(canvas_w);
        let scale_y = f64::from(source.height) / f64::from(canvas_h);
        let scaled = |value: i32, scale: f64| (f64::from(value) * scale).round_ties_even() as i32;

        let w = (scaled(rect.w, scale_x).min(source.width) & !1).max(2);
        let h = (scaled(rect.h, scale_y).min(source.height) & !1).max(2);

        let x = (scaled(rect.x, scale_x) & !1).clamp(0, (source.width - w).max(0));
        let y = (scaled(rect.y, scale_y) & !1).clamp(0, (source.height - h).max(0));

        RectI::new(x, y, w, h)
    }

    /// Asks which part of its own picture the pending clip shows.
    ///
    /// The card settles what a clip shows and for how long. This reopens the first half of
    /// that and only the first half: the length does not move, the position does not move,
    /// and the question is which rectangle of the footage goes in. Content chosen off the
    /// card arrives whole, so without this a square cannot be cut out of a 4:3 recording and
    /// laid over the video.
    ///
    /// The playhead is pulled inside the pending range because that range is what the
    /// preview shows the content across, and a clip clamped against the end of the timeline
    /// can start behind the playhead and end before it. Nothing is lost by moving it: the
    /// clip does not follow the playhead in this mode.
    pub(super) fn begin_overlay_crop(&mut self) {
        if self.mode != EditorMode::Overlay || self.pending_range.is_empty() {
            return;
        }
        let Some(source) = self
            .project()
            .find_source(self.pending_overlay_source_id())
            .cloned()
        else {
            return;
        };

        self.set_shuttle_rate(0);
        self.pending_dest = self.pending_rect;
        self.content_preview = None;

        let range = self.pending_range;
        self.set_playhead(self.playhead.clamp(range.start, range.end - 1));

        // Before the rectangle, whose setter renders: the canvas is the source's own frame
        // from this line onwards, and a box measured against the old one would be drawn in a
        // space that has already gone.
        self.set_mode(EditorMode::OverlayCrop);

        // An existing region is what the box starts as — re-cropping is adjusting the one
        // that is there, not drawing over the top of it from scratch.
        let (w, h) = (source.width, source.height);
        let initial = rect_placement::initial(w, h, w, h, 0.6, Anchor::Centre);
        self.set_pending_rect(self.pending_src.unwrap_or(initial));

        self.set_status(format!(
            "Cropping what the clip shows, out of {w}x{h} · \
             drag the box, its sides or corners · hold Shift to keep the picture's shape · \
             Enter takes it · Esc goes back to placing"
        ));
    }

    /// Hands a chosen region back to the clip that is being positioned.
    ///
    /// The destination box is reshaped rather than replaced. Its ratio has to change — a
    /// region is laid over the video at its own shape or not at all — but its width and its
    /// corner are an aim the user may already have taken, and throwing that away to drop the
    /// box back in the bottom right would undo work to report success.
    fn return_to_placement(&mut self, region: RectI) {
        self.pending_src = Some(region);
        self.set_mode(EditorMode::Overlay);

        let (canvas_w, canvas_h) = self.canvas_size();
        let (w, h) =
            rect_placement::fit_aspect(self.pending_dest.w, region.w, region.h, canvas_w, canvas_h);

        let reshaped = RectI {
            w,
            h,
            ..self.pending_dest
        };
        self.set_pending_rect(rect_placement::clamp(reshaped, canvas_w, canvas_h));

        self.set_status(format!(
            "Showing a {}x{} region · move the playhead to aim it · \
             arrows move the box · C crops it again · Enter places · Esc cancels",
            region.w, region.h
        ));
    }

    /// Backs out of an overlay, from any of its halves.
    ///
    /// Escape backs out of the thing being drawn, which is not always the whole placement.
    /// Cropping the content was entered from placement and so returns to it, the same way
    /// crop mode was entered from Normal and returns there. Tearing the clip down instead
    /// would spend a choice the user never took back.
    pub(super) fn cancel_placement(&mut self) {
        match self.mode {
            EditorMode::Normal => {}

            EditorMode::OverlayCrop => {
                self.set_mode(EditorMode::Overlay);
                self.set_pending_rect(self.pending_dest);
                self.set_status("Kept the clip as it was");
            }

            // The source card too, which is the one mode with no rectangle in play.
            _ => {
                self.pending_content = None;
                self.pending_src = None;
                self.set_mode(EditorMode::Normal);
                self.set_status("Cancelled");
                self.render_current_frame();
            }
        }
    }

    /// Whether the pending box's shape is the user's, rather than locked to a picture.
    pub fn can_reshape(&self) -> bool {
        matches!(self.mode, EditorMode::Crop | EditorMode::OverlayCrop)
    }

    /// Positions the pending rectangle from a pointer drag, in canvas pixels.
    pub fn place_pending_rect(&mut self, rect: RectI) {
        if self.is_placing() {
            let (w, h) = self.canvas_size();
            self.set_pending_rect(rect_placement::clamp(rect, w, h));
        }
    }

    /// Builds the pending rectangle from a freehand drag.
    pub fn drag_pending_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, snap_to_video: bool) {
        if self.is_placing() {
            let (aspect_w, aspect_h) = self.pending_aspect(snap_to_video);
            let (w, h) = self.canvas_size();
            self.set_pending_rect(rect_placement::from_drag(
                x0, y0, x1, y1, aspect_w, aspect_h, w, h,
            ));
        }
    }

    /// Resizes the pending rectangle from a dragged corner handle.
    pub fn resize_pending_rect(
        &mut self,
        anchor_x: i32,
        anchor_y: i32,
        x: i32,
        y: i32,
        snap_to_video: bool,
    ) {
        if self.is_placing() {
            let (aspect_w, aspect_h) = self.pending_aspect(snap_to_video);
            let (w, h) = self.canvas_size();
            self.set_pending_rect(rect_placement::from_corner(
                anchor_x, anchor_y, x, y, aspect_w, aspect_h, w, h,
            ));
        }
    }

    /// The ratio the pending rectangle is held to, or a non-positive pair for none.
    ///
    /// A crop is free: which region is worth keeping is the user's judgement, and a
    /// whole-timeline crop is delivered at its own size rather than squeezed back into the
    /// output's. An overlay's box is locked to the picture going into it — the cut-out
    /// region if there is one, the whole source otherwise — so that picture is never
    /// stretched.
    ///
    /// `snap_to_video` is Shift held during the drag, which lends the free crop the video's
    /// own ratio for as long as it is down. It is a parameter rather than a keyboard read so
    /// a scripted run can hold it; and it is asked per pointer move rather than remembered
    /// from the press, because a user presses Shift partway through a drag as readily as
    /// before it. It changes nothing for an overlay, whose box is already held to a ratio it
    /// must not leave.
    ///
    /// Cropping an overlay's content is the crop's deal, not the overlay's: free-shaped, and
    /// Shift lends it the ratio of the picture it is being cut out of, which here is the
    /// source's rather than the output's.
    fn pending_aspect(&self, snap_to_video: bool) -> (i32, i32) {
        let project = self.project();
        let output = (project.output.width, project.output.height);
        let source = project.find_source(self.pending_overlay_source_id());

        match self.mode {
            EditorMode::Crop if snap_to_video => output,
            EditorMode::Crop => (0, 0),

            EditorMode::OverlayCrop => source
                .filter(|_| snap_to_video)
                .map_or((0, 0), |content| (content.width, content.height)),

            _ => match (self.pending_src, source) {
                (Some(src), _) => (src.w, src.h),
                (None, Some(source)) => (source.width, source.height),
                (None, None) => output,
            },
        }
    }

    pub(super) fn nudge(&mut self, dx: i32, dy: i32) {
        if self.is_placing() {
            let (w, h) = self.canvas_size();
            self.set_pending_rect(rect_placement::move_by(self.pending_rect, dx, dy, w, h));
        }
    }

    pub(super) fn resize(&mut self, factor: f64) {
        if self.is_placing() {
            let (w, h) = self.canvas_size();
            let lock_aspect = !self.can_reshape();
            self.set_pending_rect(rect_placement::resize(
                self.pending_rect,
                factor,
                w,
                h,
                lock_aspect,
            ));
        }
    }

    pub(super) fn snap_to(&mut self, anchor: Anchor) {
        if self.is_placing() {
            let (w, h) = self.canvas_size();
            let margin = if anchor == Anchor::Centre { 0 } else { w / 50 };
            self.set_pending_rect(rect_placement::snap(
                self.pending_rect,
                w,
                h,
                anchor,
                margin,
            ));
        }
    }

    // ---- what the preview is shown ---------------------------------------------------

    /// The project the preview renders, including any in-progress placement.
    ///
    /// The two placements want opposite things from the preview. A pending **overlay** is
    /// composited live, because the whole point of positioning it is seeing where its
    /// picture lands. A pending **crop** deliberately is not applied: while choosing the
    /// region you need to see the frame you are choosing from, not the zoomed result. The
    /// rectangle is drawn over the preview instead, and the zoom appears on commit.
    ///
    /// The crop *already* on the range comes off for the same reason, and it is the half
    /// that was missing: a second crop drawn over the zoomed result of the first would be
    /// measured against the frame the first one came out of, so the box would land somewhere
    /// other than where it was drawn.
    ///
    /// A project rather than a resolver, because the resolver is the one thing here that is
    /// *not* shareable across threads — its hint cache makes it stateful. The pump builds
    /// its own from this and keeps it until the reference changes.
    pub(super) fn preview_project(&mut self) -> Arc<Project> {
        match self.mode {
            EditorMode::Crop => timeline_edits::clear_crop(self.project(), self.pending_range),
            EditorMode::OverlayCrop => self.content_only_project(),
            EditorMode::Overlay => timeline_edits::add_overlay(self.project(), self.pending_clip()),
            _ => self.project().clone(),
        }
    }

    /// The pending clip's own picture, filling the frame — what a region is chosen out of.
    ///
    /// The third thing the preview does, and the odd one out: it shows something that is not
    /// the edit at all. A region names a piece of a recording, so the recording is what has
    /// to be on screen to choose it from — showing the clip at the size it will land at
    /// would ask the user to pick a rectangle out of a thumbnail, and showing the base
    /// underneath would ask them to pick it out of the wrong picture entirely.
    ///
    /// Only the output's *dimensions* move. The rate stays, so the base track's frame
    /// conversion is untouched, and the crops come off because a crop is checked against the
    /// output it was measured on. The clip covers the pending range rather than the whole
    /// timeline, so moving the playhead inside it runs through the content and the box can
    /// be drawn on whichever frame shows what the user is aiming at.
    ///
    /// Kept rather than rebuilt per render, because the pump reads the document by
    /// reference: a fresh one every frame would throw the read-ahead away every frame. Its
    /// inputs are the document, the pending range and the content, none of which the
    /// playhead moves — so it is dropped when the mode is entered and when the document
    /// changes, and otherwise stands.
    fn content_only_project(&mut self) -> Arc<Project> {
        if let Some(cached) = &self.content_preview {
            return cached.clone();
        }

        let project = self.project().clone();
        let Some(media) = project.find_source(self.pending_overlay_source_id()) else {
            return project;
        };

        let shown = OverlayClip::new(
            self.pending_range,
            media.id,
            self.pending_overlay_source_start(),
            RectI::new(0, 0, media.width, media.height),
        );

        let staged = Arc::new(Project {
            output: bc_core::model::OutputFormat {
                width: media.width,
                height: media.height,
                ..project.output
            },
            crops: Arc::from([]),
            overlays: Arc::from([shown]),
            ..(*project).clone()
        });

        self.content_preview = Some(staged.clone());
        staged
    }
}
