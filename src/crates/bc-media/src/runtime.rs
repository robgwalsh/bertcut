use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use bc_core::export::EncoderCapabilities;

use crate::capability_cache::CapabilityCache;
use crate::process;

/// Locates the ffmpeg build BertCut runs against and reports what it can do.
///
/// The probe order is deliberate: the copy shipped beside the app wins over anything on
/// PATH. A stale system ffmpeg is a real hazard — the development machine has a 2020 build
/// in `C:\Program Files\ffmpeg` — and silently binding to it would produce mystifying
/// failures, because the in-process decoder is bound to the 8.1 ABI.
///
/// Capabilities are feature-probed from `-encoders` and `-filters` rather than inferred
/// from the version string, since build variants differ in what they include far more than
/// versions do.
///
/// Those listings answer a question about the *build*, though, and what the export needs to
/// know is about the *machine*. One binary serves every user, so it names NVENC, Quick
/// Sync, AMF and `cuda` whatever card is fitted. Anything hardware-dependent is therefore
/// confirmed by use — see `probe_hardware` — and dropped when it does not work, so
/// `EncoderCapabilities::select_video_encoder` falls through to the next choice instead of
/// picking an encoder that cannot run.
#[derive(Debug, Clone)]
pub struct FfmpegRuntime {
    directory: PathBuf,
    version: String,
    capabilities: EncoderCapabilities,
    launches: usize,
}

/// The minimum avcodec major version. FFmpeg 8.1 ships avcodec 62, which is the ABI the
/// checked-in bindings were generated against.
pub const MINIMUM_AVCODEC_MAJOR: u32 = 62;

/// No usable ffmpeg was found; `tried` is everywhere that was looked.
#[derive(Debug, Clone)]
pub struct LocateError {
    pub tried: Vec<PathBuf>,
}

impl fmt::Display for LocateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "No usable FFmpeg {MINIMUM_AVCODEC_MAJOR}+ build was found. Run tools/fetch-ffmpeg.ps1 to install one."
        )?;
        write!(f, "Looked in:")?;
        for directory in &self.tried {
            write!(f, "\n  {}", directory.display())?;
        }
        Ok(())
    }
}

impl std::error::Error for LocateError {}

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

impl FfmpegRuntime {
    /// Folder holding ffmpeg.exe, ffprobe.exe, and the shared libraries.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn ffmpeg_path(&self) -> PathBuf {
        self.directory.join("ffmpeg.exe")
    }

    pub fn ffprobe_path(&self) -> PathBuf {
        self.directory.join("ffprobe.exe")
    }

    /// The first line of the version banner, for diagnostics.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn capabilities(&self) -> &EncoderCapabilities {
        &self.capabilities
    }

    /// Child processes it took to find this out.
    ///
    /// The cost the capability cache removes is real — five to eight process launches, each
    /// mapping ~139 MB of shared libraries and self-measured at 150-300 ms — but timing it in
    /// a test fails on a busy machine. Counting launches pins the rule instead, which is the
    /// trade `VideoDecoder::seek_count` already makes for seeks. A cache hit is zero.
    pub fn probe_launches(&self) -> usize {
        self.launches
    }

    /// Finds a usable ffmpeg, or fails with an actionable message.
    pub fn locate(
        explicit_directory: Option<&Path>,
        cache: &CapabilityCache,
    ) -> Result<FfmpegRuntime, LocateError> {
        let mut tried = Vec::new();

        for candidate in candidate_directories(explicit_directory) {
            tried.push(candidate.clone());

            let exe = candidate.join("ffmpeg.exe");
            if !exe.is_file() || !candidate.join("ffprobe.exe").is_file() {
                continue;
            }

            // The whole of the work below was measured and written down last time this exact
            // binary was seen. A hit launches nothing — not even -version, whose banner is
            // stored rather than re-read — which is what takes ffmpeg off the path between
            // the process starting and the window existing.
            if let Some((version, capabilities)) = cache.load(&exe) {
                return Ok(FfmpegRuntime {
                    directory: candidate,
                    version,
                    capabilities,
                    launches: 0,
                });
            }

            let mut launches = 0usize;
            let mut listing = |args: &[&str]| {
                launches += 1;
                try_run(&exe, args)
            };

            let Some(banner) = listing(&["-hide_banner", "-version"]) else {
                continue;
            };
            if !is_recent_enough(&candidate, &banner) {
                continue;
            }

            let mut encoders =
                parse_names(&listing(&["-hide_banner", "-encoders"]).unwrap_or_default());
            let filters = parse_names(&listing(&["-hide_banner", "-filters"]).unwrap_or_default());
            let lists_cuda = listing(&["-hide_banner", "-hwaccels"])
                .unwrap_or_default()
                .contains("cuda");

            // Anything hardware-dependent that did not prove itself comes back out of the
            // set, including the ones the probe never reached — an unprobed encoder is an
            // unknown one, and claiming it is exactly the mistake this exists to stop.
            let hardware = probe_hardware(&exe, &encoders, lists_cuda, &mut launches);
            for name in HARDWARE_H264_ENCODERS {
                if !hardware.working_encoders.contains(name) {
                    encoders.remove(name);
                }
            }

            let version = banner.lines().next().unwrap_or("").trim().to_owned();
            let capabilities = EncoderCapabilities {
                encoders,
                filters,
                has_cuda_hwaccel: hardware.cuda_decode,
            };

            cache.save(&exe, &version, &capabilities);

            return Ok(FfmpegRuntime {
                directory: candidate,
                version,
                capabilities,
                launches,
            });
        }

        Err(LocateError { tried })
    }
}

