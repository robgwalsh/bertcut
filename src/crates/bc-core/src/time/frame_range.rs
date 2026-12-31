use std::fmt;

/// A half-open range of frames, `[start, end)`.
///
/// Every range in BertCut is half-open, without exception. Mixed conventions are the
/// classic source of off-by-one frames at cut boundaries, and a duplicated or dropped
/// frame at a join is exactly the defect this editor cannot afford.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FrameRange {
    pub start: i64,
    pub end: i64,
}

impl FrameRange {
    pub const EMPTY: FrameRange = FrameRange::new(0, 0);

    pub const fn new(start: i64, end: i64) -> Self {
        Self { start, end }
    }

    pub const fn from_length(start: i64, length: i64) -> Self {
        Self::new(start, start + length)
    }

    pub const fn length(self) -> i64 {
        self.end - self.start
    }

    pub const fn is_empty(self) -> bool {
        self.end <= self.start
    }

    pub const fn contains(self, frame: i64) -> bool {
        frame >= self.start && frame < self.end
    }

    /// True when this range fully covers `other`.
    pub const fn covers(self, other: FrameRange) -> bool {
        other.start >= self.start && other.end <= self.end
    }

    pub const fn overlaps(self, other: FrameRange) -> bool {
        self.start < other.end && other.start < self.end
    }

    /// The overlapping portion, or `None` when the two are disjoint.
    pub fn intersect(self, other: FrameRange) -> Option<FrameRange> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        (end > start).then_some(FrameRange::new(start, end))
    }

    /// Shifts both endpoints by `delta`.
    pub const fn shift(self, delta: i64) -> Self {
        Self::new(self.start + delta, self.end + delta)
    }

    /// Clamps both endpoints into `[0, limit]`.
    pub fn clamp_to(self, limit: i64) -> Self {
        Self::new(self.start.clamp(0, limit), self.end.clamp(0, limit))
    }
}

impl fmt::Display for FrameRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, {})", self.start, self.end)
    }
}
