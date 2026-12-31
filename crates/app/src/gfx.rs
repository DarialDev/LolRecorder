//! Thin drawing layer over Direct2D and DirectWrite. All coordinates are in
//! device-independent pixels.

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{BOOL, HSTRING, Interface, w};
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn grow(&self, d: f32) -> Self {
        Self::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    /// Largest centred rectangle with this aspect ratio.
    pub fn fit(&self, aspect: f32) -> Self {
        let w = self.w.min(self.h * aspect);
        let h = w / aspect;
        Self::new(
            self.x + (self.w - w) / 2.0,
            self.y + (self.h - h) / 2.0,
            w,
            h,
        )
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Color(pub f32, pub f32, pub f32, pub f32);

impl Color {
    pub const WHITE: Self = Self(1.0, 1.0, 1.0, 1.0);
    pub const BLACK: Self = Self(0.0, 0.0, 0.0, 1.0);
    pub fn alpha(self, a: f32) -> Self {
        Self(self.0, self.1, self.2, a)
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.0,
            g: self.1,
            b: self.2,
            a: self.3,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Font {
    Title,
    Strong,
    Body,
    Small,
    Icon,
    IconSmall,
    IconLarge,
    Badge,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
}

/// A silhouette that can be drawn in any size and colour.
pub struct Picture {
    shape: ID2D1PathGeometry1,
    size: (f32, f32),
}

pub struct Gfx {
    pub hwnd: HWND,
    pub device: ID3D11Device,
    ctx: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    brush: ID2D1SolidColorBrush,
    fonts: Vec<IDWriteTextFormat>,
    dwrite: IDWriteFactory,
    glow: ID2D1Bitmap1,
    pixels: (u32, u32),
    pub scale: f32,
}

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
/// The ambient light is the video averaged down to this many pixels.
const GLOW: (u32, u32) = (24, 14);

fn props(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: FORMAT,
            alphaMode: D2D1_ALPHA_MODE_IGNORE,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        colorContext: ManuallyDrop::new(None),
    }
}

impl Gfx {
    pub fn new(hwnd: HWND, scale: f32) -> Result<Self> {
        unsafe {
            let mut device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let device = device.context("no D3D11 device")?;
            // The video decoder shares this device from its own threads.
            _ = device
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            let dxgi: IDXGIDevice1 = device.cast()?;
            _ = dxgi.SetMaximumFrameLatency(1);

            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let ctx = factory
                .CreateDevice(&dxgi)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = ctx.CreateSolidColorBrush(&Color::WHITE.d2d(), None)?;

            let pixels = client_pixels(hwnd);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: pixels.0,
                Height: pixels.1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let dxgi_factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let swap = dxgi_factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)?;

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let fonts = fonts(&dwrite)?;
            let size = D2D_SIZE_U {
                width: GLOW.0,
                height: GLOW.1,
            };
            let glow = ctx.CreateBitmap(size, None, 0, &props(D2D1_BITMAP_OPTIONS_TARGET))?;
            let gfx = Self {
                hwnd,
                device,
                ctx,
                swap,
                target: None,
                brush,
                fonts,
                dwrite,
                glow,
                pixels,
                scale,
            };
            gfx.reset_glow();
            Ok(gfx)
        }
    }

    /// Starts a frame and returns the window size.
    pub fn begin(&mut self) -> Result<(f32, f32)> {
        unsafe {
            let now = client_pixels(self.hwnd);
            if self.target.is_none() || now != self.pixels {
                self.ctx.SetTarget(None);
                self.target = None;
                self.swap.ResizeBuffers(
                    0,
                    now.0,
                    now.1,
                    DXGI_FORMAT_UNKNOWN,
                    Default::default(),
                )?;
                self.pixels = now;
                let surface: IDXGISurface = self.swap.GetBuffer(0)?;
                let props = props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW);
                self.target = Some(
                    self.ctx
                        .CreateBitmapFromDxgiSurface(&surface, Some(&props))?,
                );
            }
            if let Some(target) = &self.target {
                self.ctx.SetTarget(target);
            };
            self.ctx.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            self.ctx.BeginDraw();
        }
        Ok((
            self.pixels.0 as f32 / self.scale,
            self.pixels.1 as f32 / self.scale,
        ))
    }

    pub fn end(&self) -> Result<()> {
        unsafe {
            self.ctx.EndDraw(None, None)?;
            self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }

    fn paint(&self, color: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color.d2d()) };
        &self.brush
    }

    pub fn fill(&self, r: Rect, color: Color) {
        unsafe { self.ctx.FillRectangle(&r.d2d(), self.paint(color)) };
    }

    pub fn round(&self, r: Rect, radius: f32, color: Color) {
        let shape = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.ctx.FillRoundedRectangle(&shape, self.paint(color)) };
    }

    /// A line through some points, or with `fill` the area they enclose.
    pub fn path(&self, points: &[(f32, f32)], fill: bool, width: f32, color: Color) {
        let Some((first, rest)) = points.split_first() else {
            return;
        };
        let at = |p: &(f32, f32)| Vector2 { x: p.0, y: p.1 };
        let rest: Vec<Vector2> = rest.iter().map(at).collect();
        let (begin, end) = match fill {
            true => (D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED),
            false => (D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN),
        };
        let draw = || -> windows::core::Result<()> {
            unsafe {
                let shape = self.ctx.GetFactory()?.CreatePathGeometry()?;
                let sink = shape.Open()?;
                sink.SetSegmentFlags(D2D1_PATH_SEGMENT_FORCE_ROUND_LINE_JOIN);
                sink.BeginFigure(at(first), begin);
                sink.AddLines(&rest);
                sink.EndFigure(end);
                sink.Close()?;
                let brush = self.paint(color);
                match fill {
                    true => self.ctx.FillGeometry(&shape, brush, None),
                    false => self.ctx.DrawGeometry(&shape, brush, width, None),
                }
            }
            Ok(())
        };
        _ = draw();
    }

    pub fn outline(&self, r: Rect, radius: f32, width: f32, color: Color) {
        let shape = D2D1_ROUNDED_RECT {
            rect: r.d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.ctx
                .DrawRoundedRectangle(&shape, self.paint(color), width, None)
        };
    }

    pub fn circle(&self, (x, y): (f32, f32), radius: f32, color: Color) {
        let shape = D2D1_ELLIPSE {
            point: Vector2 { x, y },
            radiusX: radius,
            radiusY: radius,
        };
        unsafe { self.ctx.FillEllipse(&shape, self.paint(color)) };
    }

    /// Soft shadow built from stacked translucent outlines.
    pub fn shadow(&self, r: Rect, radius: f32, strength: f32) {
        const STEPS: i32 = 14;
        for i in 0..STEPS {
            let spread = (i + 1) as f32 * 2.2;
            let mut layer = r.grow(spread);
            layer.y += 8.0;
            let fade = 1.0 - i as f32 / STEPS as f32;
            self.round(
                layer,
                radius + spread,
                Color::BLACK.alpha(strength * fade * fade * 0.09),
            );
        }
    }

    pub fn clip(&self, r: Rect, draw: impl FnOnce()) {
        unsafe {
            self.ctx
                .PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            draw();
            self.ctx.PopAxisAlignedClip();
        }
    }

    /// For drawing that needs more than `Gfx`; pair with `pop_clip`.
    pub fn push_clip(&self, r: Rect) {
        unsafe {
            self.ctx
                .PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
    }

    pub fn pop_clip(&self) {
        unsafe { self.ctx.PopAxisAlignedClip() };
    }

    /// Draws a picture so that its longer side measures `size`.
    pub fn picture(&self, picture: &Picture, (x, y): (f32, f32), size: f32, color: Color) {
        let (w, h) = picture.size;
        let scale = size / w.max(h);
        let place = |scale: f32, x: f32, y: f32| Matrix3x2 {
            m11: scale,
            m12: 0.0,
            m21: 0.0,
            m22: scale,
            m31: x,
            m32: y,
        };
        let there = place(scale, x - w * scale / 2.0, y - h * scale / 2.0);
        unsafe {
            self.ctx.SetTransform(&there);
            self.ctx
                .FillGeometry(&picture.shape, self.paint(color), None);
            self.ctx.SetTransform(&place(1.0, 0.0, 0.0));
        }
    }

    /// Reads a single-colour SVG icon: its view box and its only path.
    pub fn load_picture(&self, svg: &str) -> Result<Picture> {
        let attribute = |name: &str| {
            let (_, rest) = svg.split_once(&format!(" {name}=\""))?;
            Some(rest.split_once('"')?.0)
        };
        let size: Vec<f32> = attribute("viewBox")
            .context("no view box")?
            .split(' ')
            .filter_map(|n| n.parse().ok())
            .collect();
        let path = HSTRING::from(attribute("d").context("no path")?);
        let &[_, _, width, height] = &size[..] else {
            bail!("odd view box");
        };
        unsafe {
            let ctx: ID2D1DeviceContext5 = self.ctx.cast()?;
            let document = ctx.CreateSvgDocument(None, D2D_SIZE_F { width, height })?;
            // Direct2D parses path text only as an attribute of an element.
            let element = document.GetRoot()?.CreateChild(w!("path"))?;
            element.SetAttributeValue3(w!("d"), D2D1_SVG_ATTRIBUTE_STRING_TYPE_SVG, &path)?;
            let data: ID2D1SvgPathData = element.GetAttributeValue(w!("d"))?;
            let shape = data.CreatePathGeometry(D2D1_FILL_MODE_WINDING)?;
            Ok(Picture {
                shape,
                size: (width, height),
            })
        }
    }

    pub fn text(&self, text: &str, r: Rect, font: Font, align: Align, color: Color) {
        let format = &self.fonts[font as usize];
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            _ = format.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            });
            self.ctx.DrawText(
                &utf16,
                format,
                &r.d2d(),
                self.paint(color),
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn text_width(&self, text: &str, font: Font) -> f32 {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            let layout =
                self.dwrite
                    .CreateTextLayout(&utf16, &self.fonts[font as usize], 4000.0, 100.0);
            _ = layout.and_then(|l| {
                l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                l.GetMetrics(&mut metrics)
            });
        }
        metrics.widthIncludingTrailingWhitespace
    }

    /// Text over as many lines as it needs. Returns its height; without a
    /// colour it is only measured.
    pub fn paragraph(
        &self,
        text: &str,
        (x, y): (f32, f32),
        width: f32,
        font: Font,
        color: Option<Color>,
    ) -> f32 {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            let format = &self.fonts[font as usize];
            let layout = self.dwrite.CreateTextLayout(&utf16, format, width, 4000.0);
            _ = layout.and_then(|l| {
                l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
                l.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                if let Some(color) = color {
                    let at = Vector2 { x, y };
                    let brush = self.paint(color);
                    self.ctx
                        .DrawTextLayout(at, &l, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                l.GetMetrics(&mut metrics)
            });
        }
        metrics.height
    }

    /// Gives back graphics memory that is only kept for speed.
    pub fn trim(&self) {
        unsafe {
            self.ctx.Flush(None, None).ok();
            _ = self.device.cast::<IDXGIDevice3>().map(|d| d.Trim());
        }
    }

    /// Bitmap from top-down BGRA pixels.
    pub fn bitmap(&self, width: u32, height: u32, pixels: &[u8]) -> Result<ID2D1Bitmap1> {
        assert!(pixels.len() >= (width * height * 4) as usize);
        let size = D2D_SIZE_U { width, height };
        let props = props(D2D1_BITMAP_OPTIONS_NONE);
        Ok(unsafe {
            self.ctx
                .CreateBitmap(size, Some(pixels.as_ptr().cast()), width * 4, &props)?
        })
    }

    /// Texture that the video decoder writes and Direct2D reads.
    pub fn video_surface(&self, w: u32, h: u32) -> Result<(ID3D11Texture2D, ID2D1Bitmap1)> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        unsafe {
            let mut texture = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.context("no video texture")?;
            let surface: IDXGISurface = texture.cast()?;
            let props = props(D2D1_BITMAP_OPTIONS_NONE);
            let bitmap = self
                .ctx
                .CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
            Ok((texture, bitmap))
        }
    }

    /// Draws a bitmap stretched to `r` with rounded corners.
    pub fn image(&self, bitmap: &ID2D1Bitmap1, r: Rect, radius: f32, opacity: f32) {
        unsafe {
            let size = bitmap.GetSize();
            let bitmap_props = D2D1_BITMAP_BRUSH_PROPERTIES1 {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            };
            let brush_props = D2D1_BRUSH_PROPERTIES {
                opacity,
                transform: Matrix3x2 {
                    m11: r.w / size.width,
                    m12: 0.0,
                    m21: 0.0,
                    m22: r.h / size.height,
                    m31: r.x,
                    m32: r.y,
                },
            };
            let brush = self
                .ctx
                .CreateBitmapBrush(bitmap, Some(&bitmap_props), Some(&brush_props));
            if let Ok(brush) = brush {
                let shape = D2D1_ROUNDED_RECT {
                    rect: r.d2d(),
                    radiusX: radius,
                    radiusY: radius,
                };
                self.ctx.FillRoundedRectangle(&shape, &brush);
            }
        }
    }

    pub fn reset_glow(&self) {
        self.on_glow(|| unsafe { self.ctx.Clear(Some(&Color(0.13, 0.15, 0.2, 1.0).d2d())) });
    }

    /// Blends the current video frame into the ambient light. A low `amount`
    /// makes it drift slowly instead of flickering. Call outside a frame.
    pub fn feed_glow(&self, frame: &ID2D1Bitmap1, amount: f32) {
        let full = Rect::new(0.0, 0.0, GLOW.0 as f32, GLOW.1 as f32).d2d();
        self.on_glow(|| unsafe {
            self.ctx.DrawBitmap(
                frame,
                Some(&full),
                amount,
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            )
        });
    }

    fn on_glow(&self, draw: impl FnOnce()) {
        unsafe {
            self.ctx.SetTarget(&self.glow);
            self.ctx.SetDpi(96.0, 96.0);
            self.ctx.BeginDraw();
            draw();
            _ = self.ctx.EndDraw(None, None);
            self.ctx.SetTarget(None);
        }
    }

    /// Fills the window with the ambient light.
    pub fn draw_glow(&self, r: Rect) {
        unsafe {
            self.ctx.DrawBitmap(
                &self.glow,
                Some(&r.d2d()),
                1.0,
                D2D1_INTERPOLATION_MODE_CUBIC,
                None,
                None,
            )
        };
    }
}

