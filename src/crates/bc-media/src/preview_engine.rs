use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use bc_core::media::SourceIndex;
use bc_core::model::{OutputFormat, Project, RectI};
use bc_core::timeline::TimelineResolver;

use crate::decode::{DecodeError, DecodedFrame, VideoDecoder};

/// Where a source's timestamp index comes from. `Send` so an engine's ingredients can be
/// handed to the thread that will own it.
pub type IndexOf = Box<dyn Fn(i32) -> Arc<SourceIndex> + Send>;

/// Where a source's file is.
pub type PathOf = Box<dyn Fn(i32) -> PathBuf + Send>;

/// Renders the timeline's current frame by decoding the right source frame and applying
/// crop and overlay.
///
/// This is the software path. It composites into a BGRA buffer a bitmap can take directly.
///
/// **Synchronous, and owned by one thread at a time.** The decoders under it are not
/// thread-safe and neither is this. `PreviewPump` is what gives it a thread of its own in
/// the app; tests drive it directly, on theirs.
///
/// The geometry applied here comes from [`TimelineResolver`] — the same source the ffmpeg
/// argument builder derives from — so the preview and the exported file agree by
/// construction rather than by two implementations happening to match.
///
/// Decoders are cached per source. Opening one costs a file open and a codec init, which is
/// far too expensive to repeat per frame when an overlay brings a second source in and out
/// of view.
pub struct PreviewEngine {
    /// Cached decoders and the buffer each decodes into, keyed by source *and by whether
    /// they scale to the source's own size*.
    ///
    /// A cropped frame is decoded at the source's native size so the zoom is taken from real
    /// pixels; everything else is decoded straight to the render size. One source can need
    /// both — a timeline cropped in places and not in others — and a single cache slot would
    /// hand the second caller a buffer of the wrong dimensions.
    decoders: HashMap<(i32, bool), (VideoDecoder, DecodedFrame)>,

    index_of: IndexOf,
    path_of: PathOf,
    output: OutputFormat,
    render_width: i32,
    render_height: i32,
    canvas: DecodedFrame,
    has_frame: bool,
}

impl PreviewEngine {
    pub fn new(output: OutputFormat, index_of: IndexOf, path_of: PathOf) -> Self {
        Self {
            decoders: HashMap::new(),
            index_of,
            path_of,
            output,
            render_width: output.width,
            render_height: output.height,
            canvas: DecodedFrame::new(output.width, output.height),
            has_frame: false,
        }
    }

    /// An engine that composites one project's frames at the size they are delivered at,
    /// which is what saving a still wants.
    ///
    /// The delivered size is the *render* size and never the output format. Crop rectangles
    /// are measured against the output, so handing the delivered size over as the output
    /// maps a whole-timeline crop through its own effect: the picture comes out shifted down
    /// and to the right, with the edge pixels smeared over what is left.
    pub fn for_still(project: &Project, index_of: IndexOf, path_of: PathOf) -> Self {
        let mut engine = Self::new(project.output, index_of, path_of);
        let (width, height) = project.delivered_size();
        engine.set_render_size(width, height);
        engine
    }

    /// The composited output frame.
    pub fn canvas(&self) -> &DecodedFrame {
        &self.canvas
    }

    /// True when [`canvas`](Self::canvas) holds a rendered frame.
    pub fn has_frame(&self) -> bool {
        self.has_frame
    }

    /// The size frames are composited at, which defaults to the output size.
    ///
    /// Separate from the output format because the preview only ever has to be as detailed
    /// as the area it is displayed in, and every pixel above that is scaled, copied and
    /// uploaded once a frame for nothing. Geometry is unaffected: crop and overlay rectangles
    /// are in output space and are mapped through on the way in, so a preview rendered at
    /// half size shows the same composition, smaller.
    pub fn render_width(&self) -> i32 {
        self.render_width
    }

    pub fn render_height(&self) -> i32 {
        self.render_height
    }

    /// A buffer this engine can render into, at the current render size.
    pub fn new_frame(&self) -> DecodedFrame {
        DecodedFrame::new(self.render_width, self.render_height)
    }

    /// Composites the timeline frame at `timeline_frame` into [`canvas`](Self::canvas).
    pub fn render(
        &mut self,
        resolver: &mut TimelineResolver,
        timeline_frame: i64,
    ) -> Result<bool, DecodeError> {
        // Taken out for the call so the canvas can be the target of the engine it belongs to.
        let mut canvas = std::mem::replace(&mut self.canvas, DecodedFrame::new(1, 1));
        let rendered = self.render_into(resolver, timeline_frame, &mut canvas);
        self.canvas = canvas;

        self.has_frame = matches!(rendered, Ok(true));
        rendered
    }

