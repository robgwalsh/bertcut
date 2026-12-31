use std::ffi::c_int;
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use bc_core::media::SourceIndex;
use bc_ffmpeg_sys::{
    AV_NOPTS_VALUE, AV_PIX_FMT_BGRA, AVCodec, AVCodecContext, AVERROR_EOF, AVFormatContext,
    AVFrame, AVMEDIA_TYPE_VIDEO, AVPacket, AVSEEK_FLAG_BACKWARD, EAGAIN, FF_THREAD_FRAME,
    FF_THREAD_SLICE, Ffmpeg, SWS_BILINEAR, SwsContext, averror,
};

use super::{DecodeError, c_path, check, ffmpeg};

/// A decoded frame as tightly-packed BGRA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
    frame_index: Option<i64>,
}

impl DecodedFrame {
    pub fn new(width: i32, height: i32) -> Self {
        assert!(
            width > 0 && height > 0,
            "a frame needs a size, was {width}x{height}"
        );
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
            frame_index: None,
        }
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// Bytes per row: four a pixel, no padding.
    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Index of this frame in its source, or `None` when nothing is loaded.
    pub fn frame_index(&self) -> Option<i64> {
        self.frame_index
    }

    pub fn set_frame_index(&mut self, frame_index: Option<i64>) {
        self.frame_index = frame_index;
    }
}

/// Decodes single frames from one source file, addressed by exact frame index.
///
/// Not thread-safe: one thread uses a decoder at a time, which `&mut self` on every method
/// enforces. Freeing one while another thread is in the middle of a scale would be a
/// use-after-free rather than a race with a wrong answer, and that cannot be written here.
///
/// Frames are addressed by index rather than by time. The [`SourceIndex`] maps an index to
/// the exact presentation timestamp the container holds, which is what keeps this correct
/// for the variable-frame-rate files screen recorders produce.
pub struct VideoDecoder {
    ffmpeg: &'static Ffmpeg,
    index: Arc<SourceIndex>,
    format: *mut AVFormatContext,
    codec: *mut AVCodecContext,
    frame: *mut AVFrame,
    packet: *mut AVPacket,
    scaler: *mut SwsContext,

    /// The scaler's own output: BGRA is a single interleaved plane, so only slot 0 of each
    /// is ever used.
    rgb_data: [*mut u8; 4],
    rgb_lines: [c_int; 4],

    stream_index: c_int,
    output_width: i32,
    output_height: i32,
    source_width: i32,
    source_height: i32,

    /// Index of the frame currently decoded, if any.
    position: Option<i64>,
    seek_count: usize,
}

impl VideoDecoder {
    /// Opens `path` for decoding at the given output size.
    ///
    /// `decode::ensure_loaded` must have succeeded first.
    pub fn open(
        path: &Path,
        index: Arc<SourceIndex>,
        output_width: i32,
        output_height: i32,
    ) -> Result<Self, DecodeError> {
        let mut decoder = VideoDecoder {
            ffmpeg: ffmpeg()?,
            index,
            format: ptr::null_mut(),
            codec: ptr::null_mut(),
            frame: ptr::null_mut(),
            packet: ptr::null_mut(),
            scaler: ptr::null_mut(),
            rgb_data: [ptr::null_mut(); 4],
            rgb_lines: [0; 4],
            stream_index: -1,
            output_width,
            output_height,
            source_width: 0,
            source_height: 0,
            position: None,
            seek_count: 0,
        };

        // A failure part-way drops `decoder`, which frees whatever had been allocated.
        decoder.open_file(path)?;
        Ok(decoder)
    }

    pub fn output_width(&self) -> i32 {
        self.output_width
    }

    pub fn output_height(&self) -> i32 {
        self.output_height
    }

    /// Source dimensions, before scaling to the project output size.
    pub fn source_width(&self) -> i32 {
        self.source_width
    }

    pub fn source_height(&self) -> i32 {
        self.source_height
    }

    /// How many times this decoder has seeked.
    ///
    /// Exposed so the rule in `seek_is_cheaper_than_decoding_on` can be pinned by counting
    /// seeks rather than by timing them — the cost it exists to avoid is real but measuring
    /// it directly would be a test that fails on a busy machine.
    pub fn seek_count(&self) -> usize {
        self.seek_count
    }

