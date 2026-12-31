//! Drives the real editor with nothing on screen: the same `Editor` and `Shell` the window
//! owns, painted into memory when a script asks for a picture.
//!
//! There is no window here at all, parked or otherwise. The shell is the whole of the
//! window's contents and never needed one to exist, so nothing can reach the user's screen,
//! take their focus, or be covered by what they are doing.

pub mod gesture;
pub mod options;
pub mod picker;
pub mod runner;
pub mod sample_media;
pub mod session;
