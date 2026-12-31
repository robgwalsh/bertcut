use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Something that can be pulled for interleaved float sample frames.
///
/// `Send` because it is pulled on whichever thread the output runs — a device's, or the
/// silent one's — and dropped there when the output stops.
pub trait AudioSource: Send {
    /// Fills `destination` with interleaved sample frames, as many as fit, returning how
    /// many were written. Zero means the end.
    fn read(&mut self, destination: &mut [f32]) -> usize;
}

/// Somewhere rendered audio goes, and the clock that comes back from it.
///
/// A trait for one reason above all: a harness run must not make noise on the user's
/// machine. Driving the real interface offscreen is only half of not disturbing someone —
/// sound out of their speakers while they work would be the same intrusion through a
/// different sense. [`SilentAudioOutput`] consumes the stream at real time and discards it,
/// so scripts still exercise playback, and the timing assertions still mean something.
///
/// [`rendered_frames`](Self::rendered_frames) is the whole point of the abstraction beyond
/// that: it is the position the playhead is derived from, so playback follows the sound
/// rather than the two racing each other.
pub trait AudioOutput: Send {
    /// Begins pulling `source`.
    fn start(
        &mut self,
        source: Box<dyn AudioSource>,
        sample_rate: i32,
        channels: i32,
    ) -> Result<(), String>;

    /// Stops pulling, drops the source and releases the device. Safe to call when not
    /// started. The source is gone by the time this returns, so whatever files it held open
    /// are closed.
    fn stop(&mut self);

    /// Sample frames actually rendered since [`start`](Self::start).
    ///
    /// Deliberately what has been *played*, not what has been read: the read position runs
    /// ahead by the whole buffer depth, and a playhead driven from it would sit visibly
    /// early against the sound.
    fn rendered_frames(&self) -> i64;

    /// True once the source has been drained and playback has finished.
    fn has_finished(&self) -> bool;
}

/// Consumes audio at real time and discards it, reporting a clock as a device would.
///
/// What the harness uses, so a scripted run exercises the whole playback path — the reader,
/// the decoders, the segment boundaries, the clock the playhead is derived from — without a
/// sound reaching the user. It is also the fallback in the app itself when no output device
/// can be opened, which keeps a machine with no sound card from losing the ability to play
/// the timeline at all.
///
/// The clock is a stopwatch rather than a count of frames consumed, because a fast reader
/// would otherwise drain the timeline as quickly as it could decode and playback would run
/// at whatever speed the disk allowed.
#[derive(Default)]
pub struct SilentAudioOutput {
    running: Option<Running>,

    /// What the clock read when it was last stopped, so the position holds still afterwards.
    stopped_at: Duration,
    sample_rate: i32,
    finished: Arc<AtomicBool>,
}

struct Running {
    started: Instant,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl SilentAudioOutput {
    pub fn new() -> Self {
        Self::default()
    }

    fn elapsed(&self) -> Duration {
        self.running
            .as_ref()
            .map_or(self.stopped_at, |running| running.started.elapsed())
    }
}

const BLOCK: Duration = Duration::from_millis(20);

impl AudioOutput for SilentAudioOutput {
    fn start(
        &mut self,
        mut source: Box<dyn AudioSource>,
        sample_rate: i32,
        channels: i32,
    ) -> Result<(), String> {
        self.stop();

        self.sample_rate = sample_rate;
        self.finished = Arc::new(AtomicBool::new(false));

        let started = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let (stopping, finished) = (stop.clone(), self.finished.clone());

        let block_frames = (sample_rate / 50).max(1) as usize;
        let rate = f64::from(sample_rate);

        // Reads a block at a time, no faster than the clock says it has been played.
        let pump = move || {
            let mut buffer = vec![0f32; block_frames * channels.max(1) as usize];
            let mut consumed = 0usize;

            while !stopping.load(Ordering::Relaxed) {
                // Stay one block ahead of the clock and no more, so the source is pulled at
                // the rate a device would pull it.
                let due = (started.elapsed().as_secs_f64() * rate) as usize + block_frames;

                if consumed >= due {
                    std::thread::park_timeout(BLOCK / 2);
                    continue;
                }

                let read = source.read(&mut buffer);
                if read == 0 {
                    finished.store(true, Ordering::Relaxed);
                    break;
                }

                consumed += read;
            }

            // `source` is dropped here, on this thread, before `stop` returns from its join.
        };

        let thread = std::thread::Builder::new()
            .name("BertCut silent audio".to_owned())
            .spawn(pump)
            .map_err(|e| e.to_string())?;

        self.running = Some(Running {
            started,
            stop,
            thread,
        });
        Ok(())
    }

    fn stop(&mut self) {
        let Some(running) = self.running.take() else {
            return;
        };

        self.stopped_at = running.started.elapsed();

        running.stop.store(true, Ordering::Relaxed);
        running.thread.thread().unpark();
        let _ = running.thread.join();
    }

    fn rendered_frames(&self) -> i64 {
        if self.sample_rate <= 0 {
            return 0;
        }

        (self.elapsed().as_secs_f64() * f64::from(self.sample_rate)) as i64
    }

    fn has_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }
}

impl Drop for SilentAudioOutput {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A source shared between whoever starts playback and the output pulling it, for tests and
/// adapters that want to look at what was read.
impl<S: AudioSource> AudioSource for Arc<Mutex<S>> {
    fn read(&mut self, destination: &mut [f32]) -> usize {
        self.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .read(destination)
    }
}
