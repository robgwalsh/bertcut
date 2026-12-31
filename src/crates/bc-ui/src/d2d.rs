//! Direct2D and DirectWrite: the one place a display list becomes pixels.
//!
//! A scene is replayed into any render target — the window's on screen, a WIC bitmap's for
//! a capture — so a captured window is a re-render of the live tree through the very code
//! that draws it, and never a grab of the screen. That is what lets a scripted run look at
//! a window that was never shown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::sync::Arc;

use bc_media::decode::DecodedFrame;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U, D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED,
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FILL_MODE_ALTERNATE,
    D2D1_FILL_MODE_WINDING, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_GAMMA_2_2, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory,
    ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1Layer, ID2D1PathGeometry,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
    IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{HSTRING, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::geometry::{Color, Point, Rect};
use crate::path::{self, Segment};
use crate::scene::{Align, Draw, Fill, Font, Scene, TextMeasurer, Weight};
use crate::theme::ICON_BOX;

type FontKey = (usize, u32, u8);
type MeasureKey = (String, FontKey, u64, u64);

/// The factories, and everything made from them that does not belong to one target.
pub struct Graphics {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    formats: RefCell<HashMap<FontKey, IDWriteTextFormat>>,
    icons: RefCell<HashMap<usize, ID2D1PathGeometry>>,

    /// The last polygon painted. The strip's waveform is the only one, it is built once per
    /// window of the timeline and painted every frame, so one entry is the whole cache.
    polygon: RefCell<Option<(Arc<[Point]>, ID2D1PathGeometry)>>,
    measured: RefCell<HashMap<MeasureKey, (f64, f64)>>,
}

/// One render target and what was made for it.
pub struct Surface {
    target: ID2D1RenderTarget,
    window: Option<ID2D1HwndRenderTarget>,
    brush: ID2D1SolidColorBrush,
    video: Option<(ID2D1Bitmap, i32, i32)>,
}

enum Pushed {
    Offset(f64, f64),
    Clip,
    Layer,
}

fn color(color: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(color.r) / 255.0,
        g: f32::from(color.g) / 255.0,
        b: f32::from(color.b) / 255.0,
        a: f32::from(color.a) / 255.0,
    }
}

fn rect(rect: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: rect.x as f32,
        top: rect.y as f32,
        right: rect.right() as f32,
        bottom: rect.bottom() as f32,
    }
}

fn point(point: Point) -> Vector2 {
    Vector2 {
        X: point.x as f32,
        Y: point.y as f32,
    }
}

fn font_key(font: Font) -> FontKey {
    (
        font.family.as_ptr() as usize,
        (font.size * 64.0) as u32,
        font.weight as u8,
    )
}

/// Readies this thread for the COM a capture needs. Harmless to call again.
pub fn ensure_com() {
    // SAFETY: no reserved pointer, and a second call on a thread already initialised only
    // reports that it was.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
}

const NO_STROKE: Option<&ID2D1StrokeStyle> = None;

impl Graphics {
    pub fn new() -> Result<Self> {
        // SAFETY: plain factory creation; both are used on this thread only.
        let (d2d, dwrite) = unsafe {
            (
                D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED)?,
            )
        };

