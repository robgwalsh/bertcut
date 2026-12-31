use std::time::Duration;

/// One completed progress block from ffmpeg's `-progress` stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProgressUpdate {
    pub out_time_microseconds: i64,
    pub frame: i64,
    pub fps: Option<f64>,
    pub speed_multiple: Option<f64>,
    pub total_size_bytes: Option<i64>,
    pub is_final: bool,
}

impl ProgressUpdate {
    /// The output position. A negative value, which ffmpeg can print before the first
    /// frame, reads as zero.
    pub fn out_time(&self) -> Duration {
        Duration::from_micros(self.out_time_microseconds.max(0) as u64)
    }
}

/// Parses the key=value blocks ffmpeg writes to stdout under `-progress pipe:1`.
///
/// Each block ends with a `progress=continue` or `progress=end` line, so lines are
/// accumulated until one of those arrives.
///
/// **The trap this type exists to contain:** `out_time_ms` is misnamed. ffmpeg prints the
/// same microsecond value for both `out_time_us` and `out_time_ms` (see
/// `fftools/ffmpeg.c`), and has for over a decade. Treating it as milliseconds makes every
/// progress bar read 1000x too fast. Both keys are parsed here as microseconds.
///
/// Every numeric field can also be the literal string `N/A`, which appears at the start of
/// every encode before the first frame is written.
#[derive(Debug, Default)]
pub struct ProgressParser {
    out_time_us: i64,
    frame: i64,
    fps: Option<f64>,
    speed: Option<f64>,
    total_size: Option<i64>,
}

impl ProgressParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one line. Returns an update when the line completed a block.
    pub fn feed(&mut self, line: &str) -> Option<ProgressUpdate> {
        let (key, value) = line.split_once('=')?;
        let (key, value) = (key.trim(), value.trim());

        match key {
            // Both keys carry microseconds despite the name. Do not "fix" this to /1000.
            "out_time_us" | "out_time_ms" => {
                if let Some(us) = parse_long(value) {
                    self.out_time_us = us;
                }
            }

            // Fallback for builds that omit the numeric keys.
            "out_time" => {
                if self.out_time_us == 0
                    && let Some(from_text) = parse_timestamp(value)
                {
                    self.out_time_us = from_text;
                }
            }

            "frame" => {
                if let Some(frame) = parse_long(value) {
                    self.frame = frame;
                }
            }

            "fps" => self.fps = parse_double(value),

            // Formatted as "8.14x", or "N/A" before the first frame.
            "speed" => self.speed = value.strip_suffix('x').and_then(parse_double),

            "total_size" => self.total_size = parse_long(value),

            "progress" => {
                return Some(ProgressUpdate {
                    out_time_microseconds: self.out_time_us,
                    frame: self.frame,
                    fps: self.fps,
                    speed_multiple: self.speed,
                    total_size_bytes: self.total_size,
                    is_final: value == "end",
                });
            }

            _ => {}
        }

        None
    }
}

fn parse_long(value: &str) -> Option<i64> {
    value.parse().ok()
}

fn parse_double(value: &str) -> Option<f64> {
    // Digits only: Rust would otherwise read "nan" and "inf" as numbers.
    let numeric = value
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    if !numeric {
        return None;
    }
    value.trim().parse().ok()
}

/// Parses the `HH:MM:SS.ffffff` form into microseconds.
fn parse_timestamp(value: &str) -> Option<i64> {
    let (negative, body) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value),
    };

    let mut parts = body.split(':');
    let hours: i64 = parts.next()?.parse().ok()?;
    let minutes: i64 = parts.next()?.parse().ok()?;
    let seconds = parts.next()?;
    if parts.next().is_some() || !(0..60).contains(&minutes) {
        return None;
    }

    let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let whole: i64 = whole.parse().ok()?;
    if !(0..60).contains(&whole) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    // Microseconds are six digits; pad a shorter fraction and drop anything finer.
    let micros: i64 = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<6}")[..6].parse().ok()?
    };

    let total = ((hours * 60 + minutes) * 60 + whole) * 1_000_000 + micros;
    Some(if negative { -total } else { total })
}

/// Aggregates progress across the several ffmpeg processes one export runs.
///
/// `out_time` is a position on each process's *output* timeline, so the denominator is the
/// total kept duration, never the source duration.
#[derive(Debug, Clone)]
pub struct ExportProgress {
    step_weights: Vec<f64>,
    total: f64,
    completed_steps: usize,
    completed_weight: f64,
    fraction: f64,
}

impl ExportProgress {
    pub fn new(step_weights: Vec<f64>) -> Self {
        let total = step_weights.iter().sum();
        Self {
            step_weights,
            total,
            completed_steps: 0,
            completed_weight: 0.0,
            fraction: 0.0,
        }
    }

    /// Fraction complete in [0,1].
    pub fn fraction(&self) -> f64 {
        self.fraction
    }

    /// Reports progress within the current step.
    pub fn report(&mut self, step_seconds: f64, step_duration_seconds: f64) {
        if self.total <= 0.0 {
            return;
        }

        let within = if step_duration_seconds > 0.0 {
            (step_seconds / step_duration_seconds).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let weight = self
            .step_weights
            .get(self.completed_steps)
            .copied()
            .unwrap_or(0.0);
        self.fraction = ((self.completed_weight + within * weight) / self.total).clamp(0.0, 1.0);
    }

    /// Advances past the current step.
    pub fn complete_step(&mut self) {
        if let Some(weight) = self.step_weights.get(self.completed_steps) {
            self.completed_weight += weight;
        }
        self.completed_steps += 1;
        self.fraction = (self.completed_weight / self.total).clamp(0.0, 1.0);
    }
}
