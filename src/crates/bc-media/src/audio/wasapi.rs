use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioClock, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use super::output::{AudioOutput, AudioSource};

/// Requested buffer depth. Long enough to survive a decode hitch on a seek, short enough
/// that stopping feels immediate.
const LATENCY_MILLISECONDS: i64 = 120;

/// How long the device thread waits for the device to ask for more before looking up to see
/// whether it has been told to stop.
const WAKE_MILLISECONDS: u32 = 20;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

/// Plays through the default output device in WASAPI shared mode.
///
/// Shared mode rather than exclusive: an editor has no business taking the sound card away
/// from everything else the user is running, and shared mode's latency is far below what
/// matters for judging whether two angles line up.
///
/// [`rendered_frames`](AudioOutput::rendered_frames) comes from the device's own position
/// rather than from a count of what has been handed to it. That number is the reason this
/// type exists in the shape it does — the playhead is derived from it, so the picture
/// follows the sound instead of the two drifting apart over a long take.
///
/// This is the only file that touches the sound card. Everything above it talks to
/// [`AudioOutput`], which is what lets the harness run the whole playback path in silence.
#[derive(Default)]
pub struct WasapiAudioOutput {
    running: Option<Running>,
}

struct Running {
    thread: JoinHandle<()>,
    stop: Arc<AtomicBool>,
    clock: DeviceClock,
    progress: Arc<Progress>,
    sample_rate: i32,
}

/// What the device thread says about how far it has got.
#[derive(Default)]
struct Progress {
    /// Sample frames pulled so far — the fallback clock if the device's fails.
    frames_read: AtomicI64,

    /// The source ran out. The device keeps running on silence after that, so its position
    /// carries on to the end instead of stopping a buffer short of it.
    at_end: AtomicBool,
}

/// The device's position counter, read from whichever thread wants the time.
struct DeviceClock(IAudioClock);

// SAFETY: WASAPI's stream objects are free-threaded — their methods may be called from any
// thread, and `GetPosition` exists precisely to be read by a thread other than the one
// feeding the device. Nothing here is apartment-bound.
unsafe impl Send for DeviceClock {}

impl WasapiAudioOutput {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when a default output device exists.
    ///
    /// Checked before constructing a player so that a machine with no sound card falls back
    /// to silent playback rather than failing to play the timeline at all.
    pub fn is_available() -> bool {
        // On a thread of its own, so the caller's COM apartment is left as it was found.
        std::thread::spawn(|| {
            let _com = Com::enter();
            default_client().is_ok()
        })
        .join()
        .unwrap_or(false)
    }
}

impl AudioOutput for WasapiAudioOutput {
    fn start(
        &mut self,
        source: Box<dyn AudioSource>,
        sample_rate: i32,
        channels: i32,
    ) -> Result<(), String> {
        self.stop();

        let stop = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let (ready, opened) = mpsc::channel();

        let (stopping, reporting) = (stop.clone(), progress.clone());

        let thread = std::thread::Builder::new()
            .name("BertCut audio".to_owned())
            .spawn(move || {
                let _com = Com::enter();

                match Device::open(sample_rate, channels) {
                    Ok(device) => {
                        let _ = ready.send(Ok(DeviceClock(device.clock.clone())));
                        device.play(source, channels as usize, &stopping, &reporting);
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error.message()));
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        match opened.recv() {
            Ok(Ok(clock)) => {
                self.running = Some(Running {
                    thread,
                    stop,
                    clock,
                    progress,
                    sample_rate,
                });
                Ok(())
            }
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(message)
            }
            Err(_) => {
                let _ = thread.join();
                Err("The audio device thread ended before the device opened.".to_owned())
            }
        }
    }

    fn stop(&mut self) {
        let Some(running) = self.running.take() else {
            return;
        };

        running.stop.store(true, Ordering::Relaxed);

        // The source is dropped on the device thread as it leaves, so it is gone by the
        // time the join returns.
        let _ = running.thread.join();
    }

    fn rendered_frames(&self) -> i64 {
        let Some(running) = &self.running else {
            return 0;
        };

        // The device was removed mid-playback when this fails; fall back to what has been
        // pulled so the playhead keeps moving instead of freezing.
        let pulled = || running.progress.frames_read.load(Ordering::Relaxed);

        // SAFETY: the clock is a live COM object for as long as `running` holds it, and both
        // calls only write through the pointers given here.
        unsafe {
            let Ok(frequency) = running.clock.0.GetFrequency() else {
                return pulled();
            };

            let mut position = 0u64;
            if frequency == 0 || running.clock.0.GetPosition(&mut position, None).is_err() {
                return pulled();
            }

            // The position is in units of the frequency, whatever the device chose those to
            // be; frames are what the playhead is derived from.
            (u128::from(position) * running.sample_rate as u128 / u128::from(frequency)) as i64
        }
    }

    fn has_finished(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.progress.at_end.load(Ordering::Relaxed))
    }
}

impl Drop for WasapiAudioOutput {
    fn drop(&mut self) {
        self.stop();
    }
}

/// COM, for the length of a thread's use of it.
struct Com {
    entered: bool,
}

