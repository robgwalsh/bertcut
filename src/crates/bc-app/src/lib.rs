//! BertCut's editor with no window attached: state, and the operations the key map
//! dispatches to. The shell draws what this holds and the harness drives it directly.

mod changes;
mod editor;
mod poster;

pub use changes::Changes;
pub use editor::{Editor, FilePicker, OverlayGrip, PickAnswer, StatePaths};
pub use poster::{EditorTask, TaskQueue, UiPoster};
