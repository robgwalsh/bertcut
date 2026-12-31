//! The shell's shared look: one keycap, one card, one button, however many panels use them.

use crate::geometry::Color;
use crate::scene::{Font, Weight};

// ---- surfaces ------------------------------------------------------------------------

pub const WINDOW: Color = Color::hex(0x14171B);
pub const BAR: Color = Color::hex(0x1A1E24);
pub const BAR_EDGE: Color = Color::hex(0x22272E);
pub const DIVIDER: Color = Color::hex(0x262C34);
pub const PREVIEW: Color = Color::hex(0x0B0D10);

/// The veil behind the settings screen and the overlay source card.
pub const BACKDROP: Color = Color::hex_argb(0xF00A_0C10);

pub const CARD: Color = Color::hex(0x1A2028);
pub const CARD_EDGE: Color = Color::hex(0x272F3A);
pub const CARD_HOVER: Color = Color::hex(0x212A34);
pub const CARD_HOVER_EDGE: Color = Color::hex(0x3C4A5A);

pub const PANEL_TOP: Color = Color::hex(0x1D242E);
pub const PANEL_BOTTOM: Color = Color::hex(0x12161C);
pub const PANEL_EDGE: Color = Color::hex(0x2E3846);

pub const TOAST: Color = Color::hex_argb(0xF01C_232D);
pub const TOAST_EDGE: Color = Color::hex(0x36445C);
pub const TOAST_ICON: Color = Color::hex(0x7FB4F7);

pub const TIP: Color = Color::hex(0x1F262F);
pub const TIP_EDGE: Color = Color::hex(0x39434F);

pub const KEYCAP: Color = Color::hex(0x232B36);
pub const KEYCAP_EDGE: Color = Color::hex(0x3B4756);
pub const KEYCAP_TEXT: Color = Color::hex(0xDDE7F3);

pub const SCROLL_GROOVE: Color = Color::hex(0x171C23);
pub const SCROLL_THUMB: Color = Color::hex(0x3A4453);
pub const SCROLL_THUMB_HOVER: Color = Color::hex(0x4C5A6D);

// ---- buttons -------------------------------------------------------------------------

pub const BUTTON: Color = Color::hex(0x212730);
pub const BUTTON_EDGE: Color = Color::hex(0x2C333D);
pub const BUTTON_HOVER: Color = Color::hex(0x2E3742);
pub const BUTTON_HOVER_EDGE: Color = Color::hex(0x424C5C);
pub const BUTTON_PRESSED: Color = Color::hex(0x171C23);

/// The text button's hover is a shade off the icon buttons', as it always was.
pub const TEXT_BUTTON_HOVER: Color = Color::hex(0x2B323D);
pub const TEXT_BUTTON_HOVER_EDGE: Color = Color::hex(0x3E4756);
pub const TEXT_BUTTON_PRESSED: Color = Color::hex(0x181D24);

/// The buttons that throw work away warm to red on hover, so they look different from the
/// ones that make it.
pub const DANGER_HOVER: Color = Color::hex(0x3A2126);
pub const DANGER_HOVER_EDGE: Color = Color::hex(0x6E3239);
pub const DANGER_PRESSED: Color = Color::hex(0x2A171B);
pub const DANGER_GLYPH: Color = Color::hex(0xD08A8A);
pub const DANGER_GLYPH_HOVER: Color = Color::hex(0xFF8B8B);

pub const GLYPH: Color = Color::hex(0xC0CCDA);
pub const BUTTON_ICON: Color = Color::hex(0xC6D2E0);
pub const BUTTON_LABEL: Color = Color::hex(0xDFE8F3);
pub const TRANSPORT_GLYPH: Color = Color::hex(0x9AA8B9);
pub const TRANSPORT_GLYPH_HOVER: Color = Color::hex(0xEAF1F9);
pub const QUIET_GLYPH: Color = Color::hex(0x7C8998);

/// The three operations carry the colour they are drawn in on the timeline, so the button
/// and the thing it made are the same colour on screen.
pub const MARK: Color = Color::hex(0x4F9CF5);
pub const DELETE: Color = Color::hex(0xF27B7B);
pub const CROP: Color = Color::hex(0xF2A14C);
pub const OVERLAY: Color = Color::hex(0x6DD48B);

// ---- text ----------------------------------------------------------------------------

pub const STATUS_TEXT: Color = Color::hex(0xA9B4C2);
pub const MONO_TEXT: Color = Color::hex(0xE6ECF3);
pub const HINT_TEXT: Color = Color::hex(0x5C6774);
pub const TITLE_TEXT: Color = Color::hex(0xEDF2F8);
pub const HEADLINE_TEXT: Color = Color::hex(0xF3F7FC);
pub const BODY_TEXT: Color = Color::hex(0x909EAF);
pub const SUBTLE_TEXT: Color = Color::hex(0x8D9BAC);
pub const LEAD_TEXT: Color = Color::hex(0x8794A5);
pub const FOOT_TEXT: Color = Color::hex(0x6B7787);
pub const SECTION_TEXT: Color = Color::hex(0x5F6E80);

