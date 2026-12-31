/// A source's audio reduced to a fixed-rate min/max envelope.
///
/// Two jobs, one table. The waveform lane under the timeline draws `min` and `max`
/// directly, and `audio_sync` correlates [`envelope_at`](Self::envelope_at) — their
/// difference, which is the peak-to-peak amplitude in that bucket.
///
/// It is deliberately the *envelope* that is correlated rather than the waveform. Two
/// cameras recording one event stand in different places, so the same sound reaches them
/// with different phase and a different amount of room in it; sample-level correlation is
/// sensitive to both, while the shape of the loudness over time is not. That shape is what
/// "the same event" actually means here.
///
/// At the default rate this is 800 bytes a second — about 3 MB for an hour — which is small
/// enough to cache on disk per source and hold in memory for every open source at once.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioPeaks {
    rate: i32,
    min: Vec<f32>,
    max: Vec<f32>,
}

impl AudioPeaks {
    /// Buckets per second. 100 gives 10 ms resolution, already finer than a frame at any
    /// rate this editor sees, so the coarse correlation pass alone lands within a frame.
    pub const DEFAULT_RATE: i32 = 100;

    /// Panics when `rate` is not positive or the two tables differ in length.
    pub fn new(rate: i32, min: Vec<f32>, max: Vec<f32>) -> Self {
        assert!(rate >= 1, "rate must be at least 1, was {rate}");
        assert!(
            min.len() == max.len(),
            "Min and max must be the same length."
        );
        Self { rate, min, max }
    }

    /// Buckets per second.
    pub fn rate(&self) -> i32 {
        self.rate
    }

    /// The most negative sample in each bucket.
    pub fn min(&self) -> &[f32] {
        &self.min
    }

    /// The most positive sample in each bucket.
    pub fn max(&self) -> &[f32] {
        &self.max
    }

    pub fn count(&self) -> usize {
        self.min.len()
    }

    /// The length of the analysed audio, in seconds.
    pub fn duration_seconds(&self) -> f64 {
        self.count() as f64 / f64::from(self.rate)
    }

    /// Peak-to-peak amplitude in a bucket — the value correlation runs on. Zero outside
    /// the analysed audio.
    pub fn envelope_at(&self, bucket: i64) -> f32 {
        match usize::try_from(bucket) {
            Ok(i) if i < self.count() => self.max[i] - self.min[i],
            _ => 0.0,
        }
    }

    /// Where a bucket begins, in seconds.
    pub fn seconds_of(&self, bucket: i64) -> f64 {
        bucket as f64 / f64::from(self.rate)
    }

    /// The bucket containing `seconds`, clamped into range.
    pub fn bucket_of(&self, seconds: f64) -> usize {
        let last = self.count().saturating_sub(1);
        ((seconds * f64::from(self.rate)) as i64).clamp(0, last as i64) as usize
    }

    /// Copies the envelope over a time range into a new array.
    ///
    /// Buckets outside the analysed audio come back as zero rather than being trimmed away,
    /// so the caller's window is always the length it asked for and its lag arithmetic does
    /// not have to account for clipping at either end.
    pub fn envelope_range(&self, start_seconds: f64, length_seconds: f64) -> Vec<f32> {
        let rate = f64::from(self.rate);
        let length = ((length_seconds * rate).round_ties_even() as i64).max(0);
        let start = (start_seconds * rate).round_ties_even() as i64;

        (0..length).map(|i| self.envelope_at(start + i)).collect()
    }

    /// The whole envelope, one value per bucket.
    pub fn envelope(&self) -> Vec<f32> {
        self.max
            .iter()
            .zip(&self.min)
            .map(|(max, min)| max - min)
            .collect()
    }
}
