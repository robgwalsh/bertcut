//! The keyboard map, as data.
//!
//! Bindings follow Premiere and Resolve conventions where one exists, so muscle memory
//! transfers. Where this editor differs, it differs deliberately: ripple delete is bound to
//! a bare `X` as well as the conventional `Shift+Delete`, because it is the overwhelming
//! majority of keystrokes in this tool and must be reachable without leaving the J-K-L home
//! position. Crop gets a bare `C`, which is free precisely because BertCut has no razor
//! tool — a case where removing a feature bought ergonomics.
//!
//! There is no Ctrl+S. Autosave is the contract, and a Save key would imply it isn't. The
//! toolbar's Save as is a different thing wearing a familiar icon — it writes a finished
//! video out, and never touches the file you opened — and it stays on Ctrl+E for that
//! reason.
//!
//! This map is the *defaults*. What the app actually dispatches against is a
//! [`KeyBindings`] built from it, which layers the user's own choices from the Controls
//! page on top — so everything below is a starting point rather than a fact.

use std::ops::{BitAnd, BitOr, Not};
use std::sync::LazyLock;

use super::KeyBindings;

named_enum! {
    /// Keys BertCut binds, independent of any UI framework. The window translates virtual
    /// keys into these at the edge.
    ///
    /// The whole keyboard is listed, not just the keys the defaults use: every one of these
    /// is a key the user can rebind an action onto from the Controls page, and a key missing
    /// here is a key that silently does nothing when they press it.
    pub enum EditorKey {
        None,
        Space, Left, Right, Up, Down, Home, End, Enter, Escape, Delete, Insert, Tab, PageUp, PageDown,
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
        D0, D1, D2, D3, D4, D5, D6, D7, D8, D9,
        F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12,
        Minus, Equals, Backslash, Comma, Period, Semicolon, Quote, LeftBracket, RightBracket, Slash, Backtick,
    }
}

/// Which of Shift, Control and Alt are held. A set of flags; its bits are part of a slot's
/// stored id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct EditorModifiers(u8);

impl EditorModifiers {
    pub const NONE: EditorModifiers = EditorModifiers(0);
    pub const SHIFT: EditorModifiers = EditorModifiers(1);
    pub const CONTROL: EditorModifiers = EditorModifiers(2);
    pub const ALT: EditorModifiers = EditorModifiers(4);

    pub const fn bits(self) -> u8 {
        self.0
    }

    /// The flags in `bits`; bits that name no modifier are dropped.
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits & 7)
    }

    pub const fn contains(self, other: EditorModifiers) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for EditorModifiers {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitAnd for EditorModifiers {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl Not for EditorModifiers {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0 & 7)
    }
}

named_enum! {
    /// What the editor is currently doing, which changes what some keys mean.
    pub enum EditorMode {
        Normal,

        /// Dragging a crop rectangle; arrows nudge it and Enter commits.
        Crop,

        /// Placing a picture-in-picture overlay.
        Overlay,

        /// Choosing which part of its own picture a pending overlay shows.
        ///
        /// The other half of `Overlay`, and the reason the two are separate modes rather
        /// than one: that one asks where the clip lands, this one asks what is in it. The
        /// canvas here is the *footage* the clip reads rather than the frame it lands on, so
        /// the box drawn is in the source's own pixels and reaches ffmpeg's crop filter with
        /// nothing to map.
        OverlayCrop,

        /// Choosing what a new overlay will show, before there is anything to position.
        ///
        /// A mode rather than a panel that quietly swallows keystrokes, so the card's keys
        /// resolve through the same map as every other key: they are rebindable, they appear
        /// on the Controls page, and a scripted run presses them exactly as a user does. It
        /// is deliberately not a *placement* mode — the editor's `is_placing` asks for the
        /// two by name because there is no rectangle to move here yet.
        OverlaySource,
    }
}

