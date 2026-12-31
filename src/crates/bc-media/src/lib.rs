//! BertCut's media layer: finding ffmpeg, probing files, decoding frames, and the caches
//! that keep each of those from being paid for twice.
//!
//! Nothing here reads the state root from the environment. Every cache is handed the
//! directory it lives in, so the app passes its real one, a scripted run passes a scratch
//! one, and a test passes a temporary one — and tests running side by side in one process
//! cannot meet in the user's profile.

pub mod audio;
mod cancel;
mod capability_cache;
pub mod decode;
mod export_runner;
mod files;
mod filmstrip;
pub mod png;
mod preview_engine;
mod preview_pump;
mod prober;
pub mod process;
mod runtime;
mod source_index_cache;

pub use cancel::{CancelToken, Cancelled};
pub use capability_cache::{CapabilityCache, CapabilityDocument};
pub use export_runner::{ExportRunError, ExportRunner, ExportStatus};
pub use filmstrip::purge_thumbnails;
pub use preview_engine::{IndexOf, PathOf, PreviewEngine};
pub use preview_pump::{FrameLease, PreviewPump, PumpEvents};
pub use prober::{MediaProber, ProbeError, ProbeResult, compute_content_key};
pub use runtime::{FfmpegRuntime, LocateError, MINIMUM_AVCODEC_MAJOR};
pub use source_index_cache::SourceIndexCache;