        Ok(Self {
            d2d,
            dwrite,
            formats: RefCell::default(),
            icons: RefCell::default(),
            polygon: RefCell::default(),
            measured: RefCell::default(),
        })
    }

    /// A surface on a window, `scale` being how many physical pixels a unit is.
    pub fn for_window(&self, hwnd: HWND, width: u32, height: u32, scale: f64) -> Result<Surface> {
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_UNKNOWN,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: (96.0 * scale) as f32,
            dpiY: (96.0 * scale) as f32,
            ..Default::default()
        };
        let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: width.max(1),
                height: height.max(1),
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };

        // SAFETY: both structures outlive the call, and the window is the caller's.
        let target = unsafe { self.d2d.CreateHwndRenderTarget(&properties, &window)? };

        Surface::new(target.clone().into(), Some(target))
    }

    /// Paints a scene into nothing but memory and hands back the pixels.
    ///
    /// In software and with greyscale text, so the same scene comes back the same bytes on
    /// any machine with the same fonts.
    pub fn capture(
        &self,
        scene: &Scene,
        video: Option<&DecodedFrame>,
        width: u32,
        height: u32,
    ) -> Result<DecodedFrame> {
        let (width, height) = (width.max(1), height.max(1));

        // SAFETY: COM calls on interfaces created here; the buffer is exactly the size the
        // stride and height describe.
        unsafe {
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bitmap = wic.CreateBitmap(
                width,
                height,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapCacheOnLoad,
            )?;

            let properties = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };

            let target = self.d2d.CreateWicBitmapRenderTarget(&bitmap, &properties)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let mut surface = Surface::new(target, None)?;
            self.paint(&mut surface, scene, video)?;
            drop(surface);

            let mut frame = DecodedFrame::new(width as i32, height as i32);
            let stride = frame.stride() as u32;
            bitmap.CopyPixels(std::ptr::null(), stride, frame.pixels_mut())?;

            Ok(frame)
        }
    }

    /// Replays a scene. An error means the target is gone — a display mode change, a driver
    /// restart — and the surface is to be made again.
    pub fn paint(
        &self,
        surface: &mut Surface,
        scene: &Scene,
        video: Option<&DecodedFrame>,
    ) -> Result<()> {
        if let Some(frame) = video {
            surface.take_video(frame)?;
        } else if !scene
            .draws
            .iter()
            .any(|draw| matches!(draw, Draw::Video { .. }))
        {
            // Nothing is asking for a picture, so the last one has no claim on the memory.
            surface.video = None;
        }

        let target = &surface.target;
        let brush = &surface.brush;
        let mut pushed: Vec<Pushed> = Vec::new();
        let mut origin = (0.0, 0.0);

        let set = |color_: Color| unsafe { brush.SetColor(&color(color_)) };
        let move_to = |x: f64, y: f64| unsafe {
            target.SetTransform(&Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: x as f32,
                M32: y as f32,
            });
        };

        // SAFETY: every call below is on interfaces this function holds, with arguments
        // that live across the call. Pushes and pops are balanced by `pushed`, including
        // for a scene that forgot to pop.
        unsafe {
            target.BeginDraw();
            move_to(0.0, 0.0);

            for draw in &scene.draws {
                match draw {
                    Draw::FillRect { rect: r, color: c } => {
                        set(*c);
                        target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                        target.FillRectangle(&rect(*r), brush);
                        target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    }

                    Draw::FillRects { rects, color: c } => {
                        set(*c);
                        target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);

                        for r in rects.iter() {
                            target.FillRectangle(&rect(*r), brush);
                        }

                        target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    }

                    Draw::StrokeRect {
                        rect: r,
                        color: c,
                        width,
                    } => {
                        set(*c);
                        target.DrawRectangle(&rect(*r), brush, *width as f32, NO_STROKE);
                    }

                    Draw::Line {
                        from,
                        to,
                        color: c,
                        width,
                    } => {
                        set(*c);
                        target.DrawLine(point(*from), point(*to), brush, *width as f32, NO_STROKE);
                    }

                    Draw::FillEllipse {
                        centre,
                        radius_x,
                        radius_y,
                        color: c,
                    } => {
                        set(*c);
                        target.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: point(*centre),
                                radiusX: *radius_x as f32,
                                radiusY: *radius_y as f32,
                            },
                            brush,
                        );
                    }

                    Draw::FillPolygon { points, color: c } => {
                        if points.len() >= 3 {
                            set(*c);
                            target.FillGeometry(&self.polygon(points)?, brush, None);
                        }
                    }

                    Draw::RoundRect {
                        rect: r,
                        radius,
                        fill,
                        stroke,
                    } => {
                        let rounded = |inset: f64| D2D1_ROUNDED_RECT {
                            rect: rect(r.inflate(-inset)),
                            radiusX: (*radius - inset).max(0.0) as f32,
                            radiusY: (*radius - inset).max(0.0) as f32,
                        };

                        match fill {
                            Some(Fill::Solid(c)) => {
                                set(*c);
                                target.FillRoundedRectangle(&rounded(0.0), brush);
                            }

                            Some(Fill::Sheen { from, to }) => {
                                let stops = target.CreateGradientStopCollection(
                                    &[
                                        D2D1_GRADIENT_STOP {
                                            position: 0.0,
                                            color: color(*from),
                                        },
                                        D2D1_GRADIENT_STOP {
                                            position: 1.0,
                                            color: color(*to),
                                        },
                                    ],
                                    D2D1_GAMMA_2_2,
                                    D2D1_EXTEND_MODE_CLAMP,
                                )?;
                                let sheen = target.CreateLinearGradientBrush(
                                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                                        startPoint: point(Point::new(r.x, r.y)),
                                        endPoint: point(Point::new(r.x + (r.w * 0.7), r.bottom())),
                                    },
                                    None,
                                    &stops,
                                )?;

                                target.FillRoundedRectangle(&rounded(0.0), &sheen);
                            }

                            None => {}
                        }

                        // Inside the rectangle, as a border is, rather than astride its edge.
                        if let Some(stroke) = stroke {
                            set(stroke.color);
                            target.DrawRoundedRectangle(
                                &rounded(stroke.width / 2.0),
                                brush,
                                stroke.width as f32,
                                NO_STROKE,
                            );
                        }
                    }

                    Draw::Icon {
                        data,
                        bounds,
                        color: c,
                    } => {
                        let scale = (bounds.w / ICON_BOX) as f32;

                        set(*c);
                        target.SetTransform(&Matrix3x2 {
                            M11: scale,
                            M12: 0.0,
                            M21: 0.0,
                            M22: (bounds.h / ICON_BOX) as f32,
                            M31: (origin.0 + bounds.x) as f32,
                            M32: (origin.1 + bounds.y) as f32,
                        });
                        target.FillGeometry(&self.icon(data)?, brush, None);
                        move_to(origin.0, origin.1);
                    }

                    Draw::Text {
                        text,
                        font,
                        color: c,
                        rect: r,
                        align,
                        wrap,
                        trim,
                        line_height,
                    } => {
                        if text.is_empty() || r.w <= 0.0 {
                            continue;
                        }

                        let layout = self.layout(text, *font, Some(r.w), *wrap, *line_height)?;

                        layout.SetTextAlignment(match align {
                            Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                            Align::Centre => DWRITE_TEXT_ALIGNMENT_CENTER,
                            Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
                        })?;

                        if *trim && !*wrap {
                            let sign = self.dwrite.CreateEllipsisTrimmingSign(&layout)?;
                            let trimming = DWRITE_TRIMMING {
                                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                                delimiter: 0,
                                delimiterCount: 0,
                            };
                            layout.SetTrimming(&trimming, &sign)?;
                        }

                        set(*c);
                        target.DrawTextLayout(
                            point(Point::new(r.x, r.y)),
                            &layout,
                            brush,
                            if *trim {
                                D2D1_DRAW_TEXT_OPTIONS_CLIP
                            } else {
                                Default::default()
                            },
                        );
                    }

                    Draw::Video { rect: r } => {
                        if let Some((bitmap, _, _)) = &surface.video {
                            target.DrawBitmap(
                                bitmap,
                                Some(&rect(*r)),
                                1.0,
                                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                None,
                            );
                        }
                    }

                    Draw::PushOffset { dx, dy } => {
                        origin = (origin.0 + dx, origin.1 + dy);
                        move_to(origin.0, origin.1);
                        pushed.push(Pushed::Offset(*dx, *dy));
                    }

                    Draw::PushClip { rect: r } => {
                        target.PushAxisAlignedClip(&rect(*r), D2D1_ANTIALIAS_MODE_ALIASED);
                        pushed.push(Pushed::Clip);
                    }

                    Draw::PushOpacity { opacity } => {
                        let parameters = D2D1_LAYER_PARAMETERS {
                            contentBounds: D2D_RECT_F {
                                left: -f32::MAX,
                                top: -f32::MAX,
                                right: f32::MAX,
                                bottom: f32::MAX,
                            },
                            geometricMask: ManuallyDrop::new(None),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: Matrix3x2 {
                                M11: 1.0,
                                M12: 0.0,
                                M21: 0.0,
                                M22: 1.0,
                                M31: 0.0,
                                M32: 0.0,
                            },
                            opacity: *opacity as f32,
                            opacityBrush: ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS_NONE,
                        };

                        target.PushLayer(&parameters, None::<&ID2D1Layer>);
                        pushed.push(Pushed::Layer);
                    }

                    Draw::Pop => self.pop(target, &mut pushed, &mut origin),
                }
            }

            while !pushed.is_empty() {
                self.pop(target, &mut pushed, &mut origin);
            }

            target.EndDraw(None, None)
        }
    }

    /// # Safety
    /// Between `BeginDraw` and `EndDraw` on `target`.
    unsafe fn pop(
        &self,
        target: &ID2D1RenderTarget,
        pushed: &mut Vec<Pushed>,
        origin: &mut (f64, f64),
    ) {
        // SAFETY: each arm undoes exactly the push that put its entry there.
        unsafe {
            match pushed.pop() {
                Some(Pushed::Clip) => target.PopAxisAlignedClip(),
                Some(Pushed::Layer) => target.PopLayer(),
                Some(Pushed::Offset(dx, dy)) => {
                    *origin = (origin.0 - dx, origin.1 - dy);
                    target.SetTransform(&Matrix3x2 {
                        M11: 1.0,
                        M12: 0.0,
                        M21: 0.0,
                        M22: 1.0,
                        M31: origin.0 as f32,
                        M32: origin.1 as f32,
                    });
                }
                None => {}
            }
        }
    }

    fn format(&self, font: Font) -> Result<IDWriteTextFormat> {
        let key = font_key(font);

        if let Some(format) = self.formats.borrow().get(&key) {
            return Ok(format.clone());
        }

        let weight: DWRITE_FONT_WEIGHT = match font.weight {
            Weight::Regular => DWRITE_FONT_WEIGHT_NORMAL,
            Weight::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            Weight::Bold => DWRITE_FONT_WEIGHT_BOLD,
        };

        // SAFETY: the strings outlive the call.
        let format = unsafe {
            self.dwrite.CreateTextFormat(
                &HSTRING::from(font.family),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font.size as f32,
                w!("en-us"),
            )?
        };

        self.formats.borrow_mut().insert(key, format.clone());
        Ok(format)
    }

    fn layout(
        &self,
        text: &str,
        font: Font,
        width: Option<f64>,
        wrap: bool,
        line_height: Option<f64>,
    ) -> Result<IDWriteTextLayout> {
        let format = self.format(font)?;
        let wide: Vec<u16> = text.encode_utf16().collect();

        // SAFETY: the buffer and format outlive the call.
        unsafe {
            let layout = self.dwrite.CreateTextLayout(
                &wide,
                &format,
                width.map_or(100_000.0, |w| w as f32),
                100_000.0,
            )?;

            layout.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;

            if let Some(height) = line_height {
                layout.SetLineSpacing(
                    DWRITE_LINE_SPACING_METHOD_UNIFORM,
                    height as f32,
                    (height * 0.8) as f32,
                )?;
            }

            Ok(layout)
        }
    }

    fn icon(&self, data: &'static str) -> Result<ID2D1PathGeometry> {
        let key = data.as_ptr() as usize;

        if let Some(geometry) = self.icons.borrow().get(&key) {
            return Ok(geometry.clone());
        }

        let parsed = path::parse(data);

        // SAFETY: a geometry is filled through its own sink and closed before use.
        let geometry = unsafe {
            let geometry = self.d2d.CreatePathGeometry()?;
            let sink = geometry.Open()?;

            sink.SetFillMode(if parsed.nonzero {
                D2D1_FILL_MODE_WINDING
            } else {
                D2D1_FILL_MODE_ALTERNATE
            });

            for figure in &parsed.figures {
                sink.BeginFigure(point(figure.start), D2D1_FIGURE_BEGIN_FILLED);

                for segment in &figure.segments {
                    match *segment {
                        Segment::Line(to) => sink.AddLine(point(to)),
                        Segment::Arc {
                            to,
                            radius_x,
                            radius_y,
                            large,
                            clockwise,
                        } => {
                            sink.AddArc(&D2D1_ARC_SEGMENT {
                                point: point(to),
                                size: D2D_SIZE_F {
                                    width: radius_x as f32,
                                    height: radius_y as f32,
                                },
                                rotationAngle: 0.0,
                                sweepDirection: if clockwise {
                                    D2D1_SWEEP_DIRECTION_CLOCKWISE
                                } else {
                                    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                                },
                                arcSize: if large {
                                    D2D1_ARC_SIZE_LARGE
                                } else {
                                    D2D1_ARC_SIZE_SMALL
                                },
                            });
                        }
                    }
                }

                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }

            sink.Close()?;
            geometry
        };

        self.icons.borrow_mut().insert(key, geometry.clone());
        Ok(geometry)
    }

    fn polygon(&self, points: &Arc<[Point]>) -> Result<ID2D1PathGeometry> {
        if let Some((cached, geometry)) = &*self.polygon.borrow()
            && Arc::ptr_eq(cached, points)
        {
            return Ok(geometry.clone());
        }

        let corners: Vec<Vector2> = points.iter().skip(1).map(|&p| point(p)).collect();

        // SAFETY: as for an icon.
        let geometry = unsafe {
            let geometry = self.d2d.CreatePathGeometry()?;
            let sink = geometry.Open()?;

            sink.BeginFigure(point(points[0]), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&corners);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            geometry
        };

        *self.polygon.borrow_mut() = Some((Arc::clone(points), geometry.clone()));
        Ok(geometry)
    }
}

