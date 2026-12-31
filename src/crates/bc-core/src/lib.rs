//! BertCut's core: the timeline model, the edits over it, the export planner, the key map
//! and the audio correlation. Nothing here decodes a frame or opens a window.

pub mod audio;
pub mod edits;
pub mod export;
pub mod input;
pub mod media;
pub mod model;
pub mod picking;
pub mod session;
pub mod time;
pub mod timeline;
pub mod updates;