named_enum! {
    /// An action the user asked for, resolved from a keystroke.
    pub enum EditorIntent {
        None,
        PlayPause, ShuttleForward, ShuttleReverse, Stop,

        /// Play the marked range over and over instead of running past it.
        ///
        /// The gesture for judging a cut point: mark roughly, watch the seam a few times,
        /// move a mark a frame, watch again. Without it every pass costs a manual seek back,
        /// which is long enough to lose the thing being judged.
        ToggleLoop,
        StepBack, StepForward, StepBackSecond, StepForwardSecond,
        PreviousEdit, NextEdit, GoToStart, GoToEnd,
        MarkIn, MarkOut, ClearMarks,

        /// Move the out-point onto the next keyframe, so a cut-only edit can be stream-copied.
        ///
        /// The out-point and not the in-point. A ripple delete of [in, out) leaves segments
        /// starting at 0 and at `out`, and frame 0 is always a keyframe — so `out` is the
        /// only boundary that decides whether the export can copy the video instead of
        /// re-encoding it. Snapping the in-point would look symmetrical and buy nothing.
        SnapMarksToKeyframes,
        RippleDelete, SplitAtPlayhead,
        BeginCrop, ClearCropAtPlayhead,
        BeginOverlay, RemoveOverlayAtPlayhead,

        /// Remove whatever is picked out on the timeline: a base segment ripples away, an
        /// overlay comes off the top.
        ///
        /// Separate from `RemoveOverlayAtPlayhead`, which means one specific thing and goes
        /// on saying it. This one is the delete key: what it removes depends on what is
        /// selected, which is the only way one key can serve two kinds of clip.
        DeleteSelection,

        /// No longer bound and no longer acted on: the export mixes the base track's audio
        /// and only that, so muting an overlay never changed anything. `ToggleMute` took its
        /// key and does something a user can hear.
        ///
        /// The value stays because a clip still carries the flag. A customization stored
        /// against the old slot is dropped as an unknown id, which is the same thing that
        /// happens to any binding whose default disappears.
        ToggleOverlayMute,

        /// Silence the preview. Monitoring only — it does not change the export.
        ToggleMute,
        Commit, Cancel,
        NudgeLeft, NudgeRight, NudgeUp, NudgeDown,

        /// Resize the pending rectangle: one pair of keys rather than four. An overlay's box
        /// keeps the ratio of the picture going into it; a crop is free-shaped, and both of
        /// its edges scale together.
        Grow, Shrink,

        /// Take the region drawn in crop mode and lay it back over the video instead of
        /// cropping to it — the same rectangle, answering the other question it could have
        /// answered.
        ///
        /// It hands over to `EditorMode::Overlay` rather than committing anything, so the
        /// where is still asked separately from the what: the region is now the clip's
        /// content, and the box that follows is where on the frame it lands.
        OverlayRegion,

        /// Crop what a pending overlay shows, rather than what it lands on.
        ///
        /// The mirror of `OverlayRegion`, entered from the other end. That one starts from a
        /// rectangle and asks what to do with it; this one starts from a clip already chosen
        /// and asks for the rectangle it never had. Content picked off the source card
        /// arrives whole, and a clip that shows the whole of a 4:3 recording cannot be laid
        /// over the video as a square without this.
        CropOverlayContent,

        SnapTopLeft, SnapTopRight, SnapBottomLeft, SnapBottomRight, SnapCenter,

        /// What a new overlay will show. The three answers the source card offers.
        ///
        /// Content only: none of them says where the clip goes, which is the playhead's job
        /// from the moment one of these is chosen. `ChooseOverlayFile` asks for a file and is
        /// therefore handled by the window rather than the editor, alongside `ImportSource`.
        ChooseOverlayMarkedRange, ChooseOverlaySegment, ChooseOverlayFile,

        /// No longer bound: these slid a pending overlay's source in-point, which is the one
        /// thing positioning a clip must not change now that its content is chosen up front
        /// rather than inferred. A committed clip is still synced by `SyncOverlayAudio`, and
        /// still trimmed by its edges on the strip.
        TrimOverlayBack, TrimOverlayForward,

        /// Find that same alignment automatically, by correlating the overlay's audio
        /// against the base track's underneath it.
        SyncOverlayAudio,

        /// Take the best alignment the correlation found, then the next one, whether or not
        /// it was confident enough to apply on its own.
        ///
        /// The escape hatch for `SyncOverlayAudio`. A sync that refuses is being honest — a
        /// clip silently jumped to the wrong place is worse than one that did not move — but
        /// a refusal the user cannot argue with is indistinguishable from a feature that
        /// does not work. This says "I can see it, take it", and pressing it again walks
        /// down the rest of what was found, which is the answer when the best guess was the
        /// wrong one.
        TakeNextAudioMatch,

        Undo, Redo,
        OpenFile, ImportSource, Export,

        /// Write the frame under the playhead out as a PNG.
        ///
        /// Handled by the window rather than the editor, alongside the other intents that
        /// need a file picker. The picture it saves is the composited one at its delivered
        /// size, not the preview's.
        SaveFrame,

        /// Add a video to the end of the base track, as opposed to importing one to overlay.
        AppendSource,

        ZoomIn, ZoomOut, ZoomToFit,
        ToggleSettings,
    }
}