fn candidate_directories(explicit_directory: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    candidates.extend(explicit_directory.map(Path::to_owned));

    let base = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned));

    if let Some(base) = &base {
        // Beside the app, which is where the build puts it.
        candidates.push(base.join("ffmpeg"));
        candidates.push(base.clone());

        // The repo copy, so tests and the harness work from a source tree.
        if let Some(repo) = find_repo_root(base) {
            candidates.push(repo.join("tools").join("ffmpeg"));
        }
    }

    // A copy the user installed themselves. In the profile rather than under LocalAppData,
    // because %LOCALAPPDATA%\BertCut is the Velopack install directory and the installer
    // empties it — an ffmpeg put there would survive exactly until the next update.
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        candidates.push(PathBuf::from(profile).join(".bertcut").join("ffmpeg"));
    }

    // The location that used to be, still honoured for anyone who put one there.
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("BertCut").join("ffmpeg"));
    }

    // PATH last, and still subject to the version check.
    if let Some(path) = std::env::var_os("PATH") {
        candidates
            .extend(std::env::split_paths(&path).filter(|entry| !entry.as_os_str().is_empty()));
    }

    candidates
}

/// The checkout an exe was built in: the nearest directory above it holding the workspace's
/// lock file.
fn find_repo_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|directory| directory.join("Cargo.lock").is_file())
        .map(Path::to_owned)
}

/// Rejects builds older than the ABI the in-process decoder expects.
fn is_recent_enough(directory: &Path, banner: &str) -> bool {
    // Prefer the shared libraries' own major version when present — it is the number that
    // actually has to match the bindings.
    if let Some(major) = avcodec_major_in(directory) {
        return major >= MINIMUM_AVCODEC_MAJOR;
    }

    // Static builds have no DLLs; fall back to the reported release.
    release_of(banner).is_some_and(|release| release >= 8)
}

fn avcodec_major_in(directory: &Path) -> Option<u32> {
    std::fs::read_dir(directory)
        .ok()?
        .flatten()
        .find_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            name.strip_prefix("avcodec-")?
                .strip_suffix(".dll")?
                .parse()
                .ok()
        })
}

/// The major release in `ffmpeg version n8.1-...` or `ffmpeg version 8.1`.
fn release_of(banner: &str) -> Option<u32> {
    let rest = &banner[banner.find("ffmpeg version ")? + "ffmpeg version ".len()..];
    let rest = rest.strip_prefix('n').unwrap_or(rest);
    let digits = rest.split('.').next().filter(|_| rest.contains('.'))?;

    digits.parse().ok()
}

/// Extracts codec/filter names from the tabular `-encoders` / `-filters` output, where each
/// entry is a flags column followed by the name.
///
/// The two tables do not agree on the flags column width — `-encoders` uses six characters
/// (`V....D`) while `-filters` in FFmpeg 8.x uses two (`TS`, `..`), having been three in
/// older builds. Two to six covers all of them. The legend lines above each table
/// (`T.. = Timeline support`, `A = Audio input/output`) do not match, because the token
/// after the flags must be a bare identifier rather than `=`.
pub(crate) fn parse_names(output: &str) -> HashSet<String> {
    output
        .lines()
        .filter_map(table_row_name)
        .map(str::to_owned)
        .collect()
}

