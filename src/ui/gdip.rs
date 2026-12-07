//! Thin RAII wrappers over the GDI+ flat API — the same renderer System.Drawing used,
//! so shapes, paths and anti-aliasing match the C# version.

use std::ptr::{null, null_mut};
use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

use crate::native::wide;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { a: 255, r, g, b }
    }
    pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
        Color { a, r, g, b }
    }
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const TRANSPARENT: Color = Color::argb(0, 255, 255, 255);
    pub fn value(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }
    /// COLORREF for GDI (0x00BBGGRR).
    pub fn colorref(self) -> u32 {
        self.r as u32 | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
    pub fn with_alpha(self, alpha: i32) -> Color {
        Color { a: alpha.clamp(0, 255) as u8, ..self }
    }
}

pub struct Startup(usize);

impl Startup {
    pub fn new() -> Option<Startup> {
        let input =
            GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
        let mut token = 0usize;
        (unsafe { GdiplusStartup(&mut token, &input, null_mut()) } == Ok).then_some(Startup(token))
    }
}

impl Drop for Startup {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) };
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> RectF {
    RectF { X: x, Y: y, Width: w, Height: h }
}

pub fn point(x: f32, y: f32) -> PointF {
    PointF { X: x, Y: y }
}

pub struct Graphics(pub *mut GpGraphics);

impl Graphics {
    pub fn from_hdc(hdc: HDC) -> Graphics {
        let mut g = null_mut();
        unsafe { GdipCreateFromHDC(hdc, &mut g) };
        Graphics(g)
    }
    pub fn from_bitmap(bitmap: &Bitmap) -> Graphics {
        let mut g = null_mut();
        unsafe { GdipGetImageGraphicsContext(bitmap.0 as *mut GpImage, &mut g) };
        Graphics(g)
    }
    pub fn antialias(&self, on: bool) {
        unsafe { GdipSetSmoothingMode(self.0, if on { SmoothingModeAntiAlias } else { SmoothingModeNone }) };
    }
    pub fn text_hint_antialias_grid_fit(&self) {
        unsafe { GdipSetTextRenderingHint(self.0, TextRenderingHintAntiAliasGridFit) };
    }
    pub fn clear(&self, color: Color) {
        unsafe { GdipGraphicsClear(self.0, color.value()) };
    }
    pub fn fill_rect(&self, color: Color, x: f32, y: f32, w: f32, h: f32) {
        let brush = Brush::solid(color);
        unsafe { GdipFillRectangle(self.0, brush.0, x, y, w, h) };
    }
    pub fn draw_line(&self, color: Color, width: f32, x1: f32, y1: f32, x2: f32, y2: f32) {
        let pen = Pen::new(color, width);
        unsafe { GdipDrawLine(self.0, pen.0, x1, y1, x2, y2) };
    }
    pub fn draw_rect(&self, color: Color, x: f32, y: f32, w: f32, h: f32) {
        let pen = Pen::new(color, 1.0);
        unsafe { GdipDrawRectangle(self.0, pen.0, x, y, w, h) };
    }
    pub fn fill_path(&self, brush: &Brush, path: &Path) {
        unsafe { GdipFillPath(self.0, brush.0, path.0) };
    }
    pub fn draw_path(&self, pen: &Pen, path: &Path) {
        unsafe { GdipDrawPath(self.0, pen.0, path.0) };
    }
    pub fn fill_ellipse(&self, color: Color, x: f32, y: f32, w: f32, h: f32) {
        let brush = Brush::solid(color);
        unsafe { GdipFillEllipse(self.0, brush.0, x, y, w, h) };
    }
    pub fn draw_lines(&self, pen: &Pen, points: &[PointF]) {
        unsafe { GdipDrawLines(self.0, pen.0, points.as_ptr(), points.len() as i32) };
    }
    pub fn save(&self) -> u32 {
        let mut state = 0;
        unsafe { GdipSaveGraphics(self.0, &mut state) };
        state
    }
    pub fn restore(&self, state: u32) {
        unsafe { GdipRestoreGraphics(self.0, state) };
    }
    pub fn set_clip(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe { GdipSetClipRect(self.0, x, y, w, h, CombineModeReplace) };
    }
    /// Draws a glyph centered in `bounds` (StringFormat.GenericTypographic + center, no wrap/clip).
    pub fn draw_glyph(&self, text: &str, font: &Font, color: Color, bounds: RectF) {
        let brush = Brush::solid(color);
        let format = StringFormat::typographic_centered();
        let text: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            GdipSetTextRenderingHint(self.0, TextRenderingHintAntiAliasGridFit);
            GdipDrawString(self.0, text.as_ptr(), text.len() as i32, font.0, &bounds, format.0, brush.0);
        }
    }
    /// Runs GDI drawing on the graphics' device context (TextRenderer did the same).
    pub fn with_hdc<R>(&self, f: impl FnOnce(HDC) -> R) -> R {
        let mut hdc: HDC = null_mut();
        unsafe { GdipGetDC(self.0, &mut hdc) };
        let result = f(hdc);
        unsafe { GdipReleaseDC(self.0, hdc) };
        result
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeleteGraphics(self.0) };
        }
    }
}

