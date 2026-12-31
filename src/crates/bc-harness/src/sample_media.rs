//! Synthesises a clip to drive the editor with.
//!
//! A script that depends on a file sitting on this machine is a script that runs here and
//! nowhere else, so the harness makes its own. `testsrc2` prints a frame counter and a running
//! clock into the picture, which means a capture of the preview says which frame it is — the
//! playhead can be checked by looking rather than only by asserting.
//!
//! Encoded with `libopenh264` because `tools/fetch-ffmpeg.ps1` installs the LGPL build, which
//! has no libx264. Constant frame rate, so that a sample is the boring case and variable-rate
//! handling is exercised deliberately with a real recording instead.
//!
//! The audio is generated here as a WAV rather than with a lavfi expression, because it has to
//! be **aperiodic**: a repeating envelope correlates equally well at many offsets, and every
//! audio-sync assertion made against it would be meaningless. Writing the samples here also
//! makes the two-angle fixture exact — the second angle is the first one's envelope, not
//! something that merely resembles it.

use std::path::Path;
use std::process::{Command, Stdio};

const SAMPLE_RATE: usize = 48000;
const FPS: u32 = 30;

/// The generator .NET's `Random(seed)` is, number for number.
///
/// The fixtures were first written against it, and what a sync finds in them — to the frame —
/// is asserted by scripts older than this file. A different stream of numbers would be a
/// different recording, so the stream is kept.
pub struct DotNetRandom {
    state: [i32; 56],
    next: usize,
    next_p: usize,
}

impl DotNetRandom {
    pub fn new(seed: i32) -> Self {
        let mut state = [0i32; 56];
        let subtraction = if seed == i32::MIN {
            i32::MAX
        } else {
            seed.abs()
        };

        let mut mj = 161_803_398 - subtraction;
        state[55] = mj;

        let mut mk = 1i32;
        let mut ii = 0usize;

        for _ in 1..55 {
            ii += 21;
            if ii >= 55 {
                ii -= 55;
            }

            state[ii] = mk;
            mk = mj - mk;
            if mk < 0 {
                mk += i32::MAX;
            }

            mj = state[ii];
        }

        for _ in 1..5 {
            for i in 1..56 {
                let mut n = i + 30;
                if n >= 55 {
                    n -= 55;
                }

                state[i] = state[i].wrapping_sub(state[1 + n]);
                if state[i] < 0 {
                    state[i] += i32::MAX;
                }
            }
        }

        Self {
            state,
            next: 0,
            next_p: 21,
        }
    }

    pub fn next_double(&mut self) -> f64 {
        self.next = if self.next + 1 >= 56 {
            1
        } else {
            self.next + 1
        };
        self.next_p = if self.next_p + 1 >= 56 {
            1
        } else {
            self.next_p + 1
        };

        let mut value = self.state[self.next].wrapping_sub(self.state[self.next_p]);

        if value == i32::MAX {
            value -= 1;
        }
        if value < 0 {
            value += i32::MAX;
        }

        self.state[self.next] = value;

        f64::from(value) * (1.0 / f64::from(i32::MAX))
    }
}

/// One clip with a picture-stamped frame counter and a sound to go with it.
///
/// 640x360 unless a script asks otherwise, which is the shape every existing one expects. A
/// size is worth asking for when the question is about shapes — cutting a square region out
/// of a 4:3 recording, say, which a 16:9 sample cannot pose.
pub fn write(
    ffmpeg: &Path,
    path: &Path,
    seconds: usize,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let wav = path.with_extension("wav");
    write_wav(&wav, &event(seconds, 1))?;

    encode(ffmpeg, path, &wav, seconds, width, height)
}

/// One clip holding the same event twice: an angle, then the same angle again quieter and
/// noisier, as a second camera would have heard it.
///
/// This is the shape the audio sync exists for — one recording of an event filmed twice,
/// where the second half is to be cut out and overlaid onto the first. The identical envelope
/// in both halves is what makes an assertion about where the sync landed meaningful, and the
/// added noise is what stops it being a trivial exact match.
pub fn write_two_angles(
    ffmpeg: &Path,
    path: &Path,
    seconds_per_angle: usize,
) -> Result<(), String> {
    let first = event(seconds_per_angle, 7);
    let mut samples = vec![0i16; first.len() * 2];
    let mut noise = DotNetRandom::new(8);

    for (i, &sample) in first.iter().enumerate() {
        samples[i] = sample;
        samples[first.len() + i] =
            pcm((f64::from(sample) / f64::from(i16::MAX) * 0.6)
                + ((noise.next_double() - 0.5) * 0.05));
    }

    let wav = path.with_extension("wav");
    write_wav(&wav, &samples)?;

    encode(ffmpeg, path, &wav, seconds_per_angle * 2, 640, 360)
}

