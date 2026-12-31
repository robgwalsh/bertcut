//! The timeline strip: segments, crop and overlay spans, the marked range, and the playhead.
//!
//! **No thumbnails.** The strip repaints on every playhead move, which during playback is
//! every frame; tiling decoded pictures across it made that repaint cost scale with the
//! width of the window. Segment fills and boundary seams already say where the cuts are,
//! which is what the strip is actually read for.
//!
//! **The waveform is cached geometry**, for the same reason. It is built once per pixel
//! column from the source's envelope, and rebuilt only when the document, the envelope, the
//! window or the width changes — never when the playhead moves.
//!
//! Three lanes, and which one a press lands in decides what it means. The ruler and the
//! waveform lane move the playhead and let go of a selection; the track selects a base
//! segment and nothing else; the green band along the bottom of the track is an overlay
//! clip, and takes the press before the segment under it. The strip owns that decision
//! because it is a question about pixels; the editor owns what happens next because the
//! answer is an edit.

use std::sync::Arc;

use bc_app::{Editor, OverlayGrip};
use bc_core::input::EditorMode;
use bc_core::model::{BaseSegment, Project};
use bc_core::time::FrameRange;
use bc_core::timeline::TimelineResolver;

use crate::geometry::{Color, Point, Rect};
use crate::scene::Scene;

const SEGMENT: Color = Color::hex(0x333B47);
const SEGMENT_ALTERNATE: Color = Color::hex(0x3C4552);
const SEGMENT_SELECTED: Color = Color::hex(0x505E70);
const SEGMENT_SELECTED_EDGE: Color = Color::hex(0xD6E1EF);
const RULER: Color = Color::hex(0x262B33);

/// Keyframe marks in the ruler: visible against it, and quieter than the playhead.
const KEYFRAME: Color = Color::hex(0x4C5A6B);
const SELECTION: Color = Color::hex_argb(0x554F_9CF5);
const CROP: Color = Color::hex_argb(0xAAF2_A14C);
const OVERLAY: Color = Color::hex_argb(0xAA6D_D48B);
const OVERLAY_SELECTED: Color = Color::hex(0x9AEBB2);
const OVERLAY_SELECTED_EDGE: Color = Color::hex(0xF2FFF6);
const OVERLAY_PENDING: Color = Color::hex_argb(0x446D_D48B);
const OVERLAY_PENDING_EDGE: Color = Color::hex_argb(0x999A_EBB2);
const GRIP: Color = Color::hex(0x225F3B);
const BACKGROUND: Color = Color::hex(0x1E2228);
const BOUNDARY: Color = Color::hex(0x111418);
const PLAYHEAD: Color = Color::hex(0xFF5C5C);
const MARK: Color = Color::hex(0x4F9CF5);
const WAVE: Color = Color::hex(0x6E86A8);
const WAVE_BACKGROUND: Color = Color::hex(0x242930);

/// How tall the strip is. It was 96px to give thumbnails somewhere to live, then 60 without
/// them; the waveform lane earns back some of that, being the only place in the window
/// where an audio sync can be seen to have landed.
pub const HEIGHT: f64 = 86.0;

/// Lane the waveform is drawn in, and the gap above it.
const WAVE_HEIGHT: f64 = 30.0;
const WAVE_GAP: f64 = 4.0;

/// Where the segment track starts, leaving a lane above it for the playhead's head.
///
/// That lane is the ruler, and it is the place a drag always scrubs. Tinted rather than left
/// as background for exactly that reason: a strip you can drag along has to look like one.
const TRACK_TOP: f64 = 16.0;

/// The longest visible window that still gets keyframe marks.
///
/// A screen recorder writes one every 250 frames or so, so 2000 frames is about eight marks
/// across the strip — enough to aim at. Much past this they merge into a bar, and the scan
/// that finds them stops being free.
const MAX_TICK_WINDOW_FRAMES: i64 = 2000;

/// The crop band along the top of the track.
const CROP_BAND_HEIGHT: f64 = 5.0;

