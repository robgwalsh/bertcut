//! The window's contents: where everything sits, what it says, and where a key or a press
//! goes.
//!
//! Everything here is in device-independent pixels and knows nothing of a window handle. The
//! window procedure and the harness both call the same methods — a key through
//! [`Shell::key_down`], a press through [`Shell::pointer_down`] — so a scripted run goes
//! through exactly what the user's input does.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bc_app::{Changes, Editor};
use bc_core::input::{EditorIntent, EditorKey, EditorMode, EditorModifiers, KeyBindings};
use bc_core::session::key_binding_store;

use crate::chrome::{Action, Button, CARD_ICON, KeyCap, ShortcutTip, Style, line};
use crate::geometry::{Color, Point, Rect};
use crate::rect_editor::{RectEditor, RectHover};
use crate::scene::{Align, Fill, Scene, Stroke, TextMeasurer};
use crate::settings::{RESET_ALL_PROMPT, SettingsOutcome, SettingsView};
use crate::strip::{self, StripHover, TimelineStrip};
use crate::theme::{self, icon};

/// How far below the output size the preview may be composited.
///
/// A quarter in each axis is a sixteenth of the pixels, which is already past the point
/// where the saving matters and approaching the point where the picture stops being worth
/// looking at on a small window.
const MAX_PREVIEW_DIVISOR: i32 = 4;

const TOOLBAR_HEIGHT: f64 = 47.0;
const SCROLL_HEIGHT: f64 = 10.0;
const TIP_DELAY: Duration = Duration::from_millis(500);

/// The lit shuttle chip: the same green the play button offers.
const MOVING: Color = theme::OVERLAY;

/// Warm enough to catch the eye, since silence has no other tell.
const MUTED: Color = Color::hex(0xE08A55);

/// A keystroke, as the window saw it.
#[derive(Debug, Clone, Copy)]
pub struct KeyPress {
    /// `EditorKey::None` for a key BertCut has no name for.
    pub key: EditorKey,
    pub modifiers: EditorModifiers,

    /// True when this is the keyboard's auto-repeat rather than a fresh press.
    pub is_repeat: bool,

    /// Ctrl, Shift or Alt on its own.
    pub is_modifier: bool,
    pub backspace: bool,
}

impl KeyPress {
    pub fn new(key: EditorKey, modifiers: EditorModifiers) -> Self {
        Self {
            key,
            modifiers,
            is_repeat: false,
            is_modifier: false,
            backspace: false,
        }
    }
}

/// A question only a message box can ask. The window shows it and answers through
/// [`Shell::answer`]; it defaults to No, because each of these throws something away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prompt {
    Reset,
    Clear,
    ResetKeys,
}

impl Prompt {
    pub fn text(self) -> &'static str {
        match self {
            Prompt::Reset => {
                "Reset everything?\n\nEvery cut, crop, overlay and added clip is discarded and \
                 the timeline goes back to the video as you opened it.\n\nCtrl+Z will still \
                 bring it all back."
            }
            Prompt::Clear => {
                "Close everything?\n\nThe window is emptied and BertCut lets go of the video \
                 files, so you can move, rename or delete them.\n\nYour edits are saved against \
                 each video first — open one again and they come back — but Ctrl+Z will not \
                 bring this window back."
            }
            Prompt::ResetKeys => RESET_ALL_PROMPT,
        }
    }
}

/// What the pointer should look like where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Arrow,
    Hand,
    Cross,
    Move,
    SizeWestEast,
    SizeNorthSouth,
    SizeDown,
    SizeUp,
}

/// A file being chosen in another program, and the way to withdraw the question.
///
/// A Windows dialog is modal and needs none of this. BertBrowser is a different window in a
/// different process, so this one stays live the whole time — and a live window with a
/// question outstanding has to say so and has to be able to withdraw it.
#[derive(Default)]
pub struct PickNotice {
    cancel: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl PickNotice {
    pub fn show(&self, cancel: impl Fn() + Send + 'static) {
        *self.cancel.lock().unwrap() = Some(Box::new(cancel));
    }

    /// Takes the notice down again. Safe to call when it is not up.
    pub fn hide(&self) {
        *self.cancel.lock().unwrap() = None;
    }

    pub fn is_showing(&self) -> bool {
        self.cancel.lock().unwrap().is_some()
    }

    fn cancel(&self) {
        if let Some(cancel) = self.cancel.lock().unwrap().as_ref() {
            cancel();
        }
    }
}

/// Where a named part of the window is, and whether it is showing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node {
    pub rect: Rect,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Capture {
    Nothing,
    Button(usize),
    Strip,
    Placement,

    /// The scrollbar's thumb, and how far into it the press landed.
    Thumb(f64),
}

/// An entrance: fades in over 160 ms and rises over 260.
#[derive(Debug, Clone, Copy, Default)]
struct Entrance(Option<Instant>);

impl Entrance {
    fn begin(&mut self) {
        self.0 = Some(Instant::now());
    }

    fn settle(&mut self) {
        self.0 = None;
    }

    /// Opacity, and how far it still has to rise from `from`.
    fn at(&self, fade: f64, rise: f64, from: f64) -> (f64, f64) {
        let Some(since) = self.0 else {
            return (1.0, 0.0);
        };
        let elapsed = since.elapsed().as_secs_f64() * 1000.0;
        let travelled = (elapsed / rise).min(1.0);

        // Cubic ease out.
        ((elapsed / fade).min(1.0), from * (1.0 - travelled).powi(3))
    }

    fn is_running(&self, rise: f64) -> bool {
        self.0
            .is_some_and(|since| since.elapsed().as_secs_f64() * 1000.0 < rise)
    }
}

struct Toast {
    title: String,
    entrance: Entrance,

    /// When it started fading out, if it has.
    leaving: Option<Instant>,
}

const TOAST_FADE_OUT: f64 = 140.0;

#[derive(Default)]
struct Card {
    open: bool,
    entrance: Entrance,
    rect: Rect,
    rows: [Rect; 3],
    range_detail: String,
    segment_detail: String,
    range_enabled: bool,
    segment_enabled: bool,
}

const CARD_INTENTS: [EditorIntent; 3] = [
    EditorIntent::ChooseOverlayMarkedRange,
    EditorIntent::ChooseOverlaySegment,
    EditorIntent::ChooseOverlayFile,
];

#[derive(Default, Clone)]
struct Layout {
    window: Rect,
    toolbar: Rect,
    preview: Rect,
    transport: Rect,
    zoom: Rect,
    cluster: Rect,
    strip: Rect,
    scroll: Rect,
    status: Rect,
    dividers: Vec<Rect>,
}

pub struct Shell {
    bindings: KeyBindings,
    bindings_path: Option<PathBuf>,
    pick_notice: Arc<PickNotice>,

    pub strip: TimelineStrip,
    pub placement: RectEditor,
    settings: SettingsView,
    settings_open: bool,
    settings_entrance: Entrance,
    card: Card,
    toast: Option<Toast>,

    buttons: Vec<Placed>,
    layout: Layout,
    scale: f64,

    /// Something the window itself had to say, until the editor next says anything.
    note: Option<String>,
    prompt: Option<Prompt>,
    hint: String,

