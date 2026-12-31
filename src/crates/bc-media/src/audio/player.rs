use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bc_core::model::Project;

use super::output::{AudioOutput, AudioSource};
use super::timeline_reader::{AudioIndexOf, TimelineAudioReader};
use crate::decode::DecodeError;

/// Supplies the device. The app passes one that prefers the sound card and falls back to
/// silence; the harness passes one that is always silent.
pub type OutputFactory = Box<dyn Fn() -> Box<dyn AudioOutput> + Send>;

/// Plays the edited timeline's audio, and is the clock the playhead follows while it does.
///
/// The counterpart to `PreviewEngine`: same construction shape, same lifetime, driven from
/// the same transport. Where the preview is pulled once per displayed frame, this pushes
/// continuously from a device thread — so [`position_frames`](Self::position_frames) is the
/// one thing the UI thread reads from it, and what it reads is fed only by the device's own
/// position.
///
/// **Only at 1x forward.** Shuttle and reverse leave this stopped and playback falls back to
/// the stopwatch it has always used. Pitch-preserving resampling for an 8x scrub would be a
/// lot of machinery for something nobody listens to, and the transport already says on
/// screen that you are off normal speed.
///
/// Muting zeroes the samples on their way out rather than stopping the device. Keeping the
/// same clock running across a mute is what stops the picture jumping when the key is
/// pressed mid-playback.
pub struct AudioPlayer {
    output_factory: OutputFactory,
    output: Option<Box<dyn AudioOutput>>,
    muted: Arc<AtomicBool>,
    sample_rate: i32,
    frame_rate: f64,
    start_frame: i64,
}

impl AudioPlayer {
    pub fn new(output_factory: OutputFactory) -> Self {
        Self {
            output_factory,
            output: None,
            muted: Arc::new(AtomicBool::new(false)),
            sample_rate: 0,
            frame_rate: 30.0,
            start_frame: 0,
        }
    }

    /// True while the device is running.
    pub fn is_running(&self) -> bool {
        self.output.is_some()
    }

    /// True once the timeline's audio has run out.
    pub fn has_finished(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.has_finished())
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Silences the output without stopping the clock.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// Where the sound currently leaving the device sits on the timeline, in output frames.
    pub fn position_frames(&self) -> i64 {
        let Some(output) = self.output.as_ref().filter(|_| self.sample_rate > 0) else {
            return self.start_frame;
        };

        let seconds = output.rendered_frames() as f64 / f64::from(self.sample_rate);
        self.start_frame + (seconds * self.frame_rate) as i64
    }

    /// Starts playing `project` from `from_frame`.
    ///
    /// `Ok(false)` when there is nothing to play — an empty timeline, or no source with
    /// audio — in which case the caller keeps its own clock.
    pub fn start(
        &mut self,
        project: &Arc<Project>,
        index_of: AudioIndexOf,
        from_frame: i64,
    ) -> Result<bool, DecodeError> {
        self.stop();

        if project.base.is_empty() || !project.sources.iter().any(|s| s.has_audio) {
            return Ok(false);
        }

        let mut reader = TimelineAudioReader::new(project.clone(), index_of);
        reader.seek_to_frame(from_frame)?;

        let (sample_rate, channels) = (reader.sample_rate(), reader.channels());

        let mut output = (self.output_factory)();
        output
            .start(
                Box::new(Gate {
                    reader,
                    muted: self.muted.clone(),
                }),
                sample_rate,
                channels,
            )
            .map_err(DecodeError::new)?;

        self.sample_rate = sample_rate;
        self.frame_rate = project.output.frame_rate.approx();
        self.start_frame = from_frame;
        self.output = Some(output);

        Ok(true)
    }

    /// Stops the device and releases its decoders. Safe to call when not started.
    ///
    /// The device thread reads through the reader, so the output is stopped — which joins
    /// that thread and drops the reader with it — before this returns.
    pub fn stop(&mut self) {
        if let Some(mut output) = self.output.take() {
            output.stop();
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Applies mute between the timeline and the device.
struct Gate {
    reader: TimelineAudioReader,
    muted: Arc<AtomicBool>,
}

impl AudioSource for Gate {
    fn read(&mut self, destination: &mut [f32]) -> usize {
        // A source that stops decoding mid-playback ends the sound rather than the app: this
        // runs on the device's thread, where there is nobody to hand an error to.
        let read = self.reader.read(destination).unwrap_or(0);

        if self.muted.load(Ordering::Relaxed) && read > 0 {
            destination[..read * self.reader.channels() as usize].fill(0.0);
        }

        read
    }
}