/// The overlay band along the bottom of it, twice as tall as the crop's.
///
/// A crop is a thing to look at; an overlay is a thing to grab. Five pixels reads as a
/// marking, which is all the crop is, but it is not a target anyone can hit reliably with a
/// pointer — and a band you can drag has to look like one.
const OVERLAY_BAND_HEIGHT: f64 = 10.0;

/// How far outside the band a press still counts as landing on it.
const GRAB_TOLERANCE: f64 = 3.0;

/// How much of each end of a band trims rather than moves.
///
/// Capped at a third of the band, so a short clip always keeps a middle to take hold of. A
/// clip you can only trim and never move would be the worst of the two.
const EDGE_GRAB: f64 = 5.0;

/// So a very short overlay is still visible, and still catchable.
const MIN_BAND_WIDTH: f64 = 3.0;

/// How far the pointer must travel before holding a segment starts rearranging the track.
///
/// Without it every click on the base track would be a potential reorder, and picking a
/// segment out to look at it could not survive a hand that moves a pixel while pressing.
const DRAG_THRESHOLD: f64 = 4.0;

/// One notch of a wheel, as Windows reports it.
pub const WHEEL_NOTCH: i32 = 120;

/// What the pointer is doing between press and release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Drag {
    #[default]
    None,

    /// Scrubbing the playhead.
    Scrub,

    /// Moving or trimming the selected overlay.
    Overlay,

    /// Holding a base segment, which becomes a reorder once the pointer travels.
    Segment,
}

/// What a pointer resting on the strip would take hold of, which is all the cursor says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripHover {
    Nothing,

    /// A segment, or the body of an overlay: something to pick up.
    Grab,

    /// An end of an overlay, which trims.
    Trim,
}

/// What a cached shape was built from. The playhead is not in it, which is the point.
#[derive(Clone)]
struct CacheKey {
    project: Arc<Project>,
    width: f64,
    start: i64,
    length: i64,
}

impl CacheKey {
    fn of(editor: &Editor, width: f64) -> Self {
        Self {
            project: editor.project().clone(),
            width,
            start: editor.visible_start(),
            length: editor.visible_length(),
        }
    }

    fn matches(&self, other: &CacheKey) -> bool {
        Arc::ptr_eq(&self.project, &other.project)
            && self.width == other.width
            && self.start == other.start
            && self.length == other.length
    }
}

struct Cached<T> {
    key: CacheKey,
    shape: Option<Arc<[T]>>,
}

#[derive(Default)]
pub struct TimelineStrip {
    width: f64,
    height: f64,
    drag: Drag,
    press_x: f64,
    reordering: bool,
    waveform: Option<Cached<Point>>,
    ticks: Option<Cached<Rect>>,
}

impl TimelineStrip {
    pub fn new() -> Self {
        Self {
            height: HEIGHT,
            ..Self::default()
        }
    }

    /// The size layout gave it. Everything below is in its own coordinates, from its own
    /// top-left corner.
    pub fn set_size(&mut self, width: f64, height: f64) {
        self.width = width;
        self.height = height;
    }

    /// Drops the waveform, for an envelope that has just arrived. A document change needs
    /// no telling: the document is part of what the cache is keyed on.
    pub fn forget_waveform(&mut self) {
        self.waveform = None;
    }

    /// True while a press is being followed, which is when the window keeps the mouse.
    pub fn is_dragging(&self) -> bool {
        self.drag != Drag::None
    }

    // ---- painting ----------------------------------------------------------------------