fn client_pixels(hwnd: HWND) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe { _ = GetClientRect(hwnd, &mut r) };
    (r.right.max(1) as u32, r.bottom.max(1) as u32)
}

fn fonts(dwrite: &IDWriteFactory) -> Result<Vec<IDWriteTextFormat>> {
    // Windows 10 lacks the variable and Fluent fonts.
    let text = installed(dwrite, "Segoe UI Variable Text", "Segoe UI")?;
    let display = installed(dwrite, "Segoe UI Variable Display", "Segoe UI")?;
    let icons = installed(dwrite, "Segoe Fluent Icons", "Segoe MDL2 Assets")?;
    let (normal, semibold) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
    // Same order as `Font`.
    [
        (&display, semibold, 24.0),
        (&text, semibold, 15.0),
        (&text, normal, 14.0),
        (&text, normal, 13.0),
        (&icons, normal, 18.0),
        (&icons, normal, 10.0),
        (&icons, normal, 30.0),
        (&text, semibold, 10.5),
    ]
    .into_iter()
    .map(|(family, weight, size)| unsafe {
        let format = dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("es"),
        )?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(format)
    })
    .collect()
}

fn installed(dwrite: &IDWriteFactory, name: &str, fallback: &str) -> Result<HSTRING> {
    unsafe {
        let mut fonts = None;
        dwrite.GetSystemFontCollection(&mut fonts, false)?;
        let (mut index, mut exists) = (0, BOOL(0));
        let name = HSTRING::from(name);
        fonts
            .context("no fonts")?
            .FindFamilyName(&name, &mut index, &mut exists)?;
        Ok(if exists.as_bool() {
            name
        } else {
            fallback.into()
        })
    }
}