fn table_row_name(line: &str) -> Option<&str> {
    let mut fields = line.split_whitespace();
    let (flags, name) = (fields.next()?, fields.next()?);

    // A third column must follow: the name is a field in a table, not the end of a line.
    fields.next()?;

    let flags_ok = (2..=6).contains(&flags.len())
        && flags.bytes().all(|b| b.is_ascii_uppercase() || b == b'.');
    let name_ok = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');

    (flags_ok && name_ok).then_some(name)
}

/// Runs ffmpeg for a listing. `-version` writes to stdout, but some builds report parts on
/// stderr.
fn try_run(exe: &Path, args: &[&str]) -> Option<String> {
    let captured = process::run(exe, args, PROBE_TIMEOUT).ok()?;
    Some(if captured.stdout.is_empty() {
        captured.stderr
    } else {
        captured.stdout
    })
}

/// The H.264 encoders that need a particular piece of hardware behind them, in the order
/// `EncoderCapabilities::select_video_encoder` prefers them.
const HARDWARE_H264_ENCODERS: [&str; 3] = ["h264_nvenc", "h264_qsv", "h264_amf"];

/// What this machine's hardware will actually do, as opposed to what ffmpeg lists.
#[derive(Debug, Clone)]
struct HardwareProbe {
    working_encoders: HashSet<String>,
    cuda_decode: bool,
}

/// Keyed by ffmpeg path, because the answer is a property of this machine and cannot change
/// while the process runs. Without it every `locate` — one per test fixture — would pay for
/// the probe again.
static PROBE_CACHE: LazyLock<Mutex<HashMap<PathBuf, HardwareProbe>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Narrows the listed capabilities to the ones that work here, by using them.
///
/// This is the difference between a build's features and a machine's. BtbN ships one binary
/// for everyone, so `-encoders` names `h264_nvenc`, `h264_qsv` and `h264_amf`, and
/// `-hwaccels` names `cuda`, on a machine with none of them — those listings report what
/// was compiled in and nothing else. Selecting from them directly picked NVENC everywhere
/// and exported successfully only on a machine that happened to have an NVIDIA card;
/// anywhere else every export died at `Cannot load nvcuda.dll`, and the GitHub runner was
/// the first machine without one to try it.
fn probe_hardware(
    exe: &Path,
    listed: &HashSet<String>,
    lists_cuda: bool,
    launches: &mut usize,
) -> HardwareProbe {
    // Held across the probe: two fixtures asking at once should cost one answer, not two.
    let mut cache = PROBE_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(known) = cache.get(exe) {
        return known.clone();
    }

    let mut succeeds = |args: &[&str]| {
        *launches += 1;
        process::run(exe, args, PROBE_TIMEOUT).is_ok_and(|captured| captured.succeeded())
    };

    // Preference order, and it stops at the first that works: select_video_encoder would
    // never reach the ones behind it, so probing them is startup latency spent on an answer
    // nothing reads. Each probe launches ffmpeg — around 300 ms for one that succeeds, under
    // 150 ms for one that fails at device initialisation.
    //
    // 256x256 clears every hardware encoder's minimum dimensions; the failures are the fast
    // case, since a missing device fails at initialisation rather than after any work.
    let working = HARDWARE_H264_ENCODERS.iter().find(|&&encoder| {
        listed.contains(encoder)
            && succeeds(&[
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=256x256:r=25:d=0.04",
                "-c:v",
                encoder,
                "-frames:v",
                "1",
                "-f",
                "null",
                "-",
            ])
    });

    // Whether a CUDA device opens here — which is what `-hwaccel cuda` needs and what
    // `-hwaccels` listing it does not promise.
    let cuda_decode = lists_cuda
        && succeeds(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-init_hw_device",
            "cuda",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:r=25:d=0.04",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]);

    let probe = HardwareProbe {
        working_encoders: working.into_iter().map(|&name| name.to_owned()).collect(),
        cuda_decode,
    };

    cache.insert(exe.to_owned(), probe.clone());
    probe
}
