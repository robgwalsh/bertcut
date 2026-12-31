use std::ffi::c_int;
use std::path::Path;
use std::ptr;

use bc_ffmpeg_sys::{
    AV_NOPTS_VALUE, AV_ROUND_UP, AV_SAMPLE_FMT_FLT, AV_TIME_BASE, AVChannelLayout, AVCodec,
    AVCodecContext, AVERROR_EOF, AVFormatContext, AVFrame, AVMEDIA_TYPE_AUDIO, AVPacket,
    AVSEEK_FLAG_BACKWARD, AVStream, EAGAIN, Ffmpeg, SwrContext, av_q2d, averror,
};

use super::{DecodeError, c_path, check, ffmpeg};

/// Decodes one file's audio to interleaved float samples at a fixed rate and channel count.
///
/// The counterpart to `VideoDecoder`, and deliberately shaped differently. Video is
/// addressed by exact frame index because an editor cuts on frames; audio is addressed by
/// seconds and read as a stream, because nothing above this cares which packet a sample came
/// out of. Seconds come from `SourceIndex::seconds_of` at every call site, which is what
/// keeps seeks correct on the variable-frame-rate files screen recorders produce.
///
/// Everything is resampled to the project's rate and to stereo on the way out, so callers
/// mix and correlate without caring that one camera recorded 44.1 kHz mono and the other
/// 48 kHz stereo. That conversion is `swresample`'s job and it ships in `tools/ffmpeg`
/// already.
///
/// Not thread-safe: one thread at a time, like `VideoDecoder`.
pub struct AudioDecoder {
    ffmpeg: &'static Ffmpeg,
    format: *mut AVFormatContext,
    codec: *mut AVCodecContext,
    frame: *mut AVFrame,
    packet: *mut AVPacket,
    resampler: *mut SwrContext,
    stream_index: c_int,
    drained: bool,

    sample_rate: i32,
    channels: i32,
    duration_seconds: f64,
    position_seconds: f64,

    /// Converted samples decoded but not yet handed out, interleaved: `pending_count`
    /// sample frames beginning at float `pending_start`.
    pending: Vec<f32>,
    pending_start: usize,
    pending_count: usize,
}

impl AudioDecoder {
    /// Opens `path`'s audio, to be read at `sample_rate` and `channels`.
    ///
    /// `decode::ensure_loaded` must have succeeded first.
    pub fn open(path: &Path, sample_rate: i32, channels: i32) -> Result<Self, DecodeError> {
        assert!(
            sample_rate >= 1,
            "a sample rate must be positive, was {sample_rate}"
        );
        assert!(
            channels >= 1,
            "a channel count must be positive, was {channels}"
        );

        let mut decoder = AudioDecoder {
            ffmpeg: ffmpeg()?,
            format: ptr::null_mut(),
            codec: ptr::null_mut(),
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
            resampler: ptr::null_mut(),
            stream_index: -1,
            drained: false,
            sample_rate,
            channels,
            duration_seconds: 0.0,
            position_seconds: 0.0,
            pending: Vec::new(),
            pending_start: 0,
            pending_count: 0,
        };

        // A failure part-way drops `decoder`, which frees whatever had been allocated.
        decoder.open_file(path)?;
        Ok(decoder)
    }

    /// Output rate in samples per second per channel.
    pub fn sample_rate(&self) -> i32 {
        self.sample_rate
    }

    /// Output channel count.
    pub fn channels(&self) -> i32 {
        self.channels
    }

    /// Length of the audio stream in seconds, or 0 when the container omits it.
    pub fn duration_seconds(&self) -> f64 {
        self.duration_seconds
    }

    /// Where the next sample [`read`](Self::read) returns sits in the source, in seconds.
    pub fn position_seconds(&self) -> f64 {
        self.position_seconds
    }

