//! Editor state and the operations the key map dispatches to.
//!
//! Owned entirely by one thread. Nothing here draws, and nothing here waits: work that
//! takes time runs on a thread of its own and comes back through the [`UiPoster`], and what
//! changed is noted in a [`Changes`] set for whoever is drawing to drain.

mod files;
mod media;
mod placement;
mod strip;
mod sync;
mod transport;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bc_core::audio::AudioPeaks;
use bc_core::edits::OverlayContent;
use bc_core::input::{EditorIntent, EditorMode};
use bc_core::media::SourceIndex;
use bc_core::model::{EditorDocument, OutputFormat, Project, RectI};
use bc_core::session::session_store;
use bc_core::time::{FrameRange, Rational, rational_math};
use bc_media::audio::overlay_sync::SyncMatch;
use bc_media::audio::{AudioPlayer, OutputFactory};
use bc_media::{FfmpegRuntime, FrameLease, PreviewPump};

use crate::changes::Changes;
use crate::poster::UiPoster;

pub use files::{FilePicker, PickAnswer};
pub use strip::OverlayGrip;

/// Where the editor keeps what it remembers between runs.
///
/// Handed in rather than read from the environment, so two editors in one process — which is
/// what a test run is — never meet in the same directory.
#[derive(Debug, Clone)]
pub struct StatePaths {
    pub sessions: PathBuf,
    pub cache: PathBuf,
}

impl StatePaths {
    /// The layout under a state root: `sessions` and `cache` beside each other.
    pub fn under(root: &Path) -> Self {
        Self {
            sessions: root.join("sessions"),
            cache: root.join("cache"),
        }
    }
}

/// What the threads that decode read, shared with the editor that fills it in.
///
/// Keyed by source id, and ids start again at 1 with every open — so both tables are
/// replaced wholesale then, never topped up.
#[derive(Default)]
pub(crate) struct Lookups {
    indices: RwLock<HashMap<i32, Arc<SourceIndex>>>,
    paths: RwLock<HashMap<i32, PathBuf>>,
}

impl Lookups {
    pub(crate) fn index(&self, source_id: i32) -> Option<Arc<SourceIndex>> {
        self.indices
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&source_id)
            .cloned()
    }

    /// The index for a source the document names. One is filed for every source before the
    /// document that mentions it is published, so a miss is a bug rather than a condition.
    pub(crate) fn require_index(&self, source_id: i32) -> Arc<SourceIndex> {
        self.index(source_id)
            .unwrap_or_else(|| panic!("Source {source_id} has no timestamp index."))
    }

    pub(crate) fn set_index(&self, source_id: i32, index: Arc<SourceIndex>) {
        self.indices
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(source_id, index);
    }

    pub(crate) fn clear_indices(&self) {
        self.indices
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    fn path(&self, source_id: i32) -> PathBuf {
        self.paths
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&source_id)
            .cloned()
            .unwrap_or_default()
    }

    fn set_paths(&self, project: &Project) {
        let paths = project
            .sources
            .iter()
            .map(|s| (s.id, PathBuf::from(&s.path)))
            .collect();
        *self.paths.write().unwrap_or_else(|p| p.into_inner()) = paths;
    }
}

/// Each source's audio envelope, once it has been built. `None` is "known to have none".
///
/// Shared because it is written by the background build and by the sync operation, and read
/// by the strip's waveform. The project those threads read alongside it is immutable, so
/// this map is the only shared mutable state in the audio path.
pub(crate) type PeaksMap = Arc<Mutex<HashMap<i32, Option<Arc<AudioPeaks>>>>>;

/// How long a burst of edits is given to finish before the session is written.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(750);

pub struct Editor {
    runtime: Arc<FfmpegRuntime>,
    paths: StatePaths,
    poster: Arc<dyn UiPoster>,
    lookups: Arc<Lookups>,
    peaks: PeaksMap,
    player: AudioPlayer,

    document: EditorDocument,
    pump: Option<PreviewPump>,

    /// The composited frame on screen, on loan from the pump for as long as it is.
    frame: Option<FrameLease>,