    pointer: Point,
    capture: Capture,
    hover: Option<(usize, Instant)>,
}

impl Shell {
    /// `bindings_path` is where a change on the Controls page is written; `None` keeps it
    /// for the session only.
    pub fn new(bindings: KeyBindings, bindings_path: Option<PathBuf>) -> Self {
        let mut shell = Self {
            bindings,
            bindings_path,
            pick_notice: Arc::default(),
            strip: TimelineStrip::new(),
            placement: RectEditor::new(),
            settings: SettingsView::new(),
            settings_open: false,
            settings_entrance: Entrance::default(),
            card: Card::default(),
            toast: None,
            buttons: buttons(),
            layout: Layout::default(),
            scale: 1.0,
            note: None,
            prompt: None,
            hint: String::new(),
            pointer: Point::new(-1.0, -1.0),
            capture: Capture::Nothing,
            hover: None,
        };

        shell.apply_bindings();
        shell
    }

    /// The keyboard as this window currently has it, including anything the Controls page
    /// changed a moment ago.
    pub fn bindings(&self) -> &KeyBindings {
        &self.bindings
    }

    pub fn pick_notice(&self) -> Arc<PickNotice> {
        Arc::clone(&self.pick_notice)
    }

    fn gesture(&self, intent: EditorIntent) -> String {
        self.bindings.gesture_for(intent, EditorMode::Normal)
    }

    /// Rebuilds everything in the shell that prints a key.
    fn apply_bindings(&mut self) {
        let g = |intent| self.gesture(intent);

        self.hint = format!(
            "{} to open a video\n\n{} / {} mark in and out · {} ripples the marked range away\n\
             {} crops the marked range · {} overlays a clip\n{} plays · {} {} step a frame · {} undoes",
            g(EditorIntent::OpenFile),
            g(EditorIntent::MarkIn),
            g(EditorIntent::MarkOut),
            g(EditorIntent::RippleDelete),
            g(EditorIntent::BeginCrop),
            g(EditorIntent::BeginOverlay),
            g(EditorIntent::PlayPause),
            g(EditorIntent::StepBack),
            g(EditorIntent::StepForward),
            g(EditorIntent::Undo),
        );
    }

    // ---- what the window is told ----------------------------------------------------------

    /// Takes in whatever the editor changed since the last call. True when anything did, which
    /// is when the window is worth repainting.
    pub fn sync(&mut self, editor: &mut Editor) -> bool {
        let changes = editor.take_changes();

        if changes.contains(Changes::STATUS) {
            self.note = None;
        }

        // The open itself does not raise the notice again unless there is something to
        // restore, so a stale one would otherwise sit there claiming edits that belong to a
        // video no longer on screen.
        if changes.contains(Changes::OPENING) {
            self.hide_toast();
        }

        if let Some(file_name) = editor.take_session_restored() {
            self.toast = Some(Toast {
                title: format!("Restored your previous edits to {file_name}"),
                entrance: Entrance(Some(Instant::now())),
                leaving: None,
            });
        }

        // Driven from the mode rather than at the point `P` is pressed, so the card cannot be
        // left up by a path that changes the mode some other way.
        self.sync_card(editor);

        // A new video brings its own output format, and the divisor is relative to it. The
        // pane's own size has not changed, so nothing else would ask. Entering crop mode
        // changes the shape being composited without changing the document, hence every time.
        self.apply_preview_size(editor);
        self.placement.sync(editor);

        changes != Changes::NONE
    }

    fn sync_card(&mut self, editor: &Editor) {
        let wanted = editor.is_choosing_overlay_source();

        if wanted == self.card.open {
            return;
        }

        self.card.open = wanted;

        if !wanted {
            return;
        }

        // A row that cannot be taken is dimmed and says why, rather than failing at the
        // moment it is pressed: what is on offer is the whole question the card is asking.
        let range = editor.selected_range();
        self.card.range_enabled = range.is_some();
        self.card.range_detail = match range {
            Some(marked) => {
                format!(
                    "{} frames of the base video, from where it is marked.",
                    marked.length()
                )
            }
            None => "Nothing is marked — press I and O on the timeline first.".to_owned(),
        };

        let segment = editor.selected_segment();
        self.card.segment_enabled = segment.is_some();
        self.card.segment_detail = match segment {
            Some(index) => format!(
                "{} frames — segment {} of {}, whole.",
                editor.project().base[index].length_frames,
                index + 1,
                editor.project().base.len()
            ),
            None => "No segment selected — click one on the track first.".to_owned(),
        };

        self.hide_settings();
        self.card.entrance.begin();
    }

    fn hide_toast(&mut self) {
        if let Some(toast) = &mut self.toast
            && toast.leaving.is_none()
        {
            toast.leaving = Some(Instant::now());
        }
    }

    /// Jumps every entrance to its finished state, and finishes a fade on its way out.
    ///
    /// Captures are otherwise a sample of a 260 ms cubic ease, and two runs of the same
    /// script disagree about the opacity of the Controls page.
    pub fn settle_animations(&mut self) {
        self.settings_entrance.settle();
        self.card.entrance.settle();

        match &mut self.toast {
            Some(toast) if toast.leaving.is_some() => self.toast = None,
            Some(toast) => toast.entrance.settle(),
            None => {}
        }
    }

    /// When the window next has something to draw that no input will prompt: an entrance
    /// still rising, or a tooltip coming due.
    pub fn next_wake(&self) -> Option<Instant> {
        let animating = self.settings_entrance.is_running(260.0)
            || self.card.entrance.is_running(260.0)
            || self
                .toast
                .as_ref()
                .is_some_and(|toast| toast.leaving.is_some() || toast.entrance.is_running(260.0));

        if animating {
            return Some(Instant::now());
        }

        self.hover
            .and_then(|(_, since)| (since.elapsed() < TIP_DELAY).then_some(since + TIP_DELAY))
    }

    // ---- intents -------------------------------------------------------------------------

    /// Carries out an intent, whether a key or a toolbar button asked for it.
    ///
    /// The single place the two halves of the app meet. A button that called the editor
    /// directly would be a second implementation of the same action, free to drift from the
    /// key that is supposed to be its equal. The harness enters here too, for the same
    /// reason: a test that reached past this would be testing something the user cannot do.
    pub fn invoke(&mut self, editor: &mut Editor, intent: EditorIntent) {
        match intent {
            EditorIntent::ToggleSettings => {
                if self.settings_open {
                    self.hide_settings();
                } else {
                    self.settings.open(&self.bindings);
                    self.settings_open = true;
                    self.settings_entrance.begin();
                }
            }
            other => editor.invoke(other),
        }
    }

    pub fn is_settings_open(&self) -> bool {
        self.settings_open
    }

    fn hide_settings(&mut self) {
        if !self.settings_open {
            return;
        }

        self.settings_open = false;

        // A rebind that ended on Escape leaves the page armed, and it must not still be
        // armed the next time it opens.
        self.settings.close();
    }

    fn take_outcome(&mut self, outcome: SettingsOutcome) {
        match outcome {
            SettingsOutcome::Handled => {}
            SettingsOutcome::Close => self.hide_settings(),
            SettingsOutcome::ConfirmResetAll => self.prompt = Some(Prompt::ResetKeys),

            // Saved on the spot rather than behind an OK button, like every other change
            // this app makes. A failed write is worth saying out loud — the next session
            // would silently go back to the shipped keys — but it must not stop the keys
            // working now.
            SettingsOutcome::Changed(bindings) => {
                self.bindings = bindings;
                self.apply_bindings();

                if let Some(path) = &self.bindings_path
                    && key_binding_store::save_to(path, &self.bindings).is_err()
                {
                    self.note = Some(
                        "Could not save your controls — they will work until you close BertCut."
                            .to_owned(),
                    );
                }
            }
        }
    }