/// One binding, for both dispatch and the Controls page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyBinding {
    pub key: EditorKey,
    pub modifiers: EditorModifiers,
    pub mode: EditorMode,
    pub intent: EditorIntent,
    pub description: &'static str,
}

const fn bind(
    key: EditorKey,
    modifiers: EditorModifiers,
    mode: EditorMode,
    intent: EditorIntent,
    description: &'static str,
) -> KeyBinding {
    KeyBinding {
        key,
        modifiers,
        mode,
        intent,
        description,
    }
}

/// The bindings BertCut ships with, before any customization.
pub fn bindings() -> &'static [KeyBinding] {
    &BINDINGS
}

static BINDINGS: LazyLock<Vec<KeyBinding>> = LazyLock::new(|| {
    use EditorIntent as I;
    use EditorKey as K;
    use EditorMode as M;

    const NONE: EditorModifiers = EditorModifiers::NONE;
    const SHIFT: EditorModifiers = EditorModifiers::SHIFT;
    const CONTROL: EditorModifiers = EditorModifiers::CONTROL;

    let mut b = vec![
        // Playback and navigation
        bind(K::Space, NONE, M::Normal, I::PlayPause, "Play / pause"),
        // Shift+Space, next to the key it modifies. Free, and it reads as "play, but round
        // and round" rather than as a mode of its own.
        bind(
            K::Space,
            SHIFT,
            M::Normal,
            I::ToggleLoop,
            "Loop the marked range",
        ),
        bind(
            K::L,
            NONE,
            M::Normal,
            I::ShuttleForward,
            "Shuttle forward (press again for 2x, 4x, 8x)",
        ),
        bind(K::J, NONE, M::Normal, I::ShuttleReverse, "Shuttle reverse"),
        bind(K::K, NONE, M::Normal, I::Stop, "Stop"),
        bind(K::Left, NONE, M::Normal, I::StepBack, "Back one frame"),
        bind(
            K::Right,
            NONE,
            M::Normal,
            I::StepForward,
            "Forward one frame",
        ),
        bind(
            K::Comma,
            NONE,
            M::Normal,
            I::StepBack,
            "Back one frame — hold to run backwards",
        ),
        bind(
            K::Period,
            NONE,
            M::Normal,
            I::StepForward,
            "Forward one frame — hold to run forwards",
        ),
        bind(
            K::Left,
            SHIFT,
            M::Normal,
            I::StepBackSecond,
            "Back one second",
        ),
        bind(
            K::Right,
            SHIFT,
            M::Normal,
            I::StepForwardSecond,
            "Forward one second",
        ),
        bind(
            K::Up,
            NONE,
            M::Normal,
            I::PreviousEdit,
            "Previous cut boundary",
        ),
        bind(K::Down, NONE, M::Normal, I::NextEdit, "Next cut boundary"),
        bind(K::Home, NONE, M::Normal, I::GoToStart, "Go to start"),
        bind(K::End, NONE, M::Normal, I::GoToEnd, "Go to end"),
        // Marking and the three operations
        bind(K::I, NONE, M::Normal, I::MarkIn, "Mark in"),
        bind(K::O, NONE, M::Normal, I::MarkOut, "Mark out"),
        bind(
            K::Escape,
            NONE,
            M::Normal,
            I::ClearMarks,
            "Clear in / out, deselect",
        ),
        bind(
            K::X,
            NONE,
            M::Normal,
            I::RippleDelete,
            "Ripple delete the marked range",
        ),
        bind(
            K::Delete,
            SHIFT,
            M::Normal,
            I::RippleDelete,
            "Ripple delete the marked range",
        ),
        bind(
            K::S,
            NONE,
            M::Normal,
            I::SplitAtPlayhead,
            "Split at the playhead",
        ),
        // Shift+K, because K is Stop and the mnemonic is keyframe. What it buys is an export
        // that copies the video instead of re-encoding it — file-copy speed against a full
        // pass over the footage — and the out point is the only boundary that decides it.
        bind(
            K::K,
            SHIFT,
            M::Normal,
            I::SnapMarksToKeyframes,
            "Snap the out point to a keyframe, so the export can copy instead of re-encode",
        ),
        bind(
            K::C,
            NONE,
            M::Normal,
            I::BeginCrop,
            "Crop the marked range, or the whole video if nothing is marked",
        ),
        bind(
            K::C,
            SHIFT,
            M::Normal,
            I::ClearCropAtPlayhead,
            "Clear the crop under the playhead",
        ),
        bind(
            K::P,
            NONE,
            M::Normal,
            I::BeginOverlay,
            "Overlay a clip — asks what to overlay",
        ),
        bind(
            K::P,
            SHIFT,
            M::Normal,
            I::RemoveOverlayAtPlayhead,
            "Remove the selected overlay, or the one under the playhead",
        ),
        // The key everyone reaches for once something is picked out on the strip. Bare
        // Delete was free: ripple delete has always been on Shift+Delete, which is the
        // gesture that takes a marked range out of the timeline rather than a clip you have
        // pointed at.
        bind(
            K::Delete,
            NONE,
            M::Normal,
            I::DeleteSelection,
            "Remove what is selected on the timeline",
        ),
        bind(
            K::A,
            NONE,
            M::Normal,
            I::SyncOverlayAudio,
            "Sync the overlay to the base track by its sound",
        ),
        bind(
            K::A,
            SHIFT,
            M::Normal,
            I::TakeNextAudioMatch,
            "Take the best sound match anyway, then the next one",
        ),
        bind(
            K::M,
            NONE,
            M::Normal,
            I::ToggleMute,
            "Mute / unmute the preview",
        ),
    ];

    // Crop and overlay placement share their editing keys, so the gesture for putting a
    // rectangle somewhere is the same one in both modes.
    b.extend(placement_bindings(M::Crop, "Apply the crop"));
    b.extend(placement_bindings(M::Overlay, "Place the overlay"));
    b.extend(placement_bindings(M::OverlayCrop, "Take this region"));

    b.extend([
        // The second thing a drawn region can be. Enter keeps it and throws the rest of the
        // frame away; this keeps the frame and lays the region back over it.
        bind(
            K::O,
            NONE,
            M::Crop,
            I::OverlayRegion,
            "Overlay this region onto the video instead of cropping to it",
        ),
        // The same question from the other end: a clip chosen off the card arrives whole,
        // and this is where it is cut down. C is the crop key everywhere else and was free
        // here.
        bind(
            K::C,
            NONE,
            M::Overlay,
            I::CropOverlayContent,
            "Crop what this clip shows",
        ),
        // Stepping through the clip's own picture to find a frame worth drawing the region
        // on. Not Home and End, which in Overlay mode move the clip: where it goes is the
        // question this mode is deliberately not asking.
        bind(
            K::Comma,
            NONE,
            M::OverlayCrop,
            I::StepBack,
            "Look at the previous frame of it",
        ),
        bind(
            K::Period,
            NONE,
            M::OverlayCrop,
            I::StepForward,
            "Look at the next frame of it",
        ),
        bind(
            K::Comma,
            SHIFT,
            M::OverlayCrop,
            I::StepBackSecond,
            "Back one second",
        ),
        bind(
            K::Period,
            SHIFT,
            M::OverlayCrop,
            I::StepForwardSecond,
            "Forward one second",
        ),
        // Saying what to overlay. Three rows on a card, and the digits printed on them.
        bind(
            K::D1,
            NONE,
            M::OverlaySource,
            I::ChooseOverlayMarkedRange,
            "Overlay the marked range",
        ),
        bind(
            K::D2,
            NONE,
            M::OverlaySource,
            I::ChooseOverlaySegment,
            "Overlay the selected segment",
        ),
        bind(
            K::D3,
            NONE,
            M::OverlaySource,
            I::ChooseOverlayFile,
            "Overlay a video file",
        ),
        bind(K::Escape, NONE, M::OverlaySource, I::Cancel, "Cancel"),
        // Aiming a chosen clip. The arrows are spoken for by the rectangle, and these are
        // the keys that already mean "move the playhead" everywhere else in the editor —
        // which is exactly what they do here, the clip riding along with it.
        bind(
            K::Comma,
            NONE,
            M::Overlay,
            I::StepBack,
            "Move the overlay back one frame",
        ),
        bind(
            K::Period,
            NONE,
            M::Overlay,
            I::StepForward,
            "Move the overlay forward one frame",
        ),
        bind(
            K::Comma,
            SHIFT,
            M::Overlay,
            I::StepBackSecond,
            "Back one second",
        ),
        bind(
            K::Period,
            SHIFT,
            M::Overlay,
            I::StepForwardSecond,
            "Forward one second",
        ),
        bind(
            K::Home,
            NONE,
            M::Overlay,
            I::GoToStart,
            "Move it to the start",
        ),
        bind(K::End, NONE, M::Overlay, I::GoToEnd, "Move it to the end"),
        bind(
            K::A,
            NONE,
            M::Overlay,
            I::SyncOverlayAudio,
            "Put it where the sound matches",
        ),
        bind(
            K::A,
            SHIFT,
            M::Overlay,
            I::TakeNextAudioMatch,
            "Take the best sound match anyway, then the next one",
        ),
        // Document and view
        bind(K::Z, CONTROL, M::Normal, I::Undo, "Undo"),
        bind(
            K::Z,
            EditorModifiers(CONTROL.0 | SHIFT.0),
            M::Normal,
            I::Redo,
            "Redo",
        ),
        bind(K::Y, CONTROL, M::Normal, I::Redo, "Redo"),
        bind(K::O, CONTROL, M::Normal, I::OpenFile, "Open a video"),
        bind(
            K::I,
            CONTROL,
            M::Normal,
            I::ImportSource,
            "Import another video to overlay",
        ),
        bind(
            K::A,
            CONTROL,
            M::Normal,
            I::AppendSource,
            "Add a video to the end of the timeline",
        ),
        bind(
            K::E,
            CONTROL,
            M::Normal,
            I::Export,
            "Save as — write the edited video to a new file",
        ),
        // A bare F, because pulling a still out of a recording is a fast thing you do while
        // looking at one, not a file operation you go to a menu for. It was free: nothing in
        // the editor claimed it.
        bind(
            K::F,
            NONE,
            M::Normal,
            I::SaveFrame,
            "Save this frame as a PNG",
        ),
        // Three ways in, and only these are rebindable: the wheel over the strip and the
        // three buttons beside the transport go to the same intents, but a wheel is not a
        // keystroke and a button prints whatever these are bound to.
        bind(K::Equals, NONE, M::Normal, I::ZoomIn, "Zoom in"),
        bind(K::Minus, NONE, M::Normal, I::ZoomOut, "Zoom out"),
        bind(K::Backslash, NONE, M::Normal, I::ZoomToFit, "Zoom to fit"),
        bind(K::Comma, CONTROL, M::Normal, I::ToggleSettings, "Settings"),
    ]);

    b
});