    /// The document the pump was last asked to composite, by reference.
    requested: Option<Arc<Project>>,
    session_key: Option<String>,
    is_muted: bool,

    /// The render size the shell has asked for, kept so a newly opened video adopts it
    /// without waiting for the next window resize.
    render_size: Option<(i32, i32)>,

    mode: EditorMode,
    pending_rect: RectI,
    pending_range: FrameRange,
    pending_content: Option<OverlayContent>,
    pending_src: Option<RectI>,

    /// Where the clip was going to land, set aside while its content is being cropped.
    ///
    /// There is one pending rectangle and, for the length of `OverlayCrop`, two rectangles
    /// wanting it — the destination, in delivered pixels, and the region, in the source's
    /// own. They cannot share a field across that step without one of them being lost, and
    /// the destination is the one nobody is looking at, so it waits here.
    pending_dest: RectI,

    /// The staged document the content-crop preview hands the pump.
    content_preview: Option<Arc<Project>>,

    timeline_zoom: f64,
    visible_start: i64,
    is_looping: bool,
    playhead: i64,
    mark_in: Option<i64>,
    mark_out: Option<i64>,
    shuttle_rate: i32,
    playback_start_frame: i64,
    clock: Option<Instant>,

    /// The transport a scrub interrupted, to be resumed when the pointer lifts.
    scrub_resume_rate: i32,
    status: String,
    is_busy: bool,

    selected_overlay: Option<usize>,
    selected_segment: Option<usize>,
    dragging_overlay: bool,
    dragging_segment: bool,
    grip: OverlayGrip,
    grab_offset: i64,
    drag_generation: u64,

    /// The offsets the last sync found, best first.
    matches: Vec<SyncMatch>,

    /// What those offsets were an answer to, so a stale field is not walked.
    asked: Option<sync::SyncQuestion>,

    /// How far down the field the user has walked.
    taken: usize,

    /// Set while a take is rewriting the very clip its cached field describes.
    taking_match: bool,

    picker: Option<Box<dyn FilePicker>>,
    picking: bool,

    /// The export that is running, by the token that stops it.
    export: Option<bc_media::CancelToken>,

    changes: Changes,
    session_restored: Option<String>,
    autosave_due: Option<Instant>,
}

impl Editor {
    /// `audio_output` is where preview audio goes. The app passes one that prefers the sound
    /// card and falls back to silence; the harness passes a silent one, because a scripted
    /// run must not make noise on the user's machine any more than it should put a window on
    /// their screen.
    pub fn new(
        runtime: Arc<FfmpegRuntime>,
        paths: StatePaths,
        poster: Arc<dyn UiPoster>,
        audio_output: OutputFactory,
    ) -> Self {
        Self {
            runtime,
            paths,
            poster,
            lookups: Arc::new(Lookups::default()),
            peaks: PeaksMap::default(),
            player: AudioPlayer::new(audio_output),
            document: EditorDocument::new(empty_project()),
            pump: None,
            frame: None,
            requested: None,
            session_key: None,
            is_muted: false,
            render_size: None,
            mode: EditorMode::Normal,
            pending_rect: RectI::default(),
            pending_range: FrameRange::new(0, 0),
            pending_content: None,
            pending_src: None,
            pending_dest: RectI::default(),
            content_preview: None,
            timeline_zoom: 1.0,
            visible_start: 0,
            is_looping: false,
            playhead: 0,
            mark_in: None,
            mark_out: None,
            shuttle_rate: 0,
            playback_start_frame: 0,
            clock: None,
            scrub_resume_rate: 0,
            status: "Press Ctrl+O to open a video.".to_owned(),
            is_busy: false,
            selected_overlay: None,
            selected_segment: None,
            dragging_overlay: false,
            dragging_segment: false,
            grip: OverlayGrip::Body,
            grab_offset: 0,
            drag_generation: 0,
            matches: Vec::new(),
            asked: None,
            taken: 0,
            taking_match: false,
            picker: None,
            picking: false,
            export: None,
            changes: Changes::NONE,
            session_restored: None,
            autosave_due: None,
        }
    }

    // ---- what the host drains ------------------------------------------------------