impl Surface {
    fn new(target: ID2D1RenderTarget, window: Option<ID2D1HwndRenderTarget>) -> Result<Self> {
        // SAFETY: the colour outlives the call.
        let brush = unsafe { target.CreateSolidColorBrush(&color(Color::rgb(0, 0, 0)), None)? };

        Ok(Self {
            target,
            window,
            brush,
            video: None,
        })
    }

    /// The window changed size, in physical pixels.
    pub fn resize(&mut self, width: u32, height: u32, scale: f64) -> Result<()> {
        let Some(window) = &self.window else {
            return Ok(());
        };

        // SAFETY: the size outlives the call.
        unsafe {
            window.Resize(&D2D_SIZE_U {
                width: width.max(1),
                height: height.max(1),
            })?;
            window.SetDpi((96.0 * scale) as f32, (96.0 * scale) as f32);
        }

        Ok(())
    }

    /// Copies a frame onto the card. The one per-frame cost of showing a picture.
    fn take_video(&mut self, frame: &DecodedFrame) -> Result<()> {
        let (width, height) = (frame.width(), frame.height());
        let pixels = frame.pixels().as_ptr().cast();
        let stride = frame.stride() as u32;

        // SAFETY: the frame's buffer is `stride * height` bytes, which is what both calls
        // read, and it is borrowed for the length of them.
        unsafe {
            if let Some((bitmap, w, h)) = &self.video
                && (*w, *h) == (width, height)
            {
                return bitmap.CopyFromMemory(None, pixels, stride);
            }

            // Whatever the compositor left in the fourth byte, the picture is opaque.
            let properties = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bitmap = self.target.CreateBitmap(
                D2D_SIZE_U {
                    width: width as u32,
                    height: height as u32,
                },
                Some(pixels),
                stride,
                &properties,
            )?;

            self.video = Some((bitmap, width, height));
        }

        Ok(())
    }
}

