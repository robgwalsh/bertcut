//! An editor with no window: a scratch state root, a silent audio device, and a queue the
//! test drains itself where the app would be woken by a window message.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bc_app::{Editor, StatePaths, TaskQueue};
use bc_core::input::EditorIntent;
use bc_media::audio::SilentAudioOutput;
use bc_media::{CapabilityCache, FfmpegRuntime};

/// The runtime every test in this binary uses, or `None` when no FFmpeg 8+ build is found.
fn runtime() -> Option<Arc<FfmpegRuntime>> {
    static RUNTIME: OnceLock<Option<Arc<FfmpegRuntime>>> = OnceLock::new();

    RUNTIME
        .get_or_init(|| {
            let cache = std::env::temp_dir()
                .join("bertcut-tests")
                .join("capabilities");
            let runtime = FfmpegRuntime::locate(None, &CapabilityCache::in_directory(&cache)).ok();

            if runtime.is_none() {
                eprintln!("skipping editor tests: no FFmpeg 8+ build found");
            }

            let runtime = runtime?;
            bc_media::decode::ensure_loaded(runtime.directory()).ok()?;
            Some(Arc::new(runtime))
        })
        .clone()
}

pub struct Rig {
    pub editor: Editor,
    queue: Arc<TaskQueue>,
    runtime: Arc<FfmpegRuntime>,

    // Last, so the editor has let go of every file under it before it is deleted.
    directory: tempfile::TempDir,
}

/// What is left of a rig once its editor has been handed to something else: the queue the
/// editor still posts to, and the directory its files are in. Keep it until that something
/// is gone.
pub struct Remains {
    pub queue: Arc<TaskQueue>,
    _directory: tempfile::TempDir,
}

impl Rig {
    /// Gives the editor away, to a window that wants to own one.
    pub fn into_editor(self) -> (Editor, Remains) {
        (
            self.editor,
            Remains {
                queue: self.queue,
                _directory: self.directory,
            },
        )
    }

    /// `None` when there is no FFmpeg to test against, which a test answers by returning.
    pub fn new() -> Option<Rig> {
        let runtime = runtime()?;
        let directory = tempfile::tempdir().expect("a temp directory");
        let queue = Arc::new(TaskQueue::polled());

        let editor = Editor::new(
            runtime.clone(),
            StatePaths::under(&directory.path().join("state")),
            queue.clone(),
            Box::new(|| Box::new(SilentAudioOutput::new())),
        );

        Some(Rig {
            editor,
            queue,
            runtime,
            directory,
        })
    }

    /// An editor with a clip of `seconds` at 30 fps open in it, and its picture on screen.
    pub fn with_clip(seconds: u32) -> Option<Rig> {
        let mut rig = Rig::new()?;
        let clip = rig.clip("clip.mp4", seconds);

        rig.editor.open(&clip.to_string_lossy());
        rig.settle();
        assert!(rig.editor.has_media(), "{}", rig.editor.status());

        Some(rig)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    /// A 320x240 clip at 30 fps over a tone, keyframed every 30 frames.
    pub fn clip(&self, name: &str, seconds: u32) -> PathBuf {
        let path = self.path(name);
        let video = format!("testsrc2=size=320x240:rate=30:duration={seconds}");
        let audio = format!("sine=frequency=440:sample_rate=48000:duration={seconds}");

        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &video,
            "-f",
            "lavfi",
            "-i",
            &audio,
            "-c:v",
            "libopenh264",
            "-b:v",
            "2M",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            &path.to_string_lossy(),
        ]);

        path
    }

    /// One 12-second recording holding the same six seconds of sound twice — the second
    /// angle of an event filmed once. The envelope never repeats inside an angle, so the
    /// only two places a stretch of it matches are itself and its twin.
    pub fn two_angle_clip(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        let audio = "aevalsrc='sin(2*PI*440*t)*(0.5+0.45*sin(2*PI*0.37*mod(t,6))\
                     *sin(2*PI*1.13*mod(t,6)+0.9*mod(t,6)*mod(t,6)))':s=48000:d=12";

        self.ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x240:rate=30:duration=12",
            "-f",
            "lavfi",
            "-i",
            audio,
            "-c:v",
            "libopenh264",
            "-b:v",
            "2M",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            &path.to_string_lossy(),
        ]);

        path
    }

    fn ffmpeg(&self, args: &[&str]) {
        let mut all = vec!["-hide_banner", "-loglevel", "error", "-y"];
        all.extend_from_slice(args);

        let status = std::process::Command::new(self.runtime.ffmpeg_path())
            .args(&all)
            .stdin(std::process::Stdio::null())
            .status()
            .expect("ffmpeg should start");

        assert!(status.success(), "ffmpeg failed: {all:?}");
    }

    pub fn key(&mut self, intent: EditorIntent) {
        self.editor.dispatch(intent);
        self.settle();
    }

    pub fn goto(&mut self, frame: i64) {
        self.editor.scrub_to(frame);
        self.settle();
    }

    /// Runs what has come back from other threads until nothing is owed: not busy, and the
    /// playhead's own frame on screen.
    pub fn settle(&mut self) {
        self.wait_for("the editor to settle", |editor| {
            !editor.is_busy() && editor.preview_settled()
        });
    }

    pub fn wait_for(&mut self, what: &str, done: impl Fn(&Editor) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);

        loop {
            let ran = self.queue.run_pending(&mut self.editor);
            self.editor.wait_for_preview_idle(Duration::from_millis(20));

            if ran == 0 && done(&self.editor) {
                return;
            }

            assert!(Instant::now() < deadline, "timed out waiting for {what}");
        }
    }
}

/// True when nothing else has the file open — an exclusive open, so it really tests the
/// handle.
pub fn is_unlocked(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .is_ok()
}

/// A picker that answers from the test: what to say next, and a record of what was asked.
#[derive(Clone, Default)]
pub struct ScriptedPicker {
    pub answer: Arc<std::sync::Mutex<Option<String>>>,
    pub asked: Arc<std::sync::Mutex<Vec<bc_core::picking::PickRequest>>>,
}

impl ScriptedPicker {
    pub fn will_answer(&self, path: &Path) {
        *self.answer.lock().unwrap() = Some(path.to_string_lossy().into_owned());
    }

    pub fn last(&self) -> bc_core::picking::PickRequest {
        self.asked
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a file to have been asked for")
    }
}

impl bc_app::FilePicker for ScriptedPicker {
    fn pick(&mut self, request: bc_core::picking::PickRequest, answer: bc_app::PickAnswer) {
        self.asked.lock().unwrap().push(request);
        answer(self.answer.lock().unwrap().take());
    }
}