/// The keys shared by crop and overlay placement.
///
/// An overlay's box is locked to the ratio of the picture going into it, so that picture
/// is never stretched, and Shift+↑/↓ is therefore one dimension rather than four. A crop is
/// free-shaped and the same pair scales both of its edges at once; reshaping one edge alone
/// is a corner handle, which is a thing the keyboard has never had.
fn placement_bindings(mode: EditorMode, commit_description: &'static str) -> [KeyBinding; 13] {
    use EditorIntent as I;
    use EditorKey as K;

    const NONE: EditorModifiers = EditorModifiers::NONE;
    const SHIFT: EditorModifiers = EditorModifiers::SHIFT;

    [
        bind(K::Enter, NONE, mode, I::Commit, commit_description),
        bind(K::Escape, NONE, mode, I::Cancel, "Cancel"),
        bind(K::Left, NONE, mode, I::NudgeLeft, "Move left"),
        bind(K::Right, NONE, mode, I::NudgeRight, "Move right"),
        bind(K::Up, NONE, mode, I::NudgeUp, "Move up"),
        bind(K::Down, NONE, mode, I::NudgeDown, "Move down"),
        bind(K::Up, SHIFT, mode, I::Grow, "Bigger"),
        bind(K::Down, SHIFT, mode, I::Shrink, "Smaller"),
        bind(K::D1, NONE, mode, I::SnapTopLeft, "Snap to the top left"),
        bind(K::D2, NONE, mode, I::SnapTopRight, "Snap to the top right"),
        bind(
            K::D3,
            NONE,
            mode,
            I::SnapBottomLeft,
            "Snap to the bottom left",
        ),
        bind(
            K::D4,
            NONE,
            mode,
            I::SnapBottomRight,
            "Snap to the bottom right",
        ),
        bind(K::D5, NONE, mode, I::SnapCenter, "Centre"),
    ]
}