impl TextMeasurer for Graphics {
    fn measure(
        &self,
        text: &str,
        font: Font,
        wrap_width: Option<f64>,
        line_height: Option<f64>,
    ) -> (f64, f64) {
        let key = (
            text.to_owned(),
            font_key(font),
            wrap_width.map_or(u64::MAX, f64::to_bits),
            line_height.map_or(u64::MAX, f64::to_bits),
        );

        if let Some(&size) = self.measured.borrow().get(&key) {
            return size;
        }

        let size = self
            .layout(text, font, wrap_width, wrap_width.is_some(), line_height)
            .and_then(|layout| {
                let mut metrics = DWRITE_TEXT_METRICS::default();

                // SAFETY: `metrics` is a valid place to write one.
                unsafe { layout.GetMetrics(&mut metrics)? };
                Ok((
                    f64::from(metrics.widthIncludingTrailingWhitespace),
                    f64::from(metrics.height),
                ))
            })
            .unwrap_or((0.0, font.size * 1.33));

        // A timecode is a new string every frame, so this would grow for as long as the
        // video played. Nothing in it is dear to rebuild.
        let mut measured = self.measured.borrow_mut();

        if measured.len() >= 4096 {
            measured.clear();
        }

        measured.insert(key, size);
        size
    }
}