/// How long after the near camera the far one starts.
pub const CAMERAS_APART_SECONDS: usize = 4;

/// The room the near camera is standing in: close, with one early reflection.
const NEAR: &[(usize, f64)] = &[(SAMPLE_RATE * 13 / 1000, 0.25)];

/// The room the far camera is standing in, as a handful of reflections.
///
/// The early cluster is the part that matters. Arriving within a few milliseconds of the
/// direct sound, it rewrites the waveform inside a one-millisecond bucket while leaving the
/// loudness over ten milliseconds very nearly alone — which is the whole difference between
/// what the coarse pass of a sync measures and what the fine pass does.
const FAR: &[(usize, f64)] = &[
    (SAMPLE_RATE * 3 / 1000, 0.55),
    (SAMPLE_RATE * 5 / 1000, 0.48),
    (SAMPLE_RATE * 8 / 1000, 0.40),
    (SAMPLE_RATE * 11 / 1000, 0.34),
    (SAMPLE_RATE * 31 / 1000, 0.26),
    (SAMPLE_RATE * 57 / 1000, 0.18),
];

/// Two clips of one event, filmed by two cameras standing in different places and started
/// [`CAMERAS_APART_SECONDS`] apart.
///
/// The other shape the sync has to handle, and the harder one. [`write_two_angles`] makes its
/// second angle by scaling the first one's samples, so the two agree at every resolution —
/// which is realistic for one recording holding two takes, and not at all realistic for two
/// cameras. These hear the same event through different rooms and different microphones, so
/// they agree about how loud it was from moment to moment and disagree about the waveform
/// underneath, which is the case that used to be refused.
///
/// They are separate files, so the identity exclusion is not in play. The far camera starts
/// late and stops with the near one, so it is that much shorter — which also leaves it short
/// enough to be aimed at a wrong place on the timeline before a sync is asked to find the
/// right one.
pub fn write_two_cameras(
    ffmpeg: &Path,
    near: &Path,
    far: &Path,
    seconds: usize,
) -> Result<(), String> {
    if seconds <= CAMERAS_APART_SECONDS {
        return Err(format!(
            "sample-cameras needs more than {CAMERAS_APART_SECONDS} seconds, got {seconds}."
        ));
    }

    let world = event(seconds, 11);
    let far_seconds = seconds - CAMERAS_APART_SECONDS;

    let (wav_near, wav_far) = (near.with_extension("wav"), far.with_extension("wav"));

    write_wav(
        &wav_near,
        &heard(&world, 0, seconds, NEAR, 0.5, 0.85, 0.008, 21),
    )?;
    write_wav(
        &wav_far,
        &heard(
            &world,
            CAMERAS_APART_SECONDS * SAMPLE_RATE,
            far_seconds,
            FAR,
            0.08,
            0.45,
            0.05,
            22,
        ),
    )?;

    encode(ffmpeg, near, &wav_near, seconds, 640, 360)?;
    encode(ffmpeg, far, &wav_far, far_seconds, 640, 360)
}

/// What one camera made of the sound in the room.
///
/// `smoothing` is a one-pole low-pass coefficient, so the two microphones do not share a
/// frequency response either. The far one is duller, which is what standing further away
/// sounds like.
#[allow(clippy::too_many_arguments)]
fn heard(
    world: &[i16],
    start: usize,
    seconds: usize,
    room: &[(usize, f64)],
    smoothing: f64,
    gain: f64,
    hiss: f64,
    seed: i32,
) -> Vec<i16> {
    let mut noise = DotNetRandom::new(seed);
    let mut result = vec![0i16; seconds * SAMPLE_RATE];
    let mut low = 0.0f64;
    let full = f64::from(i16::MAX);

    for (i, out) in result.iter_mut().enumerate() {
        let n = start + i;
        let mut wet = f64::from(world[n]) / full;

        for &(delay, level) in room {
            if n >= delay {
                wet += f64::from(world[n - delay]) / full * level;
            }
        }

        low += smoothing * (wet - low);
        *out = pcm((low * gain) + ((noise.next_double() - 0.5) * hiss * 2.0));
    }

    result
}