    pub fn paint(&mut self, editor: &Editor, scene: &mut Scene) {
        let (width, height) = (self.width, self.height);
        scene.fill_rect(Rect::new(0.0, 0.0, width, height), BACKGROUND);

        if !editor.has_media() || editor.duration_frames() <= 0 {
            return;
        }

        let wave_top = height - 12.0 - WAVE_HEIGHT;

        // Both cached shapes first: building one is the only thing here that changes the strip.
        let ticks = self.keyframe_ticks(editor);
        let waveform = self.waveform(editor, wave_top);

        let x = |frame: i64| self.x_of(editor, frame);
        let project = editor.project().clone();

        let (track_top, track_height) = self.track();
        scene.fill_rect(Rect::new(0.0, 0.0, width, TRACK_TOP), RULER);

        // Where a cut can land without costing a re-encode. Only when the strip is zoomed
        // far enough that they are distinguishable — at zoom 1 an hour of footage has
        // thousands of them and the lane is a solid bar that says nothing.
        if let Some(ticks) = ticks {
            scene.fill_rects(ticks, KEYFRAME);
        }

        // Alternating segment fills make each ripple delete visible as a seam, which is the
        // fastest way to confirm a cut landed where it was meant to.
        let selected_segment = editor.selected_segment();

        for (i, segment) in project.base.iter().enumerate() {
            let band = self.segment_rect(editor, segment);

            if Some(i) == selected_segment {
                scene.fill_rect(band, SEGMENT_SELECTED);
                scene.stroke_rect(band, SEGMENT_SELECTED_EDGE, 1.0);
            } else {
                scene.fill_rect(
                    band,
                    if i % 2 == 0 {
                        SEGMENT
                    } else {
                        SEGMENT_ALTERNATE
                    },
                );
            }
        }

        // A hard seam on top of the fills, so a cut reads even where two adjacent segments
        // happen to land on the same alternating colour.
        for segment in project
            .base
            .iter()
            .filter(|segment| segment.timeline_start != 0)
        {
            let at = x(segment.timeline_start);
            scene.line(
                Point::new(at, track_top),
                Point::new(at, track_top + track_height),
                BOUNDARY,
                1.0,
            );
        }

        // Crop and overlay spans ride as thin bands so they read as modifiers of the base
        // track rather than as separate clips.
        for crop in project.crops.iter() {
            let (x0, x1) = (x(crop.range.start), x(crop.range.end));
            scene.fill_rect(
                Rect::new(x0, track_top, (x1 - x0).max(1.0), CROP_BAND_HEIGHT),
                CROP,
            );
        }

        // The selected one is filled brighter and outlined, so which clip a drag is about to
        // move is unambiguous even where two of them sit end to end.
        let selected = editor.selected_overlay();

        for (o, clip) in project.overlays.iter().enumerate() {
            let band = self.overlay_band_rect(editor, clip.range);

            if Some(o) != selected {
                scene.fill_rect(band, OVERLAY);
                continue;
            }

            scene.fill_rect(band, OVERLAY_SELECTED);
            scene.stroke_rect(band, OVERLAY_SELECTED_EDGE, 1.0);

            // Darker ends, where pulling trims instead of moving. A clip too narrow to show
            // them is also too narrow to trim by hand, and the drawing says so.
            let grip = edge_width(band);
            if grip < EDGE_GRAB {
                continue;
            }

            scene.fill_rect(Rect::new(band.x, band.y, grip, band.h), GRIP);
            scene.fill_rect(Rect::new(band.right() - grip, band.y, grip, band.h), GRIP);
        }

        // An overlay being positioned has no clip on the strip yet, and without marks it has
        // no marked range either — so the span Enter would commit is drawn in its own lane,
        // faint and outlined. Faint because it is a proposal; in the overlay lane and not
        // somewhere of its own because where it lands is the whole question. Painted over
        // the committed bands, since it truncates whatever it overlaps when it is placed.
        //
        // Drawn while its content is being cropped too: the clip is still being placed, and
        // a band that went dark while a different question was answered would read as having
        // lost it.
        if matches!(editor.mode(), EditorMode::Overlay | EditorMode::OverlayCrop) {
            let band = self.overlay_band_rect(editor, editor.pending_range());
            scene.fill_rect(band, OVERLAY_PENDING);
            scene.stroke_rect(band, OVERLAY_PENDING_EDGE, 1.0);
        }

        scene.fill_rect(
            Rect::new(0.0, wave_top, width, WAVE_HEIGHT),
            WAVE_BACKGROUND,
        );
        if let Some(waveform) = waveform {
            scene.fill_polygon(waveform, WAVE);
        }

        if let Some(selection) = editor.selected_range() {
            let (x0, x1) = (x(selection.start), x(selection.end));

            scene.fill_rect(
                Rect::new(x0, track_top, (x1 - x0).max(1.0), track_height),
                SELECTION,
            );
            scene.line(Point::new(x0, 0.0), Point::new(x0, height), MARK, 1.5);
            scene.line(Point::new(x1, 0.0), Point::new(x1, height), MARK, 1.5);
        }

        let playhead = x(editor.playhead());
        scene.line(
            Point::new(playhead, 0.0),
            Point::new(playhead, height),
            PLAYHEAD,
            2.0,
        );
        scene.fill_ellipse(Point::new(playhead, 6.0), 4.0, 4.0, PLAYHEAD);
    }

