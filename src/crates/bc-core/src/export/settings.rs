use std::collections::HashSet;
use std::path::Path;

use super::ExportError;

/// Video encoders BertCut knows how to configure, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoEncoder {
    /// NVIDIA NVENC. Present on this project's target machine.
    H264Nvenc,

    /// Intel Quick Sync.
    H264Qsv,

    /// AMD Advanced Media Framework.
    H264Amf,

    /// CPU fallback. Only in GPL builds — see [`EncoderCapabilities`].
    Libx264,

    /// CPU fallback available in LGPL builds.
    Libopenh264,
}

impl VideoEncoder {
    /// The encoder's name as ffmpeg spells it.
    pub const fn name(self) -> &'static str {
        match self {
            VideoEncoder::H264Nvenc => "h264_nvenc",
            VideoEncoder::H264Qsv => "h264_qsv",
            VideoEncoder::H264Amf => "h264_amf",
            VideoEncoder::Libx264 => "libx264",
            VideoEncoder::Libopenh264 => "libopenh264",
        }
    }
}

/// What the installed ffmpeg can actually do, probed at startup.
///
/// Passed into `ffmpeg_args` rather than discovered inside it, which keeps the argument
/// builder pure and lets tests pin a capability set. Hard-coding NVENC would work on the
/// development machine and fail on any other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncoderCapabilities {
    pub encoders: HashSet<String>,
    pub filters: HashSet<String>,
    pub has_cuda_hwaccel: bool,
}

impl EncoderCapabilities {
    pub fn new(
        encoders: impl IntoIterator<Item = impl Into<String>>,
        filters: impl IntoIterator<Item = impl Into<String>>,
        has_cuda_hwaccel: bool,
    ) -> Self {
        Self {
            encoders: encoders.into_iter().map(Into::into).collect(),
            filters: filters.into_iter().map(Into::into).collect(),
            has_cuda_hwaccel,
        }
    }

    /// The capability set of the machine this was written on, for tests to pin.
    pub fn nvenc_only() -> Self {
        Self::new(
            ["h264_nvenc", "hevc_nvenc", "aac"],
            [
                "crop",
                "scale",
                "overlay",
                "trim",
                "atrim",
                "concat",
                "aresample",
            ],
            true,
        )
    }

    pub fn has(&self, encoder: &str) -> bool {
        self.encoders.contains(encoder)
    }

    /// Picks the best available encoder, preferring hardware.
    pub fn select_video_encoder(&self) -> Result<VideoEncoder, ExportError> {
        [
            VideoEncoder::H264Nvenc,
            VideoEncoder::H264Qsv,
            VideoEncoder::H264Amf,
            VideoEncoder::Libx264,
            VideoEncoder::Libopenh264,
        ]
        .into_iter()
        .find(|encoder| self.has(encoder.name()))
        .ok_or(ExportError::NoEncoder)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Quality {
    /// Fastest encode, larger file.
    Fast,

    /// The default: p6/cq21, the practical quality knee for NVENC.
    #[default]
    Balanced,

    /// Slowest preset, smallest file at equal quality.
    High,
}

/// User-facing export options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSettings {
    pub output_path: String,
    pub quality: Quality,
    pub allow_lossless_fast_path: bool,

    /// Audio bitrate for the re-encoded track.
    pub audio_bitrate_kbps: i32,

    /// Frames a second in a GIF.
    ///
    /// Twelve rather than the timeline's rate. A GIF has no inter-frame compression, so
    /// every frame costs its full palettised size and halving the rate halves the file;
    /// twelve is where screen-recorded motion still reads as motion.
    pub gif_frame_rate: i32,

    /// The widest a GIF is written, scaled down to fit and never up — enlarging a frame in
    /// a 256-colour palette adds bytes and no detail.
    pub gif_max_width: i32,

    /// Duration past which a GIF is refused rather than written.
    pub gif_max_seconds: i32,
}

impl ExportSettings {
    /// How long a GIF may be before the export refuses.
    pub const DEFAULT_GIF_MAX_SECONDS: i32 = 30;

    /// Balanced quality, the lossless fast path allowed, and the defaults for everything else.
    pub fn new(output_path: impl Into<String>) -> Self {
        Self {
            output_path: output_path.into(),
            quality: Quality::Balanced,
            allow_lossless_fast_path: true,
            audio_bitrate_kbps: 192,
            gif_frame_rate: 12,
            gif_max_width: 640,
            gif_max_seconds: Self::DEFAULT_GIF_MAX_SECONDS,
        }
    }

    /// Whether the named output asks for a GIF.
    pub fn wants_gif(&self) -> bool {
        Path::new(&self.output_path)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"))
    }
}