    /// What has changed since this was last called.
    pub fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    /// The name of the video whose previous edits an open just brought back, once.
    ///
    /// Separate from the status line because the shell says this twice, in two registers:
    /// once in the status bar, where it scrolls past, and once over the picture, where it
    /// has to be dismissed. The editor owns the fact; the window decides how loudly to say
    /// it.
    pub fn take_session_restored(&mut self) -> Option<String> {
        self.session_restored.take()
    }

    fn note(&mut self, change: Changes) {
        self.changes |= change;
    }

    // ---- state -----------------------------------------------------------------------

    pub fn project(&self) -> &Arc<Project> {
        self.document.current()
    }

    /// The composited frame currently on screen, or `None` before the first one.
    pub fn current_frame(&self) -> Option<&FrameLease> {
        self.frame.as_ref()
    }

    /// The size the preview is being composited at, which is the displayed size rather than
    /// the project's. `None` with nothing open.
    pub fn preview_render_size(&self) -> Option<(i32, i32)> {
        self.pump
            .as_ref()
            .map(|pump| (pump.render_width(), pump.render_height()))
    }

    pub fn mode(&self) -> EditorMode {
        self.mode
    }

    fn set_mode(&mut self, mode: EditorMode) {
        if self.mode == mode {
            return;
        }

        // Entering crop mode takes any existing crop off the preview, so the frame the
        // canvas is sized for changes with the mode and not only with the document.
        self.mode = mode;
        self.note(Changes::MODE);
    }

    /// True while a crop or overlay rectangle is being positioned.
    ///
    /// Named for the rectangle rather than for the mode, and asked by name rather than as
    /// "not Normal": `OverlaySource` is a question about which clip, asked before there is a
    /// rectangle to put anywhere. The rectangle editor watches this, and a box appearing
    /// behind the card would be answering a question nobody had asked yet.
    pub fn is_placing(&self) -> bool {
        matches!(
            self.mode,
            EditorMode::Crop | EditorMode::Overlay | EditorMode::OverlayCrop
        )
    }

    /// True while the overlay source card is up.
    pub fn is_choosing_overlay_source(&self) -> bool {
        self.mode == EditorMode::OverlaySource
    }

    /// The rectangle being positioned, in [`canvas_size`](Self::canvas_size) pixels.
    pub fn pending_rect(&self) -> RectI {
        self.pending_rect
    }

    fn set_pending_rect(&mut self, rect: RectI) {
        self.pending_rect = rect;
        self.note(Changes::PENDING_RECT);
        self.render_current_frame();
    }

    /// The timeline range the pending rectangle will apply to.
    ///
    /// A crop's range is the marks it was started from and does not move. An overlay's is
    /// worked out from the playhead every time the playhead moves, so that the faint band on
    /// the strip is the answer to "where would this go if I pressed Enter now" rather than a
    /// decision taken once when the source was chosen.
    pub fn pending_range(&self) -> FrameRange {
        self.pending_range
    }

    fn set_pending_range(&mut self, range: FrameRange) {
        if self.pending_range != range {
            self.pending_range = range;
            self.note(Changes::PENDING_RANGE);
        }
    }

    /// What a pending overlay shows: settled when its source is chosen, and never touched
    /// again while it is being positioned.
    pub fn pending_overlay_content(&self) -> Option<OverlayContent> {
        self.pending_content
    }

    /// Which source the pending overlay draws from.
    pub fn pending_overlay_source_id(&self) -> i32 {
        self.pending_content.map_or(0, |content| content.source_id)
    }

    /// Where in that source the pending overlay starts.
    pub fn pending_overlay_source_start(&self) -> i64 {
        self.pending_content
            .map_or(0, |content| content.source_start_frame)
    }

    /// The region of its source a pending overlay shows, or `None` for the whole picture.
    pub fn pending_overlay_src(&self) -> Option<RectI> {
        self.pending_src
    }