    /// The keyframes inside the visible window, as marks in the ruler lane.
    ///
    /// A cut that lands on one lets the whole export be stream-copied instead of re-encoded,
    /// which is the difference between file-copy speed and a full pass over the footage.
    /// `Shift+K` snaps to the next, and these are what make it possible to see where they
    /// are first.
    ///
    /// Cached on the same key as the waveform, so the repaint the playhead causes on every
    /// frame of playback rebuilds neither.
    fn keyframe_ticks(&mut self, editor: &Editor) -> Option<Arc<[Rect]>> {
        let key = CacheKey::of(editor, self.width);

        if let Some(cached) = self
            .ticks
            .as_ref()
            .filter(|cached| cached.key.matches(&key))
        {
            return cached.shape.clone();
        }

        let shape = self.build_keyframe_ticks(editor, key.start, key.length);
        self.ticks = Some(Cached {
            key,
            shape: shape.clone(),
        });
        shape
    }

    fn build_keyframe_ticks(
        &self,
        editor: &Editor,
        start: i64,
        length: i64,
    ) -> Option<Arc<[Rect]>> {
        // Roughly one every ten pixels at the widest. Past that they stop being marks and
        // become a fill, and the scan below stops being cheap.
        if length <= 0 || length > MAX_TICK_WINDOW_FRAMES {
            return None;
        }

        let mut resolver = TimelineResolver::new(editor.project().clone());
        let end = (start + length).min(editor.duration_frames());

        let ticks: Vec<Rect> = (start..end)
            .filter(|&frame| {
                resolver.resolve(frame).is_some_and(|resolution| {
                    editor
                        .index_of(resolution.source_id)
                        .is_key_frame(resolution.source_frame)
                })
            })
            .map(|frame| Rect::new(self.x_of(editor, frame), 0.0, 1.0, TRACK_TOP))
            .collect();

        (!ticks.is_empty()).then(|| ticks.into())
    }

    fn waveform(&mut self, editor: &Editor, top: f64) -> Option<Arc<[Point]>> {
        // Keyed on the visible window as well as the width, because zooming and scrolling
        // both change which source frame a column shows. At zoom 1 the window never moves,
        // so playback repaints without rebuilding — which is the rule this cache exists
        // for, and the one the thumbnails broke.
        let key = CacheKey::of(editor, self.width);

        if let Some(cached) = self
            .waveform
            .as_ref()
            .filter(|cached| cached.key.matches(&key))
        {
            return cached.shape.clone();
        }

        let shape = self.build_waveform(editor, top);
        self.waveform = Some(Cached {
            key,
            shape: shape.clone(),
        });
        shape
    }

