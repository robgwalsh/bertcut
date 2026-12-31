//! The real editor and the real window contents, hosted where nothing can see them.
//!
//! Nothing here synthesises operating-system input. Keys are resolved through the real key
//! map and handed to the real dispatch point, and pointer gestures go to the same
//! press-move-release methods the window procedure calls, so the app under test is the app the
//! user runs — but the keystrokes exist only inside this process and cannot land in whatever
//! the user is typing into.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bc_app::{Editor, StatePaths, TaskQueue};
use bc_core::input::{EditorIntent, EditorKey, EditorModifiers};
use bc_core::session::{app_paths, key_binding_store};
use bc_media::audio::{SilentAudioOutput, WasapiAudioOutput};
use bc_media::decode::DecodedFrame;
use bc_media::{CapabilityCache, FfmpegRuntime};
use bc_ui::Scene;
use bc_ui::d2d::{Graphics, ensure_com};
use bc_ui::shell::Shell;

use crate::options::HarnessOptions;
use crate::picker::FakePicker;

/// The client area of the app's 1180x760 window, which is what the shell is laid out in.
pub const WINDOW_WIDTH: f64 = 1167.0;
pub const WINDOW_HEIGHT: f64 = 725.0;

pub struct Session {
    pub editor: Editor,
    pub shell: Shell,
    pub graphics: Graphics,

    /// What the editor asks for a file. It answers from the script.
    pub picker: FakePicker,

    /// The codec build the editor is decoding with, so samples are encoded by the same one.
    pub runtime: Arc<FfmpegRuntime>,

    queue: Arc<TaskQueue>,
    busy_timeout: Duration,
}

impl Session {
    /// Boots the codec runtime, the editor and the shell, on the calling thread.
    ///
    /// The state root has already been pointed at this run's own directory: every path in the
    /// app reads it on access, so a run cannot inherit the user's sessions or overwrite their
    /// key bindings.
    pub fn start(options: &HarnessOptions, system_scale: f64) -> Result<Session, String> {
        let root = app_paths::root();
        std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;

        // What this build of FFmpeg can do is the same answer every run, and asking costs
        // half a second of child processes. Kept beside the runs rather than in one of them,
        // and never in the user's profile.
        let capabilities = std::env::temp_dir()
            .join("bertcut-harness")
            .join("capabilities");

        let runtime = FfmpegRuntime::locate(None, &CapabilityCache::in_directory(&capabilities))
            .map_err(|error| error.to_string())?;
        bc_media::decode::ensure_loaded(runtime.directory()).map_err(|error| error.to_string())?;

        let runtime = Arc::new(runtime);

        ensure_com();
        let graphics =
            Graphics::new().map_err(|error| format!("Direct2D would not start: {error}"))?;

        let queue = Arc::new(TaskQueue::polled());
        let audio = options.audio;

        // Silent unless the run explicitly asked for sound. An editor nobody can see that
        // played through the speakers would still interrupt whoever is at the keyboard.
        let mut editor = Editor::new(
            Arc::clone(&runtime),
            StatePaths::under(&root),
            queue.clone(),
            Box::new(move || {
                if audio {
                    Box::new(WasapiAudioOutput::new())
                } else {
                    Box::new(SilentAudioOutput::new())
                }
            }),
        );

        // Answers from the script. A real picker would appear on the user's screen.
        let picker = FakePicker::default();
        editor.set_picker(Box::new(picker.clone()));

        let mut shell = Shell::new(key_binding_store::load(), Some(app_paths::controls()));
        shell.set_size(
            &mut editor,
            &graphics,
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
            options.scale.unwrap_or(system_scale),
        );

        let mut session = Session {
            editor,
            shell,
            graphics,
            picker,
            runtime,
            queue,
            busy_timeout: Duration::from_millis(options.busy_timeout_ms),
        };

        session.settle(0)?;

        Ok(session)
    }

    /// One turn of what the window's message loop does: what other threads sent back, a tick
    /// of the transport if it is running, and the shell catching up with the result.
    fn turn(&mut self) {
        self.queue.run_pending(&mut self.editor);

        // The window ticks once a frame for as long as the transport runs, so a run that is
        // waiting is a run in which playback is advancing.
        if !self.editor.is_stopped() {
            self.editor.tick();
        } else {
            self.editor.poll();
        }

        self.shell.sync(&mut self.editor);
    }