    /// A question waiting for a message box, handed over once.
    pub fn take_prompt(&mut self) -> Option<Prompt> {
        self.prompt.take()
    }

    pub fn answer(&mut self, editor: &mut Editor, prompt: Prompt, yes: bool) {
        if !yes {
            return;
        }

        match prompt {
            Prompt::Reset => editor.reset_all(),
            Prompt::Clear => self.clear_workspace(editor),
            Prompt::ResetKeys => {
                let outcome = self.settings.reset_all();
                self.take_outcome(outcome);
            }
        }
    }

    /// Puts the shell back to how it starts.
    pub fn clear_workspace(&mut self, editor: &mut Editor) {
        self.hide_toast();
        editor.close_all();
    }

    fn press_button(&mut self, editor: &mut Editor, index: usize) {
        match self.buttons[index].inner.action {
            Action::Intent(intent) => self.invoke(editor, intent),
            Action::PickCancel => self.pick_notice.cancel(),

            // The prompts are here rather than in the editor so the confirmation is a UI
            // decision and the edit stays callable without one.
            Action::Reset if !editor.has_media() => {
                self.note = Some("Nothing to reset — Ctrl+O to open a video.".to_owned());
            }
            Action::Reset => self.prompt = Some(Prompt::Reset),
            Action::Clear if !editor.has_media() => self.note = Some("Nothing open.".to_owned()),
            Action::Clear => self.prompt = Some(Prompt::Clear),
        }
    }

    // ---- the keyboard --------------------------------------------------------------------

    /// Routes a keystroke through the key map. True when it meant something.
    ///
    /// One handler for the window, because bare letter keys are the core of this editor's
    /// speed. Nothing in the editing surface takes focus, which is what makes this safe.
    pub fn key_down(&mut self, editor: &mut Editor, press: KeyPress) -> bool {
        if self.settings_open {
            let key = (press.key != EditorKey::None).then_some(press.key);
            let outcome =
                self.settings
                    .handle_key(key, press.modifiers, press.is_modifier, press.backspace);
            self.take_outcome(outcome);
            return true;
        }

        let intent = self
            .bindings
            .resolve(press.key, press.modifiers, editor.mode());

        if intent == EditorIntent::None {
            return false;
        }

        // < and > are dual-purpose: a tap steps one frame, and holding hands the playhead
        // over to normal-speed playback the moment the keyboard's auto-repeat starts. Doing
        // it on the repeat rather than on a timer means the two behaviours are separated by
        // exactly the delay the user has already tuned for every other held key.
        if matches!(press.key, EditorKey::Comma | EditorKey::Period)
            && matches!(intent, EditorIntent::StepBack | EditorIntent::StepForward)
        {
            if press.is_repeat {
                editor.hold_shuttle(if intent == EditorIntent::StepForward {
                    1
                } else {
                    -1
                });
            } else {
                editor.dispatch(intent);
            }

            return true;
        }

        self.invoke(editor, intent);
        true
    }

    /// Stops the run that holding a frame-step key started.
    pub fn key_up(&mut self, editor: &mut Editor, key: EditorKey) -> bool {
        if !matches!(key, EditorKey::Comma | EditorKey::Period)
            || editor.mode() != EditorMode::Normal
        {
            return false;
        }

        // Harmless after a tap, which left the transport stopped anyway.
        editor.release_shuttle();
        true
    }

    // ---- layout --------------------------------------------------------------------------

    /// Lays the window out at `width` by `height`, on a display scaled by `scale`.
    pub fn set_size(
        &mut self,
        editor: &mut Editor,
        measurer: &dyn TextMeasurer,
        width: f64,
        height: f64,
        scale: f64,
    ) {
        self.scale = scale;
        self.arrange(editor, measurer, width, height);
        self.apply_preview_size(editor);
    }

    fn arrange(&mut self, editor: &Editor, measurer: &dyn TextMeasurer, width: f64, height: f64) {
        self.refresh_buttons(editor);

        let layout = &mut self.layout;
        layout.window = Rect::new(0.0, 0.0, width, height);
        layout.toolbar = Rect::new(0.0, 0.0, width, TOOLBAR_HEIGHT);
        layout.dividers.clear();

        // The toolbar: everything about the video from the left, and what is about the app
        // rather than the video from the right.
        let mut x = 10.0;
        let mut right = width - 10.0;

        for button in self
            .buttons
            .iter_mut()
            .filter(|button| button.group == Group::Toolbar)
        {
            if button.divider_before {
                layout
                    .dividers
                    .push(Rect::new(x + 6.0, 7.0 + 3.0, 1.0, 26.0));
                x += 17.0;
            }

            let (w, h) = button.inner.size(measurer);
            button.inner.rect = Rect::new(x, 7.0, w, h);
            x += w + button.inner.margins().1;
        }

        for button in self
            .buttons
            .iter_mut()
            .rev()
            .filter(|button| button.group == Group::ToolbarEnd)
        {
            let (w, h) = button.inner.size(measurer);
            right -= w;
            button.inner.rect = Rect::new(right, 7.0, w, h);
            right -= 4.0;
        }

        // From the bottom up: the status bar, the strip and its scrollbar, the transport row.
        // What is left is the preview's.
        let (_, status_text) = measurer.measure("Ag", theme::ui(12.0), None, None);
        let status_h = status_text.ceil() + 16.0;
        layout.status = Rect::new(0.0, height - status_h, width, status_h);

        let scroll_y = layout.status.y - 6.0 - SCROLL_HEIGHT;
        layout.scroll = Rect::new(12.0, scroll_y, width - 24.0, SCROLL_HEIGHT);
        layout.strip = Rect::new(
            12.0,
            scroll_y - 4.0 - strip::HEIGHT,
            width - 24.0,
            strip::HEIGHT,
        );

        let (_, timecode) = measurer.measure("0", theme::mono(15.0), None, None);
        let row_h = timecode.ceil().max(22.0);
        layout.transport = Rect::new(12.0, layout.strip.y - 6.0 - row_h, width - 24.0, row_h);

        let top = TOOLBAR_HEIGHT + 12.0;
        layout.preview = Rect::new(
            12.0,
            top,
            width - 24.0,
            (layout.transport.y - 6.0 - top).max(0.0),
        );

        // The transport cluster, centred under the picture by the oldest trick there is —
        // equal space either side — so it lands on the centre line of the video above it
        // rather than on the centre of whatever text happens to be in the row today.
        let row = layout.transport;
        let cluster_w: f64 = self
            .buttons
            .iter()
            .filter(|button| button.group == Group::Transport && button.inner.visible)
            .map(|button| {
                let (before, after) = button.inner.margins();
                button.lead + before + button.inner.size(measurer).0 + after
            })
            .sum();

        let mut x = row.x + ((row.w - cluster_w) / 2.0).max(0.0).floor();
        layout.cluster = Rect::new(x, row.y, cluster_w, row.h);

        for button in self
            .buttons
            .iter_mut()
            .filter(|button| button.group == Group::Transport)
        {
            let (w, h) = button.inner.size(measurer);
            let (before, after) = button.inner.margins();

            // One slot, two buttons, and never both: they are the same width, so the swap
            // happens without the cluster shifting under the cursor mid-playback.
            button.inner.rect =
                Rect::new(x + button.lead + before, row.y + ((row.h - h) / 2.0), w, h);

            if button.inner.visible {
                x += button.lead + before + w + after;
            }
        }

        // Zoom, at the right-hand edge of the left column — immediately left of the
        // transport cluster without being part of it.
        let zoom_w = 3.0 * 27.0;
        let mut x = layout.cluster.x - 14.0 - zoom_w;
        layout.zoom = Rect::new(x, row.y, zoom_w, row.h);

        for button in self
            .buttons
            .iter_mut()
            .filter(|button| button.group == Group::Zoom)
        {
            let (w, h) = button.inner.size(measurer);
            button.inner.rect = Rect::new(x + 1.0, row.y + ((row.h - h) / 2.0), w, h);
            x += w + 2.0;
        }

        // The one way out of a question that is being answered in another program.
        if let Some(button) = self
            .buttons
            .iter_mut()
            .find(|button| button.group == Group::Status)
        {
            let (w, _) = button.inner.size(measurer);
            let status = layout.status;
            button.inner.rect =
                Rect::new(status.right() - 12.0 - w, status.y + 3.0, w, status.h - 6.0);
        }

        self.strip.set_size(layout.strip.w, layout.strip.h);
        self.placement.set_size(layout.preview.w, layout.preview.h);
    }