/// Resolves a keystroke against the defaults.
///
/// The app resolves against its own [`KeyBindings`] instead, so that a user who has moved
/// a key gets what they moved it to. This is the unconfigured answer.
pub fn resolve(key: EditorKey, modifiers: EditorModifiers, mode: EditorMode) -> EditorIntent {
    KeyBindings::defaults().resolve(key, modifiers, mode)
}

/// Which section of the Controls page a binding belongs to.
///
/// Mode does the first cut: everything bound inside a placement mode is about moving a box
/// around, whatever its intent. Only the Normal-mode bindings are sorted by what they do.
///
/// Except the overlay source card, which is a mode without being a placement: its keys
/// choose a clip rather than move anything, and listing them under a heading about boxes
/// would file them where nobody looking for them would read.
pub fn category(binding: &KeyBinding) -> &'static str {
    use EditorIntent as I;

    match binding.mode {
        EditorMode::OverlaySource => "Overlay what",
        EditorMode::Crop | EditorMode::Overlay | EditorMode::OverlayCrop => "Place a box",
        EditorMode::Normal => match binding.intent {
            I::PlayPause
            | I::ShuttleForward
            | I::ShuttleReverse
            | I::Stop
            | I::StepBack
            | I::StepForward
            | I::StepBackSecond
            | I::StepForwardSecond
            | I::PreviousEdit
            | I::NextEdit
            | I::GoToStart
            | I::GoToEnd
            | I::ToggleMute => "Navigate",

            I::MarkIn
            | I::MarkOut
            | I::ClearMarks
            | I::RippleDelete
            | I::SplitAtPlayhead
            | I::BeginCrop
            | I::ClearCropAtPlayhead
            | I::BeginOverlay
            | I::RemoveOverlayAtPlayhead
            | I::DeleteSelection
            | I::SyncOverlayAudio
            | I::TakeNextAudioMatch
            | I::ToggleOverlayMute => "Edit",

            _ => "File and view",
        },
    }
}