    /// Runs the app forward until it has nothing left to do.
    ///
    /// Busy is the only signal that an open or import has finished: it brackets every
    /// background step in those paths, and the ffprobe round-trip behind them outlasts any
    /// number of empty turns.
    ///
    /// Frames are composited on a thread of their own, so the picture is not ready just
    /// because nothing is owed. A loop rather than a wait, because presenting a frame can ask
    /// for another: the preview pane sizes itself to the picture, so the first frame of a
    /// newly opened video is what settles how much detail is worth compositing, and that
    /// answer sends it back to be rendered again at the size it should have been.
    pub fn settle(&mut self, quiet_ms: u64) -> Result<(), String> {
        let timeout = self.busy_timeout;
        let clock = Instant::now();

        loop {
            self.turn();

            if !self.editor.is_busy() {
                break;
            }

            if clock.elapsed() >= timeout {
                return Err(format!(
                    "The editor was still busy after {} ms.",
                    timeout.as_millis()
                ));
            }

            std::thread::sleep(Duration::from_millis(1));
        }

        let rendering = Instant::now();

        loop {
            self.editor.wait_for_preview_idle(Duration::from_millis(20));

            // The shell is asked after the frame is up and before the question, because its
            // answer to a new picture can be a new size, which takes the picture down again.
            let ran = self.queue.run_pending(&mut self.editor);
            self.shell.sync(&mut self.editor);

            if ran == 0 && !self.editor.is_busy() && self.editor.preview_settled() {
                break;
            }

            if rendering.elapsed() >= timeout {
                return Err(format!(
                    "The preview never caught up with the playhead after {} ms.",
                    timeout.as_millis()
                ));
            }
        }

        if quiet_ms > 0 {
            let quiet = Instant::now();

            while quiet.elapsed() < Duration::from_millis(quiet_ms) {
                self.turn();
                std::thread::sleep(Duration::from_millis(5));
            }

            self.editor.wait_for_preview_idle(Duration::from_millis(20));
            self.queue.run_pending(&mut self.editor);
        }

        self.shell.sync(&mut self.editor);
        self.shell.settle_animations();

        Ok(())
    }

    /// Resolves a gesture through the live key map and dispatches what it means. Returns the
    /// intent that ran, or `None` when the gesture is unbound in this mode.
    pub fn press_key(&mut self, key: EditorKey, modifiers: EditorModifiers) -> EditorIntent {
        let intent = self
            .shell
            .bindings()
            .resolve(key, modifiers, self.editor.mode());

        if intent != EditorIntent::None {
            self.dispatch(intent);
        }

        intent
    }

    /// Carries out an intent through the window's own dispatch point.
    pub fn dispatch(&mut self, intent: EditorIntent) {
        self.shell.invoke(&mut self.editor, intent);
    }

    /// The window's contents, painted into memory at the size it is laid out at.
    pub fn capture(&mut self) -> Result<DecodedFrame, String> {
        let mut scene = Scene::new();
        self.shell.paint(&self.editor, &self.graphics, &mut scene);

        let video = self.editor.current_frame().map(|lease| &**lease);

        self.graphics
            .capture(&scene, video, WINDOW_WIDTH as u32, WINDOW_HEIGHT as u32)
            .map_err(|error| format!("the window could not be painted: {error}"))
    }

    /// Lets go the way closing the window does, so the session flush runs — into the scratch
    /// state directory, which is the only place this run has written.
    pub fn close(mut self) {
        self.editor.flush_session();
    }
}

/// The part of a capture one element occupies, as a picture of its own.
pub fn crop(frame: &DecodedFrame, x: f64, y: f64, width: f64, height: f64) -> Option<DecodedFrame> {
    let left = x.floor().max(0.0) as usize;
    let top = y.floor().max(0.0) as usize;
    let right = ((x + width).ceil().max(0.0) as usize).min(frame.width() as usize);
    let bottom = ((y + height).ceil().max(0.0) as usize).min(frame.height() as usize);

    if right <= left || bottom <= top {
        return None;
    }

    let mut part = DecodedFrame::new((right - left) as i32, (bottom - top) as i32);
    let (from, to) = (frame.stride(), part.stride());
    let bytes = (right - left) * 4;

    for row in 0..bottom - top {
        let source = ((top + row) * from) + (left * 4);
        let target = row * to;

        part.pixels_mut()[target..target + bytes]
            .copy_from_slice(&frame.pixels()[source..source + bytes]);
    }

    Some(part)
}

/// True when a capture contains more than one colour.
///
/// The failure this guards against is silent: a shell that painted nothing produces a
/// perfectly valid PNG of a single flat colour, and every assertion downstream would pass
/// while the pictures showed nothing at all.
pub fn has_content(frame: &DecodedFrame) -> bool {
    let row = frame.width() as usize * 4;
    let stride = frame.stride();
    let pixels = frame.pixels();
    let first = &pixels[..4];

    (0..frame.height() as usize).any(|y| {
        pixels[y * stride..(y * stride) + row]
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel != first)
    })
}