/// A 440 Hz tone under a slowly varying, non-repeating loudness curve.
///
/// The envelope is a linearly interpolated random walk at ten points a second. Slow enough to
/// survive AAC, structured enough for a correlation to lock onto, and — because it is a walk
/// rather than a waveform — it never repeats within a clip.
fn event(seconds: usize, seed: i32) -> Vec<i16> {
    const PER_POINT: usize = SAMPLE_RATE / 10;

    let count = seconds * SAMPLE_RATE;
    let mut random = DotNetRandom::new(seed);
    let points: Vec<f64> = (0..(count / PER_POINT) + 2)
        .map(|_| 0.15 + (random.next_double() * 0.85))
        .collect();

    (0..count)
        .map(|i| {
            let index = i / PER_POINT;
            let t = (i % PER_POINT) as f64 / PER_POINT as f64;
            let envelope = points[index] + ((points[index + 1] - points[index]) * t);

            pcm(envelope
                * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / SAMPLE_RATE as f64).sin()
                * 0.7)
        })
        .collect()
}

fn pcm(value: f64) -> i16 {
    (value * f64::from(i16::MAX)).clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

fn make_parent(path: &Path) -> Result<(), String> {
    match path.parent() {
        Some(directory) if !directory.as_os_str().is_empty() => {
            std::fs::create_dir_all(directory).map_err(|error| error.to_string())
        }
        _ => Ok(()),
    }
}

fn write_wav(path: &Path, samples: &[i16]) -> Result<(), String> {
    make_parent(path)?;

    let data_bytes = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);

    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes()); // PCM header length
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&(SAMPLE_RATE as u32).to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE as u32 * 2).to_le_bytes()); // byte rate
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());

    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }

    std::fs::write(path, bytes).map_err(|error| error.to_string())
}

/// Encodes one picture-and-sound pair, at a size the caller may choose.
fn encode(
    ffmpeg: &Path,
    path: &Path,
    wav: &Path,
    seconds: usize,
    width: u32,
    height: u32,
) -> Result<(), String> {
    make_parent(path)?;

    let source = format!("testsrc2=size={width}x{height}:rate={FPS}:duration={seconds}");
    let rate = FPS.to_string();
    let (wav_text, path_text) = (wav.to_string_lossy(), path.to_string_lossy());

    let result = run(
        ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &source,
            "-i",
            &wav_text,
            "-c:v",
            "libopenh264",
            "-b:v",
            "4M",
            "-g",
            "30",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-fps_mode",
            "cfr",
            "-r",
            &rate,
            "-shortest",
            &path_text,
        ],
    );

    // The WAV was scaffolding; leaving it beside the clip would confuse a later 'open'.
    let _ = std::fs::remove_file(wav);

    result
}

/// A silent GIF, at a rate that is neither the project's nor a whole number.
///
/// The fixture for importing a GIF as a segment, and deliberately awkward on both counts a GIF
/// is awkward: it carries no audio, and its rate does not divide the timeline's. Twelve frames
/// a second in a 1/100 time base gives 12.5 as the average rate ffprobe reports, so a clip of
/// it lands on a fractional number of timeline frames and has to be floored.
///
/// Two passes, because one is visibly worse: `palettegen` chooses 256 colours for the whole
/// clip and `paletteuse` maps to them, where letting the GIF encoder pick per frame bands
/// every gradient in the picture.
pub fn write_gif(ffmpeg: &Path, path: &Path, seconds: usize) -> Result<(), String> {
    make_parent(path)?;

    let source = format!("testsrc2=size=320x240:rate=15:duration={seconds}");
    let palette = path.with_extension("palette.png");
    let (palette_text, path_text) = (palette.to_string_lossy(), path.to_string_lossy());

    run(
        ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &source,
            "-vf",
            "fps=12,scale=320:-1:flags=lanczos,palettegen=stats_mode=diff",
            &palette_text,
        ],
    )?;

    let result = run(
        ffmpeg,
        &[
            "-hide_banner",
            "-y",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            &source,
            "-i",
            &palette_text,
            "-lavfi",
            "fps=12,scale=320:-1:flags=lanczos[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle",
            &path_text,
        ],
    );

    let _ = std::fs::remove_file(&palette);

    result
}

/// Runs ffmpeg and fails with its diagnostics when it does.
fn run(ffmpeg: &Path, arguments: &[&str]) -> Result<(), String> {
    let output = Command::new(ffmpeg)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|_| format!("Could not start {}.", ffmpeg.display()))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg could not write the sample: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}
