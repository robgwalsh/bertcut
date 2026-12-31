use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use bc_core::media::SourceIndex;
use bc_core::model::Project;

use crate::decode::{AudioDecoder, DecodeError};

/// Where a source's timestamp index comes from, for the audio side.
pub type AudioIndexOf = Box<dyn Fn(i32) -> Arc<SourceIndex> + Send>;

/// Reads the edited timeline's audio as one continuous stream of interleaved samples.
///
/// **Base track only**, which is not an omission: the export mixes the base track and
/// nothing else, and a preview that played something the file will not contain would break
/// the property the whole editor is built around. Two angles of one event carry
/// near-identical audio, so summing an overlay in would comb rather than enrich.
///
/// Each base segment contributes its own natural source duration — the same
/// `seconds_of(start)` to `seconds_of(end)` range the export planner hands to `atrim` —
/// rather than a duration computed from the frame count and a nominal rate. Under variable
/// frame rate those differ, and matching the export is what matters.
///
/// Not thread-safe, and it owns decoders. The playback thread constructs one and keeps it;
/// nothing else touches that instance.
pub struct TimelineAudioReader {
    project: Arc<Project>,
    index_of: AudioIndexOf,

    /// `None` for a source that has no audio or will not decode: it plays as silence.
    decoders: HashMap<i32, Option<AudioDecoder>>,
    sample_rate: i32,

    segment: usize,
    samples_into_segment: i64,
}

/// Stereo, matching the export's `-ac 2`.
const CHANNELS: usize = 2;

impl TimelineAudioReader {
    pub fn new(project: Arc<Project>, index_of: AudioIndexOf) -> Self {
        let sample_rate = project.output.sample_rate;
        Self {
            project,
            index_of,
            decoders: HashMap::new(),
            sample_rate,
            segment: 0,
            samples_into_segment: 0,
        }
    }

    /// Output rate, per channel.
    pub fn sample_rate(&self) -> i32 {
        self.sample_rate
    }

    /// Stereo, matching the export's `-ac 2`.
    pub fn channels(&self) -> i32 {
        CHANNELS as i32
    }

    /// True when every base segment has run out.
    pub fn at_end(&self) -> bool {
        self.segment >= self.project.base.len()
    }

    /// Where the next sample sits on the timeline, in output frames.
    pub fn position_frames(&self) -> i64 {
        if self.project.base.is_empty() {
            return 0;
        }
        if self.at_end() {
            return self.project.duration_frames();
        }

        let segment = &self.project.base[self.segment];
        let seconds = self.samples_into_segment as f64 / f64::from(self.sample_rate);

        segment.timeline_start + (seconds * self.project.output.frame_rate.approx()) as i64
    }

    /// Positions the stream at a timeline frame.
    pub fn seek_to_frame(&mut self, timeline_frame: i64) -> Result<(), DecodeError> {
        let base = &self.project.base;

        if base.is_empty() {
            self.segment = 0;
            self.samples_into_segment = 0;
            return Ok(());
        }

        let timeline_frame = timeline_frame.clamp(0, self.project.duration_frames().max(0));

        let mut index = 0;
        while index < base.len() - 1
            && timeline_frame >= base[index].timeline_start + base[index].length_frames
        {
            index += 1;
        }

        self.segment = index;

        let into = timeline_frame - base[index].timeline_start;
        let seconds = into as f64 / self.project.output.frame_rate.approx();
        self.samples_into_segment = (seconds * f64::from(self.sample_rate)) as i64;

        self.position_decoder()
    }

    /// Fills `destination` with interleaved stereo sample frames, as many as fit in it.
    ///
    /// Returns how many sample frames were written. Zero means the timeline ended. Segments
    /// whose source has no audio produce silence of the right length rather than being
    /// skipped, so a silent clip in the middle of a project does not drag everything after
    /// it early.
    pub fn read(&mut self, destination: &mut [f32]) -> Result<usize, DecodeError> {
        let frames = destination.len() / CHANNELS;
        let mut written = 0;

        while written < frames && !self.at_end() {
            let remaining = self.segment_samples(self.segment) - self.samples_into_segment;

            if remaining <= 0 {
                self.advance_segment()?;
                continue;
            }

            let want = (frames - written).min(remaining as usize);
            let target = &mut destination[written * CHANNELS..][..want * CHANNELS];

            let source_id = self.project.base[self.segment].source_id;
            let produced = match self.decoder_for(source_id) {
                Some(decoder) => decoder.read(target)?,
                None => 0,
            };

            // Silence for a source with no audio, and for one that ran out early — padded to
            // the segment's nominal length so the next segment still starts where the
            // timeline says it does.
            target[produced * CHANNELS..].fill(0.0);

            self.samples_into_segment += want as i64;
            written += want;
        }

        Ok(written)
    }

    fn advance_segment(&mut self) -> Result<(), DecodeError> {
        self.segment += 1;
        self.samples_into_segment = 0;

        self.position_decoder()
    }

    /// Seeks the current segment's decoder to where the timeline says it should be.
    fn position_decoder(&mut self) -> Result<(), DecodeError> {
        if self.at_end() {
            return Ok(());
        }

        let segment = self.project.base[self.segment];
        let index = (self.index_of)(segment.source_id);
        let last = index.frame_count() as i64 - 1;
        let start = index.seconds_of(segment.source_start_frame.clamp(0, last.max(0)));

        let offset = self.samples_into_segment as f64 / f64::from(self.sample_rate);

        match self.decoder_for(segment.source_id) {
            Some(decoder) => decoder.seek_to(start + offset),
            None => Ok(()),
        }
    }

    /// How many sample frames a base segment contributes.
    ///
    /// Taken from the segment's source time range rather than from its frame count, which is
    /// what keeps a variable-frame-rate source's preview and export agreeing.
    fn segment_samples(&self, index: usize) -> i64 {
        let segment = &self.project.base[index];
        let source_index = (self.index_of)(segment.source_id);
        let last = (source_index.frame_count() as i64 - 1).max(0);

        let start_frame = segment.source_start_frame.clamp(0, last);
        let end_frame = (segment.source_start_frame + segment.length_frames).clamp(0, last);

        let mut seconds = source_index.seconds_of(end_frame) - source_index.seconds_of(start_frame);

        // A segment reaching the last frame has no following timestamp to measure against,
        // so fall back to the nominal length rather than reporting nothing.
        if seconds <= 0.0 {
            seconds = segment.length_frames as f64 / self.project.output.frame_rate.approx();
        }

        (seconds * f64::from(self.sample_rate)).round_ties_even() as i64
    }

    fn decoder_for(&mut self, source_id: i32) -> Option<&mut AudioDecoder> {
        let (project, sample_rate) = (&self.project, self.sample_rate);

        self.decoders
            .entry(source_id)
            .or_insert_with(|| {
                let source = project.find_source(source_id).filter(|s| s.has_audio)?;
                let path = Path::new(&source.path);

                // A source that will not decode plays as silence; refusing to play anything
                // at all because one clip is broken would be worse.
                path.is_file()
                    .then(|| AudioDecoder::open(path, sample_rate, CHANNELS as i32).ok())
                    .flatten()
            })
            .as_mut()
    }
}