    /// Builds the waveform for the *edited* timeline, one pixel column at a time.
    ///
    /// Each column is resolved through a `TimelineResolver` exactly as the preview
    /// compositor resolves a frame, so the waveform shows what will be heard rather than
    /// what is in the file: a ripple delete removes its audio from the picture too, and an
    /// appended clip contributes its own. Anything less would make the strip disagree with
    /// itself the first time something was cut.
    ///
    /// Normalised against the loudest column so a quiet recording is still legible, with a
    /// floor so that near-silence is not amplified into noise that looks like content.
    fn build_waveform(&self, editor: &Editor, top: f64) -> Option<Arc<[Point]>> {
        let duration = editor.duration_frames();
        let columns = self.width.floor() as usize;

        if !editor.has_media() || duration <= 0 || columns < 2 {
            return None;
        }

        let mut resolver = TimelineResolver::new(editor.project().clone());
        let mut lows = vec![0.0_f64; columns];
        let mut highs = vec![0.0_f64; columns];
        let mut loudest = 0.0_f64;
        let mut any = false;

        let (start, length) = (editor.visible_start(), editor.visible_length());

        for x in 0..columns {
            let frame = start + (x as f64 / columns as f64 * length as f64) as i64;
            if frame >= duration {
                continue;
            }
            let Some(resolution) = resolver.resolve(frame) else {
                continue;
            };
            let Some(peaks) = editor
                .peaks_for(resolution.source_id)
                .filter(|p| p.count() > 0)
            else {
                continue;
            };

            let index = editor.index_of(resolution.source_id);
            let source_frame = resolution
                .source_frame
                .clamp(0, index.frame_count() as i64 - 1);
            let bucket = peaks.bucket_of(index.seconds_of(source_frame));

            lows[x] = f64::from(peaks.min()[bucket]);
            highs[x] = f64::from(peaks.max()[bucket]);

            loudest = loudest.max(lows[x].abs()).max(highs[x].abs());
            any = true;
        }

        if !any {
            return None;
        }

        let scale = WAVE_HEIGHT / 2.0 / loudest.max(0.05);
        let centre = top + (WAVE_HEIGHT / 2.0);

        // Down the tops left to right, back along the bottoms — one closed figure, so this
        // is a single filled shape rather than a line per column.
        let tops = (0..columns).map(|x| Point::new(x as f64, centre - (highs[x] * scale)));
        let bottoms = (0..columns)
            .rev()
            .map(|x| Point::new(x as f64, centre - (lows[x] * scale)));

        Some(tops.chain(bottoms).collect())
    }

    // ---- geometry ----------------------------------------------------------------------
    //
    // Shared by the paint and the hit test, so what the user aims at is by construction
    // what was painted. Two copies of this arithmetic would be one band drawn and a
    // different one grabbed, and the drift would only show at some window widths.

    /// Top and height of the segment track.
    fn track(&self) -> (f64, f64) {
        let wave_top = self.height - 12.0 - WAVE_HEIGHT;
        (TRACK_TOP, (wave_top - WAVE_GAP - TRACK_TOP).max(12.0))
    }

    /// Where a timeline frame sits across the strip.
    ///
    /// The visible window rather than the whole timeline, which is the whole of zooming. At
    /// zoom 1 the window is the timeline and this is the mapping it always was. Every other
    /// placement here — segment fills, overlay bands, the playhead, both hit tests — goes
    /// through this and its inverse, which is why zooming needed no arithmetic anywhere
    /// else.
    pub fn x_of(&self, editor: &Editor, frame: i64) -> f64 {
        let length = editor.visible_length();
        if editor.duration_frames() <= 0 || length <= 0 {
            return 0.0;
        }

        (frame - editor.visible_start()) as f64 / length as f64 * self.width
    }

    /// The timeline frame at a horizontal position.
    pub fn frame_at(&self, editor: &Editor, x: f64) -> i64 {
        if editor.duration_frames() <= 0 {
            return 0;
        }

        let fraction = (x / self.width.max(1.0)).clamp(0.0, 1.0);
        let frame = editor.visible_start() + (fraction * editor.visible_length() as f64) as i64;

        frame.clamp(0, editor.duration_frames() - 1)
    }

    /// Where a base segment is painted.
    fn segment_rect(&self, editor: &Editor, segment: &BaseSegment) -> Rect {
        let (top, height) = self.track();
        let x0 = self.x_of(editor, segment.timeline_start);
        let x1 = self.x_of(editor, segment.timeline_start + segment.length_frames);

        Rect::new(x0, top, (x1 - x0).max(1.0), height)
    }

    /// Where an overlay's band is painted.
    fn overlay_band_rect(&self, editor: &Editor, range: FrameRange) -> Rect {
        let (top, height) = self.track();
        let x0 = self.x_of(editor, range.start);
        let x1 = self.x_of(editor, range.end);

        Rect::new(
            x0,
            top + height - OVERLAY_BAND_HEIGHT,
            (x1 - x0).max(MIN_BAND_WIDTH),
            OVERLAY_BAND_HEIGHT,
        )
    }