    /// True when the file has an audio stream this can decode.
    pub fn has_audio_stream(path: &Path) -> bool {
        let (Ok(ff), Ok(url)) = (ffmpeg(), c_path(path)) else {
            return false;
        };
        let mut format: *mut AVFormatContext = ptr::null_mut();

        // SAFETY: the context is opened, asked two questions and closed here; a failed open
        // leaves the pointer null and nothing to close.
        unsafe {
            if ff.avformat.avformat_open_input(
                &mut format,
                url.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
            ) < 0
            {
                return false;
            }

            let found = ff
                .avformat
                .avformat_find_stream_info(format, ptr::null_mut())
                >= 0
                && ff.avformat.av_find_best_stream(
                    format,
                    AVMEDIA_TYPE_AUDIO,
                    -1,
                    -1,
                    ptr::null_mut(),
                    0,
                ) >= 0;

            ff.avformat.avformat_close_input(&mut format);
            found
        }
    }

    fn open_file(&mut self, path: &Path) -> Result<(), DecodeError> {
        let ff = self.ffmpeg;
        let url = c_path(path)?;

        // SAFETY: as in `VideoDecoder::open_file` — every pointer is null where allowed, a
        // string that outlives its call, or an object FFmpeg allocated earlier here and this
        // struct owns; each result is checked before the next call relies on it.
        unsafe {
            check(
                ff,
                ff.avformat.avformat_open_input(
                    &mut self.format,
                    url.as_ptr(),
                    ptr::null(),
                    ptr::null_mut(),
                ),
                &format!("Opening '{}'", path.display()),
            )?;

            check(
                ff,
                ff.avformat
                    .avformat_find_stream_info(self.format, ptr::null_mut()),
                "Reading stream info",
            )?;

            let mut codec: *const AVCodec = ptr::null();
            self.stream_index = check(
                ff,
                ff.avformat.av_find_best_stream(
                    self.format,
                    AVMEDIA_TYPE_AUDIO,
                    -1,
                    -1,
                    &mut codec,
                    0,
                ),
                &format!("Finding an audio stream in '{}'", path.display()),
            )?;

            self.codec = ff.avcodec.avcodec_alloc_context3(codec);
            if self.codec.is_null() {
                return Err(DecodeError::new(
                    "Could not allocate an audio decoder context.",
                ));
            }

            let stream = self.stream();
            check(
                ff,
                ff.avcodec
                    .avcodec_parameters_to_context(self.codec, (*stream).codecpar),
                "Configuring the audio decoder",
            )?;

            check(
                ff,
                ff.avcodec.avcodec_open2(self.codec, codec, ptr::null_mut()),
                "Opening the audio decoder",
            )?;

            if (*stream).duration > 0 {
                self.duration_seconds = (*stream).duration as f64 * av_q2d((*stream).time_base);
            } else if (*self.format).duration > 0 {
                self.duration_seconds = (*self.format).duration as f64 / f64::from(AV_TIME_BASE);
            }

            self.frame = ff.avutil.av_frame_alloc();
            self.packet = ff.avcodec.av_packet_alloc();
            if self.frame.is_null() || self.packet.is_null() {
                return Err(DecodeError::new("Could not allocate an audio frame."));
            }

            // AV_SAMPLE_FMT_FLT rather than FLTP: interleaved lands in a single plane, so a
            // converted block is one run of floats with no per-channel pass.
            let mut output_layout: AVChannelLayout = std::mem::zeroed();
            ff.avutil
                .av_channel_layout_default(&mut output_layout, self.channels);

            let created = ff.swresample.swr_alloc_set_opts2(
                &mut self.resampler,
                &output_layout,
                AV_SAMPLE_FMT_FLT,
                self.sample_rate,
                &(*self.codec).ch_layout,
                (*self.codec).sample_fmt,
                (*self.codec).sample_rate,
                0,
                ptr::null_mut(),
            );

            ff.avutil.av_channel_layout_uninit(&mut output_layout);

            check(ff, created, "Creating the resampler")?;
            check(
                ff,
                ff.swresample.swr_init(self.resampler),
                "Initialising the resampler",
            )?;
        }

        Ok(())
    }

