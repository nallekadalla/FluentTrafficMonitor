use crate::config::BackdropMode;
use crate::theme::{Rgba, ThemePalette};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1HwndRenderTarget,
    ID2D1LinearGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_GAMMA_2_2, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Foundation::HWND;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FontRole {
    Title,       // 16px SemiBold
    Body,        // 13px Normal
    BodyMedium,  // 13px Medium
    Caption,     // 11px Normal
    CaptionBold, // 11px SemiBold
    Micro,       // 10px Medium
    ValueMedium, // 13px SemiBold
    Taskbar,     // 11.5px Medium
    TaskbarSmall,// 10px Normal
    Icon,        // Segoe Fluent Icons 14px
    IconSmall,   // Segoe Fluent Icons 12px
}

pub struct GfxContext {
    pub d2d_factory: ID2D1Factory,
    pub round_stroke: ID2D1StrokeStyle,
    formats: FontFormats,
}

struct FontFormats {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    body_med: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    caption_bold: IDWriteTextFormat,
    micro: IDWriteTextFormat,
    val_med: IDWriteTextFormat,
    taskbar: IDWriteTextFormat,
    taskbar_small: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    icon_small: IDWriteTextFormat,
}

fn wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn make_format(
    dw: &IDWriteFactory,
    family: &str,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
) -> IDWriteTextFormat {
    unsafe {
        let fam = wide_null(family);
        let locale = wide_null("en-us");
        let fmt = dw
            .CreateTextFormat(
                PCWSTR(fam.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )
            .unwrap_or_else(|_| {
                let fallback = wide_null("Segoe UI");
                dw.CreateTextFormat(
                    PCWSTR(fallback.as_ptr()),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    PCWSTR(locale.as_ptr()),
                )
                .expect("CreateTextFormat fallback failed")
            });
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let _ = fmt.SetReadingDirection(DWRITE_READING_DIRECTION_LEFT_TO_RIGHT);
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        if let Ok(ellipsis) = dw.CreateEllipsisTrimmingSign(&fmt) {
            let _ = fmt.SetTrimming(&trimming, &ellipsis);
        }
        fmt
    }
}

impl GfxContext {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let sp = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let round_stroke = d2d_factory.CreateStrokeStyle(&sp, None)?;

            let fam = "Segoe UI Variable Text";
            let fam_disp = "Segoe UI Variable Display";
            let formats = FontFormats {
                title: make_format(&dwrite_factory, fam_disp, 15.5, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                body: make_format(&dwrite_factory, fam, 13.0, DWRITE_FONT_WEIGHT_NORMAL),
                body_med: make_format(&dwrite_factory, fam, 13.0, DWRITE_FONT_WEIGHT_MEDIUM),
                caption: make_format(&dwrite_factory, fam, 11.2, DWRITE_FONT_WEIGHT_NORMAL),
                caption_bold: make_format(&dwrite_factory, fam, 11.2, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                micro: make_format(&dwrite_factory, fam, 10.0, DWRITE_FONT_WEIGHT_MEDIUM),
                val_med: make_format(&dwrite_factory, fam, 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                taskbar: make_format(&dwrite_factory, fam, 11.5, DWRITE_FONT_WEIGHT_SEMI_BOLD),
                taskbar_small: make_format(&dwrite_factory, fam, 10.0, DWRITE_FONT_WEIGHT_NORMAL),
                icon: make_format(&dwrite_factory, "Segoe Fluent Icons", 14.5, DWRITE_FONT_WEIGHT_NORMAL),
                icon_small: make_format(&dwrite_factory, "Segoe Fluent Icons", 12.0, DWRITE_FONT_WEIGHT_NORMAL),
            };

            Ok(Self {
                d2d_factory,
                round_stroke,
                formats,
            })
        }
    }

    pub fn format(&self, role: FontRole) -> &IDWriteTextFormat {
        match role {
            FontRole::Title => &self.formats.title,
            FontRole::Body => &self.formats.body,
            FontRole::BodyMedium => &self.formats.body_med,
            FontRole::Caption => &self.formats.caption,
            FontRole::CaptionBold => &self.formats.caption_bold,
            FontRole::Micro => &self.formats.micro,
            FontRole::ValueMedium => &self.formats.val_med,
            FontRole::Taskbar => &self.formats.taskbar,
            FontRole::TaskbarSmall => &self.formats.taskbar_small,
            FontRole::Icon => &self.formats.icon,
            FontRole::IconSmall => &self.formats.icon_small,
        }
    }

    pub fn create_hwnd_target(
        &self,
        hwnd: HWND,
        width: u32,
        height: u32,
        dpi: f32,
    ) -> windows::core::Result<ID2D1HwndRenderTarget> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: width.max(1),
                    height: height.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self.d2d_factory.CreateHwndRenderTarget(&props, &hprops)?;
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(rt)
        }
    }

    pub fn create_dc_target(&self) -> windows::core::Result<ID2D1DCRenderTarget> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = self.d2d_factory.CreateDCRenderTarget(&props)?;
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(rt)
        }
    }
}