impl Com {
    fn enter() -> Self {
        // SAFETY: paired with `CoUninitialize` in `Drop`, on the same thread, only when
        // this call succeeded.
        let entered = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        Self { entered }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.entered {
            // SAFETY: balances the successful `CoInitializeEx` in `enter`.
            unsafe { CoUninitialize() };
        }
    }
}

fn default_client() -> windows::core::Result<IAudioClient> {
    // SAFETY: COM is initialised on this thread by every caller, and each call is given
    // valid arguments and returns an owned interface.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let endpoint = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;

        endpoint.Activate::<IAudioClient>(CLSCTX_ALL, None)
    }
}

/// An opened stream on the default device. Lives and dies on the device thread.
struct Device {
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    wake: HANDLE,
    buffer_frames: u32,
}

impl Device {
    fn open(sample_rate: i32, channels: i32) -> windows::core::Result<Self> {
        let block_align = (channels * 4) as u16;

        // 32-bit float at the project's rate. The device's own mix format is whatever the
        // user set it to; the two flags below have the audio engine convert, which is what
        // keeps this side's frames the same frames the timeline reader produced.
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: channels as u16,
            nSamplesPerSec: sample_rate as u32,
            nAvgBytesPerSec: sample_rate as u32 * u32::from(block_align),
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 0,
        };

        let client = default_client()?;

        // SAFETY: `format` outlives the call that reads it; the event handle is owned by the
        // `Device` built below and closed in its `Drop`; every interface is an owned result.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                LATENCY_MILLISECONDS * 10_000,
                0,
                &format,
                None,
            )?;

            let wake = CreateEventW(None, false, false, None)?;

            let opened = (|| {
                client.SetEventHandle(wake)?;

                Ok(Self {
                    render: client.GetService()?,
                    clock: client.GetService()?,
                    buffer_frames: client.GetBufferSize()?,
                    client: client.clone(),
                    wake,
                })
            })();

            if opened.is_err() {
                let _ = CloseHandle(wake);
            }

            opened
        }
    }

    /// Feeds the device until told to stop, then stops it.
    fn play(
        self,
        mut source: Box<dyn AudioSource>,
        channels: usize,
        stop: &AtomicBool,
        progress: &Progress,
    ) {
        // Filled once before the device starts, so the first thing it plays is sound rather
        // than the silence of an empty buffer.
        let mut alive = self.feed(source.as_mut(), channels, progress).is_ok();

        // SAFETY: the client is initialised and owned by `self`.
        alive = alive && unsafe { self.client.Start() }.is_ok();

        while alive && !stop.load(Ordering::Relaxed) {
            // SAFETY: `wake` is a live event handle owned by `self`.
            unsafe { WaitForSingleObject(self.wake, WAKE_MILLISECONDS) };

            // A device that has gone away ends the feeding; the position falls back to what
            // was pulled, and stopping still works.
            alive = self.feed(source.as_mut(), channels, progress).is_ok();
        }

        while !alive && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(u64::from(
                WAKE_MILLISECONDS,
            )));
        }

        // SAFETY: as above. Stopping a device that has already gone away fails harmlessly.
        let _ = unsafe { self.client.Stop() };
    }

    /// Fills whatever room the device's buffer has.
    ///
    /// Once the source is exhausted this writes silence rather than nothing. A device left
    /// to run dry stops advancing its position — which would strand the playhead a buffer
    /// short of the end instead of letting it arrive. [`Progress::at_end`] is how the player
    /// learns the difference.
    fn feed(
        &self,
        source: &mut dyn AudioSource,
        channels: usize,
        progress: &Progress,
    ) -> windows::core::Result<()> {
        // SAFETY: `GetBuffer` hands back room for exactly `frames` frames of the format the
        // stream was opened with — `channels` 32-bit floats each, suitably aligned — and that
        // room is ours until the matching `ReleaseBuffer`.
        unsafe {
            let frames = self
                .buffer_frames
                .saturating_sub(self.client.GetCurrentPadding()?);
            if frames == 0 {
                return Ok(());
            }

            let room = self.render.GetBuffer(frames)?;
            let samples =
                std::slice::from_raw_parts_mut(room.cast::<f32>(), frames as usize * channels);

            let read = if progress.at_end.load(Ordering::Relaxed) {
                0
            } else {
                source.read(samples)
            };

            if read < frames as usize {
                progress.at_end.store(true, Ordering::Relaxed);
                samples[read * channels..].fill(0.0);
            }

            progress
                .frames_read
                .fetch_add(read as i64, Ordering::Relaxed);

            self.render.ReleaseBuffer(frames, 0)
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the handle was created in `open` and is closed nowhere else.
        let _ = unsafe { CloseHandle(self.wake) };
    }
}

/// An output that uses the sound card when there is one, and silence otherwise.
///
/// A missing or broken output device degrades to silent playback rather than to no playback:
/// being unable to hear the timeline should not stop you cutting it.
pub fn default_output() -> Box<dyn AudioOutput> {
    if WasapiAudioOutput::is_available() {
        Box::new(WasapiAudioOutput::new())
    } else {
        Box::new(super::output::SilentAudioOutput::new())
    }
}