pub struct Brush(pub *mut GpBrush);

impl Brush {
    pub fn solid(color: Color) -> Brush {
        let mut b = null_mut();
        unsafe { GdipCreateSolidFill(color.value(), &mut b) };
        Brush(b as *mut GpBrush)
    }
    pub fn linear(from: PointF, to: PointF, c1: Color, c2: Color) -> Brush {
        let mut b = null_mut();
        unsafe { GdipCreateLineBrush(&from, &to, c1.value(), c2.value(), WrapModeTile, &mut b) };
        Brush(b as *mut GpBrush)
    }
}

impl Drop for Brush {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeleteBrush(self.0) };
        }
    }
}

pub struct Pen(pub *mut GpPen);

impl Pen {
    pub fn new(color: Color, width: f32) -> Pen {
        let mut p = null_mut();
        // UnitWorld, like System.Drawing.Pen.
        unsafe { GdipCreatePen1(color.value(), width, 0, &mut p) };
        Pen(p)
    }
    pub fn round(self) -> Pen {
        unsafe {
            GdipSetPenLineJoin(self.0, LineJoinRound);
            GdipSetPenStartCap(self.0, LineCapRound);
            GdipSetPenEndCap(self.0, LineCapRound);
        }
        self
    }
    pub fn round_join(self) -> Pen {
        unsafe { GdipSetPenLineJoin(self.0, LineJoinRound) };
        self
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeletePen(self.0) };
        }
    }
}

pub struct Path(pub *mut GpPath);

impl Path {
    pub fn new() -> Path {
        let mut p = null_mut();
        unsafe { GdipCreatePath(FillModeAlternate, &mut p) };
        Path(p)
    }
    pub fn add_string(&self, text: &str, family: &FontFamily, style: i32, em_size: f32) {
        let text: Vec<u16> = text.encode_utf16().collect();
        let format = StringFormat::typographic();
        let layout = rect(0.0, 0.0, 0.0, 0.0);
        unsafe { GdipAddPathString(self.0, text.as_ptr(), text.len() as i32, family.0, style, em_size, &layout, format.0) };
    }
    pub fn bounds(&self) -> RectF {
        let mut r = rect(0.0, 0.0, 0.0, 0.0);
        unsafe { GdipGetPathWorldBounds(self.0, &mut r, null(), null()) };
        r
    }
    /// translate(-bounds) · scale(sx, sy) · translate(dx, dy), as the C# code composed it.
    pub fn place(&self, bounds: RectF, sx: f32, sy: f32, dx: f32, dy: f32) {
        let mut m = null_mut();
        unsafe {
            GdipCreateMatrix(&mut m);
            GdipTranslateMatrix(m, -bounds.X, -bounds.Y, MatrixOrderAppend);
            GdipScaleMatrix(m, sx, sy, MatrixOrderAppend);
            GdipTranslateMatrix(m, dx, dy, MatrixOrderAppend);
            GdipTransformPath(self.0, m);
            GdipDeleteMatrix(m);
        }
    }
    pub fn add_arc(&self, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32) {
        unsafe { GdipAddPathArc(self.0, x, y, w, h, start, sweep) };
    }
    pub fn add_rect(&self, r: RectF) {
        unsafe { GdipAddPathRectangle(self.0, r.X, r.Y, r.Width, r.Height) };
    }
    pub fn add_lines(&self, points: &[PointF]) {
        unsafe { GdipAddPathLine2(self.0, points.as_ptr(), points.len() as i32) };
    }
    pub fn add_line(&self, a: PointF, b: PointF) {
        unsafe { GdipAddPathLine(self.0, a.X, a.Y, b.X, b.Y) };
    }
    pub fn add_polygon(&self, points: &[PointF]) {
        unsafe { GdipAddPathPolygon(self.0, points.as_ptr(), points.len() as i32) };
    }
    pub fn close(&self) {
        unsafe { GdipClosePathFigure(self.0) };
    }
    pub fn rounded(bounds: RectF, radius: f32) -> Path {
        let path = Path::new();
        let d = (radius * 2.0).min(bounds.Width.min(bounds.Height));
        if d <= 0.5 {
            path.add_rect(bounds);
            return path;
        }
        let right = bounds.X + bounds.Width;
        let bottom = bounds.Y + bounds.Height;
        path.add_arc(bounds.X, bounds.Y, d, d, 180.0, 90.0);
        path.add_arc(right - d, bounds.Y, d, d, 270.0, 90.0);
        path.add_arc(right - d, bottom - d, d, d, 0.0, 90.0);
        path.add_arc(bounds.X, bottom - d, d, d, 90.0, 90.0);
        path.close();
        path
    }
}

