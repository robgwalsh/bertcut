use crate::time::Rational;

/// The exact presentation timestamp of every video frame in a source, plus which of them
/// are keyframes.
///
/// This exists because screen recorders lie about frame rate. OBS, ShareX, Camtasia and
/// the Windows capture tools all routinely emit variable-frame-rate MP4, where a frame's
/// timestamp is *not* `index / fps`. Computing timestamps from a nominal rate under VFR
/// puts cuts in the wrong place and drifts audio — and it surfaces as an apparent bug in
/// ripple delete, which is nowhere near the actual cause.
///
/// With this table every frame-to-timestamp conversion is an array index and every
/// timestamp-to-frame conversion is a binary search, so variable frame rate stops being a
/// concept anywhere above the decoder. It also makes seek cost computable rather than
/// guessed (the distance back to the preceding keyframe), and it makes the lossless-export
/// keyframe check a lookup.
///
/// Built once per source by a non-decoding ffprobe pass and cached on disk by
/// `bc-media`'s `SourceIndexCache`, keyed by content key. About 864 KB per hour at 30 fps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIndex {
    time_base: Rational,
    pts: Vec<i64>,
    key_frames: Vec<i32>,
}

impl SourceIndex {
    pub fn new(time_base: Rational, pts: Vec<i64>, key_frames: Vec<i32>) -> Self {
        Self {
            time_base,
            pts,
            key_frames,
        }
    }

    /// The video stream's time base, in seconds per tick.
    pub fn time_base(&self) -> Rational {
        self.time_base
    }

    /// Presentation timestamp of each frame, in time-base ticks, ascending.
    pub fn pts(&self) -> &[i64] {
        &self.pts
    }

    /// Indices into [`pts`](Self::pts) that are keyframes, ascending.
    pub fn key_frames(&self) -> &[i32] {
        &self.key_frames
    }

    pub fn frame_count(&self) -> usize {
        self.pts.len()
    }

    /// Timestamp of a frame, in time-base ticks.
    pub fn pts_of(&self, frame: i64) -> i64 {
        self.pts[frame as usize]
    }

    /// Timestamp of a frame, in seconds — for ffmpeg's `-ss`/`-to`.
    pub fn seconds_of(&self, frame: i64) -> f64 {
        self.pts[frame as usize] as f64 * self.time_base.approx()
    }

    /// The frame whose timestamp is `pts`, or the nearest earlier frame.
    pub fn frame_of(&self, pts: i64) -> i64 {
        match self.pts.binary_search(&pts) {
            Ok(i) => i as i64,
            Err(insert) => insert.saturating_sub(1) as i64,
        }
    }

    /// True when `frame` can start a decode without a preceding one.
    pub fn is_key_frame(&self, frame: i64) -> bool {
        self.key_frames.binary_search(&(frame as i32)).is_ok()
    }

    /// The last keyframe at or before `frame` — where an exact seek must begin decoding.
    pub fn key_frame_at_or_before(&self, frame: i64) -> i64 {
        if self.key_frames.is_empty() {
            return 0;
        }

        match self.key_frames.binary_search(&(frame as i32)) {
            Ok(i) => i64::from(self.key_frames[i]),
            Err(insert) => i64::from(self.key_frames[insert.saturating_sub(1)]),
        }
    }

    /// The first keyframe at or after `frame`, or `None` if there is none.
    pub fn key_frame_at_or_after(&self, frame: i64) -> Option<i64> {
        match self.key_frames.binary_search(&(frame as i32)) {
            Ok(i) => Some(i64::from(self.key_frames[i])),
            Err(insert) => self.key_frames.get(insert).map(|&k| i64::from(k)),
        }
    }

    /// How many frames must be decoded and thrown away to land exactly on `frame`.
    pub fn decode_distance_to_exact(&self, frame: i64) -> i64 {
        frame - self.key_frame_at_or_before(frame)
    }

    /// Detects variable frame rate by comparing inter-frame gaps.
    ///
    /// Reported to the user as a badge, and used to decide whether the fast same-rate path
    /// in the timeline resolver is safe to trust for display purposes.
    pub fn looks_variable_rate(&self) -> bool {
        if self.pts.len() < 3 {
            return false;
        }

        let first = self.pts[1] - self.pts[0];
        if first <= 0 {
            return true;
        }

        // A one-tick wobble is normal rounding in a 1/90000 time base; anything materially
        // different is a genuinely variable rate.
        self.pts
            .windows(2)
            .skip(1)
            .any(|pair| ((pair[1] - pair[0]) - first).abs() > 1)
    }

    /// Gaps far larger than nominal, which mean the recorder stalled and dropped frames.
    /// Each entry is the index of the frame the gap follows.
    ///
    /// Worth warning about at import: the recording itself has missing time, and no edit
    /// decision can recover it. The usual `threshold` is 3.0.
    pub fn find_dropped_frame_gaps(&self, threshold: f64) -> Vec<i64> {
        if self.pts.len() < 3 {
            return Vec::new();
        }

        let gaps: Vec<i64> = self.pts.windows(2).map(|pair| pair[1] - pair[0]).collect();

        let mut sorted = gaps.clone();
        sorted.sort_unstable();
        let median = sorted[sorted.len() / 2];
        if median <= 0 {
            return Vec::new();
        }

        gaps.iter()
            .enumerate()
            .filter(|&(_, &gap)| gap as f64 > median as f64 * threshold)
            .map(|(i, _)| i as i64)
            .collect()
    }
}