    /// Points the buttons whose look depends on the editor at what it is doing now.
    fn refresh_buttons(&mut self, editor: &Editor) {
        let stopped = editor.is_stopped();
        let rate = editor.shuttle_rate();
        let muted = editor.is_muted();
        let exporting = editor.is_exporting();
        let picking = self.pick_notice.is_showing();

        for button in &mut self.buttons {
            let inner = &mut button.inner;

            match inner.name {
                // Whichever of the two is the one worth pressing.
                "PlayButton" => inner.visible = stopped,
                "StopButton" => inner.visible = !stopped,

                // Which way it is going, on the two chips that mean the two directions.
                "ShuttleReverseButton" => inner.tint = (rate < 0).then_some(MOVING),
                "ShuttleForwardButton" => inner.tint = (rate > 0).then_some(MOVING),
                "SyncOverlayButton" => inner.enabled = editor.can_sync_overlay_audio(),

                "MuteButton" => {
                    inner.icon = if muted { icon::MUTED } else { icon::SOUND };
                    inner.label = if muted {
                        "Unmute the preview"
                    } else {
                        "Mute the preview"
                    };
                    inner.tint = muted.then_some(MUTED);
                }

                // One button for both, because there is only ever one export and it is the
                // button the user just pressed.
                "ExportButton" => {
                    inner.icon = if exporting { icon::STOP } else { icon::SAVE };
                    inner.label = if exporting {
                        "Stop the export"
                    } else {
                        "Save as"
                    };
                }

                "PickCancelButton" => inner.visible = picking,
                _ => {}
            }
        }
    }

    /// Tells the editor how much detail the picture on screen can actually show.
    ///
    /// **Snapped to an integer divisor**, and never below what is displayed. Following the
    /// pane exactly would rebuild every decoder and scaler context continuously while a
    /// window edge is being dragged; this way there are four possible sizes and a resize
    /// usually changes nothing at all.
    fn apply_preview_size(&mut self, editor: &mut Editor) {
        // The canvas rather than the output: a crop covering the whole timeline is delivered
        // at its own size, and the preview composites the picture that comes out.
        let (canvas_w, canvas_h) = editor.canvas_size();
        let pane = self.layout.preview;

        if canvas_w <= 0 || canvas_h <= 0 || pane.w <= 0.0 || pane.h <= 0.0 {
            return;
        }

        // The picture is fitted whole, so it fits the tighter of the two axes.
        let fit = (pane.w * self.scale / f64::from(canvas_w))
            .min(pane.h * self.scale / f64::from(canvas_h));

        if fit <= 0.0 {
            return;
        }

        let divisor = ((1.0 / fit).ceil() as i32).clamp(1, MAX_PREVIEW_DIVISOR);
        editor.set_render_size((canvas_w / divisor).max(1), (canvas_h / divisor).max(1));
    }

    // ---- named parts ---------------------------------------------------------------------

    /// What the status bar is saying.
    pub fn status_text<'a>(&'a self, editor: &'a Editor) -> &'a str {
        if self.pick_notice.is_showing() {
            return "Choose the file in BertBrowser — it is waiting in a tab of its own.";
        }

        self.note.as_deref().unwrap_or_else(|| editor.status())
    }

    /// Where a named part is and whether it is showing, for a capture or an assertion.
    pub fn node(&self, editor: &Editor, name: &str) -> Option<Node> {
        let layout = &self.layout;
        let shown = |rect| {
            Some(Node {
                rect,
                visible: true,
            })
        };
        // Not whether a frame is in hand: one is let go of for a moment whenever the preview
        // changes size, and the picture on screen stays up across that.
        let has_picture = editor.has_media();

        if let Some(button) = self
            .buttons
            .iter()
            .find(|button| !button.inner.name.is_empty() && button.inner.name == name)
        {
            return Some(Node {
                rect: button.inner.rect,
                visible: button.inner.visible,
            });
        }

        match name {
            "Toolbar" => shown(layout.toolbar),
            "PreviewPane" | "Placement" => shown(layout.preview),
            "PreviewImage" => Some(Node {
                rect: self.picture(editor),
                visible: has_picture,
            }),
            "EmptyHint" => Some(Node {
                rect: layout.preview,
                visible: !has_picture,
            }),
            "TransportRow" => shown(layout.transport),
            "ZoomControls" => shown(layout.zoom),
            "TransportControls" => shown(layout.cluster),
            "Timeline" => shown(layout.strip),
            "TimelineScroll" => Some(Node {
                rect: layout.scroll,
                visible: editor.is_zoomed(),
            }),
            "StatusLabel" => shown(layout.status),
            "RestoreToast" => Some(Node {
                rect: layout.preview,
                visible: self.toast.is_some(),
            }),
            "SettingsOverlay" => Some(Node {
                rect: layout.window,
                visible: self.settings_open,
            }),
            "Settings" => Some(Node {
                rect: self.settings.panel(),
                visible: self.settings_open,
            }),
            "OverlaySourceOverlay" => Some(Node {
                rect: layout.window,
                visible: self.card.open,
            }),
            "OverlaySourceCard" => Some(Node {
                rect: self.card.rect,
                visible: self.card.open,
            }),
            "OverlaySourceRange" => Some(Node {
                rect: self.card.rows[0],
                visible: self.card.open,
            }),
            "OverlaySourceSegment" => Some(Node {
                rect: self.card.rows[1],
                visible: self.card.open,
            }),
            "OverlaySourceFile" => Some(Node {
                rect: self.card.rows[2],
                visible: self.card.open,
            }),
            _ => None,
        }
    }

    /// Where the video sits in the window.
    fn picture(&self, editor: &Editor) -> Rect {
        let pane = self.layout.preview;
        self.placement.video_bounds(editor).offset(pane.x, pane.y)
    }

    /// How many physical pixels a unit is on the display the window is on.
    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// The strip's own coordinates, in the window's.
    pub fn strip_origin(&self) -> Point {
        Point::new(self.layout.strip.x, self.layout.strip.y)
    }

    /// The preview pane's own coordinates, in the window's.
    pub fn preview_origin(&self) -> Point {
        Point::new(self.layout.preview.x, self.layout.preview.y)
    }

    // ---- the pointer ---------------------------------------------------------------------

    fn button_at(&self, point: Point) -> Option<usize> {
        self.buttons
            .iter()
            .position(|button| button.inner.visible && button.inner.rect.contains(point))
    }

    fn card_row_at(&self, point: Point) -> Option<usize> {
        let enabled = [self.card.range_enabled, self.card.segment_enabled, true];
        (0..3).find(|&row| enabled[row] && self.card.rows[row].contains(point))
    }