impl Drop for Path {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeletePath(self.0) };
        }
    }
}

pub fn fill_rounded(g: &Graphics, color: Color, bounds: RectF, radius: f32) {
    let path = Path::rounded(bounds, radius);
    g.fill_path(&Brush::solid(color), &path);
}

pub fn stroke_rounded(g: &Graphics, color: Color, width: f32, bounds: RectF, radius: f32) {
    let path = Path::rounded(bounds, radius);
    g.draw_path(&Pen::new(color, width), &path);
}

pub struct FontFamily(pub *mut GpFontFamily);

impl FontFamily {
    pub fn new(name: &str) -> Option<FontFamily> {
        let name = wide(name);
        let mut f = null_mut();
        (unsafe { GdipCreateFontFamilyFromName(name.as_ptr(), null_mut(), &mut f) } == Ok && !f.is_null()).then_some(FontFamily(f))
    }
    /// GenericFontFamilies.SansSerif equivalent.
    pub fn sans_serif() -> Option<FontFamily> {
        FontFamily::new("Microsoft Sans Serif").or_else(|| FontFamily::new("Arial"))
    }
}

impl Drop for FontFamily {
    fn drop(&mut self) {
        unsafe { GdipDeleteFontFamily(self.0) };
    }
}

pub fn font_installed(name: &str) -> bool {
    FontFamily::new(name).is_some()
}

pub struct Font(pub *mut GpFont);

impl Font {
    pub fn pixels(family: &str, size: f32) -> Option<Font> {
        let family = FontFamily::new(family)?;
        let mut f = null_mut();
        (unsafe { GdipCreateFont(family.0, size, FontStyleRegular, UnitPixel, &mut f) } == Ok).then_some(Font(f))
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { GdipDeleteFont(self.0) };
    }
}

pub struct StringFormat(pub *mut GpStringFormat);

impl StringFormat {
    pub fn typographic() -> StringFormat {
        let mut generic = null_mut();
        let mut f = null_mut();
        unsafe {
            GdipStringFormatGetGenericTypographic(&mut generic);
            GdipCloneStringFormat(generic, &mut f);
        }
        StringFormat(f)
    }
    pub fn typographic_centered() -> StringFormat {
        let format = Self::typographic();
        unsafe {
            GdipSetStringFormatAlign(format.0, StringAlignmentCenter);
            GdipSetStringFormatLineAlign(format.0, StringAlignmentCenter);
            let mut flags = 0;
            GdipGetStringFormatFlags(format.0, &mut flags);
            GdipSetStringFormatFlags(format.0, flags | StringFormatFlagsNoWrap | StringFormatFlagsNoClip);
        }
        format
    }
}

impl Drop for StringFormat {
    fn drop(&mut self) {
        unsafe { GdipDeleteStringFormat(self.0) };
    }
}

pub struct Bitmap(pub *mut GpBitmap);

impl Bitmap {
    pub fn argb(width: i32, height: i32) -> Bitmap {
        let mut b = null_mut();
        // PixelFormat32bppARGB
        unsafe { GdipCreateBitmapFromScan0(width, height, 0, 0x0026200A, null(), &mut b) };
        Bitmap(b)
    }
    pub fn from_hbitmap(hbitmap: windows_sys::Win32::Graphics::Gdi::HBITMAP) -> Bitmap {
        let mut b = null_mut();
        unsafe { GdipCreateBitmapFromHBITMAP(hbitmap, null_mut(), &mut b) };
        Bitmap(b)
    }
    pub fn hicon(&self) -> HICON {
        let mut icon: HICON = null_mut();
        unsafe { GdipCreateHICONFromBitmap(self.0, &mut icon) };
        icon
    }
    pub fn save_png(&self, path: &std::path::Path) -> Result<(), String> {
        let clsid = png_encoder().ok_or("PNG encoder unavailable")?;
        let path = wide(&path.to_string_lossy());
        let status = unsafe { GdipSaveImageToFile(self.0 as *mut GpImage, path.as_ptr(), &clsid, null()) };
        if status == Ok {
            std::result::Result::Ok(())
        } else {
            Err(format!("GDI+ status {status}"))
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDisposeImage(self.0 as *mut GpImage) };
        }
    }
}

fn png_encoder() -> Option<windows_sys::core::GUID> {
    let mut count = 0u32;
    let mut size = 0u32;
    unsafe { GdipGetImageEncodersSize(&mut count, &mut size) };
    if count == 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    let codecs = buffer.as_mut_ptr() as *mut ImageCodecInfo;
    unsafe { GdipGetImageEncoders(count, size, codecs) };
    for i in 0..count as usize {
        let codec = unsafe { &*codecs.add(i) };
        let mut length = 0;
        while length < 64 && unsafe { *codec.MimeType.add(length) } != 0 {
            length += 1;
        }
        let mime = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(codec.MimeType, length) });
        if mime == "image/png" {
            return Some(codec.Clsid);
        }
    }
    None
}
