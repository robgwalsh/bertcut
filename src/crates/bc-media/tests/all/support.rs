//! What the ffmpeg-dependent tests share: one located runtime for the whole binary, and a
//! scratch directory per test that is also its state root.
//!
//! A test that needs FFmpeg and finds none passes, having said so — `tools/ffmpeg` is
//! gitignored and a fresh checkout has not fetched it yet. CI fetches it before the tests
//! for exactly that reason: a skip is silent in a summary line.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use bc_media::{CapabilityCache, FfmpegRuntime, MediaProber, ProbeResult, SourceIndexCache};

/// The runtime every test in this binary uses, or `None` when no FFmpeg 8+ build is found.
///
/// Located once: the hardware probe is several process launches, and its answer cannot
/// change while the tests run. Its capability cache is a directory of its own under the
/// system's temp, never the user's profile.
pub fn runtime() -> Option<&'static FfmpegRuntime> {
    static RUNTIME: OnceLock<Option<FfmpegRuntime>> = OnceLock::new();

    RUNTIME
        .get_or_init(|| {
            let cache = std::env::temp_dir()
                .join("bertcut-tests")
                .join("capabilities");
            let located = FfmpegRuntime::locate(None, &CapabilityCache::in_directory(&cache));

            match located {
                Ok(runtime) => match bc_media::decode::ensure_loaded(runtime.directory()) {
                    Ok(_) => Some(runtime),
                    Err(error) => {
                        eprintln!("skipping ffmpeg tests: {error}");
                        None
                    }
                },
                Err(_) => {
                    eprintln!("skipping ffmpeg tests: no FFmpeg 8+ build found");
                    None
                }
            }
        })
        .as_ref()
}

/// One test's scratch space. Deleted when it goes out of scope.
pub struct Scratch {
    pub runtime: &'static FfmpegRuntime,
    directory: tempfile::TempDir,
}

impl Scratch {
    /// `None` when there is no FFmpeg to test against, which a test answers by returning.
    pub fn new() -> Option<Scratch> {
        Some(Scratch {
            runtime: runtime()?,
            directory: tempfile::tempdir().expect("a temp directory"),
        })
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    /// This test's own `cache` directory.
    pub fn cache(&self) -> PathBuf {
        self.path("cache")
    }

    pub fn prober(&self) -> MediaProber {
        MediaProber::new(self.runtime, SourceIndexCache::in_directory(&self.cache()))
    }

    pub fn probe(&self, path: &Path) -> ProbeResult {
        self.prober().probe(path).expect("the fixture should probe")
    }

    /// Runs ffmpeg to build a fixture, failing the test with its stderr if it refuses.
    pub fn ffmpeg(&self, args: &[&str]) {
        let captured = bc_media::process::run(
            &self.runtime.ffmpeg_path(),
            args,
            std::time::Duration::from_secs(120),
        )
        .expect("ffmpeg should start");

        assert!(
            captured.succeeded(),
            "Failed to build the test source: {}",
            captured.stderr
        );
    }

    /// A flat black clip run through `filter`, at 30 fps and `size` (`WxH`).
    pub fn filtered_source(&self, name: &str, filter: &str, seconds: u32, size: &str) -> PathBuf {
        let path = self.path(name);
        let input = format!("color=c=black:size={size}:rate=30:duration={seconds}");

        self.ffmpeg(&[
            "-hide_banner",
            "-y",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-vf",
            filter,
            "-c:v",
            "libopenh264",
            "-b:v",
            "4M",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-fps_mode",
            "cfr",
            "-r",
            "30",
            path.to_str().expect("a UTF-8 temp path"),
        ]);

        path
    }

    /// A clip whose every frame is a distinct flat colour, so a decoded frame's identity
    /// can be read straight off any single pixel.
    ///
    /// Each frame's red channel steps by 2, giving 120 unambiguous frames. A long GOP forces
    /// real seek-and-discard work rather than landing on a keyframe every time.
    pub fn counting_source(&self, frames: u32) -> PathBuf {
        let path = self.path("counter.mp4");
        let input = format!(
            "color=c=black:size=320x240:rate=30:duration={}",
            f64::from(frames) / 30.0
        );
        let count = frames.to_string();

        self.ffmpeg(&[
            "-hide_banner",
            "-y",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-vf",
            "geq=r='2*N':g='0':b='0'",
            "-c:v",
            "libopenh264",
            "-b:v",
            "4M",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-fps_mode",
            "cfr",
            "-r",
            "30",
            "-frames:v",
            &count,
            path.to_str().expect("a UTF-8 temp path"),
        ]);

        path
    }

    /// The preview pump's fixture: every frame's red channel is its own index, with a long
    /// GOP so a backwards step is a real seek rather than a lucky landing on a keyframe.
    pub fn pump_counting_source(&self, frames: u32) -> PathBuf {
        let path = self.path("counter.mp4");
        let input = format!(
            "color=c=black:size=320x240:rate=30:duration={}",
            f64::from(frames) / 30.0
        );
        let count = frames.to_string();

        self.ffmpeg(&[
            "-hide_banner",
            "-y",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-vf",
            "geq=r='N':g='0':b='0'",
            "-c:v",
            "libopenh264",
            "-b:v",
            "4M",
            "-g",
            "120",
            "-pix_fmt",
            "yuv420p",
            "-fps_mode",
            "cfr",
            "-r",
            "30",
            "-frames:v",
            &count,
            path.to_str().expect("a UTF-8 temp path"),
        ]);

        path
    }
}