    pub fn pointer_down(&mut self, editor: &mut Editor, point: Point) {
        self.pointer = point;
        self.hover = None;

        // Any click anywhere puts the restore notice away: a dismissal riding along on
        // whatever the click was actually for. Clicking the notice away and starting a crop
        // drag are the same gesture, and asking for two would make it a thing to get past.
        self.hide_toast();

        if self.settings_open {
            // The dimmed area around the screen closes it; the screen itself does not.
            if self.settings.panel().contains(point) {
                let outcome = self.settings.pointer_down(point);
                self.take_outcome(outcome);
            } else {
                self.hide_settings();
            }

            return;
        }

        if self.card.open {
            // A row pressed with the mouse is the same thing as the digit printed on it.
            if let Some(row) = self.card_row_at(point) {
                self.invoke(editor, CARD_INTENTS[row]);
            } else if !self.card.rect.contains(point) {
                self.invoke(editor, EditorIntent::Cancel);
            }

            return;
        }

        let layout = &self.layout;

        if let Some(index) = self.button_at(point) {
            self.capture = Capture::Button(index);
        } else if layout.strip.contains(point) {
            self.capture = Capture::Strip;
            self.strip.pointer_down(editor, local(layout.strip, point));
        } else if editor.is_zoomed() && layout.scroll.contains(point) {
            self.scroll_press(editor, point);
        } else if layout.preview.contains(point) && editor.is_placing() {
            self.capture = Capture::Placement;
            self.placement
                .pointer_down(editor, local(layout.preview, point));
        }
    }

    /// `snap_to_video` is Shift, read on every move rather than once at the press: a user
    /// reaches for it partway through a drag as readily as before one.
    pub fn pointer_move(&mut self, editor: &mut Editor, point: Point, snap_to_video: bool) {
        self.pointer = point;

        match self.capture {
            Capture::Strip => self
                .strip
                .pointer_move(editor, local(self.layout.strip, point)),
            Capture::Placement => {
                self.placement.pointer_move(
                    editor,
                    local(self.layout.preview, point),
                    snap_to_video,
                );
            }
            Capture::Thumb(grab) => self.scroll_drag(editor, point.x - grab),
            Capture::Button(_) => {}

            Capture::Nothing => {
                if self.settings_open {
                    self.settings.pointer_move(point);
                    return;
                }

                // The strip's hover is its own business, and it needs moves to follow it.
                if self.layout.strip.contains(point) && !self.card.open {
                    self.strip
                        .pointer_move(editor, local(self.layout.strip, point));
                }

                let over = if self.card.open {
                    None
                } else {
                    self.button_at(point)
                };

                if over != self.hover.map(|(index, _)| index) {
                    self.hover = over.map(|index| (index, Instant::now()));
                }
            }
        }
    }

    pub fn pointer_up(&mut self, editor: &mut Editor, point: Point) {
        self.pointer = point;

        match std::mem::replace(&mut self.capture, Capture::Nothing) {
            Capture::Strip => self.strip.pointer_up(editor),
            Capture::Placement => self.placement.pointer_up(),
            Capture::Thumb(_) | Capture::Nothing => {}

            // A press is a press on the button it ends over, so dragging off one is the way
            // to think better of it.
            Capture::Button(index) => {
                let button = &self.buttons[index].inner;

                if button.enabled && button.rect.contains(point) {
                    self.press_button(editor, index);
                }
            }
        }
    }

    /// The pointer left the window.
    pub fn pointer_leave(&mut self) {
        self.pointer = Point::new(-1.0, -1.0);
        self.hover = None;
        self.settings.pointer_move(self.pointer);
    }