    /// The audio stream.
    ///
    /// SAFETY: the caller must have an open format context and a stream index that
    /// `av_find_best_stream` returned for it.
    unsafe fn stream(&self) -> *mut AVStream {
        unsafe { *(*self.format).streams.add(self.stream_index as usize) }
    }

    /// Positions the decoder so the next [`read`](Self::read) returns audio from `seconds`.
    ///
    /// Seeks to the preceding packet and then discards decoded samples up to the exact
    /// position, because audio packets hold hundreds of samples each and landing on a packet
    /// boundary would be up to ~20 ms out — enough to matter to a feature whose whole
    /// purpose is alignment.
    pub fn seek_to(&mut self, seconds: f64) -> Result<(), DecodeError> {
        let seconds = seconds.max(0.0);
        let ff = self.ffmpeg;

        // SAFETY: both contexts were opened in `open_file` and are owned by `self`.
        unsafe {
            let target = (seconds / av_q2d((*self.stream()).time_base)) as i64;

            check(
                ff,
                ff.avformat.av_seek_frame(
                    self.format,
                    self.stream_index,
                    target,
                    AVSEEK_FLAG_BACKWARD as c_int,
                ),
                "Seeking audio",
            )?;

            ff.avcodec.avcodec_flush_buffers(self.codec);
        }

        self.drop_pending();
        self.drained = false;
        self.position_seconds = seconds;

        // The seek lands at or before the request; skip the difference so the caller's
        // sample zero really is the sample they asked for.
        while let Some(block_start) = self.fill()? {
            let rate = f64::from(self.sample_rate);

            let block_end = block_start + self.pending_count as f64 / rate;
            if block_end <= seconds {
                self.drop_pending();
                continue;
            }

            let skip = ((seconds - block_start) * rate).round_ties_even();
            if skip > 0.0 {
                let skip = (skip as usize).min(self.pending_count);
                self.pending_start += skip * self.channels as usize;
                self.pending_count -= skip;
            }

            break;
        }

        Ok(())
    }

    /// Reads interleaved sample frames into `destination`, as many as fit in it.
    ///
    /// Returns how many sample frames were written. Zero means the stream ended; a short
    /// read does not, so callers loop until it returns zero.
    pub fn read(&mut self, destination: &mut [f32]) -> Result<usize, DecodeError> {
        let channels = self.channels as usize;
        let frames = destination.len() / channels;
        let mut written = 0;

        while written < frames {
            if self.pending_count == 0 && self.fill()?.is_none() {
                break;
            }
            if self.pending_count == 0 {
                break;
            }

            let take = (frames - written).min(self.pending_count);
            let floats = take * channels;

            destination[written * channels..][..floats]
                .copy_from_slice(&self.pending[self.pending_start..][..floats]);

            self.pending_start += floats;
            self.pending_count -= take;
            written += take;
        }

        self.position_seconds += written as f64 / f64::from(self.sample_rate);
        Ok(written)
    }

    /// Makes sure there are pending samples, decoding and converting a frame if there are
    /// none. Returns where the pending block begins in the source, in seconds, or `None`
    /// when the stream has ended.
    fn fill(&mut self) -> Result<Option<f64>, DecodeError> {
        let ff = self.ffmpeg;
        let mut block_start = self.position_seconds;

        loop {
            if self.pending_count > 0 {
                return Ok(Some(block_start));
            }
            if self.drained {
                return Ok(None);
            }

            // SAFETY: the codec context and the frame are owned by `self` and open.
            let received = unsafe { ff.avcodec.avcodec_receive_frame(self.codec, self.frame) };

            if received == 0 {
                // SAFETY: a successful receive leaves a valid frame behind the pointer, and
                // the stream is the one the frame came from.
                let (best_effort, pts, time_base) = unsafe {
                    (
                        (*self.frame).best_effort_timestamp,
                        (*self.frame).pts,
                        (*self.stream()).time_base,
                    )
                };

                let pts = if best_effort != AV_NOPTS_VALUE {
                    best_effort
                } else {
                    pts
                };
                if pts != AV_NOPTS_VALUE {
                    block_start = pts as f64 * av_q2d(time_base);
                }

                self.convert()?;
                continue;
            }

            if received == AVERROR_EOF {
                self.drained = true;
                return Ok(None);
            }

            if received != averror(EAGAIN) {
                check(ff, received, "Receiving an audio frame")?;
            }

            if !self.try_send_next_packet()? {
                self.drained = true;
                return Ok(None);
            }
        }
    }

