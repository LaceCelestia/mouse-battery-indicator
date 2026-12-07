//! Windows UI: notification-area icon, details popup, and context menu.

pub mod gdip;
pub mod icon;
pub mod popup;
pub mod theme;
pub mod tray;

use crate::native::wide;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub enum MessageKind {
    Error,
    Warning,
    Information,
}

pub fn message_box(text: &str, kind: MessageKind) {
    message_box_owned(null_mut(), text, kind);
}

pub fn message_box_owned(owner: HWND, text: &str, kind: MessageKind) {
    let text = wide(text);
    let caption = wide(crate::APP_NAME);
    let icon = match kind {
        MessageKind::Error => MB_ICONERROR,
        MessageKind::Warning => MB_ICONWARNING,
        MessageKind::Information => MB_ICONINFORMATION,
    };
    unsafe { MessageBoxW(owner, text.as_ptr(), caption.as_ptr(), MB_OK | icon | MB_SETFOREGROUND) };
}

fn registry_value(path: &str, name: &str) -> Option<(u32, Vec<u8>)> {
    let path = wide(path);
    let name = wide(name);
    let mut key: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return None;
    }
    let mut kind = 0u32;
    let mut size = 0u32;
    let mut result = None;
    if unsafe { RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, null_mut(), &mut size) } == 0 && size <= 4096 {
        let mut data = vec![0u8; size as usize];
        if unsafe { RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut kind, data.as_mut_ptr(), &mut size) } == 0 {
            data.truncate(size as usize);
            result = Some((kind, data));
        }
    }
    unsafe { RegCloseKey(key) };
    result
}

pub fn registry_dword(path: &str, name: &str) -> Option<u32> {
    match registry_value(path, name)? {
        (REG_DWORD, data) if data.len() >= 4 => Some(u32::from_le_bytes([data[0], data[1], data[2], data[3]])),
        _ => None,
    }
}

pub fn registry_binary(path: &str, name: &str) -> Option<Vec<u8>> {
    match registry_value(path, name)? {
        (REG_BINARY, data) => Some(data),
        _ => None,
    }
}

/// System DPI scale (the app is system-DPI aware, like the WinForms version).
pub fn dpi_scale() -> f32 {
    unsafe {
        let dc = GetDC(null_mut());
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32);
        ReleaseDC(null_mut(), dc);
        if dpi > 0 {
            dpi as f32 / 96.0
        } else {
            1.0
        }
    }
}

/// A GDI font sized in pixels (System.Drawing Font with GraphicsUnit.Pixel).
pub struct GdiFont(pub HFONT);

impl GdiFont {
    pub fn new(face: &str, pixels: f32) -> GdiFont {
        let mut logfont: LOGFONTW = unsafe { std::mem::zeroed() };
        logfont.lfHeight = -(pixels.round() as i32).max(1);
        logfont.lfWeight = FW_NORMAL as i32;
        logfont.lfCharSet = DEFAULT_CHARSET;
        logfont.lfQuality = CLEARTYPE_QUALITY;
        for (slot, unit) in logfont.lfFaceName.iter_mut().zip(face.encode_utf16().take(31)) {
            *slot = unit;
        }
        GdiFont(unsafe { CreateFontIndirectW(&logfont) })
    }
}

impl Drop for GdiFont {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DeleteObject(self.0 as HGDIOBJ) };
        }
    }
}

pub mod align {
    pub const LEFT: u32 = 0;
    pub const CENTER: u32 = 1;
    pub const RIGHT: u32 = 2;
    pub const VCENTER: u32 = 4;
}

/// TextRenderer.MeasureText with NoPadding | NoPrefix.
pub fn measure_text(hdc: HDC, text: &str, font: &GdiFont) -> (i32, i32) {
    if text.is_empty() {
        return (0, 0);
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        let old = SelectObject(hdc, font.0 as HGDIOBJ);
        DrawTextW(hdc, units.as_ptr() as *mut u16, units.len() as i32, &mut r, DT_CALCRECT | DT_NOPREFIX | DT_SINGLELINE);
        SelectObject(hdc, old);
    }
    (r.right - r.left, r.bottom - r.top)
}

/// FluentDraw.Text: single line, no prefix, end ellipsis.
pub fn draw_text(hdc: HDC, text: &str, font: &GdiFont, color: gdip::Color, bounds: RECT, flags: u32) {
    if text.is_empty() {
        return;
    }
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut r = bounds;
    let mut format = DT_NOPREFIX | DT_END_ELLIPSIS | DT_SINGLELINE;
    if flags & align::CENTER != 0 {
        format |= DT_CENTER;
    }
    if flags & align::RIGHT != 0 {
        format |= DT_RIGHT;
    }
    if flags & align::VCENTER != 0 {
        format |= DT_VCENTER;
    }
    unsafe {
        let old = SelectObject(hdc, font.0 as HGDIOBJ);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, color.colorref());
        DrawTextW(hdc, units.as_mut_ptr(), units.len() as i32, &mut r, format);
        SelectObject(hdc, old);
    }
}

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// Windows 11 rounds the window and draws a matching shadow; Windows 10 rejects the attribute.
pub fn try_round(hwnd: HWND) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    let preference = DWMWCP_ROUND;
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &preference as *const _ as *const _, 4) == 0 }
}

pub fn try_set_border(hwnd: HWND, color: gdip::Color) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR};
    let value = color.colorref();
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as u32, &value as *const _ as *const _, 4) };
}

/// Mirrors the theme into native menus (undocumented uxtheme ordinals, Windows 10 1903+).
pub fn apply_menu_theme(dark: bool) {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    unsafe {
        let name = wide("uxtheme.dll");
        let module = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if module.is_null() {
            return;
        }
        // 135: SetPreferredAppMode(mode) with 2 = ForceDark, 3 = ForceLight.
        if let Some(set_mode) = GetProcAddress(module, 135 as *const u8) {
            let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            set_mode(if dark { 2 } else { 3 });
        }
        // 136: FlushMenuThemes()
        if let Some(flush) = GetProcAddress(module, 136 as *const u8) {
            let flush: extern "system" fn() = std::mem::transmute(flush);
            flush();
        }
    }
}

pub fn cursor_position() -> (i32, i32) {
    let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

/// UI tests count process-wide GDI and USER handles, so they run one at a time.
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}