    pub fn wheel(&mut self, editor: &mut Editor, point: Point, delta: i32) {
        if self.settings_open {
            self.settings.wheel(delta);
        } else if !self.card.open && self.layout.strip.contains(point) {
            self.strip
                .wheel(editor, local(self.layout.strip, point), delta);
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.capture != Capture::Nothing
    }

    pub fn cursor(&self, editor: &Editor, point: Point) -> Cursor {
        if self.settings_open {
            return if self.settings.is_over_control(point) {
                Cursor::Hand
            } else {
                Cursor::Arrow
            };
        }

        if self.card.open {
            return if self.card_row_at(point).is_some() {
                Cursor::Hand
            } else {
                Cursor::Arrow
            };
        }

        let layout = &self.layout;

        if matches!(self.capture, Capture::Nothing | Capture::Button(_))
            && self.button_at(point).is_some()
        {
            return Cursor::Hand;
        }

        if layout.strip.contains(point) || self.capture == Capture::Strip {
            return match self.strip.hover(editor, local(layout.strip, point)) {
                StripHover::Nothing => Cursor::Arrow,
                StripHover::Grab => Cursor::Move,
                StripHover::Trim => Cursor::SizeWestEast,
            };
        }

        if editor.is_placing()
            && (layout.preview.contains(point) || self.capture == Capture::Placement)
        {
            return match self.placement.hover(editor, local(layout.preview, point)) {
                RectHover::Draw => Cursor::Cross,
                RectHover::Move => Cursor::Move,
                RectHover::ResizeDown => Cursor::SizeDown,
                RectHover::ResizeUp => Cursor::SizeUp,
                RectHover::StretchHorizontal => Cursor::SizeWestEast,
                RectHover::StretchVertical => Cursor::SizeNorthSouth,
            };
        }

        Cursor::Arrow
    }

    // ---- the scrollbar -------------------------------------------------------------------

    /// Where the thumb is: the fraction of the recording on screen, at the place it is.
    fn thumb(&self, editor: &Editor) -> Rect {
        let groove = self.layout.scroll.inflate(-1.0);
        let total = (editor.max_visible_start() + editor.visible_length()).max(1) as f64;
        let width = (groove.w * editor.visible_length() as f64 / total)
            .max(16.0)
            .min(groove.w);
        let travel = groove.w - width;
        let at = if editor.max_visible_start() > 0 {
            editor.visible_start() as f64 / editor.max_visible_start() as f64
        } else {
            0.0
        };

        Rect::new(groove.x + (travel * at), groove.y, width, groove.h)
    }

    fn scroll_press(&mut self, editor: &mut Editor, point: Point) {
        let thumb = self.thumb(editor);

        if thumb.contains(point) {
            self.capture = Capture::Thumb(point.x - thumb.x);
            return;
        }

        // A page is a screenful less the margin following the playhead keeps, so clicking
        // the groove lands where paging with the playhead would.
        let page = (editor.visible_length() - (editor.visible_length() / 8)).max(1);
        let direction = if point.x < thumb.x { -1 } else { 1 };

        editor.scroll_to(editor.visible_start() + (direction * page));
    }

    /// The one gesture that moves the strip's window without moving the playhead.
    fn scroll_drag(&mut self, editor: &mut Editor, thumb_x: f64) {
        let groove = self.layout.scroll.inflate(-1.0);
        let travel = groove.w - self.thumb(editor).w;

        if travel <= 0.0 {
            return;
        }

        let at = ((thumb_x - groove.x) / travel).clamp(0.0, 1.0);
        editor.scroll_to((at * editor.max_visible_start() as f64).round() as i64);
    }

    // ---- painting ------------------------------------------------------------------------

    pub fn paint(&mut self, editor: &Editor, measurer: &dyn TextMeasurer, scene: &mut Scene) {
        let window = self.layout.window;
        self.arrange(editor, measurer, window.w, window.h);

        let layout = self.layout.clone();
        scene.fill_rect(window, theme::WINDOW);

        // Toolbar.
        scene.fill_rect(layout.toolbar, theme::BAR);
        scene.fill_rect(
            Rect::new(0.0, TOOLBAR_HEIGHT - 1.0, window.w, 1.0),
            theme::BAR_EDGE,
        );

        for &divider in &layout.dividers {
            scene.fill_rect(divider, theme::DIVIDER);
        }

        // Preview: the picture, or the keys a new user needs first.
        scene.fill_rect(layout.preview, theme::PREVIEW);

        if editor.has_media() {
            scene.video(self.picture(editor));
        } else {
            let (_, height) = measurer.measure(
                &self.hint,
                theme::ui(14.0),
                Some(layout.preview.w),
                Some(24.0),
            );
            let hint = Rect::new(
                layout.preview.x,
                layout.preview.y + ((layout.preview.h - height) / 2.0),
                layout.preview.w,
                height,
            );
            scene.paragraph(
                self.hint.as_str(),
                theme::ui(14.0),
                theme::HINT_TEXT,
                hint,
                Align::Centre,
                Some(24.0),
            );
        }

        scene.draws.push(crate::scene::Draw::PushClip {
            rect: layout.preview,
        });
        scene.within(layout.preview, |scene| self.placement.paint(editor, scene));
        self.paint_toast(measurer, scene);
        scene.draws.push(crate::scene::Draw::Pop);

        // Transport readout: where you are, what is marked, and how fast it is going.
        let row = layout.transport;
        let timecode = editor.timecode_text();
        let (timecode_w, _) = measurer.measure(&timecode, theme::mono(15.0), None, None);
        line(
            scene,
            measurer,
            &timecode,
            theme::mono(15.0),
            theme::MONO_TEXT,
            row,
            Align::Start,
        );

        let selection_x = row.x + timecode_w.ceil() + 20.0;
        let selection = Rect::new(
            selection_x,
            row.y,
            (layout.zoom.x - 12.0 - selection_x).max(0.0),
            row.h,
        );
        line(
            scene,
            measurer,
            &editor.selection_text(),
            theme::ui(12.0),
            theme::STATUS_TEXT,
            selection,
            Align::Start,
        );

        let speed_x = layout.cluster.right() + 12.0;
        let speed = Rect::new(speed_x, row.y, (row.right() - speed_x).max(0.0), row.h);
        line(
            scene,
            measurer,
            &editor.transport_text(),
            theme::ui(12.0),
            theme::STATUS_TEXT,
            speed,
            Align::End,
        );

        // The strip, and under it the one thing that can move its window without moving the
        // playhead. Its ten pixels are kept whether or not there is anything to scroll.
        scene.within(layout.strip, |scene| self.strip.paint(editor, scene));

        if editor.is_zoomed() {
            let thumb = self.thumb(editor);
            let lit = thumb.contains(self.pointer) || matches!(self.capture, Capture::Thumb(_));

            scene.round_rect(
                layout.scroll,
                5.0,
                Some(Fill::Solid(theme::SCROLL_GROOVE)),
                None,
            );
            scene.round_rect(
                thumb,
                4.0,
                Some(Fill::Solid(if lit {
                    theme::SCROLL_THUMB_HOVER
                } else {
                    theme::SCROLL_THUMB
                })),
                None,
            );
        }

        // Status bar.
        scene.fill_rect(layout.status, theme::BAR);

        let cancel = self
            .buttons
            .iter()
            .find(|button| button.group == Group::Status && button.inner.visible);
        let status_right = cancel.map_or(layout.status.right() - 12.0, |button| {
            button.inner.rect.x - 12.0
        });
        let status = Rect::new(
            12.0,
            layout.status.y,
            (status_right - 12.0).max(0.0),
            layout.status.h,
        );
        line(
            scene,
            measurer,
            self.status_text(editor),
            theme::ui(12.0),
            theme::STATUS_TEXT,
            status,
            Align::Start,
        );

        let modal = self.settings_open || self.card.open;
        let pressed = match self.capture {
            Capture::Button(index) => Some(index),
            _ => None,
        };

        for (index, button) in self.buttons.iter().enumerate() {
            let hover = !modal
                && button.inner.rect.contains(self.pointer)
                && pressed.is_none_or(|held| held == index);

            button
                .inner
                .paint(scene, measurer, hover, pressed == Some(index));
        }

        if self.settings_open {
            let (opacity, lift) = self.settings_entrance.at(160.0, 260.0, 18.0);

            scene.fill_rect(window, theme::BACKDROP);
            scene.faded(opacity, |scene| {
                self.settings.paint(scene, measurer, window, lift)
            });
        }

        if self.card.open {
            scene.fill_rect(window, theme::BACKDROP);
            self.paint_card(measurer, scene);
        }

        // The tooltip still shows on a disabled button — the question a greyed button raises
        // is why, and this is the only place the answer is written.
        if !modal
            && pressed.is_none()
            && let Some((index, since)) = self.hover
            && since.elapsed() >= TIP_DELAY
        {
            let button = &self.buttons[index].inner;

            if button.style != Style::Plain {
                let gesture = match button.action {
                    Action::Intent(intent) => self.gesture(intent),
                    _ => String::new(),
                };

                ShortcutTip {
                    name: button.label.to_owned(),
                    gesture,
                    detail: button.help.to_owned(),
                }
                .paint(scene, measurer, button.rect, window);
            }
        }
    }

    /// Says out loud that this video came back with the edits made to it last time — over the
    /// picture, where the eye already is, rather than only at the very bottom of the window.
    fn paint_toast(&mut self, measurer: &dyn TextMeasurer, scene: &mut Scene) {
        let Some(toast) = &self.toast else { return };

        let (mut opacity, lift) = toast.entrance.at(170.0, 260.0, 14.0);

        if let Some(leaving) = toast.leaving {
            let gone = leaving.elapsed().as_secs_f64() * 1000.0 / TOAST_FADE_OUT;

            if gone >= 1.0 {
                self.toast = None;
                return;
            }

            opacity = 1.0 - gone;
        }

        // The undo key can have been moved, or taken off the keyboard entirely, in which
        // case the notice offers the only other way out of it rather than naming a key that
        // does nothing.
        let undo = self.gesture(EditorIntent::Undo);
        let hint = if undo.is_empty() {
            "Click anywhere to dismiss — or use Reset to start over."
        } else {
            "discards them · click anywhere to dismiss"
        };

        let pane = self.layout.preview;
        let title_font = theme::ui_semibold(12.5);
        let hint_font = theme::ui(11.5);
        let (title_w, title_h) = measurer.measure(&toast.title, title_font, None, None);
        let (hint_w, hint_h) = measurer.measure(hint, hint_font, None, None);
        let cap = (!undo.is_empty()).then(|| KeyCap::size(measurer, &undo));
        let second_w = cap.map_or(0.0, |(w, _)| w + 9.0) + hint_w.ceil();
        let second_h = hint_h.max(cap.map_or(0.0, |(_, h)| h));

        let max_w = (pane.w - 32.0).max(0.0);
        let text_w = title_w
            .ceil()
            .max(second_w)
            .min((max_w - 32.0 - CARD_ICON - 12.0).max(0.0));
        let width = 32.0 + CARD_ICON + 12.0 + text_w;
        let height = 24.0 + title_h.ceil() + 6.0 + second_h;
        let rect = Rect::new(
            pane.x + ((pane.w - width) / 2.0).floor(),
            pane.bottom() - 20.0 - height + lift,
            width,
            height,
        );

        scene.faded(opacity, |scene| {
            scene.round_rect(
                rect,
                9.0,
                Some(Fill::Solid(theme::TOAST)),
                Some(Stroke {
                    color: theme::TOAST_EDGE,
                    width: 1.0,
                }),
            );
            scene.icon(
                icon::UNDO,
                Rect::new(rect.x + 16.0, rect.y + 12.0, CARD_ICON, CARD_ICON),
                theme::TOAST_ICON,
            );

            let left = rect.x + 16.0 + CARD_ICON + 12.0;
            scene.text(
                toast.title.as_str(),
                title_font,
                theme::TITLE_TEXT,
                Rect::new(left, rect.y + 12.0, text_w, title_h),
                Align::Start,
            );

            let second = Rect::new(left, rect.y + 12.0 + title_h.ceil() + 6.0, text_w, second_h);
            let mut x = second.x;

            if let Some((cap_w, cap_h)) = cap {
                KeyCap::paint(
                    scene,
                    measurer,
                    &undo,
                    Point::new(x, second.y + ((second_h - cap_h) / 2.0)),
                    None,
                );
                x += cap_w + 9.0;
            }

            line(
                scene,
                measurer,
                hint,
                hint_font,
                theme::SUBTLE_TEXT,
                Rect::new(x, second.y, second.right() - x, second_h),
                Align::Start,
            );
        });
    }

    /// What to overlay, asked before where it goes. Three rows, and each says what it will
    /// take.
    fn paint_card(&mut self, measurer: &dyn TextMeasurer, scene: &mut Scene) {
        const LEAD: &str = "Pick the clip. You choose where it goes next, by moving the playhead.";
        const FILE: &str = "Choose a file and overlay the whole of it — a second camera's take.";

        let window = self.layout.window;
        let (opacity, lift) = self.card.entrance.at(160.0, 260.0, 18.0);

        let rows: [(&str, &str, &str, bool); 3] = [
            (
                "1",
                "The marked range",
                &self.card.range_detail,
                self.card.range_enabled,
            ),
            (
                "2",
                "The selected segment",
                &self.card.segment_detail,
                self.card.segment_enabled,
            ),
            ("3", "A video file", FILE, true),
        ];

        let title_font = theme::ui_bold(23.0);
        let lead_font = theme::ui(13.0);
        let row_title = theme::ui_semibold(14.0);
        let row_body = theme::ui(12.0);
        let foot_font = theme::ui(12.0);

        let (_, title_h) = measurer.measure("Overlay what?", title_font, None, None);
        let (lead_w, lead_h) = measurer.measure(LEAD, lead_font, None, None);
        let (cap_w, cap_h) = KeyCap::size(measurer, "1");
        let (_, row_title_h) = measurer.measure("Ag", row_title, None, None);
        let (_, foot_h) = measurer.measure("Esc cancels", foot_font, None, None);

        // As wide as what it says, up to a measure and to the window.
        let widest_body = rows
            .iter()
            .map(|row| measurer.measure(row.2, row_body, None, None).0)
            .fold(0.0, f64::max);
        let wanted = (22.0 + lead_w)
            .max(34.0 + cap_w + 14.0 + widest_body)
            .ceil()
            + 62.0;
        let width = wanted.min(620.0).min((window.w - 56.0).max(0.0));
        let inner_w = (width - 62.0).max(0.0);
        let body_w = (inner_w - 34.0 - cap_w - 14.0).max(0.0);

        let row_heights: Vec<f64> = rows
            .iter()
            .map(|row| {
                let (_, body_h) = measurer.measure(row.2, row_body, Some(body_w), Some(18.0));
                34.0 + (row_title_h.ceil() + 4.0 + body_h).max(cap_h)
            })
            .collect();

        let height = 2.0
            + 26.0
            + title_h.ceil()
            + 4.0
            + lead_h.ceil()
            + 18.0
            + row_heights.iter().map(|h| h + 8.0).sum::<f64>()
            + 14.0
            + foot_h.ceil()
            + 24.0;

        let rect = Rect::new(
            window.x + ((window.w - width) / 2.0).floor(),
            window.y + ((window.h - height) / 2.0).floor() + lift,
            width,
            height,
        );
        self.card.rect = rect;

        let left = rect.x + 31.0;
        let mut y = rect.y + 27.0;
        let mut row_rects = [Rect::default(); 3];
        let pointer = self.pointer;

        scene.faded(opacity, |scene| {
            scene.round_rect(
                rect,
                14.0,
                Some(Fill::Sheen {
                    from: theme::PANEL_TOP,
                    to: theme::PANEL_BOTTOM,
                }),
                Some(Stroke {
                    color: theme::PANEL_EDGE,
                    width: 1.0,
                }),
            );

            scene.fill_ellipse(
                Point::new(left + 5.5, y + (title_h / 2.0)),
                5.5,
                5.5,
                theme::OVERLAY,
            );
            scene.text(
                "Overlay what?",
                title_font,
                theme::HEADLINE_TEXT,
                Rect::new(left + 22.0, y, inner_w - 22.0, title_h),
                Align::Start,
            );
            y += title_h.ceil() + 4.0;

            scene.text(
                LEAD,
                lead_font,
                theme::LEAD_TEXT,
                Rect::new(left + 22.0, y, inner_w - 22.0, lead_h),
                Align::Start,
            );
            y += lead_h.ceil() + 18.0;

            for (index, (digit, title, body, enabled)) in rows.into_iter().enumerate() {
                let row = Rect::new(left, y, inner_w, row_heights[index]);
                row_rects[index] = row;

                let lit = enabled && row.contains(pointer);
                let (ground, edge) = if lit {
                    (theme::CARD_HOVER, theme::CARD_HOVER_EDGE)
                } else {
                    (theme::CARD, theme::CARD_EDGE)
                };

                // A row that cannot be taken says why rather than going quiet.
                scene.faded(if enabled { 1.0 } else { 0.38 }, |scene| {
                    scene.round_rect(
                        row,
                        10.0,
                        Some(Fill::Solid(ground)),
                        Some(Stroke {
                            color: edge,
                            width: 1.0,
                        }),
                    );

                    let cap_at = Point::new(row.x + 17.0, row.y + ((row.h - cap_h) / 2.0));
                    KeyCap::paint(scene, measurer, digit, cap_at, None);

                    let text_x = row.x + 17.0 + cap_w + 14.0;
                    scene.text(
                        title,
                        row_title,
                        theme::TITLE_TEXT,
                        Rect::new(text_x, row.y + 17.0, body_w, row_title_h),
                        Align::Start,
                    );
                    scene.paragraph(
                        body,
                        row_body,
                        theme::BODY_TEXT,
                        Rect::new(
                            text_x,
                            row.y + 17.0 + row_title_h.ceil() + 4.0,
                            body_w,
                            row.h - 34.0,
                        ),
                        Align::Start,
                        Some(18.0),
                    );
                });

                y += row.h + 8.0;
            }

            y += 14.0;
            scene.text(
                "Esc cancels",
                foot_font,
                theme::FOOT_TEXT,
                Rect::new(left, y, inner_w, foot_h),
                Align::Centre,
            );
        });

        self.card.rows = row_rects;
    }
}

fn local(bounds: Rect, point: Point) -> Point {
    Point::new(point.x - bounds.x, point.y - bounds.y)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Toolbar,
    ToolbarEnd,
    Zoom,
    Transport,
    Status,
}

struct Placed {
    inner: Button,
    group: Group,
    divider_before: bool,