    /// Which overlay's band is under a point, and what part of it.
    ///
    /// Two clips that touch share a pixel column, and both of them answer to a press on it.
    /// The selected one wins that tie: the user has already pointed at it, and the
    /// alternative is that the front of a clip can never be trimmed once something abuts it
    /// — the neighbour's out-point would take every press on the seam. Otherwise the first
    /// band along wins, which is only reached when nothing is selected.
    fn overlay_at(&self, editor: &Editor, point: Point) -> Option<(usize, OverlayGrip)> {
        if !editor.has_media() || editor.duration_frames() <= 0 {
            return None;
        }

        let mut first = None;

        for (i, clip) in editor.project().overlays.iter().enumerate() {
            let Some(grip) = self.grip_at(editor, clip.range, point) else {
                continue;
            };

            if Some(i) == editor.selected_overlay() {
                return Some((i, grip));
            }

            first = first.or(Some((i, grip)));
        }

        first
    }

    /// Which base segment is under a point, or `None` when it is off the track.
    ///
    /// The selected one wins a shared boundary column, on the same reasoning as the overlay
    /// bands: a drag that starts on a seam should go on being about the clip already in
    /// hand.
    fn segment_at(&self, editor: &Editor, point: Point) -> Option<usize> {
        if !editor.has_media() || editor.duration_frames() <= 0 {
            return None;
        }

        let mut first = None;

        for (i, segment) in editor.project().base.iter().enumerate() {
            if !self.segment_rect(editor, segment).contains(point) {
                continue;
            }

            if Some(i) == editor.selected_segment() {
                return Some(i);
            }

            first = first.or(Some(i));
        }

        first
    }

    /// Where on one band a point falls, or `None` when it is not on it at all.
    fn grip_at(&self, editor: &Editor, range: FrameRange, point: Point) -> Option<OverlayGrip> {
        let band = self.overlay_band_rect(editor, range);

        if !band.inflate(GRAB_TOLERANCE).contains(point) {
            return None;
        }

        let edge = edge_width(band);

        Some(if point.x <= band.x + edge {
            OverlayGrip::Start
        } else if point.x >= band.right() - edge {
            OverlayGrip::End
        } else {
            OverlayGrip::Body
        })
    }

    // ---- the pointer -------------------------------------------------------------------
    //
    // The gesture proper lives in the three methods below rather than in the window
    // procedure, because the harness cannot synthesise a pointer: there is no cursor over
    // an offscreen window, and moving the real one would move the user's. Driving these
    // instead leaves the hit test, the grab offset and the pixel-to-frame arithmetic under
    // test rather than stepped around.

    /// Begins whatever gesture a press at this point means.
    pub fn pointer_down(&mut self, editor: &mut Editor, point: Point) {
        if !editor.has_media() {
            return;
        }

        self.press_x = point.x;
        self.reordering = false;

        // An overlay band takes the press first: it is the smaller and more deliberate
        // target, and it sits inside the track rather than beside it.
        if let Some((index, grip)) = self.overlay_at(editor, point) {
            let frame = self.frame_at(editor, point.x);

            if editor.begin_overlay_drag(index, frame, grip) {
                self.drag = Drag::Overlay;
                return;
            }
        }

        // On the track: pick out the segment, and leave the playhead alone. Rearranging the
        // running order waits for the pointer to travel — see `pointer_move`.
        if let Some(segment) = self.segment_at(editor, point) {
            self.drag = Drag::Segment;
            editor.select_segment(segment);
            return;
        }

        // Off the track — the ruler, the waveform, the margins. Scrubs, and lets go of
        // whatever was selected: clicking off a thing is how a selection is dropped.
        editor.clear_overlay_selection();
        editor.clear_segment_selection();
        self.drag = Drag::Scrub;

        // Before the first move, because that is what stops the transport: the rate to come
        // back to is the one the press found, not the zero the scrub itself leaves behind.
        editor.begin_scrub();
        self.scrub_to(editor, point.x);
    }