#[inline]
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

#[inline]
pub fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect(x, y, w, h),
        radiusX: r,
        radiusY: r,
    }
}

pub struct Painter<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub gfx: &'a GfxContext,
}

impl<'a> Painter<'a> {
    pub fn new(rt: &'a ID2D1RenderTarget, gfx: &'a GfxContext) -> Self {
        Self { rt, gfx }
    }

    fn brush(&self, color: Rgba) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&color.to_d2d(), None).ok() }
    }

    pub fn clear(&self, color: Rgba) {
        unsafe {
            self.rt.Clear(Some(&color.to_d2d()));
        }
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if let Some(b) = self.brush(color) {
            unsafe {
                self.rt.FillRectangle(&rect(x, y, w, h), &b);
            }
        }
    }

    pub fn fill_rounded(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba) {
        if color.a <= 0.001 || w <= 0.0 || h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            unsafe {
                self.rt.FillRoundedRectangle(&rrect(x, y, w, h, r), &b);
            }
        }
    }

    pub fn stroke_rounded(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Rgba, thickness: f32) {
        if color.a <= 0.001 || w <= 0.0 || h <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            unsafe {
                self.rt.DrawRoundedRectangle(&rrect(x, y, w, h, r), &b, thickness, None);
            }
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: Rgba) {
        if color.a <= 0.001 || r <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            unsafe {
                let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: r,
                    radiusY: r,
                };
                self.rt.FillEllipse(&e, &b);
            }
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, color: Rgba, thickness: f32) {
        if color.a <= 0.001 || r <= 0.0 {
            return;
        }
        if let Some(b) = self.brush(color) {
            unsafe {
                let e = windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: r,
                    radiusY: r,
                };
                self.rt.DrawEllipse(&e, &b, thickness, None);
            }
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, color: Rgba, thickness: f32) {
        if let Some(b) = self.brush(color) {
            unsafe {
                self.rt.DrawLine(
                    D2D_POINT_2F { x: x1, y: y1 },
                    D2D_POINT_2F { x: x2, y: y2 },
                    &b,
                    thickness,
                    &self.gfx.round_stroke,
                );
            }
        }
    }

    pub fn draw_glass_background(
        &self,
        w: f32,
        h: f32,
        radius: f32,
        pal: &ThemePalette,
        backdrop: BackdropMode,
        opacity_percent: u8,
    ) {
        let op = (opacity_percent as f32 / 100.0).clamp(0.35, 1.0);
        // Clear completely transparent so Windows 11 DWM Acrylic/Mica blur shines through!
        self.clear(Rgba::new(0.0, 0.0, 0.0, 0.0));

        let fill_color = match backdrop {
            BackdropMode::Acrylic => pal.surface_tint.with_alpha(pal.surface_tint.a * op),
            BackdropMode::Mica => pal.surface_tint.with_alpha((pal.surface_tint.a * 0.90) * op),
            BackdropMode::Solid => pal.surface_solid.with_alpha(1.0),
        };
        // Fill the entire client rect; DWM handles outer window rounding & shadow cleanly.
        self.fill_rect(0.0, 0.0, w, h, fill_color);

        // Subtle inner top sheen for that frosted glass edge feel
        let sheen = if pal.is_dark {
            Rgba::new(1.0, 1.0, 1.0, 0.06)
        } else {
            Rgba::new(1.0, 1.0, 1.0, 0.35)
        };
        self.line(radius, 0.8, (w - radius).max(radius), 0.8, sheen, 1.0);

        // Crisp 1px rounded hairline border aligned inside window edge
        self.stroke_rounded(0.5, 0.5, w - 1.0, h - 1.0, radius, pal.border_outer, 1.0);
    }

    pub fn draw_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        role: FontRole,
        color: Rgba,
        align: TextAlign,
    ) {
        if w <= 0.0 || h <= 0.0 || text.is_empty() {
            return;
        }
        if let Some(b) = self.brush(color) {
            let fmt = self.gfx.format(role);
            unsafe {
                let _ = fmt.SetTextAlignment(match align {
                    TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                    TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                    TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
                });
                let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let wide: Vec<u16> = text.encode_utf16().collect();
                self.rt.DrawText(
                    &wide,
                    fmt,
                    &rect(x, y, w, h),
                    &b,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    Default::default(),
                );
            }
        }
    }

    pub fn draw_switch(&self, x: f32, y: f32, on_t: f32, pal: &ThemePalette) {
        let w = 36.0;
        let h = 19.0;
        let t = on_t.clamp(0.0, 1.0);
        let bg = pal.switch_off_bg.lerp(pal.accent, t);
        self.fill_rounded(x, y, w, h, h * 0.5, bg);
        if t < 0.95 {
            self.stroke_rounded(
                x + 0.5,
                y + 0.5,
                w - 1.0,
                h - 1.0,
                h * 0.5,
                pal.border_subtle.with_alpha(pal.border_subtle.a * (1.0 - t)),
                1.0,
            );
        }
        let knob_r = 6.5;
        let cx = x + 9.5 + t * (w - 19.0);
        let cy = y + h * 0.5;
        self.fill_circle(cx, cy, knob_r, pal.switch_knob);
    }

    pub fn draw_chevron_right(&self, cx: f32, cy: f32, size: f32, color: Rgba) {
        let hs = size * 0.5;
        self.line(cx - hs * 0.5, cy - hs, cx + hs * 0.5, cy, color, 1.5);
        self.line(cx + hs * 0.5, cy, cx - hs * 0.5, cy + hs, color, 1.5);
    }

    pub fn draw_back_arrow(&self, cx: f32, cy: f32, size: f32, color: Rgba) {
        let hs = size * 0.5;
        self.line(cx - hs, cy, cx + hs, cy, color, 1.6);
        self.line(cx - hs, cy, cx - hs * 0.1, cy - hs * 0.85, color, 1.6);
        self.line(cx - hs, cy, cx - hs * 0.1, cy + hs * 0.85, color, 1.6);
    }

    pub fn draw_close_x(&self, cx: f32, cy: f32, size: f32, color: Rgba) {
        let hs = size * 0.5;
        self.line(cx - hs, cy - hs, cx + hs, cy + hs, color, 1.5);
        self.line(cx + hs, cy - hs, cx - hs, cy + hs, color, 1.5);
    }

    pub fn draw_up_arrow(&self, cx: f32, cy: f32, size: f32, color: Rgba) {
        let hs = size * 0.5;
        self.line(cx, cy + hs, cx, cy - hs * 0.8, color, 1.5);
        self.line(cx, cy - hs * 0.8, cx - hs * 0.72, cy - hs * 0.1, color, 1.5);
        self.line(cx, cy - hs * 0.8, cx + hs * 0.72, cy - hs * 0.1, color, 1.5);
    }

    pub fn draw_down_arrow(&self, cx: f32, cy: f32, size: f32, color: Rgba) {
        let hs = size * 0.5;
        self.line(cx, cy - hs, cx, cy + hs * 0.8, color, 1.5);
        self.line(cx, cy + hs * 0.8, cx - hs * 0.72, cy + hs * 0.1, color, 1.5);
        self.line(cx, cy + hs * 0.8, cx + hs * 0.72, cy + hs * 0.1, color, 1.5);
    }

    pub fn draw_check(&self, cx: f32, cy: f32, size: f32, color: Rgba) {
        let hs = size * 0.5;
        self.line(cx - hs, cy + hs * 0.1, cx - hs * 0.25, cy + hs * 0.8, color, 1.8);
        self.line(cx - hs * 0.25, cy + hs * 0.8, cx + hs, cy - hs * 0.7, color, 1.8);
    }

    pub fn draw_gear(&self, cx: f32, cy: f32, r: f32, color: Rgba) {
        self.stroke_circle(cx, cy, r * 0.58, color, 1.4);
        self.fill_circle(cx, cy, r * 0.22, color);
        for i in 0..6 {
            let ang = (i as f32) * std::f32::consts::PI / 3.0;
            let x1 = cx + ang.cos() * (r * 0.62);
            let y1 = cy + ang.sin() * (r * 0.62);
            let x2 = cx + ang.cos() * r;
            let y2 = cy + ang.sin() * r;
            self.line(x1, y1, x2, y2, color, 1.6);
        }
    }

    pub fn draw_sparkline(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        samples: &[f32],
        max_val: f32,
        color: Rgba,
        fill_alpha: f32,
        stroke_width: f32,
    ) {
        if samples.len() < 2 || w <= 2.0 || h <= 2.0 {
            return;
        }
        let max_v = max_val.max(1e-3);
        let n = samples.len();
        let step_x = w / (n - 1) as f32;

        let pts: Vec<D2D_POINT_2F> = samples
            .iter()
            .enumerate()
            .map(|(i, &v)| {
                let norm = if v.is_finite() {
                    (v / max_v).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                D2D_POINT_2F {
                    x: x + i as f32 * step_x,
                    y: y + h - norm * (h - 2.0) - 1.0,
                }
            })
            .collect();

        unsafe {
            // Gradient fill under the curve
            if fill_alpha > 0.005 {
                if let Ok(path) = self.gfx.d2d_factory.CreatePathGeometry() {
                    if let Ok(sink) = path.Open() {
                        sink.BeginFigure(
                            D2D_POINT_2F { x: pts[0].x, y: y + h },
                            D2D1_FIGURE_BEGIN_FILLED,
                        );
                        sink.AddLine(pts[0]);
                        for i in 1..pts.len() {
                            let p0 = pts[i - 1];
                            let p1 = pts[i];
                            let mx = (p0.x + p1.x) * 0.5;
                            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                                point1: D2D_POINT_2F { x: mx, y: p0.y },
                                point2: D2D_POINT_2F { x: mx, y: p1.y },
                                point3: p1,
                            });
                        }
                        sink.AddLine(D2D_POINT_2F {
                            x: pts[pts.len() - 1].x,
                            y: y + h,
                        });
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        let _ = sink.Close();

                        let stops = [
                            D2D1_GRADIENT_STOP {
                                position: 0.0,
                                color: color.with_alpha(fill_alpha).to_d2d(),
                            },
                            D2D1_GRADIENT_STOP {
                                position: 1.0,
                                color: color.with_alpha(0.0).to_d2d(),
                            },
                        ];
                        if let Ok(sc) = self.rt.CreateGradientStopCollection(
                            &stops,
                            D2D1_GAMMA_2_2,
                            D2D1_EXTEND_MODE_CLAMP,
                        ) {
                            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                                startPoint: D2D_POINT_2F { x, y },
                                endPoint: D2D_POINT_2F { x, y: y + h },
                            };
                            let grad: windows::core::Result<ID2D1LinearGradientBrush> =
                                self.rt.CreateLinearGradientBrush(&props, None, &sc);
                            if let Ok(gb) = grad {
                                self.rt.FillGeometry(&path, &gb, None);
                            }
                        }
                    }
                }
            }

            // Smooth curve stroke
            if let Ok(path) = self.gfx.d2d_factory.CreatePathGeometry() {
                if let Ok(sink) = path.Open() {
                    sink.BeginFigure(pts[0], D2D1_FIGURE_BEGIN_HOLLOW);
                    for i in 1..pts.len() {
                        let p0 = pts[i - 1];
                        let p1 = pts[i];
                        let mx = (p0.x + p1.x) * 0.5;
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: D2D_POINT_2F { x: mx, y: p0.y },
                            point2: D2D_POINT_2F { x: mx, y: p1.y },
                            point3: p1,
                        });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    let _ = sink.Close();
                    if let Some(b) = self.brush(color) {
                        self.rt.DrawGeometry(&path, &b, stroke_width, &self.gfx.round_stroke);
                    }
                }
            }
        }
        let _ = D2D1_COLOR_F::default();
        let _ = D2D_SIZE_F::default();
    }

    pub fn draw_progress_bar(&self, x: f32, y: f32, w: f32, h: f32, ratio: f32, track: Rgba, fill: Rgba) {
        let r = h * 0.5;
        self.fill_rounded(x, y, w, h, r, track);
        let fw = (w * ratio.clamp(0.0, 1.0)).max(if ratio > 0.01 { h } else { 0.0 });
        if fw > 0.5 {
            self.fill_rounded(x, y, fw, h, r, fill);
        }
    }
}
