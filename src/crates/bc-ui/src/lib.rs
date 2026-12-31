//! BertCut's window.
//!
//! Widgets here do not draw. Each lays itself out and emits a [`Scene`] — a flat list of
//! rectangles, lines, shapes and text — and one backend replays a scene into whatever
//! Direct2D target it is given: the window on screen, or a bitmap for a capture. That keeps
//! every pixel a capture shows a re-render of the live tree rather than a grab of the
//! screen, and it keeps the widgets drivable with no window at all.
//!
//! Pointer gestures are `pointer_down` / `pointer_move` / `pointer_up` on the widget, called
//! by the window procedure and by the harness alike: no cursor is over an offscreen window
//! and the only real one belongs to the user, so a gesture that lived in a message handler
//! could not be driven.

pub mod chrome;
pub mod d2d;
pub mod geometry;
pub mod path;
pub mod rect_editor;
pub mod scene;
pub mod settings;
pub mod shell;
pub mod strip;
pub mod theme;
pub mod window;

pub use geometry::{Color, Point, Rect};
pub use rect_editor::RectEditor;
pub use scene::{Align, Draw, Fill, Font, Scene, Stroke, TextMeasurer, Weight};
pub use strip::TimelineStrip;