    /// Composites the timeline frame at `timeline_frame` into `target`, which must be at the
    /// current render size. `Ok(false)` when the timeline has no such frame, or its source
    /// ran out before reaching it.
    ///
    /// Rendering into a caller-supplied buffer is what lets the pump keep several frames
    /// alive at once: one being displayed, one being filled, and the rest read ahead.
    pub fn render_into(
        &mut self,
        resolver: &mut TimelineResolver,
        timeline_frame: i64,
        target: &mut DecodedFrame,
    ) -> Result<bool, DecodeError> {
        assert!(
            target.width() == self.render_width && target.height() == self.render_height,
            "The target is {}x{}; this engine renders {}x{}.",
            target.width(),
            target.height(),
            self.render_width,
            self.render_height
        );

        let Some(resolution) = resolver.resolve(timeline_frame) else {
            return Ok(false);
        };
        let project = resolver.project().clone();

        // The overwhelmingly common frame: no crop, no overlay. The decoder scales straight
        // into the caller's buffer, so nothing is composited and nothing is copied.
        if resolution.crop.is_none() && resolution.overlay.is_none() {
            let (decoder, _) = self.decoder_for(&project, resolution.source_id, false)?;
            if !decoder.try_decode_frame(resolution.source_frame, target)? {
                return Ok(false);
            }

            target.set_frame_index(Some(timeline_frame));
            return Ok(true);
        }

        // A crop reads from native pixels; an overlay's base does not, because the base is
        // still shown whole.
        let native = resolution.crop.is_some();
        let output = self.output;

        let Some(base) = self.decode(
            &project,
            resolution.source_id,
            resolution.source_frame,
            native,
        )?
        else {
            return Ok(false);
        };

        match resolution.crop {
            Some(crop) => zoom_crop_into(base, crop, output, target),
            None => target.pixels_mut().copy_from_slice(base.pixels()),
        }

        if let Some(overlay) = &resolution.overlay {
            // The canvas is the delivered frame at whatever size it is being previewed, so
            // that is the space the clip's destination is in — see `blit_into`.
            let (delivered_width, delivered_height) = project.delivered_size();

            if let Some(frame) = self.decode(
                &project,
                overlay.source_id,
                resolution.overlay_source_frame,
                true,
            )? {
                blit_into(
                    frame,
                    overlay.dest,
                    overlay.src,
                    target,
                    delivered_width,
                    delivered_height,
                );
            }
        }

        target.set_frame_index(Some(timeline_frame));
        Ok(true)
    }

    /// Re-creates the canvas when the project's output size changes.
    ///
    /// A render size set by the caller survives an output whose dimensions did not change,
    /// which is every ordinary edit — rebuilding every decoder on each keystroke would cost
    /// far more than this saves.
    pub fn set_output(&mut self, output: OutputFormat) {
        let same_size = output.width == self.output.width && output.height == self.output.height;
        self.output = output;

        if !same_size {
            self.resize(output.width, output.height);
        }
    }

    /// Composites at `width` x `height` instead of at the output size.
    ///
    /// Every cached decoder scales on output, so all of them are rebuilt. Callers are
    /// expected to snap to a few stable sizes rather than track a window edge continuously.
    pub fn set_render_size(&mut self, width: i32, height: i32) {
        assert!(
            width >= 1 && height >= 1,
            "a render size must be positive, was {width}x{height}"
        );

        if width != self.render_width || height != self.render_height {
            self.resize(width, height);
        }
    }

    /// Closes every open decoder, e.g. before the project's sources change.
    pub fn reset(&mut self) {
        self.decoders.clear();
        self.has_frame = false;
    }

    fn resize(&mut self, width: i32, height: i32) {
        self.render_width = width;
        self.render_height = height;
        self.canvas = DecodedFrame::new(width, height);

        self.reset();
    }

    /// Decodes into the cached buffer for that source and size. `None` when there is no
    /// such frame.
    fn decode(
        &mut self,
        project: &Project,
        source_id: i32,
        source_frame: i64,
        native: bool,
    ) -> Result<Option<&DecodedFrame>, DecodeError> {
        let (decoder, buffer) = self.decoder_for(project, source_id, native)?;

        Ok(if decoder.try_decode_frame(source_frame, buffer)? {
            Some(&*buffer)
        } else {
            None
        })
    }

    fn decoder_for(
        &mut self,
        project: &Project,
        source_id: i32,
        native: bool,
    ) -> Result<&mut (VideoDecoder, DecodedFrame), DecodeError> {
        use std::collections::hash_map::Entry;

        match self.decoders.entry((source_id, native)) {
            Entry::Occupied(existing) => Ok(existing.into_mut()),
            Entry::Vacant(slot) => {
                // The source's own dimensions come off the document, which already carries
                // them from the probe. Opening a second decoder just to read them back cost a
                // file open, a codec init and a scaler context every time a crop or an
                // overlay came into view.
                let media = project.require_source(source_id);

                let (width, height) = if native {
                    (media.width, media.height)
                } else {
                    (self.render_width, self.render_height)
                };

                let decoder = VideoDecoder::open(
                    &(self.path_of)(source_id),
                    (self.index_of)(source_id),
                    width,
                    height,
                )?;

                Ok(slot.insert((decoder, DecodedFrame::new(width, height))))
            }
        }
    }
}

