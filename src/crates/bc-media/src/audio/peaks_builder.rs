//! Reduces a source's audio to a fixed-rate min/max envelope in one decode pass.
//!
//! Separate from the cache that stores the result so it can be tested against a decoder
//! directly, without a state directory in play.

use std::fmt;

use bc_core::audio::AudioPeaks;

use crate::cancel::{CancelToken, Cancelled};
use crate::decode::{AudioDecoder, DecodeError};

/// Why an envelope was not built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeaksError {
    Cancelled,
    Decode(DecodeError),
}

impl fmt::Display for PeaksError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PeaksError::Cancelled => Cancelled.fmt(f),
            PeaksError::Decode(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PeaksError {}

impl From<DecodeError> for PeaksError {
    fn from(error: DecodeError) -> Self {
        PeaksError::Decode(error)
    }
}

/// The extremes of one bucket's samples.
///
/// Channels are collapsed by taking the extremes across all of them rather than by
/// averaging. Averaging would cancel anything panned hard the other way, and a sound that
/// appears in one channel only is exactly the kind of transient the correlation keys on.
fn extremes(samples: &[f32]) -> (f32, f32) {
    samples.iter().fold((0f32, 0f32), |(low, high), &value| {
        (low.min(value), high.max(value))
    })
}

/// Reads `decoder` to the end, bucketing samples into peaks at `rate` buckets a second.
///
/// `progress` is told how far through the source the pass is, from 0 to 1, once per second
/// of audio rather than per bucket; a hundred callbacks a second of decoded audio would cost
/// more than the decode.
pub fn build(
    decoder: &mut AudioDecoder,
    rate: i32,
    mut progress: Option<&mut dyn FnMut(f64)>,
    cancel: &CancelToken,
) -> Result<AudioPeaks, PeaksError> {
    assert!(rate >= 1, "rate must be at least 1, was {rate}");

    let samples_per_bucket = (decoder.sample_rate() / rate).max(1) as usize;
    let channels = decoder.channels() as usize;

    let mut buffer = vec![0f32; samples_per_bucket * channels];
    let mut min = Vec::with_capacity(1024);
    let mut max = Vec::with_capacity(1024);

    let duration = decoder.duration_seconds().max(0.0);
    let mut reported = 0;

    loop {
        if cancel.is_cancelled() {
            return Err(PeaksError::Cancelled);
        }

        let frames = decoder.read(&mut buffer)?;
        if frames == 0 {
            break;
        }

        let (low, high) = extremes(&buffer[..frames * channels]);
        min.push(low);
        max.push(high);

        if let Some(report) = progress.as_mut().filter(|_| duration > 0.0) {
            let seconds = min.len() / rate as usize;
            if seconds != reported {
                reported = seconds;
                report((seconds as f64 / duration).clamp(0.0, 1.0));
            }
        }
    }

    Ok(AudioPeaks::new(rate, min, max))
}

/// Builds an envelope for one stretch of a source, at whatever resolution is asked for.
///
/// The fine pass of a sync uses this at a much higher rate than the cached whole-file
/// envelope, over a window of a second or two. Building the whole file at that rate would
/// be ten times the storage for detail that only ever matters near an answer that has
/// already been found.
pub fn build_range(
    decoder: &mut AudioDecoder,
    start_seconds: f64,
    length_seconds: f64,
    rate: i32,
) -> Result<AudioPeaks, DecodeError> {
    assert!(rate >= 1, "rate must be at least 1, was {rate}");

    decoder.seek_to(start_seconds.max(0.0))?;

    let samples_per_bucket = (decoder.sample_rate() / rate).max(1) as usize;
    let buckets = (length_seconds * f64::from(rate))
        .round_ties_even()
        .max(0.0) as usize;
    let channels = decoder.channels() as usize;

    let mut buffer = vec![0f32; samples_per_bucket * channels];
    let mut min = vec![0f32; buckets];
    let mut max = vec![0f32; buckets];

    for bucket in 0..buckets {
        let frames = decoder.read(&mut buffer)?;
        if frames == 0 {
            break;
        }

        (min[bucket], max[bucket]) = extremes(&buffer[..frames * channels]);
    }

    Ok(AudioPeaks::new(rate, min, max))
}