    /// Extra space before it in its row, where it is set apart from its neighbours.
    lead: f64,
}

/// Every button in the window. Each is the same action the keyboard reaches, dispatched
/// through the same intent, so the two can never drift apart.
///
/// The three operations carry the colour they are drawn in on the timeline, so the button
/// and the thing it made are the same colour on screen. Everything else stays neutral; a
/// toolbar where everything is accented has no accent.
fn buttons() -> Vec<Placed> {
    use EditorIntent as I;

    const STEP: &str = "One frame at a time, so you can mark exactly where you meant to.";

    let place = |group, inner| Placed {
        inner,
        group,
        divider_before: false,
        lead: 0.0,
    };
    let tool = |icon, intent, label| {
        place(
            Group::Toolbar,
            Button::intent(Style::Icon, icon, intent, label),
        )
    };
    let chip = |icon, intent, label| {
        place(
            Group::Transport,
            Button::intent(Style::Transport, icon, intent, label),
        )
    };
    let zoom = |icon, intent, label| {
        place(
            Group::Zoom,
            Button::intent(Style::Transport, icon, intent, label),
        )
    };
    let after_divider = |mut placed: Placed| {
        placed.divider_before = true;
        placed
    };
    let with = |mut placed: Placed, change: fn(Button) -> Button| {
        placed.inner = change(placed.inner);
        placed
    };

    let mut mute = with(chip(icon::SOUND, I::ToggleMute, "Mute the preview"), |b| {
        b.named("MuteButton")
            .help("Monitoring only — it does not change the exported file.")
    });
    mute.lead = 13.0;

    vec![
        // Getting a video in and getting one out lead the row, in that order. The only
        // button here with words in it.
        with(
            place(
                Group::Toolbar,
                Button::intent(Style::TextIcon, icon::ADD, I::AppendSource, "Add video"),
            ),
            |b| {
                b.help("Opens a video, or joins one onto the end of the timeline if you already have one.")
            },
        ),
        with(tool(icon::SAVE, I::Export, "Save as"), |b| {
            b.named("ExportButton").help(
                "Write the edited video out to a new file, on the fast path where it can. Your original is never touched.",
            )
        }),
        // Closing goes next to opening and saving, because it belongs to the same question —
        // which video is in this window.
        with(
            place(
                Group::Toolbar,
                Button::new(
                    Style::Danger,
                    icon::CLEAR,
                    Action::Clear,
                    "Close everything",
                ),
            ),
            |b| {
                b.named("ClearButton").help(
                "Empties the window and lets go of the video files, so you can move, rename or delete them. It asks first, and your edits come back if you open the same video again.",
            )
            },
        ),
        // Stepping is what you do before marking: land on the frame, then mark it. They lead
        // the group for that reason, and stay neutral: the marks are the accented pair.
        after_divider(with(
            tool(icon::STEP_BACK, I::StepBack, "Back one frame"),
            |b| b.help(STEP),
        )),
        with(
            tool(icon::STEP_FORWARD, I::StepForward, "Forward one frame"),
            |b| b.help(STEP),
        ),
        with(tool(icon::MARK_IN, I::MarkIn, "Mark in"), |b| {
            b.tint(theme::MARK)
                .help("Start of the range you are about to cut, crop or cover.")
        }),
        with(tool(icon::MARK_OUT, I::MarkOut, "Mark out"), |b| {
            b.tint(theme::MARK)
                .help("End of the range. The strip lights up blue between the two.")
        }),
        after_divider(with(
            tool(icon::RIPPLE_DELETE, I::RippleDelete, "Ripple delete"),
            |b| {
                b.tint(theme::DELETE)
                    .help("Cut the marked range out and close the gap behind it.")
            },
        )),
        with(tool(icon::SPLIT, I::SplitAtPlayhead, "Split"), |b| {
            b.help("Break the timeline in two at the playhead.")
        }),
        with(tool(icon::CROP, I::BeginCrop, "Crop and zoom"), |b| {
            b.tint(theme::CROP).help(
                "Zoom the marked range to a box you draw. With nothing marked, the whole video.",
            )
        }),
        with(
            tool(icon::OVERLAY, I::BeginOverlay, "Overlay a clip"),
            |b| {
                b.tint(theme::OVERLAY).help(
                    "Picture-in-picture — asks what to overlay, then you aim it with the playhead.",
                )
            },
        ),
        // The second half of the same job, and disabled until there is a clip for it to move.
        with(
            tool(
                icon::SYNC_AUDIO,
                I::SyncOverlayAudio,
                "Sync overlay by sound",
            ),
            |b| {
                b.named("SyncOverlayButton").tint(theme::OVERLAY).help(
                "Line the overlay up with the base track by what the two of them heard. Needs an overlay being placed, or one under the playhead.",
            )
            },
        ),
        after_divider(with(tool(icon::UNDO, I::Undo, "Undo"), |b| {
            b.help("200 levels deep, including a reset.")
        })),
        tool(icon::REDO, I::Redo, "Redo"),
        with(
            place(
                Group::ToolbarEnd,
                Button::new(
                    Style::Danger,
                    icon::RESET,
                    Action::Reset,
                    "Reset everything",
                ),
            ),
            |b| {
                b.named("ResetButton").help(
                    "Discard every edit and go back to the video as you opened it. It asks first.",
                )
            },
        ),
        with(
            place(
                Group::ToolbarEnd,
                Button::intent(Style::Icon, icon::SETTINGS, I::ToggleSettings, "Settings"),
            ),
            |b| b.help("Change what the keys do."),
        ),
        // Not transport: those move the playhead and these change only how much of the
        // timeline you can see at once.
        with(zoom(icon::ZOOM_OUT, I::ZoomOut, "Zoom out"), |b| {
            b.help("Shows more of the timeline.")
        }),
        with(
            zoom(icon::ZOOM_TO_FIT, I::ZoomToFit, "Fit the whole timeline"),
            |b| b.help("Back to showing all of it."),
        ),
        with(zoom(icon::ZOOM_IN, I::ZoomIn, "Zoom in"), |b| {
            b.help("Or the wheel, over the strip.")
        }),
        chip(icon::GO_TO_START, I::GoToStart, "Go to start"),
        with(
            chip(icon::SHUTTLE_REVERSE, I::ShuttleReverse, "Shuttle reverse"),
            |b| {
                b.named("ShuttleReverseButton")
                    .help("Runs backwards. Again for 2x, 4x, 8x.")
            },
        ),
        chip(icon::STEP_BACK, I::StepBack, "Back one frame"),
        place(
            Group::Transport,
            Button::intent(Style::Primary, icon::PLAY, I::PlayPause, "Play")
                .named("PlayButton")
                .tint(theme::OVERLAY),
        ),
        place(
            Group::Transport,
            Button::intent(Style::Primary, icon::STOP, I::Stop, "Stop")
                .named("StopButton")
                .tint(theme::DELETE),
        ),
        chip(icon::STEP_FORWARD, I::StepForward, "Forward one frame"),
        with(
            chip(icon::SHUTTLE_FORWARD, I::ShuttleForward, "Shuttle forward"),
            |b| {
                b.named("ShuttleForwardButton")
                    .help("Again for 2x, 4x, 8x.")
            },
        ),
        chip(icon::GO_TO_END, I::GoToEnd, "Go to end"),
        // Set apart from the seven navigation chips, because it is not one of them: those
        // move the playhead, this changes only what you hear.
        mute,
        place(
            Group::Status,
            Button::new(Style::Plain, "", Action::PickCancel, "Cancel").named("PickCancelButton"),
        ),
    ]
}