    fn open_file(&mut self, path: &Path) -> Result<(), DecodeError> {
        let ff = self.ffmpeg;
        let url = c_path(path)?;

        // SAFETY: every pointer handed to FFmpeg below is either null where the API allows
        // it, a NUL-terminated string that outlives the call, or an object FFmpeg itself
        // allocated earlier in this function and that this struct now owns. Each result is
        // checked before the next call relies on it.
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
                    AVMEDIA_TYPE_VIDEO,
                    -1,
                    -1,
                    &mut codec,
                    0,
                ),
                "Finding a video stream",
            )?;

            self.codec = ff.avcodec.avcodec_alloc_context3(codec);
            if self.codec.is_null() {
                return Err(DecodeError::new("Could not allocate a decoder context."));
            }

            let stream = *(*self.format).streams.add(self.stream_index as usize);
            check(
                ff,
                ff.avcodec
                    .avcodec_parameters_to_context(self.codec, (*stream).codecpar),
                "Configuring the decoder",
            )?;

            // Frame-level threading, which was previously off — "it reorders output relative
            // to input, which complicates the decode-and-discard seek below for no benefit at
            // these resolutions". Re-measured on a 1280x768 recording once decoding moved off
            // the UI thread, and it is worth 2.5x on a sequential frame (1.52 -> 0.59 ms) and
            // 3x on a seek (84 -> 28 ms). The reordering was never a real objection:
            // avcodec_receive_frame hands frames back in presentation order either way, so
            // the discard loop below is unaffected. What it does cost is a few frames of
            // latency after every flush, which is why this only became clearly worth it
            // alongside a read-ahead that hides it. Zero means libavcodec sizes the pool from
            // the machine.
            (*self.codec).thread_count = 0;
            (*self.codec).thread_type = (FF_THREAD_FRAME | FF_THREAD_SLICE) as c_int;

            check(
                ff,
                ff.avcodec.avcodec_open2(self.codec, codec, ptr::null_mut()),
                "Opening the decoder",
            )?;

            self.source_width = (*self.codec).width;
            self.source_height = (*self.codec).height;

            self.frame = ff.avutil.av_frame_alloc();
            self.packet = ff.avcodec.av_packet_alloc();
            if self.frame.is_null() || self.packet.is_null() {
                return Err(DecodeError::new("Could not allocate a frame."));
            }

            // BGRA because that is what every bitmap this is drawn into expects, so the
            // decoded buffer can be copied across without a per-pixel pass.
            self.scaler = ff.swscale.sws_getContext(
                self.source_width,
                self.source_height,
                (*self.codec).pix_fmt,
                self.output_width,
                self.output_height,
                AV_PIX_FMT_BGRA,
                SWS_BILINEAR,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            if self.scaler.is_null() {
                return Err(DecodeError::new("Could not create a scaler context."));
            }

            let buffer_size = check(
                ff,
                ff.avutil.av_image_get_buffer_size(
                    AV_PIX_FMT_BGRA,
                    self.output_width,
                    self.output_height,
                    1,
                ),
                "Sizing the frame buffer",
            )?;

            let buffer = ff.avutil.av_malloc(buffer_size as usize).cast::<u8>();
            if buffer.is_null() {
                return Err(DecodeError::new("Could not allocate a frame buffer."));
            }

            // Owned from here, so the buffer is freed even if filling the arrays fails.
            self.rgb_data[0] = buffer;

            check(
                ff,
                ff.avutil.av_image_fill_arrays(
                    self.rgb_data.as_mut_ptr(),
                    self.rgb_lines.as_mut_ptr(),
                    buffer,
                    AV_PIX_FMT_BGRA,
                    self.output_width,
                    self.output_height,
                    1,
                ),
                "Laying out the frame buffer",
            )?;
        }

        Ok(())
    }

    /// Decodes the frame at `frame_index` into `target`. `Ok(false)` when there is no such
    /// frame, or the file ended before reaching it.
    ///
    /// Advancing by one frame continues the current decode, which is the playback case and
    /// costs one packet. There is no shortcut for frame accuracy otherwise: landing exactly
    /// on any other frame means decoding forward to it and discarding what comes first.
    ///
    /// **But there are two places to decode forward from**, and this takes the nearer: the
    /// preceding keyframe, or wherever the decoder already is. Seeking unconditionally made
    /// a jump of one skipped frame cost half a GOP — on a 1280x768 recording with the
    /// 250-frame GOP a screen recorder writes, 115 ms against the 1.8 ms of a sequential
    /// frame. That is what turned a single late frame during playback into permanent
    /// stutter: the playhead follows wall-clock time, so a frame that arrives late is
    /// recovered by skipping, and the recovery cost 60x what it was recovering from. The
    /// skip put the decoder further behind than it started, every time, and it never caught
    /// up again. Decoding forward instead makes a k-frame skip cost k frames.
    pub fn try_decode_frame(
        &mut self,
        frame_index: i64,
        target: &mut DecodedFrame,
    ) -> Result<bool, DecodeError> {
        assert!(
            target.width == self.output_width && target.height == self.output_height,
            "the target is {}x{} and this decoder produces {}x{}",
            target.width,
            target.height,
            self.output_width,
            self.output_height
        );

        if frame_index < 0 || frame_index >= self.index.frame_count() as i64 {
            return Ok(false);
        }

        // Already standing on it. The decoded picture is still in the frame — nothing unrefs
        // it between calls — so a caller asking for it in a *different* buffer is one scale,
        // not a decode. Without this, the check below would see a target it is not ahead of
        // and seek to the preceding keyframe to redeliver a frame already in hand, which is
        // how a pool of read-ahead buffers would have turned into a seek per frame.
        if self.position == Some(frame_index) {
            if target.frame_index != Some(frame_index) {
                self.convert(target, frame_index);
            }
            return Ok(true);
        }

        if self.seek_is_cheaper_than_decoding_on(frame_index) {
            self.seek_to_keyframe_before(frame_index)?;
        }

        let target_pts = self.index.pts_of(frame_index);

        loop {
            let Some(pts) = self.try_read_decoded_frame()? else {
                return Ok(false);
            };

            let position = self.index.frame_of(pts);
            self.position = Some(position);

            if pts >= target_pts {
                self.convert(target, position);
                return Ok(true);
            }
        }
    }

    /// Whether reaching `frame_index` is fewer frames of decoding from the preceding
    /// keyframe than from where the decoder already stands.
    ///
    /// Both routes decode-and-discard to the target, so both cost their distance to it and
    /// the comparison is exact rather than a heuristic. Backwards and from-nothing have no
    /// route but the keyframe. Advancing by one is the playback path and is never allowed to
    /// seek, which costs nothing to state and keeps that case a decision this arithmetic
    /// cannot get wrong — the target being a keyframe would otherwise make a distance of
    /// zero look cheaper than the one packet it actually is.
    fn seek_is_cheaper_than_decoding_on(&self, frame_index: i64) -> bool {
        let Some(position) = self.position else {
            return true;
        };
        if frame_index <= position {
            return true;
        }

        let ahead = frame_index - position;
        ahead > 1 && ahead > self.index.decode_distance_to_exact(frame_index)
    }

    /// Positions the decoder so the next decode starts before `frame_index`.
    fn seek_to_keyframe_before(&mut self, frame_index: i64) -> Result<(), DecodeError> {
        let keyframe = self.index.key_frame_at_or_before(frame_index);
        let pts = self.index.pts_of(keyframe);

        // SAFETY: both contexts were opened in `open_file` and are owned by `self`.
        unsafe {
            check(
                self.ffmpeg,
                self.ffmpeg.avformat.av_seek_frame(
                    self.format,
                    self.stream_index,
                    pts,
                    AVSEEK_FLAG_BACKWARD as c_int,
                ),
                "Seeking",
            )?;

            // Mandatory after every seek. Without it the decoder emits frames from before
            // the seek and the discard loop walks off the wrong reference.
            self.ffmpeg.avcodec.avcodec_flush_buffers(self.codec);
        }

        self.position = None;
        self.seek_count += 1;
        Ok(())
    }

    /// Pumps packets until the decoder yields a frame, returning its timestamp. `None` at
    /// the end of the file.
    fn try_read_decoded_frame(&mut self) -> Result<Option<i64>, DecodeError> {
        let ff = self.ffmpeg;

        loop {
            // SAFETY: the codec context and the frame are owned by `self` and open.
            let received = unsafe { ff.avcodec.avcodec_receive_frame(self.codec, self.frame) };

            if received == 0 {
                // SAFETY: a successful receive leaves a valid frame behind the pointer.
                let (best_effort, pts) =
                    unsafe { ((*self.frame).best_effort_timestamp, (*self.frame).pts) };
                return Ok(Some(if best_effort != AV_NOPTS_VALUE {
                    best_effort
                } else {
                    pts
                }));
            }

            if received == AVERROR_EOF {
                return Ok(None);
            }

            if received != averror(EAGAIN) {
                check(ff, received, "Receiving a frame")?;
            }

            if !self.try_send_next_packet()? {
                return Ok(None);
            }
        }
    }

    fn try_send_next_packet(&mut self) -> Result<bool, DecodeError> {
        let ff = self.ffmpeg;

        loop {
            // SAFETY: the format context, codec context and packet are owned by `self`; a
            // packet is unreferenced before it is read into again, as av_read_frame asks.
            unsafe {
                ff.avcodec.av_packet_unref(self.packet);

                let read = ff.avformat.av_read_frame(self.format, self.packet);
                if read == AVERROR_EOF {
                    // Flush the decoder so frames still held in its reorder buffer come out.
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
                    check(ff, sent, "Sending a packet")?;
                }

                return Ok(true);
            }
        }
    }

    fn convert(&mut self, target: &mut DecodedFrame, frame_index: i64) {
        let stride = target.stride();
        let rows = self.output_height as usize;

        // SAFETY: the frame holds the picture last received; its planes and strides are what
        // the scaler was created for. The destination is the buffer `open_file` sized for
        // exactly this output, and each row copied out of it is `stride` bytes of the
        // `rgb_lines[0]` that row occupies, into a target checked to be this size.
        unsafe {
            let frame = &*self.frame;
            let source_planes: [*const u8; 4] =
                [frame.data[0], frame.data[1], frame.data[2], frame.data[3]]
                    .map(|p| p.cast_const());
            let source_strides: [c_int; 4] = [
                frame.linesize[0],
                frame.linesize[1],
                frame.linesize[2],
                frame.linesize[3],
            ];

            self.ffmpeg.swscale.sws_scale(
                self.scaler,
                source_planes.as_ptr(),
                source_strides.as_ptr(),
                0,
                self.source_height,
                self.rgb_data.as_ptr(),
                self.rgb_lines.as_ptr(),
            );

            let source = self.rgb_data[0].cast_const();
            let source_stride = self.rgb_lines[0] as usize;

            if source_stride == stride {
                ptr::copy_nonoverlapping(source, target.pixels.as_mut_ptr(), stride * rows);
            } else {
                // The scaler pads rows for alignment; a bitmap wants them packed.
                for (y, row) in target.pixels.chunks_exact_mut(stride).enumerate() {
                    ptr::copy_nonoverlapping(
                        source.add(y * source_stride),
                        row.as_mut_ptr(),
                        stride,
                    );
                }
            }
        }

        target.frame_index = Some(frame_index);
    }
}

// SAFETY: FFmpeg's contexts have no thread affinity — they may be used from any thread, so
// long as only one uses them at a time. Every method here takes `&mut self`, which is that
// guarantee, so moving a decoder to another thread is sound. It is not `Sync`.
unsafe impl Send for VideoDecoder {}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        let ff = self.ffmpeg;

        // SAFETY: each pointer is either null or something FFmpeg allocated for this
        // decoder, freed once here by the function that pairs with its allocation. The
        // `*_free` functions take the pointer by address and null it.
        unsafe {
            if !self.scaler.is_null() {
                ff.swscale.sws_freeContext(self.scaler);
            }
            if !self.rgb_data[0].is_null() {
                ff.avutil.av_free(self.rgb_data[0].cast());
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