    fn try_send_next_packet(&mut self) -> Result<bool, DecodeError> {
        let ff = self.ffmpeg;

        loop {
            // SAFETY: the format context, codec context and packet are owned by `self`; a
            // packet is unreferenced before it is read into again.
            unsafe {
                ff.avcodec.av_packet_unref(self.packet);

                let read = ff.avformat.av_read_frame(self.format, self.packet);
                if read == AVERROR_EOF {
                    // Flush, so samples still inside the decoder come out before EOF is
                    // reported.
                    ff.avcodec.avcodec_send_packet(self.codec, ptr::null());
                    return Ok(true);
                }

                if read < 0 {
                    return Ok(false);
                }
                if (*self.packet).stream_index != self.stream_index {
                    continue;
                }

                let sent = ff.avcodec.avcodec_send_packet(self.codec, self.packet);
                if sent < 0 && sent != averror(EAGAIN) {
                    check(ff, sent, "Sending an audio packet")?;
                }

                return Ok(true);
            }
        }
    }

    /// Resamples the frame just received into `pending`.
    fn convert(&mut self) -> Result<(), DecodeError> {
        let ff = self.ffmpeg;
        let channels = self.channels as usize;

        // SAFETY: the frame was just received and the resampler was initialised for this
        // codec's format. The output plane is `pending`, grown to hold `capacity` sample
        // frames of `channels` floats before the call that writes at most that many.
        let produced = unsafe {
            let source_rate = (*self.codec).sample_rate;
            let samples = (*self.frame).nb_samples;

            // swr holds samples back when rate-converting, so the output can exceed the
            // input.
            let capacity = ff.avutil.av_rescale_rnd(
                ff.swresample
                    .swr_get_delay(self.resampler, i64::from(source_rate))
                    + i64::from(samples),
                i64::from(self.sample_rate),
                i64::from(source_rate),
                AV_ROUND_UP,
            );

            if capacity <= 0 {
                return Ok(());
            }

            let needed = capacity as usize * channels;
            if self.pending.len() < needed {
                self.pending.resize(needed, 0.0);
            }

            let planes = [self.pending.as_mut_ptr().cast::<u8>()];

            ff.swresample.swr_convert(
                self.resampler,
                planes.as_ptr(),
                capacity as c_int,
                (*self.frame).extended_data.cast(),
                samples,
            )
        };

        let produced = check(ff, produced, "Resampling audio")?;

        self.pending_start = 0;
        self.pending_count = produced as usize;
        Ok(())
    }

    fn drop_pending(&mut self) {
        self.pending_start = 0;
        self.pending_count = 0;
    }
}

// SAFETY: FFmpeg's contexts have no thread affinity — they may be used from any thread, so
// long as only one uses them at a time. Every method here takes `&mut self`, which is that
// guarantee, so moving a decoder to another thread is sound. It is not `Sync`.
unsafe impl Send for AudioDecoder {}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        let ff = self.ffmpeg;

        // SAFETY: each pointer is either null or something FFmpeg allocated for this
        // decoder, freed once here by the function that pairs with its allocation.
        unsafe {
            if !self.resampler.is_null() {
                ff.swresample.swr_free(&mut self.resampler);
            }
            if !self.packet.is_null() {
                ff.avcodec.av_packet_free(&mut self.packet);
            }
            if !self.frame.is_null() {
                ff.avutil.av_frame_free(&mut self.frame);
            }
            if !self.codec.is_null() {
                ff.avcodec.avcodec_free_context(&mut self.codec);
            }
            if !self.format.is_null() {
                ff.avformat.avformat_close_input(&mut self.format);
            }
        }
    }
}