pub const UI_FAMILY: &str = "Segoe UI";
pub const MONO_FAMILY: &str = "Consolas";

pub const fn ui(size: f64) -> Font {
    Font {
        family: UI_FAMILY,
        size,
        weight: Weight::Regular,
    }
}

pub const fn ui_semibold(size: f64) -> Font {
    Font {
        family: UI_FAMILY,
        size,
        weight: Weight::SemiBold,
    }
}

pub const fn ui_bold(size: f64) -> Font {
    Font {
        family: UI_FAMILY,
        size,
        weight: Weight::Bold,
    }
}

pub const fn mono(size: f64) -> Font {
    Font {
        family: MONO_FAMILY,
        size,
        weight: Weight::Regular,
    }
}

// ---- icons ---------------------------------------------------------------------------

/// The box every icon is drawn in.
pub const ICON_BOX: f64 = 24.0;

pub mod icon {
    pub const MARK_IN: &str = "M4 3 H10.5 V6 H7 V18 H10.5 V21 H4 Z M12.5 3 H20 V21 H12.5 Z";
    pub const MARK_OUT: &str = "M4 3 H11.5 V21 H4 Z M13.5 3 H20 V21 H13.5 V18 H17 V6 H13.5 Z";

    /// Two blocks and a pair of arrows closing the gap between them: the delete and the
    /// ripple, which is the part that surprises people.
    pub const RIPPLE_DELETE: &str =
        "M2 6 H8 V18 H2 Z M16 6 H22 V18 H16 Z M9 12 L12 8.6 V15.4 Z M15 12 L12 8.6 V15.4 Z";

    pub const SPLIT: &str =
        "M3 6 H10.5 V18 H3 Z M13.5 6 H21 V18 H13.5 Z M11.25 2 H12.75 V22 H11.25 Z";
    pub const CROP: &str = "F1 M7 2 V17 H22 V14.5 H9.5 V2 Z M17 22 V7 H2 V9.5 H14.5 V22 Z";
    pub const OVERLAY: &str =
        "M2 4 H22 V20 H2 Z M4.5 6.5 H19.5 V17.5 H4.5 Z M11.5 11.5 H18.5 V16.5 H11.5 Z";

    /// A waveform with a double-headed arrow under it: the sound, and the sliding it is
    /// what decides.
    pub const SYNC_AUDIO: &str = "M4 6.5 H6 V11.5 H4 Z M7.5 4 H9.5 V14 H7.5 Z M11 2.5 H13 V15.5 H11 Z M14.5 5 H16.5 V13 H14.5 Z M18 6 H20 V12 H18 Z M2 19.5 L6.5 16.5 V22.5 Z M22 19.5 L17.5 16.5 V22.5 Z M6.5 18.75 H17.5 V20.25 H6.5 Z";

    pub const UNDO: &str = "F1 M11 4 L4.5 9.5 L11 15 V11.6 H12.5 A6,6 0 0 1 18.5,17.6 V20 H21.5 V17.6 A9,9 0 0 0 12.5,8.6 H11 Z";
    pub const REDO: &str = "F1 M13 4 L19.5 9.5 L13 15 V11.6 H11.5 A6,6 0 0 0 5.5,17.6 V20 H2.5 V17.6 A9,9 0 0 1 11.5,8.6 H13 Z";

    pub const ADD: &str =
        "M2 5 H22 V19 H2 Z M4 7 H20 V17 H4 Z M11 9 H13 V11 H16 V13 H13 V15 H11 V13 H8 V11 H11 Z";

    /// The same screen with a cross in it instead of a plus: the Add icon's twin, because
    /// it is the Add icon's opposite and the two sit next to each other.
    pub const CLEAR: &str = "M2 5 H22 V19 H2 Z M4 7 H20 V17 H4 Z M9.8 8.4 L12 10.6 L14.2 8.4 L15.6 9.8 L13.4 12 L15.6 14.2 L14.2 15.6 L12 13.4 L9.8 15.6 L8.4 14.2 L10.6 12 L8.4 9.8 Z";

    /// The floppy disk, drawn the way thirty years of save buttons have drawn it.
    pub const SAVE: &str = "M3 3 H16.5 L21 7.5 V21 H3 Z M5 5 H15.5 L19 8.5 V19 H5 Z M8 5 H14 V10 H8 Z M11.5 6 H13 V9 H11.5 Z M7 13 H17 V19 H7 Z";