    /// The frame the pending rectangle is being placed on, in its own pixels.
    ///
    /// Not always the output size. A crop is drawn on the picture as it arrives, and the
    /// preview takes the existing crop off for exactly that reason — you cannot choose a
    /// region out of a frame that has already had one taken out of it. Cropping a clip's
    /// content is the furthest from the delivered frame: the region being drawn there is a
    /// region of the *footage*, so the canvas is the footage. Everywhere else the canvas is
    /// the delivered frame, which a whole-timeline crop has resized. Both the preview's own
    /// composite size and the rectangle editor's screen mapping come from here, so the box
    /// is always drawn in the space it is measured in.
    pub fn canvas_size(&self) -> (i32, i32) {
        let project = self.project();

        match self.mode {
            EditorMode::Crop => (project.output.width, project.output.height),
            EditorMode::OverlayCrop => project
                .find_source(self.pending_overlay_source_id())
                .map_or_else(
                    || project.delivered_size(),
                    |source| (source.width, source.height),
                ),
            _ => project.delivered_size(),
        }
    }

    pub fn duration_frames(&self) -> i64 {
        self.project().duration_frames()
    }

    pub fn has_media(&self) -> bool {
        !self.project().base.is_empty()
    }

    pub fn playhead(&self) -> i64 {
        self.playhead
    }

    fn last_frame(&self) -> i64 {
        (self.duration_frames() - 1).max(0)
    }

    fn set_playhead(&mut self, frame: i64) {
        let mut clamped = frame.clamp(0, self.last_frame());

        // While a clip's content is being cropped the picture on screen is the clip's own,
        // so the playhead has to stay somewhere the clip exists. Held here rather than at
        // each caller, so that stepping a frame, the ruler and a scripted scrub are all safe
        // without any of them knowing about the mode.
        if self.mode == EditorMode::OverlayCrop && !self.pending_range.is_empty() {
            clamped = clamped.clamp(self.pending_range.start, self.pending_range.end - 1);
        }

        if self.playhead == clamped {
            return;
        }

        self.playhead = clamped;

        // Before anything is told the playhead moved: a pending overlay starts at the
        // playhead, so the band and the composited frame both read this on the way out.
        self.update_pending_range();

        // The window follows only when the playhead leaves it.
        self.follow_playhead();

        self.note(Changes::PLAYHEAD);
        self.render_current_frame();
    }

    pub fn mark_in(&self) -> Option<i64> {
        self.mark_in
    }

    pub fn mark_out(&self) -> Option<i64> {
        self.mark_out
    }

