use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// A flag one side raises to ask long work on another thread to stop.
///
/// Cloning shares the flag. Work that honours it checks between units small enough that
/// stopping feels immediate — a bucket of audio, a line of ffmpeg's progress — and nothing
/// is ever interrupted mid-write.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// The work was asked to stop, and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The operation was cancelled.")
    }
}

impl std::error::Error for Cancelled {}
