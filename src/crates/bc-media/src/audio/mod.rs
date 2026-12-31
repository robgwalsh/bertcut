//! Sound: the envelope a source's audio is reduced to, and the timeline's audio as a stream.

mod output;
pub mod overlay_sync;
pub mod peaks_builder;
mod peaks_cache;
mod player;
mod timeline_reader;
mod wasapi;

pub use output::{AudioOutput, AudioSource, SilentAudioOutput};
pub use peaks_builder::PeaksError;
pub use peaks_cache::{AudioPeaksCache, DEFAULT_BUDGET_BYTES};
pub use player::{AudioPlayer, OutputFactory};
pub use timeline_reader::{AudioIndexOf, TimelineAudioReader};
pub use wasapi::{WasapiAudioOutput, default_output};