    pub fn pointer_move(&mut self, editor: &mut Editor, point: Point) {
        match self.drag {
            Drag::None => {}
            Drag::Scrub => self.scrub_to(editor, point.x),
            Drag::Overlay => editor.drag_overlay_to(self.frame_at(editor, point.x)),

            Drag::Segment => {
                if !self.reordering {
                    if (point.x - self.press_x).abs() < DRAG_THRESHOLD {
                        return;
                    }

                    // Nothing to reorder — one segment, or a placement in progress. The
                    // drag ends there rather than falling back to scrubbing: the track does
                    // not move the playhead, and a lane that made an exception when it
                    // happened to have nothing to rearrange would be worse than one that
                    // never does.
                    if !editor.begin_segment_reorder() {
                        self.drag = Drag::None;
                        return;
                    }

                    self.reordering = true;
                }

                editor.drag_segment_to(self.frame_at(editor, point.x));
            }
        }
    }

    /// Ends the gesture — on the release, and when the window loses the mouse mid-drag.
    pub fn pointer_up(&mut self, editor: &mut Editor) {
        match self.drag {
            Drag::Overlay => editor.end_overlay_drag(),
            Drag::Segment => editor.end_segment_drag(),
            Drag::Scrub => editor.end_scrub(),
            Drag::None => {}
        }

        self.drag = Drag::None;
        self.reordering = false;
    }

    /// What an idle pointer here would take hold of.
    ///
    /// The cursor is the only advertisement that these bands can be dragged at all — and
    /// the only thing that says the ends do something different from the middle.
    pub fn hover(&self, editor: &Editor, point: Point) -> StripHover {
        match self.overlay_at(editor, point) {
            Some((_, OverlayGrip::Body)) => StripHover::Grab,
            Some(_) => StripHover::Trim,
            None if self.segment_at(editor, point).is_some() => StripHover::Grab,
            None => StripHover::Nothing,
        }
    }

    /// Zooms about the frame under the pointer.
    ///
    /// One notch is one press of `=` or `-`, so the wheel and the keys agree about what a
    /// step is; a wheel that reported several notches at once — a trackpad, a tilted flick —
    /// takes them all in one go rather than one and a discarded remainder.
    ///
    /// The anchor is the pointer rather than the playhead. Zooming at the pointer is what
    /// makes the wheel worth having: the frame under the cursor stays under the cursor, so
    /// getting closer to a cut is one gesture and not a zoom followed by hunting for where
    /// it went.
    pub fn wheel(&mut self, editor: &mut Editor, point: Point, delta: i32) {
        if !editor.has_media() || delta == 0 {
            return;
        }

        let notches = f64::from(delta) / f64::from(WHEEL_NOTCH);
        let anchor = self.frame_at(editor, point.x);

        editor.zoom_by(2.0_f64.powf(notches), Some(anchor));
    }

    fn scrub_to(&self, editor: &mut Editor, x: f64) {
        if editor.duration_frames() > 0 {
            // One short of the end, because the playhead sits on a frame where the position
            // a drag reads is the boundary in front of one.
            editor.scrub_to(self.frame_at(editor, x).min(editor.duration_frames() - 1));
        }
    }

    // ---- for a harness driving a gesture -----------------------------------------------

    /// The middle of a frame's overlay band.
    pub fn overlay_band_point(&self, editor: &Editor, frame: i64) -> Point {
        let (top, height) = self.track();
        Point::new(
            self.x_of(editor, frame),
            top + height - (OVERLAY_BAND_HEIGHT / 2.0),
        )
    }

    /// A frame's segment, clear of the overlay band below it.
    pub fn segment_point(&self, editor: &Editor, frame: i64) -> Point {
        let (top, height) = self.track();
        Point::new(
            self.x_of(editor, frame),
            top + ((height - OVERLAY_BAND_HEIGHT) / 2.0),
        )
    }

    /// The ruler above the track, where a press only ever seeks.
    pub fn ruler_point(&self, editor: &Editor, frame: i64) -> Point {
        Point::new(self.x_of(editor, frame), TRACK_TOP / 2.0)
    }
}

/// How much of each end of a band trims rather than moves.
fn edge_width(band: Rect) -> f64 {
    EDGE_GRAB.min(band.w / 3.0)
}
