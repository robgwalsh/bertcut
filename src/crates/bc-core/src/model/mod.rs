mod editor_document;
mod project;
pub mod project_invariants;
pub mod rect_placement;

pub use editor_document::{EditorDocument, HistoryEntry};
pub use project::{BaseSegment, CropSpan, OutputFormat, OverlayClip, Project, RectI, SourceMedia};
pub use rect_placement::Anchor;