/// Scales a crop rectangle up to fill the canvas.
///
/// Nearest-neighbour, because this runs per preview frame and the export does the same
/// operation with a proper Lanczos filter. The preview is slightly softer than the exported
/// result in this one respect, which is the right trade for a preview that has to keep up
/// with playback.
///
/// The crop is mapped onto the source through the **output** size rather than through the
/// canvas, which are proportional right up until a whole-timeline crop makes the canvas the
/// crop's own shape instead of the output's. Reading the ratio off the canvas then maps the
/// rectangle through its own effect and lands somewhere else entirely.
fn zoom_crop_into(
    source: &DecodedFrame,
    crop: RectI,
    output: OutputFormat,
    canvas: &mut DecodedFrame,
) {
    // The crop is expressed in output-space pixels; map it onto the source's own grid.
    let scale_x = f64::from(source.width()) / f64::from(output.width);
    let scale_y = f64::from(source.height()) / f64::from(output.height);

    let sx0 = f64::from(crop.x) * scale_x;
    let sy0 = f64::from(crop.y) * scale_y;
    let step_x = f64::from(crop.w) * scale_x / f64::from(canvas.width());
    let step_y = f64::from(crop.h) * scale_y / f64::from(canvas.height());

    let (source_stride, canvas_stride) = (source.stride(), canvas.stride());
    let (max_x, max_y) = (source.width() - 1, source.height() - 1);
    let from = source.pixels();

    for (y, row) in canvas
        .pixels_mut()
        .chunks_exact_mut(canvas_stride)
        .enumerate()
    {
        let source_y = ((sy0 + y as f64 * step_y) as i32).clamp(0, max_y) as usize;
        let source_row = &from[source_y * source_stride..][..source_stride];

        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let source_x = ((sx0 + x as f64 * step_x) as i32).clamp(0, max_x) as usize;

            pixel[..3].copy_from_slice(&source_row[source_x * 4..][..3]);
            pixel[3] = 255;
        }
    }
}

/// Draws the overlay, or a region cut out of it, into its destination.
///
/// The destination is in **delivered** pixels, so it is mapped onto the canvas rather than
/// used directly — a preview rendered at half size puts the clip in the same place, half as
/// large. Delivered rather than output because a whole-timeline crop changes what the
/// finished frame is, and the clip lands on the finished frame.
///
/// `src` is a region of the source's own picture, so it needs no mapping at all: it names
/// pixels of the frame just decoded. Absent, the whole frame is the region, which is the
/// same arithmetic with a different origin.
fn blit_into(
    source: &DecodedFrame,
    dest: RectI,
    src: Option<RectI>,
    canvas: &mut DecodedFrame,
    delivered_width: i32,
    delivered_height: i32,
) {
    if dest.w <= 0 || dest.h <= 0 || delivered_width <= 0 || delivered_height <= 0 {
        return;
    }

    let region = src.unwrap_or(RectI::new(0, 0, source.width(), source.height()));
    if region.w <= 0 || region.h <= 0 {
        return;
    }

    let to_canvas_x = f64::from(canvas.width()) / f64::from(delivered_width);
    let to_canvas_y = f64::from(canvas.height()) / f64::from(delivered_height);

    let dest_x = f64::from(dest.x) * to_canvas_x;
    let dest_y = f64::from(dest.y) * to_canvas_y;
    let dest_w = f64::from(dest.w) * to_canvas_x;
    let dest_h = f64::from(dest.h) * to_canvas_y;

    if dest_w < 1.0 || dest_h < 1.0 {
        return;
    }

    let step_x = f64::from(region.w) / dest_w;
    let step_y = f64::from(region.h) / dest_h;

    let x0 = (dest_x as i32).max(0);
    let y0 = (dest_y as i32).max(0);
    let x1 = canvas.width().min((dest_x + dest_w) as i32);
    let y1 = canvas.height().min((dest_y + dest_h) as i32);

    let (source_stride, canvas_stride) = (source.stride(), canvas.stride());
    let (max_x, max_y) = (source.width() - 1, source.height() - 1);
    let from = source.pixels();
    let to = canvas.pixels_mut();

    for y in y0..y1 {
        let source_y =
            (region.y + ((f64::from(y) - dest_y) * step_y) as i32).clamp(0, max_y) as usize;
        let source_row = &from[source_y * source_stride..][..source_stride];
        let target_row = &mut to[y as usize * canvas_stride..][..canvas_stride];

        for x in x0..x1 {
            let source_x =
                (region.x + ((f64::from(x) - dest_x) * step_x) as i32).clamp(0, max_x) as usize;
            let pixel = &mut target_row[x as usize * 4..][..4];

            pixel[..3].copy_from_slice(&source_row[source_x * 4..][..3]);
            pixel[3] = 255;
        }
    }
}