    pub const RESET: &str = "M12 4.5 A8,8 0 1 1 4,12.5 H7 A5,5 0 1 0 12,7.5 Z M12 3 L12 9 L6.5 6 Z";
    pub const SETTINGS: &str = "F1 M3 5 H21 V7 H3 Z M14 3 H17 V9 H14 Z M3 11 H21 V13 H3 Z M6 9 H9 V15 H6 Z M3 17 H21 V19 H3 Z M15 15 H18 V21 H15 Z";
    pub const CLOSE: &str = "M5.5 4 L12 10.5 L18.5 4 L20 5.5 L13.5 12 L20 18.5 L18.5 20 L12 13.5 L5.5 20 L4 18.5 L10.5 12 L4 5.5 Z";

    // The transport set, drawn as a tape deck: the number of triangles is the meaning. One
    // is a single frame, two is a speed, and a bar is a wall to stop against.
    pub const GO_TO_START: &str = "M2 5 H4 V19 H2 Z M13 5 L5.5 12 L13 19 Z M22 5 L14.5 12 L22 19 Z";
    pub const SHUTTLE_REVERSE: &str = "M11.5 5 L3 12 L11.5 19 Z M21 5 L12.5 12 L21 19 Z";
    pub const STEP_BACK: &str = "M14.5 5 L5.5 12 L14.5 19 Z M16 5 H18.5 V19 H16 Z";
    pub const PLAY: &str = "M6.5 4 L19.5 12 L6.5 20 Z";
    pub const STOP: &str = "M6 6 H18 V18 H6 Z";
    pub const STEP_FORWARD: &str = "M9.5 5 L18.5 12 L9.5 19 Z M5.5 5 H8 V19 H5.5 Z";
    pub const SHUTTLE_FORWARD: &str = "M12.5 5 L21 12 L12.5 19 Z M3 5 L11.5 12 L3 19 Z";
    pub const GO_TO_END: &str = "M22 5 H20 V19 H22 Z M11 5 L18.5 12 L11 19 Z M2 5 L9.5 12 L2 19 Z";

    /// A speaker cone with two waves, and the same cone with a cross beside it. The cone is
    /// identical in both, so toggling the button does not make it appear to jump.
    pub const SOUND: &str = "F1 M4 9.5 H7.5 L12 5.5 V18.5 L7.5 14.5 H4 Z M15.54 7.79 A5.5 5.5 0 0 1 15.54 16.21 L14.76 15.29 A4.3 4.3 0 0 0 14.76 8.71 Z M17.27 5.72 A8.2 8.2 0 0 1 17.27 18.28 L16.5 17.36 A7 7 0 0 0 16.5 6.64 Z";
    pub const MUTED: &str = "F1 M4 9.5 H7.5 L12 5.5 V18.5 L7.5 14.5 H4 Z M14.9 10.4 L15.9 9.4 L20.1 13.6 L19.1 14.6 Z M19.1 9.4 L20.1 10.4 L15.9 14.6 L14.9 13.6 Z";

    // Zoom, for the strip rather than the picture. The third is not a lens: fitting the
    // whole timeline is not a smaller magnification of the same gesture, it is the one that
    // ends it, so it is drawn as two posts with the picture pushed out between them.
    pub const ZOOM_IN: &str = "M3 10 A7,7 0 1 0 17,10 A7,7 0 1 0 3,10 Z M5 10 A5,5 0 1 0 15,10 A5,5 0 1 0 5,10 Z M9.2 6.2 H10.8 V9.2 H13.8 V10.8 H10.8 V13.8 H9.2 V10.8 H6.2 V9.2 H9.2 Z M14.8 16.9 L16.9 14.8 L21.5 19.4 L19.4 21.5 Z";
    pub const ZOOM_OUT: &str = "M3 10 A7,7 0 1 0 17,10 A7,7 0 1 0 3,10 Z M5 10 A5,5 0 1 0 15,10 A5,5 0 1 0 5,10 Z M6.2 9.2 H13.8 V10.8 H6.2 Z M14.8 16.9 L16.9 14.8 L21.5 19.4 L19.4 21.5 Z";
    pub const ZOOM_TO_FIT: &str = "M2 4 H4.5 V20 H2 Z M19.5 4 H22 V20 H19.5 Z M11 8 L6 12 L11 16 Z M13 8 L18 12 L13 16 Z M11.25 11.25 H12.75 V12.75 H11.25 Z";

    /// Every icon, so a test can walk them all through the parser.
    pub const ALL: [&str; 28] = [
        MARK_IN,
        MARK_OUT,
        RIPPLE_DELETE,
        SPLIT,
        CROP,
        OVERLAY,
        SYNC_AUDIO,
        UNDO,
        REDO,
        ADD,
        CLEAR,
        SAVE,
        RESET,
        SETTINGS,
        CLOSE,
        GO_TO_START,
        SHUTTLE_REVERSE,
        STEP_BACK,
        PLAY,
        STOP,
        STEP_FORWARD,
        SHUTTLE_FORWARD,
        GO_TO_END,
        SOUND,
        MUTED,
        ZOOM_IN,
        ZOOM_OUT,
        ZOOM_TO_FIT,
    ];
}
