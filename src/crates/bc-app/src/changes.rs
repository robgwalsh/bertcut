use std::ops::{BitOr, BitOrAssign};

/// What has changed in the editor since the host last looked.
///
/// The editor does not call out. It notes what moved, and whoever is drawing it drains the
/// set after each call and repaints what that names — which is the whole of what a property
/// changed event was for, without the editor holding a reference to anything that draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Changes(u32);

impl Changes {
    pub const NONE: Changes = Changes(0);

    /// The document: its segments, crops, overlays, duration, undo state, canvas size.
    pub const PROJECT: Changes = Changes(1 << 0);
    pub const PLAYHEAD: Changes = Changes(1 << 1);
    pub const MARKS: Changes = Changes(1 << 2);

    /// The mode, and with it whether a rectangle is being placed and the canvas it is on.
    pub const MODE: Changes = Changes(1 << 3);
    pub const PENDING_RECT: Changes = Changes(1 << 4);
    pub const PENDING_RANGE: Changes = Changes(1 << 5);

    /// The shuttle rate and whether playback is looping.
    pub const TRANSPORT: Changes = Changes(1 << 6);
    pub const STATUS: Changes = Changes(1 << 7);
    pub const BUSY: Changes = Changes(1 << 8);

    /// The strip's zoom and the window it shows.
    pub const WINDOW: Changes = Changes(1 << 9);
    pub const SELECTION: Changes = Changes(1 << 10);
    pub const MUTE: Changes = Changes(1 << 11);

    /// A source's audio envelope became available.
    ///
    /// Separate from everything else because the waveform is expensive to rebuild and the
    /// strip repaints on every playhead move. This is raised once per source, when there is
    /// genuinely new geometry to build.
    pub const PEAKS: Changes = Changes(1 << 12);

    /// A new composited frame is on loan and ready to be copied to the screen.
    pub const FRAME: Changes = Changes(1 << 13);

    /// A question about a file went out, or was answered.
    pub const PICKING: Changes = Changes(1 << 14);

    /// An export started or ended, which is what the Save as button's face follows.
    pub const EXPORT: Changes = Changes(1 << 15);

    /// A video is being opened or added, which is when a notice about the last one is stale.
    pub const OPENING: Changes = Changes(1 << 16);

    pub const fn contains(self, other: Changes) -> bool {
        self.0 & other.0 == other.0 && other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Changes {
    type Output = Changes;

    fn bitor(self, other: Changes) -> Changes {
        Changes(self.0 | other.0)
    }
}

impl BitOrAssign for Changes {
    fn bitor_assign(&mut self, other: Changes) {
        self.0 |= other.0;
    }
}