    fn set_marks(&mut self, mark_in: Option<i64>, mark_out: Option<i64>) {
        self.mark_in = mark_in;
        self.mark_out = mark_out;
        self.note(Changes::MARKS);
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    fn set_status(&mut self, status: impl Into<String>) {
        self.status = status.into();
        self.note(Changes::STATUS);
    }

    pub fn is_busy(&self) -> bool {
        self.is_busy
    }

    fn set_busy(&mut self, busy: bool) {
        self.is_busy = busy;
        self.note(Changes::BUSY);
    }

    pub fn timecode_text(&self) -> String {
        format!(
            "{}  /  {}",
            self.format(self.playhead),
            self.format(self.duration_frames())
        )
    }

    pub fn selection_text(&self) -> String {
        match (self.selected_range(), self.mark_in, self.mark_out) {
            (_, None, None) => "No selection".to_owned(),
            (Some(range), _, _) => format!(
                "In {}  Out {}  ({})",
                self.format(range.start),
                self.format(range.end),
                self.format(range.length())
            ),
            (None, Some(mark), _) => format!("In {}", self.format(mark)),
            (None, None, Some(mark)) => format!("Out {}", self.format(mark)),
        }
    }

    /// The marked range, defaulting the missing end to the playhead.
    ///
    /// Marking only an in-point and pressing X is a common shortcut — it should delete from
    /// there to the playhead rather than refusing.
    pub fn selected_range(&self) -> Option<FrameRange> {
        let (start, end) = match (self.mark_in, self.mark_out) {
            (None, None) => return None,
            (start, end) => (start.unwrap_or(self.playhead), end.unwrap_or(self.playhead)),
        };

        let range = FrameRange::new(start.min(end), start.max(end));
        (!range.is_empty()).then(|| range.clamp_to(self.duration_frames()))
    }

    pub fn can_undo(&self) -> bool {
        self.document.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.document.can_redo()
    }

    pub fn index_of(&self, source_id: i32) -> Arc<SourceIndex> {
        self.lookups.require_index(source_id)
    }

    // ---- audio -----------------------------------------------------------------------

    pub fn is_muted(&self) -> bool {
        self.is_muted
    }

    /// Silences the preview.
    ///
    /// Monitoring only: it does not touch the document and does not change what an export
    /// contains. Nor does it stop the transport — the clock keeps running underneath, so
    /// pressing this mid-playback does not make the picture jump.
    pub fn set_muted(&mut self, muted: bool) {
        if self.is_muted != muted {
            self.is_muted = muted;
            self.player.set_muted(muted);
            self.note(Changes::MUTE);
        }
    }

    /// A source's audio envelope, or `None` when it has none or it is still building.
    pub fn peaks_for(&self, source_id: i32) -> Option<Arc<AudioPeaks>> {
        peaks_in(&self.peaks, source_id)
    }

    // ---- intents ---------------------------------------------------------------------

    pub fn dispatch(&mut self, intent: EditorIntent) {
        use EditorIntent as I;

        match intent {
            I::PlayPause => {
                self.set_shuttle_rate(if self.shuttle_rate == 0 { 1 } else { 0 });
                self.restart_clock();
            }
            I::ToggleLoop => self.toggle_loop(),
            I::Stop => self.set_shuttle_rate(0),
            I::ShuttleForward => {
                let rate = if self.shuttle_rate < 1 {
                    1
                } else {
                    (self.shuttle_rate * 2).min(8)
                };
                self.set_shuttle_rate(rate);
                self.restart_clock();
            }
            I::ShuttleReverse => {
                let rate = if self.shuttle_rate > -1 {
                    -1
                } else {
                    (self.shuttle_rate * 2).max(-8)
                };
                self.set_shuttle_rate(rate);
                self.restart_clock();
            }

            I::StepBack => self.step_to(self.playhead - 1),
            I::StepForward => self.step_to(self.playhead + 1),
            I::StepBackSecond => self.step_to(self.playhead - self.frames_per_second()),
            I::StepForwardSecond => self.step_to(self.playhead + self.frames_per_second()),
            I::GoToStart => self.step_to(0),
            I::GoToEnd => self.step_to(self.duration_frames() - 1),
            I::PreviousEdit => self.step_to(self.adjacent_boundary(-1)),
            I::NextEdit => self.step_to(self.adjacent_boundary(1)),

            I::MarkIn => self.set_marks(Some(self.playhead), self.mark_out),

            // An out-point with nothing in front of it names only half a range, and the half
            // the user meant is almost always the segment they are standing in — so a
            // missing in-point defaults to where that segment starts.
            I::MarkOut => {
                let mark_in = self
                    .mark_in
                    .unwrap_or_else(|| self.segment_start(self.playhead));
                self.set_marks(Some(mark_in), Some(self.playhead));
            }

            // Escape means "never mind", so it lets go of whatever is picked out on the
            // strip as well as of the marks. Having to learn which of the editor's
            // selections a key drops would be a distinction without a difference.
            I::ClearMarks => {
                self.set_marks(None, None);
                self.clear_overlay_selection();
                self.clear_segment_selection();
            }

            I::RippleDelete => self.ripple_delete(),
            I::SplitAtPlayhead => {
                let at = self.playhead;
                let label = format!("Split at {}", self.format(at));
                self.apply(
                    &label,
                    |p| bc_core::edits::timeline_edits::split_at(p, at),
                    None,
                );
            }
            I::SnapMarksToKeyframes => self.snap_marks_to_keyframes(),
            I::ClearCropAtPlayhead => self.clear_crop_at_playhead(),
            I::RemoveOverlayAtPlayhead => self.remove_overlay(),
            I::DeleteSelection => self.delete_selection(),

            I::BeginCrop => self.begin_crop(),
            I::BeginOverlay => self.begin_overlay(),
            I::Commit => self.commit_placement(),
            I::Cancel => self.cancel_placement(),
            I::OverlayRegion => self.overlay_pending_region(),
            I::CropOverlayContent => self.begin_overlay_crop(),

            I::ChooseOverlayMarkedRange => self.choose_overlay_marked_range(),
            I::ChooseOverlaySegment => self.choose_overlay_segment(),

            I::NudgeLeft => self.nudge(-placement::NUDGE_STEP, 0),
            I::NudgeRight => self.nudge(placement::NUDGE_STEP, 0),
            I::NudgeUp => self.nudge(0, -placement::NUDGE_STEP),
            I::NudgeDown => self.nudge(0, placement::NUDGE_STEP),
            I::Grow => self.resize(1.1),
            I::Shrink => self.resize(1.0 / 1.1),

            I::SnapTopLeft => self.snap_to(bc_core::model::Anchor::TopLeft),
            I::SnapTopRight => self.snap_to(bc_core::model::Anchor::TopRight),
            I::SnapBottomLeft => self.snap_to(bc_core::model::Anchor::BottomLeft),
            I::SnapBottomRight => self.snap_to(bc_core::model::Anchor::BottomRight),
            I::SnapCenter => self.snap_to(bc_core::model::Anchor::Centre),

            I::SyncOverlayAudio => self.begin_sync(false),
            I::TakeNextAudioMatch => self.take_next_audio_match(),

            I::ToggleMute => {
                self.set_muted(!self.is_muted);
                self.set_status(if self.is_muted { "Muted" } else { "Unmuted" });
            }

            I::ToggleOverlayMute => self.toggle_overlay_mute(),

            // From the keyboard the anchor is the playhead, so these change how much is
            // shown and never where you are; the wheel hands over the frame under the
            // pointer instead.
            I::ZoomIn => self.zoom_by(2.0, None),
            I::ZoomOut => self.zoom_by(0.5, None),
            I::ZoomToFit => self.zoom_to_fit(),

            I::Undo if self.document.undo() => {
                self.on_document_changed();
                self.set_status("Undone");
            }
            I::Redo if self.document.redo() => {
                self.on_document_changed();
                self.set_status("Redone");
            }

            // Everything else is the shell's: files, export, settings.
            _ => {}
        }
    }

    fn step_to(&mut self, frame: i64) {
        self.set_shuttle_rate(0);
        self.set_playhead(frame);
    }

    fn frames_per_second(&self) -> i64 {
        (self.project().output.frame_rate.approx().round_ties_even() as i64).max(1)
    }

    /// The first timeline frame of the base segment holding `frame`.
    fn segment_start(&self, frame: i64) -> i64 {
        self.project()
            .base
            .iter()
            .find(|segment| segment.timeline().contains(frame))
            .map_or(0, |segment| segment.timeline_start)
    }

    /// The nearest segment boundary in `direction`.
    fn adjacent_boundary(&self, direction: i32) -> i64 {
        let starts = self
            .project()
            .base
            .iter()
            .map(|segment| segment.timeline_start);
        let boundaries = starts.chain([self.duration_frames()]);

        if direction < 0 {
            boundaries.filter(|&b| b < self.playhead).max().unwrap_or(0)
        } else {
            boundaries
                .filter(|&b| b > self.playhead)
                .min()
                .unwrap_or(self.last_frame())
        }
    }

    // ---- the document ----------------------------------------------------------------

    /// Applies an edit, and says so.
    ///
    /// `gesture_id` names a continuing gesture, so the drag of an overlay leaves one undo
    /// step rather than one per pointer move.
    pub fn apply(
        &mut self,
        label: &str,
        edit: impl FnOnce(&Arc<Project>) -> Arc<Project>,
        gesture_id: Option<&str>,
    ) {
        let before = self.project().clone();
        self.document.apply(label, edit, gesture_id);

        if !Arc::ptr_eq(&before, self.project()) {
            self.on_document_changed();
        }

        self.set_status(label);
    }

    pub fn set_crop(&mut self, range: FrameRange, rect: RectI) {
        self.apply(
            "Crop",
            |p| bc_core::edits::timeline_edits::set_crop(p, range, rect),
            None,
        );
    }

    fn on_document_changed(&mut self) {
        let project = self.project().clone();

        // The decode threads read paths by source id, and the document is what says them.
        self.lookups.set_paths(&project);

        // The staged document a clip's own picture is shown through is built from this one,
        // so it is exactly as stale as this one now is.
        self.content_preview = None;

        // A selection is an index into a list, and an edit is free to renumber it: a ripple
        // delete drops clips, an undo brings others back, and the index would then be
        // pointing at somebody else's. The two callers that know better are the drags, which
        // keep their own index in step with what they are rewriting.
        if !self.dragging_overlay {
            self.set_selected_overlay(None);
        }
        if !self.dragging_segment {
            self.set_selected_segment(None);
        }

        // A field of matches is frame numbers too, and just as free to be renumbered. The
        // one caller that knows better is a take, which is rewriting the very clip its own
        // list describes and leaves every frame in that list still meaning what it meant.
        if !self.taking_match {
            self.forget_matches();
        }

        if self.playhead >= project.duration_frames() {
            self.playhead = (project.duration_frames() - 1).max(0);
            self.note(Changes::PLAYHEAD);
        }

        self.follow_playhead();

        // An undo reached through placement mode can shorten the timeline, or bring back a
        // clip, under a band that is still being aimed.
        self.update_pending_range();

        if let Some(pump) = &self.pump {
            pump.set_output(project.output);
        }
        self.restart_audio_if_playing();

        self.note(Changes::PROJECT);
        self.render_current_frame();

        self.autosave_due = Some(Instant::now() + AUTOSAVE_DELAY);
    }

    // ---- the session -----------------------------------------------------------------

    /// Writes the session if a burst of edits has gone quiet. Called from the tick, and by
    /// a host that is not ticking whenever it is otherwise idle.
    ///
    /// Debounced so a burst of edits writes once. Autosave is the only persistence this app
    /// has, so it must be frequent enough to trust and cheap enough to ignore.
    pub fn poll(&mut self) {
        if self.autosave_due.is_some_and(|due| Instant::now() >= due) {
            self.autosave_due = None;
            self.save_session();
        }
    }

    /// When [`poll`](Self::poll) next has something to do, for a host that sleeps.
    pub fn autosave_due(&self) -> Option<Instant> {
        self.autosave_due
    }

    fn save_session(&mut self) {
        let Some(key) = self.session_key.clone().filter(|_| self.has_media()) else {
            return;
        };

        if session_store::save_in(&self.paths.sessions, &key, self.project()).is_err() {
            self.set_status("Autosave failed — check disk space.");
        }
    }

    /// Forces a save, for window close and before an export.
    pub fn flush_session(&mut self) {
        self.autosave_due = None;
        self.save_session();
    }

    /// `hh:mm:ss:ff` at the project's rate.
    pub fn format(&self, frames: i64) -> String {
        let (seconds, remainder) =
            rational_math::split_seconds(frames, self.project().output.frame_rate);

        format!(
            "{:02}:{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            remainder
        )
    }

    // ---- work that happens elsewhere ---------------------------------------------------

    /// Runs `work` on a thread of its own and hands what it made to `done`, back here.
    fn background<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Editor, T) + Send + 'static,
    ) {
        let poster = self.poster.clone();

        std::thread::spawn(move || {
            let made = work();
            poster.post(Box::new(move |editor| done(editor, made)));
        });
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        // Both of these own a thread, and both hold decoders that keep the source files
        // open until the thread they were opened on has been joined.
        self.player.stop();
        self.dispose_pump();
    }
}

/// The project an editor with nothing open holds.
///
/// 720p30 is a placeholder and is replaced wholesale by the first video's own format the
/// moment one is opened. It exists so that an empty editor still has a frame rate to format
/// a timecode against.
fn empty_project() -> Arc<Project> {
    Arc::new(Project::empty(OutputFormat::new(
        1280,
        720,
        Rational::from_int(30),
    )))
}

pub(crate) fn peaks_in(peaks: &PeaksMap, source_id: i32) -> Option<Arc<AudioPeaks>> {
    peaks
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&source_id)
        .cloned()
        .flatten()
}

/// The last component of a path, for saying which file something was about.
pub(crate) fn file_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}
